//! SDL gamepad/keyboard → abstract actions. The UI never sees buttons: that keeps it
//! testable without hardware and allows developing on the desktop with a keyboard.

pub mod pointer;
pub use pointer::Pointer;

use sdl2::controller::{Axis, Button};
use sdl2::event::Event;
use sdl2::keyboard::Keycode;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    PlayPause,
    SeekBack,
    SeekForward,
    Info,
    /// Start/Menu. Opens search.
    Menu,
    /// A character typed while a text field is active.
    Text(char),
    /// Backspace in a text field.
    Backspace,
    /// Shoulder buttons outside playback: move between sections.
    PrevSection,
    NextSection,
    Quit,
}

/// Which kind of device produced the last input. The Steam on-screen keyboard
/// is for gamepad and touch; someone typing on a real keyboard does not want it
/// covering half the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Keyboard,
    Gamepad,
    Pointer,
}

impl Source {
    /// The device behind an event, or `None` for events that say nothing about
    /// it (window, display and device-added events, stick drift).
    pub fn of(ev: &Event) -> Option<Source> {
        match ev {
            Event::KeyDown { .. } | Event::TextInput { .. } => Some(Source::Keyboard),
            Event::ControllerButtonDown { .. } => Some(Source::Gamepad),
            Event::ControllerAxisMotion { value, .. }
                if *value < -AXIS_DEADZONE || *value > AXIS_DEADZONE =>
            {
                Some(Source::Gamepad)
            }
            Event::MouseButtonDown { .. } | Event::FingerDown { .. } => Some(Source::Pointer),
            _ => None,
        }
    }
}

/// Analog stick only counts above this — the Deck's sticks have drift.
const AXIS_DEADZONE: i16 = 12_000;
/// First repeat after holding the direction.
const REPEAT_DELAY: Duration = Duration::from_millis(400);
/// Subsequent repeats.
const REPEAT_RATE: Duration = Duration::from_millis(90);

/// Translates events and handles repeat of held directions (D-pad and left stick).
pub struct Mapper {
    /// While a text field is open, letter keys are characters rather than
    /// shortcuts. Without this, typing "q" in a search box quits the app.
    text_mode: bool,
    held: Option<(Action, Instant, bool)>, // (direction, next fire, already repeated)
    axis_dir: Option<Action>,
}

impl Default for Mapper {
    fn default() -> Self {
        Self::new()
    }
}

impl Mapper {
    pub fn new() -> Self {
        Self {
            text_mode: false,
            held: None,
            axis_dir: None,
        }
    }

    /// Converts an SDL event into zero or one action.
    /// Switches between shortcut keys and text entry.
    pub fn set_text_mode(&mut self, on: bool) {
        self.text_mode = on;
    }

