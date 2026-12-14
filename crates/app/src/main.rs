//! Plex Deck — event loop. Glues `plex`, `player`, `input` and `ui` together.

mod keyboard;
mod next_episode;
mod resume;
mod offline;
mod task;

use anyhow::{anyhow, Result};
use input::{Action, Mapper, Pointer, Source};
use player::Player;
use plex::{Client, Item, PlayState};
use std::sync::Arc;
use std::time::{Duration, Instant};
use task::Msg;
use ui::{draw, motion::ScreenEnter, nav::Screen, Grid, Intent, Nav, Posters};

/// Fallback column count before the first frame measures the window.
const COLS: usize = 6;
/// L/R jump, in seconds.
const SEEK_STEP: f64 = 10.0;
/// Reporting interval to the server (Plex expects ~10s).
const TIMELINE_EVERY: Duration = Duration::from_secs(10);
/// A finished status message clears itself.
const STATUS_TIMEOUT: Duration = Duration::from_secs(8);
/// The OSD hides itself.
const OSD_TIMEOUT: Duration = Duration::from_secs(4);
/// How long the focus must rest before the hero's full metadata is fetched.
const HERO_DELAY: Duration = Duration::from_millis(120);
/// How long typing must pause before the query is sent.
const SEARCH_DELAY: Duration = Duration::from_millis(300);
/// How long a plex.tv PIN stays valid. Plex's own limit, mirrored here so the
/// screen can count down instead of going quietly dead.
const PIN_LIFETIME: Duration = Duration::from_secs(15 * 60);
/// Outside playback: sleep between frames. The UI is static — 60fps here only
/// burns battery. This is the project's biggest win over a web client.
const IDLE_FRAME: Duration = Duration::from_millis(66);
/// With no input at all, slow down further: a menu nobody is touching does
/// not need redrawing 15 times a second.
const DEEP_IDLE_FRAME: Duration = Duration::from_millis(250);
const DEEP_IDLE_AFTER: Duration = Duration::from_secs(5);

struct Playback {
    item: Item,
    last_report: Instant,
    scrobbled: bool,
    recovery: resume::Recovery,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    let config_dir = directories::ProjectDirs::from("", "", "plex-deck")
        .map(|d| d.config_dir().to_path_buf())
        .ok_or_else(|| anyhow!("no config directory"))?;
    let client_id = plex::auth::client_identifier(&config_dir)?;

    // ---- window + GL ----
    // On the Deck, SDL's X11 driver reports "has a screen keyboard" (it reads the
    // SteamDeck env var) and so leaves text input OFF until the app calls
    // SDL_StartTextInput. We never did, so no TextInput events ever arrived:
    // neither a real keyboard nor the Steam one could type. Pretend it is not a
    // Deck, so SDL keeps text input on like on any desktop, and open the Steam
    // keyboard ourselves (see keyboard.rs) instead of through SDL.
    sdl2::hint::set_with_priority("SteamDeck", "0", &sdl2::hint::Hint::Override);
    let sdl = sdl2::init().map_err(|e| anyhow!(e))?;
    let video = sdl.video().map_err(|e| anyhow!(e))?;
    // Belt and braces: text events on, whatever the platform defaulted to.
    video.text_input().start();
    let game_controller = sdl.game_controller().map_err(|e| anyhow!(e))?;

    let gl_attr = video.gl_attr();
    gl_attr.set_context_profile(sdl2::video::GLProfile::Core);
    gl_attr.set_context_version(3, 3);
    gl_attr.set_double_buffer(true);

    let mut builder = video.window("Plex Deck", 1280, 800);
    builder.opengl().allow_highdpi();
    // Fullscreen is right on the Deck but painful on a dev desktop, where it
    // takes over the whole screen. PLEX_DECK_WINDOWED=1 opts out.
    if std::env::var_os("PLEX_DECK_WINDOWED").is_none() {
        builder.fullscreen_desktop();
    }
    let mut window = builder.build()?;
    set_window_icon(&mut window);
    let _gl = window.gl_create_context().map_err(|e| anyhow!(e))?;
    // vsync: without it the GPU draws frames nobody sees and the battery pays.
    video.gl_set_swap_interval(1).map_err(|e| anyhow!(e))?;

    let glow_ctx = Arc::new(unsafe {
        glow::Context::from_loader_function(|s| video.gl_get_proc_address(s) as *const _)
    });
    let egui_ctx = egui::Context::default();
    draw::style(&egui_ctx);
    let mut painter = egui_glow::Painter::new(glow_ctx, "", None, false).map_err(|e| anyhow!(e))?;

    let mut mpv = Player::new(video.clone())?;

    // Open the controllers present; without this SDL emits no gamepad events.
    let mut pads = Vec::new();
    for i in 0..game_controller.num_joysticks().map_err(|e| anyhow!(e))? {
        if game_controller.is_game_controller(i) {
            match game_controller.open(i) {
                Ok(c) => pads.push(c),
                Err(e) => tracing::warn!("gamepad {i}: {e}"),
            }
        }
    }

    // ---- state ----
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut nav = Nav::new(COLS);
    let mut quality = plex::auth::quality_kbps(&config_dir);
    let mut autoplay = next_episode::autoplay(&config_dir);
    let mut post_play: Option<next_episode::PostPlay> = None;
    let mut post_command: Option<next_episode::Command> = None;

    nav.quality_kbps = quality;
    nav.city = plex::auth::city(&config_dir);
    let mut weather: Option<(i32, u8)> = None;
    if !nav.city.is_empty() {
        rt.spawn(task::load_weather(
            tx.clone(),
            http.clone(),
            nav.city.clone(),
        ));
    }
    let mut posters = Posters::new(rt.handle().clone());
    let mut mapper = Mapper::new();
    let mut pointer = Pointer::new();
    let mut steam_keyboard = keyboard::OnScreenKeyboard::from_env();
    tracing::info!(
        "Steam on-screen keyboard: enabled={}",
        steam_keyboard.enabled()
    );
    // The device behind the latest input; a physical keyboard keeps the Steam
    // one from popping up over it.
    let mut last_source = Source::Gamepad;
    // Set while drawing, acted on at the top of the next frame.
    let mut tapped: Option<usize> = None;
    let mut sidebar_click: Option<usize> = None;
    let mut pin_expires_at: Option<Instant> = None;
    // Focus position last frame, to detect movement.
    let mut last_focus = nav.focus_key();
    // One entrance animation, restarted whenever the screen changes.
    let mut enter = ScreenEnter::new();
    let mut last_depth = nav.stack.len();
    let mut last_frame = Instant::now();
    // Hero metadata is fetched after the focus settles, not on every step: a
    // held D-pad would otherwise fire a request per card.
    let mut hero_due: Option<(String, Instant)> = None;
    // The guide provider id, learned from the server's DVR.
    let mut dvr_info: Option<(String, String)> = None;
    // Pending search, fired once typing stops.
    let mut search_due: Option<(String, Instant)> = None;
    let mut client: Option<Client> = None;
    let mut playback: Option<Playback> = None;
    let mut status = String::new();
    // A status set by an action nobody replies to (quality, recording) would
    // otherwise sit on screen forever.
    let mut status_since = Instant::now();
    let mut last_status = String::new();
    let mut osd_until: Option<Instant> = None;
    let mut osd_focus: usize = 1;
    let mut play_settings: Option<usize> = None;
    let mut quality_menu: Option<usize> = None;
    // When the last input or message arrived, for the idle pacing.
    let mut idle_since = Instant::now();

    // The account token, kept so profiles can be listed and switched later.
    // A remembered profile stores that profile's own token instead, which is
    // why a default start connects without asking anything.
    let mut account_token: Option<String> = None;
    let offline_root = directories::ProjectDirs::from("", "", "plex-deck")
        .map(|dirs| dirs.data_local_dir().to_path_buf()).unwrap_or_else(|| config_dir.clone());
    let mut offline_scope = None;
    let mut offline_token = None;
    let mut offline_panel = None;
    let mut offline_saved: Vec<offline::Saved> = Vec::new();
    let mut offline_busy = false;
    let mut offline_click = None;

    let remembered_profile = plex::auth::default_profile(&config_dir);
    let mut profile_uuid = remembered_profile.as_ref().map(|(uuid, _)| uuid.clone());
    nav.default_profile = remembered_profile.map(|(_, t)| t);
    nav.profile = nav.default_profile.clone();

    // A stored token skips the login.
    match plex::auth::load_token() {
        Some(token) => {
            account_token = Some(token.clone());
            if nav.default_profile.is_some() {
                offline_scope = Some(offline::scope(&offline_root, &token));
                offline_token = Some(token.clone());
                status = "Connecting to the server…".into();
                rt.spawn(task::connect(
                    tx.clone(),
                    http.clone(),
                    client_id.clone(),
                    token,
                    config_dir.clone(),
                ));
            } else {
                status = "Loading profiles…".into();
                rt.spawn(task::load_profiles(
                    tx.clone(),
                    http.clone(),
                    client_id.clone(),
                    token,
                ));
            }
        }
        None => {
            rt.spawn(task::login(tx.clone(), http.clone(), client_id.clone()));
        }
    }

