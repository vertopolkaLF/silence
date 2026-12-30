//! Per-app audio sessions on output devices.
//!
//! `app_volumes` scopes sessions to one output endpoint (for the volume popup),
//! while taskbar per-app volume queries and steps sessions across all active
//! output endpoints. Sessions are grouped by app (exe path; System Sounds on
//! its own), the way the Windows mixer and EarTrumpet show them. Calls are
//! cheap enough to poll while open, and safe from any thread: each call joins
//! the COM apartment the thread already has, or the MTA.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use once_cell::sync::Lazy;
use windows::{
    Win32::{
        Foundation::{BOOL, HWND, LPARAM, S_OK},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, FillRect, SelectObject,
            },
        },
        Media::Audio::{
            AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, ERole,
            IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
            ISimpleAudioVolume, MMDeviceEnumerator, eCommunications, eConsole, eRender,
        },
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::{
            Shell::SHDefExtractIconW,
            WindowsAndMessaging::{
                DI_NORMAL, DestroyIcon, DrawIconEx, EnumWindows, FindWindowExW,
                GetForegroundWindow, GetWindowTextLengthW, GetWindowThreadProcessId, HICON,
                IsWindowVisible,
            },
        },
    },
    core::{HSTRING, Interface, PCWSTR, w},
};

pub mod ducking;
pub(crate) mod meters;

/// Key of the System Sounds row.
pub const SYSTEM_KEY: &str = "system";

#[derive(Clone, Debug, PartialEq)]
pub struct AppVolume {
    /// Stable per app: exe path, session instance, or System Sounds.
    pub key: String,
    pub endpoint_id: String,
    pub name: String,
    /// Exe the icon comes from; `None` for System Sounds or unknown apps.
    pub icon_path: Option<PathBuf>,
    pub percent: u8,
    pub muted: bool,
    pub system: bool,
}

struct Session {
    instance: Option<String>,
    key: String,
    endpoint_id: String,
    pid: u32,
    path: Option<PathBuf>,
    display_name: String,
    system: bool,
    active: bool,
    volume: ISimpleAudioVolume,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RenderDefaults {
    console: Option<String>,
    communications: Option<String>,
}

fn default_render_endpoint_id(enumerator: &IMMDeviceEnumerator, role: ERole) -> Option<String> {
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) }.ok()?;
    unsafe { crate::endpoint_device_id(&device) }.ok()
}

fn sessions_on_device(device: &IMMDevice, include_system: bool) -> (String, Vec<Session>) {
    let Ok(endpoint_id) = (unsafe { crate::endpoint_device_id(device) }) else {
        return (String::new(), Vec::new());
    };
    let Ok(manager) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
    else {
        return (String::new(), Vec::new());
    };
    let Ok(list) = (unsafe { manager.GetSessionEnumerator() }) else {
        return (String::new(), Vec::new());
    };
    let count = unsafe { list.GetCount() }.unwrap_or(0);
    let mut out = Vec::new();
    for index in 0..count {
        let Ok(control) = (unsafe { list.GetSession(index) }) else {
            continue;
        };
        let state = unsafe { control.GetState() }.ok();
        if state == Some(AudioSessionStateExpired) {
            continue;
        }
        let active = state == Some(AudioSessionStateActive);
        let Ok(control) = control.cast::<IAudioSessionControl2>() else {
            continue;
        };
        let system = unsafe { control.IsSystemSoundsSession() } == S_OK;
        if system && !include_system {
            continue;
        }
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
            continue;
        };
        let pid = unsafe { control.GetProcessId() }.unwrap_or(0);
        let display_name = unsafe { control.GetDisplayName() }
            .ok()
            .map(|name| unsafe {
                let text = name.to_string().unwrap_or_default();
                CoTaskMemFree(Some(name.0 as _));
                text
            })
            .filter(|name| !name.is_empty() && !name.starts_with('@'))
            .unwrap_or_default();
        let instance = unsafe { control.GetSessionInstanceIdentifier() }
            .ok()
            .map(|id| unsafe {
                let instance = id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id.0 as _));
                instance
            })
            .filter(|id| !id.is_empty());
        let path = if system {
            None
        } else {
            session_process_path(instance.as_deref(), pid)
        };
        let key = if system {
            SYSTEM_KEY.to_string()
        } else if let Some(path) = &path {
            path.to_string_lossy().to_lowercase()
        } else {
            let Some(instance) = &instance else { continue };
            format!("session:{instance}")
        };
        out.push(Session {
            instance,
            key,
            endpoint_id: endpoint_id.clone(),
            pid,
            path,
            display_name,
            system,
            active,
            volume,
        });
    }
    (endpoint_id, out)
}

fn render_device(endpoint_id: Option<&str>) -> windows::core::Result<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        match endpoint_id {
            Some(id) => {
                let id = HSTRING::from(id);
                enumerator.GetDevice(&id)
            }
            None => enumerator.GetDefaultAudioEndpoint(eRender, eConsole),
        }
    }
}

fn sessions(endpoint_id: Option<&str>) -> (String, Vec<Session>) {
    let Ok(device) = render_device(endpoint_id) else {
        return (String::new(), Vec::new());
    };
    sessions_on_device(&device, true)
}

fn all_render_sessions(include_system: bool) -> (RenderDefaults, Vec<Session>) {
    let Ok(enumerator) = (unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }) else {
        return (RenderDefaults::default(), Vec::new());
    };
    let defaults = RenderDefaults {
        console: default_render_endpoint_id(&enumerator, eConsole),
        communications: default_render_endpoint_id(&enumerator, eCommunications),
    };
    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) })
    else {
        return (defaults, Vec::new());
    };
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    let mut out = Vec::new();
    for index in 0..count {
        let Ok(device) = (unsafe { collection.Item(index) }) else {
            continue;
        };
        out.extend(sessions_on_device(&device, include_system).1);
    }
    (defaults, out)
}

