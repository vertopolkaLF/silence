//! Shared microphone and volume theme catalogue.
use super::Snapshot;
use crate::OverlayConfig;
use gpui::{Rgba, SharedString, rgba};

pub(crate) const DEFAULT_THEME: &str = "silence!";

pub(crate) const THEMES: &[(&str, &str)] = &[
    (DEFAULT_THEME, DEFAULT_THEME),
    ("Opal", "Opal"),
    ("Windows", "Windows"),
    ("MaterialYou", "Material You"),
    ("Cute", "Cute"),
    ("CuteSticker", "Cute Sticker"),
    ("Neon", "Neon"),
    ("Brutalism", "Brutalism"),
    ("Terminal", "Terminal"),
    ("Blueprint", "Blueprint"),
    ("Cassette", "Cassette"),
    ("Paper", "Paper"),
    ("Radar", "Radar"),
    ("Silk", "Silk"),
    ("Studio76", "Studio 76"),
    ("Punch", "Punch"),
    ("Orbit", "Orbit"),
    ("EPaper", "E-Paper"),
    ("Airline", "Airline"),
    ("Sprint", "Sprint"),
    ("Mixtape", "Mixtape"),
];

/// Seeds for the editor. Missing overrides keep the native theme, including
/// the current Windows accent and the distinct mic and volume defaults.
pub(super) fn color_seeds(theme: &str, volume: bool, system: System) -> Option<[u32; 2]> {
    Some(match theme {
        DEFAULT_THEME | "Opal" => {
            let style = signature_style(theme);
            [if volume { style.accent } else { style.live }, style.muted]
        }
        "Windows" => [
            system.accent(),
            if volume {
                system.accent()
            } else if system.light {
                0x1b1b1b
            } else {
                0xffffff
            },
        ],
        "MaterialYou" => [
            material_palette(system, false, None).2,
            material_palette(system, true, None).2,
        ],
        "Neon" => [0x19f0ff, 0xff2e88],
        "Brutalism" => [0xc6ff3d, 0xff5a5f],
        "Terminal" => [0x7cf7b4, 0xffbd69],
        "Blueprint" => [0xa7e5ff, 0xffcf9c],
        "Paper" => [0x28634f, 0xa23748],
        "Radar" => [0x98dba0, 0xefb775],
        "Orbit" => [
            if volume { 0xa1daff } else { 0x9fffd6 },
            if volume { 0xff8078 } else { 0xff756f },
        ],
        "Sprint" => [0xc4ff49, 0xff837d],
        "Mixtape" => [0x9bf3c9, 0xff837d],
        "Airline" => [
            if volume { 0xffffff } else { 0x9fffd6 },
            if volume { 0xff8078 } else { 0xff756f },
        ],
        _ => return None,
    })
}

/// User-selected RGB is the final accent, including black and white.
pub(super) fn custom_ink(theme: &str, system: System, seed: Option<u32>) -> Option<u32> {
    let color = seed? & 0xffffff;
    color_seeds(theme, false, system)?;
    Some(color)
}

/// Choose the contrasting glyph without modifying its background.
pub(super) fn on_accent(color: u32) -> u32 {
    let linear = |shift: u32| {
        let c = ((color >> shift) & 255) as f32 / 255.;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0);
    if luminance > 0.179 { 0x000000 } else { 0xffffff }
}

/// Applied on each explicit theme selection; later icon edits remain independent.
pub(crate) fn default_icon_pair(theme: &str) -> &'static str {
    match theme {
        "Windows" | DEFAULT_THEME | "Opal" => "fluent",
        "MaterialYou" => "material",
        "Cute" => "mingcute-fill",
        "CuteSticker" | "Neon" => "lucide",
        "Brutalism" => "mdi",
        "Cassette" => "phosphor",
        "Paper" => "tabler",
        _ => "solar",
    }
}

pub(crate) fn supports_corner_radius(theme: &str) -> bool {
    !matches!(theme, "Windows" | "CuteSticker" | "Orbit" | "Airline" | "Sprint" | "Mixtape")
}

