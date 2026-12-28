//! Shared monitor geometry for the two overlay windows. A single animation
//! frame may query the scale, position, slide distance and backdrop separately.
use std::{
    mem::size_of,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{BOOL, HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MonitorFromPoint,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::GetCursorPos,
    },
};

#[derive(Clone, Copy, Default)]
pub(crate) struct MonitorRect {
    pub rect: RECT,
    handle: isize,
    number: usize,
    primary: bool,
    dpi: Option<u32>,
}

impl MonitorRect {
    pub fn scale(&self, hwnd: HWND) -> f64 {
        let dpi = self.dpi.unwrap_or_else(|| unsafe { GetDpiForWindow(hwnd) });
        f64::from(dpi.max(96)) / 96.0
    }

    pub fn display_id(&self) -> String {
        if self.primary {
            crate::OVERLAY_DISPLAY_PRIMARY.to_owned()
        } else {
            format!("Monitor{}", self.number)
        }
    }
}

static MONITORS: Mutex<Option<(Instant, Arc<[MonitorRect]>)>> = Mutex::new(None);
const MONITORS_TTL: Duration = Duration::from_secs(2);

pub(crate) fn forget_monitors() {
    *MONITORS.lock().unwrap() = None;
}

pub(crate) fn monitor_rects() -> Arc<[MonitorRect]> {
    if let Some((at, monitors)) = MONITORS.lock().unwrap().as_ref()
        && at.elapsed() < MONITORS_TTL
    {
        return monitors.clone();
    }
    let mut monitors = Vec::<MonitorRect>::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(collect_monitor_rect),
            LPARAM(&raw mut monitors as isize),
        );
    }
    let monitors: Arc<[MonitorRect]> = monitors.into();
    *MONITORS.lock().unwrap() = Some((Instant::now(), monitors.clone()));
    monitors
}

pub(crate) fn selected_monitor(display: &str) -> MonitorRect {
    select(&monitor_rects(), display)
}

fn select(monitors: &[MonitorRect], display: &str) -> MonitorRect {
    display
        .strip_prefix("Monitor")
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| monitors.get(index))
        .or_else(|| monitors.iter().find(|monitor| monitor.primary))
        .or_else(|| monitors.first())
        .copied()
        .unwrap_or_default()
}

pub(crate) fn monitor_under_cursor() -> String {
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let handle = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    monitor_rects()
        .iter()
        .find(|monitor| monitor.handle == handle.0 as isize)
        .map(MonitorRect::display_id)
        .unwrap_or_else(|| crate::OVERLAY_DISPLAY_PRIMARY.to_owned())
}

unsafe extern "system" fn collect_monitor_rect(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorRect>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let (mut x, mut y) = (96, 96);
        let dpi = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }
            .ok()
            .map(|()| x.max(y));
        monitors.push(MonitorRect {
            handle: monitor.0 as isize,
            number: monitors.len() + 1,
            rect: info.rcMonitor,
            primary: (info.dwFlags & 1) != 0,
            dpi,
        });
    }
    true.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_target_falls_back_to_primary_after_disconnect() {
        let monitors = [
            MonitorRect {
                number: 1,
                dpi: Some(120),
                ..Default::default()
            },
            MonitorRect {
                number: 2,
                primary: true,
                dpi: Some(144),
                ..Default::default()
            },
        ];
        assert_eq!(select(&monitors, "Monitor1").scale(HWND::default()), 1.25);
        for target in ["Primary", "", "Monitor0", "Monitor3", "Monitor2"] {
            let monitor = select(&monitors, target);
            assert_eq!(monitor.scale(HWND::default()), 1.5);
            assert_eq!(monitor.display_id(), "Primary");
        }
        assert_eq!(select(&monitors[..1], "Monitor2").display_id(), "Monitor1");
        assert_eq!(select(&[], "Monitor1").number, 0);
    }
}
