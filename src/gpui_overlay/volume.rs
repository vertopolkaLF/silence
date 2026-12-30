//! Volume flyout renderer. Shares the overlay UI thread with the mic and the mixer.
//!
//! Solar Bold only ships three speaker glyphs (no waves, one wave, two waves)
//! plus a crossed speaker. Level 0 uses the bare speaker, 1–33 the single wave,
//! and both mid and high (34–100) use `volume-loud-bold`, the fullest glyph.
//! Only the Cute themes draw these; the rest use the Fluent font's glyphs.
//! Cute Sticker's peel does not fit a meter, so that theme is a die-cut paper
//! pill with a badge around the icon, in the mic sticker's pastel ink.
//!
//! While something plays, a now-playing strip (cover, title, artist) can sit
//! above the meter inside the same card. The music widget (a media key, or
//! the playlist moving on) is its own layout, like a device switch: cover,
//! title and artist, with the action as a small badge on the cover's corner
//! in the theme's icon colors. Both
//! take every color, font and corner from the theme's chrome, so no theme
//! needs a separate media renderer. Sprint and Mixtape use the widget row for levels too.

use super::images::Images;
use super::{
    backdrop::{glass_luminosity, glass_tint},
    details, fonts,
    motion::Motion,
    theme::{Detail, IconBox, Look, Shadow, System, color_alpha},
};
use crate::volume_osd::{Command, DeviceKind, MediaAction, VolumeOsdContent, VolumeOsdStyle};
use crate::volume_osd::input::Controls;
use anyhow::Result;
use gpui::{
    App, Bounds, BoxShadow, Context, Div, FontWeight, Image, IntoElement, Render, Rgba,
    SharedString, Task, TextRun, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowHandle, WindowOptions, div, font, linear_color_stop, linear_gradient, point,
    ObjectFit, Transformation, prelude::*, px, radians, rgb, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;

mod meters;
use meters::{Meter, Rail};
pub(crate) mod preview;

const LEVEL_MS: u64 = 120;
/// Bar-to-number gap as a share of the chrome gap. The number is centered in
/// a slot sized for "100", which already leaves air on both sides.
const NUMBER_GAP: f32 = 0.6;
/// Device names get room to show in full; only very long ones are cut.
const NAME_MAX_WIDTH: f32 = 440.0;
const CROSSFADE_MS: u64 = 200;
const SIZE_MS: u64 = 240;
const FADE_MS: u64 = 180;
const SLIDE_MS: u64 = 280;
/// Album art edge in the strip above the meter, before the size scale.
const COVER: f32 = 44.0;
/// Album art edge in the music widget.
const WIDGET_COVER: f32 = 44.0;
/// Action badge on the widget's cover, and the card-colored ring around it.
const MEDIA_BADGE: f32 = 20.0;
const MEDIA_BADGE_RING: f32 = 2.0;
/// Title and artist get this much room before they are cut.
const MEDIA_TEXT_MAX: f32 = 220.0;
/// Space between the title and the artist line.
const MEDIA_LINE_GAP: f32 = 2.0;
/// A track change: the old lines leave to the left while the new ones come
/// in from the right, and the covers shrink to half and grow from half.
const TRACK_MS: u64 = 320;
const TRACK_SHIFT: f32 = 18.0;
/// "Up next" plays on an empty pill: the label slides into the center from
/// the left while chevrons rush the same way and settle, it holds, then label
/// and chevrons lift away and the cover and lines rise in from below.
/// Label and chevrons arriving.
const UP_NEXT_ENTER_MS: f32 = 650.0;
/// Where the label starts, left of the center.
const UP_NEXT_LABEL_SHIFT: f32 = 20.0;
/// How many chevron steps the chevrons travel before they settle.
const UP_NEXT_RUSH: f32 = 2.5;
/// When the label and chevrons start to lift away.
const UP_NEXT_HOLD_MS: f32 = 1150.0;
const UP_NEXT_EXIT_MS: f32 = 280.0;
/// The track starts rising once the label and chevrons are gone.
const UP_NEXT_CONTENT_DELAY_MS: f32 = UP_NEXT_EXIT_MS;
const UP_NEXT_CONTENT_MS: f32 = 520.0;
const UP_NEXT_TOTAL_MS: f32 = UP_NEXT_HOLD_MS + UP_NEXT_CONTENT_DELAY_MS + UP_NEXT_CONTENT_MS;
/// How far the track rises, as a share of the card height.
const UP_NEXT_RISE: f32 = 0.35;
/// Action badge appearing or leaving.
const BADGE_MS: u64 = 220;

pub(super) fn open(cx: &mut App) -> Result<WindowHandle<VolumeView>> {
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(80.), px(80.)),
                // Allow long device names and the now-playing strip at 400%.
                // The native surface is sized to the card on each layout.
                size(px(2000.), px(900.)),
            ))),
            titlebar: None,
            inactive_frame_interval: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |_, cx| cx.new(|cx: &mut Context<VolumeView>| {
            cx.on_release(|view, cx| view.images.clear(cx)).detach();
            VolumeView::new()
        }),
    )?;
    let attached = handle.update(cx, |view, window, cx| -> Result<()> {
        let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window)?.as_raw() else {
            anyhow::bail!("volume OSD requires a Windows window");
        };
        let hwnd = HWND(raw.hwnd.get() as *mut _);
        crate::volume_osd::attach(hwnd)?;
        view.backdrop_hwnd = Some(hwnd);
        window.on_window_should_close(cx, |_, _| false);
        Ok(())
    })?;
    if let Err(error) = attached {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        crate::volume_osd::detach();
        return Err(error);
    }
    Ok(handle)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entrance {
    Fade,
    /// Travels in from beyond the nearest top or bottom screen edge.
    Slide,
    /// Fades in while settling the last few pixels, coming from the side of
    /// the nearest top or bottom screen edge.
    Nudge,
}

/// How far a `Nudge` entrance travels.
const NUDGE_DISTANCE: f32 = 10.0;

#[derive(Clone)]
struct VolumeChrome {
    meter: Meter,
    entrance: Entrance,
    detail: Detail,
    animates: bool,
    halo_pulse: bool,
    height: f32,
    radius: f32,
    pad_x: f32,
    gap: f32,
    icon_size: f32,
    icon_box: Option<IconBox>,
    icon_color: u32,
    surface: Rgba,
    foreground: u32,
    track: Rgba,
    fill: Rgba,
    border: Option<(Rgba, f32)>,
    shadow: Shadow,
    gutter: f32,
    font: SharedString,
    artist_font: SharedString,
    weight: u16,
    text_size: f32,
    sheen: f32,
    bar_width: f32,
    bar_height: f32,
    ink: u32,
    /// Draw the speaker/device glyph from Segoe Fluent Icons (the system
    /// volume flyout's own glyphs) instead of the Solar SVGs.
    fluent: bool,
    /// Glass card: real acrylic under a thin `surface` tint, or the blurred
    /// wallpaper where the system has no backdrop brush.
    mica: bool,
    /// Width of the number's area from the bar's end to the card's edge; the
    /// number is centered in it. `None` sizes it from the text and `pad_x`.
    number_slot: Option<f32>,
    /// One physical pixel hairline just outside the card.
    outline: Option<Rgba>,
    /// Corner radius of the meter; `None` draws a capsule.
    bar_radius: Option<f32>,
    /// Die-cut sticker: a paper badge bulges around the icon and sparkles
    /// hang over the edge.
    sticker: bool,
    round_art: bool,
    /// Rotation of an SVG glyph, in radians.
    icon_tilt: f32,
}

impl VolumeChrome {
    fn inline_media(&self) -> bool {
        matches!(self.meter, Meter::Sprint | Meter::Mixtape)
    }

    fn level_label(&self, percent: u8) -> String {
        if self.inline_media() { format!("{percent}%") } else { percent.to_string() }
    }

    /// Left inset of the icon. A boxed icon sits as far from the left edge
    /// as from the top and bottom ones.
    fn lead(&self) -> f32 {
        match self.icon_box {
            Some(icon_box) => ((self.height - icon_box.size) / 2.0).max(0.0),
            None => self.pad_x,
        }
    }

    /// Right inset of a device name. Text needs more air than the icon, and
    /// has to clear the curve of a rounded end.
    fn text_pad(&self) -> f32 {
        let clearance = if self.icon_box.is_some() { 8.0 } else { 4.0 };
        (self.lead() + clearance).max(self.radius.min(self.height / 2.0) * 0.8)
    }
}

/// White rim of the Cute Sticker badge around its icon disc.
const STICKER_RIM: f32 = 8.0;

struct ChromeLayer {
    key: (String, bool, Option<bool>),
    chrome: VolumeChrome,
    opacity: Motion,
}

struct Glyph {
    path: SharedString,
    color: u32,
    opacity: Motion,
}

struct Caption {
    text: SharedString,
    opacity: Motion,
}

/// One track in the now-playing strip. A track change crossfades two of these.
#[derive(Clone)]
struct MediaLayer {
    key: String,
    title: SharedString,
    artist: SharedString,
    cover: Option<Arc<Image>>,
    /// The playlist moved on: "Up next" plays before the track's lines.
    eyebrow: bool,
    /// Replaced another track (or is being replaced): swipe, not just fade.
    swipe: bool,
    /// When the "Up next" intro started.
    intro: Option<Instant>,
    /// Widest of the fitted lines, in window pixels.
    text_width: f32,
    opacity: Motion,
}

impl MediaLayer {
    fn intro_active(&self, now: Instant) -> bool {
        self.intro.is_some() && self.intro_elapsed(now) < UP_NEXT_TOTAL_MS
    }

    /// Milliseconds since the "Up next" intro started.
    fn intro_elapsed(&self, now: Instant) -> f32 {
        self.intro
            .map(|start| now.saturating_duration_since(start).as_secs_f32() * 1000.0)
            .unwrap_or(f32::MAX)
    }

    /// How far the "Up next" label and chevrons have lifted away: 0 while
    /// they hold, 1 once gone. Tracks without the intro are always at 1.
    fn intro_out(&self, now: Instant) -> f32 {
        if self.intro.is_none() {
            return 1.0;
        }
        let t = (self.intro_elapsed(now) - UP_NEXT_HOLD_MS) / UP_NEXT_EXIT_MS;
        fluent_accelerate(t.clamp(0.0, 1.0))
    }

    /// How far the cover and lines have risen in after the intro.
    fn intro_in(&self, now: Instant) -> f32 {
        if self.intro.is_none() {
            return 1.0;
        }
        let t = (self.intro_elapsed(now) - UP_NEXT_HOLD_MS - UP_NEXT_CONTENT_DELAY_MS)
            / UP_NEXT_CONTENT_MS;
        fluent_decelerate(t.clamp(0.0, 1.0))
    }

    /// Cover scale and sideways share of `TRACK_SHIFT` for a track swiping in
    /// (from the right) or out (to the left) at `opacity`.
    fn swipe(&self, opacity: f32) -> (f32, f32) {
        if !self.swipe {
            return (1.0, 0.0);
        }
        let away = 1.0 - opacity.clamp(0.0, 1.0);
        let direction = if self.opacity.to > 0.5 { 1.0 } else { -1.0 };
        (1.0 - 0.5 * away, direction * away)
    }
}

pub(super) struct VolumeView {
    images: Images,
    system: System,
    content: VolumeOsdContent,
    style: VolumeOsdStyle,
    device_name: Option<String>,
    caption_dirty: bool,
    layers: Vec<ChromeLayer>,
    glyphs: Vec<Glyph>,
    captions: Vec<Caption>,
    /// Decoded app icons by session key, for `app:` glyphs.
    app_icons: std::collections::HashMap<String, Arc<Image>>,
    media: Vec<MediaLayer>,
    tilted_cover: Option<(u64, Arc<Image>)>,
    /// Re-read the playing track and re-fit its text on the next frame.
    media_dirty: bool,
    /// Height of the now-playing strip above the meter row.
    media_height: Motion,
    /// The music widget's action badge; "Up next" has none, the playlist
    /// moved on by itself.
    badge: Motion,
    /// The card is appearing from nothing: take the new size without growing.
    snap_layout: bool,
    needs_measure: bool,
    measured: bool,
    level_ready: bool,
    width: Motion,
    height: Motion,
    radius: Motion,
    level: Motion,
    visibility: Motion,
    slide: Motion,
    want_visible: bool,
    /// "Move OSD": stays up, no hide timer.
    positioning: bool,
    surface_ready: bool,
    fallback_armed: bool,
    background_set: bool,
    /// Consumed once, the first time a theme actually needs acrylic.
    backdrop_hwnd: Option<HWND>,
    /// Real acrylic under the window; `None` where it is unavailable.
    backdrop: Option<super::backdrop::Backdrop>,
    /// A fullscreen app owns the OSD's monitor. Windows scans such an app out
    /// on its own hardware plane: the acrylic brush cannot sample it and the
    /// glass shows a square corner there, so the card is painted solid.
    over_fullscreen: bool,
    /// Largest card size at this scale; see `volume_osd::set_geometry`.
    held: (f32, f32),
    last_scale: f32,
    hide_wait: Option<Task<()>>,
    ambient_frame: Option<Task<()>>,
    detail_epoch: Instant,
    /// 1 = solid, `HOVER_ALPHA` = under the pointer with "fade on hover" on.
    hover: Motion,
    /// Reveal the controls without dimming the card or activating the window.
    controls_hover: Motion,
    playing: bool,
    hover_poll: Option<Task<()>>,
}

impl VolumeView {
    fn new() -> Self {
        let system = System::load();
        let style = VolumeOsdStyle::default();
        let chrome = chrome_for(&style.theme, system, false, &style);
        let theme = style.theme.clone();
        Self {
            images: Images::default(),
            system,
            content: VolumeOsdContent::Level {
                percent: 0,
                muted: false,
            },
            style,
            device_name: None,
            caption_dirty: true,
            layers: vec![ChromeLayer {
                key: (theme, false, None),
                chrome,
                opacity: Motion::new(1.0, CROSSFADE_MS),
            }],
            glyphs: Vec::new(),
            captions: Vec::new(),
            app_icons: std::collections::HashMap::new(),
            media: Vec::new(),
            tilted_cover: None,
            media_dirty: true,
            media_height: Motion::new(0.0, SIZE_MS),
            badge: Motion::new(1.0, BADGE_MS),
            snap_layout: false,
            needs_measure: true,
            measured: false,
            level_ready: false,
            width: Motion::new(192.0, SIZE_MS),
            height: Motion::new(48.0, SIZE_MS),
            radius: Motion::new(8.0, SIZE_MS),
            level: Motion::new(0.0, LEVEL_MS),
            visibility: Motion::new(0.0, FADE_MS),
            slide: Motion::decelerate(1.0, SLIDE_MS),
            want_visible: false,
            positioning: false,
            surface_ready: false,
            fallback_armed: false,
            background_set: false,
            backdrop_hwnd: None,
            backdrop: None,
            over_fullscreen: false,
            held: (0.0, 0.0),
            last_scale: 0.0,
            hide_wait: None,
            ambient_frame: None,
            detail_epoch: Instant::now(),
            hover: Motion::new(1.0, super::HOVER_FADE_MS),
            controls_hover: Motion::new(0., 120),
            playing: false,
            hover_poll: None,
        }
    }

