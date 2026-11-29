//! Music widget source: Windows' system media sessions (the ones the media
//! flyout and the media keys drive).
//!
//! Runs on its own MTA thread. Session events and media key presses only wake
//! it; it then re-reads the system's current session and decides whether the
//! change is worth a widget:
//!
//! - A media key (play/pause, next, previous, stop) opens a short window. The
//!   change it causes (new state, new track) shows the widget; a player that
//!   reacts slowly, or a "previous" that only restarts the track, still shows
//!   it after [`KEY_FALLBACK`]. Changes inside the window update it in place.
//! - External transport changes (such as Bluetooth AVRCP play/pause, next,
//!   previous, or restarting the current track) do not go through keyboard or
//!   HID hooks, so they arrive only as GSMTC state/property/timeline updates.
//!   We surface those whenever they were not caused by recent direct
//!   keyboard/mouse interaction with the player's own foreground UI (or the
//!   Windows media flyout).
//! - A track change near the end of the previous track while playing is
//!   "Up next".
//!
//! Clicking controls inside the focused player or pressing its in-app
//! shortcuts stays quiet.

use crate::volume_osd::MediaAction;
use gpui::{Image, ImageFormat};
use once_cell::sync::Lazy;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Foundation::{EventRegistrationToken, TypedEventHandler},
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    },
    Storage::Streams::DataReader,
    Win32::{
        Foundation::{CloseHandle, HWND},
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::{
            Com::StructuredStorage::PropVariantToBSTR,
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::{
                OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
        UI::{
            Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY, SHGetPropertyStoreForWindow},
            WindowsAndMessaging::{
                FindWindowExW, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
            },
        },
    },
    core::{GUID, PCWSTR, PWSTR, w},
};

/// Cover edge in pixels: the widget's cover at up to ~350% size, no upscale.
const COVER_PX: u32 = 192;
/// Thumbnails larger than this are not worth reading.
const MAX_THUMBNAIL_BYTES: u64 = 8 * 1024 * 1024;
/// Players fire several events per change; read once they settle.
const SETTLE: Duration = Duration::from_millis(80);
/// Changes this long after a media key still belong to that key.
const KEY_WINDOW: Duration = Duration::from_millis(2_500);
/// Show the widget this long after a key even when the player has not
/// reported a change yet.
const KEY_FALLBACK: Duration = Duration::from_millis(450);
/// Late cover art for a widget shown this recently replaces the placeholder.
const LATE_ART: Duration = Duration::from_secs(4);
/// Direct mouse/keyboard input in the player's foreground window within this
/// window suppresses unasked GSMTC OSD popups.
const DIRECT_INPUT_SUPPRESS: Duration = Duration::from_millis(750);
/// A track that ends within this much of its length counts as finished.
/// In 100 ns units, like the session timeline.
const NEAR_END: i64 = 12 * 10_000_000;
/// Suppresses automatic `Playing -> Paused` when a song stops at its very end.
const END_PAUSE_MARGIN: i64 = 3 * 10_000_000;
/// Minimum track duration (10 s) to classify a jump back to start as `Previous`.
const RESTART_MIN_DURATION: i64 = 10 * 10_000_000;
/// Previous position must be at least 3 s in to count as restarting via `Previous`.
const RESTART_MIN_PREV_POS: i64 = 3 * 10_000_000;
/// New position after restarting the track must be within the first 2 s.
const RESTART_MAX_NEW_POS: i64 = 2 * 10_000_000;
/// Number of recent tracks remembered per app for `Previous` detection.
const MAX_TRACK_HISTORY: usize = 16;

/// `PKEY_AppUserModel_ID` without pulling in an extra Shell Win32 feature.
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKey {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

impl MediaKey {
    /// Transport group for deduplicating overlapping hook/HID/shell events from
    /// the same physical press.
    fn dedup_group(self) -> u8 {
        match self {
            Self::PlayPause | Self::Play | Self::Pause => 1,
            Self::Next => 2,
            Self::Previous => 3,
            Self::Stop => 4,
        }
    }
}

#[derive(Debug)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    /// Square, center-cropped album art. `None` when the player has none (yet).
    pub cover: Option<Arc<Image>>,
}

enum Wake {
    Key(MediaKey, Instant),
    Sessions,
    Changed,
}

static WAKE: Lazy<Mutex<Option<flume::Sender<Wake>>>> = Lazy::new(|| Mutex::new(None));
/// The last read track and whether it plays, for the settings preview.
static LATEST: Lazy<Mutex<Option<(Arc<NowPlaying>, bool)>>> = Lazy::new(|| Mutex::new(None));