fn session_app_name(session: &Session) -> String {
    if session.system {
        "System sounds".to_string()
    } else if !session.display_name.is_empty() {
        session.display_name.clone()
    } else {
        app_name(session.pid, session.path.as_deref())
    }
}

/// Apps with a live audio session on one output endpoint, System Sounds first.
pub fn app_volumes(endpoint_id: Option<&str>) -> Vec<AppVolume> {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return Vec::new();
    };
    let (device_id, rows) = sessions(endpoint_id);
    group_apps(device_id, rows)
}

fn group_apps(endpoint_id: String, mut sessions: Vec<Session>) -> Vec<AppVolume> {
    sessions.sort_by_key(|session| !session.active);
    // Collapse runs of sessions from the same app before hashing their paths.
    sessions.dedup_by(|a, b| a.key == b.key);
    // Mark the first session per key while we can borrow the keys, then move them into apps.
    let mut seen = HashSet::with_capacity(sessions.len());
    let first: Vec<_> = sessions
        .iter()
        .map(|session| seen.insert(session.key.as_str()))
        .collect();
    let mut apps = Vec::with_capacity(seen.len());
    for (session, is_first) in sessions.into_iter().zip(first) {
        if !is_first {
            continue;
        }
        let level = unsafe { session.volume.GetMasterVolume() }.unwrap_or(1.0);
        let muted = unsafe { session.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
        let name = session_app_name(&session);
        apps.push(AppVolume {
            key: session.key,
            endpoint_id: endpoint_id.clone(),
            name,
            icon_path: session.path,
            percent: (level.clamp(0.0, 1.0) * 100.0).round() as u8,
            muted,
            system: session.system,
        });
    }
    apps.sort_by_cached_key(|app| (!app.system, app.name.to_lowercase()));
    apps
}

#[cfg(test)]
mod group_apps_tests {
    use super::{BOOL, ISimpleAudioVolume, SYSTEM_KEY, Session, group_apps};
    use std::cell::Cell;
    use windows::Win32::Media::Audio::ISimpleAudioVolume_Impl;
    use windows_core::{ComObject, GUID, Result, implement};

    #[implement(ISimpleAudioVolume)]
    #[derive(Default)]
    struct StubVolume {
        levels: Cell<usize>,
        mutes: Cell<usize>,
    }

    impl ISimpleAudioVolume_Impl for StubVolume_Impl {
        fn GetMasterVolume(&self) -> Result<f32> {
            self.levels.set(self.levels.get() + 1);
            Ok(0.42)
        }

        fn GetMute(&self) -> Result<BOOL> {
            self.mutes.set(self.mutes.get() + 1);
            Ok(true.into())
        }

        fn SetMasterVolume(&self, _: f32, _: *const GUID) -> Result<()> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }

        fn SetMute(&self, _: BOOL, _: *const GUID) -> Result<()> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }
    }

    fn session(key: &str, name: &str, active: bool, volume: &ComObject<StubVolume>) -> Session {
        Session {
            instance: None,
            key: key.into(),
            endpoint_id: "out".into(),
            pid: 0,
            path: None,
            display_name: name.into(),
            system: key == SYSTEM_KEY,
            active,
            volume: volume.to_interface(),
        }
    }

    #[test]
    fn reads_only_the_first_active_or_first_inactive_session_per_key() {
        let active = ComObject::new(StubVolume::default());
        let idle = ComObject::new(StubVolume::default());
        let skipped = ComObject::new(StubVolume::default());
        let rows = vec![
            session("b", "Idle", false, &idle),
            session("a", "Paused", false, &skipped),
            session("a", "Active", true, &active),
            session("a", "Later", true, &skipped),
            session("b", "Later", false, &skipped),
        ];
        let apps = group_apps("out".into(), rows);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "Active");
        assert_eq!(apps[1].name, "Idle");
        assert!(apps.iter().all(|app| app.percent == 42 && app.muted));
        assert_eq!((active.levels.get(), active.mutes.get()), (1, 1));
        assert_eq!((idle.levels.get(), idle.mutes.get()), (1, 1));
        assert_eq!((skipped.levels.get(), skipped.mutes.get()), (0, 0));
    }

    #[test]
    fn system_first_then_stable_unicode_lowercase_order() {
        let volume = ComObject::new(StubVolume::default());
        let rows = vec![
            session("idle", "Ёж", false, &volume),
            session("first", "ёж", true, &volume),
            session("second", "ЁЖ", true, &volume),
            session("alpha", "Alpha", false, &volume),
            session(SYSTEM_KEY, "", false, &volume),
        ];
        let apps = group_apps("out".into(), rows);
        let keys: Vec<_> = apps.iter().map(|app| app.key.as_str()).collect();
        assert_eq!(keys, [SYSTEM_KEY, "alpha", "first", "second", "idle"]);
    }
}

/// Keys and display names of non-system apps with a live session on any active output device.
pub fn all_render_app_names() -> Vec<(String, String)> {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return Vec::new();
    };
    let (_, mut sessions) = all_render_sessions(false);
    sessions.sort_by_key(|session| !session.active);
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for session in sessions {
        let name = session_app_name(&session);
        if seen.insert((session.key.clone(), name.clone())) {
            apps.push((session.key, name));
        }
    }
    apps
}

/// Writes waiting for the worker: per app, the latest volume and mute.
#[derive(Default)]
struct Pending {
    endpoints: HashMap<String, HashMap<String, (Option<u8>, Option<bool>)>>,
}

