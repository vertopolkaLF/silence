//! Fluent and Mini tray mixers. Both orientations use the same session
//! controls and live, in-track peak meters. The output stays outside the
//! scrolling region so it is always reachable.
//!
//! Runs on the volume OSD's GPUI thread as a second, focusable window. Device
//! volume writes go back to the tray thread as window messages; the tray then
//! sends the new state here through `PopupCommand::Update`. App volumes are
//! read and written here directly through [`crate::volume_sessions`], polled
//! while the popup is open.

use super::images::Images;
use super::{motion::Motion, theme::System};
use crate::settings_ui::anim::{self, Easing, Transition};
use crate::volume_popup::{self as popup, CARD_W, GUTTER, PopupCommand, VolumePopupState};
use crate::volume_sessions::{self, AppVolume, meters};
use gpui::{
    App, Bounds, BoxShadow, Context, ElementId, FocusHandle, FontWeight, Image, ImageFormat,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, ParentElement, Render, Rgba, ScrollDelta, ScrollWheelEvent,
    StatefulInteractiveElement, Styled, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, point, prelude::*, px, rgb, rgba, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{
        HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos,
    },
};

// Logical pixels. The two orientations share a fixed-width tray window.
const PAD_X: f32 = 12.;
const BUTTON: f32 = 36.;
const GAP: f32 = 10.;
const NUMBER_W: f32 = 28.;
const SLIDER_H: f32 = 26.;
const INSET: f32 = 7.;
const LABEL_H: f32 = 18.;
const LIST_PAD: f32 = 6.;
const STRIP_PAD: f32 = 12.;
const APP_ICON: f32 = 22.;
const DEVICE_GLYPH: f32 = 20.;
const RADIUS: f32 = 10.;
const SCROLL_MS: u64 = 145;
const APP_STEP: i32 = 2;
/// One output in the header's device switcher.
const OUTPUT_ROW_H: f32 = 36.0;
/// Space between the switcher list and the device row.
const OUTPUT_PAD: f32 = 4.0;

const APPEAR_MS: u64 = 160;
const CLOSE_MS: u64 = 130;
const RESIZE_MS: u64 = 200;
/// App list fade around an output switch: out, swap the rows, back in.
const SWAP_FADE_MS: u64 = 90;
const POLL: Duration = Duration::from_millis(500);
/// Slider level glide on wheel, keys and outside changes.
const LEVEL: Transition = Transition::new(140, Easing::Bezier(0.33, 1., 0.68, 1.));
/// Hover backgrounds and fader emphasis.
const HOVER: Transition = Transition::new(100, Easing::EaseOut);
const PRESS: Transition = Transition::new(80, Easing::EaseOut);
/// Closes on its own if Windows never let it take focus.
const UNFOCUSED_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    vertical: bool,
    mini: bool,
    header: bool,
    device_at_bottom: bool,
}

impl Layout {
    fn load() -> Self {
        let config = crate::STATE.lock().unwrap().volume.popup.clone();
        Self {
            vertical: config.layout == crate::VolumePopupLayout::Vertical,
            mini: config.style == crate::VolumePopupStyle::Mini,
            header: config.device_header,
            device_at_bottom: config.device_at_bottom,
        }
    }

    fn title_h(self) -> f32 {
        if self.mini { 0. } else { 52. }
    }

    fn button(self) -> f32 {
        if self.mini { 28. } else { BUTTON }
    }

    fn icon(self) -> f32 {
        if self.mini { 18. } else { APP_ICON }
    }

    fn app_row_h(self) -> f32 {
        if self.mini { 28. } else { 56. }
    }

    fn device_row_h(self) -> f32 {
        if self.mini { 38. } else { 50. }
    }

    fn header_h(self) -> f32 {
        match (self.header, self.vertical, self.mini) {
            (false, _, _) => 0.,
            (true, true, true) => 44.,
            (true, true, false) => 54.,
            (true, false, true) => 32.,
            (true, false, false) => 36.,
        }
    }

    /// The hit area includes room at both ends for the handle.
    fn slider_len(self) -> f32 {
        if self.vertical {
            return if self.mini { 186. } else { 158. };
        }
        CARD_W - 2. * (PAD_X + GAP) - self.button() - NUMBER_W
    }

    fn channel_h(self) -> f32 {
        // Number, fader, icon and (Fluent only) label, separated by 4 px.
        16. + 20. + self.slider_len() + self.button() + 8. + if self.mini { 0. } else { 20. }
    }

    fn strip_w(self) -> f32 {
        CARD_W - if self.mini { 12. } else { 20. }
    }

    /// Mini fits eleven sessions and the output before it needs to scroll.
    /// Use the animated count so existing faders move with an arriving app.
    fn channel_w(self, apps: f32) -> f32 {
        if self.mini {
            (self.strip_w() / (apps + 1.)).clamp(29., 68.)
        } else {
            68.
        }
    }

    /// Everything except the output switcher and the horizontal app list.
    fn fixed_h(self) -> f32 {
        self.title_h()
            + self.header_h()
            + if self.vertical {
                self.channel_h() + 2. * STRIP_PAD
            } else {
                self.device_row_h()
            }
    }

    fn card_height(self, apps: usize, extra: f32, available: f32) -> f32 {
        let fixed = self.fixed_h() + extra;
        if self.vertical || apps == 0 {
            return fixed.min(available);
        }
        let space = (available - fixed - 2. * LIST_PAD).max(0.);
        let rows = apps.min((space / self.app_row_h()).floor() as usize);
        (fixed + 2. * LIST_PAD + rows as f32 * self.app_row_h()).min(available)
    }
}

fn max_card_height() -> f32 {
    crate::volume_popup::max_card_height(crate::volume_popup::last_anchor())
}

thread_local! {
    static POPUP: RefCell<Option<(WindowHandle<PopupView>, HWND)>> = const { RefCell::new(None) };
}

pub(crate) fn handle(command: PopupCommand, cx: &mut App) {
    match command {
        PopupCommand::Show {
            request,
            anchor,
            state,
        } => {
            if let Some(id) = request.claim() {
                show(id, anchor, state, cx);
            }
        }
        PopupCommand::Update(id, state) if popup::current(id) => {
            with_view(id, cx, |view, cx| view.set_state(state, cx));
        }
        PopupCommand::Update(..) => {}
        PopupCommand::Close(id) => with_view(id, cx, |view, cx| view.close(cx)),
    }
}

/// Release the popup on its owning GPUI thread, before detaching the GPU.
pub(super) fn remove(cx: &mut App) {
    if let Some((handle, _)) = POPUP.take() {
        let _ = handle.update(cx, |view, window, _| {
            view.backdrop = None;
            window.remove_window();
        });
    }
}

fn with_view(id: u64, cx: &mut App, f: impl FnOnce(&mut PopupView, &mut Context<PopupView>)) {
    let Some((handle, _)) = POPUP.with(|popup| *popup.borrow()) else {
        return;
    };
    if handle
        .update(cx, |view, _, cx| {
            if view.generation == id {
                f(view, cx);
            }
        })
        .is_err()
    {
        POPUP.take();
        popup::finish(id, false);
    }
}

pub(super) fn popup_hwnd() -> Option<HWND> {
    POPUP.with(|popup| popup.borrow().as_ref().map(|(_, hwnd)| *hwnd))
}

fn valid(hwnd: HWND) -> bool {
    popup_hwnd() == Some(hwnd) && popup::owns_window(hwnd)
}

fn show(id: u64, anchor: RECT, state: VolumePopupState, cx: &mut App) {
    let mut existing = POPUP.with(|popup| *popup.borrow());
    while popup::current(id) {
        let reused = existing.is_some();
        let Some((handle, hwnd)) = existing.take().or_else(|| create(cx)) else {
            break;
        };
        if !popup::current(id) {
            return;
        }
        if valid(hwnd)
            && let Ok(height) = handle.update(cx, |view, window, cx| {
                view.generation = id;
                view.alignment = popup::card_align(anchor);
                view.window_card_h = popup::max_card_height(anchor);
                view.set_state(state.clone(), cx);
                view.reopen(window, cx);
                view.resize(cx);
                view.region_card_h.min(view.window_card_h)
            })
        {
            place_later(cx, hwnd, anchor, id, height);
            return;
        }
        remove(cx);
        if !reused {
            break;
        }
    }
    popup::finish(id, false);
}