    let mut pump = sdl.event_pump().map_err(|e| anyhow!(e))?;
    let mut wake_event = None;

    'main: loop {
        let frame_start = Instant::now();
        let (w, h) = window.drawable_size();
        // On HiDPI the drawable is larger than the logical window; egui lays out
        // in logical points, so it needs that ratio or everything is half-size.
        let ppp = {
            let (lw, _) = window.size();
            if lw > 0 {
                w as f32 / lw as f32
            } else {
                1.0
            }
        };

        // ---- input ----
        let mut actions: Vec<Action> = Vec::new();
        for ev in wake_event.take().into_iter().chain(pump.poll_iter()) {
            // Any event at all ends the deep-idle pace, so the first press
            // after a pause is answered at the normal rate.
            idle_since = Instant::now();
            // Hot-plugged gamepad (dock, bluetooth).
            if let sdl2::event::Event::ControllerDeviceAdded { which, .. } = ev {
                if let Ok(c) = game_controller.open(which) {
                    pads.push(c);
                }
                continue;
            }
            pointer.handle(&ev, ppp, egui::vec2(w as f32 / ppp, h as f32 / ppp));
            if let Some(src) = Source::of(&ev) {
                last_source = src;
            }
            if let Some(a) = mapper.map(&ev) {
                actions.push(a);
            }
        }
        if let Some(a) = mapper.tick(Instant::now()) {
            actions.push(a);
        }