/// UI fallback matches the preset geometry; it does not alter untouched themes.
pub(crate) fn corner_radius(settings: &OverlayConfig) -> u8 {
    if let Some(radius) = settings.corner_radii.get(&settings.theme) {
        return (*radius).min(32);
    }
    match settings.theme.as_str() {
        DEFAULT_THEME | "Opal" => signature_style(&settings.theme).radius as u8,
        "MaterialYou" => 28,
        "Cute" => 25,
        "Neon" => 12,
        "Brutalism" | "Blueprint" => 0,
        "Terminal" => 3,
        "Cassette" => 9,
        "Paper" => 2,
        "Radar" => 8,
        "Silk" | "Punch" => 27,
        "Studio76" => 10,
        "EPaper" => 6,
        _ => 6,
    }
}

/// Windows-provided colors that the native-looking themes follow.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct System {
    pub accent: (u8, u8, u8),
    pub light: bool,
}

impl System {
    pub fn load() -> Self {
        let light = crate::windows_uses_light_system_theme();
        Self {
            accent: crate::WindowsAccent::load().fill(light),
            light,
        }
    }
    pub(super) fn accent(self) -> u32 {
        let (r, g, b) = self.accent;
        (r as u32) << 16 | (g as u32) << 8 | b as u32
    }
}