    pub(super) fn on_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Show { content, style } => self.show(content, style, cx),
            Command::Style {
                mut style,
                music_duration_ms,
            } => {
                if matches!(self.content, VolumeOsdContent::Media { .. }) {
                    style.enabled = music_duration_ms.is_some();
                    style.while_muted = false;
                    style.duration_ms = music_duration_ms.unwrap_or_default();
                }
                self.apply_style(style, cx);
            }
            Command::AppLevel { key, percent, muted } => {
                // A slow session scan must never reopen or replace another card.
                if self.want_visible
                    && let VolumeOsdContent::App {
                        key: current, percent: level, muted: mute, ..
                    } = &mut self.content
                    && *current == key
                {
                    *level = percent;
                    *mute = muted;
                    let now = Instant::now();
                    self.sync_chrome(now);
                    self.sync_glyph(now);
                    self.sync_level(now);
                    self.arm_hide(cx, now);
                    cx.notify();
                }
            }
            Command::Hide => self.hide(cx),
            Command::SurfaceReady => self.on_surface_ready(cx),
            Command::Positioning(active) => self.set_positioning(active, cx),
            Command::Media if self.want_visible => {
                if self.interactive()
                    && matches!(self.content, VolumeOsdContent::Media { .. })
                    && let Some((track, playing)) = crate::media_session::latest()
                {
                    let action = if playing { MediaAction::Play } else { MediaAction::Pause };
                    self.content = VolumeOsdContent::Media { track, action };
                    let now = Instant::now();
                    self.badge.retarget(1., now);
                    self.sync_glyph(now);
                }
                self.media_dirty = true;
                cx.notify();
            }
            Command::Popup(_) | Command::Media | Command::Prepare => {}
        }
    }

    pub(super) fn remove(&mut self, window: &mut Window) {
        self.hide_wait = None;
        self.backdrop = None;
        window.remove_window();
    }

    fn show(&mut self, content: VolumeOsdContent, style: VolumeOsdStyle, cx: &mut Context<Self>) {
        let now = Instant::now();
        // A transport notification from the track row must not remove the
        // slider under the pointer. Command::Media refreshes the row in place.
        if self.interactive()
            && self.want_visible
            && self.style.show_media
            && matches!(self.content, VolumeOsdContent::Level { .. })
            && matches!(content, VolumeOsdContent::Media { .. })
            && (self.controls_hover.to > 0. || Self::pointer_engaged())
        {
            self.update_hover(true, cx);
            self.media_dirty = true;
            cx.notify();
            return;
        }
        let appearing = !self.want_visible;
        if appearing {
            self.system = System::load();
            // Fully faded out: nothing on screen to grow from.
            if self.visibility.value(now) < 0.01 {
                self.snap_layout = true;
            }
        }
        self.media_dirty = true;
        let next_name = device_caption(&content);
        if self.device_name != next_name
            || self.style.theme != style.theme
            || self.style.fonts.main != style.fonts.main
        {
            self.caption_dirty = true;
        }
        self.device_name = next_name;
        self.content = content;
        self.style = style;
        let badge = if matches!(
            self.content,
            VolumeOsdContent::Media {
                action: MediaAction::UpNext,
                ..
            }
        ) {
            0.0
        } else {
            1.0
        };
        if self.snap_layout {
            self.badge = Motion::new(badge, BADGE_MS);
        } else {
            self.badge.retarget(badge, now);
        }
        self.needs_measure = true;
        self.sync_chrome(now);
        self.sync_glyph(now);
        self.sync_level(now);
        self.place();
        if appearing {
            // After `place`, so the check looks at the monitor the OSD is on.
            self.over_fullscreen = crate::volume_osd::over_fullscreen();
        }
        if !self.style.enabled {
            self.hide_wait = None;
            self.begin_exit(now);
            cx.notify();
            return;
        }
        self.want_visible = true;
        self.begin_enter(now);
        self.arm_hide(cx, now);
        self.arm_surface_fallback(cx);
        cx.notify();
    }

    fn apply_style(&mut self, style: VolumeOsdStyle, cx: &mut Context<Self>) {
        let now = Instant::now();
        let timing_changed = self.style.duration_ms != style.duration_ms
            || self.style.while_muted != style.while_muted
            || self.style.interactive != style.interactive;
        self.system = System::load();
        self.caption_dirty = true;
        self.media_dirty = true;
        self.needs_measure = true;
        self.style = style;
        self.sync_chrome(now);
        self.sync_glyph(now);
        self.place();
        if !self.style.enabled {
            self.hide_wait = None;
            self.begin_exit(now);
        } else if self.want_visible && timing_changed {
            self.arm_hide(cx, now);
        }
        cx.notify();
    }

    fn set_positioning(&mut self, active: bool, cx: &mut Context<Self>) {
        self.positioning = active;
        crate::volume_osd::set_positioning_native(active);
        let now = Instant::now();
        if active {
            self.hide_wait = None;
            self.begin_enter(now);
            self.arm_surface_fallback(cx);
        } else {
            self.arm_hide(cx, now);
        }
        cx.notify();
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.hide_wait = None;
        self.begin_exit(Instant::now());
        cx.notify();
    }

    fn on_surface_ready(&mut self, cx: &mut Context<Self>) {
        if self.surface_ready {
            return;
        }
        self.surface_ready = true;
        if self.want_visible {
            self.begin_enter(Instant::now());
        }
        cx.notify();
    }

    fn begin_enter(&mut self, now: Instant) {
        self.want_visible = true;
        crate::volume_osd::set_card_shown(true);
        // A hidden window gets no frames, so `render` would never get to call
        // `present(true)` again. Show the window here; the frame that follows
        // animates it in.
        crate::volume_osd::present(true);
        if !self.surface_ready {
            return;
        }
        self.visibility.retarget(1.0, now);
        if self.entrance() != Entrance::Fade {
            self.slide.retarget(0.0, now);
        } else {
            self.slide = Motion::new(0.0, SLIDE_MS);
        }
    }

    fn begin_exit(&mut self, now: Instant) {
        self.want_visible = false;
        self.controls_hover.retarget(0., now);
        crate::volume_osd::set_card_shown(false);
        if !self.surface_ready {
            crate::volume_osd::present(false);
            return;
        }
        self.visibility.retarget(0.0, now);
        if self.entrance() != Entrance::Fade {
            self.slide.retarget(1.0, now);
        }
    }

    fn entrance(&self) -> Entrance {
        self.incoming().chrome.entrance
    }

    fn incoming(&self) -> &ChromeLayer {
        self.layers
            .iter()
            .find(|layer| layer.opacity.to >= 0.5)
            .or_else(|| self.layers.last())
            .expect("volume chrome")
    }

    fn place(&self) {
        let display = crate::volume_osd::resolve_display(&self.style.display);
        crate::volume_osd::set_placement(display, self.style.position_x, self.style.position_y);
    }

    fn interactive(&self) -> bool {
        self.style.interactive
            && !self.positioning
            && matches!(
                self.content,
                VolumeOsdContent::Level { .. }
                    | VolumeOsdContent::App { .. }
                    | VolumeOsdContent::Media { .. }
            )
    }

    fn pointer_engaged() -> bool {
        crate::volume_osd::pointer_over_card() || crate::volume_osd::input::dragging()
    }

    fn hover_targets(&self, over: bool) -> (f32, bool) {
        if !over || self.positioning {
            (1., false)
        } else if self.interactive() {
            (1., self.want_visible)
        } else if self.style.fade_on_hover {
            (super::HOVER_ALPHA, false)
        } else {
            (1., false)
        }
    }

    fn update_hover(&mut self, over: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let (target, active) = self.hover_targets(over);
        if self.hover.to != target {
            self.hover.retarget(target, now);
            cx.notify();
        }
        if (self.controls_hover.to > 0.) != active {
            self.controls_hover.retarget(if active { 1. } else { 0. }, now);
            if self.want_visible && !active {
                self.arm_hide(cx, now);
            }
            cx.notify();
        }
    }

    /// Each show restarts the hide delay. `while_muted` cancels it and stays up.
    /// The task is replaced, which cancels the previous wait. The callback must
    /// not drop `hide_wait`: that task is the one currently running.
    fn arm_hide(&mut self, cx: &mut Context<Self>, now: Instant) {
        // "While muted" is about the output; a muted app still times out.
        let output_muted =
            self.content.is_muted() && !matches!(self.content, VolumeOsdContent::App { .. });
        if self.positioning || (self.style.while_muted && output_muted) {
            self.hide_wait = None;
            return;
        }
        if self.style.duration_ms == 0 {
            self.hide_wait = None;
            self.begin_exit(now);
            return;
        }
        if self.interactive() && self.controls_hover.to > 0. {
            self.hide_wait = None;
            return;
        }
        // The "Up next" intro plays first; the track still gets its full time.
        let intro = match self.content {
            VolumeOsdContent::Media {
                action: MediaAction::UpNext,
                ..
            } => UP_NEXT_TOTAL_MS as u64,
            _ => 0,
        };
        let wait = self.style.duration_ms as u64 + intro;
        self.hide_wait = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait))
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.interactive() && Self::pointer_engaged() {
                    view.update_hover(true, cx);
                    return;
                }
                view.begin_exit(Instant::now());
                cx.notify();
            });
        }));
    }

    fn arm_surface_fallback(&mut self, cx: &mut Context<Self>) {
        if self.surface_ready || self.fallback_armed {
            return;
        }
        self.fallback_armed = true;
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = view.update(cx, |view, cx| {
                view.fallback_armed = false;
                if !view.surface_ready && view.want_visible {
                    view.on_surface_ready(cx);
                }
            });
        })
        .detach();
    }

    fn sync_chrome(&mut self, now: Instant) {
        let theme = normalize_theme(&self.style.theme).to_string();
        let muted_bit = self.content.is_muted() && (theme != "Windows" || self.style.colors != [None; 2]);
        let lock = match (&self.content, theme.as_str()) {
            (VolumeOsdContent::LockKey { on, .. }, super::theme::DEFAULT_THEME | "Opal") => Some(*on),
            _ => None,
        };
        // A hidden/prewarmed window has no previous card to crossfade from.
        // Its placeholder must not register a font on the first real show.
        if !self.measured || self.snap_layout {
            self.layers.clear();
        }
        let key = (theme, muted_bit, lock);
        let system = self.system;
        let mut matched = false;
        for layer in &mut self.layers {
            let current = layer.key == key;
            layer.opacity.retarget(if current { 1.0 } else { 0.0 }, now);
            if current {
                layer.chrome = chrome_for_event(&key.0, system, muted_bit, &self.style, lock);
                matched = true;
            }
        }
        if !matched {
            let chrome = chrome_for_event(&key.0, system, muted_bit, &self.style, lock);
            let opacity = if self.layers.is_empty() {
                Motion::new(1.0, CROSSFADE_MS)
            } else {
                let mut opacity = Motion::new(0.0, CROSSFADE_MS);
                opacity.retarget(1.0, now);
                opacity
            };
            self.layers.push(ChromeLayer { key, chrome, opacity });
        }
        self.layers
            .retain(|layer| layer.opacity.to > 0.0 || layer.opacity.active(now));
    }

    fn sync_glyph(&mut self, now: Instant) {
        // The music badge is too small for Fluent's hairline glyphs.
        let media = matches!(self.content, VolumeOsdContent::Media { .. });
        let id: SharedString = if let Some(id) = self.app_glyph() {
            id.into()
        } else if self.incoming().chrome.fluent && !media {
            fluent_glyph(&self.content).into()
        } else {
            content_glyph(&self.content).into()
        };
        let color = self.incoming().chrome.icon_color;
        let mut matched = false;
        for glyph in &mut self.glyphs {
            let current = glyph.path == id && glyph.color == color;
            glyph.opacity.retarget(if current { 1.0 } else { 0.0 }, now);
            if current {
                matched = true;
            }
        }
        if !matched {
            let opacity = if self.glyphs.is_empty() {
                Motion::new(1.0, 140)
            } else {
                let mut opacity = Motion::new(0.0, 140);
                opacity.retarget(1.0, now);
                opacity
            };
            self.glyphs.push(Glyph {
                path: id,
                color,
                opacity,
            });
        }
        self.glyphs
            .retain(|glyph| glyph.opacity.to > 0.0 || glyph.opacity.active(now));
    }

    /// `app:<key>` (or `app-muted:<key>`) for an app with an icon; the icon is
    /// decoded once and kept while its glyph is on screen.
    fn app_glyph(&mut self) -> Option<String> {
        let VolumeOsdContent::App {
            key, icon, muted, ..
        } = &self.content
        else {
            return None;
        };
        let png = icon.as_ref()?;
        let live: Vec<&str> = self
            .glyphs
            .iter()
            .filter_map(|glyph| app_glyph_key(&glyph.path))
            .collect();
        self.app_icons
            .retain(|known, _| known == key || live.contains(&known.as_str()));
        self.app_icons
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Image::from_bytes(gpui::ImageFormat::Png, (**png).clone())));
        Some(if *muted {
            format!("app-muted:{key}")
        } else {
            format!("app:{key}")
        })
    }

    fn sync_level(&mut self, now: Instant) {
        // No meter on screen: keep the bar where it was for the next volume change.
        if matches!(self.content, VolumeOsdContent::LockKey { .. }) {
            return;
        }
        let target = f32::from(self.content.percent()) / 100.0;
        if !self.level_ready {
            self.level = Motion::new(target, LEVEL_MS);
            self.level_ready = true;
        } else {
            self.level.retarget(target, now);
        }
    }

    fn sync_captions(&mut self, text: Option<String>, now: Instant) {
        let Some(text) = text else {
            for caption in &mut self.captions {
                caption.opacity.retarget(0.0, now);
            }
            self.captions
                .retain(|caption| caption.opacity.to > 0.0 || caption.opacity.active(now));
            return;
        };
        let text = SharedString::from(text);
        let mut matched = false;
        for caption in &mut self.captions {
            let current = caption.text == text;
            caption.opacity.retarget(if current { 1.0 } else { 0.0 }, now);
            if current {
                matched = true;
            }
        }
        if !matched {
            let opacity = if self.captions.is_empty() {
                Motion::new(1.0, FADE_MS)
            } else {
                let mut opacity = Motion::new(0.0, FADE_MS);
                opacity.retarget(1.0, now);
                opacity
            };
            self.captions.push(Caption { text, opacity });
        }
        self.captions
            .retain(|caption| caption.opacity.to > 0.0 || caption.opacity.active(now));
    }

    /// Crossfade the strip to `next`, or fade it out. A re-fit of the same
    /// track (new theme font, art arriving late) updates it in place.
    fn sync_media(&mut self, next: Option<MediaLayer>, now: Instant, snap: bool) {
        let key = next.as_ref().map(|layer| layer.key.clone());
        // A different track takes over from one already on screen.
        let replacing = !snap
            && key.is_some()
            && !self.media.is_empty()
            && !self.media.iter().any(|layer| key.as_ref() == Some(&layer.key));
        let mut matched = false;
        for layer in &mut self.media {
            let current = key.as_ref() == Some(&layer.key);
            if snap {
                layer.opacity = Motion::new(if current { 1.0 } else { 0.0 }, FADE_MS);
            } else if replacing {
                layer.swipe = true;
                layer.opacity.retarget_with_duration(0.0, now, TRACK_MS);
            } else {
                layer.opacity.retarget(if current { 1.0 } else { 0.0 }, now);
            }
            if current && let Some(next) = next.as_ref() {
                layer.title = next.title.clone();
                layer.artist = next.artist.clone();
                layer.text_width = next.text_width;
                layer.cover = next.cover.clone();
                matched = true;
            }
        }
        if let Some(mut next) = next.filter(|_| !matched) {
            next.opacity = if snap {
                Motion::new(1.0, FADE_MS)
            } else if self.media.is_empty() {
                // A strip that grows in fades in with the growth.
                let mut opacity = Motion::new(0.0, SIZE_MS);
                opacity.retarget(1.0, now);
                opacity
            } else {
                // A track change swipes in over the old one.
                next.swipe = true;
                let mut opacity = Motion::new(0.0, TRACK_MS);
                opacity.retarget(1.0, now);
                opacity
            };
            if next.eyebrow {
                next.intro = Some(now);
            }
            self.media.push(next);
        }
        self.media
            .retain(|layer| layer.opacity.to > 0.0 || layer.opacity.active(now));
    }
}