        match offline_click.take() {
            Some(offline::Click::Action(action)) => actions.push(action),
            Some(offline::Click::Select(i)) if matches!(offline_panel, Some(offline::Panel::Library(_))) => {
                offline_panel = Some(offline::Panel::Library(i));
            }
            _ => {}
        }
        for action in actions {
            if action == Action::Quit {
                break 'main;
            }
            if let Some(post) = post_play.as_mut() {
                use next_episode::Command;
                match action {
                    Action::Back => post_command = Some(Command::Close),
                    Action::Confirm if post.next.is_some() => {
                        post_command = Some(if post.selected == 0 {
                            Command::Play
                        } else {
                            Command::Toggle
                        });
                    }
                    Action::Up | Action::Down if post.next.is_some() => {
                        post.selected = usize::from(action == Action::Down);
                        post.autoplay_at = None;
                    }
                    _ => {}
                }
                continue;
            }
            if playback.is_none() {
                if let Some(root) = offline_scope.as_ref() {
                    let preplay = if matches!(nav.current(), Screen::Preplay { .. }) && client.as_ref().zip(offline_token.as_deref()).is_some_and(|(client, token)| client.uses_token(token)) {
                        nav.preplay.as_ref().filter(|item| matches!(item.kind.as_str(), "movie" | "episode"))
                    } else { None };
                    let route = matches!(nav.current(), Screen::Home { .. } | Screen::Error { .. } | Screen::Login { .. });
                    if let Some(panel) = offline_panel.take() {
                        use offline::Panel;
                        offline_panel = match (panel, action) {
                            (Panel::Library(index), Action::Up) => Some(Panel::Library(index.saturating_sub(1))),
                            (Panel::Library(index), Action::Down) => Some(Panel::Library((index + 1).min(offline_saved.len().saturating_sub(1)))),
                            (Panel::Library(index), Action::Info) if !offline_saved.is_empty() => Some(Panel::Remove(index)),
                            (Panel::Library(index), Action::Confirm) => {
                                if let Some(saved) = offline_saved.get(index) {
                                    let local = saved.path.to_str().ok_or_else(|| anyhow!("Invalid local path"))
                                        .and_then(|path| mpv.load(path, 0));
                                    match local {
                                        Ok(()) => {
                                            nav.push(Screen::Playing);
                                            osd_until = Some(Instant::now() + OSD_TIMEOUT);
                                            playback = Some(Playback {
                                                item: Item { title: saved.entry.title.clone(), duration: saved.entry.duration, ..Default::default() },
                                                last_report: Instant::now(), scrobbled: false,
                                                recovery: resume::Recovery::new(false, 0, Instant::now()),
                                            });
                                            None
                                        }
                                        Err(_) => {
                                            status = "Could not open the downloaded file".into();
                                            Some(Panel::Library(index))
                                        }
                                    }
                                } else { Some(Panel::Library(index)) }
                            }
                            (Panel::Confirm(item), Action::Confirm) if !offline_busy => {
                                if let Some(client) = client.clone().filter(|client| offline_token.as_deref().is_some_and(|token| client.uses_token(token))) {
                                    let (root, tx) = (root.clone(), tx.clone());
                                    offline_busy = true;
                                    status = "Downloading with Plex…".into();
                                    rt.spawn(async move {
                                        let result = offline::download(&root, &client, item).await
                                            .map_err(|error| error.downcast_ref::<reqwest::Error>()
                                                .map(|err| if let Some(code) = err.status() { format!("Plex refused the download ({code})") } else { "Download connection failed".into() })
                                                .unwrap_or_else(|| error.to_string()));
                                        let _ = tx.send(Msg::OfflineFinished { scope: root, result });
                                    });
                                }
                                offline_saved = offline::entries(root);
                                Some(Panel::Library(0))
                            }
                            (Panel::Remove(index), Action::Confirm) => {
                                if let Some(saved) = offline_saved.get(index) {
                                    if offline::remove(saved).is_err() { status = "Could not remove the download".into(); }
                                }
                                offline_saved = offline::entries(root);
                                Some(Panel::Library(index.min(offline_saved.len().saturating_sub(1))))
                            }
                            (Panel::Remove(index), Action::Back) => Some(Panel::Library(index)),
                            (_, Action::Back) => None,
                            (panel, _) => Some(panel),
                        };
                        continue;
                    }
                    if action == Action::Info && (preplay.is_some() || route) {
                        offline_panel = if let Some(item) = preplay { Some(offline::Panel::Confirm(item.clone())) }
                        else {
                            offline_saved = offline::entries(root);
                            Some(offline::Panel::Library(0))
                        };
                        continue;
                    }
                }
            }
            // Y on a text field brings the Steam keyboard back, for when it was
            // dismissed or a physical keyboard kept it from opening.
            if action == Action::Info && playback.is_none() && is_text_field(nav.current()) {
                if let Some(cmd) = steam_keyboard.request_open() {
                    keyboard::dispatch(cmd);
                }
                continue;
            }
            if playback.is_some() && nav.picker.is_none() && quality_menu.is_some() {
                const STEPS: [i32; 6] = [0, 20_000, 12_000, 8_000, 4_000, 2_000];
                let labels_len = STEPS.len();
                let sel = quality_menu.unwrap();
                match action {
                    Action::Up => quality_menu = Some(sel.saturating_sub(1)),
                    Action::Down => quality_menu = Some((sel + 1).min(labels_len - 1)),
                    Action::Back => quality_menu = None,
                    Action::Confirm => {
                        quality = STEPS[sel];
                        nav.quality_kbps = quality;
                        plex::auth::save_quality(&config_dir, quality);
                        quality_menu = None;
                        if let (Some(pb), Some(c)) = (playback.as_ref().filter(|pb| !pb.item.rating_key.is_empty()), &client) {
                            rt.spawn(task::resolve_play(
                                tx.clone(),
                                c.clone(),
                                pb.item.rating_key.clone(),
                                mpv.position_ms(),
                                quality,
                            ));
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if playback.is_some() && nav.picker.is_none() && play_settings.is_some() {
                let row = play_settings.unwrap();
                match action {
                    Action::Up => {
                        play_settings = Some(row.saturating_sub(1));
                    }
                    Action::Down => {
                        play_settings = Some((row + 1).min(3));
                    }
                    Action::Left if row == 2 => {
                        let _ = mpv.nudge_sub_delay(-0.1);
                    }
                    Action::Right if row == 2 => {
                        let _ = mpv.nudge_sub_delay(0.1);
                    }
                    Action::Back => play_settings = None,
                    Action::Confirm => match row {
                        0 | 1 => {
                            if let Some(pb) = &playback {
                                if pb.item.rating_key.is_empty() {
                                    let kind = if row == 0 { player::TrackKind::Audio } else { player::TrackKind::Sub };
                                    let _ = cycle_track(&mut mpv, kind);
                                    continue;
                                }
                                nav.preplay = Some(pb.item.clone());
                                nav.picker = Some((
                                    if row == 0 {
                                        plex::StreamKind::Audio
                                    } else {
                                        plex::StreamKind::Subtitle
                                    },
                                    0,
                                ));
                            }
                        }
                        3 => {
                            if playback.as_ref().is_some_and(|pb| pb.item.rating_key.is_empty()) {
                                continue;
                            }
                            const STEPS: [i32; 6] = [0, 20_000, 12_000, 8_000, 4_000, 2_000];
                            let i = STEPS.iter().position(|s| *s == quality).unwrap_or(0);
                            quality_menu = Some(i);
                        }
                        _ => {}
                    },
                    _ => {}
                }
                continue;
            }
            if playback.is_some() && nav.picker.is_none() && play_settings.is_none() {
                let osd_on = osd_until.map(|t| Instant::now() < t).unwrap_or(false);
                if handle_playback_action(
                    action,
                    &mut mpv,
                    &mut nav,
                    &mut playback,
                    &mut osd_until,
                    &mut osd_focus,
                    osd_on,
                    &mut play_settings,
                    client.as_ref(),
                    &rt,
                )? {
                    continue;
                }
            }
            // On the dead-code screen, A is the way out. Handled before nav,
            // which has no concept of re-authenticating.
            if action == Action::Confirm
                && matches!(
                    nav.current(),
                    Screen::Login {
                        expires_in: Some(0),
                        ..
                    }
                )
            {
                nav.replace_root(Screen::Login {
                    code: None,
                    expires_in: None,
                });
                rt.spawn(task::login(tx.clone(), http.clone(), client_id.clone()));
                continue;
            }

            // The error screens promise "press A to retry", so A must actually
            // retry. Dismiss the error and re-run discovery from the token.
            if action == Action::Confirm && matches!(nav.current(), Screen::Error { .. }) {
                nav.stack.pop();
                nav.sync_grid();
                if let Some(token) = plex::auth::load_token() {
                    status = "Retrying…".into();
                    rt.spawn(task::connect(
                        tx.clone(),
                        http.clone(),
                        client_id.clone(),
                        token,
                        config_dir.clone(),
                    ));
                } else {
                    // No token at all: the only way forward is to link again.
                    nav.replace_root(Screen::Login {
                        code: None,
                        expires_in: None,
                    });
                    rt.spawn(task::login(tx.clone(), http.clone(), client_id.clone()));
                }
                continue;
            }

            // Menu: no settings screen exists yet, so it does the useful thing
            // it can do honestly — return to the top instead of unwinding the
            // stack one B press at a time.
            // Menu opens global search. Returning Home is still one press
            // away through the sidebar, so nothing is lost.
            if action == Action::Menu {
                if playback.is_none() {
                    if matches!(nav.current(), Screen::Search { .. }) {
                        nav.stack.pop();
                    } else {
                        nav.push(Screen::Search {
                            grid: Grid::new(0, COLS),
                            query: String::new(),
                            results: Vec::new(),
                            searching: false,
                        });
                    }
                    nav.sync_grid();
                }
                continue;
            }

            // Shoulders seek during playback (handled above); while browsing
            // the convention makes them move between sections, so translate
            // them into focus movement rather than dropping them.
            // Live TV uses the shoulders for its own tabs, so they are passed
            // through there rather than folded into focus movement.
            let tabbed = matches!(nav.current(), Screen::LiveTv { .. });
            let action = match action {
                Action::SeekBack if !tabbed => Action::Left,
                Action::SeekForward if !tabbed => Action::Right,
                a => a,
            };

            let intent = nav.handle(action);
            // Typing queues the request rather than sending it.
            if let Intent::Search(q) = &intent {
                search_due = Some((q.clone(), Instant::now() + SEARCH_DELAY));
                if let Screen::Search { searching, .. } =
                    nav.stack.last_mut().expect("stack never empty")
                {
                    *searching = true;
                }
            }
            if let Intent::Geocode(q) = &intent {
                search_due = Some((format!("city:{q}"), Instant::now() + SEARCH_DELAY));
            }
            if dispatch(intent, &mut nav, &client, &dvr_info, &tx, &rt, &mut status, &mut quality, &config_dir, &http, &client_id, &account_token) {
                break 'main;
            }
        }

        // A sidebar click goes through the same selection path as the D-pad,
        // so clicking and navigating cannot diverge.
        if let Some(i) = sidebar_click.take() {
            let intent = nav.bar_click(i);
            if dispatch(intent, &mut nav, &client, &dvr_info, &tx, &rt, &mut status, &mut quality, &config_dir, &http, &client_id, &account_token) {
                break 'main;
            }
        }

        // A tap is resolved one frame after it was drawn, so it joins the same
        // dispatch as the gamepad rather than getting its own path.
        if let Some(i) = tapped.take() {
            if i == usize::MAX {
                nav.stack.pop();
                nav.sync_grid();
                continue;
            }
            let intent = nav.activate(i);
            if dispatch(intent, &mut nav, &client, &dvr_info, &tx, &rt, &mut status, &mut quality, &config_dir, &http, &client_id, &account_token) {
                break 'main;
            }
        }

        // ---- network messages ----
        if post_command.is_none()
            && post_play
                .as_ref()
                .and_then(|post| post.autoplay_at)
                .is_some_and(|at| Instant::now() >= at)
        {
            post_command = Some(next_episode::Command::Play);
        }
        if let Some(command) = post_command.take() {
            use next_episode::Command;
            match command {
                Command::Toggle => {
                    if let Some(post) = post_play.as_mut() {
                        autoplay = !autoplay;
                        next_episode::save_autoplay(&config_dir, autoplay);
                        post.set_autoplay(autoplay);
                    }
                }
                Command::Play | Command::Close => {
                    if let Some(post) = post_play.take() {
                        nav.stack.pop();
                        nav.sync_grid();
                        if let (Command::Play, Some(next), Some(c)) = (command, post.next, &client) {
                            status = "Starting next episode…".into();
                            rt.spawn(task::resolve_play(
                                tx.clone(), c.clone(), next.rating_key, 0, quality,
                            ));
                        }
                    }
                }
            }
        }

        while let Ok(msg) = rx.try_recv() {
            idle_since = Instant::now();
            match msg {
                Msg::PinCode(code) => {
                    pin_expires_at = Some(Instant::now() + PIN_LIFETIME);
                    nav.replace_root(Screen::Login {
                        code: Some(code),
                        expires_in: Some(PIN_LIFETIME.as_secs() as u32),
                    });
                }
                Msg::PinExpired => {
                    pin_expires_at = None;
                    nav.replace_root(Screen::Login {
                        code: None,
                        expires_in: Some(0),
                    });
                }
                Msg::Authed(token) => {
                    account_token = Some(token.clone());
                    status = "Loading profiles…".into();
                    rt.spawn(task::load_profiles(
                        tx.clone(),
                        http.clone(),
                        client_id.clone(),
                        token,
                    ));
                }
                Msg::Profiles(users) => {
                    status.clear();
                    match (users.len(), account_token.clone()) {
                        // One profile (or none listed) is not a choice: go on.
                        (0..=1, Some(token)) => {
                            profile_uuid = users.first().map(|u| u.uuid.clone());
                            status = "Connecting to the server…".into();
                            rt.spawn(task::connect(
                                tx.clone(),
                                http.clone(),
                                client_id.clone(),
                                token,
                                config_dir.clone(),
                            ));
                        }
                        _ => {
                            nav.replace_root(Screen::Profiles {
                                grid: Grid::list(users.len() + 1),
                                users,
                                remember: true,
                            });
                            nav.sync_grid();
                        }
                    }
                }
                Msg::WrongPin => {
                    if let Screen::ProfilePin { entered, wrong, .. } =
                        nav.stack.last_mut().expect("stack never empty")
                    {
                        entered.clear();
                        *wrong = true;
                    }
                    status.clear();
                }
                Msg::ProfileToken {
                    token,
                    title,
                    uuid,
                    remember,
                } => {
                    // The cached Plex server token is specific to the last profile.
                    if profile_uuid.as_deref() != Some(uuid.as_str()) {
                        plex::auth::forget_server(&config_dir);
                    }
                    profile_uuid = Some(uuid.clone());
                    posters.set_scope(None, None);
                    offline_scope = Some(offline::scope(&offline_root, &token));
                    offline_token = Some(token.clone());
                    offline_panel = None;
                    offline_saved.clear();
                    nav.profile = Some(title.clone());
                    // The picker and any PIN screen have done their job; the
                    // app goes back to a clean root while the server loads.
                    while matches!(
                        nav.current(),
                        Screen::ProfilePin { .. } | Screen::Profiles { .. } | Screen::Settings { .. }
                    ) && nav.stack.len() > 1
                    {
                        nav.stack.pop();
                    }
                    if matches!(nav.current(), Screen::ProfilePin { .. } | Screen::Profiles { .. })
                    {
                        nav.replace_root(Screen::Home {
                            grid: Grid::new(0, COLS),
                        });
                    }
                    nav.sync_grid();
                    if remember {
                        // The profile's own token becomes the stored one, so
                        // the next start needs neither picker nor PIN.
                        if let Err(e) = plex::auth::store_token(&token) {
                            tracing::warn!("token not stored: {e}");
                        }
                        plex::auth::set_default_profile(&config_dir, &uuid, &title);
                        nav.default_profile = Some(title);
                    } else {
                        plex::auth::clear_default_profile(&config_dir);
                        nav.default_profile = None;
                    }
                    status = "Connecting to the server…".into();
                    rt.spawn(task::connect(
                        tx.clone(),
                        http.clone(),
                        client_id.clone(),
                        token,
                        config_dir.clone(),
                    ));
                }
                Msg::Servers(list) => {
                    status = match list.len() {
                        1 => "Found 1 server".into(),
                        n => format!("Found {n} servers"),
                    };
                }
                Msg::Connecting(name) => {
                    status = format!("Connecting to {name}…");
                }
                Msg::Connected(c) => {
                    posters.set_scope(profile_uuid.as_deref(), Some(c.base()));
                    rt.spawn(task::load_home(tx.clone(), c.clone()));
                    client = Some(c);
                    status = "Loading libraries…".into();
                }
                Msg::Home { session, sections, continue_watching } => {
                    if client.as_ref().is_some_and(|c| c.session_id() == session) {
                        nav.has_live_tv = false;
                        dvr_info = None;
                        nav.sections = sections;
                        nav.home = continue_watching;
                        nav.rails.clear();
                        nav.replace_root(Screen::Home {
                            grid: Grid::new(nav.home_len(), nav.cols),
                        });
                        // Connecting in the background must not dismiss a local video.
                        if playback.is_some() {
                            nav.push(Screen::Playing);
                        }
                        status.clear();
                    }
                }
                Msg::HomeDetails { session, rails, dvr } => {
                    if client.as_ref().is_some_and(|c| c.session_id() == session) {
                        nav.has_live_tv = dvr.is_some();
                        dvr_info = dvr;
                        nav.rails = rails;
                        nav.sync_grid();
                    }
                }
                Msg::HomeFailed { session, message } => {
                    if client.as_ref().is_some_and(|c| c.session_id() == session) {
                        status.clear();
                        if playback.is_none() {
                            nav.fail(message);
                        }
                    }
                }
                Msg::Items(title, items) => {
                    nav.items = items;
                    nav.push(Screen::Browse {
                        title,
                        grid: Grid::new(nav.items.len(), COLS),
                    });
                    status.clear();
                }
                Msg::Channels(slots) => {
                    let mut channels = Vec::with_capacity(slots.len());
                    let mut up_next = Vec::with_capacity(slots.len());
                    for (now, next) in slots {
                        channels.push(now);
                        up_next.push(next);
                    }
                    // Reload rather than stack: A on the Live TV entry while
                    // already there would otherwise pile up screens.
                    let screen = Screen::LiveTv {
                        grid: Grid::list(channels.len()),
                        channels,
                        up_next,
                        recordings: Vec::new(),
                        on_recordings: false,
                        on_back: false,
                    };
                    if matches!(nav.current(), Screen::LiveTv { .. }) {
                        *nav.stack.last_mut().expect("stack never empty") = screen;
                    } else {
                        nav.push(screen);
                    }
                    nav.sync_grid();
                    status.clear();
                }
                Msg::Person {
                    name,
                    role,
                    thumb,
                    items,
                } => {
                    nav.push(Screen::Person {
                        grid: Grid::new(items.len(), COLS),
                        name,
                        role,
                        thumb,
                        items,
                    });
                    nav.sync_grid();
                    status.clear();
                }
                Msg::SearchResults(query, items) => {
                    // Apply only if the field still holds the query this
                    // answers; otherwise it is a stale response.
                    if let Screen::Search {
                        query: current,
                        results,
                        searching,
                        ..
                    } = nav.stack.last_mut().expect("stack never empty")
                    {
                        if *current == query {
                            *results = items;
                            *searching = false;
                            nav.sync_grid();
                        }
                    }
                }
                Msg::HeroDetail(item) => {
                    // Only keep it if the focus is still on that item: a slow
                    // response for a card the user has moved off is stale.
                    let still_focused = matches!(nav.current(), Screen::Home { grid }
                        if nav.home_item(grid.index).map(|i| &i.rating_key)
                            == Some(&item.rating_key));
                    if still_focused {
                        nav.hero_detail = Some(*item);
                    }
                }
                Msg::Weather { temp_c, code } => {
                    weather = Some((temp_c, code));
                }
                Msg::CityHits(query, hits) => {
                    if let Screen::City {
                        query: current,
                        hits: slot,
                        ..
                    } = nav.stack.last_mut().expect("stack")
                    {
                        if *current == query {
                            *slot = hits;
                            nav.sync_grid();
                        }
                    }
                }
                Msg::SubtitleHits(hits) => {
                    nav.extra_subs = hits;
                    nav.searching_subs = false;
                    if nav.extra_subs.is_empty() {
                        status = "No OpenSubtitles matches".into();
                    } else {
                        status = format!("{} subtitles found", nav.extra_subs.len());
                    }
                }
                Msg::Preplay(mut item) => {
                    if let Some((profile, server)) = checkpoint_scope(profile_uuid.as_deref(), client.as_ref()) {
                        if let Some(position) = resume::restore(&config_dir, profile, &server, &item.rating_key) {
                            let not_finished = item.duration.is_none_or(|d| position.saturating_add(5_000) < d);
                            if not_finished && position > item.view_offset.unwrap_or(0) {
                                item.view_offset = Some(position);
                            }
                        }
                    }
                    nav.preplay = Some(*item);
                    if matches!(nav.current(), Screen::Preplay { .. }) {
                        nav.picker = None;
                        nav.extra_subs.clear();
                        nav.searching_subs = false;
                        status.clear();
                        continue;
                    }
                    nav.push(Screen::Preplay {
                        // Every focusable action, not just the play buttons:
                        // sizing the grid to the play buttons alone left the
                        // other four unreachable.
                        grid: {
                            let plays = if nav
                                .preplay
                                .as_ref()
                                .and_then(|i| i.view_offset)
                                .unwrap_or(0)
                                > 0
                            {
                                2
                            } else {
                                1
                            };
                            // plays + watched + watchlist + audio + subtitles,
                            // then one index per credited person.
                            let credits =
                                nav.preplay.as_ref().map(|i| i.credits().len()).unwrap_or(0);
                            let n = plays + 4 + credits;
                            // One row, so Left/Right walks it; the track rows
                            // are reached by continuing right.
                            Grid::new(n, n)
                        },
                    });
                    status.clear();
                }
                Msg::Children(parent, items) => {
                    // A show with exactly one season has nothing to choose, so
                    // showing a one-row season list is a dead screen in the
                    // way. Open it straight away instead.
                    let only_season = items.len() == 1 && items[0].kind == "season";
                    if only_season {
                        if let Some(c) = &client {
                            let key = items[0].rating_key.clone();
                            rt.spawn(task::load_children(tx.clone(), c.clone(), key));
                        }
                    } else {
                        nav.push(Screen::Detail {
                            grid: Grid::list(items.len()),
                            parent,
                            children: items,
                        });
                        status.clear();
                    }
                }
                Msg::NextEpisode(request, next) => {
                    if let Some(post) = post_play.as_mut().filter(|post| post.request == request) {
                        if let Some(next) = next {
                            post.set_next(*next, autoplay);
                        } else {
                            post_play = None;
                            nav.stack.pop();
                            nav.sync_grid();
                        }
                    }
                }
                Msg::PlayUrl {
                    url,
                    item,
                    offset_ms,
                } => {
                    tracing::info!(
                        "play {}",
                        url.split("X-Plex-Token").next().unwrap_or(&url)
                    );
                    match mpv.load(&url, offset_ms) {
                        Ok(()) => {
                            if !matches!(nav.current(), Screen::Playing) {
                                nav.push(Screen::Playing);
                            }
                            osd_until = Some(Instant::now() + OSD_TIMEOUT);
                            if let Some(c) = &client {
                                rt.spawn(task::report(
                                    c.clone(),
                                    (*item).clone(),
                                    PlayState::Playing,
                                    offset_ms,
                                ));
                            }
                            let remote = !item.is_channel() && !item.rating_key.is_empty() && (url.starts_with("https://") || url.starts_with("http://"));
                            // Play-from-start must not pick up a checkpoint from the previous session.
                            if remote && offset_ms == 0 {
                                if let Some((profile, server)) = checkpoint_scope(profile_uuid.as_deref(), client.as_ref()) {
                                    resume::clear(&config_dir, profile, &server, &item.rating_key);
                                }
                            }
                            playback = Some(Playback {
                                recovery: resume::Recovery::new(remote, offset_ms, Instant::now()),
                                item: *item,
                                last_report: Instant::now(),
                                scrobbled: false,
                            });
                        }
                        Err(e) => nav.fail(format!("playback failed: {e}")),
                    }
                    status.clear();
                }
                Msg::Recordings(items) => {
                    status.clear();
                    if let Screen::LiveTv {
                        recordings,
                        grid,
                        on_recordings,
                        ..
                    } = nav.stack.last_mut().expect("stack never empty")
                    {
                        *recordings = items;
                        if *on_recordings {
                            grid.resize(recordings.len(), 1);
                        }
                    }
                }
                Msg::Status(line) => {
                    status = line;
                }
                Msg::OfflineFinished { scope, result } => {
                    offline_busy = false;
                    if offline_scope.as_ref() == Some(&scope) {
                        offline_saved = offline::entries(&scope);
                        status = match result {
                            Ok(()) => "Download ready for offline playback".into(),
                            Err(error) => format!("Download failed: {error}"),
                        };
                    }
                }
                Msg::SignedOut => {
                    profile_uuid = None;
                    posters.set_scope(None, None);
                    offline_scope = None;
                    offline_token = None;
                    offline_panel = None;
                    offline_saved.clear();
                    client = None;
                    dvr_info = None;
                    playback = None;
                    mpv.stop();
                    nav.sections.clear();
                    nav.rails.clear();
                    nav.home.clear();
                    nav.items.clear();
                    nav.preplay = None;
                    nav.hero_detail = None;
                    nav.has_live_tv = false;
                    nav.sidebar = None;
                    nav.replace_root(Screen::Login {
                        code: None,
                        expires_in: None,
                    });
                    nav.sync_grid();
                    status = "Signed out".into();
                    rt.spawn(task::login(tx.clone(), http.clone(), client_id.clone()));
                }
                Msg::Failed(message) => {
                    status.clear();
                    nav.fail(message);
                }
            }
            nav.sync_grid();
        }

        // A sleeping Deck can lose its stream while the app stays open. Keep
        // the last valid position even when mpv clears its playback properties.
        let mut interrupted_end = false;
        if let (Some(pb), Some(c)) = (playback.as_mut(), client.as_ref()) {
            if pb.recovery.remote() {
                let now = Instant::now();
                let eof = mpv.eof();
                let idle = mpv.idle();
                let buffering = !mpv.is_paused() && mpv.paused_for_cache();
                let mpv_duration = mpv.duration_ms();
                let duration = if mpv_duration > 0 {
                    mpv_duration
                } else {
                    pb.item.duration.unwrap_or(0)
                };
                pb.recovery.sample(
                    now,
                    mpv.position_ms(),
                    !idle && !buffering && !eof && mpv.has_video(),
                );
                interrupted_end = pb.recovery.interrupted(eof, duration);
                if pb.recovery.checkpoint_due(now) {
                    if let Some((profile, server)) = checkpoint_scope(profile_uuid.as_deref(), Some(c)) {
                        let saved = resume::save(&config_dir, profile, &server, &pb.item.rating_key, pb.recovery.position()).is_ok();
                        pb.recovery.saved(now, saved);
                    }
                }
                if pb.recovery.retry(now, idle || buffering || interrupted_end) {
                    let paused = mpv.is_paused();
                    let position = pb.recovery.position();
                    // Build a fresh URL; don't retain stream credentials in the
                    // checkpoint. Seek once in mpv rather than into an offset HLS playlist.
                    let url = plex::choose_stream(c, &pb.item, 0, quality);
                    if mpv.load(&url, position).is_ok() {
                        let _ = mpv.set_paused(paused);
                    }
                    status = "Reconnecting to Plex…".into();
                }
            }
        }

        if playback.as_ref().is_some_and(|pb| pb.item.rating_key.is_empty()) && mpv.eof() {
            mpv.stop();
            playback = None;
            nav.stack.pop();
            nav.sync_grid();
            if let Some(root) = &offline_scope {
                offline_saved = offline::entries(root);
                offline_panel = Some(offline::Panel::Library(0));
            }
        }

        // ---- periodic timeline + end of file (Plex media only) ----
        if let (Some(pb), Some(c)) = (
            playback.as_mut().filter(|pb| !pb.item.rating_key.is_empty()),
            client.as_ref(),
        ) {
            let pos = report_position(pb, &mpv);
            // A live channel has no position to resume into and nothing to
            // mark watched: reporting progress against it would write nonsense
            // back to the server.
            let live = pb.item.is_channel();
            if !live && pb.last_report.elapsed() >= TIMELINE_EVERY {
                pb.last_report = Instant::now();
                let state = if mpv.is_paused() {
                    PlayState::Paused
                } else {
                    PlayState::Playing
                };
                rt.spawn(task::report(c.clone(), pb.item.clone(), state, pos));
            }

            if !live && !interrupted_end && mpv.eof() && !pb.scrobbled {
                pb.scrobbled = true;
                if let Some((profile, server)) = checkpoint_scope(profile_uuid.as_deref(), Some(c)) {
                    resume::clear(&config_dir, profile, &server, &pb.item.rating_key);
                }
                let (c2, key) = (c.clone(), pb.item.rating_key.clone());
                rt.spawn(async move {
                    if let Err(e) = c2.mark_watched(&key).await {
                        tracing::debug!("scrobble: {e}");
                    }
                });
                rt.spawn(task::report(
                    c.clone(),
                    pb.item.clone(),
                    PlayState::Stopped,
                    pos,
                ));
                if pb.item.kind == "episode" && !pb.item.rating_key.is_empty() {
                    let request = Instant::now();
                    post_play = Some(next_episode::PostPlay::loading(request));
                    rt.spawn(task::next_episode(
                        tx.clone(), c.clone(), pb.item.clone(), request,
                    ));
                    tapped = None;
                    sidebar_click = None;
                    nav.picker = None;
                    play_settings = None;
                    quality_menu = None;
                } else {
                    nav.stack.pop();
                    nav.sync_grid();
                }
                mpv.stop();
                playback = None;
            }
        }

        // Countdown: keep the visible remaining time in step with the clock.
        if let (Some(at), Screen::Login { code, expires_in }) =
            (pin_expires_at, nav.current().clone())
        {
            let left = at.saturating_duration_since(Instant::now()).as_secs() as u32;
            if expires_in != Some(left) {
                nav.replace_root(Screen::Login {
                    code,
                    expires_in: Some(left),
                });
            }
        }

        if status != last_status {
            last_status = status.clone();
            status_since = Instant::now();
        } else if !status.is_empty()
            && !status.ends_with('…')
            && status_since.elapsed() > STATUS_TIMEOUT
        {
            status.clear();
            last_status.clear();
        }

        // ---- render ----
        let in_playback = playback.is_some();
        if in_playback {
            mpv.render(0, w, h)?;
        }

        posters.poll(&egui_ctx);

        // Paused keeps the overlay up: a frozen frame with no controls looks like
        // a hang, and it is exactly when the viewer reaches for a control.
        let show_osd = osd_until.map(|t| Instant::now() < t).unwrap_or(false)
            || nav.picker.is_some();
        // Without an explicit screen_rect egui lays out in a zero-size canvas
        // and draws nothing at all — a black screen.
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32 / ppp, h as f32 / ppp),
            )),
            events: pointer.take(),
            ..Default::default()
        };
        egui_ctx.set_pixels_per_point(ppp);
        // Only chase the focus on the frame it moved; otherwise the view would
        // yank itself back while someone is scrolling by hand.
        // Keep the focus model's column count in step with what the layout
        // actually fits, or the grid wraps at one width and the focus steps at
        // another and the trailing items cannot be reached.
        {
            let content = w as f32 / ppp;
            let cols = draw::columns_for(content);
            if cols != nav.cols {
                nav.cols = cols;
                nav.sync_grid();
            }
        }

