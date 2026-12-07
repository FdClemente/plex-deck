//! SDL mouse and touch → egui pointer events.
//!
//! Separate from `Action` on purpose: the gamepad drives an abstract focus
//! model, while a pointer addresses a position on screen. Collapsing the two
//! would force every widget to know about coordinates.

use sdl2::event::Event;
use sdl2::mouse::MouseButton;

/// Collects pointer events for one frame.
#[derive(Default)]
pub struct Pointer {
    events: Vec<egui::Event>,
    pos: egui::Pos2,
    /// Touch down position, to tell a tap from a drag (scroll).
    touch_start: Option<egui::Pos2>,
}

/// A touch that moved further than this is a scroll, not a tap. Fingers are
/// never perfectly still, so a strict equality test would lose most taps.
const TAP_SLOP: f32 = 16.0;

impl Pointer {
    pub fn new() -> Self {
        Self::default()
    }

    /// `ppp` converts physical pixels to the logical points egui lays out in.
    pub fn handle(&mut self, ev: &Event, ppp: f32, screen: egui::Vec2) {
        match ev {
            Event::MouseMotion { x, y, .. } => {
                self.pos = egui::pos2(*x as f32 / ppp, *y as f32 / ppp);
                self.events.push(egui::Event::PointerMoved(self.pos));
            }

            Event::MouseButtonDown {
                mouse_btn, x, y, ..
            }
            | Event::MouseButtonUp {
                mouse_btn, x, y, ..
            } => {
                let Some(button) = map_button(*mouse_btn) else {
                    return;
                };
                self.pos = egui::pos2(*x as f32 / ppp, *y as f32 / ppp);
                self.events.push(egui::Event::PointerButton {
                    pos: self.pos,
                    button,
                    pressed: matches!(ev, Event::MouseButtonDown { .. }),
                    modifiers: egui::Modifiers::default(),
                });
            }

            Event::MouseWheel { x, y, .. } => {
                // SDL reports wheel notches; egui wants points.
                self.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(*x as f32, *y as f32),
                    modifiers: egui::Modifiers::default(),
                });
            }

            // Touch coordinates are normalized 0..1, not pixels.
            Event::FingerDown { x, y, .. } => {
                let p = egui::pos2(x * screen.x, y * screen.y);
                self.touch_start = Some(p);
                self.pos = p;
                // Move first: egui needs the pointer at the spot before the
                // press, or the click lands wherever the cursor last was.
                self.events.push(egui::Event::PointerMoved(p));
                self.events.push(egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                });
            }

            Event::FingerMotion { x, y, .. } => {
                let p = egui::pos2(x * screen.x, y * screen.y);
                self.pos = p;
                self.events.push(egui::Event::PointerMoved(p));
            }

            Event::FingerUp { x, y, .. } => {
                let p = egui::pos2(x * screen.x, y * screen.y);
                let dragged = self
                    .touch_start
                    .map(|s| s.distance(p) > TAP_SLOP)
                    .unwrap_or(false);
                self.touch_start = None;
                self.events.push(egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                });
                if dragged {
                    // Was a scroll: take the pointer away so no widget under
                    // the finger counts it as a click.
                    self.events.push(egui::Event::PointerGone);
                }
            }

            _ => {}
        }
    }

    /// Drains the events collected this frame.
    pub fn take(&mut self) -> Vec<egui::Event> {
        std::mem::take(&mut self.events)
    }
}

fn map_button(b: MouseButton) -> Option<egui::PointerButton> {
    match b {
        MouseButton::Left => Some(egui::PointerButton::Primary),
        MouseButton::Right => Some(egui::PointerButton::Secondary),
        MouseButton::Middle => Some(egui::PointerButton::Middle),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: egui::Vec2 = egui::vec2(1280.0, 800.0);

    fn finger(up: bool, x: f32, y: f32) -> Event {
        let (touch_id, finger_id, pressure, dx, dy) = (0, 0, 1.0, 0.0, 0.0);
        if up {
            Event::FingerUp {
                timestamp: 0,
                touch_id,
                finger_id,
                x,
                y,
                dx,
                dy,
                pressure,
            }
        } else {
            Event::FingerDown {
                timestamp: 0,
                touch_id,
                finger_id,
                x,
                y,
                dx,
                dy,
                pressure,
            }
        }
    }

    #[test]
    fn mouse_click_becomes_a_pointer_button() {
        let mut p = Pointer::new();
        p.handle(
            &Event::MouseButtonDown {
                timestamp: 0,
                window_id: 0,
                which: 0,
                mouse_btn: MouseButton::Left,
                clicks: 1,
                x: 100,
                y: 200,
            },
            1.0,
            SCREEN,
        );
        let evs = p.take();
        assert!(matches!(
            evs[0],
            egui::Event::PointerButton {
                pressed: true,
                button: egui::PointerButton::Primary,
                ..
            }
        ));
        assert!(p.take().is_empty(), "taking twice must not repeat events");
    }

    #[test]
    fn hidpi_scales_coordinates_to_points() {
        let mut p = Pointer::new();
        p.handle(
            &Event::MouseMotion {
                timestamp: 0,
                window_id: 0,
                which: 0,
                mousestate: sdl2::mouse::MouseState::from_sdl_state(0),
                x: 200,
                y: 400,
                xrel: 0,
                yrel: 0,
            },
            2.0,
            SCREEN,
        );
        match p.take()[0] {
            // 200 physical pixels at 2x is 100 logical points.
            egui::Event::PointerMoved(pos) => assert_eq!(pos, egui::pos2(100.0, 200.0)),
            ref e => panic!("unexpected {e:?}"),
        }
    }

    #[test]
    fn touch_uses_normalized_coordinates() {
        let mut p = Pointer::new();
        p.handle(&finger(false, 0.5, 0.25), 1.0, SCREEN);
        match p.take()[0] {
            egui::Event::PointerMoved(pos) => assert_eq!(pos, egui::pos2(640.0, 200.0)),
            ref e => panic!("unexpected {e:?}"),
        }
    }

    #[test]
    fn a_still_touch_is_a_tap() {
        let mut p = Pointer::new();
        p.handle(&finger(false, 0.5, 0.5), 1.0, SCREEN);
        p.take();
        p.handle(&finger(true, 0.5, 0.5), 1.0, SCREEN);
        let evs = p.take();
        assert!(
            !evs.iter().any(|e| matches!(e, egui::Event::PointerGone)),
            "a tap must reach the widget as a click"
        );
    }

    #[test]
    fn a_dragged_touch_is_a_scroll_not_a_click() {
        let mut p = Pointer::new();
        p.handle(&finger(false, 0.5, 0.2), 1.0, SCREEN);
        p.take();
        // Far down the screen: well past the slop.
        p.handle(&finger(true, 0.5, 0.8), 1.0, SCREEN);
        let evs = p.take();
        assert!(
            evs.iter().any(|e| matches!(e, egui::Event::PointerGone)),
            "a drag must not activate whatever sat under the finger"
        );
    }
}