impl Render for VolumeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if !self.background_set {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            self.background_set = true;
        }
        // Leave DirectWrite untouched until the first actual content arrives.
        if !self.measured && !self.want_visible {
            return div().size_full();
        }
        let window_scale = window.scale_factor().max(0.01);
        let monitor_scale = crate::volume_osd::monitor_scale().max(0.01);
        let scale = monitor_scale / window_scale * self.style.scale.clamp(0.1, 4.0);
        if (self.last_scale - scale).abs() > 0.01 {
            self.last_scale = scale;
            self.held = (0.0, 0.0);
            self.needs_measure = true;
            self.caption_dirty = true;
        }
        self.layers
            .retain(|layer| layer.opacity.to > 0.0 || layer.opacity.active(now));
        self.glyphs
            .retain(|glyph| glyph.opacity.to > 0.0 || glyph.opacity.active(now));
        self.captions
            .retain(|caption| caption.opacity.to > 0.0 || caption.opacity.active(now));
        for layer in &self.layers {
            fonts::ensure(&layer.chrome.font, cx);
        }

        self.media
            .retain(|layer| layer.opacity.to > 0.0 || layer.opacity.active(now));
        // Fonts and scale fit the track's text as much as a device name's.
        self.media_dirty |= self.caption_dirty;
        let snap = std::mem::take(&mut self.snap_layout);
        if self.media_dirty {
            self.media_dirty = false;
            let chrome = self.incoming().chrome.clone();
            let source = match &self.content {
                VolumeOsdContent::Media { track, action } => {
                    self.playing = *action != MediaAction::Pause;
                    Some((track.clone(), *action == MediaAction::UpNext))
                }
                VolumeOsdContent::Level { .. } if self.style.show_media => {
                    // Keep the track available for a second click after pausing.
                    let keep_paused = self.interactive()
                        && self.media.iter().any(|layer| layer.opacity.to > 0.)
                        && (self.controls_hover.to > 0. || Self::pointer_engaged());
                    crate::media_session::latest().and_then(|(track, playing)| {
                        self.playing = playing;
                        (playing || keep_paused).then_some((track, false))
                    })
                }
                _ => None,
            };
            // Register before shaping, including outgoing layers during a theme change.
            if source.as_ref().is_some_and(|(track, _)| !track.artist.is_empty())
                || self.media.iter().any(|layer| !layer.artist.is_empty())
            {
                for layer in &self.layers {
                    fonts::ensure(&layer.chrome.artist_font, cx);
                }
            }
            let measure_window = &*window;
            let next = source.map(|(playing, eyebrow)| {
                let max = MEDIA_TEXT_MAX * scale;
                let (title_weight, title_size) = title_type(&chrome, scale);
                let (artist_weight, artist_size) = artist_type(&chrome, scale);
                let measure_title = |text: &str| {
                    measure_styled(text, &chrome.font, title_weight, title_size, measure_window)
                };
                let measure_artist = |text: &str| {
                    measure_styled(text, &chrome.artist_font, artist_weight, artist_size, measure_window)
                };
                let title = if chrome.meter == Meter::Sprint {
                    fit_text(&playing.title.to_uppercase(), max, measure_title)
                } else {
                    fit_text(&playing.title, max, measure_title)
                };
                let artist = fit_text(&playing.artist, max, measure_artist);
                let (intro_weight, intro_size) = intro_type(&chrome, scale);
                let eyebrow_width = if eyebrow {
                    measure_styled(UP_NEXT, &chrome.font, intro_weight, intro_size, measure_window)
                } else {
                    0.0
                };
                let text_width = measure_title(&title)
                    .max(measure_artist(&artist))
                    .max(eyebrow_width);
                MediaLayer {
                    key: format!("{}\u{1}{}\u{1}{eyebrow}", playing.title, playing.artist),
                    title: title.into(),
                    artist: artist.into(),
                    cover: playing.cover.as_ref().map(|image| {
                        if chrome.meter != Meter::Mixtape {
                            return image.clone();
                        }
                        if let Some((id, cached)) = &self.tilted_cover
                            && *id == image.id
                        {
                            return cached.clone();
                        }
                        let cover = tilted_art(image).unwrap_or_else(|| image.clone());
                        self.tilted_cover = Some((image.id, cover.clone()));
                        cover
                    }),
                    eyebrow,
                    swipe: false,
                    intro: None,
                    text_width,
                    opacity: Motion::new(0.0, FADE_MS),
                }
            });
            self.sync_media(next, now, snap);
            self.needs_measure = true;
        }

        if self.caption_dirty {
            self.caption_dirty = false;
            let chrome = self.incoming().chrome.clone();
            let measure_window = &*window;
            let fitted = self.device_name.clone().map(|name| {
                fit_name(&name, NAME_MAX_WIDTH * scale, |text| {
                    measure_text(text, &chrome, scale, measure_window)
                })
            });
            self.sync_captions(fitted, now);
            self.needs_measure = true;
        }

        let chrome = self.incoming().chrome.clone();
        let percent_slot = measure_text(&chrome.level_label(100), &chrome, scale, window).max(20.0 * scale);
        let name_width = self
            .captions
            .iter()
            .find(|caption| caption.opacity.to > 0.5)
            .map(|caption| measure_text(&caption.text, &chrome, scale, window))
            .unwrap_or(0.0);
        let pad = chrome.pad_x * scale;
        let lead = chrome.lead() * scale;
        let text_pad = chrome.text_pad() * scale;
        let gap = chrome.gap * scale;
        let icon_slot = chrome
            .icon_box
            .map(|icon_box| icon_box.size)
            .unwrap_or(chrome.icon_size)
            * scale;
        let bar_w = chrome.bar_width * scale;
        let bar_h = chrome.bar_height * scale;
        let bar_r = chrome
            .bar_radius
            .map(|corner| corner * scale)
            .unwrap_or(bar_h / 2.0)
            .min(bar_h / 2.0);
        // A device switch or lock key shows only the glyph and a caption.
        let device_mode = matches!(
            self.content,
            VolumeOsdContent::Device { .. } | VolumeOsdContent::LockKey { .. }
        );
        // The music widget: cover, lines, and the action's glyph at the end.
        let media_mode = matches!(self.content, VolumeOsdContent::Media { .. });
        let (number_lead, number_trail) = if chrome.number_slot.is_some() {
            (0.0, 0.0)
        } else {
            // The slot already centers the number, so it needs a little less
            // than a device name does.
            (gap * NUMBER_GAP, (text_pad - 4.0 * scale).max(pad))
        };
        let number_w = chrome
            .number_slot
            .map(|slot| (slot * scale).max(percent_slot))
            .unwrap_or(number_lead + percent_slot + number_trail);
        let base = if device_mode {
            lead + icon_slot + text_pad
        } else {
            lead + icon_slot + gap + bar_w + number_w
        };
        let extra = if name_width > 0.0 {
            gap + name_width
        } else {
            0.0
        };
        // The strip's cover lines up with the icon below it and sits as far
        // from the top edge as from the left one.
        let media_inset = (chrome.lead() * scale).max(8.0 * scale);
        let cover = COVER * scale;
        let media_text_x = media_inset + cover + gap;
        let widget_cover = WIDGET_COVER * scale;
        // Tighter than the strip: the widget is all cover and text.
        let widget_inset = media_inset.min(10.0 * scale);
        let widget_base = widget_inset + widget_cover + gap + text_pad;
        let incoming_media = self.media.iter().find(|layer| layer.opacity.to > 0.5);
        let has_media = incoming_media.is_some();
        // Use one line for the two transparent type treatments. Reserve the
        // widest level so the cover stays put when the number changes.
        let inline_level = chrome.inline_media() && incoming_media.is_some()
            && !media_mode && !device_mode;
        let widget_tail = if inline_level {
            gap * 1.6 + icon_slot + percent_slot
        } else {
            0.
        } + if chrome.meter == Meter::Sprint { 24. * scale } else { 0. };
        // Keep the circular gauge for level-only notifications. With a track,
        // expand to the normal two-row layout so the cover and text have room.
        let dial = chrome.meter == Meter::Dial && incoming_media.is_none()
            && !device_mode && !media_mode;
        let (target_w, target_h, media_h) = if dial {
            (meters::DIAMETER * scale, meters::DIAMETER * scale, 0.0)
        } else if media_mode || inline_level {
            (
                widget_base + widget_tail + incoming_media.map_or(0.0, |layer| layer.text_width),
                (chrome.height * scale).max(widget_cover + widget_inset * 2.0),
                0.0,
            )
        } else {
            let (media_w, media_h) = match incoming_media {
                Some(layer) => (media_text_x + layer.text_width + text_pad, media_inset + cover),
                None => (0.0, 0.0),
            };
            (
                (base + extra).max(icon_slot + lead * 2.0).max(media_w),
                (chrome.height * scale + media_h).max(1.0),
                media_h,
            )
        };
        let target_r = if dial { target_h / 2. } else { chrome.radius * scale };
        if self.needs_measure && target_w >= 8.0 {
            if self.measured && !snap {
                self.width.retarget(target_w, now);
                self.height.retarget(target_h, now);
                self.radius.retarget(target_r, now);
                self.media_height.retarget(media_h, now);
            } else {
                self.width = Motion::new(target_w, SIZE_MS);
                self.height = Motion::new(target_h, SIZE_MS);
                self.radius = Motion::new(target_r, SIZE_MS);
                self.media_height = Motion::new(media_h, SIZE_MS);
                self.measured = true;
            }
            self.needs_measure = false;
        }

        let width = self.width.value(now).max(1.0);
        let height = self.height.value(now).max(1.0);
        let radius = self
            .radius
            .value(now)
            .clamp(0.0, width.min(height) / 2.0);
        let slide_theme = chrome.entrance != Entrance::Fade;
        let slide = if !self.surface_ready {
            1.0
        } else if slide_theme {
            self.slide.value(now)
        } else {
            0.0
        };
        let shown = if self.surface_ready {
            self.visibility.value(now)
        } else {
            1.0
        };
        let lingering = if !self.surface_ready {
            false
        } else if slide_theme {
            shown > 0.02 || slide < 0.98
        } else {
            shown > 0.02
        };
        let should_present = self.want_visible || lingering;
        let interactive = self.interactive();
        if !interactive && self.controls_hover.to > 0. {
            self.update_hover(false, cx);
        }
        if !(should_present && (self.style.fade_on_hover || interactive) && !self.positioning) {
            self.hover_poll = None;
            self.hover.retarget(1.0, now);
        } else if self.hover_poll.is_none() {
            self.hover_poll = Some(cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor()
                        .timer(super::HOVER_POLL_INTERVAL)
                        .await;
                    let over = Self::pointer_engaged();
                    let updated = view.update(cx, |view, cx| {
                        view.update_hover(over, cx);
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }));
        }
        let controls_alpha = self.controls_hover.value(now);
        let alpha = shown * self.hover.value(now);
        let moving = self.hover.active(now)
            || self.controls_hover.active(now)
            || self.width.active(now)
            || self.height.active(now)
            || self.radius.active(now)
            || self.media_height.active(now)
            || self.badge.active(now)
            || self
                .media
                .iter()
                .any(|layer| layer.opacity.active(now) || layer.intro_active(now))
            || self.visibility.active(now)
            || (slide_theme && self.slide.active(now))
            || self.level.active(now)
            || self.layers.iter().any(|layer| layer.opacity.active(now))
            || self.glyphs.iter().any(|glyph| glyph.opacity.active(now))
            || self.captions.iter().any(|caption| caption.opacity.active(now));
        let ambient = should_present
            && self.layers.iter().any(|layer| {
                layer.chrome.animates && layer.opacity.value(now) > 0.01
            });
        if should_present && moving {
            window.request_animation_frame();
        } else if ambient && self.ambient_frame.is_none() {
            let interval = super::ambient_interval(chrome.halo_pulse);
            self.ambient_frame = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(interval).await;
                let _ = view.update(cx, |view, cx| {
                    view.ambient_frame = None;
                    cx.notify();
                });
            }));
        }

        // Whole physical pixels, so the card's edges and hairline stay crisp.
        let gutter = (chrome.gutter * scale * window_scale).round() / window_scale;
        // Themes that do not travel across the screen keep their window still,
        // sized for the largest card seen so far, and move the card inside it.
        // Resizing the window every animation frame rebuilt GPUI's swap chain
        // each frame and made the whole desktop stutter.
        let still_window = matches!(chrome.entrance, Entrance::Nudge | Entrance::Fade);
        let held = (still_window && self.surface_ready).then(|| {
            self.held.0 = self.held.0.max(width).max(self.width.to);
            self.held.1 = self.held.1.max(height).max(self.height.to);
            (
                (self.held.0 * window_scale).ceil() as i32,
                (self.held.1 * window_scale).ceil() as i32,
            )
        });
        // Publish the same animated, DPI-scaled layout we draw below. A long
        // title can widen the meter, and two themes put it beside the track.
        let spare = (width - base).max(0.0);
        let name_slot = if device_mode { spare } else { 0.0 };
        let bar_w = if device_mode { bar_w } else { bar_w + spare };
        let strip_h = self.media_height.value(now).clamp(0.0, height);
        let row_h = (height - strip_h).max(1.0);
        let bar_left = lead + icon_slot + gap;
        let controls = if !interactive {
            Controls::Dismiss
        } else if media_mode {
            Controls::Track
        } else if inline_level {
            Controls::Inline {
                speaker_x: (width - text_pad - widget_tail + gap * 0.5) * window_scale,
            }
        } else if dial {
            Controls::Dial
        } else {
            Controls::Bar {
                strip: if has_media { strip_h * window_scale } else { 0. },
                left: bar_left * window_scale,
                width: bar_w * window_scale,
                gap: gap * window_scale,
            }
        };
        let app = match &self.content {
            VolumeOsdContent::App { key, .. } if interactive => Some(key.clone()),
            _ => None,
        };
        let origin = crate::volume_osd::set_geometry(
            (width * window_scale).round() as i32,
            (height * window_scale).round() as i32,
            ((width + gutter * 2.0) * window_scale).round() as i32,
            ((height + gutter * 2.0) * window_scale).round() as i32,
            (gutter * window_scale).round() as i32,
            (gutter * window_scale).round() as i32,
            slide,
            // Until the first paint lands the window waits fully off screen.
            match chrome.entrance {
                Entrance::Nudge if self.surface_ready => {
                    Some((NUDGE_DISTANCE * scale * window_scale).round() as i32)
                }
                Entrance::Fade if self.surface_ready => Some(0),
                _ => None,
            },
            held,
            controls,
            app,
        );
        let (card_x, card_y) = (origin.0 as f32 / window_scale, origin.1 as f32 / window_scale);
        crate::volume_osd::present(should_present);

        let weights: Vec<(VolumeChrome, f32)> = {
            let mut weights: Vec<(VolumeChrome, f32)> = self
                .layers
                .iter()
                .map(|layer| (layer.chrome.clone(), layer.opacity.value(now).max(0.0)))
                .collect();
            let sum: f32 = weights.iter().map(|(_, weight)| *weight).sum();
            if sum < 0.001 {
                weights = vec![(chrome.clone(), 1.0)];
            }
            weights
        };
        let mut surface = mix_rgba(weights.iter().map(|(chrome, weight)| (chrome.surface, *weight)));
        let glass_share = {
            let total: f32 = weights.iter().map(|(_, weight)| *weight).sum();
            let glass: f32 = weights
                .iter()
                .filter(|(chrome, _)| chrome.mica)
                .map(|(_, weight)| *weight)
                .sum();
            if total > 0.001 { glass / total } else { 0.0 }
        };
        let track = mix_rgba(weights.iter().map(|(chrome, weight)| (chrome.track, *weight)));
        let fill = mix_rgba(weights.iter().map(|(chrome, weight)| (chrome.fill, *weight)));
        let foreground = mix_rgb(weights.iter().map(|(chrome, weight)| (chrome.foreground, *weight)));
        let detail_phase = now.duration_since(self.detail_epoch).as_secs_f32() / 2.4;
        let neon_pulse = 0.825 + 0.175 * (std::f32::consts::TAU * now.duration_since(self.detail_epoch).as_secs_f32() / 4.0).cos();
        let shadow = match chrome.shadow {
            Shadow::Soft => None,
            Shadow::Drop(color, y, blur) => Some(paint_shadow((0.0, y), blur, color, scale)),
            Shadow::Hard(color, x, y) => Some(paint_shadow((x, y), 0.0, color, scale)),
            Shadow::Halo(mut color, blur) => {
                if chrome.halo_pulse {
                    color.a *= neon_pulse;
                }
                Some(paint_shadow((0.0, 0.0), blur, color, scale))
            }
        };
        let glyphs: Vec<(SharedString, u32, f32)> = self
            .glyphs
            .iter()
            .map(|glyph| (glyph.path.clone(), glyph.color, glyph.opacity.value(now)))
            .filter(|(_, _, opacity)| *opacity > 0.01)
            .collect();
        let captions: Vec<(SharedString, f32)> = self
            .captions
            .iter()
            .map(|caption| (caption.text.clone(), caption.opacity.value(now)))
            .filter(|(_, opacity)| *opacity > 0.01)
            .collect();
        let detail_layers: Vec<(VolumeChrome, f32)> = weights
            .iter()
            .filter(|(_, opacity)| *opacity > 0.01)
            .cloned()
            .collect();
        let media: Vec<(MediaLayer, f32)> = self
            .media
            .iter()
            .map(|layer| (layer.clone(), layer.opacity.value(now)))
            .filter(|(_, opacity)| *opacity > 0.01)
            .collect();
        let level = self.level.value(now).clamp(0.0, 1.0);
        let percent = self.content.percent();
        let label = chrome.level_label(percent);

        // Real acrylic: the glass follows the card's bounds, fade and theme
        // crossfade; GPUI only lays a thin tint over it.
        if glass_share > 0.0 && let Some(hwnd) = self.backdrop_hwnd.take() {
            match super::backdrop::Backdrop::new(
                hwnd,
                glass_luminosity(self.system.light),
                super::backdrop::Material::Acrylic,
                cx,
            ) {
                Ok(brush) => self.backdrop = Some(brush),
                Err(error) => eprintln!("volume OSD: no acrylic backdrop: {error:#}"),
            }
        }
        let glass = match &mut self.backdrop {
            Some(backdrop) if backdrop.usable() && self.over_fullscreen => {
                backdrop.set_opacity(0.0);
                false
            }
            Some(backdrop) if backdrop.usable() => {
                backdrop.set_luminosity(glass_luminosity(self.system.light));
                backdrop.update(
                    [card_x, card_y, width, height].map(|v| (v * window_scale).round()),
                    radius * window_scale,
                    alpha * glass_share,
                );
                backdrop.usable()
            }
            _ => false,
        };
        if glass {
            surface.a -= glass_share * (1.0 - glass_tint(self.system.light));
        }
        let mut images = Images::default();
        if !should_present {
            self.images.update(images, Some(window), cx);
            return div().size_full();
        }
        // Fallback: sample the wallpaper where the card settles, not mid-slide.
        // Over a fullscreen app the wallpaper is not what is behind the card.
        let mica = if chrome.mica && !glass && !self.over_fullscreen {
            let final_w = (self.width.to * window_scale).round() as i32;
            let final_h = (self.height.to * window_scale).round() as i32;
            crate::volume_osd::card_rect(final_w, final_h)
                .and_then(|(monitor, rect)| super::mica::crop(monitor, rect))
        } else {
            None
        };
        if chrome.mica && !glass && mica.is_none() && super::mica::pending() {
            // Still blurring in the background; repaint once it is ready.
            window.request_animation_frame();
        }
        let mut card = div()
            .absolute()
            .left(px(card_x))
            .top(px(card_y))
            .w(px(width))
            .h(px(height))
            .rounded(px(radius))
            .opacity(alpha);
        card = match &mica {
            Some(wallpaper) => {
                let mut tint = surface;
                tint.a = if self.system.light { 0.62 } else { 0.72 };
                card.child(
                    images.img(wallpaper)
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(radius))
                        .object_fit(ObjectFit::Fill),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(radius))
                        .bg(tint),
                )
            }
            None => card.bg(surface),
        };
        // GPUI shadows are filled, not hollow: under a translucent card one
        // would darken the glass. The acrylic card's is painted only outside
        // the card's rectangle, in four strips around it. (A shadow layer
        // under the glass in the backdrop left a ghost rectangle on screen.)
        let on_glass = glass && chrome.mica;
        let mut outer_shadow = Vec::new();
        card = match shadow {
            Some(shadow) if on_glass => {
                let viewport = window.viewport_size();
                let (view_w, view_h) = (viewport.width.as_f32(), viewport.height.as_f32());
                let (right, bottom) = (card_x + width, card_y + height);
                // (left, top, width, height) of each strip, in window pixels.
                let strips = [
                    (0.0, 0.0, view_w, card_y),
                    (0.0, bottom, view_w, view_h - bottom),
                    (0.0, card_y, card_x, height),
                    (right, card_y, view_w - right, height),
                ];
                for (left, top, strip_w, strip_h) in strips {
                    if strip_w <= 0.0 || strip_h <= 0.0 {
                        continue;
                    }
                    outer_shadow.push(
                        div()
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .w(px(strip_w))
                            .h(px(strip_h))
                            .overflow_hidden()
                            .opacity(alpha)
                            .child(
                                div()
                                    .absolute()
                                    .left(px(card_x - left))
                                    .top(px(card_y - top))
                                    .w(px(width))
                                    .h(px(height))
                                    .rounded(px(radius))
                                    .shadow(vec![shadow.clone()]),
                            ),
                    );
                }
                card
            }
            _ if on_glass => card,
            Some(shadow) => card.shadow(vec![shadow]),
            None if chrome.surface.a > 0.0 => card.shadow_md(),
            None => card,
        };
        // Cute Sticker's die-cut contour: the pill plus a round badge bulging
        // around the icon and two sparkles hanging over the edge.
        let sticker_weight = detail_layers
            .iter()
            .filter(|(layer, _)| layer.sticker)
            .map(|(_, weight)| *weight)
            .sum::<f32>()
            .min(1.0);
        // The music widget has no glyph to ring: its sparkles hang off the cover.
        let (badge, badge_x, badge_y) = if media_mode {
            (widget_cover, widget_inset, (height - widget_cover) / 2.0)
        } else {
            let badge = icon_slot + STICKER_RIM * 2.0 * scale;
            (
                badge,
                lead + (icon_slot - badge) / 2.0,
                strip_h + (row_h - badge) / 2.0,
            )
        };
        let paper_badge = sticker_weight * if media_mode { 0.0 } else { 1.0 };
        // (left, top, size, tilt): one over the top right edge, a smaller one
        // on the badge's lower left.
        let stars = [
            if media_mode {
                // Over the cover's corner; the end belongs to the badge.
                (media_inset + widget_cover * 0.62, -11.0 * scale, 22.0 * scale, 0.21)
            } else {
                (width - 34.0 * scale, -11.0 * scale, 22.0 * scale, 0.21)
            },
            (
                badge_x + badge * if media_mode { 0.0 } else { 0.14 } - 7.0 * scale,
                badge_y + badge * 0.86 - 7.0 * scale,
                14.0 * scale,
                -0.3,
            ),
        ];
        let star = |id: &'static str, (left, top, size, tilt): (f32, f32, f32, f32), drop: f32| {
            svg()
                .path(id)
                .absolute()
                .left(px(left))
                .top(px(top + drop))
                .size(px(size))
                .with_transformation(Transformation::rotate(radians(tilt)))
        };
        if sticker_weight > 0.01 {
            // Every shadow first, then the paper: no piece shades another.
            if let Shadow::Drop(color, y, blur) = chrome.shadow {
                card = card.child(
                    div()
                        .absolute()
                        .left(px(badge_x))
                        .top(px(badge_y))
                        .size(px(badge))
                        .rounded(px(badge / 2.0))
                        .shadow(vec![paint_shadow((0.0, y), blur, color, scale)])
                        .opacity(paper_badge),
                );
                let mut soft = color;
                soft.a *= 0.6;
                for sparkle in stars {
                    card = card.child(
                        star("sticker-star-paper", sparkle, y * scale)
                            .text_color(soft)
                            .opacity(sticker_weight),
                    );
                }
            }
            card = card
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(radius))
                        .bg(rgb(0xffffff))
                        .opacity(sticker_weight),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(badge_x))
                        .top(px(badge_y))
                        .size(px(badge))
                        .rounded(px(badge / 2.0))
                        .bg(rgb(0xffffff))
                        .opacity(paper_badge),
                );
            for sparkle in stars {
                card = card.child(
                    star("sticker-star-paper", sparkle, 0.0)
                        .text_color(rgb(0xffffff))
                        .opacity(sticker_weight),
                );
            }
        }
        let mut contents = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(radius));
        if chrome.sheen > 0.0 {
            contents = contents.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .size_full()
                    .rounded(px(radius))
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(color_alpha(0xffffff, chrome.sheen * surface.a), 0.0),
                        linear_color_stop(color_alpha(0xffffff, 0.0), 0.55),
                    )),
            );
        }
        for (layer, weight) in &detail_layers {
            if !matches!(layer.detail, Detail::None) {
                contents = contents.child(details::render(
                    &detail_look(layer),
                    width,
                    height,
                    scale,
                    *weight,
                    detail_phase,
                    radius,
                ));
            }
        }
        let mut icon = div()
            .relative()
            .flex_shrink_0()
            .w(px(icon_slot))
            .h(px(icon_slot));
        for (layer, weight) in &detail_layers {
            if let Some(icon_box) = layer.icon_box {
                let box_size = icon_box.size * scale;
                let corner = icon_box
                    .radius
                    .map(|corner| corner * scale)
                    .unwrap_or_else(|| (radius * box_size / height.max(1.0)).min(box_size / 2.0));
                let mut holder = div()
                    .absolute()
                    .left(px((icon_slot - box_size) / 2.0))
                    .top(px((icon_slot - box_size) / 2.0))
                    .w(px(box_size))
                    .h(px(box_size))
                    .rounded(px(corner.min(box_size / 2.0)))
                    .bg(icon_box.fill)
                    .opacity(*weight);
                if let Some((color, line)) = icon_box.border {
                    holder = border_width(holder, (line * scale).max(1.0)).border_color(color);
                }
                icon = icon.child(holder);
            }
        }
        for (path, color, opacity) in &glyphs {
            icon = icon.child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(*opacity)
                    .child(match path.strip_prefix("fluent:") {
                        _ if app_glyph_key(path).is_some() => {
                            let size = chrome.icon_size * scale;
                            let muted = path.starts_with("app-muted:");
                            match app_glyph_key(path).and_then(|key| self.app_icons.get(key)) {
                                Some(image) => images.img(image)
                                    .size(px(size))
                                    .object_fit(ObjectFit::Contain)
                                    // Muted: the app's icon stays, faded.
                                    .opacity(if muted { 0.4 } else { 1.0 })
                                    .into_any_element(),
                                None => div().size(px(size)).into_any_element(),
                            }
                        }
                        Some(code) => {
                            let glyph = u32::from_str_radix(code, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .unwrap_or(' ');
                            div()
                                .font_family(fluent_font())
                                .text_size(px(chrome.icon_size * scale))
                                .line_height(px(chrome.icon_size * scale))
                                .text_color(rgb(*color))
                                .child(glyph.to_string())
                                .into_any_element()
                        }
                        None => {
                            let mut glyph = svg()
                                .path(path.clone())
                                .size(px(chrome.icon_size * scale))
                                .text_color(rgb(*color));
                            if chrome.icon_tilt != 0.0 {
                                glyph = glyph.with_transformation(Transformation::rotate(
                                    radians(chrome.icon_tilt),
                                ));
                            }
                            glyph.into_any_element()
                        }
                    }),
            );
        }
        if strip_h > 0.5 && !media.is_empty() {
            contents = contents.child(media_strip(
                &mut images,
                &media,
                &chrome,
                MediaFrame {
                    foreground,
                    track,
                    scale,
                    card_radius: radius,
                    inset: media_inset,
                    cover,
                    text_w: (width - media_text_x - text_pad).max(0.0),
                    gap,
                },
                width,
                strip_h,
            ));
        }
        if media_mode || inline_level {
            let frame = MediaFrame {
                foreground,
                track,
                scale,
                card_radius: radius,
                inset: widget_inset.min((height - widget_cover) / 2.0).max(0.0),
                cover: widget_cover,
                text_w: (width - widget_base - widget_tail).max(0.0),
                gap,
            };
            let mut ring = surface;
            ring.a = 1.0;
            contents = contents.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .items_center()
                    .pl(px(widget_inset))
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .size(px(widget_cover))
                            .child(media_art(&mut images, &media, &chrome, &frame, height, now))
                            .when(!inline_level && self.badge.value(now) > 0.01, |cover| {
                                cover.child(media_badge(
                                    &glyphs,
                                    &chrome,
                                    fill,
                                    ring,
                                    widget_cover,
                                    scale,
                                    self.badge.value(now) * (1. - controls_alpha),
                                ))
                            }),
                    )
                    .child(div().flex_shrink_0().w(px(gap)))
                    .child(media_lines(&media, &chrome, &frame, height, now).h(px(height)))
                    .when(inline_level, |row| {
                        row.child(div().w(px(gap)).flex_shrink_0())
                            .child(icon)
                            .child(
                                div()
                                    .pl(px(gap * 0.6))
                                    .whitespace_nowrap()
                                    .text_color(fill)
                                    .font_family(chrome.font.clone())
                                    .font_weight(FontWeight(chrome.weight as f32))
                                    .text_size(px(chrome.text_size * scale * 0.84))
                                    .child(label),
                            )
                    }),
            );
            if chrome.meter == Meter::Sprint {
                contents = contents.child(details::sprint_marks(width, height, scale, chrome.ink));
            }

            // "Up next" plays over the empty pill before the track rises in.
            if let Some(intro) = media
                .iter()
                .find(|(layer, _)| layer.intro.is_some() && layer.intro_out(now) < 1.0)
            {
                contents = contents.child(up_next_panel(
                    &chrome,
                    fill,
                    foreground,
                    width,
                    height,
                    &intro.0,
                    intro.1,
                    now,
                    scale,
                ));
            }
        } else if dial {
            contents = contents.child(
                div().absolute().size_full().flex().items_center().justify_center()
                    .child(meters::dial(&chrome, icon, level, label, scale)),
            );
        } else {
            let mut row = div()
                .absolute()
                .left_0()
                .top(px(strip_h))
                .w(px(width))
                .h(px(row_h))
                .flex()
                .items_center()
                .pl(px(lead))
                // With the meter shown, the number's area carries the right edge.
                .when(device_mode, |row| row.pr(px(text_pad)))
                .child(icon);
            if name_slot > 0.5 {
                let mut name = div()
                    .relative()
                    .h_full()
                    .w(px(name_slot))
                    .overflow_hidden();
                for (text, opacity) in &captions {
                    name = name.child(
                        div()
                            .absolute()
                            .left(px(gap))
                            .top_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .opacity(*opacity)
                            .whitespace_nowrap()
                            .text_size(px(chrome.text_size * scale))
                            .font_family(chrome.font.clone())
                            .font_weight(FontWeight(chrome.weight as f32))
                            .text_color(rgb(foreground))
                            .child(text.clone()),
                    );
                }
                row = row.child(name);
            }
            if !device_mode {
                row = row.child(
                    div().pl(px(gap)).flex_shrink_0().child(
                        Rail {
                            width: bar_w,
                            height: bar_h,
                            radius: bar_r,
                            track,
                            fill,
                        }
                        .draw(chrome.meter, level),
                    ),
                );
                row = row.child(
                    div()
                        .pl(px(number_lead))
                        .pr(px(number_trail))
                        .w(px(number_w))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .items_center()
                        .line_height(px(chrome.text_size * scale))
                        .whitespace_nowrap()
                        .text_size(px(chrome.text_size * scale))
                        .font_family(chrome.font.clone())
                        .font_weight(FontWeight(chrome.weight as f32))
                        .text_color(rgb(foreground))
                        .child(label),
                );
            }
            contents = contents.child(row);
        }
        if controls_alpha > 0.01 && has_media {
            let (x, y, art) = if media_mode || inline_level {
                (widget_inset, (height - widget_cover) * 0.5, widget_cover)
            } else {
                (media_inset, media_inset, cover)
            };
            let size = art * 0.72;
            let inset = (art - size) * 0.5;
            contents = contents.child(
                div()
                    .absolute()
                    .left(px(x + inset))
                    .top(px(y + inset))
                    .size(px(size))
                    .rounded_full()
                    .bg(color_alpha(0x101014, 0.76))
                    .opacity(controls_alpha)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(if self.playing { "media-pause" } else { "media-play" })
                            .size(px(size * 0.56))
                            .text_color(rgb(0xffffff)),
                    ),
            );
        }
        if controls_alpha > 0.01 && matches!(controls, Controls::Bar { .. }) {
            let size = (bar_h + 5. * scale).clamp(10. * scale, 16. * scale);
            contents = contents.child(
                div()
                    .absolute()
                    .left(px(bar_left + level * bar_w - size * 0.5))
                    .top(px(strip_h + (row_h - size) * 0.5))
                    .size(px(size))
                    .rounded_full()
                    .bg(fill)
                    .shadow(vec![paint_shadow((0., 1.), 3., color_alpha(0, 0.35), scale)])
                    .opacity(controls_alpha),
            );
        }
        card = card.child(contents);
        if sticker_weight > 0.01 {
            for sparkle in stars {
                card = card.child(
                    star("sticker-star-ink", sparkle, 0.0)
                        .text_color(fill)
                        .opacity(sticker_weight),
                );
            }
        }
        if let Some(color) = chrome.outline {
            let line = 1.0 / window_scale;
            card = card.child(
                border_width(
                    div()
                        .absolute()
                        .left(px(-line))
                        .top(px(-line))
                        .w(px(width + line * 2.0))
                        .h(px(height + line * 2.0))
                        .rounded(px(radius + line)),
                    line,
                )
                .border_color(color),
            );
        }
        if let Some((color, border)) = chrome.border.filter(|_| !on_glass) {
            card = card.child(
                border_width(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(radius)),
                    (border * scale).max(1.0),
                )
                .border_color(color),
            );
        }
        self.images.update(images, Some(window), cx);
        div()
            .relative()
            .size_full()
            .children(outer_shadow)
            .child(card)
    }
}