/// Reuse the window for repeated clicks until the idle timeout.
fn create(cx: &mut App) -> Option<(WindowHandle<PopupView>, HWND)> {
    let state = VolumePopupState {
        device_id: String::new(),
        percent: 0,
        muted: false,
        device_name: String::new(),
    };
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(
                    px(CARD_W + GUTTER * 2.0),
                    px(crate::volume_popup::window_height(
                        crate::volume_popup::card_align(crate::volume_popup::last_anchor()),
                        max_card_height(),
                    )),
                ),
            ))),
            titlebar: None,
            // Tray flyouts can remain unfocused throughout a drag. Match the
            // overlay cadence while dirty, without scheduling idle frames.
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
        |window, cx| cx.new(|cx| PopupView::new(state, window, cx)),
    );
    let Ok(handle) = opened else {
        eprintln!("volume popup: failed to open window");
        return None;
    };
    let hwnd = handle
        .update(cx, |_, window, _| {
            let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window).ok()?.as_raw()
            else {
                return None;
            };
            Some(HWND(raw.hwnd.get() as *mut _))
        })
        .ok()
        .flatten();
    let Some(hwnd) = hwnd else {
        eprintln!("volume popup: no Win32 handle");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return None;
    };
    crate::volume_popup::attach(hwnd);
    let _ = handle.update(cx, |view, _, cx| {
        view.backdrop = match super::backdrop::Backdrop::new(
            hwnd,
            luminosity(view.system.light),
            super::backdrop::Material::Mica,
            cx,
        ) {
            Ok(backdrop) => Some(backdrop),
            Err(error) => {
                // Windows 10: the wallpaper-crop fallback stays in use.
                eprintln!("volume popup: no Mica backdrop: {error:#}");
                None
            }
        };
    });
    POPUP.with(|popup| *popup.borrow_mut() = Some((handle, hwnd)));
    Some((handle, hwnd))
}