/// Start watching media sessions. Later calls are free.
pub fn start() {
    let mut active = WAKE.lock().unwrap();
    if active.is_some() {
        return;
    }
    let (wake, woken) = flume::unbounded();
    let worker_wake = wake.clone();
    let spawned = thread::Builder::new()
        .name("silence-media-session".into())
        .spawn(move || {
            loop {
                match watch(&worker_wake, &woken) {
                    Ok(()) => break,
                    Err(error) => {
                        publish(None);
                        eprintln!("media session watcher: {error:#}");
                        thread::sleep(Duration::from_secs(2));
                        while woken.try_recv().is_ok() {}
                    }
                }
            }
            *WAKE.lock().unwrap() = None;
        });
    match spawned {
        Ok(_) => *active = Some(wake),
        Err(error) => eprintln!("media session watcher: {error:#}"),
    }
}

/// Drop duplicate transport notifications arriving within this window across
/// `WH_KEYBOARD_LL`, HID Raw Input, and `HSHELL_APPCOMMAND`.
const KEY_DEDUP_WINDOW: Duration = Duration::from_millis(80);
static LAST_MEDIA_KEY: Lazy<Mutex<Option<(u8, Instant)>>> = Lazy::new(|| Mutex::new(None));

/// A media key went down. Called from the keyboard hook, Raw Input, or shell
/// hook: never blocks.
pub fn media_key(key: MediaKey) {
    let now = Instant::now();
    let group = key.dedup_group();
    if let Ok(mut last) = LAST_MEDIA_KEY.try_lock() {
        if last.is_some_and(|(prev_group, at)| {
            prev_group == group && now.duration_since(at) < KEY_DEDUP_WINDOW
        }) {
            return;
        }
        *last = Some((group, now));
    }
    if let Ok(wake) = WAKE.try_lock()
        && let Some(wake) = wake.as_ref()
    {
        let _ = wake.send(Wake::Key(key, now));
    }
}

/// The current track and whether it plays, as last read. For previews.
pub fn latest() -> Option<(Arc<NowPlaying>, bool)> {
    start();
    LATEST.lock().unwrap().clone()
}

/// The track that is playing right now, for the volume OSD's strip.
pub fn playing_now() -> Option<Arc<NowPlaying>> {
    latest().and_then(|(track, playing)| playing.then_some(track))
}

/// What the watcher knows about the current session.
#[derive(Clone)]
struct Snapshot {
    app: String,
    /// Title and artist: one track.
    key: String,
    status: PlaybackStatus,
    track: Arc<NowPlaying>,
    /// Timeline in 100 ns units; `end` is 0 when the player does not say.
    position: i64,
    end: i64,
    /// System time (FILETIME) the position was taken at; 0 when unknown.
    updated: i64,
}

impl Snapshot {
    fn playing(&self) -> bool {
        self.status == PlaybackStatus::Playing
    }

    /// Where the track was at system time `now`, with playback running on.
    fn position_at(&self, now: i64) -> i64 {
        if self.playing() && self.updated > 0 && now > self.updated {
            self.position + (now - self.updated)
        } else {
            self.position
        }
    }
}

struct PendingKey {
    key: MediaKey,
    at: Instant,
    before: Option<(String, bool)>,
    shown: bool,
}

/// The widget last shown: when, why, for which track and with which art.
struct Shown {
    at: Instant,
    action: MediaAction,
    key: String,
    playing: bool,
    has_cover: bool,
}

struct Subscription {
    session: Session,
    playback: EventRegistrationToken,
    properties: EventRegistrationToken,
    timeline: Option<EventRegistrationToken>,
}

/// Recent tracks played in one app, used to recognize backward (`Previous`) skips.
#[derive(Default)]
struct TrackHistory {
    app: String,
    recent: VecDeque<String>,
}

impl TrackHistory {
    fn sync_app(&mut self, app: &str) {
        if self.app != app {
            self.app = app.to_string();
            self.recent.clear();
        }
    }

    fn record_transition(&mut self, app: &str, prev_key: &str, next_key: &str) -> bool {
        self.sync_app(app);
        if prev_key == next_key {
            return false;
        }
        if self.recent.back().is_some_and(|last| last == next_key) {
            self.recent.pop_back();
            return true;
        }
        if self.recent.back().is_none_or(|last| last != prev_key) {
            if self.recent.len() >= MAX_TRACK_HISTORY {
                self.recent.pop_front();
            }
            self.recent.push_back(prev_key.to_string());
        }
        false
    }
}

struct ForegroundInfo {
    class_name: String,
    window_aumid: Option<String>,
    package_aumid: Option<String>,
    exe_name: Option<String>,
}

/// Cover of the last track, so play/pause events do not decode it again.
struct CoverCache {
    key: String,
    cover: Option<Arc<Image>>,
}

