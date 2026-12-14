//! Thin wrapper over libmpv. Knows nothing about Plex: it takes a URL.
//!
//! mpv does the heavy lifting — VAAPI, A/V sync, precise seek, ASS/PGS.
//! This only exposes what the app needs and renders in the shared GL context.

use anyhow::{anyhow, Result};
use libmpv2::{
    render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType},
    Mpv,
};

pub struct Player {
    // Field order IS the drop order, and it matters: the render context borrows
    // mpv's internals, so it must die first. Reversing these two aborts in
    // `mp_clients_destroy` on exit.
    render: RenderContext,
    mpv: Mpv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Sub,
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub title: String,
    pub lang: String,
    pub selected: bool,
}

impl Player {
    /// `video` is SDL's VideoSubsystem — mpv resolves the GL symbols through the
    /// same loader as the rest of the app, to share the current context.
    pub fn new(video: sdl2::VideoSubsystem) -> Result<Self> {
        let mut mpv = Mpv::with_initializer(|init| {
            init.set_property("vo", "libmpv")?;
            // auto-safe: uses VAAPI when safe, falls back to software instead of
            // giving a green screen. The battery difference here is the point of the project.
            init.set_property("hwdec", "auto-safe")?;
            // The Deck has stereo speakers; downmixing in mpv avoids a transcode on the server.
            init.set_property("audio-channels", "stereo")?;
            init.set_property("sub-auto", "fuzzy")?;
            // Plex HLS streams need a generous cache; without this, stutter on Wi-Fi.
            init.set_property("cache", "yes")?;
            init.set_property("demuxer-max-bytes", "64MiB")?;
            init.set_property("keep-open", "yes")?;
            init.set_property("terminal", "no")?;
            // plex.direct and LAN certs are not in the public CA set. mpv
            // fetches the playlist itself; rustls on the API client is not enough.
            init.set_property("tls-verify", "no")?;
            init.set_property("ytdl", "no")?;
            Ok(())
        })
        .map_err(|e| anyhow!("mpv init: {e}"))?;

        let render = RenderContext::new(
            unsafe { mpv.ctx.as_mut() },
            vec![
                RenderParam::ApiType(RenderParamApiType::OpenGl),
                RenderParam::InitParams(OpenGLInitParams {
                    get_proc_address: move |ctx: &sdl2::VideoSubsystem, name| {
                        ctx.gl_get_proc_address(name) as *mut _
                    },
                    ctx: video,
                }),
            ],
        )
        .map_err(|e| anyhow!("mpv render context: {e}"))?;

        Ok(Self { mpv, render })
    }

