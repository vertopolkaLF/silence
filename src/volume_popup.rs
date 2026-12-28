//! Volume slider popup that opens above the volume tray icon.
//!
//! It is a second window on the volume OSD's GPUI thread. The tray thread
//! asks for it through [`volume_popup_show`] and keeps it current with
//! [`volume_popup_update`]; the popup asks the tray thread to change the
//! volume by posting window messages, so all Core Audio writes stay on the
//! tray thread.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use once_cell::sync::Lazy;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::*,
    },
};

/// Card width in logical pixels, without the shadow gutter. The height
/// depends on how many apps are playing (see the GPUI view).
pub(crate) const CARD_W: f32 = 360.0;
/// Shadow margin, reduced to TASKBAR_GAP on the edge facing the tray.
pub(crate) const GUTTER: f32 = 36.0;
/// Space between the card and the taskbar.
pub(crate) const TASKBAR_GAP: f32 = 6.0;

#[derive(Clone, Debug, PartialEq)]
pub struct VolumePopupState {
    /// Default output's endpoint id; a change means the device switched.
    pub device_id: String,
    pub percent: u8,
    pub muted: bool,
    pub device_name: String,
}

pub(crate) enum PopupCommand {
    Show {
        request: ShowRequest,
        anchor: RECT,
        state: VolumePopupState,
    },
    Update(u64, VolumePopupState),
    Close(u64),
}

// The tray owns the requested generation. The renderer claims it only when
// it actually consumes Show, so teardown cannot cancel a queued successor.
#[derive(Default)]
struct Lifecycle {
    next: u64,
    requested: Option<u64>,
    claimed: Option<u64>,
}

impl Lifecycle {
    fn show(&mut self) -> u64 {
        self.next += 1;
        self.requested = Some(self.next);
        self.next
    }

    fn claim(&mut self, id: u64) -> bool {
        if self.requested != Some(id) {
            return false;
        }
        self.claimed = Some(id);
        true
    }

    fn close(&mut self, id: u64) -> bool {
        if self.requested != Some(id) {
            return false;
        }
        self.requested = None;
        true
    }

    fn stop(&mut self) -> bool {
        self.claimed.take().is_some_and(|id| self.close(id))
    }
}

static LIFE: Lazy<Mutex<Lifecycle>> = Lazy::new(|| Mutex::new(Lifecycle::default()));

pub(crate) struct ShowRequest(u64);

impl ShowRequest {
    pub(crate) fn is_current(&self) -> bool {
        current(self.0)
    }

    pub(crate) fn claim(self) -> Option<u64> {
        let claimed = LIFE.lock().unwrap().claim(self.0);
        claimed.then_some(self.0)
    }
}

impl Drop for ShowRequest {
    fn drop(&mut self) {
        // Failed send or renderer startup. The runtime may hold its mailbox
        // lock while dropping commands, so never call back into it here.
        let mut life = LIFE.lock().unwrap();
        if life.claimed != Some(self.0) {
            life.close(self.0);
        }
    }
}

pub(crate) fn renderer_stopped() {
    if LIFE.lock().unwrap().stop() {
        crate::gpui_overlay::runtime::check_idle();
    }
}

pub(crate) fn current(id: u64) -> bool {
    LIFE.lock().unwrap().requested == Some(id)
}

pub(crate) fn finish(id: u64, deactivated: bool) {
    if LIFE.lock().unwrap().close(id) {
        if deactivated {
            CLOSED_AT_MS.store(now_ms(), Ordering::Release);
        }
        crate::gpui_overlay::runtime::check_idle();
    }
}

static CLOSED_AT_MS: AtomicU64 = AtomicU64::new(0);
static CLOSED_BY_PRESS: AtomicBool = AtomicBool::new(false);
static ORIGINAL_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static ANCHOR: Lazy<Mutex<(RECT, Option<RECT>)>> =
    Lazy::new(|| Mutex::new((RECT::default(), None)));

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

pub fn volume_popup_open() -> bool {
    LIFE.lock().unwrap().requested.is_some()
}