static PENDING: Lazy<(Mutex<Pending>, std::sync::Condvar)> = Lazy::new(|| {
    std::thread::Builder::new()
        .name("app-volume".into())
        .spawn(write_worker)
        .ok();
    (Mutex::new(Pending::default()), std::sync::Condvar::new())
});

// Dragging one slider can generate dozens of writes per second. Keep the
// session interfaces on their owning COM thread for the duration of a burst.
struct WriteSessions {
    endpoint: String,
    opened: std::time::Instant,
    rows: Vec<Session>,
}

impl WriteSessions {
    const LIFETIME: std::time::Duration = std::time::Duration::from_millis(250);

    fn matches(&self, endpoint: &str, key: &str) -> bool {
        self.endpoint == endpoint
            && self.opened.elapsed() < Self::LIFETIME
            && self.rows.iter().any(|row| row.key == key)
    }

    fn apply(&self, key: &str, percent: Option<u8>, muted: Option<bool>) -> bool {
        let mut ok = true;
        for row in self.rows.iter().filter(|row| row.key == key) {
            if let Some(percent) = percent {
                let level = f32::from(percent.min(100)) / 100.;
                ok &= unsafe { row.volume.SetMasterVolume(level, std::ptr::null()) }.is_ok();
            }
            if let Some(muted) = muted {
                ok &= unsafe { row.volume.SetMute(muted, std::ptr::null()) }.is_ok();
            }
        }
        ok
    }
}

/// Applies queued writes off the caller's thread. A burst of slider moves
/// collapses into one write of the last value.
fn write_worker() {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return;
    };
    let mut cache: Option<WriteSessions> = None;
    loop {
        let writes = {
            let (lock, ready) = &*PENDING;
            let mut pending = lock.lock().unwrap();
            if pending.endpoints.is_empty() && cache.is_some() {
                let (next, _) = ready
                    .wait_timeout_while(pending, WriteSessions::LIFETIME, |pending| {
                        pending.endpoints.is_empty()
                    })
                    .unwrap();
                if next.endpoints.is_empty() {
                    // Release COM references outside the input queue lock.
                    drop(next);
                    cache = None;
                    continue;
                }
                pending = next;
            }
            while pending.endpoints.is_empty() {
                pending = ready.wait(pending).unwrap();
            }
            std::mem::take(&mut pending.endpoints)
        };
        for (endpoint, writes) in writes {
            for (key, (percent, muted)) in writes {
                if let Some(active) = &cache
                    && active.matches(&endpoint, &key)
                    && active.apply(&key, percent, muted)
                {
                    continue;
                }
                let active = WriteSessions {
                    endpoint: endpoint.clone(),
                    opened: std::time::Instant::now(),
                    rows: sessions(Some(&endpoint)).1,
                };
                active.apply(&key, percent, muted);
                cache = Some(active);
            }
        }
    }
}

fn queue_write(endpoint: &str, key: &str, percent: Option<u8>, muted: Option<bool>) {
    let (lock, ready) = &*PENDING;
    let mut pending = lock.lock().unwrap();
    let entry = pending
        .endpoints
        .entry(endpoint.to_string())
        .or_default()
        .entry(key.to_string())
        .or_default();
    if percent.is_some() {
        entry.0 = percent;
    }
    if muted.is_some() {
        entry.1 = muted;
    }
    ready.notify_one();
}

/// Sets an app's volume without blocking: the write happens on a worker.
pub fn set_app_volume(endpoint: &str, key: &str, percent: u8) {
    queue_write(endpoint, key, Some(percent), None);
}

pub fn set_app_mute(endpoint: &str, key: &str, muted: bool) {
    queue_write(endpoint, key, None, Some(muted));
}

fn endpoint_priority(endpoint_id: &str, defaults: &RenderDefaults) -> u8 {
    if defaults.console.as_deref() == Some(endpoint_id) {
        0
    } else if defaults.communications.as_deref() == Some(endpoint_id) {
        1
    } else {
        2
    }
}

/// Group matching sessions by endpoint, preferring endpoints with active
/// streams so stale inactive sessions on another device are left alone.
fn target_endpoint_groups<T>(
    items: Vec<T>,
    defaults: &RenderDefaults,
    endpoint_of: impl Fn(&T) -> &str,
    is_active: impl Fn(&T) -> bool,
) -> Vec<Vec<T>> {
    let any_active = items.iter().any(&is_active);
    let mut by_endpoint: HashMap<String, Vec<T>> = HashMap::new();
    for item in items {
        by_endpoint
            .entry(endpoint_of(&item).to_string())
            .or_default()
            .push(item);
    }
    let mut groups: Vec<(String, Vec<T>)> = by_endpoint
        .into_iter()
        .filter(|(_, group)| !any_active || group.iter().any(&is_active))
        .collect();
    groups.sort_by(|(a_id, _), (b_id, _)| {
        endpoint_priority(a_id, defaults)
            .cmp(&endpoint_priority(b_id, defaults))
            .then_with(|| a_id.cmp(b_id))
    });
    groups
        .into_iter()
        .map(|(_, mut group)| {
            group.sort_by_key(|item| !is_active(item));
            group
        })
        .collect()
}