/// Place once GPUI has released the app. `SetWindowPos` delivers
/// `WM_SIZE` synchronously; inside an update GPUI cannot apply it, keeps the
/// old viewport and draws the card offset and cropped.
fn place_later(cx: &App, hwnd: HWND, anchor: RECT, id: u64, card_h: f32) {
    cx.spawn(async move |_| {
        if !popup::current(id) || !valid(hwnd) {
            return;
        }
        set_region(hwnd, anchor, card_h);
        let (x, y, width, height) = popup::placement(anchor, popup::max_card_height(anchor));
        if !popup::current(id) || !valid(hwnd) {
            return;
        }
        unsafe {
            let flags = SWP_SHOWWINDOW | SWP_NOACTIVATE;
            if SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, flags).is_err() {
                popup::request_close(id);
            } else if popup::current(id) && valid(hwnd) {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    })
    .detach();
}

fn region_later(cx: &App, hwnd: HWND, anchor: RECT, card_h: f32, id: u64) {
    cx.spawn(async move |_| {
        if popup::current(id) && valid(hwnd) {
            set_region(hwnd, anchor, card_h);
        }
    })
    .detach();
}

/// Clips the window to a card `card_h` tall (plus its shadow gutter).
fn set_region(hwnd: HWND, anchor: RECT, card_h: f32) {
    let align = crate::volume_popup::card_align(anchor);
    let top =
        crate::volume_popup::card_top(align, crate::volume_popup::max_card_height(anchor), card_h);
    // The appear slide moves the card a few pixels; the gutter covers it.
    crate::volume_popup::set_card_region(hwnd, align, top, top + card_h);
}

fn luminosity(light: bool) -> u8 {
    if light { 245 } else { 52 }
}

struct Colors {
    surface: Rgba,
    /// Over the fake (wallpaper-crop) Mica.
    mica_tint: Rgba,
    /// Keep strongly colored wallpapers from tinting the controls.
    glass_tint: Rgba,
    border: Rgba,
    band: Rgba,
    divider: Rgba,
    text: Rgba,
    secondary: Rgba,
    rail: Rgba,
    fill: Rgba,
    thumb_outer: Rgba,
    thumb_border: Rgba,
    hover: Rgba,
    shadow: Rgba,
}

impl Colors {
    fn load(system: System) -> Self {
        let (r, g, b) = system.accent;
        let accent = Rgba {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        };
        if system.light {
            Self {
                surface: rgb(0xF3F3F3),
                mica_tint: rgba(0xF5F6_F9DA),
                glass_tint: rgba(0xF5F6_F9C0),
                band: rgba(0xD6DB_E558),
                border: rgba(0x0000_0018),
                divider: rgba(0x0000_0014),
                text: rgb(0x1B1B1B),
                secondary: rgb(0x5F5F5F),
                rail: rgba(0x0000_0026),
                fill: accent,
                thumb_outer: rgb(0xFFFFFF),
                thumb_border: rgba(0x0000_0026),
                hover: rgba(0x0000_000F),
                shadow: rgba(0x0000_0030),
            }
        } else {
            Self {
                surface: rgb(0x2C2C2C),
                mica_tint: rgba(0x2627_2BE0),
                glass_tint: rgba(0x2627_2BC9),
                band: rgba(0x0B0C_1038),
                border: rgba(0xFFFF_FF1A),
                divider: rgba(0xFFFF_FF14),
                text: rgb(0xFFFFFF),
                secondary: rgb(0xC5C5C5),
                rail: rgba(0xFFFF_FF2E),
                fill: accent,
                thumb_outer: rgb(0xFAFAFA),
                thumb_border: rgba(0x0000_0050),
                hover: rgba(0xFFFF_FF12),
                shadow: rgba(0x0000_0070),
            }
        }
    }
}

#[derive(Clone, PartialEq)]
enum Target {
    Device,
    App(String),
    /// Device name header that opens the output switcher.
    Header,
    /// An output in the switcher, by endpoint id.
    Output(String),
}

impl Target {
    /// Element id for per-target animation state, stable as rows reorder.
    fn key(&self, part: &str) -> ElementId {
        let name = match self {
            Self::Device => format!("popup-{part}-device"),
            Self::App(key) => format!("popup-{part}-app-{key}"),
            Self::Header => format!("popup-{part}-header"),
            Self::Output(id) => format!("popup-{part}-output-{id}"),
        };
        ElementId::Name(name.into())
    }
}

struct AppRow {
    app: AppVolume,
    icon: Option<Arc<Image>>,
    /// Shown level while dragging, ahead of the session's own value.
    local_percent: Option<u8>,
    /// 0..1: the row grows in when an app starts playing and collapses
    /// when it goes away, so the rows below slide instead of jumping.
    presence: Motion,
    /// Session ended; kept until it has collapsed.
    leaving: bool,
}

/// Leaving rows arrive in increasing order of their old indices. Fill the
/// gaps with live rows in their new order, moving each live row only once.
fn merge_leaving_rows<T>(
    mut live: Vec<T>,
    count: usize,
    mut leaving: impl Iterator<Item = (usize, T)>,
) -> Vec<T> {
    if count == 1
        && let Some((index, row)) = leaving.next()
    {
        live.insert(index.min(live.len()), row);
        return live;
    }

    let mut rows = Vec::with_capacity(live.len() + count);
    let mut live = live.into_iter();
    for (index, row) in leaving {
        rows.extend(live.by_ref().take(index - rows.len()));
        rows.push(row);
    }
    rows.extend(live);
    rows
}

/// A drag starts on the scrollbar thumb. Keep its scale fixed until release.
#[derive(Clone, Copy)]
struct ScrollDrag {
    start: f32,
    offset: f32,
    max: f32,
    travel: f32,
}

impl ScrollDrag {
    fn position(self, pointer: f32) -> f32 {
        (self.offset + (pointer - self.start) * self.max / self.travel).clamp(0., self.max)
    }
}

struct PopupView {
    images: Images,
    state: VolumePopupState,
    /// Device level while dragging, ahead of the tray's confirmation.
    local_percent: Option<u8>,
    apps: Vec<AppRow>,
    /// All rows are fully present and stationary. Invalidate on list or presence changes.
    rows_settled: bool,
    ducking: Option<volume_sessions::ducking::Indicator>,
    meter_reader: Option<meters::Reader>,
    meter_task: Option<Task<()>>,
    peaks: meters::Peaks,
    refreshing: bool,
    next_apps_refresh: u64,
    applied_apps_refresh: u64,
    output_epoch: u64,
    icons: HashMap<std::path::PathBuf, Option<Arc<Image>>>,
    dragging: Option<Target>,
    drag_origin: f32,
    /// Scroll along the row of vertical faders, or down the horizontal list.
    scroll: Motion,
    scroll_drag: Option<ScrollDrag>,
    hovered_slider: Option<Target>,
    hovered_button: Option<Target>,
    layout: Layout,
    // The native window only gets placed on open. Avoid monitor and DPI
    // queries in every frame of a slider drag.
    alignment: popup::CardAlign,
    window_card_h: f32,
    /// Active outputs, refreshed with the app list.
    outputs: Vec<crate::PopupOutputDevice>,
    /// Output switcher under the header is open.
    switcher_open: bool,
    /// 0..1: switcher list height, in step with `card_h`.
    switcher: Motion,
    wheel: f32,
    system: System,
    appear: Motion,
    /// Card height on screen, animated when apps come and go.
    card_h: Motion,
    /// Card height the window region is currently clipped to.
    region_card_h: f32,
    /// Output switched: the app list fades out, swaps, fades back in.
    swapping: bool,
    /// App list opacity during a swap.
    list_fade: Motion,
    generation: u64,
    closing: bool,
    was_active: bool,
    focus: FocusHandle,
    timeout: Option<Task<()>>,
    poll: Option<Task<()>>,
    shrink: Option<Task<()>>,
    /// Real Mica under the window; `None` before Windows 11.
    backdrop: Option<super::backdrop::Backdrop>,
    _activation: gpui::Subscription,
}

impl PopupView {
    fn new(state: VolumePopupState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|view, cx| view.images.clear(cx)).detach();
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                view.was_active = true;
                view.timeout = None;
            } else if view.was_active {
                popup::finish(view.generation, true);
                view.close(cx);
            }
        });
        let layout = Layout::load();
        let height = layout.card_height(0, 0.0, max_card_height());
        Self {
            images: Images::default(),
            state,
            local_percent: None,
            apps: Vec::new(),
            rows_settled: false,
            ducking: None,
            meter_reader: None,
            meter_task: None,
            peaks: meters::Peaks::default(),
            refreshing: false,
            next_apps_refresh: 0,
            applied_apps_refresh: 0,
            output_epoch: 0,
            icons: HashMap::new(),
            dragging: None,
            drag_origin: 0.,
            scroll: Motion::new(0., SCROLL_MS),
            scroll_drag: None,
            hovered_slider: None,
            hovered_button: None,
            layout,
            alignment: popup::card_align(popup::last_anchor()),
            window_card_h: max_card_height(),
            outputs: Vec::new(),
            switcher_open: false,
            switcher: Motion::new(0.0, RESIZE_MS),
            wheel: 0.0,
            system: System::load(),
            // Created hidden until the first call to reopen.
            appear: Motion::decelerate(0.0, APPEAR_MS),
            card_h: Motion::new(height, RESIZE_MS),
            region_card_h: height,
            swapping: false,
            list_fade: Motion::new(1.0, SWAP_FADE_MS),
            generation: 0,
            closing: true,
            was_active: false,
            focus: cx.focus_handle(),
            timeout: None,
            poll: None,
            shrink: None,
            backdrop: None,
            _activation: activation,
        }
    }

    fn arm_timeout(&mut self, cx: &mut Context<Self>) {
        self.timeout = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(UNFOCUSED_TIMEOUT).await;
            let _ = view.update(cx, |view, cx| {
                if !view.was_active {
                    view.close(cx);
                }
            });
        }));
    }

    fn reset_scroll(&mut self) {
        self.scroll = Motion::new(0., SCROLL_MS);
        self.scroll_drag = None;
    }

    fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system = System::load();
        self.reset_scroll();
        // Every open starts with the switcher folded.
        if self.switcher_open {
            self.switcher_open = false;
            self.switcher = Motion::new(0.0, RESIZE_MS);
            self.resize(cx);
        }
        // Settings can change while the popup is hidden; size for them
        // before it is placed.
        self.apply_layout(cx);
        if self.closing {
            self.closing = false;
            self.appear.retarget(1.0, Instant::now());
        }
        self.was_active = false;
        self.arm_timeout(cx);
        self.start_meters(cx);
        self.start_polling(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn start_meters(&mut self, cx: &mut Context<Self>) {
        self.peaks = meters::Peaks::default();
        self.refreshing = false;
        let (reader, frames) = meters::Reader::open(self.state.device_id.clone());
        self.meter_reader = Some(reader);
        let epoch = self.output_epoch;
        self.meter_task = Some(cx.spawn(async move |view, cx| {
            while let Ok(peaks) = frames.recv_async().await {
                let Ok(true) = view.update(cx, |view, cx| {
                    if view.closing || view.output_epoch != epoch {
                        return false;
                    }
                    view.peaks = peaks;
                    cx.notify();
                    true
                }) else {
                    break;
                };
            }
        }));
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        self.poll = Some(cx.spawn(async move |view, cx| {
            loop {
                let Ok(()) = view.update(cx, |view, cx| view.refresh_apps(cx)) else {
                    return;
                };
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    fn apply_layout(&mut self, cx: &mut Context<Self>) {
        let layout = Layout::load();
        if layout != self.layout {
            self.layout = layout;
            self.dragging = None;
            self.reset_scroll();
            self.hovered_button = None;
            self.hovered_slider = None;
            self.list_fade = Motion::new(0., SWAP_FADE_MS);
            self.list_fade.retarget(1., Instant::now());
            // The switcher lives in the header.
            if !layout.header && self.switcher_open {
                self.switcher_open = false;
                self.switcher.retarget(0.0, Instant::now());
            }
            self.resize(cx);
        }
    }

    /// Reads the app sessions (and new icons) off the UI thread.
    fn refresh_apps(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.refreshing || !popup::current(self.generation) {
            return;
        }
        let Some(reader) = &self.meter_reader else {
            return;
        };
        let snapshot = reader.refresh();
        let endpoint = self.state.device_id.clone();
        self.refreshing = true;
        let ducking = volume_sessions::ducking::indicator();
        if self.ducking != ducking {
            self.ducking = ducking;
            cx.notify();
        }
        self.apply_layout(cx);
        self.next_apps_refresh += 1;
        let refresh = self.next_apps_refresh;
        let output_epoch = self.output_epoch;
        let icon_px = (APP_ICON * 2.0) as u32;
        let known: Vec<_> = self.icons.keys().cloned().collect();
        cx.spawn(async move |view, cx| {
            let snapshot = snapshot.recv_async().await;
            let (apps, icons, outputs) = cx
                .background_executor()
                .spawn(async move {
                    let outputs = crate::popup_output_devices();
                    // A failed worker must not take the volume controls with it.
                    let apps = snapshot.unwrap_or_else(|_| {
                        volume_sessions::app_volumes(
                            (!endpoint.is_empty()).then_some(endpoint.as_str()),
                        )
                    });
                    let known: HashSet<_> = known.into_iter().collect();
                    let icons = apps
                        .iter()
                        .filter_map(|app| app.icon_path.as_ref())
                        .filter(|path| !known.contains(*path))
                        .cloned()
                        .map(|path| {
                            let png = volume_sessions::app_icon_png(&path, icon_px);
                            (path, png)
                        })
                        .collect::<Vec<_>>();
                    (apps, icons, outputs)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.output_epoch != output_epoch {
                    return;
                }
                view.refreshing = false;
                if refresh >= view.applied_apps_refresh && popup::current(view.generation) {
                    view.set_outputs(outputs, cx);
                    view.set_apps(apps, icons, output_epoch, refresh, cx);
                }
            });
        })
        .detach();
    }

    fn set_apps(
        &mut self,
        apps: Vec<AppVolume>,
        icons: Vec<(std::path::PathBuf, Option<Arc<Vec<u8>>>)>,
        output_epoch: u64,
        refresh: u64,
        cx: &mut Context<Self>,
    ) {
        if self.output_epoch != output_epoch || refresh < self.applied_apps_refresh {
            return;
        }
        self.applied_apps_refresh = refresh;
        if !self.icons.is_empty() {
            let mut active = HashSet::with_capacity(apps.len());
            active.extend(apps.iter().filter_map(|app| app.icon_path.as_ref()));
            self.icons.retain(|path, _| active.contains(path));
        }
        for (path, png) in icons {
            let image =
                png.map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, (*png).clone())));
            self.icons.insert(path, image);
        }
        let now = Instant::now();
        if self.swapping {
            // Swap only once the old rows are faded out.
            let wait = (self.list_fade.value(now) * SWAP_FADE_MS as f32).ceil() as u64;
            if wait > 0 && self.list_fade.active(now) {
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(wait))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        view.set_apps(apps, Vec::new(), output_epoch, refresh, cx)
                    });
                })
                .detach();
                return;
            }
            self.swapping = false;
            self.list_fade.retarget(1.0, now);
            cx.notify();
        }
        // Rows coming in with a swap ride its fade, not their own.
        let animate = !self.closing && !self.list_fade.active(now);
        let live_before = self.live_apps();
        // group_apps emits one row per key. Unmatched rows leave in their
        // original order, including any already partway through a fade.
        let mut unmatched: HashMap<_, _> = self
            .apps
            .iter()
            .map(|row| (row.app.key.as_str(), row))
            .collect();
        // Leave room for a single fading row when the list shrinks by one.
        let shrinking_by_one = animate && self.apps.len() == apps.len() + 1;
        let mut rows = Vec::with_capacity(apps.len() + usize::from(shrinking_by_one));
        for app in apps {
            let previous = unmatched.remove(app.key.as_str());
            let dragging = matches!(&self.dragging, Some(Target::App(key)) if *key == app.key);
            let local_percent = previous.and_then(|row| row.local_percent);
            let mut presence = match previous {
                Some(row) if animate => row.presence.clone(),
                None if animate => Motion::new(0.0, RESIZE_MS),
                _ => Motion::new(1.0, RESIZE_MS),
            };
            presence.retarget(1.0, now);
            let icon = app
                .icon_path
                .as_ref()
                .and_then(|path| self.icons.get(path).cloned().flatten());
            rows.push(AppRow {
                app,
                icon,
                // Keep the dragged value until the session reports it.
                local_percent: if dragging { local_percent } else { None },
                presence,
                leaving: false,
            });
        }
        // While open, gone apps collapse where they were instead of vanishing.
        if animate && !unmatched.is_empty() {
            let leaving = self.apps.iter().enumerate().filter_map(|(index, old)| {
                unmatched.get(old.app.key.as_str())?;
                let mut presence = old.presence.clone();
                presence.retarget(0.0, now);
                let row = AppRow {
                    app: old.app.clone(),
                    icon: old.icon.clone(),
                    local_percent: None,
                    presence,
                    leaving: true,
                };
                Some((index, row))
            });
            rows = merge_leaving_rows(rows, unmatched.len(), leaving);
        }
        let changed = rows.len() != self.apps.len()
            || rows.iter().zip(&self.apps).any(|(a, b)| {
                a.app != b.app
                    || a.local_percent != b.local_percent
                    || a.icon.is_some() != b.icon.is_some()
                    || a.leaving != b.leaving
            });
        self.apps = rows;
        // Even an unchanged snapshot can replace the rows' presence motions.
        self.rows_settled = false;
        if self.live_apps() != live_before {
            self.resize(cx);
        }
        if changed {
            cx.notify();
        }
    }

    fn set_outputs(&mut self, outputs: Vec<crate::PopupOutputDevice>, cx: &mut Context<Self>) {
        if outputs == self.outputs {
            return;
        }
        let count_changed = outputs.len() != self.outputs.len();
        self.outputs = outputs;
        if count_changed && self.switcher_open {
            self.resize(cx);
        }
        cx.notify();
    }

    /// Full height of the open switcher list.
    fn switcher_full_h(&self) -> f32 {
        if self.layout.header && !self.outputs.is_empty() {
            let space = (self.window_card_h - self.layout.fixed_h()).max(0.);
            (self.outputs.len() as f32 * OUTPUT_ROW_H + OUTPUT_PAD).min(space)
        } else {
            0.0
        }
    }

    fn set_switcher(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.switcher_open == open {
            return;
        }
        self.switcher_open = open;
        self.switcher
            .retarget(if open { 1.0 } else { 0.0 }, Instant::now());
        self.resize(cx);
    }

    fn pick_output(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self
            .outputs
            .iter()
            .any(|output| output.is_default && output.id == id)
        {
            // The check moves now; name and level follow once Windows switched.
            for output in &mut self.outputs {
                output.is_default = output.id == id;
            }
            crate::request_popup_output_device(id.to_string());
        }
        self.set_switcher(false, cx);
    }

    fn live_apps(&self) -> usize {
        self.apps.iter().filter(|row| !row.leaving).count()
    }

    /// Animates the card to fit the rows. The window grows at once and
    /// shrinks after the card has, so the animation is never clipped.
    fn resize(&mut self, cx: &mut Context<Self>) {
        let extra = if self.switcher_open {
            self.switcher_full_h()
        } else {
            0.0
        };
        let target = self
            .layout
            .card_height(self.live_apps(), extra, self.window_card_h);
        let now = Instant::now();
        if self.closing {
            self.card_h = Motion::new(target, RESIZE_MS);
        } else {
            self.card_h.retarget(target, now);
        }
        let Some(hwnd) = popup_hwnd() else {
            return;
        };
        let id = self.generation;
        if target >= self.region_card_h || self.closing {
            self.shrink = None;
            self.region_card_h = target;
            region_later(cx, hwnd, crate::volume_popup::last_anchor(), target, id);
        } else {
            self.shrink = Some(cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(RESIZE_MS + 20))
                    .await;
                if !popup::current(id) || !valid(hwnd) {
                    return;
                }
                let open = view.update(cx, |view, _| {
                    view.region_card_h = target;
                    !view.closing
                });
                // Outside the update; see `place_later`.
                if open.unwrap_or(false) && popup::current(id) && valid(hwnd) {
                    set_region(hwnd, crate::volume_popup::last_anchor(), target);
                }
            }));
        }
        cx.notify();
    }

    fn set_state(&mut self, state: VolumePopupState, cx: &mut Context<Self>) {
        if self.dragging != Some(Target::Device) {
            self.local_percent = None;
        }
        let switched = state.device_id != self.state.device_id;
        if switched {
            self.reset_scroll();
            self.output_epoch += 1;
            self.dragging = None;
            self.local_percent = None;
        }
        self.state = state;
        if switched && !self.closing {
            // The new device has other sessions: swap the whole list behind
            // one fade instead of collapsing and growing row by row.
            self.swapping = true;
            self.list_fade.retarget(0.0, Instant::now());
            self.start_meters(cx);
            self.refresh_apps(cx);
        }
        self.apply_layout(cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.output_epoch += 1;
        self.dragging = None;
        self.poll = None;
        self.meter_task = None;
        self.meter_reader = None;
        // Don't replay collapses on the next open.
        self.rows_settled = false;
        self.apps.retain(|row| !row.leaving);
        popup::finish(self.generation, false);
        self.timeout = None;
        self.shrink = None;
        let id = self.generation;
        self.appear.retarget(0.0, Instant::now());
        cx.notify();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CLOSE_MS + 20))
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.closing
                    && view.generation == id
                    && let Some(hwnd) = popup_hwnd()
                    && valid(hwnd)
                {
                    view.images.clear(cx);
                    // Hide, don't destroy: the next click reuses the window.
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                            hwnd,
                            windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn device_percent(&self) -> u8 {
        self.local_percent.unwrap_or(self.state.percent).min(100)
    }

    fn set_from_pointer(
        &mut self,
        target: &Target,
        point: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let vertical = self.layout.vertical;
        let at = if vertical { point.y } else { point.x }.as_f32() - self.drag_origin;
        let span = self.layout.slider_len();
        let percent = slider_percent(at, span, vertical);
        match target {
            Target::Device => {
                if self.local_percent != Some(percent) {
                    self.local_percent = Some(percent);
                    crate::request_popup_volume(percent);
                    cx.notify();
                }
            }
            Target::App(key) => {
                if let Some(row) = self.apps.iter_mut().find(|row| &row.app.key == key)
                    && row.app.endpoint_id == self.state.device_id
                    && row.local_percent.unwrap_or(row.app.percent) != percent
                {
                    row.local_percent = Some(percent);
                    self.applied_apps_refresh = self.next_apps_refresh + 1;
                    volume_sessions::set_app_volume(&row.app.endpoint_id, key, percent);
                    cx.notify();
                }
            }
            Target::Header | Target::Output(_) => {}
        }
    }

    fn scroll_pointer(&self, point: gpui::Point<gpui::Pixels>) -> f32 {
        if self.layout.vertical {
            point.x
        } else {
            point.y
        }
        .as_f32()
    }

    /// Scroll across vertical faders or down horizontal rows. Keep wheel
    /// adjustment on the slider itself, except for Shift or sideways input.
    fn scroll_apps(
        &mut self,
        event: &ScrollWheelEvent,
        stride: f32,
        max: f32,
        cx: &mut Context<Self>,
    ) {
        let next = (self.scroll.to - list_delta(event.delta, stride)).clamp(0., max);
        self.scroll.retarget(next, Instant::now());
        cx.notify();
        cx.stop_propagation();
    }

    fn wheel_steps(&mut self, event: &ScrollWheelEvent) -> i32 {
        self.wheel += match event.delta {
            // One wheel notch is reported as a few lines.
            ScrollDelta::Lines(delta) => delta.y / 3.0,
            ScrollDelta::Pixels(delta) => delta.y.as_f32() / 60.0,
        };
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        steps as i32
    }

    fn on_device_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let steps = self.wheel_steps(event);
        if steps != 0 {
            self.local_percent = None;
            crate::request_popup_step(steps);
        }
        cx.stop_propagation();
    }

    fn on_app_wheel(&mut self, key: &str, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let steps = self.wheel_steps(event);
        if steps != 0
            && let Some(row) = self.apps.iter_mut().find(|row| row.app.key == key)
            && row.app.endpoint_id == self.state.device_id
        {
            let current = i32::from(row.local_percent.unwrap_or(row.app.percent));
            let percent = (current + steps * APP_STEP).clamp(0, 100) as u8;
            row.local_percent = Some(percent);
            self.applied_apps_refresh = self.next_apps_refresh + 1;
            volume_sessions::set_app_volume(&row.app.endpoint_id, key, percent);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn toggle_app_mute(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(row) = self.apps.iter_mut().find(|row| row.app.key == key)
            && row.app.endpoint_id == self.state.device_id
        {
            row.app.muted = !row.app.muted;
            // Drop any in-flight poll that read the previous mute state.
            self.next_apps_refresh += 1;
            self.applied_apps_refresh = self.next_apps_refresh;
            volume_sessions::set_app_mute(&row.app.endpoint_id, key, row.app.muted);
            cx.notify();
        }
    }

    /// The handle follows the configured level, including while ducking.
    fn slider(
        &self,
        id: ElementId,
        target: Target,
        percent: u8,
        muted: bool,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let dragging = self.dragging.as_ref() == Some(&target);
        // The thumb follows the pointer exactly; other changes glide.
        let level = anim::tween(
            window,
            cx,
            target.key("level"),
            f32::from(percent) / 100.0,
            if dragging {
                Transition::new(0, Easing::Linear)
            } else {
                LEVEL
            },
        );
        let vertical = self.layout.vertical;
        let strong = target == Target::Device;
        let hover = self.hovered_slider.as_ref() == Some(&target);
        let emphasis = anim::tween(
            window,
            cx,
            target.key("emphasis"),
            (hover || dragging) as u8 as f32,
            if dragging { PRESS } else { HOVER },
        );
        let mini = self.layout.mini;
        let span = self.layout.slider_len();
        let length = span - 2. * INSET;
        let pos = INSET + level * length;
        let fill = if muted { colors.secondary } else { colors.fill };
        let gain = match (&self.ducking, &target) {
            (Some(duck), Target::App(key)) => duck.gain_for(key, &self.state.device_id),
            _ => 1.,
        };
        let gain = anim::tween(window, cx, target.key("gain"), gain, LEVEL);
        // Ducking shortens the audible fill without moving the handle.
        let filled = length * level;
        let effective = filled * gain;
        let origin = std::rc::Rc::new(std::cell::Cell::new(0.0));
        let measured = origin.clone();
        let hover_target = target.clone();
        let thickness = if mini { 7. + emphasis } else { 5. };
        let radius = thickness / 2.;
        let extent = if !vertical {
            SLIDER_H
        } else if mini {
            28.
        } else {
            44.
        };
        let peaks = match &target {
            Target::Device => self.peaks.output,
            Target::App(key) => self
                .peaks
                .apps
                .get(key.as_str())
                .copied()
                .unwrap_or_default(),
            _ => [0.; 2],
        };
        let rail = div()
            .relative()
            .overflow_hidden()
            .rounded(px(radius))
            .bg(colors.rail)
            .w(px(if vertical { thickness } else { length }))
            .h(px(if vertical { length } else { thickness }))
            .when(gain < 1. && !muted, |rail| {
                rail.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .w(px(if vertical { thickness } else { filled }))
                        .h(px(if vertical { filled } else { thickness }))
                        .rounded(px(radius))
                        .bg(Rgba { a: 0.22, ..fill }),
                )
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .w(px(if vertical { thickness } else { effective }))
                    .h(px(if vertical { effective } else { thickness }))
                    .rounded(px(radius))
                    .bg(Rgba {
                        a: if muted {
                            0.4
                        } else if mini {
                            0.43 + 0.08 * emphasis
                        } else if strong {
                            0.66 + 0.08 * emphasis
                        } else {
                            0.55 + 0.08 * emphasis
                        },
                        ..fill
                    }),
            );
        // Clip a full-thickness rounded fill along the axis of travel. The
        // gradient spans only the live portion and ends at the current peak.
        let rail =
            if let Some((span, gradient)) = meter_fill(fill, peaks, effective, vertical, muted) {
                rail.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .overflow_hidden()
                        .w(px(if vertical { thickness } else { span }))
                        .h(px(if vertical { span } else { thickness }))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .bottom_0()
                                .w(px(if vertical { thickness } else { effective }))
                                .h(px(if vertical { effective } else { thickness }))
                                .rounded(px(radius))
                                .bg(gradient),
                        ),
                )
            } else {
                rail
            };
        let handle = div().absolute().rounded_full().shadow(vec![BoxShadow {
            color: colors.thumb_border.into(),
            offset: point(px(0.), px(1.)),
            blur_radius: px(3.),
            spread_radius: px(0.),
            inset: false,
        }]);
        let handle = if mini {
            let grip = 14. + 2. * emphasis;
            let handle = handle.bg(colors.thumb_outer);
            if vertical {
                handle
                    .left(px((extent - grip) / 2.))
                    .bottom(px(pos - 2.))
                    .w(px(grip))
                    .h(px(4.))
            } else {
                handle
                    .left(px(pos - 2.))
                    .top(px((extent - grip) / 2.))
                    .w(px(4.))
                    .h(px(grip))
            }
        } else {
            // Fluent's outer disk stays still. Only the accent dot grows on hover.
            let dot = if dragging { 9. } else { 10. + 3. * emphasis };
            let handle = handle
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .bg(if self.system.light {
                    colors.thumb_outer
                } else {
                    rgb(0x48484C)
                })
                .border_1()
                .border_color(colors.border)
                .child(div().size(px(dot)).rounded_full().bg(fill));
            if vertical {
                handle.left(px(extent / 2. - 10.)).bottom(px(pos - 10.))
            } else {
                handle.left(px(pos - 10.)).top(px(extent / 2. - 10.))
            }
        };
        div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(if vertical { extent } else { span }))
            .h(px(if vertical { span } else { extent }))
            .flex_shrink_0()
            .cursor_pointer()
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                if *hovered {
                    view.hovered_slider = Some(hover_target.clone());
                } else if view.hovered_slider.as_ref() == Some(&hover_target) {
                    view.hovered_slider = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    view.drag_origin = origin.get();
                    view.dragging = Some(target.clone());
                    view.set_from_pointer(&target, event.position, cx);
                    cx.notify();
                }),
            )
            .child(rail)
            .child(handle)
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        measured.set(
                            if vertical {
                                bounds.origin.y
                            } else {
                                bounds.origin.x
                            }
                            .as_f32(),
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    fn button(
        &self,
        id: ElementId,
        target: Target,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.hoverable(id, target, colors, window, cx)
            .size(px(self.layout.button()))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
    }

    /// Rounded element whose background fades in on hover.
    fn hoverable(
        &self,
        id: ElementId,
        target: Target,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let hovered = self.hovered_button.as_ref() == Some(&target);
        let hover = anim::tween(
            window,
            cx,
            target.key("button"),
            hovered as u8 as f32,
            HOVER,
        );
        let hover_target = target.clone();
        div()
            .id(id)
            .rounded(px(5.))
            .when(hover > 0., |d| {
                d.bg(Rgba {
                    a: colors.hover.a * hover,
                    ..colors.hover
                })
            })
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                if *hovered {
                    view.hovered_button = Some(hover_target.clone());
                } else if view.hovered_button.as_ref() == Some(&hover_target) {
                    view.hovered_button = None;
                }
                cx.notify();
            }))
    }

    /// Shared layout for the pinned output and each session.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        id: ElementId,
        button: gpui::Stateful<gpui::Div>,
        name: String,
        slider: gpui::Stateful<gpui::Div>,
        percent: u8,
        muted: bool,
        strong: bool,
        colors: &Colors,
    ) -> gpui::Stateful<gpui::Div> {
        let layout = self.layout;
        let number = div()
            .flex_shrink_0()
            .text_size(px(if layout.mini {
                12.
            } else if strong {
                15.
            } else {
                13.
            }))
            .font_weight(FontWeight(if strong { 600. } else { 400. }))
            .text_color(if muted || !strong {
                colors.secondary
            } else if layout.vertical {
                colors.fill
            } else {
                colors.text
            })
            .h(px(20.))
            .line_height(px(20.))
            .child(percent.to_string());
        let label = div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(if muted { colors.secondary } else { colors.text })
            .child(name);
        let row = div().id(id).w_full().flex_shrink_0().flex().items_center();
        if layout.vertical {
            return row
                .h(px(layout.channel_h()))
                .flex_col()
                .justify_center()
                .gap(px(4.))
                .rounded(px(7.))
                .when(strong, |d| {
                    d.bg(Rgba {
                        a: 0.10,
                        ..colors.fill
                    })
                })
                .child(number)
                .child(slider)
                .child(button)
                .when(!layout.mini, |d| {
                    d.child(
                        label
                            .w(px(64.))
                            .text_center()
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .h(px(16.)),
                    )
                });
        }

        let labeled = !strong && !layout.mini;
        let controls = div()
            .flex()
            .flex_col()
            .w(px(layout.slider_len()))
            .flex_shrink_0()
            .when(labeled, |d| {
                d.child(
                    label
                        .w_full()
                        .pl(px(INSET))
                        .text_size(px(13.))
                        .h(px(LABEL_H))
                        .line_height(px(LABEL_H)),
                )
            })
            .child(slider);
        row.h(px(if strong {
            layout.device_row_h()
        } else {
            layout.app_row_h()
        }))
        .px(px(PAD_X))
        .gap(px(GAP))
        .child(button)
        .child(controls)
        .child(
            number
                .w(px(NUMBER_W))
                .text_center()
                .when(labeled, |n| n.mt(px(LABEL_H))),
        )
    }

    fn device_name(&self) -> String {
        if self.state.device_name.is_empty() {
            "Output".to_string()
        } else {
            self.state.device_name.clone()
        }
    }

    fn device_row(
        &self,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let percent = self.device_percent();
        let glyph = if self.state.muted {
            "speaker-mute"
        } else {
            self.outputs
                .iter()
                .find(|device| device.id == self.state.device_id)
                .map(output_glyph)
                .unwrap_or("device-speakers")
        };
        let mut button = self
            .button("popup-mute".into(), Target::Device, colors, window, cx)
            .cursor_pointer()
            .on_click(cx.listener(|_, _, _, _| crate::request_popup_mute()))
            .child(icon_box(
                glyph,
                self.layout.icon(),
                self.layout.icon(),
                if self.layout.vertical && !self.state.muted {
                    colors.fill
                } else {
                    colors.text
                },
            ));
        if !self.layout.header {
            button = button.tooltip(name_tooltip(self.device_name(), self.system.light));
        }
        let slider = self.slider(
            "popup-slider".into(),
            Target::Device,
            percent,
            self.state.muted,
            colors,
            window,
            cx,
        );
        self.row(
            "popup-device".into(),
            button,
            "Output".to_string(),
            slider,
            percent,
            self.state.muted,
            true,
            colors,
        )
        .on_scroll_wheel(
            cx.listener(|view, event: &ScrollWheelEvent, _, cx| view.on_device_wheel(event, cx)),
        )
    }

    /// Device name over the device row; a click folds the output switcher
    /// out under it.
    fn header(
        &self,
        open: f32,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let button = self
            .hoverable("popup-header".into(), Target::Header, colors, window, cx)
            .w_full()
            .h(px(self.layout.header_h() - 2.0))
            .cursor_pointer()
            // Text starts at the icons' left edge.
            .pl(px((BUTTON - APP_ICON) / 2.0))
            .pr(px((NUMBER_W - 16.) / 2.))
            .flex()
            .items_center()
            .gap(px(GAP))
            .on_click(cx.listener(|view, _, _, cx| {
                let open = !view.switcher_open;
                view.set_switcher(open, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(13.))
                    .font_weight(FontWeight(600.))
                    .text_color(colors.text)
                    .child(self.device_name()),
            )
            .child(
                div().relative().flex_shrink_0().size(px(16.)).child(
                    gpui::svg()
                        .path("mixer-down")
                        .size_full()
                        .text_color(colors.secondary)
                        .with_transformation(gpui::Transformation::rotate(gpui::radians(
                            std::f32::consts::PI * open,
                        ))),
                ),
            );
        div()
            .h(px(self.layout.header_h()))
            .flex_shrink_0()
            .pl(px(PAD_X))
            .pr(px(PAD_X))
            .flex()
            .items_center()
            .child(button)
    }

    /// Output list between the header and the device row, `open` of its
    /// full height.
    fn switcher(
        &self,
        open: f32,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut list = div()
            .id("mixer-outputs")
            .flex_shrink_0()
            .h(px(self.switcher_full_h() * open))
            .overflow_y_scroll()
            .opacity(open * open)
            .flex()
            .flex_col();
        for output in &self.outputs {
            let target = Target::Output(output.id.clone());
            let selected = anim::tween(
                window,
                cx,
                target.key("selected"),
                output.is_default as u8 as f32,
                HOVER,
            );
            let glyph = output_glyph(output);
            let id = output.id.clone();
            let button = self
                .hoverable(target.key("output"), target.clone(), colors, window, cx)
                .size_full()
                .relative()
                .flex()
                .items_center()
                .on_click(cx.listener(move |view, _, _, cx| view.pick_output(&id, cx)))
                // Fluent's selection pill, growing in from its middle.
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px((OUTPUT_ROW_H - 16.0 * selected) / 2.0))
                        .w(px(3.))
                        .h(px(16.0 * selected))
                        .rounded_full()
                        .bg(colors.fill),
                )
                .child(icon_box(glyph, DEVICE_GLYPH, BUTTON, colors.text))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(GAP))
                        .pr(px(GAP))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(13.))
                        .text_color(colors.text)
                        .child(output.name.clone()),
                );
            list = list.child(
                div()
                    .h(px(OUTPUT_ROW_H))
                    .flex_shrink_0()
                    .pl(px(PAD_X))
                    .pr(px(PAD_X))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(4.))
                            .bg(Rgba {
                                a: colors.hover.a * 0.7 * selected,
                                ..colors.hover
                            })
                            .child(button),
                    ),
            );
        }
        list
    }

    fn scrollbar(
        &self,
        view: f32,
        total: f32,
        offset: f32,
        colors: &Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let horizontal = self.layout.vertical;
        let max = total - view;
        let length = (view * view / total).max(24.).min(view - 1.);
        let travel = view - length;
        let pos = travel * offset / max;
        let thumb = div()
            .id("mixer-scroll-thumb")
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.scroll = Motion::new(offset, SCROLL_MS);
                    this.scroll_drag = Some(ScrollDrag {
                        start: this.scroll_pointer(e.position),
                        offset,
                        max,
                        travel,
                    });
                    cx.stop_propagation();
                }),
            );
        let bar = div().rounded_full().bg(Rgba {
            a: 0.58,
            ..colors.secondary
        });
        if horizontal {
            thumb
                .bottom_0()
                .left(px(pos))
                .w(px(length))
                .h(px(STRIP_PAD))
                .child(bar.w_full().h(px(3.)))
        } else {
            thumb
                .right_0()
                .top(px(pos))
                .w(px(10.))
                .h(px(length))
                .child(bar.h_full().w(px(3.)))
        }
    }

    fn app_row(
        &self,
        images: &mut Images,
        row: &AppRow,
        colors: &Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let key = row.app.key.clone();
        let target = Target::App(key.clone());
        let percent = row.local_percent.unwrap_or(row.app.percent).min(100);
        let muted = row.app.muted;
        let mute = anim::tween(window, cx, target.key("mute"), muted as u8 as f32, HOVER);
        let icon_size = self.layout.icon();
        let icon: gpui::AnyElement = match &row.icon {
            Some(image) => images
                .img(image)
                .size(px(icon_size))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => icon_box(
                if row.app.system {
                    "device-speakers"
                } else {
                    "media-note"
                },
                icon_size,
                icon_size,
                colors.text,
            )
            .into_any_element(),
        };
        let badge_bg = if self.system.light {
            rgb(0xF3F3F3)
        } else {
            rgb(0x2C2C2C)
        };
        let click_key = key.clone();
        // The badge pops in from its corner as the icon dims.
        let badge = 14.0 * mute;
        let mut button = self
            .button(
                target.key("mute-button"),
                target.clone(),
                colors,
                window,
                cx,
            )
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| view.toggle_app_mute(&click_key, cx)))
            .child(
                div()
                    .relative()
                    .size(px(icon_size))
                    .child(div().size_full().opacity(1.0 - 0.6 * mute).child(icon))
                    .when(mute > 0.01, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(-5. + (14.0 - badge) / 2.0))
                                .bottom(px(-5. + (14.0 - badge) / 2.0))
                                .size(px(badge))
                                .opacity(mute)
                                .rounded_full()
                                .bg(badge_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    gpui::svg()
                                        .path("speaker-mute")
                                        .size(px(11. * mute))
                                        .text_color(colors.text),
                                ),
                        )
                    }),
            );
        let slider = self
            .slider(
                target.key("slider"),
                target.clone(),
                percent,
                muted,
                colors,
                window,
                cx,
            )
            // Wheel on the slider sets the app's volume; anywhere else in the
            // list it scrolls.
            .on_scroll_wheel(cx.listener(move |view, event: &ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(20.));
                if !event.modifiers.shift && delta.y.abs() >= delta.x.abs() {
                    view.on_app_wheel(&key, event, cx)
                }
            }));
        if self.layout.mini || self.layout.vertical {
            button = button.tooltip(name_tooltip(row.app.name.clone(), self.system.light));
        }
        self.row(
            target.key("row"),
            button,
            if self.layout.vertical && row.app.system {
                "System".to_string()
            } else {
                row.app.name.clone()
            },
            slider,
            percent,
            muted,
            false,
            colors,
        )
    }
}