/// Pressing the tray icon while the popup is open deactivates (and closes)
/// the popup before the click arrives. Call this on button down: it notes
/// whether this press is the one that closed it, so the click that follows
/// does not reopen it. Tied to the press, not to a time window, so the very
/// next click opens the popup again.
pub fn volume_popup_note_press() {
    // The popup's thread may or may not have seen the deactivation yet.
    let recent = now_ms().saturating_sub(CLOSED_AT_MS.swap(0, Ordering::AcqRel)) < 150;
    let closed = volume_popup_open() || recent;
    CLOSED_BY_PRESS.store(closed, Ordering::Release);
}

/// Whether the current press already closed the popup. Reads once.
pub fn volume_popup_just_closed() -> bool {
    CLOSED_AT_MS.store(0, Ordering::Release);
    CLOSED_BY_PRESS.swap(false, Ordering::AcqRel)
}

pub fn volume_popup_show(anchor: RECT, state: VolumePopupState) {
    // Auto-hide can leave rcWork equal to the whole monitor. Sample the
    // revealed taskbar before opening the popup takes focus away from it.
    let mut bar = RECT::default();
    let tray = unsafe {
        FindWindowW(windows::core::w!("Shell_TrayWnd"), windows::core::PCWSTR::null())
            .and_then(|hwnd| GetWindowRect(hwnd, &mut bar))
            .ok()
            .map(|_| bar)
    };
    *ANCHOR.lock().unwrap() = (anchor, tray);
    let request = ShowRequest(LIFE.lock().unwrap().show());
    crate::volume_osd::send_popup(PopupCommand::Show { request, anchor, state });
}

pub fn volume_popup_update(state: VolumePopupState) {
    let requested = LIFE.lock().unwrap().requested;
    if let Some(id) = requested {
        crate::volume_osd::send_popup(PopupCommand::Update(id, state));
    }
}

pub fn volume_popup_close() {
    let requested = LIFE.lock().unwrap().requested;
    if let Some(id) = requested {
        request_close(id);
    }
}

pub(crate) fn request_close(id: u64) {
    if LIFE.lock().unwrap().close(id) {
        crate::volume_osd::send_popup(PopupCommand::Close(id));
        crate::gpui_overlay::runtime::check_idle();
    }
}

pub(crate) fn owns_window(hwnd: HWND) -> bool {
    unsafe {
        IsWindow(hwnd).as_bool()
            && GetWindowLongPtrW(hwnd, GWLP_WNDPROC) as isize == popup_wnd_proc as *const () as isize
    }
}

/// Strip the frame, keep it out of the taskbar and the alt-tab list, and
/// subclass it so the client area covers the whole window.
pub(crate) fn attach(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let decorations =
            (WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX).0;
        SetWindowLongW(
            hwnd,
            GWL_STYLE,
            (style & !(decorations as i32)) | WS_POPUP.0 as i32,
        );
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            ex_style | (WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0 as i32,
        );
        crate::volume_osd::apply_frame(hwnd);
        let previous = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, popup_wnd_proc as *const () as _);
        ORIGINAL_WNDPROC.store(previous as isize, Ordering::Release);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// The anchor the popup was last opened from.
pub(crate) fn last_anchor() -> RECT {
    ANCHOR.lock().unwrap().0
}

fn popup_work_area(info: &MONITORINFO) -> RECT {
    let Some(bar) = ANCHOR.lock().unwrap().1 else {
        return info.rcWork;
    };
    exclude_tray(info.rcWork, info.rcMonitor, bar)
}

fn exclude_tray(mut work: RECT, screen: RECT, bar: RECT) -> RECT {
    // Only reserve a strip on the monitor whose edge the taskbar spans.
    if bar.left <= screen.left && bar.right >= screen.right {
        if bar.top <= screen.top && bar.bottom < screen.bottom {
            work.top = work.top.max(bar.bottom);
        } else if bar.bottom >= screen.bottom && bar.top > screen.top {
            work.bottom = work.bottom.min(bar.top);
        }
    } else if bar.top <= screen.top && bar.bottom >= screen.bottom {
        if bar.left <= screen.left && bar.right < screen.right {
            work.left = work.left.max(bar.right);
        } else if bar.right >= screen.right && bar.left > screen.left {
            work.right = work.right.min(bar.left);
        }
    }
    work
}

/// Where the card sits inside the (always full-height) window: against the
/// taskbar edge the icon lives on.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum CardAlign {
    Start,
    Center,
    End,
}