fn step_level_and_mute(level: f32, muted: bool, steps: i32, step: u8) -> (u8, bool) {
    let current = (level.clamp(0.0, 1.0) * 100.0).round() as i32;
    let target = snap_step(current, steps, i32::from(step.clamp(1, 100)));
    let unmute = muted && steps > 0;
    (target as u8, unmute)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectableApp {
    pub key: String,
    pub name: String,
    pub path: Option<PathBuf>,
    pub has_audio_session: bool,
}

/// Display name for an executable path (FileDescription, else file stem).
pub fn app_display_name_for_path(path: &Path) -> String {
    app_name(0, Some(path))
}

/// Apps with a live audio session plus visible desktop windows, sorted with
/// audio-producing apps first.
pub fn list_selectable_apps() -> Vec<SelectableApp> {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    let (_, mut sessions) = all_render_sessions(false);
    sessions.sort_by_key(|session| !session.active);
    for session in sessions {
        if session.key.trim().is_empty() || !seen.insert(session.key.clone()) {
            continue;
        }
        let name = session_app_name(&session);
        apps.push(SelectableApp {
            key: session.key,
            name,
            path: session.path,
            has_audio_session: true,
        });
    }

    for (pid, path) in visible_window_apps() {
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if crate::is_own_executable_name(file_name) || is_ignored_shell_exe(file_name) {
            continue;
        }
        let key = path.to_string_lossy().to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        let name = app_name(pid, Some(&path));
        apps.push(SelectableApp {
            key,
            name,
            path: Some(path),
            has_audio_session: false,
        });
    }

    sort_selectable_apps(&mut apps);
    apps
}

fn sort_selectable_apps(apps: &mut [SelectableApp]) {
    apps.sort_by_cached_key(|a| (!a.has_audio_session, a.name.to_lowercase(), a.key.clone()));
}

fn is_ignored_shell_exe(file_name: &str) -> bool {
    matches!(
        file_name.to_ascii_lowercase().as_str(),
        "explorer.exe"
            | "applicationframehost.exe"
            | "textinputhost.exe"
            | "searchhost.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
    )
}

fn resolve_window_process_path(hwnd: HWND) -> Option<(u32, PathBuf)> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let mut path = crate::process_image_path(pid)?;
    let is_uwp_frame = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("applicationframehost.exe"));
    if is_uwp_frame
        && let Ok(child) = unsafe {
            FindWindowExW(
                hwnd,
                HWND::default(),
                w!("Windows.UI.Core.CoreWindow"),
                PCWSTR::null(),
            )
        }
        && !child.0.is_null()
    {
        let mut child_pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(child, Some(&mut child_pid));
        }
        if child_pid != 0 && child_pid != pid
            && let Some(child_path) = crate::process_image_path(child_pid)
        {
            pid = child_pid;
            path = child_path;
        }
    }
    Some((pid, path))
}

fn window_is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn visible_window_apps() -> Vec<(u32, PathBuf)> {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        if unsafe { GetWindowTextLengthW(hwnd) } <= 0 || window_is_cloaked(hwnd) {
            return BOOL(1);
        }
        if let Some(entry) = resolve_window_process_path(hwnd) {
            let out = unsafe { &mut *(data.0 as *mut Vec<(u32, PathBuf)>) };
            out.push(entry);
        }
        BOOL(1)
    }

    let mut out = Vec::new();
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut out as *mut _ as isize)) };
    out
}

/// Lowercase executable path key of the current foreground window, excluding silence! itself.
pub fn foreground_app_key() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let (_, path) = resolve_window_process_path(hwnd)?;
    let file_name = path.file_name().and_then(|name| name.to_str())?;
    if crate::is_own_executable_name(file_name) {
        return None;
    }
    Some(path.to_string_lossy().to_lowercase())
}

fn lowercase_file_name(path_or_key: &str) -> Option<String> {
    Path::new(path_or_key)
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase())
        .filter(|name| !name.is_empty())
}

/// Select indices matching `target_key`: exact lowercase key match first,
/// falling back to executable filename match (for Squirrel/Electron versioned dirs).
fn select_target_session_indices<T>(
    items: &[T],
    target_key: &str,
    key_of: impl Fn(&T) -> &str,
    file_name_of: impl Fn(&T) -> Option<String>,
) -> Vec<usize> {
    let target_lower = target_key.trim().to_lowercase();
    if target_lower.is_empty() {
        return Vec::new();
    }
    let exact: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| key_of(item) == target_lower)
        .map(|(index, _)| index)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let Some(target_file) = lowercase_file_name(&target_lower) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| file_name_of(item).as_deref() == Some(target_file.as_str()))
        .map(|(index, _)| index)
        .collect()
}

fn filter_sessions_for_target(sessions: Vec<Session>, target_key: &str) -> Vec<Session> {
    let indices = select_target_session_indices(
        &sessions,
        target_key,
        |session| &session.key,
        |session| {
            session
                .path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase())
                .or_else(|| lowercase_file_name(&session.key))
        },
    );
    let wanted: HashSet<usize> = indices.into_iter().collect();
    sessions
        .into_iter()
        .enumerate()
        .filter(|(index, session)| !session.system && wanted.contains(index))
        .map(|(_, session)| session)
        .collect()
}

fn resolve_target_app_key(target: Option<&str>) -> Option<String> {
    match target.map(str::trim).filter(|s| !s.is_empty()) {
        Some(key) => Some(key.to_lowercase()),
        None => foreground_app_key(),
    }
}

fn apply_delta_level(level: f32, muted: bool, delta_percent: i32) -> (u8, bool) {
    let current = (level.clamp(0.0, 1.0) * 100.0).round() as i32;
    let next = (current + delta_percent).clamp(0, 100) as u8;
    let unmute = delta_percent > 0 && muted;
    (next, unmute)
}