/// Tooltip with an app or device name, for rows that show no name.
fn name_tooltip(
    name: String,
    light: bool,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| {
        let name = name.clone();
        cx.new(|_| NameTooltip { name, light }).into()
    }
}

struct NameTooltip {
    name: String,
    light: bool,
}

impl Render for NameTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (bg, border, text) = if self.light {
            (rgb(0xF9F9F9), rgba(0x0000_000F), rgb(0x1B1B1B))
        } else {
            (rgb(0x2C2C2C), rgba(0x0000_0033), rgb(0xFFFFFF))
        };
        div()
            .mt(px(6.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(4.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(vec![BoxShadow {
                color: rgba(0x0000_0040).into(),
                offset: point(px(0.), px(4.)),
                blur_radius: px(8.),
                spread_radius: px(0.),
                inset: false,
            }])
            .font_family("Segoe UI Variable Text")
            .text_size(px(12.))
            .text_color(text)
            .child(self.name.clone())
    }
}

fn output_glyph(output: &crate::PopupOutputDevice) -> &'static str {
    match output.kind {
        crate::volume_osd::DeviceKind::Headphones => "device-headphones",
        crate::volume_osd::DeviceKind::Display => "device-monitor",
        crate::volume_osd::DeviceKind::Microphone => "device-microphone",
        _ => "device-speakers",
    }
}