    pub fn map(&mut self, ev: &Event) -> Option<Action> {
        // Text first: on a Deck the Steam overlay keyboard delivers real key
        // events, so no in-app keyboard is needed.
        if self.text_mode {
            match ev {
                Event::TextInput { text, .. } => {
                    return text.chars().next().map(Action::Text);
                }
                Event::KeyDown {
                    keycode: Some(k), ..
                } => {
                    if *k == Keycode::Backspace {
                        return Some(Action::Backspace);
                    }
                    // Escape and Return still navigate out of the field.
                    if *k == Keycode::Escape {
                        return Some(Action::Back);
                    }
                    if *k == Keycode::Return {
                        return Some(Action::Confirm);
                    }
                    // Arrows are never text: swallowing them left the on-screen
                    // keypad unreachable from a keyboard.
                    match *k {
                        Keycode::Up => return Some(Action::Up),
                        Keycode::Down => return Some(Action::Down),
                        Keycode::Left => return Some(Action::Left),
                        Keycode::Right => return Some(Action::Right),
                        _ => {}
                    }
                    // Everything else is swallowed: a letter must not trigger
                    // a shortcut while the user is typing.
                    return None;
                }
                _ => {}
            }
        }

        match ev {
            Event::Quit { .. } => Some(Action::Quit),

            Event::ControllerButtonDown { button, .. } => {
                let a = match button {
                    Button::DPadUp => Action::Up,
                    Button::DPadDown => Action::Down,
                    Button::DPadLeft => Action::Left,
                    Button::DPadRight => Action::Right,
                    Button::A => Action::Confirm,
                    Button::B => Action::Back,
                    Button::X => Action::PlayPause,
                    Button::Y => Action::Info,
                    // Shoulders mean "jump sideways": seek within a video,
                    // move between sections while browsing. The app resolves
                    // which, since only it knows whether playback is on.
                    Button::LeftShoulder => Action::SeekBack,
                    Button::RightShoulder => Action::SeekForward,
                    Button::Start => Action::Menu,
                    _ => return None,
                };
                if is_direction(a) {
                    self.press(a);
                }
                Some(a)
            }

            Event::ControllerButtonUp { button, .. } => {
                if matches!(
                    button,
                    Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight
                ) {
                    self.held = None;
                }
                None
            }

            // Left stick navigates like the D-pad. Fires on crossing the deadzone,
            // not continuously, otherwise the focus flies.
            Event::ControllerAxisMotion { axis, value, .. } => {
                let dir = match axis {
                    Axis::LeftY if *value < -AXIS_DEADZONE => Some(Action::Up),
                    Axis::LeftY if *value > AXIS_DEADZONE => Some(Action::Down),
                    Axis::LeftX if *value < -AXIS_DEADZONE => Some(Action::Left),
                    Axis::LeftX if *value > AXIS_DEADZONE => Some(Action::Right),
                    Axis::LeftX | Axis::LeftY => None,
                    _ => return None,
                };
                if dir == self.axis_dir {
                    return None;
                }
                self.axis_dir = dir;
                match dir {
                    Some(a) => {
                        self.press(a);
                        Some(a)
                    }
                    None => {
                        self.held = None;
                        None
                    }
                }
            }

            Event::KeyDown {
                keycode: Some(k),
                repeat: false,
                ..
            } => {
                // `Keycode` is a struct with associated constants, not an enum,
                // so we compare instead of matching with patterns.
                let k = *k;
                let a = if k == Keycode::Up {
                    Action::Up
                } else if k == Keycode::Down {
                    Action::Down
                } else if k == Keycode::Left {
                    Action::SeekBack
                } else if k == Keycode::Right {
                    Action::SeekForward
                } else if k == Keycode::Return {
                    Action::Confirm
                } else if k == Keycode::Backspace || k == Keycode::Escape {
                    Action::Back
                } else if k == Keycode::Space {
                    Action::PlayPause
                } else if k == Keycode::I {
                    Action::Info
                } else if k == Keycode::Q {
                    Action::Quit
                } else {
                    return None;
                };
                if is_direction(a) {
                    self.press(a);
                }
                Some(a)
            }

            Event::KeyUp { .. } => {
                self.held = None;
                None
            }

            _ => None,
        }
    }

    /// Call once per frame: returns the repeated action if the direction is held.
    pub fn tick(&mut self, now: Instant) -> Option<Action> {
        let (action, due, _) = self.held?;
        if now < due {
            return None;
        }
        self.held = Some((action, now + REPEAT_RATE, true));
        Some(action)
    }

    fn press(&mut self, a: Action) {
        self.held = Some((a, Instant::now() + REPEAT_DELAY, false));
    }
}