        // Letter keys are characters while the search field is up, shortcuts
        // otherwise: without this, typing "q" would quit.
        // The PIN screen takes typed digits too, so a real keyboard works
        // there and is not swallowed as navigation.
        mapper.set_text_mode(matches!(
            nav.current(),
            Screen::Search { .. } | Screen::ProfilePin { .. } | Screen::City { .. }
        ));
        // The Steam keyboard follows the free-text fields. The PIN screen has
        // its own on-screen keypad, so it is left out.
        if let Some(cmd) = steam_keyboard.update(
            playback.is_none() && is_text_field(nav.current()),
            last_source,
        ) {
            keyboard::dispatch(cmd);
        }

        let focus_now = nav.focus_key();
        let follow_focus = focus_now != last_focus;
        last_focus = focus_now;

        // A change of screen replays the entrance; moving focus within one
        // does not, or every D-pad press would re-animate the whole page.
        // Queue the hero fetch when the focus lands on a new item.
        if follow_focus {
            if let Some(key) = nav
                .home_item(match nav.current() {
                    Screen::Home { grid } => grid.index,
                    _ => usize::MAX,
                })
                .map(|i| i.rating_key.clone())
            {
                if nav.hero_detail.as_ref().map(|d| &d.rating_key) != Some(&key) {
                    hero_due = Some((key, Instant::now() + HERO_DELAY));
                }
            }
        }
        if let Some((q, at)) = search_due.clone() {
            if Instant::now() >= at {
                search_due = None;
                if let Some(city) = q.strip_prefix("city:") {
                    if !city.is_empty() {
                        rt.spawn(task::geocode(tx.clone(), http.clone(), city.to_string()));
                    }
                } else if let Some(c) = &client {
                    rt.spawn(task::search(tx.clone(), c.clone(), q));
                }
            }
        }

