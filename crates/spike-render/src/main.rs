//! Throwaway spike — step 0 of the plan.
//!
//! Question: can libmpv (render API, OpenGL) and egui_glow share one GL
//! context under Gamescope on the Steam Deck?
//!
//! Success = video playing with hw decode AND an opaque egui rectangle on top,
//! both stable, in Gaming Mode.
//!
//! Run:  cargo run -p spike-render --release -- /path/video.mkv
//!
//! If it fails: the fallback is mpv in its own window, with a separate UI that hides.

use anyhow::{anyhow, Result};
use libmpv2::{
    render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType},
    Mpv,
};
use sdl2::event::{Event, WindowEvent};
use sdl2::keyboard::Keycode;
use std::sync::Arc;

fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow!("usage: spike-render <video file>"))?;

    let sdl = sdl2::init().map_err(|e| anyhow!(e))?;
    let video = sdl.video().map_err(|e| anyhow!(e))?;

    let gl_attr = video.gl_attr();
    gl_attr.set_context_profile(sdl2::video::GLProfile::Core);
    gl_attr.set_context_version(3, 3);

    // Fullscreen desktop: under Gamescope this is what the Deck expects.
    let window = video
        .window("plex-deck spike", 1280, 800)
        .opengl()
        .fullscreen_desktop()
        .build()?;
    let _gl_ctx = window.gl_create_context().map_err(|e| anyhow!(e))?;
    video.gl_set_swap_interval(1).map_err(|e| anyhow!(e))?;

    // glow and mpv resolve symbols through the SAME SDL loader — that is what makes
    // both talk to the current context instead of each opening its own.
    let glow_ctx = Arc::new(unsafe {
        glow::Context::from_loader_function(|s| video.gl_get_proc_address(s) as *const _)
    });
    let egui_ctx = egui::Context::default();
    let mut painter = egui_glow::Painter::new(glow_ctx, "", None, false).map_err(|e| anyhow!(e))?;

    let mut mpv = Mpv::with_initializer(|init| {
        init.set_property("vo", "libmpv")?;
        init.set_property("hwdec", "auto-safe")?;
        init.set_property("terminal", "yes")?;
        // vd=v prints the chosen decoder: confirms hw decode instead of software.
        init.set_property("msg-level", "vd=v")?;
        Ok(())
    })
    .map_err(|e| anyhow!("mpv init: {e}"))?;

    let video_for_mpv = video.clone();
    let render = RenderContext::new(
        unsafe { mpv.ctx.as_mut() },
        vec![
            RenderParam::ApiType(RenderParamApiType::OpenGl),
            RenderParam::InitParams(OpenGLInitParams {
                get_proc_address: move |ctx: &sdl2::VideoSubsystem, name| {
                    ctx.gl_get_proc_address(name) as *mut _
                },
                ctx: video_for_mpv,
            }),
        ],
    )
    .map_err(|e| anyhow!("mpv render context: {e}"))?;

    mpv.command("loadfile", &[&path, "replace"])
        .map_err(|e| anyhow!("loadfile: {e}"))?;

    let mut pump = sdl.event_pump().map_err(|e| anyhow!(e))?;
    let (mut w, mut h) = window.drawable_size();

    'main: loop {
        for ev in pump.poll_iter() {
            match ev {
                Event::Quit { .. }
                | Event::KeyDown {
                    keycode: Some(Keycode::Escape),
                    ..
                } => break 'main,
                // Gamepad A/South button: confirms input arrives under Gamescope.
                Event::ControllerButtonDown { .. } => {
                    let paused: bool = mpv.get_property("pause").unwrap_or(false);
                    let _ = mpv.set_property("pause", !paused);
                }
                Event::Window {
                    win_event: WindowEvent::SizeChanged(..),
                    ..
                } => {
                    let s = window.drawable_size();
                    w = s.0;
                    h = s.1;
                }
                _ => {}
            }
        }

        // mpv draws first, straight into the default framebuffer (fbo 0).
        // flip=true: mpv's GL origin is the opposite of SDL's.
        render
            .render::<sdl2::VideoSubsystem>(0, w as _, h as _, true)
            .map_err(|e| anyhow!("mpv render: {e}"))?;

        // egui on top, in the same context. An opaque panel is proof enough:
        // if the video vanishes or the panel flickers, the spike failed.
        let out = egui_ctx.run(egui::RawInput::default(), |ctx| {
            egui::Window::new("overlay")
                .fixed_pos((40.0, 40.0))
                .show(ctx, |ui| {
                    ui.label("egui on top of mpv");
                    ui.label(format!("{w}x{h}"));
                });
        });
        let prims = egui_ctx.tessellate(out.shapes, out.pixels_per_point);
        painter.paint_and_update_textures(
            [w, h],
            out.pixels_per_point,
            &prims,
            &out.textures_delta,
        );

        window.gl_swap_window();
    }

    painter.destroy();
    Ok(())
}