struct WinRtApartment;

impl Drop for WinRtApartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn watch(wake: &flume::Sender<Wake>, woken: &flume::Receiver<Wake>) -> windows::core::Result<()> {
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _apartment = WinRtApartment;
    let manager = Manager::RequestAsync()?.get()?;

    let sessions_wake = wake.clone();
    let sessions_token = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        let _ = sessions_wake.send(Wake::Sessions);
        Ok(())
    }))?;
    let current_wake = wake.clone();
    let current_token = match manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
        let _ = current_wake.send(Wake::Changed);
        Ok(())
    })) {
        Ok(token) => token,
        Err(err) => {
            let _ = manager.RemoveSessionsChanged(sessions_token);
            return Err(err);
        }
    };

    let mut subscriptions = subscribe(&manager, wake);
    let mut cache = CoverCache {
        key: String::new(),
        cover: None,
    };
    let mut current = read_current(&manager, &mut cache);
    publish(current.as_ref());
    // The last time each track was seen: its timeline tells whether it ran out.
    let mut previous_track = current.clone();
    let mut history = TrackHistory::default();
    if let Some(snapshot) = current.as_ref() {
        history.sync_app(&snapshot.app);
    }
    let mut pending: Option<PendingKey> = None;
    let mut shown: Option<Shown> = None;

    loop {
        let wait = pending.as_ref().map(|pending| {
            let deadline = if pending.shown {
                pending.at + KEY_WINDOW
            } else {
                pending.at + KEY_FALLBACK
            };
            deadline.saturating_duration_since(Instant::now())
        });
        let first = match wait {
            Some(wait) => match woken.recv_timeout(wait) {
                Ok(wake) => Some(wake),
                Err(flume::RecvTimeoutError::Timeout) => None,
                Err(flume::RecvTimeoutError::Disconnected) => break,
            },
            None => match woken.recv() {
                Ok(wake) => Some(wake),
                Err(_) => break,
            },
        };
        if first.is_some() {
            thread::sleep(SETTLE);
        }
        let mut resubscribe = false;
        for wake in first.into_iter().chain(woken.try_iter()) {
            match wake {
                Wake::Key(key, at) => {
                    pending = Some(PendingKey {
                        key,
                        at,
                        before: current
                            .as_ref()
                            .map(|snapshot| (snapshot.key.clone(), snapshot.playing())),
                        shown: false,
                    });
                }
                Wake::Sessions => resubscribe = true,
                Wake::Changed => {}
            }
        }
        if resubscribe {
            unsubscribe(&mut subscriptions);
            subscriptions = subscribe(&manager, wake);
        }

        let next = read_current(&manager, &mut cache);
        publish(next.as_ref());
        let now = Instant::now();
        if pending
            .as_ref()
            .is_some_and(|pending| now.duration_since(pending.at) >= KEY_WINDOW)
        {
            pending = None;
        }

        if let Some(next) = next.as_ref() {
            let same_app = previous_track
                .as_ref()
                .is_some_and(|previous| previous.app == next.app);
            let returned_to_previous = if same_app {
                let prev = previous_track.as_ref().unwrap();
                history.record_transition(&next.app, &prev.key, &next.key)
            } else {
                history.sync_app(&next.app);
                false
            };
            if let Some(key) = pending.as_mut() {
                if let Some(action) = key_action(key, next, shown.as_ref(), now) {
                    key.shown = true;
                    shown = Some(show(next, action));
                }
            } else {
                let direct_interaction = same_app && is_direct_player_interaction(&next.app);
                if let Some(action) = unasked_action(
                    previous_track.as_ref(),
                    next,
                    shown.as_ref(),
                    now,
                    system_time(),
                    returned_to_previous,
                    direct_interaction,
                ) {
                    shown = Some(show(next, action));
                }
            }
            // A player switching tracks reports "changing" for the old one
            // first; keep its last playing timeline for the next comparison.
            let same_track = previous_track
                .as_ref()
                .is_some_and(|previous| previous.key == next.key && previous.app == next.app);
            if !(same_track && next.status == PlaybackStatus::Changing) {
                previous_track = Some(next.clone());
            }
        }
        current = next;
    }
    unsubscribe(&mut subscriptions);
    let _ = manager.RemoveCurrentSessionChanged(current_token);
    let _ = manager.RemoveSessionsChanged(sessions_token);
    Ok(())
}