        if let Some((key, at)) = hero_due.clone() {
            if Instant::now() >= at {
                hero_due = None;
                if let Some(c) = &client {
                    rt.spawn(task::load_hero(tx.clone(), c.clone(), key));
                }
            }
        }

        if nav.stack.len() != last_depth {
            last_depth = nav.stack.len();
            enter.restart();
            // Leaving Home cancels a pending hero fetch: its result would be
            // for a screen that is no longer showing.
            hero_due = None;
        }
        let dt = last_frame.elapsed().as_secs_f32().min(0.25);
        last_frame = Instant::now();
        let animating = enter.tick(dt);

        let mut osd_action = None;
        let mut field_tapped = false;
        let out = egui_ctx.run(raw_input, |ctx| {
            if let Some(post) = &post_play {
                if let Some(command) = post.draw(ctx, autoplay) {
                    post_command = Some(command);
                }
                return;
            }
            let out = draw::draw(
                ctx,
                &nav,
                &mut posters,
                client.as_ref(),
                &status,
                follow_focus,
                &enter,
                weather,
            );
            tapped = out.tapped;
            sidebar_click = out.sidebar;
            field_tapped = out.field_tapped;
            if out.dismiss {
                nav.picker = None;
            }
            if !in_playback {
                if let Some(root) = offline_scope.as_ref() {
                    let eligible = client.as_ref().zip(offline_token.as_deref()).is_some_and(|(client, token)| client.uses_token(token)) && matches!(nav.current(), Screen::Preplay { .. })
                        && nav.preplay.as_ref().is_some_and(|item| matches!(item.kind.as_str(), "movie" | "episode"));
                    if eligible || offline_panel.is_some() || matches!(nav.current(), Screen::Home { .. } | Screen::Error { .. } | Screen::Login { .. }) {
                        offline_click = offline::draw(ctx, offline_panel.as_ref(), eligible, offline_busy, &offline_saved, root);
                        if offline_panel.is_some() || offline_click.is_some() {
                            tapped = None;
                            sidebar_click = None;
                            field_tapped = false;
                        }
                    }
                }
            }
            if in_playback {
                if !mpv.has_video() {
                    draw::connecting(ctx, playback.as_ref().map(|p| p.item.title.as_str()).unwrap_or("Live"));
                } else if nav.picker.is_some() {
                    // Picker already drawn in draw().
                } else if quality_menu.is_some() {
                    const STEPS: [i32; 6] = [0, 20_000, 12_000, 8_000, 4_000, 2_000];
                    let labels: Vec<String> = STEPS
                        .iter()
                        .map(|n| {
                            if *n == 0 {
                                "Direct Play".into()
                            } else {
                                format!("{} Mbps", *n / 1000)
                            }
                        })
                        .collect();
                    let cur = STEPS.iter().position(|s| *s == quality).unwrap_or(0);
                    let (pick, back) = draw::choice_list(
                        ctx,
                        "Quality",
                        &labels,
                        quality_menu.unwrap(),
                        cur,
                    );
                    if back {
                        quality_menu = None;
                    } else if let Some(i) = pick {
                        quality_menu = Some(i);
                    }
                } else if play_settings.is_some() {
                    if let Some(pb) = &playback {
                        let audio = selected_track_label(&pb.item, plex::StreamKind::Audio);
                        let subs = selected_track_label(&pb.item, plex::StreamKind::Subtitle);
                        let (row, back) = draw::play_settings(
                            ctx,
                            &audio,
                            &subs,
                            mpv.sub_delay(),
                            &nav.quality_label(),
                            play_settings.unwrap(),
                        );
                        if back {
                            play_settings = None;
                        } else if let Some(row) = row {
                            play_settings = Some(row);
                        }
                    }
                } else if show_osd {
                    if let Some(pb) = &playback {
                        let live = pb.item.is_channel();
                        let logo = match (pb.item.thumb.as_deref().or(pb.item.art.as_deref()), client.as_ref()) {
                            (Some(src), Some(c)) => {
                                let url = c.image_url(src, 144, 80);
                                posters.get(&format!("{src}@osd"), &url).cloned()
                            }
                            _ => None,
                        };
                        osd_action = draw::osd(
                            ctx,
                            &pb.item.title,
                            pb.item.grandparent_title.as_deref(),
                            mpv.position_ms(),
                            mpv.duration_ms(),
                            mpv.is_paused(),
                            live,
                            osd_focus,
                            logo.as_ref(),
                            weather,
                        );
                    }
                }
            }
        });