pub(crate) fn card_align(anchor: RECT) -> CardAlign {
    let monitor = unsafe { MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    alignment(anchor, popup_work_area(&info))
}

fn alignment(anchor: RECT, work: RECT) -> CardAlign {
    if anchor.top >= work.bottom - 1 {
        CardAlign::End
    } else if anchor.bottom <= work.top + 1 {
        CardAlign::Start
    } else {
        CardAlign::Center
    }
}

/// Window-relative top of a card `card_h` tall in a window sized for
/// `window_card_h` (logical pixels).
pub(crate) fn card_top(align: CardAlign, window_card_h: f32, card_h: f32) -> f32 {
    match align {
        CardAlign::Start => TASKBAR_GAP,
        CardAlign::Center => GUTTER + (window_card_h - card_h) / 2.0,
        CardAlign::End => GUTTER + window_card_h - card_h,
    }
}

pub(crate) fn window_height(align: CardAlign, card_h: f32) -> f32 {
    card_h + GUTTER + if align == CardAlign::Center { GUTTER } else { TASKBAR_GAP }
}

/// Limits the window's visible and clickable area to the card plus its
/// shadow gutter (`top..bottom`, logical, window-relative), so the empty
/// part of the tall window neither shows nor eats clicks. Changing the
/// region never resizes the swap chain, so it cannot flicker.
pub(crate) fn set_card_region(hwnd: HWND, align: CardAlign, top: f32, bottom: f32) {
    use windows::Win32::{
        Graphics::Gdi::{CreateRectRgn, SetWindowRgn},
        UI::HiDpi::GetDpiForWindow,
    };
    let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
    let width = ((CARD_W + GUTTER * 2.0) * scale).ceil() as i32;
    let top = ((top - GUTTER).max(0.0) * scale).floor() as i32;
    let bottom = if align == CardAlign::End {
        ((bottom + TASKBAR_GAP) * scale).round() as i32
    } else {
        ((bottom + GUTTER) * scale).ceil() as i32
    };
    unsafe {
        let region = CreateRectRgn(0, top, width, bottom);
        // The window owns the region from here on.
        let _ = SetWindowRgn(hwnd, region, true);
    }
}

/// Monitor rectangle and the card's own rectangle (physical pixels, screen
/// coordinates, without the shadow gutter) for a card `card_h` tall in a
/// window sized for `window_card_h`.
pub(crate) fn card_screen_rect(anchor: RECT, card_h: f32, window_card_h: f32) -> (RECT, RECT) {
    let (x, y, width, _) = placement(anchor, window_card_h);
    let monitor = unsafe { MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let scale = dpi_x.max(96) as f32 / 96.0;
    let gutter = (GUTTER * scale).round() as i32;
    let top = y + (card_top(card_align(anchor), window_card_h, card_h) * scale).round() as i32;
    (
        info.rcMonitor,
        RECT {
            left: x + gutter,
            top,
            right: x + width - gutter,
            bottom: top + (card_h * scale).round() as i32,
        },
    )
}

/// Window rectangle (physical pixels) for the popup next to `anchor`, on the
/// anchor's monitor, sitting on the taskbar edge the icon lives on.
pub(crate) fn placement(anchor: RECT, card_h: f32) -> (i32, i32, i32, i32) {
    let monitor = unsafe { MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    let work = popup_work_area(&info);
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let scale = dpi_x.max(96) as f32 / 96.0;
    popup_bounds(anchor, work, card_h, scale)
}

/// Even transparent parts of this topmost HWND take mouse input. Keep the
/// entire native rectangle inside rcWork, including during the opening slide.
fn popup_bounds(anchor: RECT, work: RECT, card_h: f32, scale: f32) -> (i32, i32, i32, i32) {
    let align = alignment(anchor, work);
    let width =
        (((CARD_W + GUTTER * 2.0) * scale).round() as i32).min((work.right - work.left).max(1));
    let height = ((window_height(align, card_h) * scale).round() as i32)
        .min((work.bottom - work.top).max(1));
    let center_x = (anchor.left + anchor.right) / 2;
    let x = (center_x - width / 2).clamp(work.left, (work.right - width).max(work.left));
    let last_y = (work.bottom - height).max(work.top);
    let y = match align {
        CardAlign::End => last_y,
        CardAlign::Start => work.top,
        CardAlign::Center => {
            ((anchor.top + anchor.bottom) / 2 - height / 2).clamp(work.top, last_y)
        }
    };
    (x, y, width, height)
}

pub(crate) fn max_card_height(anchor: RECT) -> f32 {
    let monitor = unsafe { MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
        return 240.0;
    }
    let mut dpi_x = 96;
    let mut dpi_y = 96;
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let scale = dpi_y.max(96) as f32 / 96.0;
    let work = popup_work_area(&info);
    let work_height = (work.bottom - work.top) as f32 / scale;
    (work_height - window_height(alignment(anchor, work), 0.) - TASKBAR_GAP).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_lifecycle_cancel_before_start() {
        let mut life = Lifecycle::default();
        let first = life.show();
        assert_eq!(life.requested, Some(first));
        assert!(life.close(first));
        assert!(!life.claim(first));
        assert_eq!(life.requested, None);
    }

    #[test]
    fn popup_lifecycle_restart_preserves_queued_show() {
        let mut life = Lifecycle::default();
        let first = life.show();
        assert!(life.claim(first));
        assert!(life.close(first));
        let next = life.show();
        assert!(!life.stop());
        assert!(!life.claim(first));
        assert!(!life.close(first));
        assert_eq!(life.requested, Some(next));
        assert!(life.claim(next));
        assert!(life.stop());
        assert_eq!(life.requested, None);
    }

    #[test]
    fn popup_lifecycle_failed_open_can_retry() {
        let mut life = Lifecycle::default();
        let first = life.show();
        assert!(life.claim(first));
        assert!(life.close(first));
        let retry = life.show();
        assert!(life.claim(retry));
        assert!(!life.close(first));
        assert_eq!(life.requested, Some(retry));
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn tray_is_outside_the_entire_popup_at_every_edge() {
        let screen = rect(-2560, 0, 0, 1440);
        for tray in [
            rect(-2560, 1392, 0, 1440),
            rect(-2560, 0, 0, 48),
            rect(-2560, 0, -2512, 1440),
            rect(-48, 0, 0, 1440),
        ] {
            // Auto-hide reports the entire monitor as available.
            let work = exclude_tray(screen, screen, tray);
            let anchor = rect(tray.right - 36, tray.bottom - 36, tray.right - 12, tray.bottom - 12);
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                for card_h in [76., 575., 1400.] {
                    let (x, y, w, h) = popup_bounds(anchor, work, card_h, scale);
                    assert!(x >= screen.left && x + w <= screen.right);
                    assert!(y >= screen.top && y + h <= screen.bottom);
                    assert!(x + w <= tray.left || x >= tray.right ||
                        y + h <= tray.top || y >= tray.bottom);
                }
            }
        }
    }

    #[test]
    fn resizing_preserves_the_card_gap_above_the_tray() {
        let work = rect(0, 0, 2560, 1392);
        let anchor = rect(2170, 1400, 2200, 1430);
        let (_, y, _, height) = popup_bounds(anchor, work, 1000., 1.25);
        assert_eq!(y + height, work.bottom);
        for h in [76., 575., 1000.] {
            let bottom = card_top(CardAlign::End, 1000., h) + h;
            assert_eq!(bottom + TASKBAR_GAP, window_height(CardAlign::End, 1000.));
        }
    }
}

/// Fallback anchor: a small square under the cursor.
pub fn cursor_anchor() -> RECT {
    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    RECT {
        left: point.x - 8,
        top: point.y - 8,
        right: point.x + 8,
        bottom: point.y + 8,
    }
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => LRESULT(0),
        WM_CLOSE => {
            let claimed = LIFE.lock().unwrap().claimed;
            if let Some(id) = claimed {
                request_close(id);
            }
            LRESULT(0)
        }
        _ => {
            let previous = ORIGINAL_WNDPROC.load(Ordering::Acquire);
            if previous == 0 {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            unsafe {
                CallWindowProcW(
                    Some(std::mem::transmute::<
                        isize,
                        unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
                    >(previous)),
                    hwnd,
                    msg,
                    wparam,
                    lparam,
                )
            }
        }
    }
}