fn icon_box(icon: &'static str, glyph_size: f32, box_size: f32, color: Rgba) -> gpui::Div {
    div()
        .size(px(box_size))
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui::svg()
                .path(icon)
                .size(px(glyph_size))
                .text_color(color),
        )
}

fn meter_fill(
    accent: Rgba,
    peaks: [f32; 2],
    length: f32,
    vertical: bool,
    muted: bool,
) -> Option<(f32, gpui::Background)> {
    let peak = peaks[0].max(peaks[1]).clamp(0., 1.);
    let span = length * peak;
    if muted || span < 0.5 {
        return None;
    }
    let gradient = gpui::linear_gradient(
        if vertical { 0. } else { 90. },
        gpui::linear_color_stop(Rgba { a: 0.5, ..accent }, 0.),
        gpui::linear_color_stop(Rgba { a: 1., ..accent }, peak),
    );
    Some((span, gradient))
}

fn slider_percent(at: f32, length: f32, vertical: bool) -> u8 {
    let offset = if vertical { length - at } else { at };
    (((offset - INSET) / (length - 2. * INSET)).clamp(0., 1.) * 100.).round() as u8
}

/// Windows maps Shift-wheel to X. Feed either axis into the list, with a
/// default three-line notch moving one channel and trackpad pixels unscaled.
fn list_delta(delta: ScrollDelta, stride: f32) -> f32 {
    let delta = delta.pixel_delta(px(stride / 3.));
    if delta.x.abs() > delta.y.abs() {
        delta.x
    } else {
        delta.y
    }
    .as_f32()
}

