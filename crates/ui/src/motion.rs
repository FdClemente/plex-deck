//! Motion that pays for itself.
//!
//! This app idles at ~15fps to save battery, so animation cannot mean "repaint
//! forever". Every animated value here decays toward its target and reports
//! when it has settled; the frame loop only runs fast while something is
//! actually moving, then drops back to idle.

/// Exponential ease toward a target. Frame-rate independent: the same motion
/// at 15fps and 60fps, which matters because this app switches between them.
#[derive(Debug, Clone, Copy)]
pub struct Eased {
    current: f32,
    target: f32,
    /// Seconds to cover ~63% of the remaining distance.
    tau: f32,
}

/// Below this, the eye cannot tell the difference and we stop redrawing. The
/// value is in the same units as whatever is being animated (pixels, or 0-1).
const REST: f32 = 0.004;

impl Eased {
    pub fn new(value: f32, tau: f32) -> Self {
        Self {
            current: value,
            target: value,
            tau: tau.max(0.001),
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Jumps straight to a value with no animation. Used when content changes
    /// underneath: easing from a stale position looks like a glitch, not a
    /// transition.
    pub fn jump_to(&mut self, value: f32) {
        self.current = value;
        self.target = value;
    }

    pub fn value(&self) -> f32 {
        self.current
    }

    /// Advances by `dt` seconds. Returns true while still moving, which is what
    /// the frame loop uses to decide whether to keep running fast.
    pub fn tick(&mut self, dt: f32) -> bool {
        let delta = self.target - self.current;
        if delta.abs() < REST {
            self.current = self.target;
            return false;
        }
        // 1 - e^(-dt/tau): the fraction of the remaining distance to cover in
        // this frame. Independent of how long the frame took.
        let t = 1.0 - (-dt / self.tau).exp();
        self.current += delta * t;
        true
    }

    pub fn is_moving(&self) -> bool {
        (self.target - self.current).abs() >= REST
    }
}

/// Durations, as time constants. Short enough that navigation never feels
/// gated on an animation finishing.
pub mod tau {
    /// Focus ring and selection: must feel immediate under a thumb.
    pub const FOCUS: f32 = 0.055;
    /// Screens arriving and leaving.
    pub const SCREEN: f32 = 0.085;
    /// Artwork and scrims fading in.
    pub const FADE: f32 = 0.11;
}

/// A screen entering: content rises slightly and fades in. One authored
/// moment, used everywhere, rather than a different effect per screen.
#[derive(Debug, Clone, Copy)]
pub struct ScreenEnter {
    progress: Eased,
}

impl Default for ScreenEnter {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenEnter {
    pub fn new() -> Self {
        let mut progress = Eased::new(0.0, tau::SCREEN);
        progress.set_target(1.0);
        Self { progress }
    }

    /// Restarts the entrance, for when the screen's content is replaced.
    pub fn restart(&mut self) {
        self.progress.jump_to(0.0);
        self.progress.set_target(1.0);
    }

    pub fn tick(&mut self, dt: f32) -> bool {
        self.progress.tick(dt)
    }

    /// 0 to 1.
    pub fn t(&self) -> f32 {
        self.progress.value().clamp(0.0, 1.0)
    }

    /// How far to offset content vertically, in points. Small: a big slide
    /// reads as the interface being slow.
    pub fn offset_y(&self) -> f32 {
        (1.0 - self.t()) * 14.0
    }

    /// Opacity as egui wants it.
    pub fn alpha(&self) -> f32 {
        self.t()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_toward_the_target_and_stops() {
        let mut e = Eased::new(0.0, 0.08);
        e.set_target(1.0);

        let mut frames = 0;
        while e.tick(1.0 / 60.0) {
            frames += 1;
            assert!(frames < 600, "never settled: it would repaint forever");
        }
        assert_eq!(e.value(), 1.0, "settles exactly on the target, not near it");
        assert!(!e.is_moving());
    }

    /// The reason for the exponential form: this app runs at 15fps idle and
    /// 60fps in playback, and the motion must not change speed with it.
    #[test]
    fn is_frame_rate_independent() {
        let mut slow = Eased::new(0.0, 0.1);
        let mut fast = Eased::new(0.0, 0.1);
        slow.set_target(1.0);
        fast.set_target(1.0);

        // A quarter second, in 15fps steps and in 60fps steps.
        for _ in 0..4 {
            slow.tick(1.0 / 15.0);
        }
        for _ in 0..15 {
            fast.tick(1.0 / 60.0);
        }
        assert!(
            (slow.value() - fast.value()).abs() < 0.02,
            "15fps gave {} but 60fps gave {}",
            slow.value(),
            fast.value()
        );
    }

    #[test]
    fn a_resting_value_reports_no_work() {
        let mut e = Eased::new(0.5, 0.08);
        assert!(
            !e.tick(1.0 / 60.0),
            "an idle value must not force a repaint"
        );
        assert!(!e.is_moving());
    }

    #[test]
    fn jump_to_skips_the_animation() {
        let mut e = Eased::new(0.0, 0.08);
        e.set_target(1.0);
        e.tick(1.0 / 60.0);
        e.jump_to(0.0);
        assert_eq!(e.value(), 0.0);
        assert!(!e.is_moving(), "a jump leaves nothing to animate");
    }

    #[test]
    fn a_long_frame_does_not_overshoot() {
        // A stall, a resumed-from-sleep Deck, or a slow first frame.
        let mut e = Eased::new(0.0, 0.08);
        e.set_target(1.0);
        e.tick(5.0);
        assert!(
            e.value() <= 1.0,
            "exponential easing must approach, never pass, the target"
        );
    }

    #[test]
    fn screen_enter_settles_and_ends_in_place() {
        let mut s = ScreenEnter::new();
        assert!(s.alpha() < 1.0, "starts transparent");
        assert!(s.offset_y() > 0.0, "starts offset");

        while s.tick(1.0 / 60.0) {}
        assert_eq!(s.alpha(), 1.0);
        assert_eq!(
            s.offset_y(),
            0.0,
            "content must end exactly where it belongs"
        );
    }
}