        // A tap on the field is "I want to type": show the keyboard.
        if field_tapped {
            if let Some(cmd) = steam_keyboard.request_open() {
                keyboard::dispatch(cmd);
            }
        }

        // An OSD control maps onto the same actions the gamepad produces, so
        // touch and buttons cannot behave differently.
        if let Some(a) = osd_action {
            // Absolute seek has no `Action` equivalent, so it goes straight to
            // the player rather than being forced through the button vocabulary.
            if let draw::OsdAction::SeekTo(f) = a {
                let secs = mpv.duration_ms() as f64 / 1000.0 * f as f64;
                if let Err(e) = mpv.seek_absolute(secs) {
                    tracing::debug!("scrub seek failed: {e}");
                }
                osd_until = Some(Instant::now() + OSD_TIMEOUT);
            }
            match a {
                draw::OsdAction::Back => {
                    let _ = handle_playback_action(
                        Action::Back,
                        &mut mpv,
                        &mut nav,
                        &mut playback,
                        &mut osd_until,
                        &mut osd_focus,
                        false,
                        &mut play_settings,
                        client.as_ref(),
                        &rt,
                    );
                }
                draw::OsdAction::OpenSettings => {
                    let _ = pause_now(&mut mpv, &playback, client.as_ref(), &rt);
                    play_settings = Some(0);
                    osd_until = Some(Instant::now() + OSD_TIMEOUT);
                }
                draw::OsdAction::OpenSubs if playback.as_ref().is_some_and(|pb| pb.item.rating_key.is_empty()) => {
                    let _ = cycle_track(&mut mpv, player::TrackKind::Sub);
                    osd_until = Some(Instant::now() + OSD_TIMEOUT);
                }
                draw::OsdAction::OpenSubs => {
                    let _ = pause_now(&mut mpv, &playback, client.as_ref(), &rt);
                    if let Some(pb) = &playback {
                        nav.preplay = Some(pb.item.clone());
                        nav.picker = Some((plex::StreamKind::Subtitle, 0));
                    }
                    osd_until = Some(Instant::now() + OSD_TIMEOUT);
                }
                other => {
                    let action = match other {
                        draw::OsdAction::Back => Action::Back,
                        draw::OsdAction::PlayPause => Action::PlayPause,
                        draw::OsdAction::SeekBack => Action::SeekBack,
                        draw::OsdAction::SeekForward => Action::SeekForward,
                        draw::OsdAction::SeekTo(_)
                        | draw::OsdAction::OpenSettings
                        | draw::OsdAction::OpenSubs => Action::Info,
                    };
                    let osd_on = true;
                    handle_playback_action(
                        action,
                        &mut mpv,
                        &mut nav,
                        &mut playback,
                        &mut osd_until,
                        &mut osd_focus,
                        osd_on,
                        &mut play_settings,
                        client.as_ref(),
                        &rt,
                    )?;
                }
            }
        }
        let prims = egui_ctx.tessellate(out.shapes, out.pixels_per_point);
        if !in_playback {
            // No video underneath: clear, otherwise the last frame sticks.
            painter.clear([w, h], [0.04, 0.04, 0.05, 1.0]);
        }
        painter.paint_and_update_textures(
            [w, h],
            out.pixels_per_point,
            &prims,
            &out.textures_delta,
        );
        window.gl_swap_window();

        // Outside playback, slow down. With vsync the swap already blocks in
        // playback. While an animation is running, keep the loop fast — but
        // only for as long as it is running, so idle stays idle and the
        // battery argument for this whole app survives having motion in it.
        // egui asks for another frame while its own animations run (the focus
        // ring, the poster dimming). Ignoring that request would leave those
        // animations stepping at 15fps.
        let egui_busy = out
            .viewport_output
            .values()
            .any(|v| v.repaint_delay < Duration::from_millis(50));
        if !in_playback && !animating && !egui_busy {
            // Nothing moving and nothing in flight: a still screen does not
            // need 15fps either. The loop drops to 4fps after a few seconds
            // of no input, and any event wakes it on the next frame.
            let quiet = idle_since.elapsed() > DEEP_IDLE_AFTER
                && hero_due.is_none()
                && search_due.is_none()
                && status.is_empty();
            let target = if quiet { DEEP_IDLE_FRAME } else { IDLE_FRAME };
            if let Some(rest) = target.checked_sub(frame_start.elapsed()) {
                // SDL wakes immediately on a controller/keyboard event instead
                // of waiting for the idle frame timer. Preserve that first press.
                let timeout_ms = rest.as_nanos().div_ceil(1_000_000) as u32;
                if timeout_ms > 0 {
                    wake_event = pump.wait_event_timeout(timeout_ms);
                }
            }
        }
    }

    // One last report, so resume is correct after quitting. Live channels have
    // no resume point, so they are left alone.
    if let (Some(pb), Some(c)) = (
        playback.as_ref().filter(|pb| !pb.item.is_channel()),
        client.as_ref(),
    ) {
        let pos = report_position(pb, &mpv);
        rt.block_on(task::report(
            c.clone(),
            pb.item.clone(),
            PlayState::Stopped,
            pos,
        ));
    }
    mpv.stop();
    painter.destroy();
    if let Some(cmd) = steam_keyboard.shutdown() {
        keyboard::dispatch(cmd);
        // The URL is handed to Steam from a thread; give it a moment to start
        // before the process exits.
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

/// Do not persist a remote address with userinfo or a query token.
fn checkpoint_scope<'a>(profile: Option<&'a str>, client: Option<&Client>) -> Option<(&'a str, String)> {
    let profile = profile.filter(|id| !id.is_empty())?;
    let base = reqwest::Url::parse(client?.base()).ok()?;
    Some((profile, format!("{}{}", base.origin().ascii_serialization(), base.path())))
}

