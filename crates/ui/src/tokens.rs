//! Design tokens: the whole visual vocabulary in one place.
//!
//! Scale and radius steps follow the PlexUI token scale so the steps are a
//! system someone else has already reasoned about, rather than numbers picked
//! per call site. Two deliberate departures:
//!
//! - The scale's `2xs` (10px) and `3xs` (8px) steps are omitted. This screen is
//!   held at arm's length and Apple's floor is 11pt; those steps would be
//!   illegible here, so `XS` at 14px is the smallest text in the app.
//! - Heading steps above `LG` are omitted: a 1280x800 handheld has no room for
//!   48px-and-up display type.

/// Type scale. Named steps, so a size is chosen from a system rather than
/// invented at the call site.
pub mod text {
    /// Smallest readable text here: captions, metadata, hints.
    pub const XS: f32 = 14.0;
    /// Body text and most labels.
    pub const SM: f32 = 16.0;
    /// Emphasised body: list rows, prominent labels.
    pub const MD: f32 = 18.0;
    /// Small headings and card titles.
    pub const LG: f32 = 20.0;
    /// Section headings.
    pub const XL: f32 = 24.0;
    /// Screen titles.
    pub const XXL: f32 = 32.0;
    /// The one hero element per screen.
    pub const HERO: f32 = 48.0;
}

/// Corner radii, from the same scale.
pub mod radius {
    /// Near-square. Artwork uses this: heavy rounding turns a film poster into
    /// an app icon.
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 6.0;
    pub const MD: f32 = 8.0;
    pub const LG: f32 = 10.0;
    pub const XL: f32 = 12.0;
    pub const XXL: f32 = 16.0;
    pub const PILL: f32 = 9999.0;
}

/// Spacing. The token doc has no spacing scale, so this is a plain 4px ramp:
/// arbitrary gaps are what make a layout look assembled rather than designed.
pub mod space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;
}

/// Color, in two layers.
///
/// `palette` holds raw values and is private to this module; `semantic` names
/// the job. Call sites use the semantic names only, so a palette change lands
/// everywhere at once and no widget hard-codes a literal.
mod palette {
    use egui::Color32;

    pub const AMBER: Color32 = Color32::from_rgb(229, 160, 13);
    pub const INK_0: Color32 = Color32::from_rgb(10, 10, 11);
    pub const INK_1: Color32 = Color32::from_rgb(23, 23, 25);
    pub const INK_2: Color32 = Color32::from_rgb(36, 36, 39);
    pub const LINE: Color32 = Color32::from_rgb(45, 45, 48);
    pub const LINE_STRONG: Color32 = Color32::from_rgb(70, 70, 74);
    pub const GRAY_300: Color32 = Color32::from_rgb(150, 150, 155);
    pub const GRAY_100: Color32 = Color32::from_rgb(210, 210, 212);
    pub const WHITE: Color32 = Color32::from_rgb(238, 238, 240);
    // Lightened from a deeper red: the saturated version measured 4.46:1 on
    // SURFACE_HOVER, just under the floor. The contrast test catches this.
    pub const DANGER: Color32 = Color32::from_rgb(232, 124, 104);
}

/// What each color is *for*. Contrast figures are against the surface named in
/// the comment, computed with the WCAG formula.
pub mod color {
    use super::palette;
    use egui::Color32;

    /// Page background.
    pub const SURFACE: Color32 = palette::INK_0;
    /// Cards and bars sitting on the page.
    pub const SURFACE_RAISED: Color32 = palette::INK_1;
    /// Hover and pressed fills.
    pub const SURFACE_HOVER: Color32 = palette::INK_2;

    /// Primary text. 15.4:1 on SURFACE_RAISED.
    pub const TEXT: Color32 = palette::WHITE;
    /// Secondary text. 11.8:1 on SURFACE_RAISED.
    pub const TEXT_MUTED: Color32 = palette::GRAY_100;
    /// Tertiary text: hints, metadata. 6.1:1 on SURFACE_RAISED.
    pub const TEXT_DIM: Color32 = palette::GRAY_300;

    /// Brand accent: focus, progress, the current thing. 8.0:1 on raised.
    pub const ACCENT: Color32 = palette::AMBER;
    /// Errors and destructive states.
    pub const DANGER: Color32 = palette::DANGER;

    /// Hairline borders.
    pub const BORDER: Color32 = palette::LINE;
    /// Borders that need to be seen.
    pub const BORDER_STRONG: Color32 = palette::LINE_STRONG;

    /// Scrim over video. Near-opaque on purpose: overlay text must not depend
    /// on the brightness of the frame behind it.
    pub const SCRIM: Color32 = Color32::from_black_alpha(232);
}

/// Minimum size for anything a thumb must hit. The token doc's touch layer uses
/// 44px below its md breakpoint; Apple's control minimum is the same number.
pub const HIT_MIN: f32 = 44.0;

/// Focus ring width. Focus is the only cursor a controller has, so it is drawn
/// thicker than a normal border.
pub const FOCUS_RING: f32 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    fn luminance(c: Color32) -> f64 {
        let f = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// The palette is only as good as its worst pairing, and a future tweak to
    /// a hex value must not quietly drop text below the floor.
    #[test]
    fn every_text_color_clears_wcag_aa() {
        for &surface in &[color::SURFACE, color::SURFACE_RAISED, color::SURFACE_HOVER] {
            for &(name, fg) in &[
                ("TEXT", color::TEXT),
                ("TEXT_MUTED", color::TEXT_MUTED),
                ("TEXT_DIM", color::TEXT_DIM),
                ("ACCENT", color::ACCENT),
                ("DANGER", color::DANGER),
            ] {
                let r = contrast(fg, surface);
                assert!(
                    r >= 4.5,
                    "{name} on {surface:?} is {r:.2}:1, below the 4.5:1 floor"
                );
            }
        }
    }

    /// Guards the arm's-length floor against a future edit that drops a step
    /// toward the web scale's 10px and 8px, which are unreadable on this screen.
    #[test]
    fn no_scale_step_falls_below_the_legibility_floor() {
        let smallest = [text::XS, text::SM, text::MD, text::LG]
            .into_iter()
            .fold(f32::MAX, f32::min);
        assert!(
            smallest >= 14.0,
            "smallest step is {smallest}px; Apple's floor is 11pt and this screen is viewed at arm's length"
        );
    }

    #[test]
    fn scale_steps_ascend() {
        let steps = [
            text::XS,
            text::SM,
            text::MD,
            text::LG,
            text::XL,
            text::XXL,
            text::HERO,
        ];
        assert!(
            steps.windows(2).all(|w| w[1] > w[0]),
            "a scale with a flat or reversed step is not a scale"
        );
    }
}