fn paint_shadow(offset: (f32, f32), blur: f32, color: Rgba, scale: f32) -> BoxShadow {
    BoxShadow {
        color: color.into(),
        offset: point(px(offset.0 * scale), px(offset.1 * scale)),
        blur_radius: px(blur * scale),
        spread_radius: px(0.0),
        inset: false,
    }
}

fn border_width<E: Styled>(mut element: E, width: f32) -> E {
    let widths = &mut element.style().border_widths;
    widths.top = Some(px(width).into());
    widths.right = Some(px(width).into());
    widths.bottom = Some(px(width).into());
    widths.left = Some(px(width).into());
    element
}

fn measure_text(text: &str, chrome: &VolumeChrome, scale: f32, window: &Window) -> f32 {
    measure_styled(text, &chrome.font, chrome.weight, chrome.text_size * scale, window)
}

fn measure_styled(
    text: &str,
    family: &SharedString,
    weight: u16,
    size_px: f32,
    window: &Window,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let text: SharedString = text.to_string().into();
    let mut text_font = font(family.clone());
    text_font.weight = FontWeight(weight as f32);
    let run = TextRun {
        len: text.len(),
        font: text_font,
        color: rgb(0xffffff).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text, px(size_px), &[run], None);
    f32::from(line.width)
}