impl Render for PopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let colors = Colors::load(self.system);
        let t = self.appear.value(now).clamp(0.0, 1.0);
        let height = self.card_h.value(now).min(self.window_card_h);
        // The window stays full height; the card moves inside it, sliding
        // in from the taskbar side.
        let align = self.alignment;
        let slide = match align {
            crate::volume_popup::CardAlign::Start => -crate::volume_popup::TASKBAR_GAP,
            crate::volume_popup::CardAlign::End => crate::volume_popup::TASKBAR_GAP,
            crate::volume_popup::CardAlign::Center => 8.0,
        } * (1.0 - t);
        let card_y = crate::volume_popup::card_top(align, self.window_card_h, height) + slide;
        let rows_moving = if self.rows_settled {
            false
        } else {
            self.apps
                .retain(|row| !(row.leaving && !row.presence.active(now)));
            self.apps.iter().any(|row| row.presence.active(now))
        };
        let switcher_open = self.switcher.value(now).clamp(0.0, 1.0);
        if self.appear.active(now)
            || self.card_h.active(now)
            || self.switcher.active(now)
            || self.list_fade.active(now)
            || self.scroll.active(now)
            || rows_moving
        {
            window.request_animation_frame();
        }

        // Real Mica: the glass follows the card's bounds and fade.
        // GPUI renders once during open_window, before the native Mica brush
        // can be attached. Don't start decoding a wallpaper behind a hidden card.
        let glass = match &mut self.backdrop {
            Some(backdrop) if backdrop.usable() => {
                let scale = window.scale_factor();
                backdrop.set_luminosity(luminosity(self.system.light));
                backdrop.update(
                    [
                        GUTTER * scale,
                        card_y * scale,
                        CARD_W * scale,
                        height * scale,
                    ],
                    RADIUS * scale,
                    t,
                );
                backdrop.usable()
            }
            _ => false,
        };
        let mut images = Images::default();
        if self.closing && t == 0.0 {
            self.images.update(images, Some(window), cx);
            return div().id("popup-root").size_full();
        }
        // Fallback: the blurred wallpaper under where the card settles.
        let mica = if glass {
            None
        } else {
            let (monitor, card) = crate::volume_popup::card_screen_rect(
                crate::volume_popup::last_anchor(),
                self.card_h.to,
                self.window_card_h,
            );
            super::mica::crop(monitor, card)
        };
        if !glass && mica.is_none() && super::mica::pending() {
            window.request_animation_frame();
        }

        let switcher_h = if self.layout.header {
            self.switcher_full_h() * switcher_open
        } else {
            0.0
        };
        let layout = self.layout;
        let vertical = layout.vertical;
        let count = if self.rows_settled {
            self.apps.len() as f32
        } else {
            // Motion::active ignores tiny deltas. Only skip exact full-size rows.
            let mut full = !rows_moving;
            let mut count = 0.;
            for row in &self.apps {
                let presence = row.presence.value(now).clamp(0., 1.);
                full &= presence == 1.;
                count += presence;
            }
            self.rows_settled = full;
            count
        };
        let channel_w = layout.channel_w(count);
        let stride = if vertical {
            channel_w
        } else {
            layout.app_row_h()
        };
        let total = count * stride;
        // The device is never inside the scrolling viewport. On the last
        // screen the final session aligns exactly with the viewport edge.
        let list_h = (height - layout.fixed_h() - switcher_h).max(0.);
        let view = if vertical {
            total.min(layout.strip_w() - channel_w)
        } else {
            (list_h - 2. * LIST_PAD).max(0.)
        };
        let max = (total - view).max(0.);
        if self.scroll.to > max && !self.card_h.active(now) && !rows_moving {
            self.scroll.retarget(max, now);
        }
        let scroll = self.scroll.value(now).clamp(0., max);
        let mut list = div()
            .id("popup-apps")
            .relative()
            .flex_shrink_0()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(move |this, e: &ScrollWheelEvent, _, cx| {
                this.scroll_apps(e, stride, max, cx)
            }))
            .opacity(self.list_fade.value(now).clamp(0., 1.));
        list = if vertical {
            list.w(px(view)).h(px(layout.channel_h() + 2. * STRIP_PAD))
        } else {
            list.w_full().h(px(view))
        };
        let mut offset = -scroll;
        for row in &self.apps {
            if offset >= view {
                break;
            }
            let presence = if self.rows_settled {
                1.
            } else {
                row.presence.value(now).clamp(0., 1.)
            };
            let pos = offset;
            offset += stride * presence;
            if offset <= 0. || presence == 0. {
                continue;
            }
            let slot = div()
                .absolute()
                .overflow_hidden()
                .opacity(presence * presence);
            let slot = if vertical {
                slot.left(px(pos))
                    .top(px(STRIP_PAD))
                    .w(px(channel_w * presence))
                    .h(px(layout.channel_h()))
            } else {
                slot.left_0().top(px(pos)).w_full().h(px(stride * presence))
            };
            list = list.child(slot.child(self.app_row(&mut images, row, &colors, window, cx)));
        }
        if max > 0.5 && view > 24. {
            list = list.child(self.scrollbar(view, total, scroll, &colors, cx));
        }

        let mut card = div()
            .id("popup-card")
            .w(px(CARD_W))
            .h(px(height))
            .absolute()
            .left(px(GUTTER))
            .top(px(card_y))
            .opacity(t)
            .rounded(px(RADIUS))
            .shadow(vec![BoxShadow {
                color: colors.shadow.into(),
                offset: point(px(0.), px(8.)),
                blur_radius: px(16.),
                spread_radius: px(0.),
                inset: false,
            }])
            .font_family("Segoe UI Variable Text");
        card = match &mica {
            Some(wallpaper) => card
                .child(
                    images
                        .img(wallpaper)
                        .absolute()
                        .left_0()
                        .top_0()
                        .size_full()
                        .rounded(px(RADIUS))
                        .object_fit(ObjectFit::Fill),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .size_full()
                        .rounded(px(RADIUS))
                        .bg(colors.mica_tint),
                ),
            None if glass => card.bg(colors.glass_tint),
            None => card.bg(colors.surface),
        };
        let mut content = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col();
        if !layout.mini {
            content = content.child(
                div()
                    .w_full()
                    .h(px(layout.title_h()))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .pl(px(20.))
                    .bg(colors.band)
                    .rounded_t(px(RADIUS))
                    .border_b_1()
                    .border_color(colors.divider)
                    .text_size(px(16.))
                    .font_weight(FontWeight(600.))
                    .text_color(colors.text)
                    .child("Volume mixer"),
            );
        }

        let device = self.device_row(&colors, window, cx);
        let bottom = vertical || layout.device_at_bottom;
        let mut output = div()
            .w_full()
            .flex()
            .flex_col()
            .relative()
            .flex_shrink_0()
            .bg(colors.band)
            .when(bottom, |d| d.rounded_b(px(RADIUS)))
            .when(!bottom && layout.mini, |d| d.rounded_t(px(RADIUS)));
        if layout.header {
            output = output.child(self.header(switcher_open, &colors, window, cx));
            if switcher_open > 0. {
                output = output.child(self.switcher(switcher_open, &colors, window, cx));
            }
        }

        let apps = if vertical {
            let pinned = div().w(px(channel_w)).flex_shrink_0().child(device);
            let strip = div()
                .w_full()
                .h(px(layout.channel_h() + 2. * STRIP_PAD))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center();
            if layout.device_at_bottom {
                strip.child(list).child(pinned)
            } else {
                strip.child(pinned).child(list)
            }
        } else {
            output = output.child(device);
            div()
                .w_full()
                .h(px(list_h))
                .flex_shrink_0()
                .flex()
                .items_center()
                .child(list)
        };

        if !vertical || layout.header {
            output = output.child(
                div()
                    .absolute()
                    .left_0()
                    .w_full()
                    .h(px(1.))
                    .bg(colors.divider)
                    .when(bottom, |d| d.top_0())
                    .when(!bottom, |d| d.bottom_0()),
            );
        }
        content = if bottom {
            content.child(apps).child(output)
        } else {
            content.child(output).child(apps)
        };
        // Hairline drawn over the background, not around it: a real border
        // would leave the wallpaper inset by a pixel with seams at the corners.
        let card = card.child(content).child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .size_full()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(colors.border),
        );

        self.images.update(images, Some(window), cx);
        div()
            .id("popup-root")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if let Some(drag) = view.scroll_drag {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let next = drag.position(view.scroll_pointer(event.position));
                        view.scroll = Motion::new(next, SCROLL_MS);
                        cx.notify();
                    } else {
                        view.scroll_drag = None;
                    }
                } else if let Some(target) = view.dragging.clone() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        view.set_from_pointer(&target, event.position, cx);
                    } else {
                        view.dragging = None;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.dragging = None;
                    view.scroll_drag = None;
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if view.switcher_open => view.set_switcher(false, cx),
                    "escape" => view.close(cx),
                    "up" | "right" => {
                        view.local_percent = None;
                        crate::request_popup_step(1);
                    }
                    "down" | "left" => {
                        view.local_percent = None;
                        crate::request_popup_step(-1);
                    }
                    "space" | "m" => crate::request_popup_mute(),
                    _ => {}
                }
            }))
            .child(card)
    }
}