    /// Loads and starts, optionally from a position (resume).
    pub fn load(&mut self, url: &str, start_ms: i64) -> Result<()> {
        // Relative HLS segments drop the query token; send it as a header so
        // every follow-up request to PMS authenticates.
        if let Some(headers) = plex_http_headers(url) {
            let _ = self.mpv.set_property("http-header-fields", headers.as_str());
            let _ = self.mpv.set_property(
                "stream-lavf-o",
                format!("headers={}", headers.replace(',', "\r\n")),
            );
        }
        if start_ms > 0 {
            let opts = format!("start=+{}", start_ms as f64 / 1000.0);
            self.mpv
                .command("loadfile", &[url, "replace", "0", &opts])
                .map_err(|e| anyhow!("loadfile: {e}"))?;
        } else {
            self.mpv
                .command("loadfile", &[url, "replace"])
                .map_err(|e| anyhow!("loadfile: {e}"))?;
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        let _ = self.mpv.command("stop", &[]);
    }

    pub fn toggle_pause(&mut self) -> Result<bool> {
        let p = self.is_paused();
        self.mpv
            .set_property("pause", !p)
            .map_err(|e| anyhow!("pause: {e}"))?;
        Ok(!p)
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        self.mpv.set_property("pause", paused).map_err(|e| anyhow!("pause: {e}"))
    }

    pub fn paused_for_cache(&self) -> bool {
        self.mpv.get_property("paused-for-cache").unwrap_or(false)
    }

    pub fn is_paused(&self) -> bool {
        self.mpv.get_property("pause").unwrap_or(false)
    }

    /// Relative seek in seconds. Negative goes backwards.
    pub fn seek(&mut self, secs: f64) -> Result<()> {
        self.mpv
            .command("seek", &[&secs.to_string(), "relative"])
            .map_err(|e| anyhow!("seek: {e}"))?;
        Ok(())
    }

    pub fn sub_delay(&self) -> f64 {
        self.mpv.get_property::<f64>("sub-delay").unwrap_or(0.0)
    }

    pub fn nudge_sub_delay(&mut self, secs: f64) -> Result<()> {
        let d = self.sub_delay() + secs;
        self.mpv
            .set_property("sub-delay", d)
            .map_err(|e| anyhow!("sub-delay: {e}"))?;
        Ok(())
    }

    pub fn seek_absolute(&mut self, secs: f64) -> Result<()> {
        self.mpv
            .command("seek", &[&secs.to_string(), "absolute"])
            .map_err(|e| anyhow!("seek: {e}"))?;
        Ok(())
    }

    pub fn position_ms(&self) -> i64 {
        (self.mpv.get_property::<f64>("time-pos").unwrap_or(0.0) * 1000.0) as i64
    }

    pub fn duration_ms(&self) -> i64 {
        (self.mpv.get_property::<f64>("duration").unwrap_or(0.0) * 1000.0) as i64
    }

    /// True when the file has ended (with keep-open=yes, mpv just sits here).
    pub fn eof(&self) -> bool {
        self.mpv.get_property("eof-reached").unwrap_or(false)
    }

    pub fn idle(&self) -> bool {
        self.mpv.get_property("idle-active").unwrap_or(true)
    }

    /// True once mpv has a video size — used to hide the "connecting" overlay.
    pub fn has_video(&self) -> bool {
        self.mpv
            .get_property::<i64>("video-params/w")
            .map(|w| w > 0)
            .unwrap_or(false)
    }

    /// Audio and subtitle tracks of the current file.
    pub fn tracks(&self) -> Vec<Track> {
        let count: i64 = self.mpv.get_property("track-list/count").unwrap_or(0);
        (0..count)
            .filter_map(|i| {
                let kind = match self
                    .mpv
                    .get_property::<String>(&format!("track-list/{i}/type"))
                    .ok()?
                    .as_str()
                {
                    "audio" => TrackKind::Audio,
                    "sub" => TrackKind::Sub,
                    _ => return None,
                };
                let lang = self
                    .mpv
                    .get_property::<String>(&format!("track-list/{i}/lang"))
                    .unwrap_or_else(|_| "und".into());
                let id = self
                    .mpv
                    .get_property::<i64>(&format!("track-list/{i}/id"))
                    .ok()?;
                let title = self
                    .mpv
                    .get_property::<String>(&format!("track-list/{i}/title"))
                    .unwrap_or_else(|_| lang.clone());
                let selected = self
                    .mpv
                    .get_property::<bool>(&format!("track-list/{i}/selected"))
                    .unwrap_or(false);
                Some(Track {
                    id,
                    kind,
                    title,
                    lang,
                    selected,
                })
            })
            .collect()
    }

    pub fn select_track(&mut self, track: &Track) -> Result<()> {
        let prop = match track.kind {
            TrackKind::Audio => "aid",
            TrackKind::Sub => "sid",
        };
        self.mpv
            .set_property(prop, track.id)
            .map_err(|e| anyhow!("select {prop}: {e}"))?;
        Ok(())
    }

    pub fn disable_subs(&mut self) -> Result<()> {
        self.mpv
            .set_property("sid", "no")
            .map_err(|e| anyhow!("sid=no: {e}"))?;
        Ok(())
    }

    /// Draws the current frame into framebuffer `fbo` (0 = default).
    /// Call BEFORE egui, so the UI stays on top.
    pub fn render(&mut self, fbo: i32, w: u32, h: u32) -> Result<()> {
        self.render
            .render::<sdl2::VideoSubsystem>(fbo, w as _, h as _, true)
            .map_err(|e| anyhow!("mpv render: {e}"))?;
        Ok(())
    }
}

fn plex_http_headers(url: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    let mut headers = Vec::new();
    for pair in q.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        match k {
            "X-Plex-Token" => headers.push(format!("X-Plex-Token: {v}")),
            "session" => headers.push(format!("X-Plex-Client-Identifier: {v}")),
            _ => {}
        }
    }
    headers.push("X-Plex-Product: Plex Deck".into());
    headers.push("X-Plex-Platform: Chrome".into());
    headers.push("X-Plex-Device: OSX".into());
    Some(headers.join(","))
}