fn report_position(pb: &Playback, mpv: &Player) -> i64 {
    let position = mpv.position_ms();
    if position <= 0 && pb.recovery.remote() {
        pb.recovery.position()
    } else {
        position
    }
}

/// The screens with a free-text field, where the Steam keyboard is useful.
fn is_text_field(screen: &Screen) -> bool {
    matches!(screen, Screen::Search { .. } | Screen::City { .. })
}

/// Turns an `Intent` into network work. Returns true when the app should quit.
/// Both the gamepad and the pointer go through here, so they cannot diverge.
#[allow(clippy::too_many_arguments)]
fn dispatch(
    intent: Intent,
    nav: &mut Nav,
    client: &Option<Client>,
    dvr: &Option<(String, String)>,
    tx: &tokio::sync::mpsc::UnboundedSender<Msg>,
    rt: &tokio::runtime::Runtime,
    status: &mut String,
    quality: &mut i32,
    config_dir: &std::path::Path,
    http: &reqwest::Client,
    client_id: &str,
    account: &Option<String>,
) -> bool {
    // Profile work happens before a server is picked, so it cannot sit behind
    // the client guard: that is why the PIN screen did nothing on a fresh
    // start.
    match intent {
        Intent::UseProfile {
            uuid,
            title,
            pin,
            remember,
        } => {
            if status.starts_with("Switching") {
                return false;
            }
            let Some(token) = account.clone() else {
                *status = "Sign out to switch profile".into();
                return false;
            };
            *status = format!("Switching to {title}…");
            rt.spawn(task::use_profile(
                tx.clone(),
                http.clone(),
                client_id.to_string(),
                token,
                uuid,
                title,
                pin,
                remember,
            ));
            return false;
        }
        Intent::OpenProfiles => {
            match account {
                Some(token) => {
                    *status = "Loading profiles…".into();
                    rt.spawn(task::load_profiles(
                        tx.clone(),
                        http.clone(),
                        client_id.to_string(),
                        token.clone(),
                    ));
                }
                None => *status = "Sign out to switch profile".into(),
            }
            return false;
        }
        _ => {}
    }

    let Some(c) = client else {
        return matches!(intent, Intent::Quit);
    };
    match intent {
        Intent::None => {}
        Intent::Quit => return true,
        Intent::LoadSection(key) => {
            // The title travels with the request and comes back in `Msg::Items`,
            // so the screen does not depend on parallel state.
            let title = nav
                .sections
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.title.clone())
                .unwrap_or_default();
            *status = "Loading…".into();
            rt.spawn(task::load_section(tx.clone(), c.clone(), key, title));
        }
        Intent::OpenLiveTv => {
            *status = "Loading channels…".into();
            if let Some((epg, _)) = dvr.clone() {
                rt.spawn(task::load_channels(tx.clone(), c.clone(), epg));
            }
        }
        Intent::OpenCity => {
            nav.push(Screen::City {
                query: nav.city.clone(),
                hits: Vec::new(),
                grid: Grid::list(0),
            });
            return false;
        }
        Intent::SaveCity(city) => {
            plex::auth::save_city(config_dir, &city);
            nav.city = city.clone();
            nav.stack.pop();
            nav.sync_grid();
            *status = format!("Weather: {city}");
            rt.spawn(task::load_weather(tx.clone(), http.clone(), city));
            return false;
        }
        Intent::OpenSettings => {
            if !matches!(nav.current(), Screen::Settings { .. }) {
                nav.push(Screen::Settings {
                    grid: Grid::list(6),
                });
                nav.sync_grid();
            }
        }
        Intent::AddToSteam => {
            let line = add_to_steam();
            nav.steam_tile = if line.starts_with("Added") {
                "Added".into()
            } else if line.starts_with("Desktop") {
                "Desktop shortcut".into()
            } else {
                "Failed".into()
            };
            *status = line;
            return false;
        }
        Intent::SignOut => {
            // The token and the cached server both go; the main loop restarts
            // the PIN link, which it owns the http client for.
            if let Err(e) = plex::auth::clear_token() {
                tracing::warn!("token not cleared: {e}");
            }
            plex::auth::forget_server(config_dir);
            plex::auth::clear_default_profile(config_dir);
            nav.default_profile = None;
            nav.profile = None;
            let _ = tx.send(Msg::SignedOut);
            return false;
        }
        Intent::OpenProfiles | Intent::UseProfile { .. } => {}
        Intent::ForgetDefaultProfile => {
            plex::auth::clear_default_profile(config_dir);
            nav.default_profile = None;
            *status = "The app will ask on every start".into();
        }
        Intent::OpenSearch => {
            if !matches!(nav.current(), Screen::Search { .. }) {
                nav.push(Screen::Search {
                    grid: Grid::new(0, COLS),
                    query: String::new(),
                    results: Vec::new(),
                    searching: false,
                });
                nav.sync_grid();
            }
        }
        Intent::OpenRecordings => {
            *status = "Loading recordings…".into();
            rt.spawn(task::load_recordings(tx.clone(), c.clone()));
        }
        Intent::Record => {
            if let Some(ch) = nav.focused_item().cloned() {
                if let Some((_, dvr_key)) = dvr.clone() {
                    *status = format!("Recording {}…", ch.title);
                    rt.spawn(task::record(tx.clone(), c.clone(), dvr_key, ch));
                }
            }
        }
        Intent::CycleQuality => {
            const STEPS: [i32; 6] = [0, 20_000, 12_000, 8_000, 4_000, 2_000];
            let i = STEPS.iter().position(|s| *s == *quality).unwrap_or(0);
            *quality = STEPS[(i + 1) % STEPS.len()];
            nav.quality_kbps = *quality;
            plex::auth::save_quality(config_dir, *quality);
            *status = if *quality == 0 {
                "Quality: Direct Play".into()
            } else {
                format!("Quality: {} Mbps transcode", *quality / 1000)
            };
        }
        Intent::OpenPerson {
            id,
            name,
            role,
            thumb,
        } => {
            *status = "Loading…".into();
            rt.spawn(task::load_person(
                tx.clone(),
                c.clone(),
                id,
                name,
                role,
                thumb,
            ));
        }
        Intent::Geocode(_) => {}
        Intent::Search(_) => {
            // Queued by the caller and fired once typing pauses; a request per
            // keystroke would flood a remote server and the answers would
            // arrive out of order.
        }
        Intent::OpenPreplay(rating_key) => {
            *status = "Loading…".into();
            rt.spawn(task::load_preplay(tx.clone(), c.clone(), rating_key));
        }
        Intent::SetWatched {
            rating_key,
            watched,
        } => {
            *status = if watched {
                "Marked watched".into()
            } else {
                "Marked unwatched".into()
            };
            let c2 = c.clone();
            rt.spawn(async move {
                let r = if watched {
                    c2.mark_watched(&rating_key).await
                } else {
                    c2.mark_unwatched(&rating_key).await
                };
                if let Err(e) = r {
                    tracing::warn!("watched toggle failed: {e}");
                }
            });
        }
        Intent::SearchSubtitles { rating_key } => {
            *status = "Searching OpenSubtitles…".into();
            rt.spawn(task::search_subtitles(tx.clone(), c.clone(), rating_key));
        }
        Intent::DownloadSubtitle { rating_key, key } => {
            *status = "Downloading subtitle…".into();
            rt.spawn(task::download_subtitle(
                tx.clone(),
                c.clone(),
                rating_key,
                key,
            ));
        }
        Intent::SelectStream {
            part_id,
            kind,
            stream_id,
        } => {
            *status = match kind {
                plex::StreamKind::Audio => "Audio track changed".into(),
                plex::StreamKind::Subtitle => match stream_id {
                    Some(_) => "Subtitles on".to_string(),
                    None => "Subtitles off".to_string(),
                },
            };
            let c2 = c.clone();
            rt.spawn(async move {
                if let Err(e) = c2.select_stream(part_id, kind, stream_id).await {
                    tracing::warn!("stream select failed: {e}");
                }
            });
        }
        Intent::Watchlist(rating_key) => {
            *status = "Added to Watchlist".into();
            let c2 = c.clone();
            rt.spawn(async move {
                if let Err(e) = c2.add_to_watchlist(&rating_key).await {
                    tracing::warn!("watchlist failed: {e}");
                }
            });
        }
        Intent::LoadChildren(rating_key) => {
            *status = "Loading…".into();
            rt.spawn(task::load_children(tx.clone(), c.clone(), rating_key));
        }
        Intent::Play {
            rating_key,
            offset_ms,
        } => {
            // A second confirm while the first tune is in flight would start
            // another grab on the same tuner and neither stream would play.
            if *status == "Tuning…" || matches!(nav.current(), Screen::Playing) {
                return false;
            }
            // A channel is tuned, not opened: it has no file to resolve.
            if let Some(ch) = nav.focused_item().filter(|i| i.is_channel()).cloned() {
                if let Some((_, dvr_key)) = dvr.clone() {
                    *status = "Tuning…".into();
                    rt.spawn(task::tune(tx.clone(), c.clone(), dvr_key, Box::new(ch)));
                    return false;
                }
            }
            *status = "Starting…".into();
            rt.spawn(task::resolve_play(
                tx.clone(),
                c.clone(),
                rating_key,
                offset_ms,
                *quality,
            ));
        }
    }
    false
}

