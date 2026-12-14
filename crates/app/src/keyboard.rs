//! The Steam on-screen keyboard, for the search and city fields.
//!
//! The keyboard is opened through Steam's own deep link, the same one Steam+X
//! uses. It works for non-Steam shortcuts (no app id needed) and it types by
//! injecting real key events, which SDL turns into `TextInput`. So the app only
//! has to decide *when* to show it:
//!
//! * a text field comes up, and the last input was a gamepad or touch (not a
//!   physical keyboard), and we are in Gaming Mode;
//! * the player presses Y or taps the field, in case the keyboard was dismissed;
//! * it closes when the field goes away.
//!
//! `PLEX_DECK_STEAM_KEYBOARD=always|off` overrides the detection.

use input::Source;
use std::process::{Child, Command};

const OPEN_URL: &str = "steam://open/keyboard?XPosition=0&YPosition=0&Width=0&Height=0&Mode=0";
const CLOSE_URL: &str = "steam://close/keyboard";

/// What to tell Steam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Open,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Gaming Mode only, and not while someone is typing on a real keyboard.
    Auto,
    /// Whenever a field comes up, wherever we run.
    Always,
    Off,
}

impl Mode {
    fn parse(value: Option<&str>) -> Self {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("always" | "on" | "1" | "true") => Mode::Always,
            Some("off" | "never" | "0" | "false") => Mode::Off,
            _ => Mode::Auto,
        }
    }
}

/// Gaming Mode runs the app inside gamescope's session. Steam sets
/// `SteamGamepadUI=1` there and the session reports `XDG_CURRENT_DESKTOP=gamescope`;
/// Desktop Mode has neither (`SteamDeck=1` alone is set in both, so it says nothing).
fn in_gaming_mode(get: &impl Fn(&str) -> Option<String>) -> bool {
    get("SteamGamepadUI").as_deref() == Some("1")
        || get("XDG_CURRENT_DESKTOP").as_deref() == Some("gamescope")
}

pub struct OnScreenKeyboard {
    mode: Mode,
    gaming: bool,
    field_up: bool,
    open: bool,
}

impl OnScreenKeyboard {
    pub fn from_env() -> Self {
        Self::new(&|name| std::env::var(name).ok())
    }

    fn new(get: &impl Fn(&str) -> Option<String>) -> Self {
        Self {
            mode: Mode::parse(get("PLEX_DECK_STEAM_KEYBOARD").as_deref()),
            gaming: in_gaming_mode(get),
            field_up: false,
            open: false,
        }
    }

    pub fn enabled(&self) -> bool {
        match self.mode {
            Mode::Off => false,
            Mode::Always => true,
            Mode::Auto => self.gaming,
        }
    }

    /// Call once per frame. `field_up` is whether a text field is on screen,
    /// `source` the device behind the most recent input.
    pub fn update(&mut self, field_up: bool, source: Source) -> Option<Cmd> {
        let rising = field_up && !self.field_up;
        let falling = !field_up && self.field_up;
        self.field_up = field_up;
        if rising && self.enabled() && (self.mode == Mode::Always || source != Source::Keyboard) {
            self.open = true;
            return Some(Cmd::Open);
        }
        if falling && self.open {
            self.open = false;
            return Some(Cmd::Close);
        }
        None
    }

    /// Y or a tap on the field: show the keyboard again even if it was dismissed
    /// or never opened because a physical keyboard was in use.
    pub fn request_open(&mut self) -> Option<Cmd> {
        if self.field_up && self.enabled() {
            self.open = true;
            return Some(Cmd::Open);
        }
        None
    }

    /// On exit, so the keyboard does not outlive the app.
    pub fn shutdown(&mut self) -> Option<Cmd> {
        self.update(false, Source::Gamepad)
    }
}

fn spawn(program: &str, args: &[&str]) -> std::io::Result<Child> {
    Command::new(program)
        .args(args)
        // Steam preloads its overlay into every game; a preloaded child of
        // xdg-open misbehaves.
        .env_remove("LD_PRELOAD")
        .spawn()
}