fn fit_name(name: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    let name: String = name.chars().take(64).collect();
    let name = if name.is_empty() { "Output" } else { &name };
    fit_text(name, max_width, measure)
}

/// Cut `text` with an ellipsis to fit `max_width`. Empty stays empty.
fn fit_text(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    let name: String = text.chars().take(96).collect();
    if name.is_empty() || max_width <= 1.0 || measure(&name) <= max_width {
        return name;
    }
    // Binary search on the kept length: each measure shapes a new string on
    // the render thread, so a char-by-char walk over a long title stalled frames.
    let chars: Vec<char> = name.chars().collect();
    let cut = |count: usize| -> String {
        let mut kept: String = chars[..count].iter().collect();
        kept.truncate(kept.trim_end().len());
        kept.push('…');
        kept
    };
    let (mut fits, mut too_long) = (0usize, chars.len());
    while too_long - fits > 1 {
        let mid = (fits + too_long) / 2;
        if measure(&cut(mid)) <= max_width {
            fits = mid;
        } else {
            too_long = mid;
        }
    }
    cut(fits)
}

/// Track title: the theme's face, a step bolder than its numbers so it leads.
/// Archivo Black ships a single weight and would only be smeared.
fn title_type(chrome: &VolumeChrome, scale: f32) -> (u16, f32) {
    match chrome.meter {
        Meter::Sprint => return (400, 23. * scale),
        Meter::Mixtape => return (700, 27. * scale),
        _ => {}
    }
    let weight = if chrome.font.as_ref() == "Archivo Black" {
        chrome.weight
    } else {
        chrome.weight.max(600)
    };
    (weight, chrome.text_size * scale)
}

/// Artist line below the title.
fn artist_type(chrome: &VolumeChrome, scale: f32) -> (u16, f32) {
    match chrome.meter {
        Meter::Sprint => return (400, 13. * scale),
        Meter::Mixtape => return (700, 18. * scale),
        _ => {}
    }
    let weight = if chrome.artist_font.as_ref() == "Archivo Black" {
        chrome.weight
    } else {
        chrome.weight.min(500)
    };
    (weight, (chrome.text_size - 2.0).max(10.0) * scale)
}

/// Size and colors shared by the strip and the music widget, in window pixels.
struct MediaFrame {
    foreground: u32,
    track: Rgba,
    scale: f32,
    card_radius: f32,
    /// Distance from the card's edge to the cover.
    inset: f32,
    cover: f32,
    /// Width for the title and artist.
    text_w: f32,
    gap: f32,
}

/// What just happened, as a small disc on the cover's lower right corner. It
/// wears the theme's icon container where it has one (Material You's tonal
/// circle, Brutalism's black square tile is drawn round here), else the meter
/// fill, and a card-colored ring cuts it out of the art.
fn media_badge(
    glyphs: &[(SharedString, u32, f32)],
    chrome: &VolumeChrome,
    fill: Rgba,
    ring: Rgba,
    cover: f32,
    scale: f32,
    // Appearing or leaving: grows from half and fades, like a cover.
    shown: f32,
) -> Div {
    let shown = shown.clamp(0.0, 1.0);
    let (disc, ink) = match chrome.icon_box {
        Some(icon_box) if icon_box.fill.a > 0.9 => (icon_box.fill, rgb(chrome.icon_color)),
        _ => {
            let luminance = 0.2126 * fill.r + 0.7152 * fill.g + 0.0722 * fill.b;
            let ink = if luminance > 0.55 { 0x1b1b1b } else { 0xffffff };
            (fill, rgb(ink))
        }
    };
    let zoom = 0.5 + 0.5 * shown;
    let size = MEDIA_BADGE * scale * zoom;
    let outer = size + MEDIA_BADGE_RING * 2.0 * scale * zoom;
    let full = (MEDIA_BADGE + MEDIA_BADGE_RING * 2.0) * scale;
    // A quarter of the badge hangs past the art, into the card's padding.
    // It scales around its own center.
    let offset = cover - full * 0.75 + (full - outer) / 2.0;
    let mut badge = div()
        .absolute()
        .left(px(offset))
        .top(px(offset))
        .opacity(shown)
        .size(px(outer))
        .rounded(px(outer / 2.0))
        .bg(ring)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(size)).rounded(px(size / 2.0)).bg(disc));
    for (path, _, opacity) in glyphs {
        badge = badge.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .opacity(*opacity)
                // Actions swap like covers: shrink to half, grow from half.
                .child(
                    svg()
                        .path(path.clone())
                        .size(px(size * 0.56 * (0.5 + 0.5 * opacity.clamp(0.0, 1.0))))
                        .text_color(ink),
                ),
        );
    }
    badge
}

/// Name of the eyebrow over a track the playlist moved on to.
const UP_NEXT: &str = "Up next";

/// The "Up next" intro label: same face, bold, a step over the title.
fn intro_type(chrome: &VolumeChrome, scale: f32) -> (u16, f32) {
    if chrome.inline_media() {
        return title_type(chrome, scale);
    }
    let weight = if chrome.font.as_ref() == "Archivo Black" {
        chrome.weight
    } else {
        chrome.weight.max(700)
    };
    (weight, (chrome.text_size + 2.0) * scale)
}

/// Cover, title and artist above the meter row, in the theme's own colors.
fn media_strip(
    images: &mut Images,
    layers: &[(MediaLayer, f32)],
    chrome: &VolumeChrome,
    frame: MediaFrame,
    width: f32,
    height: f32,
) -> impl IntoElement {
    div()
        .absolute()
        .left_0()
        .top_0()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left(px(frame.inset))
                .top(px(frame.inset))
                .child(media_art(images, layers, chrome, &frame, frame.cover, Instant::now())),
        )
        .child(
            media_lines(layers, chrome, &frame, frame.cover, Instant::now())
                .absolute()
                .left(px(frame.inset + frame.cover + frame.gap))
                .top(px(frame.inset))
                .h(px(frame.cover)),
        )
}

/// GPUI applies rotations to SVGs only. Sample the cached square thumbnail
/// once per cover, leaving transparent corners around the tilted white rim.
fn tilted_art(image: &Image) -> Option<Arc<Image>> {
    let src = image::load_from_memory(&image.bytes).ok()?.into_rgba8();
    let side = src.width().min(src.height());
    if side < 2 {
        return None;
    }
    let center = (side - 1) as f32 * 0.5;
    let (sin, cos) = 7_f32.to_radians().sin_cos();
    let output = image::RgbaImage::from_fn(side, side, |x, y| {
        let x = (x as f32 - center) * 1.20;
        let y = (y as f32 - center) * 1.20;
        let u = x * cos + y * sin;
        let v = y * cos - x * sin;
        if u.abs().max(v.abs()) > center * 1.075 {
            image::Rgba([0; 4])
        } else {
            image::imageops::interpolate_bilinear(&src, u + center, v + center)
                .unwrap_or(image::Rgba([255; 4]))
        }
    });
    let mut png = Vec::new();
    output.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(gpui::ImageFormat::Png, png)))
}

/// The covers of every visible track, stacked for the crossfade.
fn media_art(
    images: &mut Images,
    layers: &[(MediaLayer, f32)],
    chrome: &VolumeChrome,
    frame: &MediaFrame,
    height: f32,
    now: Instant,
) -> Div {
    let MediaFrame {
        foreground,
        track,
        scale,
        card_radius,
        inset,
        cover,
        ..
    } = *frame;
    // Concentric with the card's corner, so a pill card gets a soft cover and
    // a square one a square cover; never fully sharp on a rounded card.
    let cover_radius = if chrome.round_art || chrome.meter == Meter::Dial {
        cover / 2.0
    } else {
        (card_radius - inset)
            .max(card_radius.min(4.0 * scale))
            .min(cover / 2.0)
    };
    // Heavy theme borders (Brutalism, Cute, Neon) frame the art the
    // same way; the rest get a hairline so dark art keeps its edge.
    let (edge, edge_width) = match chrome.border {
        _ if chrome.meter == Meter::Dial => (chrome.fill, 2.0 * scale),
        Some((color, line)) if line >= 1.5 => (color, line * scale),
        _ => (color_alpha(foreground, 0.12), (0.75 * scale).max(1.0)),
    };
    let mut stack = div().relative().flex_shrink_0().size(px(cover));
    for (layer, opacity) in layers {
        // A track change shrinks the old cover to half and grows the new one
        // from half, around the cover's center.
        let (zoom, _) = layer.swipe(*opacity);
        let edge_len = cover * zoom;
        let corner = cover_radius * zoom;
        let art = match &layer.cover {
            Some(image) => images.img(image)
                .absolute()
                .left_0()
                .top_0()
                .size(px(edge_len))
                .rounded(px(corner))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            // No art from the player: the theme's track tone with a note.
            None => div()
                .absolute()
                .left_0()
                .top_0()
                .size(px(edge_len))
                .rounded(px(corner))
                .bg(track)
                .flex()
                .items_center()
                .justify_center()
                .child(if chrome.fluent {
                    div()
                        .font_family(fluent_font())
                        .text_size(px(edge_len * 0.42))
                        .line_height(px(edge_len * 0.42))
                        .text_color(rgb(chrome.ink))
                        .child('\u{EC4F}'.to_string())
                        .into_any_element()
                } else {
                    svg()
                        .path("media-note")
                        .size(px(edge_len * 0.45))
                        .text_color(rgb(chrome.ink))
                        .into_any_element()
                })
                .into_any_element(),
        };
        let outline = border_width(
            div()
                .absolute()
                .left_0()
                .top_0()
                .size(px(edge_len))
                .rounded(px(corner)),
            edge_width,
        )
        .border_color(edge);
        // After "Up next" the cover rises in from below with the lines.
        let rise = layer.intro_in(now);
        stack = stack.child(
            div()
                .absolute()
                .left(px((cover - edge_len) / 2.0))
                .top(px((cover - edge_len) / 2.0 + (1.0 - rise) * height * UP_NEXT_RISE))
                .size(px(edge_len))
                .opacity(*opacity * rise)
                .when(chrome.meter == Meter::Sprint, |el| {
                    el.child(div().absolute().left(px(-4. * scale * zoom)).top_0()
                        .w(px(4. * scale * zoom)).h_full().bg(chrome.fill))
                })
                .child(art)
                .when(chrome.meter != Meter::Mixtape || layer.cover.is_none(), |el| el.child(outline)),
        );
    }
    stack
}