#[derive(Clone, Copy)]
pub(super) enum Shadow {
    /// The original subtle drop shadow, clipped to the surface.
    Soft,
    /// Blurred drop shadow: (color, y offset, blur).
    Drop(Rgba, f32, f32),
    /// Solid, unblurred offset copy of the card: (color, x, y).
    Hard(Rgba, f32, f32),
    /// Colored halo around the card: (color, blur).
    Halo(Rgba, f32),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Detail {
    None,
    Terminal,
    Blueprint,
    Cassette,
    Paper,
    Radar,
    Silk(bool),
    Signal,
    Sprint,
    Mixtape,
}

#[derive(Clone, Copy)]
pub(super) struct IconBox {
    pub size: f32,
    /// Logical radius; `None` keeps the box concentric with the card.
    pub radius: Option<f32>,
    pub fill: Rgba,
    pub border: Option<(Rgba, f32)>,
}

/// Everything the renderer needs, in logical pixels before overlay scale.
pub(super) struct Look {
    pub detail: Detail,
    pub height: f32,
    pub radius: f32,
    pub pad_icon: f32,
    pub pad: f32,
    pub gap: f32,
    pub icon_size: f32,
    pub icon_path: SharedString,
    pub icon: u32,
    pub icon_box: Option<IconBox>,
    pub surface: Rgba,
    pub foreground: u32,
    pub border: Option<(Rgba, f32)>,
    pub sheen: f32,
    pub glow: f32,
    pub shadow: Shadow,
    /// Transparent margin around the card so shadows are not clipped.
    pub gutter: f32,
    /// A clipped host backdrop sits beneath the translucent GPUI tint.
    pub acrylic: bool,
    pub font: SharedString,
    pub weight: u16,
    pub text_size: f32,
    pub label: SharedString,
    pub content_opacity: f32,
    pub has_icon: bool,
    pub has_text: bool,
    pub dot: bool,
}

impl Look {
    pub fn resolve(state: &Snapshot, system: System) -> Self {
        let settings = &state.settings;
        let warning = settings.icon_pair == crate::MUTE_FAILURE_ICON_PAIR;
        let custom = custom_ink(
            &settings.theme,
            system,
            settings.theme_colors.get(&settings.theme).and_then(|pair| pair[state.muted as usize]),
        );
        let mut look = match settings.theme.as_str() {
            "Windows" => windows(state, system),
            "MaterialYou" => material_you(state, system, custom),
            "Cute" => cute(state),
            "CuteSticker" if warning => cute(state),
            "CuteSticker" => cute_sticker(state),
            "Neon" => neon(state, custom),
            "Brutalism" => brutalism(state, custom),
            "Terminal" => terminal(state, custom),
            "Blueprint" => blueprint(state),
            "Cassette" => cassette(state),
            "Paper" => paper(state),
            "Radar" => radar(state),
            "Silk" | "Studio76" | "Punch" | "Orbit" | "EPaper" | "Airline"
            | "Sprint" | "Mixtape" => collection(state),
            _ => signature(state),
        };
        if let Some(family) = settings.theme_fonts.get(&settings.theme) {
            look.font = family.clone().into();
        }
        if let Some(ink) = custom {
            match settings.theme.as_str() {
                "MaterialYou" if settings.variant == "Text" => look.foreground = ink,
                "MaterialYou" | "Brutalism" | "Terminal" | "Neon" => {}
                _ => {
                    look.icon = ink;
                    if settings.variant == "Text" {
                        look.foreground = ink;
                    }
                    if look.dot {
                        look.surface = color_alpha(ink, 1.);
                    }
                    if settings.theme == "Orbit" {
                        look.border = Some((color_alpha(ink, 0.9), 2.));
                    }
                }
            }
        }
        if supports_corner_radius(&settings.theme) {
            if let Some(radius) = settings.corner_radii.get(&settings.theme) {
                look.radius = f32::from((*radius).min(32));
            }
        }
        // Content is a persistent user preference, independent of the theme.
        if settings.variant != "Dot" {
            look.has_icon = matches!(settings.variant.as_str(), "MicIcon" | "IconText");
            look.has_text = matches!(settings.variant.as_str(), "IconText" | "Text")
                || (settings.variant == "MicIcon" && settings.show_text);
        }
        if matches!(look.detail, Detail::Signal) && look.has_icon && !look.has_text && !warning {
            look.detail = Detail::None;
            look.border = Some((color_alpha(look.icon, 1.), 2.));
        }
        if warning {
            // Keep theme chrome and typography, but never hide or mislabel a failure.
            look.icon_path = "warning".into();
            look.label = user_label(settings, state.muted);
            look.has_icon = true;
            look.has_text = true;
            look.dot = false;
            // Use the themed foreground for reliable contrast on every surface.
            look.icon = look.foreground;
            if let Some(icon_box) = &mut look.icon_box {
                icon_box.fill = color_alpha(look.foreground, 0.10);
                icon_box.border = None;
            }
        }
        look
    }
}

/// Shared geometry and palette for the microphone, meter and media cards.
pub(super) struct Signature {
    pub surface: u32,
    pub foreground: u32,
    pub accent: u32,
    pub live: u32,
    pub muted: u32,
    pub height: f32,
    pub radius: f32,
    pub pad: f32,
    pub shadow: Shadow,
    pub detail: Detail,
}

pub(super) fn signature_style(theme: &str) -> Signature {
    if theme == "Opal" {
        Signature {
            surface: 0xfff9f0,
            foreground: 0x27253e,
            accent: 0x634bdc,
            live: 0x008568,
            muted: 0xd63f56,
            height: 56.,
            radius: 32.,
            pad: 18.,
            shadow: Shadow::Hard(color_alpha(0xdbcee8, 1.), 0., 5.),
            detail: Detail::None,
        }
    } else {
        Signature {
            surface: 0x19191d,
            foreground: 0xfffaf4,
            accent: 0xff935a,
            live: 0x71e6b1,
            muted: 0xff796d,
            height: 52.,
            radius: 15.,
            pad: 16.,
            shadow: Shadow::Drop(color_alpha(0x100a26, 0.25), 8., 12.),
            detail: Detail::Signal,
        }
    }
}

fn signature(state: &Snapshot) -> Look {
    let style = signature_style(&state.settings.theme);
    let ink = if state.muted { style.muted } else { style.live };
    let mut look = preset(state, style.surface, style.foreground, ink);
    look.height = style.height;
    look.radius = style.radius;
    look.pad = style.pad;
    look.pad_icon = style.pad;
    look.icon_size = 21.;
    look.shadow = style.shadow;
    look.detail = style.detail;
    if state.settings.theme == DEFAULT_THEME
        && state.settings.variant == "Dot"
        && state.settings.icon_pair != crate::MUTE_FAILURE_ICON_PAIR
    {
        look.dot = true;
        look.has_icon = false;
        look.has_text = false;
        look.height = 24.;
        look.surface = color_alpha(ink, 1.);
        look.detail = Detail::None;
    }
    look
}

/// Use the same luminosity and tint as the Windows volume flyout.
fn windows(state: &Snapshot, system: System) -> Look {
    let (surface, foreground) = if system.light {
        (0xf9f9f9, 0x1b1b1b)
    } else {
        (0x2c2c2c, 0xffffff)
    };
    let tint = color_alpha(surface, super::backdrop::glass_tint(system.light));
    Look {
        detail: Detail::None,
        height: 48.,
        radius: 8.,
        pad_icon: 15.,
        pad: 18.,
        gap: 14.,
        icon_size: 18.,
        icon_path: icon_path(state, &state.settings.icon_pair),
        // The flyout reserves the accent for its active control.
        icon: if state.muted {
            foreground
        } else {
            system.accent()
        },
        icon_box: None,
        surface: tint,
        foreground,
        border: None,
        sheen: 0.,
        glow: 0.,
        shadow: Shadow::Soft,
        gutter: 0.,
        acrylic: true,
        font: super::fonts::DEFAULT.into(),
        weight: 400,
        text_size: 14.,
        label: user_label(&state.settings, state.muted),
        content_opacity: 1.,
        has_icon: true,
        has_text: true,
        dot: false,
    }
}

/// Only derive the surrounding tones when the user picked the badge color.
pub(super) fn material_palette(system: System, muted: bool, custom: Option<u32>) -> (u32, u32, u32, u32) {
    let (hue, saturation, _) = hsl(custom.unwrap_or_else(|| system.accent()));
    if let Some(color) = custom {
        let (surface, foreground) = if system.light {
            (from_hsl(hue, saturation.min(0.40), 0.95), from_hsl(hue, saturation.min(0.10), 0.12))
        } else {
            (from_hsl(hue, saturation.min(0.12), 0.13), from_hsl(hue, saturation.min(0.10), 0.90))
        };
        return (surface, foreground, color, on_accent(color));
    }
    let tone = |s: f32, l: f32| from_hsl(hue, s.min(saturation.max(0.18)), l);
    match (system.light, muted) {
        (false, false) => (
            tone(0.12, 0.13),
            tone(0.10, 0.90),
            tone(0.45, 0.30),
            tone(0.80, 0.90),
        ),
        (false, true) => (tone(0.12, 0.13), tone(0.10, 0.90), 0x8c1d18, 0xf9dedc),
        (true, false) => (
            tone(0.40, 0.95),
            tone(0.10, 0.12),
            tone(0.80, 0.88),
            tone(0.60, 0.18),
        ),
        (true, true) => (tone(0.40, 0.95), tone(0.10, 0.12), 0xf9dedc, 0x410e0b),
    }
}

fn material_you(state: &Snapshot, system: System, custom: Option<u32>) -> Look {
    let (surface, foreground, container, on_container) = material_palette(system, state.muted, custom);
    Look {
        detail: Detail::None,
        height: 56.,
        radius: 28.,
        pad_icon: 8.,
        pad: 24.,
        gap: 12.,
        icon_size: 22.,
        icon_path: icon_path(state, &state.settings.icon_pair),
        icon: on_container,
        icon_box: Some(IconBox {
            size: 40.,
            radius: Some(20.),
            fill: color_alpha(container, 1.),
            border: None,
        }),
        surface: color_alpha(surface, 0.98),
        foreground,
        border: None,
        sheen: 0.,
        glow: 0.,
        shadow: Shadow::Drop(color_alpha(0x000000, 0.30), 2., 8.),
        gutter: 10.,
        acrylic: false,
        font: "Google Sans".into(),
        weight: 500,
        text_size: 15.,
        label: user_label(&state.settings, state.muted),
        content_opacity: 1.,
        has_icon: true,
        has_text: true,
        dot: false,
    }
}

/// Pastel sticker: pill shape, chunky outline and a solid drop.
fn cute(state: &Snapshot) -> Look {
    let (bubble, icon) = if state.muted {
        (0xffd3e5, 0xff4f93)
    } else {
        (0xc8f4e3, 0x1fb383)
    };
    Look {
        detail: Detail::None,
        height: 50.,
        radius: 25.,
        pad_icon: 7.,
        pad: 20.,
        gap: 10.,
        icon_size: 20.,
        icon_path: icon_path(state, &state.settings.icon_pair),
        icon,
        icon_box: Some(IconBox {
            size: 36.,
            radius: Some(18.),
            fill: color_alpha(bubble, 1.),
            border: None,
        }),
        surface: color_alpha(0xfff2f8, 1.),
        foreground: 0x9c3b6c,
        border: Some((color_alpha(0xffb3d3, 1.), 2.)),
        sheen: 0.,
        glow: 0.,
        shadow: Shadow::Hard(color_alpha(0xffb3d3, 1.), 0., 4.),
        gutter: 5.,
        acrylic: false,
        font: "Nunito".into(),
        weight: 700,
        text_size: 14.,
        label: user_label(&state.settings, state.muted),
        content_opacity: 1.,
        has_icon: true,
        has_text: true,
        dot: false,
    }
}

/// Die-cut artwork has its own stacked composition rather than a card surface.
fn cute_sticker(state: &Snapshot) -> Look {
    let mut look = cute(state);
    look.height = 146.;
    look.icon_size = 88.;
    look.icon_path = format!(
        "cute-sticker/{}/{}",
        crate::overlay_icons::overlay_icon_pair(&state.settings.icon_pair).id,
        if state.muted { "muted" } else { "live" },
    )
    .into();
    look.surface = color_alpha(0xffffff, 0.);
    look.border = None;
    look.gutter = 44.;
    look.text_size = 26.;
    look.weight = 900;
    look.icon = if state.muted { 0xf49ac2 } else { 0x73cbb1 };
    look.foreground = look.icon;
    // Theme copy follows the reference; explicitly customized labels still win.
    if state.muted && state.settings.muted_label == "Microphone muted" {
        look.label = "silence!".into();
    } else if !state.muted && state.settings.unmuted_label == "Microphone on" {
        look.label = "on air!".into();
    }
    look
}

/// Glowing tube sign: hot pink while muted, cyan on air.
fn neon(state: &Snapshot, custom: Option<u32>) -> Look {
    let tube = custom.unwrap_or(if state.muted { 0xff2e88 } else { 0x19f0ff });
    Look {
        detail: Detail::None,
        height: 46.,
        radius: 12.,
        pad_icon: 14.,
        pad: 18.,
        gap: 10.,
        icon_size: 22.,
        icon_path: icon_path(state, &state.settings.icon_pair),
        icon: tube,
        icon_box: None,
        surface: color_alpha(0x0b0614, 0.94),
        foreground: tube,
        border: Some((color_alpha(tube, 1.), 1.5)),
        sheen: 0.,
        glow: 0.22,
        // GPUI draws the gaussian tail 3× blur outside the card, so the HWND
        // has to be that much larger or the bloom gets shaved off.
        shadow: Shadow::Halo(color_alpha(tube, 0.70), 18.),
        gutter: 58.,
        acrylic: false,
        font: "Orbitron".into(),
        weight: 600,
        text_size: 14.,
        label: user_label(&state.settings, state.muted),
        content_opacity: 1.,
        has_icon: true,
        has_text: true,
        dot: false,
    }
}

/// Raw slab: flat signal color, thick black rule, hard offset shadow.
fn brutalism(state: &Snapshot, custom: Option<u32>) -> Look {
    let slab = custom.unwrap_or(if state.muted { 0xff5a5f } else { 0xc6ff3d });
    let ink = on_accent(slab);
    Look {
        detail: Detail::None,
        height: 50.,
        radius: 0.,
        pad_icon: 8.,
        pad: 16.,
        gap: 12.,
        icon_size: 22.,
        icon_path: icon_path(state, &state.settings.icon_pair),
        icon: slab,
        icon_box: Some(IconBox {
            size: 34.,
            radius: Some(0.),
            fill: color_alpha(ink, 1.),
            border: None,
        }),
        surface: color_alpha(slab, 1.),
        foreground: ink,
        border: Some((color_alpha(0x000000, 1.), 3.)),
        sheen: 0.,
        glow: 0.,
        shadow: Shadow::Hard(color_alpha(0x000000, 1.), 5., 5.),
        gutter: 6.,
        acrylic: false,
        font: "Archivo Black".into(),
        weight: 400, // Archivo Black's regular face already has black-weight outlines.
        text_size: 15.,
        label: user_label(&state.settings, state.muted),
        content_opacity: 1.,
        has_icon: true,
        has_text: true,
        dot: false,
    }
}

/// Common typography and spacing for preset themes.
fn preset(state: &Snapshot, surface: u32, foreground: u32, signal: u32) -> Look {
    let mut look = cute(state);
    look.height = 48.;
    look.radius = 10.;
    look.pad_icon = 12.;
    look.pad = 20.;
    look.gap = 12.;
    look.icon_size = 22.;
    look.icon_path = icon_path(state, &state.settings.icon_pair);
    look.icon = signal;
    look.icon_box = None;
    look.surface = color_alpha(surface, 1.);
    look.foreground = foreground;
    look.border = None;
    look.shadow = Shadow::Drop(color_alpha(0x000000, 0.24), 3., 6.);
    look.gutter = 22.;
    look.font = super::fonts::DEFAULT.into();
    look.weight = 600;
    look.text_size = 14.;
    look
}

fn terminal(state: &Snapshot, custom: Option<u32>) -> Look {
    let signal = custom.unwrap_or(if state.muted { 0xffbd69 } else { 0x7cf7b4 });
    let mut look = preset(state, 0x0d1914, signal, signal);
    look.detail = Detail::Terminal;
    look.height = 42.;
    look.radius = 3.;
    look.font = "Orbitron".into();
    look.text_size = 12.;
    look.pad = 26.;
    look.border = Some((color_alpha(signal, 0.35), 1.));
    look.shadow = Shadow::Hard(color_alpha(0x06100b, 1.), 3., 3.);
    look.gutter = 5.;
    look
}

fn blueprint(state: &Snapshot) -> Look {
    let signal = if state.muted { 0xffcf9c } else { 0xa7e5ff };
    let mut look = preset(state, 0x153c72, 0xebf5ff, signal);
    look.detail = Detail::Blueprint;
    look.height = 50.;
    look.radius = 0.;
    look.font = "Orbitron".into();
    look.text_size = 12.;
    look.pad_icon = 16.;
    look.border = Some((color_alpha(0xa7d6ff, 0.65), 1.));
    look.shadow = Shadow::Hard(color_alpha(0x082244, 0.9), 4., 4.);
    look.gutter = 6.;
    look
}

fn cassette(state: &Snapshot) -> Look {
    let signal = if state.muted { 0xa6463d } else { 0x2c726e };
    let mut look = preset(state, 0xe9dcc1, 0x39352e, signal);
    look.detail = Detail::Cassette;
    look.height = 52.;
    look.radius = 9.;
    look.pad_icon = 16.;
    look.pad = 24.;
    look.icon_path = icon_path(state, &state.settings.icon_pair);
    look.icon_box = None;
    look.border = Some((color_alpha(0x75664e, 0.8), 1.));
    look.font = "Google Sans".into();
    look
}

fn paper(state: &Snapshot) -> Look {
    let signal = if state.muted { 0xa23748 } else { 0x28634f };
    let mut look = preset(state, 0xfffdf5, 0x343b48, signal);
    look.detail = Detail::Paper;
    look.height = 54.;
    look.radius = 2.;
    look.pad_icon = 20.;
    look.font = "Nunito".into();
    look.weight = 700;
    look.icon_path = icon_path(state, &state.settings.icon_pair);
    look.shadow = Shadow::Hard(color_alpha(0xd6d0be, 1.), 2., 3.);
    look.gutter = 5.;
    look
}

fn radar(state: &Snapshot) -> Look {
    let signal = if state.muted { 0xefb775 } else { 0x98dba0 };
    let mut look = preset(state, 0x182d29, 0xdae9d9, signal);
    look.detail = Detail::Radar;
    look.height = 54.;
    look.radius = 8.;
    look.pad_icon = 12.;
    look.pad = 24.;
    look.icon_box = None;
    look.font = "Orbitron".into();
    look.text_size = 12.;
    look.border = Some((color_alpha(0x7a9c86, 0.4), 1.));
    look
}

fn collection(state: &Snapshot) -> Look {
    let signal = if state.muted { 0xff756f } else { 0x9fffd6 };
    let mut look = preset(state, 0x1c1d23, 0xffffff, signal);
    match state.settings.theme.as_str() {
        "Silk" => {
            look.height = 54.;
            look.radius = 27.;
            look.pad_icon = 6.;
            look.surface = color_alpha(0x554d81, 0.79);
            look.sheen = 0.24;
            look.border = Some((color_alpha(0xffffff, 0.45), 1.));
            look.icon = 0x192c36;
            look.icon_box = Some(IconBox {
                size: 42.,
                radius: Some(21.),
                fill: color_alpha(signal, 1.),
                border: None,
            });
            look.detail = Detail::Silk(state.muted);
        }
        "Studio76" => {
            look.height = 56.;
            look.font = "Consolas".into();
            look.foreground = signal;
            look.sheen = 0.1;
            look.border = Some((color_alpha(0x09090b, 1.), 1.));
            look.shadow = Shadow::Hard(color_alpha(0x0e0e10, 1.), 0., 4.);
        }
        "Punch" => {
            look.height = 52.;
            look.radius = 26.;
            look.surface = color_alpha(if state.muted { 0xff8569 } else { 0xc5fc63 }, 1.);
            look.icon = 0x201823;
            look.foreground = look.icon;
            look.font = "Archivo Black".into();
            look.weight = 400;
            look.text_size = 18.;
            look.border = Some((color_alpha(look.icon, 1.), 3.));
            look.shadow = Shadow::Hard(color_alpha(look.icon, 1.), 3., 5.);
        }
        "Orbit" => {
            look.height = 76.;
            look.radius = 38.;
            look.icon_size = 27.;
            look.sheen = 0.13;
            look.pad_icon = 12.;
            look.pad = 26.;
            look.border = Some((color_alpha(signal, 0.9), 2.));
            look.icon_box = Some(IconBox {
                size: 52.,
                radius: Some(26.),
                fill: color_alpha(0x363b49, 1.),
                border: Some((color_alpha(0xffffff, 0.24), 1.)),
            });
        }
        "EPaper" => {
            look.radius = 6.;
            look.icon = 0x1e2d2a;
            look.foreground = look.icon;
            look.font = "Consolas".into();
            look.surface = color_alpha(0xdce3c8, 1.);
            look.border = Some((color_alpha(0xf2f2da, 1.), 3.));
            look.shadow = Shadow::Hard(color_alpha(0x969e8c, 1.), 0., 3.);
        }
        "Sprint" | "Mixtape" => {
            let sprint = state.settings.theme == "Sprint";
            look.surface.a = 0.;
            look.shadow = Shadow::Soft;
            look.radius = 0.;
            look.height = 54.;
            look.icon_size = 25.;
            look.gap = 10.;
            look.pad = if sprint { 38. } else { 12. };
            look.icon = if state.muted { 0xff837d } else if sprint { 0xc4ff49 } else { 0x9bf3c9 };
            look.detail = if sprint { Detail::Sprint } else { Detail::Mixtape };
            look.font = if sprint { "Anton" } else { "Caveat" }.into();
            look.text_size = if sprint { 30. } else { 34. };
            look.weight = if sprint { 400 } else { 700 };
            // Shorten only the stock captions. The user's wording stays intact.
            if state.muted && look.label.as_ref() == crate::default_overlay_muted_label() {
                look.label = if sprint { "MUTED" } else { "Muted" }.into();
            } else if !state.muted && look.label.as_ref() == crate::default_overlay_unmuted_label() {
                look.label = if sprint { "LIVE" } else { "On air" }.into();
            }
        }
        "Airline" => {
            look.surface = color_alpha(0x090c19, 0.);
            look.icon_size = 28.;
            look.font = "Georgia".into();
            look.text_size = 23.;
            look.weight = 400;
            look.shadow = Shadow::Soft;
        }
        _ => unreachable!(),
    }
    look
}

fn icon_path(state: &Snapshot, pair: &str) -> SharedString {
    if state.settings.icon_pair == crate::MUTE_FAILURE_ICON_PAIR {
        return "warning".into();
    }
    format!("{pair}/{}", if state.muted { "muted" } else { "live" }).into()
}

fn user_label(settings: &OverlayConfig, muted: bool) -> SharedString {
    let text = if muted {
        &settings.muted_label
    } else {
        &settings.unmuted_label
    };
    // GPUI shape_line requires one line; custom labels may contain pasted line breaks.
    text.replace(['\r', '\n'], " ").into()
}

pub(super) fn color_alpha(color: u32, alpha: f32) -> Rgba {
    rgba((color << 8) | (alpha.clamp(0., 1.) * 255.).round() as u32)
}

pub(super) fn hsl(color: u32) -> (f32, f32, f32) {
    let r = ((color >> 16) & 0xff) as f32 / 255.;
    let g = ((color >> 8) & 0xff) as f32 / 255.;
    let b = (color & 0xff) as f32 / 255.;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.;
    let d = max - min;
    if d == 0. {
        return (0., 0., l);
    }
    let s = d / (1. - (2. * l - 1.).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.)
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    } * 60.;
    (h, s, l)
}