/// What a pending media key shows for `next`, if anything new.
fn key_action(
    pending: &PendingKey,
    next: &Snapshot,
    shown: Option<&Shown>,
    now: Instant,
) -> Option<MediaAction> {
    let (before_key, before_playing) = pending
        .before
        .clone()
        .unwrap_or_else(|| (String::new(), false));
    let due = now.duration_since(pending.at) >= KEY_FALLBACK;
    let action = match pending.key {
        MediaKey::PlayPause | MediaKey::Play | MediaKey::Pause | MediaKey::Stop => {
            let changed = next.playing() != before_playing;
            if !changed && !due {
                return None;
            }
            // Before the player confirms, assume the key did what it says.
            let playing = if changed || pending.shown {
                next.playing()
            } else {
                match pending.key {
                    MediaKey::Play => true,
                    MediaKey::Pause | MediaKey::Stop => false,
                    MediaKey::PlayPause => !before_playing,
                    MediaKey::Next | MediaKey::Previous => next.playing(),
                }
            };
            if playing {
                MediaAction::Play
            } else {
                MediaAction::Pause
            }
        }
        MediaKey::Next | MediaKey::Previous => {
            if next.key == before_key && !due {
                return None;
            }
            if pending.key == MediaKey::Next {
                MediaAction::Next
            } else {
                MediaAction::Previous
            }
        }
    };
    let fresh = match shown {
        Some(shown) if pending.shown => {
            shown.action != action
                || shown.key != next.key
                || shown.playing != next.playing()
                || (!shown.has_cover && next.track.cover.is_some())
        }
        _ => true,
    };
    fresh.then_some(action)
}

/// External/BT transport transitions, "Up next", or late art for the widget
/// on screen; `None` otherwise.
fn unasked_action(
    previous: Option<&Snapshot>,
    next: &Snapshot,
    shown: Option<&Shown>,
    now: Instant,
    now_ft: i64,
    returned_to_previous: bool,
    direct_interaction: bool,
) -> Option<MediaAction> {
    if let Some(shown) = shown
        && now.duration_since(shown.at) < LATE_ART
        && shown.key == next.key
        && !shown.has_cover
        && next.track.cover.is_some()
    {
        return Some(shown.action);
    }
    let previous = previous?;
    if previous.app != next.app {
        return None;
    }

    if previous.key != next.key {
        let near_end =
            previous.end > 0 && previous.position_at(now_ft) >= previous.end - NEAR_END;
        if previous.playing()
            && matches!(
                next.status,
                PlaybackStatus::Playing | PlaybackStatus::Changing
            )
        {
            if near_end {
                return Some(MediaAction::UpNext);
            }
            // Without a timeline there is no telling a skip in the player from
            // the end of a song; the playlist moving on is the likelier one
            // unless we observed an external skip back to the previous track.
            if previous.end <= 0 {
                if !direct_interaction && returned_to_previous {
                    return Some(MediaAction::Previous);
                }
                return Some(MediaAction::UpNext);
            }
        }
        if !direct_interaction
            && matches!(
                previous.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused
            )
            && matches!(
                next.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Changing
            )
        {
            return Some(if returned_to_previous {
                MediaAction::Previous
            } else {
                MediaAction::Next
            });
        }
        return None;
    }

    if direct_interaction {
        return None;
    }

    if previous.status == PlaybackStatus::Paused && next.playing() {
        return Some(MediaAction::Play);
    }
    if previous.playing() && next.status == PlaybackStatus::Paused {
        let ended = previous.end > 0
            && (previous.position_at(now_ft) >= previous.end - END_PAUSE_MARGIN
                || next.position >= previous.end - END_PAUSE_MARGIN);
        if !ended {
            return Some(MediaAction::Pause);
        }
        return None;
    }
    if previous.playing() && next.playing() {
        let timeline_refreshed =
            (next.updated > previous.updated && next.updated > 0) || next.position < previous.position;
        let prev_pos = previous.position_at(now_ft);
        if timeline_refreshed
            && previous.end > RESTART_MIN_DURATION
            && prev_pos >= RESTART_MIN_PREV_POS
            && prev_pos < previous.end - NEAR_END
            && next.position <= RESTART_MAX_NEW_POS
        {
            return Some(MediaAction::Previous);
        }
    }
    None
}

fn is_direct_player_interaction(session_app: &str) -> bool {
    if !crate::direct_input_was_recent(DIRECT_INPUT_SUPPRESS) {
        return false;
    }
    read_foreground_info().is_some_and(|fg| app_matches_foreground(session_app, &fg))
}

