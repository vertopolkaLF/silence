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
    collections::{HashMap, VecDeque},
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
            Com::{CoTaskMemFree, StructuredStorage::PropVariantToBSTR},
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
            },
            Shell::{
                FOLDERID_AppsFolder, IShellItem2, KF_FLAG_DEFAULT,
                PropertiesSystem::{IPropertyStore, PROPERTYKEY, SHGetPropertyStoreForWindow},
                SHCreateItemInKnownFolder, SHGetKnownFolderPath, SIGDN_NORMALDISPLAY,
            },
            WindowsAndMessaging::{
                FindWindowExW, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
            },
        },
    },
    core::{GUID, HSTRING, PCWSTR, PWSTR, w},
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

/// Maximum number of resolved GSMTC app identities kept in memory.
const APP_IDENTITY_CACHE_LIMIT: usize = 64;
/// How long a positive `shell:AppsFolder` lookup stays cached.
const APP_IDENTITY_HIT_TTL: Duration = Duration::from_secs(300);
/// How long a negative `shell:AppsFolder` lookup stays cached before retrying.
const APP_IDENTITY_MISS_TTL: Duration = Duration::from_secs(30);

/// `PKEY_AppUserModel_ID` without pulling in an extra Shell Win32 feature.
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};
/// `System.Link.TargetParsingPath` on `shell:AppsFolder` items.
const PKEY_LINK_TARGET_PARSING_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25),
    pid: 2,
};
/// `System.AppUserModel.PackageInstallPath` on `shell:AppsFolder` items.
const PKEY_APP_USER_MODEL_PACKAGE_INSTALL_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 15,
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
    Command(MediaKey, Instant),
    ShowNowPlaying,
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

/// Send a media transport command via GSMTC, falling back to a synthetic media key.
pub fn send_command(key: MediaKey) {
    start();
    if let Ok(wake) = WAKE.lock()
        && let Some(wake) = wake.as_ref()
    {
        let _ = wake.send(Wake::Command(key, Instant::now()));
    }
}

/// Explicitly show the current track on the music OSD regardless of event toggles.
pub fn show_now_playing() {
    start();
    if let Ok(wake) = WAKE.lock()
        && let Some(wake) = wake.as_ref()
    {
        let _ = wake.send(Wake::ShowNowPlaying);
    }
}

fn send_synthetic_media_key(key: MediaKey) {
    let vk = match key {
        MediaKey::PlayPause | MediaKey::Play | MediaKey::Pause => 0xB3u16,
        MediaKey::Next => 0xB0u16,
        MediaKey::Previous => 0xB1u16,
        MediaKey::Stop => 0xB2u16,
    };
    let make_input = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: crate::SILENCE_SYNTHETIC_KEY_EXTRA_INFO,
            },
        },
    };
    let inputs = [make_input(Default::default()), make_input(KEYEVENTF_KEYUP)];
    unsafe {
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn dispatch_media_command(manager: &Manager, key: MediaKey) {
    let sent = current_session(manager)
        .and_then(|session| {
            let op = match key {
                MediaKey::PlayPause => session.TryTogglePlayPauseAsync(),
                MediaKey::Play => session.TryPlayAsync(),
                MediaKey::Pause => session.TryPauseAsync(),
                MediaKey::Next => session.TrySkipNextAsync(),
                MediaKey::Previous => session.TrySkipPreviousAsync(),
                MediaKey::Stop => session.TryStopAsync(),
            };
            op.and_then(|op| op.get()).ok()
        })
        .unwrap_or(false);
    if !sent {
        send_synthetic_media_key(key);
    }
}

/// The current track and whether it plays, for previews and the volume OSD.
pub fn latest() -> Option<(Arc<NowPlaying>, bool)> {
    start();
    LATEST.lock().unwrap().clone()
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
    exe_path: Option<String>,
}

/// Identity resolved for a GSMTC `SourceAppUserModelId` via `shell:AppsFolder`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ResolvedAppInfo {
    target_path: Option<String>,
    install_path: Option<String>,
    display_name: Option<String>,
}

#[derive(Default)]
struct AppIdentityCache {
    entries: HashMap<String, (Instant, Option<ResolvedAppInfo>)>,
}