/// Title, artist and the "Up next" eyebrow of every visible track, stacked
/// for the crossfade and centered in the column's height.
fn media_lines(
    layers: &[(MediaLayer, f32)],
    chrome: &VolumeChrome,
    frame: &MediaFrame,
    height: f32,
    now: Instant,
) -> Div {
    let MediaFrame {
        foreground,
        scale,
        text_w,
        ..
    } = *frame;
    let (title_weight, title_size) = title_type(chrome, scale);
    let (artist_weight, artist_size) = artist_type(chrome, scale);
    let mut stack = div()
        .relative()
        .flex_shrink_0()
        .w(px(text_w))
        .overflow_hidden();
    for (layer, opacity) in layers {
        // Track change: in from the right, out to the left.
        let (_, shift) = layer.swipe(*opacity);
        let dx = shift * TRACK_SHIFT * scale;
        // After "Up next" the lines rise in from below.
        let rise = layer.intro_in(now);
        let mut lines = div()
            .absolute()
            .left(px(dx))
            .top(px((1.0 - rise) * height * UP_NEXT_RISE))
            .w(px(text_w))
            .h(px(height))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(MEDIA_LINE_GAP * scale))
            .whitespace_nowrap()
            .font_family(chrome.font.clone())
            .opacity(*opacity * rise);
        lines = lines.child(
            div()
                .font_weight(FontWeight(title_weight as f32))
                .text_size(px(title_size))
                .relative()
                .line_height(px(title_size * if chrome.inline_media() { 1.08 } else { 1.25 }))
                .when(chrome.meter == Meter::Mixtape, |line| {
                    line.child(details::underline(layer.text_width, title_size * 1.4, scale, chrome.ink))
                })
                .text_color(rgb(foreground))
                .child(layer.title.clone()),
        );
        if !layer.artist.is_empty() {
            lines = lines.child(
                div()
                    .font_family(chrome.artist_font.clone())
                    .font_weight(FontWeight(artist_weight as f32))
                    .text_size(px(artist_size))
                    .line_height(px(artist_size * if chrome.inline_media() { 1.05 } else { 1.25 }))
                    .text_color(if chrome.meter == Meter::Mixtape {
                        chrome.fill
                    } else {
                        color_alpha(foreground, if chrome.inline_media() { 0.82 } else { 0.68 })
                    })
                    .child(layer.artist.clone()),
            );
        }
        stack = stack.child(lines);
    }
    stack
}

/// The "Up next" intro over the whole pill. The label slides into the center
/// from a little to the left while a row of chevrons rushes the same way and
/// settles behind it; then both lift away.
#[allow(clippy::too_many_arguments)]
fn up_next_panel(
    chrome: &VolumeChrome,
    accent: Rgba,
    foreground: u32,
    width: f32,
    height: f32,
    layer: &MediaLayer,
    opacity: f32,
    now: Instant,
    scale: f32,
) -> Div {
    let (weight, size) = intro_type(chrome, scale);
    let elapsed = layer.intro_elapsed(now);
    let enter = fluent_decelerate((elapsed / UP_NEXT_ENTER_MS).clamp(0.0, 1.0));
    // Fades land before the travel does, so the motion reads as arriving.
    let shown = fluent_decelerate((elapsed / (UP_NEXT_ENTER_MS * 0.5)).clamp(0.0, 1.0));
    let out = layer.intro_out(now);
    let lift = -out * height * 0.5;
    let fade = opacity * (1.0 - out);

    let chevron = (height * 0.62).max(12.0 * scale);
    let spacing = chevron * 0.8;
    let rush = (1.0 - enter) * UP_NEXT_RUSH * spacing;
    let mut tint = accent;
    tint.a *= 0.22;
    let count = (width / spacing).ceil() as usize + 4;
    // Centered on the pill once settled; extra ones cover the rush.
    let first = (width - count as f32 * spacing) / 2.0 - rush;
    let mut chevrons = div()
        .absolute()
        .left_0()
        .top(px(lift))
        .w(px(width))
        .h(px(height))
        .opacity(fade * shown);
    for index in 0..count {
        chevrons = chevrons.child(
            svg()
                .path("media-up-next")
                .absolute()
                .left(px(first + index as f32 * spacing))
                .top(px((height - chevron) / 2.0))
                .size(px(chevron))
                .text_color(tint),
        );
    }
    let slide = -(1.0 - enter) * UP_NEXT_LABEL_SHIFT * scale;
    div()
        .absolute()
        .left_0()
        .top_0()
        .w(px(width))
        .h(px(height))
        .child(chevrons)
        .child(
            div()
                .absolute()
                .left(px(slide))
                .top(px(lift))
                .w(px(width))
                .h(px(height))
                .flex()
                .items_center()
                .justify_center()
                .opacity(fade * shown)
                .whitespace_nowrap()
                .font_family(chrome.font.clone())
                .font_weight(FontWeight(weight as f32))
                .text_size(px(size))
                .line_height(px(size * 1.2))
                .text_color(rgb(foreground))
                .child(UP_NEXT),
        )
}

/// Windows' "decelerate" curve, cubic-bezier(0.1, 0.9, 0.2, 1): things that
/// arrive come in fast and settle softly.
fn fluent_decelerate(t: f32) -> f32 {
    cubic_bezier(0.1, 0.9, 0.2, 1.0, t)
}

/// Windows' "accelerate" curve, cubic-bezier(0.7, 0, 1, 0.5), for things
/// that leave.
fn fluent_accelerate(t: f32) -> f32 {
    cubic_bezier(0.7, 0.0, 1.0, 0.5, t)
}

/// CSS-style cubic bezier easing from (0, 0) to (1, 1).
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let curve = |a: f32, b: f32, s: f32| {
        let inv = 1.0 - s;
        3.0 * inv * inv * s * a + 3.0 * inv * s * s * b + s * s * s
    };
    // Find the curve parameter whose x is `t`; x is monotonic, so bisect.
    let (mut low, mut high) = (0.0f32, 1.0f32);
    let mut s = t;
    for _ in 0..24 {
        s = (low + high) / 2.0;
        if curve(x1, x2, s) < t {
            low = s;
        } else {
            high = s;
        }
    }
    curve(y1, y2, s)
}

fn mix_rgba(parts: impl Iterator<Item = (Rgba, f32)>) -> Rgba {
    let mut mixed = Rgba::default();
    let mut weight_sum = 0.0;
    for (color, weight) in parts {
        if weight <= 0.0 {
            continue;
        }
        weight_sum += weight;
        mixed.r += color.r * weight;
        mixed.g += color.g * weight;
        mixed.b += color.b * weight;
        mixed.a += color.a * weight;
    }
    if weight_sum <= 0.001 {
        return mixed;
    }
    mixed.r /= weight_sum;
    mixed.g /= weight_sum;
    mixed.b /= weight_sum;
    mixed.a /= weight_sum;
    mixed
}

fn mix_rgb(parts: impl Iterator<Item = (u32, f32)>) -> u32 {
    let mut red = 0.0;
    let mut green = 0.0;
    let mut blue = 0.0;
    let mut weight_sum = 0.0;
    for (color, weight) in parts {
        if weight <= 0.0 {
            continue;
        }
        weight_sum += weight;
        red += ((color >> 16) & 0xff) as f32 * weight;
        green += ((color >> 8) & 0xff) as f32 * weight;
        blue += (color & 0xff) as f32 * weight;
    }
    if weight_sum <= 0.001 {
        return 0xffffff;
    }
    let channel = |value: f32| (value / weight_sum).round().clamp(0.0, 255.0) as u32;
    channel(red) << 16 | channel(green) << 8 | channel(blue)
}

fn detail_look(chrome: &VolumeChrome) -> Look {
    let slot = chrome
        .icon_box
        .map(|icon_box| icon_box.size)
        .unwrap_or(chrome.icon_size);
    Look {
        detail: chrome.detail,
        height: chrome.height,
        radius: chrome.radius,
        pad_icon: chrome.lead(),
        pad: chrome.pad_x,
        gap: chrome.gap,
        icon_size: slot,
        icon_path: "speaker-none".into(),
        icon: chrome.ink,
        icon_box: None,
        surface: chrome.surface,
        foreground: chrome.foreground,
        border: chrome.border,
        sheen: chrome.sheen,
        glow: 0.0,
        shadow: chrome.shadow,
        gutter: chrome.gutter,
        acrylic: false,
        font: chrome.font.clone(),
        weight: chrome.weight,
        text_size: chrome.text_size,
        label: "".into(),
        content_opacity: 1.0,
        has_icon: true,
        has_text: true,
        dot: false,
    }
}

fn device_caption(content: &VolumeOsdContent) -> Option<String> {
    if let VolumeOsdContent::LockKey { key, on } = content {
        let state = if *on { "on" } else { "off" };
        return Some(format!("{} {state}", key.label()));
    }
    let VolumeOsdContent::Device { name, .. } = content else {
        return None;
    };
    let name = name.replace(['\r', '\n', '\t'], " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if name.is_empty() {
        "Output".to_string()
    } else {
        name
    })
}

fn content_glyph(content: &VolumeOsdContent) -> &'static str {
    if content.is_muted() {
        return "speaker-mute";
    }
    match content {
        VolumeOsdContent::Level { percent, .. } | VolumeOsdContent::App { percent, .. } => {
            speaker_icon(*percent, false)
        }
        VolumeOsdContent::Device { kind, .. } => match kind {
            DeviceKind::Headphones => "device-headphones",
            DeviceKind::Display => "device-monitor",
            DeviceKind::Microphone => "device-microphone",
            DeviceKind::Speakers | DeviceKind::Other => "device-speakers",
        },
        VolumeOsdContent::Media { action, .. } => match action {
            MediaAction::Play | MediaAction::UpNext => "media-play",
            MediaAction::Pause => "media-pause",
            MediaAction::Next => "media-next",
            MediaAction::Previous => "media-previous",
        },
        VolumeOsdContent::LockKey { on: true, .. } => "lock-on",
        VolumeOsdContent::LockKey { on: false, .. } => "lock-off",
    }
}

/// Session key of an `app:` / `app-muted:` glyph id.
fn app_glyph_key(path: &str) -> Option<&str> {
    path.strip_prefix("app:")
        .or_else(|| path.strip_prefix("app-muted:"))
}

/// Segoe Fluent Icons code points, as `fluent:<hex>` glyph ids.
fn fluent_glyph(content: &VolumeOsdContent) -> &'static str {
    if content.is_muted() {
        return "fluent:E74F";
    }
    match content {
        VolumeOsdContent::Level { percent, .. } | VolumeOsdContent::App { percent, .. } => match (*percent).min(100) {
            0 => "fluent:E992",
            1..=33 => "fluent:E993",
            34..=66 => "fluent:E994",
            _ => "fluent:E995",
        },
        VolumeOsdContent::Device { kind, .. } => match kind {
            DeviceKind::Headphones => "fluent:E7F6",
            DeviceKind::Display => "fluent:E7F4",
            DeviceKind::Microphone => "fluent:E720",
            DeviceKind::Speakers | DeviceKind::Other => "fluent:E7F5",
        },
        VolumeOsdContent::Media { action, .. } => match action {
            MediaAction::Play | MediaAction::UpNext => "fluent:E768",
            MediaAction::Pause => "fluent:E769",
            MediaAction::Next => "fluent:E893",
            MediaAction::Previous => "fluent:E892",
        },
        VolumeOsdContent::LockKey { on: true, .. } => "fluent:E72E",
        VolumeOsdContent::LockKey { on: false, .. } => "fluent:E785",
    }
}

/// Segoe Fluent Icons on Windows 11, Segoe MDL2 Assets (same code points) on 10.
pub(super) fn fluent_font() -> &'static str {
    static FAMILY: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FAMILY.get_or_init(|| {
        let fonts = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"))
            .join("Fonts");
        if fonts.join("SegoeIcons.ttf").exists() {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        }
    })
}

/// Solar has no three-wave speaker. 34–100 share `volume-loud-bold`.
pub(crate) fn speaker_icon(percent: u8, muted: bool) -> &'static str {
    if muted {
        return "speaker-mute";
    }
    match percent.min(100) {
        0 => "speaker-none",
        1..=33 => "speaker-low",
        _ => "speaker-loud",
    }
}

/// Corner radius a theme draws with when the user has not set one.
pub(crate) fn preset_radius(theme: &str) -> f32 {
    let system = super::preview::system();
    chrome_for(theme, system, false, &VolumeOsdStyle::default()).radius
}

pub(crate) fn normalize_theme(theme: &str) -> &'static str {
    let theme = theme.trim().to_ascii_lowercase();
    match theme.as_str() {
        "windows" => "Windows",
        "materialyou" | "material you" | "material-you" => "MaterialYou",
        "cute" => "Cute",
        "cutesticker" | "cute sticker" | "cute-sticker" => "CuteSticker",
        "neon" => "Neon",
        "brutalism" => "Brutalism",
        "terminal" => "Terminal",
        "blueprint" => "Blueprint",
        "cassette" => "Cassette",
        "paper" => "Paper",
        "radar" => "Radar",
        "silk" => "Silk",
        "studio76" | "studio 76" => "Studio76",
        "punch" => "Punch",
        "orbit" => "Orbit",
        "epaper" | "e-paper" => "EPaper",
        "airline" => "Airline",
        "sprint" => "Sprint",
        "mixtape" => "Mixtape",
        "silence!" => super::theme::DEFAULT_THEME,
        "opal" => "Opal",
        _ => super::theme::DEFAULT_THEME,
    }
}