pub(super) fn from_hsl(h: f32, s: f32, l: f32) -> u32 {
    let c = (1. - (2. * l - 1.).abs()) * s;
    let x = c * (1. - ((h / 60.).rem_euclid(2.) - 1.).abs());
    let m = l - c / 2.;
    let (r, g, b) = match (h / 60.) as u32 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let channel = |v: f32| ((v + m).clamp(0., 1.) * 255.).round() as u32;
    channel(r) << 16 | channel(g) << 8 | channel(b)
}

#[cfg(test)]
mod tests {
    use super::{System, THEMES, color_seeds, custom_ink, material_palette};

    #[test]
    fn overlay_font_applies_to_every_text_theme() {
        let system = System { accent: (1, 2, 3), light: false };
        for &(id, _) in THEMES {
            let mut state = super::Snapshot {
                settings: crate::OverlayConfig {
                    theme: id.into(),
                    variant: "IconText".into(),
                    ..Default::default()
                },
                muted: true,
                visible: true,
                positioning: false,
            };
            state.settings.theme_fonts.insert(id.into(), "Georgia".into());
            assert_eq!(super::Look::resolve(&state, system).font.as_ref(), "Georgia", "{id}");
        }
    }

    #[test]
    fn floating_themes_keep_custom_captions_and_have_no_card() {
        let system = System { accent: (1, 2, 3), light: false };
        for (id, font, live, muted) in [
            ("Sprint", "Anton", "LIVE", "MUTED"),
            ("Mixtape", "Caveat", "On air", "Muted"),
        ] {
            let mut state = super::Snapshot {
                settings: crate::OverlayConfig {
                    theme: id.to_string(),
                    variant: "IconText".to_string(),
                    ..Default::default()
                },
                muted: false,
                visible: true,
                positioning: false,
            };
            for (off, label) in [(false, live), (true, muted)] {
                state.muted = off;
                let look = super::Look::resolve(&state, system);
                assert_eq!(look.surface.a, 0.);
                assert!(look.border.is_none() && look.has_icon && look.has_text);
                assert_eq!(look.font.as_ref(), font);
                assert_eq!(look.label.as_ref(), label);
            }
            state.settings.muted_label = "Custom".into();
            assert_eq!(super::Look::resolve(&state, system).label.as_ref(), "Custom");
        }
    }

    #[test]
    fn picker_rgb_is_preserved_in_both_states() {
        for light in [false, true] {
            let system = System { accent: (245, 120, 15), light };
            for color in [0xff0000, 0x0000ff, 0x000000, 0xffffff, 0x595959] {
                for &(id, _) in THEMES {
                    let expected = color_seeds(id, false, system).map(|_| color);
                    assert_eq!(custom_ink(id, system, Some(color)), expected, "{id}");
                }
                for muted in [false, true] {
                    let (_, _, badge, glyph) = material_palette(system, muted, Some(color));
                    assert_eq!(badge, color);
                    assert_ne!(glyph, badge);
                    let defaults = color_seeds("MaterialYou", false, system).unwrap();
                    assert_eq!(defaults[muted as usize], material_palette(system, muted, None).2);
                }
            }
        }
    }
}
