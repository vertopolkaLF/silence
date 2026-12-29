//! Event-driven state for the open settings window.
//!
//! Window messages arrive on the settings window procedure
//! (`settings_window_proc`) and are forwarded here:
//! - `WM_AUDIO_MUTE_STATE_CHANGED` / `WM_AUDIO_ENDPOINT_CHANGED` from the same
//!   COM audio callbacks the tray uses, registered for this window;
//! - `WM_DEVICE_PROPERTIES_CHANGED` / `WM_OUTPUT_VOLUME_CHANGED` for device levels;
//! - `WM_CONFIG_CHANGED` posted by the tray after it saves `config.json`;
//! - `WM_DISPLAYCHANGE` for the overlay display list.
//!
//! Microphone users, visible peak meters and the dual-output worker's health
//! are polled while the corresponding UI is open.
use super::SettingsApp;
use gpui::{Context, Task, Window};
use once_cell::sync::Lazy;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiveEvent {
    MuteChanged,
    DevicePropertiesChanged,
    EndpointsChanged,
    ConfigChanged,
    DisplaysChanged,
    OpenDevices,
    OpenAbout,
}

static EVENTS: Lazy<(flume::Sender<LiveEvent>, flume::Receiver<LiveEvent>)> =
    Lazy::new(flume::unbounded);

/// Called from the settings window procedure on the UI thread.
pub(crate) fn push(event: LiveEvent) {
    let _ = EVENTS.0.send(event);
}

/// A key press captured by the window procedure while a shortcut is being
/// recorded (`SETTINGS_HOTKEY_RECORDING`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RawKey {
    pub vk: u32,
    pub extended: bool,
    pub down: bool,
}

static KEYS: Lazy<(flume::Sender<RawKey>, flume::Receiver<RawKey>)> = Lazy::new(flume::unbounded);

pub(crate) fn push_key(key: RawKey) {
    let _ = KEYS.0.send(key);
}

/// Receiver for recorded keys; the hotkey editor drains it while recording.
pub(crate) fn keys() -> flume::Receiver<RawKey> {
    KEYS.1.clone()
}

/// Shared Tokio runtime for network work (update checks and downloads).
pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: Lazy<tokio::runtime::Runtime> = Lazy::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("start settings runtime")
    });
    &RUNTIME
}

pub(super) fn start(window: &mut Window, cx: &mut Context<SettingsApp>) -> [Task<()>; 4] {
    let hwnd = raw_window_handle::HasWindowHandle::window_handle(window)
        .ok()
        .and_then(|handle| match handle.as_raw() {
            raw_window_handle::RawWindowHandle::Win32(raw) => Some(raw.hwnd.get()),
            _ => None,
        });
    let receiver = EVENTS.1.clone();
    let events = cx.spawn(async move |this, cx| {
        if let Some(hwnd) = hwnd {
            // Defer COM audio callback registration until after the first frame is presented.
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
            crate::register_settings_audio_notifications(hwnd);
            push(LiveEvent::DevicePropertiesChanged);
        }
        while let Ok(first) = receiver.recv_async().await {
            // Coalesce a burst (e.g. several endpoint callbacks) into one refresh.
            let mut events = vec![first];
            events.extend(receiver.try_iter());
            let alive = this.update(cx, |app, cx| {
                if events.contains(&LiveEvent::OpenAbout) {
                    app.nav.select(super::shell::nav::SettingsTab::About);
                    cx.notify();
                }
                if events.contains(&LiveEvent::OpenDevices) {
                    app.nav.select(super::shell::nav::SettingsTab::Devices);
                    app.refresh_devices(cx);
                    cx.notify();
                }
                if events.contains(&LiveEvent::EndpointsChanged) {
                    crate::audio_devices::reset_capture_meter_streams();
                    crate::rebind_settings_audio_notifications();
                    crate::watch_settings_device_properties(None);
                    crate::watch_settings_device_properties(
                        app.sections
                            .devices
                            .open_properties()
                            .map(|open| open.id.as_str()),
                    );
                    app.refresh_devices(cx);
                    super::sections::volume::dual::devices_changed(app, cx);
                }
                if events.iter().any(|event| {
                    matches!(event, LiveEvent::MuteChanged | LiveEvent::EndpointsChanged)
                }) {
                    let muted = super::snapshot_mute(&app.snapshot.config);
                    if muted != app.snapshot.muted {
                        app.snapshot.muted = muted;
                        cx.notify();
                    }
                }
                if events.iter().any(|event| {
                    matches!(
                        event,
                        LiveEvent::DevicePropertiesChanged | LiveEvent::EndpointsChanged
                    )
                }) {
                    let master = crate::read_bound_render_state().ok().map(|s| {
                        if s.muted { 0 } else { (s.level * 100.).round() as u8 }
                    });
                    let changed = app.sections.volume.dual.master != master;
                    app.sections.volume.dual.master = master;
                    if app.sections.devices.refresh_open_properties()
                        || (changed && app.nav.displayed_tab == super::shell::nav::SettingsTab::DualOutput)
                    {
                        cx.notify();
                    }
                }
                if events.contains(&LiveEvent::ConfigChanged) && !app.has_pending_config_save() {
                    app.reload_config(cx);
                }
                if events.contains(&LiveEvent::DisplaysChanged) {
                    let displays = crate::overlay_displays();
                    if displays != app.snapshot.overlay_displays {
                        app.snapshot.overlay_displays = displays;
                        cx.notify();
                    }
                }
            });
            if alive.is_err() {
                break;
            }
        }
    });
    let mic_apps = cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(crate::MIC_IN_USE_REFRESH_MS))
                .await;
            let alive = this.update(cx, |app, cx| {
                crate::prune_finished_audio();
                let apps = crate::current_mic_using_apps();
                if apps != app.snapshot.mic_using_apps {
                    app.snapshot.mic_using_apps = apps;
                    cx.notify();
                }
                if matches!(app.open_select.as_deref(), Some("duck-source" | "duck-target"))
                    || app.sections.hotkeys.is_modal_open()
                    || app.sections.overlay.is_editor_open()
                {
                    app.refresh_audio_apps(cx);
                }
            });
            if alive.is_err() {
                break;
            }
        }
    });
    let peak_meters = cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let active_ids: Option<(Vec<String>, Vec<String>)> = this
                .read_with(cx, |app, _| {
                    if app.nav.displayed_tab != super::shell::nav::SettingsTab::Devices {
                        return None;
                    }
                    Some(app.sections.devices.metered_device_ids(&app.snapshot))
                })
                .ok()
                .flatten();
            let Some((ids, input_ids)) = active_ids else {
                crate::audio_devices::sync_capture_meter_streams(&[]);
                continue;
            };
            crate::audio_devices::sync_capture_meter_streams(&input_ids);
            if ids.is_empty() {
                continue;
            }
            let sampled = cx
                .background_executor()
                .spawn(async move { crate::audio_devices::sample_peak_levels(&ids) })
                .await;
            let alive = this.update(cx, |app, cx| {
                if app.sections.devices.update_peaks(sampled) {
                    cx.notify();
                }
            });
            if alive.is_err() {
                crate::audio_devices::sync_capture_meter_streams(&[]);
                break;
            }
        }
    });
    let dual_output = super::sections::volume::dual::watch(cx);
    [events, mic_apps, peak_meters, dual_output]
}