fn app_matches_foreground(session_app: &str, fg: &ForegroundInfo) -> bool {
    // Win11 Quick Settings media card & taskbar thumbnail hover controls.
    if fg
        .exe_name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case("shellexperiencehost.exe"))
        || fg.class_name.eq_ignore_ascii_case("TaskListThumbnailWnd")
    {
        return true;
    }

    let app = session_app.trim().to_ascii_lowercase();
    if app.is_empty() {
        return false;
    }
    let app_base = app.rsplit(['\\', '/']).next().unwrap_or(&app);
    let app_pfn = app
        .split_once('!')
        .map(|(pfn, _)| pfn)
        .filter(|pfn| !pfn.is_empty());

    let matches_aumid = |candidate: Option<&str>| -> bool {
        let Some(candidate) = candidate.map(|s| s.trim().to_ascii_lowercase()) else {
            return false;
        };
        if candidate.is_empty() {
            return false;
        }
        if candidate == app {
            return true;
        }
        let cand_pfn = candidate
            .split_once('!')
            .map(|(pfn, _)| pfn)
            .filter(|pfn| !pfn.is_empty());
        matches!((app_pfn, cand_pfn), (Some(a), Some(b)) if a == b)
    };
    if matches_aumid(fg.window_aumid.as_deref()) || matches_aumid(fg.package_aumid.as_deref()) {
        return true;
    }

    let Some(exe) = fg
        .exe_name
        .as_deref()
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
    else {
        return false;
    };
    let exe_stem = exe.strip_suffix(".exe").unwrap_or(&exe);
    if exe == app_base || exe_stem == app_base {
        return true;
    }
    if exe_stem.len() >= 3
        && let Some(rest) = app_base.strip_prefix(exe_stem)
        && rest
            .as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'.' | b'_' | b'-' | b'!' | b' '))
    {
        return true;
    }
    exe_stem.len() >= 4
        && app_base
            .split(['.', '_', '-', '!', ' '])
            .any(|segment| segment == exe_stem)
}

fn read_foreground_info() -> Option<ForegroundInfo> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let class_name = window_class_name(hwnd).unwrap_or_default();
    let mut window_aumid = window_app_id(hwnd);
    let pid = window_pid(hwnd);
    let mut package_aumid = pid.and_then(package_app_id);
    let mut exe_name = pid.and_then(process_exe_name);

    // UWP/Store players (e.g. Media Player) live inside ApplicationFrameHost;
    // inspect the hosted CoreWindow child to get the real app identity.
    if exe_name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case("applicationframehost.exe"))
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
        if let Some(child_pid) = window_pid(child).filter(|&child_pid| Some(child_pid) != pid) {
            if let Some(child_exe) = process_exe_name(child_pid) {
                exe_name = Some(child_exe);
            }
            if let Some(child_pkg) = package_app_id(child_pid) {
                package_aumid = Some(child_pkg);
            }
        }
        if window_aumid.is_none() {
            window_aumid = window_app_id(child);
        }
    }

    Some(ForegroundInfo {
        class_name,
        window_aumid,
        package_aumid,
        exe_name,
    })
}

fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    (pid != 0).then_some(pid)
}

fn window_class_name(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

fn window_app_id(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let value = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let text = PropVariantToBSTR(&value).ok()?.to_string();
        (!text.is_empty()).then_some(text)
    }
}

fn package_app_id(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 256];
        let mut len = buffer.len() as u32;
        let result = GetApplicationUserModelId(process, &mut len, PWSTR(buffer.as_mut_ptr()));
        let _ = CloseHandle(process);
        if result.0 != 0 {
            return None;
        }
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..end]);
        (!text.is_empty()).then_some(text)
    }
}

fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        let path = String::from_utf16_lossy(&buffer[..len as usize]);
        let name = path.rsplit(['\\', '/']).next()?.trim();
        (!name.is_empty()).then(|| name.to_string())
    }
}

fn show(next: &Snapshot, action: MediaAction) -> Shown {
    crate::show_music_osd(next.track.clone(), action);
    Shown {
        at: Instant::now(),
        action,
        key: next.key.clone(),
        playing: next.playing(),
        has_cover: next.track.cover.is_some(),
    }
}

fn publish(snapshot: Option<&Snapshot>) {
    let next = snapshot.map(|snapshot| (snapshot.track.clone(), snapshot.playing()));
    let changed = {
        let mut latest = LATEST.lock().unwrap();
        let changed = match (latest.as_ref(), next.as_ref()) {
            (Some((a, a_playing)), Some((b, b_playing))) => {
                a_playing != b_playing
                    || a.title != b.title
                    || a.artist != b.artist
                    || a.cover.is_some() != b.cover.is_some()
            }
            (None, None) => false,
            _ => true,
        };
        *latest = next;
        changed
    };
    if changed {
        crate::volume_osd::media_changed();
    }
}