impl AppIdentityCache {
    fn resolve(&mut self, session_app: &str, now: Instant) -> Option<&ResolvedAppInfo> {
        let key = session_app.trim();
        if key.is_empty() {
            return None;
        }
        let fresh = self.entries.get(key).is_some_and(|(cached_at, info)| {
            let ttl = if info.is_some() {
                APP_IDENTITY_HIT_TTL
            } else {
                APP_IDENTITY_MISS_TTL
            };
            now.duration_since(*cached_at) < ttl
        });
        if !fresh {
            if self.entries.len() >= APP_IDENTITY_CACHE_LIMIT && !self.entries.contains_key(key) {
                self.entries.clear();
            }
            let resolved = resolve_app_identity(key);
            self.entries.insert(key.to_string(), (now, resolved));
        }
        self.entries.get(key).and_then(|(_, info)| info.as_ref())
    }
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
    let mut app_cache = AppIdentityCache::default();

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
        let mut force_show = false;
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
                Wake::Command(key, at) => {
                    pending = Some(PendingKey {
                        key,
                        at,
                        before: current
                            .as_ref()
                            .map(|snapshot| (snapshot.key.clone(), snapshot.playing())),
                        shown: false,
                    });
                    dispatch_media_command(&manager, key);
                }
                Wake::ShowNowPlaying => force_show = true,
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
        if force_show
            && let Some(snapshot) = next.as_ref()
        {
            crate::show_now_playing_osd(snapshot.track.clone(), snapshot.playing());
            shown = Some(Shown {
                at: now,
                action: if snapshot.playing() {
                    MediaAction::Play
                } else {
                    MediaAction::Pause
                },
                key: snapshot.key.clone(),
                playing: snapshot.playing(),
                has_cover: snapshot.track.cover.is_some(),
            });
        }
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
                let direct_interaction =
                    same_app && is_direct_player_interaction(&next.app, &mut app_cache, now);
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
            // unless direct player input just happened or we observed an
            // external skip back to the previous track.
            if previous.end <= 0 {
                if direct_interaction {
                    return None;
                }
                if returned_to_previous {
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

fn is_direct_player_interaction(
    session_app: &str,
    app_cache: &mut AppIdentityCache,
    now: Instant,
) -> bool {
    if !crate::direct_input_was_recent(DIRECT_INPUT_SUPPRESS) {
        return false;
    }
    let Some(fg) = read_foreground_info() else {
        return false;
    };
    if app_matches_foreground(session_app, &fg, None) {
        return true;
    }
    let resolved = app_cache.resolve(session_app, now);
    resolved.is_some() && app_matches_foreground(session_app, &fg, resolved)
}

unsafe fn take_co_task_pwstr(pwstr: PWSTR) -> Option<String> {
    if pwstr.is_null() {
        return None;
    }
    let text = unsafe { pwstr.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(pwstr.0 as _)) };
    text.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn expand_known_folder_path(app_id: &str) -> Option<String> {
    let rest = app_id.strip_prefix('{')?;
    let (guid_str, tail) = rest.split_once('}')?;
    let hex = guid_str.replace('-', "");
    if hex.len() != 32 {
        return None;
    }
    let guid = GUID::from_u128(u128::from_str_radix(&hex, 16).ok()?);
    let folder = unsafe { SHGetKnownFolderPath(&guid, KF_FLAG_DEFAULT, None) }.ok()?;
    let base = unsafe { take_co_task_pwstr(folder) }?;
    let base = base.trim_end_matches(['\\', '/']);
    let joined = if tail.is_empty() || tail.starts_with(['\\', '/']) {
        format!("{base}{tail}")
    } else {
        format!("{base}\\{tail}")
    };
    Some(joined)
}

fn resolve_app_identity(session_app: &str) -> Option<ResolvedAppInfo> {
    let trimmed = session_app.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut info = ResolvedAppInfo::default();
    let item_result = unsafe {
        SHCreateItemInKnownFolder::<_, IShellItem2>(
            &FOLDERID_AppsFolder,
            KF_FLAG_DEFAULT,
            &HSTRING::from(trimmed),
        )
    };
    if let Ok(item) = item_result {
        info.target_path = unsafe {
            item.GetString(&PKEY_LINK_TARGET_PARSING_PATH)
                .ok()
                .and_then(|pwstr| take_co_task_pwstr(pwstr))
        };
        info.install_path = unsafe {
            item.GetString(&PKEY_APP_USER_MODEL_PACKAGE_INSTALL_PATH)
                .ok()
                .and_then(|pwstr| take_co_task_pwstr(pwstr))
        };
        info.display_name = unsafe {
            item.GetDisplayName(SIGDN_NORMALDISPLAY)
                .ok()
                .and_then(|pwstr| take_co_task_pwstr(pwstr))
        };
    }
    if info.target_path.is_none() && trimmed.starts_with('{') {
        info.target_path = expand_known_folder_path(trimmed);
    }
    (info.target_path.is_some() || info.install_path.is_some() || info.display_name.is_some())
        .then_some(info)
}

fn normalize_windows_path(raw: &str) -> String {
    let mut path = raw.trim().trim_matches('"').trim().replace('/', "\\");
    if let Some(stripped) = path.strip_prefix("\\\\?\\") {
        path = stripped.to_string();
    }
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    path.to_lowercase()
}

fn path_file_name(normalized_path: &str) -> Option<&str> {
    normalized_path
        .rsplit('\\')
        .next()
        .filter(|name| !name.is_empty())
}

fn path_parent_dir(normalized_path: &str) -> Option<&str> {
    let (parent, _) = normalized_path.rsplit_once('\\')?;
    if parent.is_empty() {
        return None;
    }
    if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        return normalized_path.get(..3);
    }
    Some(parent)
}

fn path_is_inside_dir(normalized_path: &str, normalized_dir: &str) -> bool {
    if normalized_dir.is_empty() {
        return false;
    }
    if normalized_dir.ends_with('\\') {
        normalized_path.starts_with(normalized_dir)
    } else {
        normalized_path
            .strip_prefix(normalized_dir)
            .is_some_and(|rest| rest.starts_with('\\'))
    }
}

fn is_generic_launcher_exe(exe: &str) -> bool {
    matches!(
        exe,
        "update.exe"
            | "launcher.exe"
            | "explorer.exe"
            | "rundll32.exe"
            | "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "conhost.exe"
            | "wscript.exe"
            | "cscript.exe"
            | "java.exe"
            | "javaw.exe"
            | "python.exe"
            | "pythonw.exe"
            | "electron.exe"
    ) || exe.ends_with("_proxy.exe")
}

fn is_app_specific_dir(normalized_dir: &str) -> bool {
    if normalized_dir.is_empty() || normalized_dir.len() <= 3 || normalized_dir.ends_with(':') {
        return false;
    }
    let Some(last) = path_file_name(normalized_dir) else {
        return false;
    };
    !matches!(
        last,
        "windows"
            | "system32"
            | "syswow64"
            | "program files"
            | "program files (x86)"
            | "programs"
            | "local"
            | "roaming"
            | "appdata"
            | "desktop"
            | "downloads"
            | "documents"
            | "users"
            | "temp"
            | "tmp"
            | "windowsapps"
            | "common files"
    )
}

fn app_matches_foreground(
    session_app: &str,
    fg: &ForegroundInfo,
    resolved: Option<&ResolvedAppInfo>,
) -> bool {
    // Win11 Quick Settings media card & taskbar thumbnail hover controls.
    if fg
        .exe_name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case("shellexperiencehost.exe"))
        || fg.class_name.eq_ignore_ascii_case("TaskListThumbnailWnd")
    {
        return true;
    }

    let app = session_app.trim().to_lowercase();
    if app.is_empty() {
        return false;
    }
    let app_base = app.rsplit(['\\', '/']).next().unwrap_or(&app);
    let app_pfn = app
        .split_once('!')
        .map(|(pfn, _)| pfn)
        .filter(|pfn| !pfn.is_empty());

    let matches_aumid = |candidate: Option<&str>| -> bool {
        let Some(candidate) = candidate.map(|s| s.trim().to_lowercase()) else {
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

    let fg_path = fg
        .exe_path
        .as_deref()
        .map(normalize_windows_path)
        .filter(|path| !path.is_empty());
    let fg_exe = fg
        .exe_name
        .as_deref()
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty())
        .or_else(|| fg_path.as_deref().and_then(path_file_name).map(str::to_string));
    let fg_stem = fg_exe
        .as_deref()
        .map(|exe| exe.strip_suffix(".exe").unwrap_or(exe));

    if let Some(info) = resolved {
        if let Some(raw_target) = info.target_path.as_deref() {
            let target_path = normalize_windows_path(raw_target);
            if !target_path.is_empty() {
                if fg_path.as_deref() == Some(target_path.as_str()) {
                    return true;
                }
                if let Some(target_exe) = path_file_name(&target_path) {
                    let target_dir = path_parent_dir(&target_path);
                    if !is_generic_launcher_exe(target_exe)
                        && fg_exe.as_deref() == Some(target_exe)
                    {
                        return true;
                    }
                    if let Some(browser_stem) = target_exe.strip_suffix("_proxy.exe")
                        && !browser_stem.is_empty()
                        && target_dir.is_some()
                        && fg_path.as_deref().and_then(path_parent_dir) == target_dir
                        && fg_stem == Some(browser_stem)
                    {
                        return true;
                    }
                    if target_exe == "update.exe"
                        && let Some(dir) = target_dir
                        && is_app_specific_dir(dir)
                        && fg_path
                            .as_deref()
                            .is_some_and(|path| path_is_inside_dir(path, dir))
                    {
                        return true;
                    }
                }
            }
        }

        if let Some(raw_install) = info.install_path.as_deref() {
            let install_dir = normalize_windows_path(raw_install);
            if !install_dir.is_empty()
                && fg_path
                    .as_deref()
                    .is_some_and(|path| path_is_inside_dir(path, &install_dir))
            {
                return true;
            }
        }

        if let Some(raw_display) = info.display_name.as_deref() {
            let display_name = raw_display.trim().to_lowercase();
            if display_name.chars().count() >= 3 && fg_stem == Some(display_name.as_str()) {
                return true;
            }
        }
    }

    let normalized_app = normalize_windows_path(session_app);
    if !normalized_app.is_empty() && fg_path.as_deref() == Some(normalized_app.as_str()) {
        return true;
    }

    let (Some(exe), Some(exe_stem)) = (fg_exe.as_deref(), fg_stem) else {
        return false;
    };
    if exe == app_base || exe_stem == app_base {
        return true;
    }
    if exe_stem.chars().count() >= 3
        && let Some(rest) = app_base.strip_prefix(exe_stem)
        && rest
            .as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'.' | b'_' | b'-' | b'!' | b' '))
    {
        return true;
    }
    exe_stem.chars().count() >= 4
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
    let mut exe_path = pid.and_then(process_exe_path);
    let mut exe_name = exe_path.as_deref().and_then(exe_name_from_path);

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
            if let Some(child_path) = process_exe_path(child_pid) {
                exe_name = exe_name_from_path(&child_path);
                exe_path = Some(child_path);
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
        exe_path,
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

fn process_exe_path(pid: u32) -> Option<String> {
    let path = crate::process_image_path(pid)?;
    let text = path.to_string_lossy().trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn exe_name_from_path(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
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
    let png = cover_png(&bytes)?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

fn cover_png(bytes: &[u8]) -> Option<Vec<u8>> {
    use image::DynamicImage;

    let square = match image::load_from_memory(bytes).ok()? {
        // RGB8 only needs an opaque alpha channel. Add it at thumbnail size.
        DynamicImage::ImageRgb8(rgb) => DynamicImage::ImageRgb8(cover_square(rgb)?).into_rgba8(),
        decoded => cover_square(decoded.into_rgba8())?,
    };
    let mut png = Vec::new();
    DynamicImage::ImageRgba8(square)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

fn cover_square<P: image::Pixel<Subpixel = u8> + 'static>(
    decoded: image::ImageBuffer<P, Vec<u8>>,
) -> Option<image::ImageBuffer<P, Vec<u8>>> {
    let (width, height) = decoded.dimensions();
    let edge = width.min(height);
    if edge == 0 {
        return None;
    }
    if width == height && edge <= COVER_PX {
        return Some(decoded);
    }
    // Video players hand out 16:9 frames; the widget's cover is square.
    let square = image::imageops::crop_imm(
        &decoded,
        (width - edge) / 2,
        (height - edge) / 2,
        edge,
        edge,
    );
    // Resize the borrowed crop directly to avoid another full-size pixel buffer.
    Some(if edge <= COVER_PX {
        square.to_image()
    } else {
        image::imageops::resize(
            &*square,
            COVER_PX,
            COVER_PX,
            image::imageops::FilterType::CatmullRom,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: i64 = 10_000_000;

    #[test]
    fn cover_matches_owned_center_crop_byte_for_byte() {
        use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage, imageops};

        fn png(image: &DynamicImage) -> Vec<u8> {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, ImageFormat::Png).unwrap();
            bytes.into_inner()
        }

        for (w, h) in [
            (1, 1),
            (17, 8),
            (8, 17),
            (192, 192),
            (193, 193),
            (405, 224),
            (224, 405),
        ] {
            let rgba = DynamicImage::ImageRgba8(RgbaImage::from_fn(w, h, |x, y| {
                Rgba([x as u8, y as u8, (x ^ y) as u8, (3 * x + 7 * y) as u8])
            }));
            for source in [DynamicImage::ImageRgb8(rgba.to_rgb8()), rgba] {
                let edge = w.min(h);
                let mut expected = source
                    .to_rgba8()
                    .view((w - edge) / 2, (h - edge) / 2, edge, edge)
                    .to_image();
                if edge > COVER_PX {
                    expected = imageops::resize(
                        &expected,
                        COVER_PX,
                        COVER_PX,
                        imageops::FilterType::CatmullRom,
                    );
                }
                let actual = cover_png(&png(&source)).unwrap();
                assert!(
                    actual == png(&DynamicImage::ImageRgba8(expected)),
                    "{w}x{h} {:?}",
                    source.color()
                );
            }
        }
    }

    #[test]
    fn cover_rejects_truncated_png() {
        assert!(cover_png(b"\x89PNG\r\n\x1a\n").is_none());
    }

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

    fn fg_with_exe(class_name: &str, exe_name: Option<&str>, exe_path: Option<&str>) -> ForegroundInfo {
        ForegroundInfo {
            class_name: class_name.to_string(),
            window_aumid: None,
            package_aumid: None,
            exe_name: exe_name.map(str::to_string),
            exe_path: exe_path.map(str::to_string),
        }
    }

    #[test]
    fn matches_foreground_windows_across_uwp_win32_browsers_and_flyouts() {
        let spotify_win32 = fg_with_exe("Chrome_WidgetWin_1", Some("Spotify.exe"), None);
        assert!(app_matches_foreground("Spotify.exe", &spotify_win32, None));
        assert!(app_matches_foreground("com.squirrel.Spotify.Spotify", &spotify_win32, None));

        let spotify_store = ForegroundInfo {
            class_name: "ApplicationFrameWindow".to_string(),
            window_aumid: None,
            package_aumid: Some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify".to_string()),
            exe_name: Some("Spotify.exe".to_string()),
            exe_path: None,
        };
        assert!(app_matches_foreground(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            &spotify_store,
            None
        ));

        let chrome = ForegroundInfo {
            class_name: "Chrome_WidgetWin_1".to_string(),
            window_aumid: Some("Chrome".to_string()),
            package_aumid: None,
            exe_name: Some("chrome.exe".to_string()),
            exe_path: None,
        };
        assert!(app_matches_foreground("Chrome", &chrome, None));
        assert!(app_matches_foreground(
            "Chrome._crx_cinhimbnkkaeohfgghhklpknlkffjgod",
            &chrome,
            None
        ));

        let firefox = ForegroundInfo {
            class_name: "MozillaWindowClass".to_string(),
            window_aumid: Some("308046B0AF4A39CB".to_string()),
            package_aumid: None,
            exe_name: Some("firefox.exe".to_string()),
            exe_path: None,
        };
        assert!(app_matches_foreground("308046B0AF4A39CB", &firefox, None));

        let quick_settings = fg_with_exe("Windows.UI.Core.CoreWindow", Some("ShellExperienceHost.exe"), None);
        assert!(app_matches_foreground("Spotify.exe", &quick_settings, None));

        let taskbar_thumb = fg_with_exe("TaskListThumbnailWnd", Some("explorer.exe"), None);
        assert!(app_matches_foreground("Spotify.exe", &taskbar_thumb, None));

        let vscode = fg_with_exe("Chrome_WidgetWin_1", Some("Code.exe"), None);
        assert!(!app_matches_foreground("Spotify.exe", &vscode, None));
        assert!(!app_matches_foreground("Chrome", &vscode, None));

        let desktop = fg_with_exe("Progman", Some("explorer.exe"), None);
        assert!(!app_matches_foreground("Spotify.exe", &desktop, None));
    }

    #[test]
    fn matches_resolved_win32_and_cyrillic_apps_without_false_positives() {
        let yandex_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("Яндекс Музыка.exe"),
            Some("C:\\Users\\leo\\AppData\\Local\\Programs\\YandexMusic\\Яндекс Музыка.exe"),
        );
        assert!(!app_matches_foreground("ru.yandex.desktop.music", &yandex_fg, None));

        let yandex_resolved = ResolvedAppInfo {
            target_path: Some(
                "C:\\Users\\leo\\AppData\\Local\\Programs\\YandexMusic\\яндекс музыка.exe"
                    .to_string(),
            ),
            install_path: None,
            display_name: Some("ЯНДЕКС МУЗЫКА".to_string()),
        };
        assert!(app_matches_foreground(
            "ru.yandex.desktop.music",
            &yandex_fg,
            Some(&yandex_resolved)
        ));

        let yandex_upper_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("ЯНДЕКС МУЗЫКА.EXE"),
            Some("c:/users/leo/appdata/local/programs/yandexmusic/ЯНДЕКС МУЗЫКА.EXE"),
        );
        assert!(app_matches_foreground(
            "ru.yandex.desktop.music",
            &yandex_upper_fg,
            Some(&yandex_resolved)
        ));

        for unrelated_exe in ["Code.exe", "Discord.exe", "cs2.exe"] {
            let unrelated = fg_with_exe(
                "Chrome_WidgetWin_1",
                Some(unrelated_exe),
                Some(&format!("C:\\Apps\\{unrelated_exe}")),
            );
            assert!(!app_matches_foreground(
                "ru.yandex.desktop.music",
                &unrelated,
                Some(&yandex_resolved)
            ));
        }

        let desktop_file_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("foo.exe"),
            Some("C:\\Users\\u\\Desktop\\foo.exe"),
        );
        assert!(!app_matches_foreground(
            "ru.yandex.desktop.music",
            &desktop_file_fg,
            Some(&yandex_resolved)
        ));
    }

    #[test]
    fn matches_resolved_target_paths_for_browsers_aimp_squirrel_pwa_and_msix() {
        let yandex_browser_resolved = ResolvedAppInfo {
            target_path: Some(
                "C:\\Program Files\\Yandex\\YandexBrowser\\Application\\browser.exe".to_string(),
            ),
            install_path: None,
            display_name: Some("Yandex".to_string()),
        };
        let yandex_browser_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("browser.exe"),
            Some("C:\\Program Files\\Yandex\\YandexBrowser\\Application\\browser.exe"),
        );
        assert!(app_matches_foreground(
            "Yandex.NPH52775ZGXU2ACKKKBNCQOAV4",
            &yandex_browser_fg,
            Some(&yandex_browser_resolved)
        ));

        let aimp_resolved = ResolvedAppInfo {
            target_path: Some("C:\\Program Files (x86)\\AIMP\\AIMP.exe".to_string()),
            install_path: None,
            display_name: Some("AIMP".to_string()),
        };
        let aimp_fg = fg_with_exe(
            "TAIMPMainForm",
            Some("AIMP.exe"),
            Some("C:\\Program Files (x86)\\AIMP\\AIMP.exe"),
        );
        assert!(app_matches_foreground(
            "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}\\AIMP\\AIMP.exe",
            &aimp_fg,
            Some(&aimp_resolved)
        ));

        // Squirrel Update.exe launcher matches app-specific folder only.
        let discord_resolved = ResolvedAppInfo {
            target_path: Some("C:\\Users\\leo\\AppData\\Local\\Discord\\Update.exe".to_string()),
            install_path: None,
            display_name: Some("Discord".to_string()),
        };
        let discord_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("Discord.exe"),
            Some("C:\\Users\\leo\\AppData\\Local\\Discord\\app-1.0.9165\\Discord.exe"),
        );
        assert!(app_matches_foreground(
            "com.squirrel.Discord.Discord",
            &discord_fg,
            Some(&discord_resolved)
        ));
        let generic_update_resolved = ResolvedAppInfo {
            target_path: Some("C:\\Program Files\\Update.exe".to_string()),
            install_path: None,
            display_name: None,
        };
        let other_program_fg = fg_with_exe(
            "Window",
            Some("Other.exe"),
            Some("C:\\Program Files\\OtherApp\\Other.exe"),
        );
        assert!(!app_matches_foreground(
            "com.squirrel.Generic.App",
            &other_program_fg,
            Some(&generic_update_resolved)
        ));

        // Chromium PWA proxy matches sibling browser binary in the same dir only.
        let pwa_resolved = ResolvedAppInfo {
            target_path: Some(
                "C:\\Program Files\\Google\\Chrome\\Application\\chrome_proxy.exe".to_string(),
            ),
            install_path: None,
            display_name: Some("YouTube Music".to_string()),
        };
        let pwa_app_id = "WebApp._crx_cinhimbnkkaeohfgghhklpknlkffjgod";
        let chrome_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("chrome.exe"),
            Some("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"),
        );
        assert!(app_matches_foreground(pwa_app_id, &chrome_fg, Some(&pwa_resolved)));
        let same_dir_other_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("other.exe"),
            Some("C:\\Program Files\\Google\\Chrome\\Application\\other.exe"),
        );
        assert!(!app_matches_foreground(
            pwa_app_id,
            &same_dir_other_fg,
            Some(&pwa_resolved)
        ));
        let other_dir_chrome_fg = fg_with_exe(
            "Chrome_WidgetWin_1",
            Some("chrome.exe"),
            Some("D:\\Portable\\Chrome\\chrome.exe"),
        );
        assert!(!app_matches_foreground(
            pwa_app_id,
            &other_dir_chrome_fg,
            Some(&pwa_resolved)
        ));

        // MSIX install_path enforces path-component boundaries.
        let msix_resolved = ResolvedAppInfo {
            target_path: None,
            install_path: Some("C:\\Program Files\\WindowsApps\\App_1.0".to_string()),
            display_name: None,
        };
        let msix_fg = fg_with_exe(
            "ApplicationFrameWindow",
            Some("app.exe"),
            Some("C:\\Program Files\\WindowsApps\\App_1.0\\app.exe"),
        );
        assert!(app_matches_foreground("App_pkg!App", &msix_fg, Some(&msix_resolved)));
        let msix_sibling_fg = fg_with_exe(
            "ApplicationFrameWindow",
            Some("other.exe"),
            Some("C:\\Program Files\\WindowsApps\\App_1.0_extra\\other.exe"),
        );
        assert!(!app_matches_foreground(
            "App_pkg!App",
            &msix_sibling_fg,
            Some(&msix_resolved)
        ));

        // Display name fallback when target_path and install_path are absent.
        let display_only = ResolvedAppInfo {
            target_path: None,
            install_path: None,
            display_name: Some("Яндекс Музыка".to_string()),
        };
        let exe_only_fg = fg_with_exe("Chrome_WidgetWin_1", Some("яндекс музыка.exe"), None);
        assert!(app_matches_foreground(
            "ru.yandex.desktop.music",
            &exe_only_fg,
            Some(&display_only)
        ));
        let unrelated_exe_only = fg_with_exe("Chrome_WidgetWin_1", Some("Code.exe"), None);
        assert!(!app_matches_foreground(
            "ru.yandex.desktop.music",
            &unrelated_exe_only,
            Some(&display_only)
        ));
    }

    #[test]
    fn suppresses_up_next_on_direct_click_without_timeline() {
        let now = Instant::now();
        let a = snap("ru.yandex.desktop.music", "Track A", PlaybackStatus::Playing, 0, 0, 0);
        let b = snap("ru.yandex.desktop.music", "Track B", PlaybackStatus::Playing, 0, 0, 0);

        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 100 * SEC, false, true),
            None
        );
        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 100 * SEC, true, true),
            None
        );
        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 100 * SEC, false, false),
            Some(MediaAction::UpNext)
        );
        assert_eq!(
            unasked_action(Some(&a), &b, None, now, 100 * SEC, true, false),
            Some(MediaAction::Previous)
        );
    }
}