#[cfg(test)]
mod mixer_tests {
    use super::*;
    fn layout(mini: bool, vertical: bool) -> Layout {
        Layout {
            mini,
            vertical,
            header: true,
            device_at_bottom: true,
        }
    }

    #[test]
    fn fading_rows_keep_their_slots_when_live_apps_reorder_or_disappear() {
        let live = vec!['e', 'b', 'f'];
        let leaving = [(0, 'a'), (2, 'c'), (3, 'd')];
        assert_eq!(
            merge_leaving_rows(live, leaving.len(), leaving.into_iter()),
            ['a', 'e', 'c', 'd', 'b', 'f']
        );

        let all = ['a', 'b', 'c'];
        assert_eq!(
            merge_leaving_rows(Vec::new(), all.len(), all.into_iter().enumerate()),
            all
        );
        assert_eq!(
            merge_leaving_rows(vec!['c', 'a'], 1, std::iter::once((1, 'b'))),
            ['c', 'b', 'a']
        );
    }

    #[test]
    fn meter_is_one_fill_on_both_axes() {
        let accent = rgb(0xff953d);
        for vertical in [false, true] {
            let length = layout(false, vertical).slider_len() - 2. * INSET;
            let fill = |peaks, muted| meter_fill(accent, peaks, length, vertical, muted);
            assert!(fill([0.; 2], false).is_none());
            assert!(fill([1.; 2], true).is_none());
            assert!(meter_fill(accent, [1.; 2], 0., vertical, false).is_none());
            assert_eq!(fill([0., 0.7], false), fill([0.7, 0.], false));
            for peak in [0.25, 0.5, 1.] {
                let (span, bg) = fill([peak, 0.], false).unwrap();
                assert_eq!(span, length * peak);
                assert_eq!(
                    bg,
                    gpui::linear_gradient(
                        if vertical { 0. } else { 90. },
                        gpui::linear_color_stop(Rgba { a: 0.5, ..accent }, 0.),
                        gpui::linear_color_stop(accent, peak),
                    )
                );
            }
        }
    }