/// Advances to the next track of the given kind. For subtitles it also passes
/// through "off" — the most used option.
fn cycle_track(mpv: &mut Player, kind: player::TrackKind) -> Result<()> {
    let tracks: Vec<_> = mpv
        .tracks()
        .into_iter()
        .filter(|t| t.kind == kind)
        .collect();
    if tracks.is_empty() {
        return Ok(());
    }
    let current = tracks.iter().position(|t| t.selected);
    match (kind, current) {
        // Last subtitle track: turn them off.
        (player::TrackKind::Sub, Some(i)) if i + 1 >= tracks.len() => mpv.disable_subs(),
        (_, Some(i)) if i + 1 < tracks.len() => mpv.select_track(&tracks[i + 1]),
        // Nothing selected (or end of the audio cycle): first track.
        _ => mpv.select_track(&tracks[0]),
    }
}

/// Actions during playback. `true` = consumed, never reaches navigation.
#[allow(clippy::too_many_arguments)]
fn handle_playback_action(
    action: Action,
    mpv: &mut Player,
    nav: &mut Nav,
    playback: &mut Option<Playback>,
    osd_until: &mut Option<Instant>,
    osd_focus: &mut usize,
    osd_on: bool,
    play_settings: &mut Option<usize>,
    client: Option<&Client>,
    rt: &tokio::runtime::Runtime,
) -> Result<bool> {
    let bump_osd = |until: &mut Option<Instant>| *until = Some(Instant::now() + OSD_TIMEOUT);

    match action {
        Action::Left if osd_on => {
            *osd_focus = osd_focus.saturating_sub(1);
            bump_osd(osd_until);
            Ok(true)
        }
        Action::Right if osd_on => {
            *osd_focus = (*osd_focus + 1).min(4);
            bump_osd(osd_until);
            Ok(true)
        }
        Action::Confirm if !osd_on => {
            bump_osd(osd_until);
            if !mpv.is_paused() {
                let paused = mpv.toggle_pause()?;
                if let (Some(pb), Some(c)) = (playback.as_ref(), client) {
                    let state = if paused {
                        PlayState::Paused
                    } else {
                        PlayState::Playing
                    };
                    rt.spawn(task::report(
                        c.clone(),
                        pb.item.clone(),
                        state,
                        mpv.position_ms(),
                    ));
                }
            }
            Ok(true)
        }
        Action::Confirm => {
            match *osd_focus {
                0 => {
                    if let Err(e) = mpv.seek(-SEEK_STEP) {
                        tracing::debug!("seek: {e}");
                    }
                    bump_osd(osd_until);
                    Ok(true)
                }
                2 => {
                    if let Err(e) = mpv.seek(SEEK_STEP) {
                        tracing::debug!("seek: {e}");
                    }
                    bump_osd(osd_until);
                    Ok(true)
                }
                3 => {
                    if playback.as_ref().is_some_and(|pb| pb.item.rating_key.is_empty()) {
                        let _ = cycle_track(mpv, player::TrackKind::Sub);
                        bump_osd(osd_until);
                        return Ok(true);
                    }
                    if !mpv.is_paused() {
                        let _ = mpv.toggle_pause();
                    }
                    if let Some(pb) = playback.as_ref() {
                        nav.preplay = Some(pb.item.clone());
                        nav.picker = Some((plex::StreamKind::Subtitle, 0));
                    }
                    bump_osd(osd_until);
                    Ok(true)
                }
                4 => {
                    if !mpv.is_paused() {
                        let _ = mpv.toggle_pause();
                    }
                    *play_settings = Some(0);
                    bump_osd(osd_until);
                    Ok(true)
                }
                _ => {
                    let paused = mpv.toggle_pause()?;
                    bump_osd(osd_until);
                    if let (Some(pb), Some(c)) = (playback.as_ref(), client) {
                        let state = if paused {
                            PlayState::Paused
                        } else {
                            PlayState::Playing
                        };
                        rt.spawn(task::report(
                            c.clone(),
                            pb.item.clone(),
                            state,
                            mpv.position_ms(),
                        ));
                    }
                    Ok(true)
                }
            }
        }
        Action::PlayPause => {
            let paused = mpv.toggle_pause()?;
            bump_osd(osd_until);
            if let (Some(pb), Some(c)) = (playback.as_ref(), client) {
                let state = if paused {
                    PlayState::Paused
                } else {
                    PlayState::Playing
                };
                rt.spawn(task::report(
                    c.clone(),
                    pb.item.clone(),
                    state,
                    mpv.position_ms(),
                ));
            }
            Ok(true)
        }
        Action::SeekBack => {
            if let Err(e) = mpv.seek(-SEEK_STEP) {
                tracing::debug!("seek: {e}");
            }
            bump_osd(osd_until);
            Ok(true)
        }
        Action::SeekForward => {
            if let Err(e) = mpv.seek(SEEK_STEP) {
                tracing::debug!("seek: {e}");
            }
            bump_osd(osd_until);
            Ok(true)
        }
        Action::Info | Action::Left | Action::Right => {
            bump_osd(osd_until);
            Ok(true)
        }
        Action::Back if osd_on => {
            *osd_until = None;
            Ok(true)
        }
        Action::Back => {
            // Leaving the video: report position so resume works. Not for a
            // live channel, which has no position to come back to.
            if let (Some(pb), Some(c)) =
                (playback.as_ref().filter(|pb| !pb.item.is_channel()), client)
            {
                rt.spawn(task::report(
                    c.clone(),
                    pb.item.clone(),
                    PlayState::Stopped,
                    report_position(pb, mpv),
                ));
            }
            mpv.stop();
            *playback = None;
            *osd_until = None;
            nav.stack.pop();
            nav.sync_grid();
            Ok(true)
        }
        Action::Up | Action::Down => {
            bump_osd(osd_until);
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn selected_track_label(item: &Item, kind: plex::StreamKind) -> String {
    let (_, tracks) = item.tracks(kind);
    tracks
        .iter()
        .find(|t| t.selected)
        .and_then(|t| t.display_title.clone().or_else(|| t.language.clone()))
        .unwrap_or_else(|| {
            if kind == plex::StreamKind::Subtitle {
                "Off".into()
            } else {
                "Default".into()
            }
        })
}

fn pause_now(
    mpv: &mut Player,
    playback: &Option<Playback>,
    client: Option<&Client>,
    rt: &tokio::runtime::Runtime,
) -> Result<()> {
    if mpv.is_paused() {
        return Ok(());
    }
    let paused = mpv.toggle_pause()?;
    if let (Some(pb), Some(c)) = (playback.as_ref(), client) {
        rt.spawn(task::report(
            c.clone(),
            pb.item.clone(),
            if paused {
                PlayState::Paused
            } else {
                PlayState::Playing
            },
            mpv.position_ms(),
        ));
    }
    Ok(())
}

fn set_window_icon(window: &mut sdl2::video::Window) {
    const PNG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/icon.png"
    ));
    let Ok(img) = image::load_from_memory(PNG) else {
        return;
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut pixels = rgba.into_raw();
    let Ok(surface) = sdl2::surface::Surface::from_data(
        &mut pixels,
        w,
        h,
        w.saturating_mul(4),
        sdl2::pixels::PixelFormatEnum::RGBA32,
    ) else {
        return;
    };
    window.set_icon(surface);
}

/// Desktop entry plus, on SteamOS, a Gaming Mode library tile.
fn add_to_steam() -> String {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return format!("Cannot find this binary: {e}"),
    };
    let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) else {
        return "No home directory".into();
    };
    let apps = home.join(".local/share/applications");
    let icons = home.join(".local/share/icons/hicolor/256x256/apps");
    let _ = std::fs::create_dir_all(&apps);
    let _ = std::fs::create_dir_all(&icons);
    const PNG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/icon.png"
    ));
    let icon_path = icons.join("plex-deck.png");
    let _ = std::fs::write(&icon_path, PNG);
    let launch = {
        let wrap = home.join(".local/bin/plex-deck");
        if wrap.exists() {
            wrap
        } else {
            exe
        }
    };
    let desktop = apps.join("plex-deck.desktop");
    let body = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Plex Deck\n\
         Exec={}\n\
         Icon=plex-deck\n\
         Terminal=false\n\
         Categories=AudioVideo;Game;\n\
         StartupNotify=false\n",
        launch.display()
    );
    if let Err(e) = std::fs::write(&desktop, body) {
        return format!("Could not write shortcut: {e}");
    }
    match std::process::Command::new("steamos-add-to-steam")
        .arg(&launch)
        .status()
    {
        Ok(s) if s.success() => {
            "Added to Steam. Open Gaming Mode — Plex Deck is in the library. Proton off.".into()
        }
        Ok(_) | Err(_) => {
            "Desktop shortcut written. On the Deck, run steamos-add-to-steam on this binary, or Add a Non-Steam Game.".into()
        }
    }
}