fn subscribe(manager: &Manager, wake: &flume::Sender<Wake>) -> Vec<Subscription> {
    let Ok(sessions) = manager.GetSessions() else {
        return Vec::new();
    };
    sessions
        .into_iter()
        .filter_map(|session| {
            let playback_wake = wake.clone();
            let playback = session
                .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = playback_wake.send(Wake::Changed);
                    Ok(())
                }))
                .ok()?;
            let properties_wake = wake.clone();
            let properties =
                match session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = properties_wake.send(Wake::Changed);
                    Ok(())
                })) {
                    Ok(token) => token,
                    Err(_) => {
                        let _ = session.RemovePlaybackInfoChanged(playback);
                        return None;
                    }
                };
            let timeline_wake = wake.clone();
            let timeline = session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = timeline_wake.send(Wake::Changed);
                    Ok(())
                }))
                .ok();
            Some(Subscription {
                session,
                playback,
                properties,
                timeline,
            })
        })
        .collect()
}

fn unsubscribe(subscriptions: &mut Vec<Subscription>) {
    for subscription in subscriptions.drain(..) {
        let _ = subscription
            .session
            .RemovePlaybackInfoChanged(subscription.playback);
        let _ = subscription
            .session
            .RemoveMediaPropertiesChanged(subscription.properties);
        if let Some(timeline) = subscription.timeline {
            let _ = subscription
                .session
                .RemoveTimelinePropertiesChanged(timeline);
        }
    }
}

/// The session media keys control: the system's current one, or else any
/// that plays.
fn current_session(manager: &Manager) -> Option<Session> {
    if let Ok(session) = manager.GetCurrentSession() {
        return Some(session);
    }
    manager.GetSessions().ok()?.into_iter().find(|session| {
        session
            .GetPlaybackInfo()
            .and_then(|info| info.PlaybackStatus())
            .is_ok_and(|status| status == PlaybackStatus::Playing)
    })
}

