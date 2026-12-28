use std::{
    sync::{Condvar, LazyLock, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use gpui::FrameRequestSource;
use gpui_util::ResultExt;
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo},
    System::Performance::QueryPerformanceFrequency,
};

static QPC_TICKS_PER_SECOND: LazyLock<u64> = LazyLock::new(|| {
    let mut frequency = 0;
    // On systems that run Windows XP or later, the function will always succeed and
    // will thus never return zero.
    unsafe { QueryPerformanceFrequency(&mut frequency).unwrap() };
    frequency as u64
});

const VSYNC_INTERVAL_THRESHOLD: Duration = Duration::from_millis(1);
const DEFAULT_VSYNC_INTERVAL: Duration = Duration::from_micros(16_666); // ~60Hz

/// Silence: demand-driven frame requests. Upstream invalidates every window on
/// every vsync, waking the UI thread at the display refresh rate even when
/// nothing changed. GPUI core wakes the platform (`PlatformWindow::frame_waker`)
/// whenever a window becomes dirty or schedules a next-frame callback, so the
/// vsync thread only needs to run while some window has asked for a frame.
pub(crate) struct FrameDemand {
    pending: Mutex<bool>,
    changed: Condvar,
}

impl FrameDemand {
    pub(crate) fn new() -> Self {
        Self {
            pending: Mutex::new(false),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn request(&self) {
        *self.pending.lock().unwrap() = true;
        self.changed.notify_all();
    }

    /// Waits up to `timeout` for a request and consumes it.
    pub(crate) fn take(&self, timeout: Duration) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if !*pending {
            pending = self.changed.wait_timeout(pending, timeout).unwrap().0;
        }
        std::mem::take(&mut *pending)
    }
}

pub(crate) struct VSyncProvider {
    interval: Duration,
    f: Box<dyn Fn() -> bool>,
}

impl VSyncProvider {
    pub(crate) fn new() -> Self {
        let interval = get_dwm_interval()
            .context("Failed to get DWM interval")
            .log_err()
            .unwrap_or(DEFAULT_VSYNC_INTERVAL);
        let f = Box::new(|| unsafe { DwmFlush().is_ok() });
        Self { interval, f }
    }

    pub(crate) fn wait_for_vsync(&self) -> FrameRequestSource {
        let vsync_start = Instant::now();
        let wait_succeeded = (self.f)();
        let elapsed = vsync_start.elapsed();
        // DwmFlush and DCompositionWaitForCompositorClock returns very early
        // instead of waiting until vblank when the monitor goes to sleep or is
        // unplugged (nothing to present due to desktop occlusion). We use 1ms as
        // a threshold for the duration of the wait functions and fallback to
        // Sleep() if it returns before that. This could happen during normal
        // operation for the first call after the vsync thread becomes non-idle,
        // but it shouldn't happen often.
        if !wait_succeeded || elapsed < VSYNC_INTERVAL_THRESHOLD {
            log::trace!("VSyncProvider::wait_for_vsync() took less time than expected");
            std::thread::sleep(self.interval);
            FrameRequestSource::LocalSchedule
        } else {
            FrameRequestSource::NativeCallback
        }
    }
}

fn get_dwm_interval() -> Result<Duration> {
    let mut timing_info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing_info) }?;
    let interval = retrieve_duration(timing_info.qpcRefreshPeriod, *QPC_TICKS_PER_SECOND);
    // Check for interval values that are impossibly low. A 29 microsecond
    // interval was seen (from a qpcRefreshPeriod of 60).
    if interval < VSYNC_INTERVAL_THRESHOLD {
        let fallback = retrieve_duration(
            timing_info.rateRefresh.uiDenominator as u64,
            timing_info.rateRefresh.uiNumerator as u64,
        );
        Ok(if fallback < VSYNC_INTERVAL_THRESHOLD {
            DEFAULT_VSYNC_INTERVAL
        } else {
            fallback
        })
    } else {
        Ok(interval)
    }
}

#[inline]
fn retrieve_duration(counts: u64, ticks_per_second: u64) -> Duration {
    // rateRefresh can be 60/1, well below one tick per microsecond.
    // Compute the ratio before conversion, including fractional refresh rates.
    Duration::try_from_secs_f64(counts as f64 / ticks_per_second as f64)
        .unwrap_or(DEFAULT_VSYNC_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_frequency_and_missing_refresh_rates_are_safe() {
        assert_eq!(retrieve_duration(1, 60).as_micros(), 16_666);
        assert_eq!(retrieve_duration(1001, 60_000).as_micros(), 16_683);
        assert_eq!(retrieve_duration(100_000, 10_000_000), Duration::from_millis(10));
        assert_eq!(retrieve_duration(0, 0), DEFAULT_VSYNC_INTERVAL);
    }

    #[test]
    fn successful_compositor_wait_reports_native_callback() {
        let provider = VSyncProvider {
            interval: Duration::ZERO,
            f: Box::new(|| {
                std::thread::sleep(VSYNC_INTERVAL_THRESHOLD * 2);
                true
            }),
        };

        assert_eq!(
            provider.wait_for_vsync(),
            FrameRequestSource::NativeCallback
        );
    }

    #[test]
    fn failed_compositor_wait_reports_local_schedule_even_after_threshold() {
        let provider = VSyncProvider {
            interval: Duration::ZERO,
            f: Box::new(|| {
                std::thread::sleep(VSYNC_INTERVAL_THRESHOLD * 2);
                false
            }),
        };

        assert_eq!(provider.wait_for_vsync(), FrameRequestSource::LocalSchedule);
    }
}