/// Toggle mute on the specified app (or foreground app when `target` is empty).
pub fn toggle_app_mute_target(target: Option<&str>) -> Option<AppVolume> {
    let target_key = resolve_target_app_key(target)?;
    let _com = crate::ComApartment::join_mta().ok()?;
    let (defaults, sessions) = all_render_sessions(false);
    let matching = filter_sessions_for_target(sessions, &target_key);
    let groups = target_endpoint_groups(
        matching,
        &defaults,
        |session| &session.endpoint_id,
        |session| session.active,
    );
    let first = groups.first()?.first()?;
    let was_muted = unsafe { first.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
    let next_muted = !was_muted;
    let level = unsafe { first.volume.GetMasterVolume() }.unwrap_or(1.0);
    let mut primary: Option<AppVolume> = None;
    for group in &groups {
        for session in group {
            let _ = unsafe { session.volume.SetMute(next_muted, std::ptr::null()) };
        }
        if primary.is_none()
            && let Some(item) = group.first()
        {
            primary = Some(AppVolume {
                key: item.key.clone(),
                endpoint_id: item.endpoint_id.clone(),
                name: session_app_name(item),
                icon_path: item.path.clone(),
                percent: (level.clamp(0.0, 1.0) * 100.0).round() as u8,
                muted: next_muted,
                system: false,
            });
        }
    }
    primary
}

/// Change volume of the specified app (or foreground app) by `delta_percent`.
pub fn change_app_volume_target(target: Option<&str>, delta_percent: i32) -> Option<AppVolume> {
    let target_key = resolve_target_app_key(target)?;
    let _com = crate::ComApartment::join_mta().ok()?;
    let (defaults, sessions) = all_render_sessions(false);
    let matching = filter_sessions_for_target(sessions, &target_key);
    let groups = target_endpoint_groups(
        matching,
        &defaults,
        |session| &session.endpoint_id,
        |session| session.active,
    );
    let first = groups.first()?.first()?;
    let level = unsafe { first.volume.GetMasterVolume() }.unwrap_or(1.0);
    let muted = unsafe { first.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
    let (next_percent, unmute) = apply_delta_level(level, muted, delta_percent);
    let next_scalar = f32::from(next_percent) / 100.0;
    let mut primary: Option<AppVolume> = None;
    for group in &groups {
        for session in group {
            let _ = unsafe {
                session
                    .volume
                    .SetMasterVolume(next_scalar, std::ptr::null())
            };
            if unmute {
                let _ = unsafe { session.volume.SetMute(false, std::ptr::null()) };
            }
        }
        if primary.is_none()
            && let Some(item) = group.first()
        {
            primary = Some(AppVolume {
                key: item.key.clone(),
                endpoint_id: item.endpoint_id.clone(),
                name: session_app_name(item),
                icon_path: item.path.clone(),
                percent: next_percent,
                muted: muted && !unmute,
                system: false,
            });
        }
    }
    primary
}

/// Set volume of the specified app (or foreground app) to `percent` (`0..=100`).
pub fn set_app_volume_target(target: Option<&str>, percent: u8) -> Option<AppVolume> {
    let target_key = resolve_target_app_key(target)?;
    let _com = crate::ComApartment::join_mta().ok()?;
    let (defaults, sessions) = all_render_sessions(false);
    let matching = filter_sessions_for_target(sessions, &target_key);
    let groups = target_endpoint_groups(
        matching,
        &defaults,
        |session| &session.endpoint_id,
        |session| session.active,
    );
    let next_percent = percent.min(100);
    let next_scalar = f32::from(next_percent) / 100.0;
    let mut primary: Option<AppVolume> = None;
    for group in &groups {
        for session in group {
            let _ = unsafe {
                session
                    .volume
                    .SetMasterVolume(next_scalar, std::ptr::null())
            };
        }
        if primary.is_none()
            && let Some(item) = group.first()
        {
            let muted = unsafe { item.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
            primary = Some(AppVolume {
                key: item.key.clone(),
                endpoint_id: item.endpoint_id.clone(),
                name: session_app_name(item),
                icon_path: item.path.clone(),
                percent: next_percent,
                muted,
                system: false,
            });
        }
    }
    primary
}

/// Mute every non-system audio session except the foreground app.
/// Returns `None` if no valid foreground app could be determined.
pub fn mute_all_except_active_app() -> Option<usize> {
    let active_key = foreground_app_key()?;
    let _com = crate::ComApartment::join_mta().ok()?;
    let (_, sessions) = all_render_sessions(false);
    let mut muted_count = 0usize;
    for session in sessions {
        if session.system || session.key == active_key {
            continue;
        }
        let muted = unsafe { session.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
        if !muted && unsafe { session.volume.SetMute(true, std::ptr::null()) }.is_ok() {
            muted_count += 1;
        }
    }
    Some(muted_count)
}

/// Unmute every muted non-system audio session.
pub fn unmute_all_apps() -> usize {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return 0;
    };
    let (_, sessions) = all_render_sessions(false);
    let mut unmuted_count = 0usize;
    for session in sessions {
        if session.system {
            continue;
        }
        let muted = unsafe { session.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
        if muted && unsafe { session.volume.SetMute(false, std::ptr::null()) }.is_ok() {
            unmuted_count += 1;
        }
    }
    unmuted_count
}

/// Moves the apps behind `keys` by `steps` notches of `step` percent, onto
/// that grid, across active output endpoints (or all matching endpoints when
/// paused), and returns the highest-priority one as it is now. A step up
/// unmutes. Writes directly, so the next notch reads the new level: call it
/// off the UI thread. `None` when none of them has a session any more.
pub fn step_app_volume(keys: &[String], steps: i32, step: u8) -> Option<AppVolume> {
    let _com = crate::ComApartment::join_mta().ok()?;
    let (defaults, sessions) = all_render_sessions(false);
    let matching: Vec<Session> = sessions
        .into_iter()
        .filter(|session| !session.system && keys.contains(&session.key))
        .collect();
    let groups = target_endpoint_groups(
        matching,
        &defaults,
        |session| &session.endpoint_id,
        |session| session.active,
    );
    let mut primary: Option<AppVolume> = None;
    for group in &groups {
        let Some(first) = group.first() else {
            continue;
        };
        let level = unsafe { first.volume.GetMasterVolume() }.unwrap_or(1.0);
        let muted = unsafe { first.volume.GetMute() }.is_ok_and(|muted| muted.as_bool());
        let (target, unmute) = step_level_and_mute(level, muted, steps, step);
        for session in group {
            let _ = unsafe {
                session
                    .volume
                    .SetMasterVolume(f32::from(target) / 100.0, std::ptr::null())
            };
            if unmute {
                let _ = unsafe { session.volume.SetMute(false, std::ptr::null()) };
            }
        }
        if primary.is_none() {
            primary = Some(AppVolume {
                key: first.key.clone(),
                endpoint_id: first.endpoint_id.clone(),
                name: session_app_name(first),
                icon_path: first.path.clone(),
                percent: target,
                muted: muted && !unmute,
                system: false,
            });
        }
    }
    primary
}

/// `current` moved by `steps` grid lines of `step`, within 0..=100. Off-grid
/// levels land on the nearest line in the direction of travel.
fn snap_step(current: i32, steps: i32, step: i32) -> i32 {
    let base = if steps > 0 {
        current.div_euclid(step)
    } else {
        (current + step - 1).div_euclid(step)
    };
    ((base + steps) * step).clamp(0, 100)
}

#[cfg(test)]
mod tests {
    use super::{
        RenderDefaults, SelectableApp, apply_delta_level, select_target_session_indices, snap_step,
        sort_selectable_apps, step_level_and_mute, target_endpoint_groups,
    };

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct StubSession {
        id: &'static str,
        endpoint: &'static str,
        active: bool,
    }

    #[test]
    fn selectable_apps_sort_stably_by_session_lowercase_name_and_exact_key() {
        let app = |name: &str, key: &str, has_audio_session| SelectableApp {
            key: key.into(),
            name: name.into(),
            path: None,
            has_audio_session,
        };
        let mut apps = [
            app("Alpha", "0", false),
            app("İ", "a", true),
            app("Zulu", "1", true),
            app("i\u{307}", "Z", true),
            app("İ", "Z", true),
        ];

        sort_selectable_apps(&mut apps);

        assert_eq!(
            apps,
            [
                app("i\u{307}", "Z", true),
                app("İ", "Z", true),
                app("İ", "a", true),
                app("Zulu", "1", true),
                app("Alpha", "0", false),
            ]
        );
    }

    #[test]
    fn steps_snap_onto_the_grid() {
        assert_eq!(snap_step(37, 1, 2), 38);
        assert_eq!(snap_step(37, -1, 2), 36);
        assert_eq!(snap_step(40, 1, 5), 45);
        assert_eq!(snap_step(40, -2, 5), 30);
        assert_eq!(snap_step(99, 3, 2), 100);
        assert_eq!(snap_step(1, -1, 2), 0);
    }

    #[test]
    fn active_session_on_virtual_cable_skips_inactive_default_session() {
        let defaults = RenderDefaults {
            console: Some("speakers".into()),
            communications: Some("headset".into()),
        };
        let groups = target_endpoint_groups(
            vec![
                StubSession {
                    id: "stale",
                    endpoint: "speakers",
                    active: false,
                },
                StubSession {
                    id: "cable",
                    endpoint: "vb-cable",
                    active: true,
                },
            ],
            &defaults,
            |item| item.endpoint,
            |item| item.active,
        );
        assert_eq!(
            groups,
            vec![vec![StubSession {
                id: "cable",
                endpoint: "vb-cable",
                active: true,
            }]]
        );
    }

    #[test]
    fn paused_session_on_virtual_cable_is_still_targeted() {
        let defaults = RenderDefaults {
            console: Some("speakers".into()),
            communications: None,
        };
        let groups = target_endpoint_groups(
            vec![StubSession {
                id: "paused-cable",
                endpoint: "vb-cable",
                active: false,
            }],
            &defaults,
            |item| item.endpoint,
            |item| item.active,
        );
        assert_eq!(
            groups,
            vec![vec![StubSession {
                id: "paused-cable",
                endpoint: "vb-cable",
                active: false,
            }]]
        );
    }

    #[test]
    fn active_session_sorts_first_within_endpoint_and_groups_follow_default_priority() {
        let defaults = RenderDefaults {
            console: Some("speakers".into()),
            communications: Some("headset".into()),
        };
        let groups = target_endpoint_groups(
            vec![
                StubSession {
                    id: "cable-b",
                    endpoint: "cable-b",
                    active: true,
                },
                StubSession {
                    id: "headset",
                    endpoint: "headset",
                    active: true,
                },
                StubSession {
                    id: "speakers-idle",
                    endpoint: "speakers",
                    active: false,
                },
                StubSession {
                    id: "speakers-live",
                    endpoint: "speakers",
                    active: true,
                },
                StubSession {
                    id: "cable-a",
                    endpoint: "cable-a",
                    active: true,
                },
            ],
            &defaults,
            |item| item.endpoint,
            |item| item.active,
        );
        assert_eq!(
            groups,
            vec![
                vec![
                    StubSession {
                        id: "speakers-live",
                        endpoint: "speakers",
                        active: true,
                    },
                    StubSession {
                        id: "speakers-idle",
                        endpoint: "speakers",
                        active: false,
                    },
                ],
                vec![StubSession {
                    id: "headset",
                    endpoint: "headset",
                    active: true,
                }],
                vec![StubSession {
                    id: "cable-a",
                    endpoint: "cable-a",
                    active: true,
                }],
                vec![StubSession {
                    id: "cable-b",
                    endpoint: "cable-b",
                    active: true,
                }],
            ]
        );
    }

    #[test]
    fn step_level_and_mute_unmutes_only_on_positive_steps() {
        assert_eq!(step_level_and_mute(0.40, true, 1, 5), (45, true));
        assert_eq!(step_level_and_mute(0.40, true, -1, 5), (35, false));
        assert_eq!(step_level_and_mute(0.37, false, 1, 2), (38, false));
    }

    #[test]
    fn app_target_prefers_exact_path_and_falls_back_to_filename() {
        let items = [
            (r"c:\users\a\appdata\local\discord\app-1.0.9160\discord.exe", "discord.exe"),
            (r"c:\program files\spotify\spotify.exe", "spotify.exe"),
        ];
        // Exact match wins over filename fallback.
        let exact = select_target_session_indices(
            &items,
            r"C:\Users\a\AppData\Local\Discord\app-1.0.9160\Discord.exe",
            |i| i.0,
            |i| Some(i.1.to_string()),
        );
        assert_eq!(exact, vec![0]);

        // After a Squirrel/Electron version update, fallback matches by filename.
        let fallback = select_target_session_indices(
            &items,
            r"c:\users\a\appdata\local\discord\app-1.0.9150\discord.exe",
            |i| i.0,
            |i| Some(i.1.to_string()),
        );
        assert_eq!(fallback, vec![0]);

        // Unmatched app returns empty.
        let missing = select_target_session_indices(
            &items,
            r"c:\games\doom.exe",
            |i| i.0,
            |i| Some(i.1.to_string()),
        );
        assert!(missing.is_empty());
    }

    #[test]
    fn apply_delta_level_clamps_and_unmutes_on_positive_delta() {
        assert_eq!(apply_delta_level(0.50, false, 10), (60, false));
        assert_eq!(apply_delta_level(0.95, false, 10), (100, false));
        assert_eq!(apply_delta_level(0.05, false, -10), (0, false));
        assert_eq!(apply_delta_level(0.40, true, 5), (45, true));
        assert_eq!(apply_delta_level(0.40, true, -5), (35, false));
        assert_eq!(apply_delta_level(0.40, true, 0), (40, false));
    }
}

const CACHE_LIMIT: usize = 256;
static SESSION_PATHS: Lazy<Mutex<HashMap<String, PathBuf>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn session_process_path(instance: Option<&str>, pid: u32) -> Option<PathBuf> {
    let Some(instance) = instance else {
        return crate::process_image_path(pid);
    };
    if let Some(path) = SESSION_PATHS.lock().unwrap().get(instance).cloned() {
        return Some(path);
    }
    let path = crate::process_image_path(pid)?;
    let mut paths = SESSION_PATHS.lock().unwrap();
    if paths.len() >= CACHE_LIMIT {
        paths.clear();
    }
    paths.insert(instance.to_owned(), path.clone());
    Some(path)
}

struct CachedName {
    name: String,
    protected_for: u8,
}

// A hit protects the name through short bursts of new apps. Age it on each eviction.
const NAME_HIT_GRACE: u8 = 8;
static NAMES: Lazy<Mutex<HashMap<PathBuf, CachedName>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// The exe's FileDescription ("Google Chrome"), else its file name.
fn app_name(pid: u32, path: Option<&Path>) -> String {
    let Some(path) = path else {
        return format!("Process {pid}");
    };
    cached_app_name(&NAMES, pid, path, file_description)
}

fn cached_app_name(
    cache: &Mutex<HashMap<PathBuf, CachedName>>,
    pid: u32,
    path: &Path,
    description: impl FnOnce(&Path) -> Option<String>,
) -> String {
    if let Some(entry) = cache.lock().unwrap().get_mut(path) {
        entry.protected_for = NAME_HIT_GRACE;
        return entry.name.clone();
    }
    let name = description(path)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("Process {pid}"))
        });
    let mut names = cache.lock().unwrap();
    // Another caller may have populated this path while we read the file.
    if names.len() >= CACHE_LIMIT && !names.contains_key(path) {
        use std::hash::BuildHasher;

        let mut cold = 0;
        for entry in names.values_mut() {
            entry.protected_for = entry.protected_for.saturating_sub(1);
            cold += usize::from(entry.protected_for == 0);
        }
        // Break the eviction cycle of sequential scans just over the limit.
        let count = if cold == 0 { names.len() } else { cold };
        let index = names.hasher().hash_one(path) as usize % count;
        let (victim, _) = names
            .iter()
            .filter(|(_, entry)| cold == 0 || entry.protected_for == 0)
            .nth(index)
            .unwrap();
        let victim = victim.clone();
        names.remove(&victim);
    }
    names.insert(
        path.to_path_buf(),
        CachedName {
            name: name.clone(),
            protected_for: 0,
        },
    );
    name
}

#[cfg(test)]
mod name_cache_tests {
    use super::*;

    #[test]
    fn hot_names_survive_churn_and_unused_hits_lose_protection() {
        let cache = Mutex::new(HashMap::new());
        let hot: Vec<_> = (0..240)
            .map(|i| PathBuf::from(format!("{i}.exe")))
            .collect();
        for path in &hot {
            cached_app_name(&cache, 0, path, |_| None);
        }
        for i in 0..CACHE_LIMIT * 2 {
            for path in &hot {
                cached_app_name(&cache, 0, path, |_| panic!("lost {}", path.display()));
            }
            let new = PathBuf::from(format!("new-{i}.exe"));
            cached_app_name(&cache, 0, &new, |_| None);
            assert_eq!(
                cache.lock().unwrap().len(),
                (hot.len() + i + 1).min(CACHE_LIMIT)
            );
        }
        for i in 0..NAME_HIT_GRACE {
            let new = PathBuf::from(format!("other-{i}.exe"));
            cached_app_name(&cache, 0, &new, |_| None);
        }
        assert!(cache.lock().unwrap().values().all(|e| e.protected_for == 0));
    }

    #[test]
    fn overlapping_misses_for_one_path_evict_only_once() {
        let cache = Mutex::new(HashMap::new());
        for i in 0..CACHE_LIMIT {
            let path = PathBuf::from(format!("{i}.exe"));
            cached_app_name(&cache, 0, &path, |_| None);
            cached_app_name(&cache, 0, &path, |_| unreachable!());
        }
        // Simulate the second lookup completing before the first file read returns.
        let path = Path::new("New.exe");
        let name = cached_app_name(&cache, 0, path, |path| {
            assert!(cache.try_lock().is_ok());
            assert_eq!(cached_app_name(&cache, 0, path, |_| None), "New");
            None
        });
        assert_eq!(name, "New");
        assert_eq!(cache.lock().unwrap().len(), CACHE_LIMIT);
        assert_eq!(cached_app_name(&cache, 0, path, |_| unreachable!()), "New");
    }

    #[test]
    fn names_preserve_path_case_and_fallbacks() {
        let cache = Mutex::new(HashMap::new());
        let upper = Path::new(r"C:\Apps\Player.exe");
        let lower = Path::new(r"C:\Apps\player.exe");
        assert_eq!(
            cached_app_name(&cache, 0, upper, |_| Some("Music".into())),
            "Music"
        );
        assert_eq!(
            cached_app_name(&cache, 0, lower, |_| Some(" ".into())),
            "player"
        );
        assert_eq!(
            cached_app_name(&cache, 0, upper, |_| unreachable!()),
            "Music"
        );
        assert_eq!(app_name(42, None), "Process 42");
    }
}

fn file_description(path: &Path) -> Option<String> {
    let path = HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, 0, size, data.as_mut_ptr().cast()).ok()?;
        let mut pointer = std::ptr::null_mut();
        let mut len = 0u32;
        let mut query = |sub: &str| -> Option<(*const u8, u32)> {
            let sub = HSTRING::from(sub);
            VerQueryValueW(data.as_ptr().cast(), &sub, &mut pointer, &mut len)
                .as_bool()
                .then_some((pointer as *const u8, len))
        };
        // First translation, then the usual English fallbacks.
        let mut languages = Vec::new();
        if let Some((pointer, len)) = query("\\VarFileInfo\\Translation")
            && len >= 4
        {
            let pairs = std::slice::from_raw_parts(pointer as *const u16, (len / 2) as usize);
            for pair in pairs.chunks_exact(2) {
                languages.push(format!("{:04x}{:04x}", pair[0], pair[1]));
            }
        }
        languages.extend(["040904b0".to_string(), "040904e4".to_string()]);
        for language in languages {
            if let Some((pointer, len)) = query(&format!("\\StringFileInfo\\{language}\\FileDescription"))
                && len > 1
            {
                let text = std::slice::from_raw_parts(pointer as *const u16, len as usize);
                let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
                let text = String::from_utf16_lossy(&text[..end]).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

static ICONS: Lazy<Mutex<HashMap<(PathBuf, u32), Option<Arc<Vec<u8>>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// The exe's icon as PNG, `size` pixels square. Cached.
pub fn app_icon_png(path: &Path, size: u32) -> Option<Arc<Vec<u8>>> {
    let key = (path.to_path_buf(), size);
    if let Some(icon) = ICONS.lock().unwrap().get(&key) {
        return icon.clone();
    }
    let icon = extract_icon(path, size).map(Arc::new);
    let mut icons = ICONS.lock().unwrap();
    if icons.len() >= CACHE_LIMIT {
        icons.clear();
    }
    icons.insert(key, icon.clone());
    icon
}

fn extract_icon(path: &Path, size: u32) -> Option<Vec<u8>> {
    let size = size.clamp(16, 256);
    let path_w = HSTRING::from(path.as_os_str());
    let mut icon = HICON::default();
    unsafe {
        SHDefExtractIconW(PCWSTR(path_w.as_ptr()), 0, 0, Some(&mut icon), None, size).ok().ok()?;
    }
    if icon.is_invalid() {
        return None;
    }
    // Draw on black and on white; the difference gives the alpha even for
    // old icons that only have a mask.
    let black = draw_icon(icon, size, 0x000000);
    let white = draw_icon(icon, size, 0xFFFFFF);
    unsafe {
        let _ = DestroyIcon(icon);
    }
    let (black, white) = (black?, white?);
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for i in 0..(size * size) as usize {
        let b = &black[i * 4..i * 4 + 4];
        let w = &white[i * 4..i * 4 + 4];
        let alpha = 255 - (i32::from(w[1]) - i32::from(b[1])).clamp(0, 255);
        let out = &mut rgba[i * 4..i * 4 + 4];
        if alpha > 0 {
            // On black, color = straight color * alpha.
            let unmul = |c: u8| ((u32::from(c) * 255 + alpha as u32 / 2) / alpha as u32).min(255) as u8;
            out[0] = unmul(b[2]);
            out[1] = unmul(b[1]);
            out[2] = unmul(b[0]);
        }
        out[3] = alpha as u8;
    }
    let image = image::RgbaImage::from_raw(size, size, rgba)?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// BGRA pixels of `icon` drawn over a solid `background` (0xBBGGRR).
fn draw_icon(icon: HICON, size: u32, background: u32) -> Option<Vec<u8>> {
    let side = size as i32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bitmap);
        let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(background));
        let rect = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: side,
            bottom: side,
        };
        FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush);
        let drawn = DrawIconEx(dc, 0, 0, icon, side, side, 0, None, DI_NORMAL).is_ok();
        let pixels = (drawn && !bits.is_null())
            .then(|| std::slice::from_raw_parts(bits as *const u8, (size * size * 4) as usize).to_vec());
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap);
        pixels
    }
}