    #[test]
    fn both_axes_clamp_and_round_trip() {
        for layout in [
            layout(false, false),
            layout(true, false),
            layout(false, true),
            layout(true, true),
        ] {
            let span = layout.slider_len();
            let vertical = layout.vertical;
            for pct in 0..=100 {
                let at = INSET + (span - 2. * INSET) * f32::from(pct) / 100.;
                assert_eq!(
                    slider_percent(if vertical { span - at } else { at }, span, vertical),
                    pct
                );
            }
            assert_eq!(
                slider_percent(-40., span, vertical),
                if vertical { 100 } else { 0 }
            );
            assert_eq!(
                slider_percent(span + 40., span, vertical),
                if vertical { 0 } else { 100 }
            );
        }
    }
    #[test]
    fn vertical_output_stays_visible_without_a_pager() {
        for mini in [false, true] {
            let l = layout(mini, true);
            let h = l.card_height(0, 0., 800.);
            let visible = if mini { 11 } else { 4 };
            assert_eq!(l.card_height(visible, 0., 800.), h);
            assert_eq!(l.card_height(30, 90., 800.), h + 90.);
            assert_eq!(
                l.channel_w(visible as f32) * (visible + 1) as f32,
                l.strip_w()
            );
            assert!(l.channel_w(30.) >= l.button());
        }
    }

    #[test]
    fn horizontal_channels_fit_and_overflow_in_whole_rows() {
        for mini in [false, true] {
            let l = layout(mini, false);
            assert_eq!(
                l.button() + l.slider_len() + NUMBER_W + 2. * (GAP + PAD_X),
                CARD_W
            );
            assert_eq!(l.card_height(0, 0., 800.), l.fixed_h());
            let h = l.card_height(11, 0., 800.);
            assert_eq!(h, l.fixed_h() + 2. * LIST_PAD + 11. * l.app_row_h());
            assert_eq!(l.card_height(50, 0., h + 1.), h);
            assert_eq!(l.card_height(50, l.app_row_h(), h), h);
        }
    }

    #[test]
    fn scroll_drag_is_continuous_and_clamped() {
        let drag = ScrollDrag {
            start: 10.,
            offset: 20.,
            max: 400.,
            travel: 200.,
        };
        assert_eq!(drag.position(10.), 20.);
        assert_eq!(drag.position(11.), 22.);
        assert_eq!(drag.position(-20.), 0.);
        assert_eq!(drag.position(500.), 400.);
    }

    #[test]
    fn wheel_and_shift_wheel_use_the_same_channel_spacing() {
        for stride in [28., 29., 56., 68.] {
            for delta in [point(3., 0.), point(0., 3.)] {
                assert_eq!(list_delta(ScrollDelta::Lines(delta), stride), stride);
            }
            assert_eq!(
                list_delta(ScrollDelta::Pixels(point(px(0.1), px(-2.5))), stride),
                -2.5
            );
        }
    }

    #[test]
    fn old_configs_keep_orientation_and_output_placement_and_start_in_fluent() {
        use crate::{VolumePopupConfig, VolumePopupLayout, VolumePopupStyle};
        for old in ["Compact", "Labeled", "Vertical"] {
            let mut config: VolumePopupConfig = serde_json::from_value(serde_json::json!({
                "layout": old, "device_header": false, "device_at_bottom": false
            }))
            .unwrap();
            assert_eq!(config.style, VolumePopupStyle::Fluent);
            assert_eq!(
                config.layout == VolumePopupLayout::Vertical,
                old == "Vertical"
            );
            assert!(!config.device_header && !config.device_at_bottom);
            config.style = VolumePopupStyle::Mini;
            assert_eq!(
                serde_json::from_value::<VolumePopupConfig>(serde_json::to_value(&config).unwrap())
                    .unwrap(),
                config
            );
        }
        let default: VolumePopupConfig = serde_json::from_str("{}").unwrap();
        assert!(default.device_at_bottom && default.device_header);
        assert_eq!(default.style, VolumePopupStyle::Fluent);
        assert_eq!(default.layout, VolumePopupLayout::Horizontal);
    }
}