pub(super) fn icon_svg(id: &str) -> Option<&'static str> {
    Some(match id {
        "speaker-none" => include_str!("../../assets/icons/volume/volume-bold.svg"),
        "speaker-low" => include_str!("../../assets/icons/volume/volume-small-bold.svg"),
        "speaker-loud" => include_str!("../../assets/icons/volume/volume-loud-bold.svg"),
        "speaker-mute" => include_str!("../../assets/icons/volume/volume-cross-bold.svg"),
        "device-speakers" => include_str!("../../assets/icons/volume/speaker-bold.svg"),
        "device-headphones" => include_str!("../../assets/icons/volume/headphones-round-bold.svg"),
        "device-monitor" => include_str!("../../assets/icons/volume/monitor-bold.svg"),
        "device-microphone" => include_str!("../../assets/icons/microphone-3-bold.svg"),
        // Pulldown-screen glyph. Display endpoints use the monitor; this stays
        // in the binary because the task asked for the Solar display icon.
        "device-screen" => include_str!("../../assets/icons/volume/display-bold.svg"),
        "lock-on" => include_str!("../../assets/icons/volume/lock-keyhole-minimalistic-bold.svg"),
        "lock-off" => {
            include_str!("../../assets/icons/volume/lock-keyhole-minimalistic-unlocked-bold.svg")
        }
        // Now-playing stand-in when the player publishes no art.
        "media-note" => include_str!("../../assets/icons/music-note-2-bold.svg"),
        "media-play" => include_str!("../../assets/icons/play-bold.svg"),
        "media-pause" => include_str!("../../assets/icons/pause-bold.svg"),
        "media-next" => include_str!("../../assets/icons/volume/skip-next-bold.svg"),
        "media-previous" => include_str!("../../assets/icons/volume/skip-previous-bold.svg"),
        // Drifting behind the "Up next" intro.
        "media-up-next" => include_str!("../../assets/icons/volume/double-alt-arrow-right-bold.svg"),
        // Cute Sticker's sparkle: the cut paper edge and the ink inside it.
        "sticker-star-paper" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 5Q13.75 10.25 19 12Q13.75 13.75 12 19Q10.25 13.75 5 12Q10.25 10.25 12 5Z" fill="#000" stroke="#000" stroke-width="7" stroke-linejoin="round"/></svg>"##
        }
        "sticker-star-ink" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 5Q13.75 10.25 19 12Q13.75 13.75 12 19Q10.25 13.75 5 12Q10.25 10.25 12 5Z" fill="#000" stroke="#000" stroke-width="1.5" stroke-linejoin="round"/></svg>"##
        }
        _ => return None,
    })
}

fn chrome_for(theme: &str, system: System, muted: bool, style: &VolumeOsdStyle) -> VolumeChrome {
    chrome_for_event(theme, system, muted, style, None)
}

fn chrome_for_event(
    theme: &str,
    system: System,
    muted: bool,
    style: &VolumeOsdStyle,
    lock: Option<bool>,
) -> VolumeChrome {
    let theme = normalize_theme(theme);
    let custom = super::theme::custom_ink(theme, system, style.colors[muted as usize]);
    let mut chrome = windows_chrome(system);
    if theme != "Windows" {
        // Other themes start from the previous neutral base, not the
        // flyout-specific metrics; they keep the Fluent glyphs.
        chrome.mica = false;
        chrome.number_slot = None;
        chrome.outline = None;
        chrome.height = 49.0;
        chrome.pad_x = 16.0;
        chrome.gap = 12.0;
        chrome.bar_width = 84.0;
        chrome.border = None;
        chrome.font = fonts::DEFAULT.into();
        chrome.surface = color_alpha(0x2c2c2c, 1.0);
        chrome.foreground = 0xffffff;
        chrome.icon_color = 0xffffff;
        chrome.ink = 0xffffff;
        chrome.track = color_alpha(0xffffff, 0.18);
    }
    match theme {
        "MaterialYou" => material_you(&mut chrome, system, muted, custom),
        "Cute" => cute(&mut chrome, muted),
        "CuteSticker" => cute_sticker(&mut chrome, muted),
        "Neon" => neon(&mut chrome, muted, custom),
        "Brutalism" => brutalism(&mut chrome, muted, custom),
        "Terminal" => terminal(&mut chrome, muted, custom),
        "Blueprint" => blueprint(&mut chrome, muted),
        "Cassette" => cassette(&mut chrome, muted),
        "Paper" => paper(&mut chrome, muted),
        "Radar" => radar(&mut chrome, muted),
        "Silk" | "Studio76" | "Punch" | "Orbit" | "EPaper" | "Airline" | "Sprint" | "Mixtape" => {
            collection(&mut chrome, theme, muted)
        }
        super::theme::DEFAULT_THEME | "Opal" => signature(&mut chrome, theme, muted, lock),
        _ => {}
    }
    if let Some(ink) = custom
        && lock.is_none()
        && !matches!(theme, "Neon" | "Brutalism" | "Terminal" | "MaterialYou")
    {
        chrome.ink = ink;
        chrome.icon_color = ink;
        chrome.fill = color_alpha(ink, 1.);
        if chrome.inline_media() {
            chrome.track = color_alpha(ink, 0.24);
        } else if theme == "Airline" {
            chrome.track = color_alpha(ink, 0.4);
        }
    }
    if let Some(radius) = style.corner_radius
        && super::theme::supports_corner_radius(theme)
    {
        chrome.radius = radius.min(32.0).min(chrome.height / 2.0);
    }
    // Resolve each default before applying overrides so changing the main
    // family never silently changes the artist line.
    chrome.artist_font = match &style.fonts.secondary {
        Some(family) => family.clone().into(),
        None if chrome.meter == Meter::Sprint => "Segoe UI".into(),
        None => chrome.font.clone(),
    };
    if let Some(family) = &style.fonts.main {
        chrome.font = family.clone().into();
    }
    chrome
}

/// Measured against the Windows 11 volume flyout: 192x48 acrylic card,
/// Fluent glyph, 110x4 rail, bare number centered in the 40px after it, in
/// Segoe UI Variable, dark hairline around the card.
fn windows_chrome(system: System) -> VolumeChrome {
    let (surface, foreground, track, stroke) = if system.light {
        (0xf9f9f9, 0x1b1b1b, color_alpha(0x000000, 0.45), color_alpha(0x000000, 0.07))
    } else {
        (0x2c2c2c, 0xffffff, color_alpha(0xffffff, 0.54), color_alpha(0xffffff, 0.08))
    };
    VolumeChrome {
        meter: Meter::Continuous,
        entrance: Entrance::Nudge,
        detail: Detail::None,
        animates: false,
        halo_pulse: false,
        height: 48.0,
        radius: 8.0,
        pad_x: 12.0,
        gap: 14.0,
        icon_size: 16.0,
        icon_box: None,
        icon_color: foreground,
        surface: color_alpha(surface, 1.0),
        foreground,
        track,
        fill: color_alpha(system.accent(), 1.0),
        border: Some((stroke, 1.0)),
        // Measured on the flyout: nothing above, ~10% at the sides, ~21%
        // right under the card, gone about 20px below it.
        shadow: Shadow::Drop(color_alpha(0x000000, if system.light { 0.12 } else { 0.21 }), 10.0, 8.0),
        gutter: 22.0,
        font: "Segoe UI Variable Text".into(),
        artist_font: "Segoe UI Variable Text".into(),
        weight: 400,
        text_size: 14.0,
        sheen: 0.0,
        bar_width: 110.0,
        bar_height: 4.0,
        ink: foreground,
        fluent: true,
        mica: true,
        number_slot: Some(40.0),
        outline: Some(color_alpha(0x000000, if system.light { 0.10 } else { 0.20 })),
        bar_radius: None,
        sticker: false,
        round_art: false,
        icon_tilt: 0.0,
    }
}

fn material_you(chrome: &mut VolumeChrome, system: System, muted: bool, custom: Option<u32>) {
    let (surface, foreground, container, on_container) =
        super::theme::material_palette(system, muted, custom);
    chrome.entrance = Entrance::Fade;
    chrome.height = 56.0;
    chrome.radius = 28.0;
    chrome.pad_x = 12.0;
    chrome.icon_size = 20.0;
    chrome.icon_color = on_container;
    chrome.icon_box = Some(IconBox {
        size: 40.0,
        radius: Some(20.0),
        fill: color_alpha(container, 1.0),
        border: None,
    });
    chrome.surface = color_alpha(surface, 0.98);
    chrome.foreground = foreground;
    chrome.track = color_alpha(foreground, 0.16);
    chrome.fill = color_alpha(if muted || custom.is_some() { container } else { on_container }, 1.0);
    chrome.border = None;
    chrome.shadow = Shadow::Drop(color_alpha(0x000000, 0.28), 2.0, 8.0);
    chrome.gutter = 16.0;
    chrome.font = "Google Sans".into();
    chrome.weight = 500;
    chrome.text_size = 15.0;
    chrome.bar_width = 72.0;
    chrome.bar_height = 5.0;
    chrome.ink = custom.unwrap_or(on_container);
}

fn cute(chrome: &mut VolumeChrome, muted: bool) {
    let signal = if muted { 0xff4f93 } else { 0x1fb383 };
    let bubble = if muted { 0xffd3e5 } else { 0xc8f4e3 };
    chrome.entrance = Entrance::Fade;
    chrome.height = 52.0;
    chrome.radius = 26.0;
    chrome.pad_x = 12.0;
    chrome.icon_size = 20.0;
    chrome.icon_color = signal;
    // Solar's filled glyphs suit the bubble better than Fluent's thin lines.
    chrome.fluent = false;
    chrome.icon_box = Some(IconBox {
        size: 36.0,
        radius: Some(18.0),
        fill: color_alpha(bubble, 1.0),
        border: None,
    });
    chrome.surface = color_alpha(0xfff2f8, 1.0);
    chrome.foreground = 0x9c3b6c;
    chrome.track = color_alpha(0xffb3d3, 0.55);
    chrome.fill = color_alpha(signal, 1.0);
    chrome.border = Some((color_alpha(0xffb3d3, 1.0), 2.0));
    chrome.shadow = Shadow::Hard(color_alpha(0xffb3d3, 1.0), 0.0, 4.0);
    chrome.gutter = 8.0;
    chrome.font = "Nunito".into();
    chrome.weight = 700;
    chrome.text_size = 15.0;
    chrome.bar_width = 72.0;
    chrome.bar_height = 6.0;
    chrome.ink = signal;
}

/// The mic overlay's sticker family as a meter: white die-cut paper with no
/// outline, a round badge bulging around a pastel icon disc, a fat bar and
/// two sparkles over the edge. The soft shadow is the paper's own.
fn cute_sticker(chrome: &mut VolumeChrome, muted: bool) {
    cute(chrome, muted);
    // The mic sticker's pastel ink, and a deeper shade that small text can
    // carry on white.
    let (ink, deep) = if muted {
        (0xf49ac2, 0xde5c98)
    } else {
        (0x73cbb1, 0x35a586)
    };
    chrome.entrance = Entrance::Nudge;
    chrome.sticker = true;
    chrome.height = 46.0;
    chrome.radius = 23.0;
    chrome.gap = 14.0;
    chrome.icon_size = 22.0;
    chrome.icon_tilt = -0.14;
    chrome.icon_color = 0xffffff;
    chrome.icon_box = Some(IconBox {
        size: 40.0,
        radius: Some(20.0),
        fill: color_alpha(ink, 1.0),
        border: None,
    });
    chrome.surface = color_alpha(0xffffff, 1.0);
    chrome.foreground = deep;
    chrome.track = color_alpha(ink, 0.26);
    chrome.fill = color_alpha(ink, 1.0);
    chrome.border = None;
    chrome.shadow = Shadow::Drop(color_alpha(0x68475a, 0.30), 3.0, 6.0);
    chrome.gutter = 22.0;
    chrome.weight = 900;
    chrome.text_size = 16.0;
    chrome.bar_width = 78.0;
    chrome.bar_height = 10.0;
    chrome.ink = ink;
}

fn neon(chrome: &mut VolumeChrome, muted: bool, custom: Option<u32>) {
    let tube = custom.unwrap_or(if muted { 0xff2e88 } else { 0x19f0ff });
    chrome.entrance = Entrance::Fade;
    chrome.detail = Detail::None;
    chrome.animates = true;
    chrome.halo_pulse = true;
    chrome.height = 48.0;
    chrome.radius = 12.0;
    chrome.icon_size = 18.0;
    chrome.icon_color = tube;
    chrome.icon_box = None;
    chrome.surface = color_alpha(0x0b0614, 0.94);
    chrome.foreground = tube;
    chrome.track = color_alpha(tube, 0.22);
    chrome.fill = color_alpha(tube, 1.0);
    chrome.border = Some((color_alpha(tube, 1.0), 1.5));
    chrome.shadow = Shadow::Halo(color_alpha(tube, 0.70), 16.0);
    chrome.gutter = 52.0;
    chrome.font = "Orbitron".into();
    chrome.weight = 600;
    chrome.bar_width = 78.0;
    chrome.ink = tube;
}

fn brutalism(chrome: &mut VolumeChrome, muted: bool, custom: Option<u32>) {
    let slab = custom.unwrap_or(if muted { 0xff5a5f } else { 0xc6ff3d });
    let ink = super::theme::on_accent(slab);
    chrome.entrance = Entrance::Slide;
    chrome.height = 50.0;
    chrome.radius = 0.0;
    chrome.pad_x = 10.0;
    chrome.icon_size = 16.0;
    chrome.icon_color = slab;
    chrome.icon_box = Some(IconBox {
        size: 30.0,
        radius: Some(0.0),
        fill: color_alpha(ink, 1.0),
        border: None,
    });
    chrome.surface = color_alpha(slab, 1.0);
    chrome.foreground = ink;
    chrome.track = color_alpha(ink, 0.28);
    chrome.fill = color_alpha(ink, 1.0);
    chrome.border = Some((color_alpha(0x000000, 1.0), 3.0));
    chrome.shadow = Shadow::Hard(color_alpha(0x000000, 1.0), 5.0, 5.0);
    chrome.gutter = 8.0;
    chrome.font = "Archivo Black".into();
    chrome.weight = 400;
    chrome.text_size = 14.0;
    chrome.bar_width = 70.0;
    chrome.bar_height = 6.0;
    chrome.bar_radius = Some(0.0);
    chrome.ink = ink;
}

fn terminal(chrome: &mut VolumeChrome, muted: bool, custom: Option<u32>) {
    let signal = custom.unwrap_or(if muted { 0xffbd69 } else { 0x7cf7b4 });
    instrument(chrome, 0x0d1914, signal, signal, Detail::Terminal, muted);
    chrome.height = 44.0;
    chrome.radius = 3.0;
    chrome.font = "Orbitron".into();
    chrome.text_size = 12.0;
    chrome.border = Some((color_alpha(signal, 0.35), 1.0));
    chrome.shadow = Shadow::Hard(color_alpha(0x06100b, 1.0), 3.0, 3.0);
    chrome.gutter = 6.0;
    chrome.bar_radius = Some(1.0);
    chrome.animates = true;
}

fn blueprint(chrome: &mut VolumeChrome, muted: bool) {
    let signal = if muted { 0xffcf9c } else { 0xa7e5ff };
    instrument(chrome, 0x153c72, 0xebf5ff, signal, Detail::Blueprint, muted);
    chrome.height = 50.0;
    chrome.radius = 0.0;
    chrome.font = "Orbitron".into();
    chrome.text_size = 12.0;
    chrome.border = Some((color_alpha(0xa7d6ff, 0.65), 1.0));
    chrome.shadow = Shadow::Hard(color_alpha(0x082244, 0.9), 4.0, 4.0);
    chrome.gutter = 8.0;
    chrome.bar_radius = Some(0.0);
    chrome.ink = 0xa7d6ff;
}

fn cassette(chrome: &mut VolumeChrome, muted: bool) {
    let signal = if muted { 0xa6463d } else { 0x2c726e };
    instrument(chrome, 0xe9dcc1, 0x39352e, signal, Detail::Cassette, muted);
    chrome.height = 52.0;
    chrome.radius = 9.0;
    chrome.font = "Google Sans".into();
    chrome.weight = 600;
    chrome.bar_width = 120.;
    chrome.bar_height = 7.;
    chrome.border = Some((color_alpha(0x75664e, 0.8), 1.0));
    chrome.track = color_alpha(signal, 0.24);
}

