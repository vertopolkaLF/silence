//! Settings surfaces share one palette over native Mica or an opaque accent gradient.
use super::color::{Oklch, TRANSPARENT, gray, mix, mix_pct, oklch};
use gpui::{Global, Hsla};
use std::time::Duration;

/// `--ui-transition: 0.2s ease`.
pub(crate) const UI_TRANSITION: Duration = Duration::from_millis(200);

pub(crate) const FONT_TEXT: &str = "Plus Jakarta Sans";
pub(crate) const FONT_HEADING: &str = "Bricolage Grotesque";
/// Bricolage Grotesque at the optical size used for 24px page titles.
pub(crate) const FONT_DISPLAY: &str = "Bricolage Grotesque Display";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
    pub mica: bool,
    pub windows_accent: Oklch,
    pub neutral_bg: Oklch,
    pub surface: Oklch,
    pub window_bg: Oklch,
    pub content_bg: Oklch,
    pub select_menu_bg: Oklch,
    pub hotkey_panel_bg: Oklch,
    pub surface_2: Oklch,
    pub surface_3: Oklch,
    pub surface_hover: Oklch,
    pub surface_color: [Oklch; 5],
    pub border: Oklch,
    pub border_strong: Oklch,
    pub text: Oklch,
    pub muted: Oklch,
    pub faint: Oklch,
    pub accent: Oklch,
    pub accent_text: Oklch,
    pub accent_strong: Oklch,
    pub accent_soft: Oklch,
    pub accent_soft_hover: Oklch,
    pub success: Oklch,
    pub danger: Oklch,
    pub danger_hover: Oklch,
    pub surface_danger: Oklch,
    pub surface_danger_hover: Oklch,
    pub focus: Oklch,
    pub shadow_soft: Oklch,
    pub shadow_medium: Oklch,
    pub shadow_faint: Oklch,
    pub scrim: Oklch,
    pub highlight_line: Oklch,
    pub on_accent: Oklch,
}

impl Global for Palette {}

impl Palette {
    pub fn load(mica: bool) -> Self {
        let (r, g, b) = crate::WindowsAccent::load().accent;
        Self::new(Oklch::from_srgb8(r, g, b), mica)
    }

    pub fn new(windows_accent: Oklch, mica: bool) -> Self {
        let wa = windows_accent;
        let neutral_bg = oklch(14.08, 0.0044, 285.82);
        let text = gray(98.51, 100.);
        let danger = oklch(78., 0.13, 25.33);
        // Pick the higher-contrast foreground for the user's Windows accent.
        let linear = |c: f32| if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        let rgb = wa.to_rgba();
        let luminance = 0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b);
        let dark_ink = luminance > 0.17912878;

        let tint = |l: f32, c: f32, alpha: f32| mix_pct(wa.relative(l, c), alpha, TRANSPARENT);
        let surface = mix(gray(0., 20.), Some(98.), wa, Some(5.));
        let surface_2 = mix_pct(oklch(40., 0.006, 286.), 15., TRANSPARENT);
        let surface_3 = mix_pct(oklch(48., 0.007, 286.), 20., TRANSPARENT);
        let accent_text = mix_pct(text, 40., wa);
        Self {
            mica,
            windows_accent: wa,
            neutral_bg,
            surface,
            window_bg: if mica {
                mix(TRANSPARENT, Some(100.), wa, Some(1.))
            } else {
                wa.relative(24.5, 0.10)
            },
            content_bg: surface,
            select_menu_bg: wa.relative(26., 0.1),
            hotkey_panel_bg: mix_pct(oklch(17.5, 0.006, 286.), 99., wa),
            surface_2,
            surface_3,
            surface_hover: mix_pct(surface_2, 82., accent_text),
            surface_color: [
                tint(34., 0.18, 10.),
                tint(39., 0.24, 15.),
                tint(44., 0.3, 20.),
                tint(49., 0.36, 25.),
                tint(54., 0.42, 30.),
            ],
            border: mix_pct(oklch(58., 0.012, 286.), 20., TRANSPARENT),
            border_strong: mix_pct(oklch(70., 0.014, 286.), 40., TRANSPARENT),
            text,
            muted: oklch(80.18, 0.0129, 286.07),
            faint: oklch(70.19, 0.0146, 285.79),
            accent: wa,
            accent_text,
            accent_strong: mix_pct(wa, 90., if dark_ink { gray(100., 100.) } else { neutral_bg }),
            accent_soft: mix_pct(wa, 18., TRANSPARENT),
            accent_soft_hover: mix_pct(wa, 24., TRANSPARENT),
            success: oklch(69.59, 0.1491, 162.48),
            danger,
            danger_hover: oklch(85., 0.09, 29.),
            surface_danger: mix_pct(danger, 10., surface_2),
            surface_danger_hover: mix_pct(danger, 18., surface_3),
            focus: wa,
            shadow_soft: gray(0., 10.),
            shadow_medium: gray(0., 20.),
            shadow_faint: gray(0., 5.),
            scrim: gray(0., 60.),
            highlight_line: gray(100., 2.),
            on_accent: gray(if dark_ink { 0. } else { 100. }, 100.),
        }
    }

    /// Keep the accent strongest through the middle of the window. Both
    /// stops are opaque so the fallback never depends on desktop composition.
    pub fn window_fill(&self) -> gpui::Background {
        if self.mica {
            return self.window_bg.hsla().into();
        }
        gpui::linear_gradient(
            168.,
            gpui::linear_color_stop(self.windows_accent.relative(25., 0.025), 0.),
            gpui::linear_color_stop(self.window_bg, 0.62),
        )
    }

    pub fn bottom_fade(&self) -> gpui::Background {
        let edge = self.windows_accent.relative(24., 0.018);
        gpui::linear_gradient(
            196.,
            gpui::linear_color_stop(edge.with_alpha(0.), 0.52),
            gpui::linear_color_stop(edge, 1.),
        )
    }

    /// `color` laid over `base` at one of the shared [`Tint`] strengths. The one
    /// recipe for tinted fills, so a selected tile, a lit icon and a menu hover
    /// read the same on every page.
    pub fn tint(&self, color: Oklch, level: Tint, base: Oklch) -> Oklch {
        mix_pct(color, level.pct(), base)
    }

    /// `--surface-color-N` (1-based like the stylesheet).
    pub fn surface_color(&self, n: usize) -> Oklch {
        self.surface_color[n.clamp(1, 5) - 1]
    }
}

/// Strengths for [`Palette::tint`]. Neutral washes use `text`, state washes
/// use `accent` or `danger`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Tint {
    /// 4%: hover wash on a large row.
    Faint,
    /// 6%: resting fill of a chip or tile; hover in a menu.
    Wash,
    /// 8%: hairline divider inside a popover.
    Line,
    /// 10%: quiet hint, such as an active row or a notice strip.
    Hint,
    /// 16%: a selected tile, a lit icon tile or a toned menu hover.
    Selected,
    /// 22%: hover over a selected fill.
    SelectedHover,
    /// 28%: a live state, such as a key being recorded.
    Strong,
}

impl Tint {
    pub const fn pct(self) -> f32 {
        match self {
            Self::Faint => 4.,
            Self::Wash => 6.,
            Self::Line => 8.,
            Self::Hint => 10.,
            Self::Selected => 16.,
            Self::SelectedHover => 22.,
            Self::Strong => 28.,
        }
    }
}

/// Converts a token to a GPUI color.
pub(crate) fn hsla(color: Oklch) -> Hsla {
    color.hsla()
}