fn is_direction(a: Action) -> bool {
    matches!(a, Action::Up | Action::Down | Action::Left | Action::Right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn btn_down(button: Button) -> Event {
        Event::ControllerButtonDown {
            timestamp: 0,
            which: 0,
            button,
        }
    }

    fn axis(axis: Axis, value: i16) -> Event {
        Event::ControllerAxisMotion {
            timestamp: 0,
            which: 0,
            axis,
            value,
        }
    }

    #[test]
    fn gamepad_buttons_map_to_actions() {
        let mut m = Mapper::new();
        assert_eq!(m.map(&btn_down(Button::A)), Some(Action::Confirm));
        assert_eq!(m.map(&btn_down(Button::B)), Some(Action::Back));
        assert_eq!(m.map(&btn_down(Button::DPadDown)), Some(Action::Down));
        assert_eq!(
            m.map(&btn_down(Button::RightShoulder)),
            Some(Action::SeekForward)
        );
        // Start is Menu by platform convention, not an unmapped button.
        assert_eq!(m.map(&btn_down(Button::Start)), Some(Action::Menu));
        // Genuinely unmapped buttons are ignored, not errors.
        assert_eq!(m.map(&btn_down(Button::Guide)), None);
    }

    #[test]
    fn stick_fires_once_per_crossing_not_continuously() {
        let mut m = Mapper::new();
        assert_eq!(m.map(&axis(Axis::LeftY, 30_000)), Some(Action::Down));
        // Still tilted: nothing new.
        assert_eq!(m.map(&axis(Axis::LeftY, 32_000)), None);
        // Back to center, then tilt again.
        assert_eq!(m.map(&axis(Axis::LeftY, 0)), None);
        assert_eq!(m.map(&axis(Axis::LeftY, 30_000)), Some(Action::Down));
    }

    #[test]
    fn deadzone_ignores_drift() {
        let mut m = Mapper::new();
        assert_eq!(m.map(&axis(Axis::LeftX, 5_000)), None);
        assert_eq!(m.map(&axis(Axis::LeftY, -8_000)), None);
    }

    #[test]
    fn held_direction_repeats_only_after_delay() {
        let mut m = Mapper::new();
        m.map(&btn_down(Button::DPadDown));
        let t0 = Instant::now();
        // Before the initial delay: no repeat.
        assert_eq!(m.tick(t0), None);
        // After the delay: repeats.
        assert_eq!(
            m.tick(t0 + REPEAT_DELAY + Duration::from_millis(10)),
            Some(Action::Down)
        );
        // Releasing stops the repeat.
        m.map(&Event::ControllerButtonUp {
            timestamp: 0,
            which: 0,
            button: Button::DPadDown,
        });
        assert_eq!(m.tick(t0 + Duration::from_secs(5)), None);
    }

    fn text(t: &str) -> Event {
        Event::TextInput {
            timestamp: 0,
            window_id: 0,
            text: t.to_string(),
        }
    }

    /// Without text mode, typing "q" in a search box would quit the app.
    #[test]
    fn text_mode_swallows_shortcut_keys() {
        let mut m = Mapper::new();
        let q = Event::KeyDown {
            timestamp: 0,
            window_id: 0,
            keycode: Some(Keycode::Q),
            scancode: None,
            keymod: sdl2::keyboard::Mod::empty(),
            repeat: false,
        };
        assert_eq!(m.map(&q), Some(Action::Quit), "a shortcut by default");

        m.set_text_mode(true);
        assert_eq!(m.map(&q), None, "but never while typing");
    }

    #[test]
    fn text_mode_delivers_characters() {
        let mut m = Mapper::new();
        m.set_text_mode(true);
        assert_eq!(m.map(&text("a")), Some(Action::Text('a')));
        // Accented input arrives as a composed character.
        assert_eq!(m.map(&text("ã")), Some(Action::Text('ã')));
    }

    #[test]
    fn text_mode_keeps_backspace_escape_and_enter() {
        let mut m = Mapper::new();
        m.set_text_mode(true);
        let key = |k| Event::KeyDown {
            timestamp: 0,
            window_id: 0,
            keycode: Some(k),
            scancode: None,
            keymod: sdl2::keyboard::Mod::empty(),
            repeat: false,
        };
        assert_eq!(m.map(&key(Keycode::Backspace)), Some(Action::Backspace));
        assert_eq!(m.map(&key(Keycode::Escape)), Some(Action::Back));
        assert_eq!(m.map(&key(Keycode::Return)), Some(Action::Confirm));
    }

    #[test]
    fn the_gamepad_still_works_while_typing() {
        // The Deck's keyboard is on screen, but the D-pad must still move the
        // focus through whatever results are showing.
        let mut m = Mapper::new();
        m.set_text_mode(true);
        assert_eq!(m.map(&btn_down(Button::DPadDown)), Some(Action::Down));
        assert_eq!(m.map(&btn_down(Button::A)), Some(Action::Confirm));
    }

    #[test]
    fn source_tells_keyboard_gamepad_and_pointer_apart() {
        assert_eq!(Source::of(&text("a")), Some(Source::Keyboard));
        assert_eq!(
            Source::of(&Event::KeyDown {
                timestamp: 0,
                window_id: 0,
                keycode: Some(Keycode::A),
                scancode: None,
                keymod: sdl2::keyboard::Mod::empty(),
                repeat: false,
            }),
            Some(Source::Keyboard)
        );
        assert_eq!(Source::of(&btn_down(Button::A)), Some(Source::Gamepad));
        assert_eq!(
            Source::of(&Event::MouseButtonDown {
                timestamp: 0,
                window_id: 0,
                which: 0,
                mouse_btn: sdl2::mouse::MouseButton::Left,
                clicks: 1,
                x: 0,
                y: 0,
            }),
            Some(Source::Pointer)
        );
    }

    #[test]
    fn stick_drift_does_not_count_as_gamepad_use() {
        assert_eq!(Source::of(&axis(Axis::LeftX, 5_000)), None);
        assert_eq!(
            Source::of(&axis(Axis::LeftX, 30_000)),
            Some(Source::Gamepad)
        );
    }

    #[test]
    fn minimum_stick_axis_value_counts_as_gamepad_use() {
        assert_eq!(
            Source::of(&axis(Axis::LeftX, i16::MIN)),
            Some(Source::Gamepad)
        );
    }

    #[test]
    fn keyboard_mirrors_gamepad() {
        let mut m = Mapper::new();
        let key = |k| Event::KeyDown {
            timestamp: 0,
            window_id: 0,
            keycode: Some(k),
            scancode: None,
            keymod: sdl2::keyboard::Mod::empty(),
            repeat: false,
        };
        assert_eq!(m.map(&key(Keycode::Return)), Some(Action::Confirm));
        assert_eq!(m.map(&key(Keycode::Escape)), Some(Action::Back));
        assert_eq!(m.map(&key(Keycode::Space)), Some(Action::PlayPause));
    }
}