/// Sends the command to Steam without blocking the frame loop. `xdg-open`
/// hands the `steam://` URL to the running Steam; if that fails, `steam
/// -ifrunning` does the same job.
pub fn dispatch(cmd: Cmd) {
    let url = match cmd {
        Cmd::Open => OPEN_URL,
        Cmd::Close => CLOSE_URL,
    };
    std::thread::spawn(move || {
        let ok = |child: std::io::Result<Child>| {
            child
                .and_then(|mut c| c.wait())
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if ok(spawn("xdg-open", &[url])) {
            return;
        }
        if !ok(spawn("steam", &["-ifrunning", url])) {
            tracing::warn!("could not reach Steam to {cmd:?} the on-screen keyboard");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn kb(env: &[(&str, &str)]) -> OnScreenKeyboard {
        let map: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        OnScreenKeyboard::new(&|name| map.get(name).cloned())
    }

    fn gaming() -> OnScreenKeyboard {
        kb(&[("SteamGamepadUI", "1")])
    }

    #[test]
    fn the_deep_links_are_what_steam_plus_x_uses() {
        // All-zero geometry is Steam+X; Mode=0 is single line, Enter dismisses.
        assert_eq!(
            OPEN_URL,
            "steam://open/keyboard?XPosition=0&YPosition=0&Width=0&Height=0&Mode=0"
        );
        assert_eq!(CLOSE_URL, "steam://close/keyboard");
    }

    #[test]
    fn gaming_mode_is_detected_from_the_steam_and_session_env() {
        assert!(gaming().enabled());
        assert!(kb(&[("XDG_CURRENT_DESKTOP", "gamescope")]).enabled());
    }

    #[test]
    fn desktop_mode_does_not_open_it() {
        // SteamDeck=1 is set in Desktop Mode too, so it proves nothing.
        assert!(!kb(&[("SteamDeck", "1"), ("XDG_CURRENT_DESKTOP", "KDE")]).enabled());
        assert!(!kb(&[]).enabled());
    }

    #[test]
    fn the_override_wins_over_detection() {
        assert!(kb(&[("PLEX_DECK_STEAM_KEYBOARD", "always")]).enabled());
        assert!(!kb(&[("PLEX_DECK_STEAM_KEYBOARD", "off"), ("SteamGamepadUI", "1")]).enabled());
        assert!(kb(&[
            ("PLEX_DECK_STEAM_KEYBOARD", "auto"),
            ("SteamGamepadUI", "1")
        ])
        .enabled());
    }

    #[test]
    fn opens_when_a_field_appears_and_closes_when_it_goes() {
        let mut k = gaming();
        assert_eq!(k.update(false, Source::Gamepad), None);
        assert_eq!(k.update(true, Source::Gamepad), Some(Cmd::Open));
        // Staying on the field asks for nothing more.
        assert_eq!(k.update(true, Source::Gamepad), None);
        assert_eq!(k.update(false, Source::Gamepad), Some(Cmd::Close));
        assert_eq!(k.update(false, Source::Gamepad), None);
    }

    #[test]
    fn touch_opens_it_too() {
        let mut k = gaming();
        assert_eq!(k.update(true, Source::Pointer), Some(Cmd::Open));
    }

    #[test]
    fn a_physical_keyboard_keeps_it_closed_until_asked() {
        let mut k = gaming();
        assert_eq!(k.update(true, Source::Keyboard), None);
        // Nothing was opened, so leaving has nothing to close.
        assert_eq!(k.update(false, Source::Keyboard), None);
        assert_eq!(k.update(true, Source::Keyboard), None);
        assert_eq!(k.request_open(), Some(Cmd::Open));
        assert_eq!(k.update(false, Source::Gamepad), Some(Cmd::Close));
    }

    #[test]
    fn always_mode_ignores_the_input_device() {
        let mut k = kb(&[("PLEX_DECK_STEAM_KEYBOARD", "always")]);
        assert_eq!(k.update(true, Source::Keyboard), Some(Cmd::Open));
    }

    #[test]
    fn a_request_needs_a_field_on_screen() {
        let mut k = gaming();
        assert_eq!(k.request_open(), None);
        k.update(true, Source::Gamepad);
        assert_eq!(k.request_open(), Some(Cmd::Open));
    }

    #[test]
    fn off_mode_never_opens_anything() {
        let mut k = kb(&[("PLEX_DECK_STEAM_KEYBOARD", "off"), ("SteamGamepadUI", "1")]);
        assert_eq!(k.update(true, Source::Gamepad), None);
        assert_eq!(k.request_open(), None);
        assert_eq!(k.update(false, Source::Gamepad), None);
    }

    #[test]
    fn shutdown_closes_an_open_keyboard_once() {
        let mut k = gaming();
        k.update(true, Source::Gamepad);
        assert_eq!(k.shutdown(), Some(Cmd::Close));
        assert_eq!(k.shutdown(), None);
    }
}