fn paper(chrome: &mut VolumeChrome, muted: bool) {
    let signal = if muted { 0xa23748 } else { 0x28634f };
    instrument(chrome, 0xfffdf5, 0x343b48, signal, Detail::Paper, muted);
    chrome.height = 52.0;
    chrome.radius = 2.0;
    // Clear of the red margin line at 10.
    chrome.pad_x = 20.0;
    chrome.font = "Nunito".into();
    chrome.weight = 700;
    chrome.shadow = Shadow::Hard(color_alpha(0xd6d0be, 1.0), 2.0, 3.0);
    chrome.gutter = 6.0;
    chrome.track = color_alpha(0x6c91bc, 0.25);
}

fn collection(c: &mut VolumeChrome, theme: &str, muted: bool) {
    let (surface, text, ink, meter, radius, width, height) = match theme {
        "Silk" => (
            0x554d81,
            0xffffff,
            0xf1ecff,
            Meter::Continuous,
            27.,
            138.,
            9.,
        ),
        "Studio76" => (0x1b1c20, 0xffcc5b, 0x9cf7ba, Meter::Leds, 10., 150., 20.),
        "Punch" => (0xfff5de, 0x201823, 0xff763e, Meter::Stripes, 15., 126., 20.),
        "Orbit" => (0x1c1d23, 0xffffff, 0xa1daff, Meter::Dial, 20., 120., 6.),
        "EPaper" => (0xdce3c8, 0x1e2d2a, 0x1e2d2a, Meter::Lcd, 6., 128., 21.),
        "Sprint" => (0, 0xffffff, 0xc4ff49, Meter::Sprint, 0., 96., 21.),
        "Mixtape" => (0, 0xffffff, 0x9bf3c9, Meter::Mixtape, 2., 104., 16.),
        "Airline" => (0x090c19, 0xffffff, 0xffffff, Meter::Ruler, 12., 168., 32.),
        _ => unreachable!(),
    };
    let signal = if muted && matches!(meter, Meter::Sprint | Meter::Mixtape) {
        0xff837d
    } else if muted && !matches!(meter, Meter::Lcd | Meter::Stripes) {
        0xff8078
    } else {
        ink
    };
    instrument(c, surface, text, signal, Detail::None, muted);
    c.meter = meter;
    c.radius = radius;
    c.bar_width = width;
    c.bar_height = height;
    c.text_size = 16.;
    c.icon_size = 21.;
    match meter {
        Meter::Continuous => {
            c.height = 54.;
            c.surface.a = 0.79;
            c.sheen = 0.24;
            c.border = Some((color_alpha(0xffffff, 0.45), 1.));
            c.icon_color = 0x352b65;
            c.icon_box = Some(IconBox {
                size: 42.,
                radius: Some(21.),
                fill: color_alpha(if muted { signal } else { 0xe3deff }, 1.),
                border: None,
            });
        }
        Meter::Leds => {
            c.height = 56.;
            c.icon_color = if muted { signal } else { text };
            c.font = "Consolas".into();
            c.track = color_alpha(0x3a3a3c, 1.);
            c.sheen = 0.1;
            c.shadow = Shadow::Hard(color_alpha(0x0e0e10, 1.), 0., 4.);
        }
        Meter::Stripes => {
            c.height = 52.;
            c.icon_color = text;
            c.font = "Archivo Black".into();
            c.weight = 400;
            c.bar_radius = Some(4.);
            c.border = Some((color_alpha(text, 1.), 3.));
            c.shadow = Shadow::Hard(color_alpha(text, 1.), 3., 5.);
        }
        Meter::Dial => {
            c.icon_size = 16.;
            c.sheen = 0.14;
            c.border = Some((color_alpha(0xffffff, 0.2), 1.));
        }
        Meter::Lcd => {
            c.height = 47.;
            c.font = "Consolas".into();
            c.border = Some((color_alpha(0xf2f2da, 1.), 3.));
            c.shadow = Shadow::Hard(color_alpha(0x969e8c, 1.), 0., 3.);
        }
        Meter::Sprint | Meter::Mixtape => {
            let sprint = meter == Meter::Sprint;
            c.surface.a = 0.;
            c.shadow = Shadow::Soft;
            c.fluent = false;
            c.track = color_alpha(signal, 0.24);
            c.font = if sprint { "Anton" } else { "Caveat" }.into();
            c.weight = if sprint { 400 } else { 700 };
            c.text_size = if sprint { 26. } else { 31. };
            c.icon_size = 23.;
            c.gap = 10.;
            c.pad_x = 10.;
        }
        Meter::Ruler => {
            c.surface.a = 0.;
            c.shadow = Shadow::Soft;
            c.track = color_alpha(0xffffff, 0.4);
        }
    }
}

fn radar(chrome: &mut VolumeChrome, muted: bool) {
    let signal = if muted { 0xefb775 } else { 0x98dba0 };
    instrument(chrome, 0x182d29, 0xdae9d9, signal, Detail::Radar, muted);
    chrome.height = 52.0;
    chrome.radius = 8.0;
    chrome.font = "Orbitron".into();
    chrome.text_size = 12.0;
    chrome.border = Some((color_alpha(0x7a9c86, 0.4), 1.0));
    chrome.animates = true;
}

fn signature(chrome: &mut VolumeChrome, theme: &str, muted: bool, lock: Option<bool>) {
    let style = super::theme::signature_style(theme);
    let ink = match lock {
        Some(true) => style.live,
        Some(false) => style.muted,
        None if muted => style.muted,
        None => style.accent,
    };
    instrument(chrome, style.surface, style.foreground, ink, style.detail, muted);
    chrome.round_art = theme == "Opal";
    chrome.height = style.height;
    chrome.radius = style.radius;
    chrome.pad_x = style.pad;
    chrome.icon_size = 21.;
    chrome.fluent = false;
    chrome.shadow = style.shadow;
    chrome.gutter = 22.;
    chrome.bar_width = 136.;
    chrome.bar_height = if theme == "Opal" { 9. } else { 6. };
    chrome.track = color_alpha(style.foreground, if theme == "Opal" { 0.14 } else { 0.19 });
}

fn instrument(
    chrome: &mut VolumeChrome,
    surface: u32,
    foreground: u32,
    signal: u32,
    detail: Detail,
    _muted: bool,
) {
    chrome.entrance = Entrance::Fade;
    chrome.detail = detail;
    chrome.animates = false;
    chrome.halo_pulse = false;
    chrome.height = 50.0;
    chrome.radius = 10.0;
    chrome.pad_x = 14.0;
    chrome.gap = 12.0;
    chrome.icon_size = 18.0;
    chrome.icon_box = None;
    chrome.icon_color = signal;
    chrome.surface = color_alpha(surface, 1.0);
    chrome.foreground = foreground;
    chrome.track = color_alpha(foreground, 0.16);
    chrome.fill = color_alpha(signal, 1.0);
    chrome.border = None;
    chrome.shadow = Shadow::Drop(color_alpha(0x000000, 0.24), 3.0, 8.0);
    chrome.gutter = 18.0;
    chrome.font = fonts::DEFAULT.into();
    chrome.weight = 600;
    chrome.text_size = 14.0;
    chrome.sheen = 0.0;
    chrome.bar_width = 76.0;
    chrome.bar_height = 5.0;
    chrome.ink = signal;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_hover_keeps_volume_and_music_opaque_and_yields_to_positioning() {
        let mut view = VolumeView::new();
        view.want_visible = true;
        view.style.fade_on_hover = true;
        assert_eq!(view.hover_targets(true), (super::super::HOVER_ALPHA, false));
        view.style.interactive = true;
        assert_eq!(view.hover_targets(true), (1., true));
        assert_eq!(view.hover_targets(false), (1., false));
        view.content = VolumeOsdContent::Media {
            track: Arc::new(crate::media_session::NowPlaying {
                title: "Test".into(), artist: String::new(), cover: None,
            }),
            action: MediaAction::Pause,
        };
        assert_eq!(view.hover_targets(true), (1., true));
        view.positioning = true;
        assert_eq!(view.hover_targets(true), (1., false));
        view.positioning = false;
        view.want_visible = false;
        assert_eq!(view.hover_targets(true), (1., false));
    }

    #[test]
    fn overlay_font_first_show_discards_placeholder_chrome() {
        let mut view = VolumeView::new();
        view.style.theme = "Opal".into();
        view.style.fonts.main = Some("Georgia".into());
        view.sync_chrome(Instant::now());
        assert_eq!(view.layers.len(), 1);
        assert_eq!(view.incoming().chrome.font.as_ref(), "Georgia");
    }

    #[test]
    fn overlay_font_roles_are_independent_for_every_theme() {
        let system = System { accent: (1, 2, 3), light: false };
        for &(id, _) in super::super::theme::THEMES {
            for muted in [false, true] {
                let mut style = VolumeOsdStyle::default();
                let base = chrome_for(id, system, muted, &style);
                style.fonts.main = Some("Georgia".into());
                let main = chrome_for(id, system, muted, &style);
                assert_eq!(main.font.as_ref(), "Georgia", "{id}");
                assert_eq!(main.artist_font, base.artist_font, "{id}");
                style.fonts.secondary = Some("Nunito".into());
                let pair = chrome_for(id, system, muted, &style);
                assert_eq!(pair.artist_font.as_ref(), "Nunito", "{id}");
                assert_eq!(pair.font, main.font, "{id}");
                style.fonts.main = None;
                assert_eq!(chrome_for(id, system, muted, &style).font, base.font, "{id}");
            }
        }
    }

    #[test]
    fn speaker_glyphs_follow_level_and_mute() {
        assert_eq!(speaker_icon(0, false), "speaker-none");
        assert_eq!(speaker_icon(1, false), "speaker-low");
        assert_eq!(speaker_icon(33, false), "speaker-low");
        assert_eq!(speaker_icon(34, false), "speaker-loud");
        assert_eq!(speaker_icon(100, false), "speaker-loud");
        assert_eq!(speaker_icon(80, true), "speaker-mute");
    }

    #[test]
    fn fit_text_keeps_the_longest_prefix_that_fits() {
        let measure = |text: &str| text.chars().count() as f32 * 10.0;
        assert_eq!(fit_text("short", 100.0, measure), "short");
        assert_eq!(fit_text("abcdefghijklmnop", 60.0, measure), "abcde…");
        assert_eq!(fit_text("ab cdefgh", 40.0, measure), "ab…");
        assert_eq!(fit_text("abcdef", 5.0, measure), "…");
        assert_eq!(fit_text("", 50.0, measure), "");
    }

    #[test]
    fn floating_levels_match_the_mic_palette_and_include_percent() {
        let system = System { accent: (1, 2, 3), light: false };
        for id in ["Sprint", "Mixtape"] {
            for muted in [false, true] {
                let c = chrome_for(id, system, muted, &VolumeOsdStyle::default());
                let palette = super::super::theme::color_seeds(id, true, system).unwrap();
                assert_eq!(c.fill, rgb(palette[muted as usize]));
                assert!(c.inline_media() && c.surface.a == 0. && c.border.is_none());
                assert_eq!(c.level_label(100), "100%");
                assert!(fonts::embedded(&c.font).is_some());
            }
        }
    }

    #[test]
    fn mixtape_art_keeps_the_center_and_clears_the_corners() {
        let color = image::Rgba([42u8, 88, 120, 255]);
        let src = image::RgbaImage::from_pixel(64, 64, color);
        let mut png = Vec::new();
        src.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let tilted = tilted_art(&Image::from_bytes(gpui::ImageFormat::Png, png)).unwrap();
        let pixels = image::load_from_memory(&tilted.bytes).unwrap().into_rgba8();
        assert_eq!(*pixels.get_pixel(32, 32), color);
        assert_eq!(pixels.get_pixel(0, 0)[3], 0);
        assert!(pixels.pixels().any(|p| p.0 == [255; 4]));
    }

    #[test]
    fn new_meters_use_the_same_layout_when_muted() {
        let system = System {
            accent: (247, 99, 12),
            light: false,
        };
        let style = VolumeOsdStyle::default();
        for (theme, meter) in [
            ("silence!", Meter::Continuous),
            ("Opal", Meter::Continuous),
            ("Silk", Meter::Continuous),
            ("Studio76", Meter::Leds),
            ("Punch", Meter::Stripes),
            ("Orbit", Meter::Dial),
            ("EPaper", Meter::Lcd),
            ("Airline", Meter::Ruler),
            ("Sprint", Meter::Sprint),
            ("Mixtape", Meter::Mixtape),
        ] {
            let on = chrome_for(theme, system, false, &style);
            let off = chrome_for(theme, system, true, &style);
            assert!(on.meter == meter && off.meter == meter, "{theme}");
            assert_eq!((on.height, on.bar_width), (off.height, off.bar_width));
            assert!(!on.mica && on.bar_height < on.height);
        }
    }

    #[test]
    fn preset_radius_is_independent_of_windows_mode_and_accent() {
        let style = VolumeOsdStyle::default();
        for &(id, _) in super::super::theme::THEMES {
            let radius = preset_radius(id);
            for light in [false, true] {
                for accent in [(0, 0, 0), (50, 100, 240), (255, 255, 255)] {
                    let chrome = chrome_for(id, System { accent, light }, false, &style);
                    assert_eq!(radius, chrome.radius, "{id} light={light} accent={accent:?}");
                }
            }
        }
    }

    #[test]
    fn color_overrides_follow_state_and_leave_fixed_palettes_alone() {
        for light in [false, true] {
            let system = System { accent: (50, 100, 240), light };
            let mut style = VolumeOsdStyle::default();
            style.colors = [Some(0x44ff8a), Some(0xff5588)];
            for &(id, _) in super::super::theme::THEMES {
                let editable = super::super::theme::color_seeds(id, true, system).is_some();
                for muted in [false, true] {
                    let base = chrome_for(id, system, muted, &VolumeOsdStyle::default());
                    let custom = chrome_for(id, system, muted, &style);
                    let picked = style.colors[muted as usize].unwrap();
                    if id == "MaterialYou" {
                        assert_eq!(custom.icon_box.as_ref().unwrap().fill, rgb(picked));
                        assert_eq!(custom.fill, rgb(picked));
                    } else {
                        let expected = if editable { picked } else { base.icon_color };
                        assert_eq!(custom.icon_color, expected, "{id} {muted}");
                    }
                    assert_eq!((base.height, base.radius), (custom.height, custom.radius));
                }
            }
            style.colors[1] = None;
            let muted = chrome_for("Windows", system, true, &style);
            assert_eq!(muted.icon_color, windows_chrome(system).icon_color);
            assert_eq!(chrome_for("Neon", system, false, &style).icon_color, 0x44ff8a);
            assert_eq!(chrome_for("Neon", system, true, &style).icon_color, 0xff2e88);
        }
    }

    #[test]
    fn theme_ids_match_the_catalogue() {
        assert_eq!(normalize_theme("Material You"), "MaterialYou");
        assert_eq!(normalize_theme("cute sticker"), "CuteSticker");
        assert_eq!(normalize_theme("nope"), "silence!");
        assert_eq!(normalize_theme("Custom"), "silence!");
        for &(id, label) in super::super::theme::THEMES {
            assert_eq!(normalize_theme(id), id);
            assert_eq!(normalize_theme(label), id);
        }
    }
}