fn read_current(manager: &Manager, cache: &mut CoverCache) -> Option<Snapshot> {
    let session = current_session(manager)?;
    let status = session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .unwrap_or(PlaybackStatus::Closed);
    let properties = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let clean = |text: windows::core::Result<windows::core::HSTRING>| {
        text.map(|text| {
            text.to_string_lossy()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
    };
    let mut title = clean(properties.Title());
    let mut artist = clean(properties.Artist());
    if artist.is_empty() {
        artist = clean(properties.AlbumArtist());
    }
    if title.is_empty() {
        if artist.is_empty() {
            return None;
        }
        title = std::mem::take(&mut artist);
    }
    let app = session
        .SourceAppUserModelId()
        .map(|id| id.to_string_lossy())
        .unwrap_or_default();
    let key = format!("{title}\u{1}{artist}");
    let cover_key = format!("{app}\u{1}{key}");
    // A player often publishes the art a moment after the title: keep asking
    // until it arrives.
    if cache.key != cover_key || cache.cover.is_none() {
        cache.cover = properties
            .Thumbnail()
            .ok()
            .and_then(|thumbnail| read_cover(&thumbnail));
        cache.key = cover_key;
    }
    let (position, end, updated) = session
        .GetTimelineProperties()
        .map(|timeline| {
            (
                timeline.Position().map(|span| span.Duration).unwrap_or(0),
                timeline.EndTime().map(|span| span.Duration).unwrap_or(0),
                timeline
                    .LastUpdatedTime()
                    .map(|time| time.UniversalTime)
                    .unwrap_or(0),
            )
        })
        .unwrap_or((0, 0, 0));
    Some(Snapshot {
        app,
        key,
        status,
        track: Arc::new(NowPlaying {
            title,
            artist,
            cover: cache.cover.clone(),
        }),
        position,
        end,
        updated,
    })
}

/// System time as FILETIME ticks, the clock `LastUpdatedTime` uses.
fn system_time() -> i64 {
    let time = unsafe { GetSystemTimeAsFileTime() };
    (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime)
}

fn read_cover(
    thumbnail: &windows::Storage::Streams::IRandomAccessStreamReference,
) -> Option<Arc<Image>> {
    let stream = thumbnail.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_THUMBNAIL_BYTES {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let decoded = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (width, height) = decoded.dimensions();
    let edge = width.min(height);
    if edge == 0 {
        return None;
    }
    // Video players hand out 16:9 frames; the widget's cover is square.
    let square = image::imageops::crop_imm(
        &decoded,
        (width - edge) / 2,
        (height - edge) / 2,
        edge,
        edge,
    )
    .to_image();
    let target = COVER_PX.min(edge);
    let square = if target == edge {
        square
    } else {
        image::imageops::resize(&square, target, target, image::imageops::FilterType::CatmullRom)
    };
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(square)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: i64 = 10_000_000;

    fn snap(
        app: &str,
        title: &str,
        status: PlaybackStatus,
        position_sec: i64,
        end_sec: i64,
        updated: i64,
    ) -> Snapshot {
        Snapshot {
            app: app.to_string(),
            key: format!("{title}\u{1}Artist"),
            status,
            track: Arc::new(NowPlaying {
                title: title.to_string(),
                artist: "Artist".to_string(),
                cover: None,
            }),
            position: position_sec * SEC,
            end: end_sec * SEC,
            updated,
        }
    }

    #[test]
    fn external_play_pause_triggers_without_direct_input() {
        let now = Instant::now();
        let playing = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 30, 180, 100 * SEC);
        let paused = snap("Spotify.exe", "Track A", PlaybackStatus::Paused, 32, 180, 102 * SEC);

        assert_eq!(
            unasked_action(Some(&playing), &paused, None, now, 102 * SEC, false, false),
            Some(MediaAction::Pause)
        );
        assert_eq!(
            unasked_action(Some(&paused), &playing, None, now, 104 * SEC, false, false),
            Some(MediaAction::Play)
        );
        assert_eq!(
            unasked_action(Some(&playing), &paused, None, now, 102 * SEC, false, true),
            None
        );
        assert_eq!(
            unasked_action(Some(&paused), &playing, None, now, 104 * SEC, false, true),
            None
        );
    }

    #[test]
    fn suppresses_auto_pause_at_end_of_track() {
        let now = Instant::now();
        let playing_near_end =
            snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 178, 180, 100 * SEC);
        let paused_at_end =
            snap("Spotify.exe", "Track A", PlaybackStatus::Paused, 180, 180, 102 * SEC);

        assert_eq!(
            unasked_action(
                Some(&playing_near_end),
                &paused_at_end,
                None,
                now,
                102 * SEC,
                false,
                false
            ),
            None
        );
    }

    #[test]
    fn mid_track_skip_distinguishes_next_previous_and_direct_click() {
        let now = Instant::now();
        let mut history = TrackHistory::default();

        let a = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 40, 180, 100 * SEC);
        let b = snap("Spotify.exe", "Track B", PlaybackStatus::Playing, 0, 200, 101 * SEC);
        let c = snap("Spotify.exe", "Track C", PlaybackStatus::Playing, 15, 210, 116 * SEC);

        let ret_b = history.record_transition(&b.app, &a.key, &b.key);
        assert!(!ret_b);
        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 101 * SEC, ret_b, false),
            Some(MediaAction::Next)
        );
        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 101 * SEC, ret_b, true),
            None
        );

        let ret_c = history.record_transition(&c.app, &b.key, &c.key);
        assert!(!ret_c);
        assert_eq!(
            unasked_action(Some(&b), &c, None, now, 116 * SEC, ret_c, false),
            Some(MediaAction::Next)
        );

        let c_mid = snap("Spotify.exe", "Track C", PlaybackStatus::Playing, 30, 210, 131 * SEC);
        let b_back = snap("Spotify.exe", "Track B", PlaybackStatus::Playing, 0, 200, 132 * SEC);
        let ret_back_b = history.record_transition(&b_back.app, &c_mid.key, &b_back.key);
        assert!(ret_back_b);
        assert_eq!(
            unasked_action(Some(&c_mid), &b_back, None, now, 132 * SEC, ret_back_b, false),
            Some(MediaAction::Previous)
        );

        let b_mid = snap("Spotify.exe", "Track B", PlaybackStatus::Playing, 20, 200, 152 * SEC);
        let a_back = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 0, 180, 153 * SEC);
        let ret_back_a = history.record_transition(&a_back.app, &b_mid.key, &a_back.key);
        assert!(ret_back_a);
        assert_eq!(
            unasked_action(Some(&b_mid), &a_back, None, now, 153 * SEC, ret_back_a, false),
            Some(MediaAction::Previous)
        );
    }

    #[test]
    fn natural_end_of_track_stays_up_next_even_in_two_song_loop() {
        let now = Instant::now();
        let mut history = TrackHistory::default();

        let a = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 175, 180, 100 * SEC);
        let b = snap("Spotify.exe", "Track B", PlaybackStatus::Playing, 0, 180, 105 * SEC);
        assert!(!history.record_transition(&b.app, &a.key, &b.key));
        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 105 * SEC, false, false),
            Some(MediaAction::UpNext)
        );

        let b_end = snap("Spotify.exe", "Track B", PlaybackStatus::Playing, 175, 180, 280 * SEC);
        let a_wrap = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 0, 180, 285 * SEC);
        let returned = history.record_transition(&a_wrap.app, &b_end.key, &a_wrap.key);
        assert!(returned);
        assert_eq!(
            unasked_action(Some(&b_end), &a_wrap, None, now, 285 * SEC, returned, false),
            Some(MediaAction::UpNext)
        );
    }

    #[test]
    fn same_track_restart_counts_as_previous_only_when_timeline_refreshed() {
        let now = Instant::now();
        let playing_30s = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 30, 180, 100 * SEC);
        let restarted = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 0, 180, 130 * SEC);
        assert_eq!(
            unasked_action(
                Some(&playing_30s),
                &restarted,
                None,
                now,
                130 * SEC,
                false,
                false
            ),
            Some(MediaAction::Previous)
        );
        assert_eq!(
            unasked_action(
                Some(&playing_30s),
                &restarted,
                None,
                now,
                130 * SEC,
                false,
                true
            ),
            None
        );

        // Stale timeline (same `updated` and `position == 0`) must not misfire as Previous.
        let stale_prev = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 0, 180, 100 * SEC);
        let stale_next = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 0, 180, 100 * SEC);
        assert_eq!(
            unasked_action(
                Some(&stale_prev),
                &stale_next,
                None,
                now,
                120 * SEC,
                false,
                false
            ),
            None
        );

        // Repeat-one looping from the end of a track is not Previous.
        let near_end = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 175, 180, 100 * SEC);
        assert_eq!(
            unasked_action(Some(&near_end), &restarted, None, now, 105 * SEC, false, false),
            None
        );
    }

    #[test]
    fn ignores_app_switches() {
        let now = Instant::now();
        let spotify = snap("Spotify.exe", "Track A", PlaybackStatus::Playing, 30, 180, 100 * SEC);
        let chrome = snap("Chrome", "Video B", PlaybackStatus::Playing, 5, 180, 101 * SEC);
        assert_eq!(
            unasked_action(Some(&spotify), &chrome, None, now, 101 * SEC, false, false),
            None
        );
    }

    #[test]
    fn matches_foreground_windows_across_uwp_win32_browsers_and_flyouts() {
        let spotify_win32 = ForegroundInfo {
            class_name: "Chrome_WidgetWin_1".to_string(),
            window_aumid: None,
            package_aumid: None,
            exe_name: Some("Spotify.exe".to_string()),
        };
        assert!(app_matches_foreground("Spotify.exe", &spotify_win32));
        assert!(app_matches_foreground("com.squirrel.Spotify.Spotify", &spotify_win32));

        let spotify_store = ForegroundInfo {
            class_name: "ApplicationFrameWindow".to_string(),
            window_aumid: None,
            package_aumid: Some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify".to_string()),
            exe_name: Some("Spotify.exe".to_string()),
        };
        assert!(app_matches_foreground(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            &spotify_store
        ));

        let chrome = ForegroundInfo {
            class_name: "Chrome_WidgetWin_1".to_string(),
            window_aumid: Some("Chrome".to_string()),
            package_aumid: None,
            exe_name: Some("chrome.exe".to_string()),
        };
        assert!(app_matches_foreground("Chrome", &chrome));
        assert!(app_matches_foreground("Chrome._crx_cinhimbnkkaeohfgghhklpknlkffjgod", &chrome));

        let firefox = ForegroundInfo {
            class_name: "MozillaWindowClass".to_string(),
            window_aumid: Some("308046B0AF4A39CB".to_string()),
            package_aumid: None,
            exe_name: Some("firefox.exe".to_string()),
        };
        assert!(app_matches_foreground("308046B0AF4A39CB", &firefox));

        let quick_settings = ForegroundInfo {
            class_name: "Windows.UI.Core.CoreWindow".to_string(),
            window_aumid: None,
            package_aumid: None,
            exe_name: Some("ShellExperienceHost.exe".to_string()),
        };
        assert!(app_matches_foreground("Spotify.exe", &quick_settings));

        let taskbar_thumb = ForegroundInfo {
            class_name: "TaskListThumbnailWnd".to_string(),
            window_aumid: None,
            package_aumid: None,
            exe_name: Some("explorer.exe".to_string()),
        };
        assert!(app_matches_foreground("Spotify.exe", &taskbar_thumb));

        let vscode = ForegroundInfo {
            class_name: "Chrome_WidgetWin_1".to_string(),
            window_aumid: None,
            package_aumid: None,
            exe_name: Some("Code.exe".to_string()),
        };
        assert!(!app_matches_foreground("Spotify.exe", &vscode));
        assert!(!app_matches_foreground("Chrome", &vscode));

        let desktop = ForegroundInfo {
            class_name: "Progman".to_string(),
            window_aumid: None,
            package_aumid: None,
            exe_name: Some("explorer.exe".to_string()),
        };
        assert!(!app_matches_foreground("Spotify.exe", &desktop));
    }
}
