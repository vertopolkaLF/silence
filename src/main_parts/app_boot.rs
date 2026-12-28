pub(crate) fn set_settings_hotkey_recording(recording: bool) {
    let was_recording = SETTINGS_HOTKEY_RECORDING.swap(recording, Ordering::Relaxed);
    if recording != was_recording {
        SETTINGS_MOUSE_HELD.lock().unwrap().clear();
        SETTINGS_MOUSE_PRESSED_SHORTCUT.lock().unwrap().take();
    }
}

pub(crate) fn take_settings_alt_space_recorded() -> bool {
    SETTINGS_ALT_SPACE_RECORDED.swap(false, Ordering::Relaxed)
}

pub(crate) fn set_settings_gamepad_recording(recording: bool) {
    let was_recording = SETTINGS_GAMEPAD_RECORDING.swap(recording, Ordering::Relaxed);
    if recording != was_recording {
        SETTINGS_GAMEPAD_HELD.lock().unwrap().clear();
    }
    if recording {
        ensure_gamepad_monitors(false);
    }
}

pub(crate) fn settings_gamepad_held_inputs() -> Vec<GamepadInput> {
    let mut inputs = SETTINGS_GAMEPAD_HELD
        .lock()
        .unwrap()
        .iter()
        .copied()
        .collect::<Vec<_>>();
    inputs.sort_by_key(|input| input.label());
    inputs
}

pub(crate) fn settings_mouse_held_buttons() -> Vec<u32> {
    SETTINGS_MOUSE_HELD.lock().unwrap().clone()
}

pub(crate) fn take_settings_mouse_pressed_shortcut() -> Option<Shortcut> {
    SETTINGS_MOUSE_PRESSED_SHORTCUT.lock().unwrap().take()
}

fn has_alt_space_hotkey() -> bool {
    STATE
        .lock()
        .unwrap()
        .hotkeys
        .iter()
        .filter(|hotkey| hotkey.gamepad.is_none())
        .any(|hotkey| shortcut_is_alt_space(&hotkey.shortcut))
}

fn shortcut_is_alt_space(shortcut: &Shortcut) -> bool {
    shortcut.alt && !shortcut.ctrl && !shortcut.shift && !shortcut.win && shortcut.vk == 0x20
}

/// Debug preview only: puts the settings window at a screen rectangle (in
/// pixels) and shows it on top without taking focus.
pub(crate) fn show_settings_preview_window(hwnd: isize, x: i32, y: i32, width: i32, height: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetWindowPos, ShowWindow,
    };
    // From another thread, so the resize reaches GPUI through its message
    // loop instead of re-entering it while the window is being set up.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        let hwnd = HWND(hwnd as *mut c_void);
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    });
}

/// Destroys the settings window while its DirectComposition visual is still
/// alive so Windows DWM plays the native close animation without flashing.
pub(crate) fn close_settings_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, IsWindow};
    let hwnd = HWND(hwnd as *mut c_void);
    unsafe {
        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

pub(crate) fn install_settings_window_guard(hwnd: isize, mica_enabled: bool) {
    if hwnd == 0 || SETTINGS_ORIGINAL_WNDPROC.load(Ordering::Relaxed) != 0 {
        return;
    }

    SETTINGS_MICA_ENABLED.store(mica_enabled, Ordering::Relaxed);
    apply_settings_backdrop(HWND(hwnd as *mut c_void), mica_enabled);

    let previous = unsafe {
        SetWindowLongPtrW(
            HWND(hwnd as *mut c_void),
            GWL_WNDPROC,
            settings_window_proc as *const () as WindowLongPtrValue,
        )
    };
    if previous != 0 {
        SETTINGS_ORIGINAL_WNDPROC.store(previous as isize, Ordering::Relaxed);
    }
}

/// Tells the tray and the settings window that `config.json` changed, so
/// each reloads immediately instead of waiting for its fallback check.
pub(crate) fn notify_config_changed() {
    let title = wide(SETTINGS_WINDOW_TITLE);
    let settings = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) }
        .ok()
        .filter(|hwnd| !hwnd.0.is_null());
    for hwnd in [hidden_window(), settings].into_iter().flatten() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_CONFIG_CHANGED, WPARAM(0), LPARAM(0));
        }
    }
}

/// Tells the open settings window that an endpoint's properties changed.
pub(crate) fn notify_settings_device_properties_changed() {
    let title = wide(SETTINGS_WINDOW_TITLE);
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) }
        && !hwnd.0.is_null()
    {
        unsafe {
            let _ = PostMessageW(hwnd, WM_DEVICE_PROPERTIES_CHANGED, WPARAM(0), LPARAM(0));
        }
    }
}

/// Settings "Move OSD" toggle.
pub(crate) fn request_volume_osd_positioning(active: bool) {
    if let Some(hwnd) = hidden_window() {
        unsafe {
            let _ = PostMessageW(
                hwnd,
                WM_VOLUME_OSD_POSITIONING,
                WPARAM(usize::from(active)),
                LPARAM(0),
            );
        }
    }
}

/// Mute/endpoint callbacks for the settings window, posted to its procedure.
pub(crate) fn register_settings_audio_notifications(hwnd: isize) {
    ensure_audio_notification_registration_for(HWND(hwnd as *mut c_void));
}

pub(crate) fn rebind_settings_audio_notifications() {
    AUDIO_NOTIFICATION_REGISTRATION.with(|registration| {
        if let Some(registration) = registration.borrow_mut().as_mut() {
            if let Err(err) = registration.rebind_indicator_capture_volume() {
                eprintln!("failed to rebind settings mute notifications: {err:?}");
            }
        }
    });
    // Keep the settings-process callback attached. Do not publish tray/OSD events here.
    let _ = rebind_output_volume_for_message();
}

pub(crate) fn watch_settings_device_properties(id: Option<&str>) {
    AUDIO_NOTIFICATION_REGISTRATION.with(|registration| {
        if let Some(registration) = registration.borrow_mut().as_mut()
            && let Err(err) = registration.watch_properties_volume(id)
        {
            eprintln!("failed to watch device properties: {err:#}");
        }
    });
}

pub(crate) fn set_settings_mica_enabled(enabled: bool) {
    let enabled = enabled && settings_mica_available();
    SETTINGS_MICA_ENABLED.store(enabled, Ordering::Relaxed);
    let title = wide(SETTINGS_WINDOW_TITLE);
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) } {
        apply_settings_backdrop(hwnd, enabled);
    }
}

fn apply_settings_backdrop(hwnd: HWND, enabled: bool) {
    let enabled = enabled && settings_mica_available();
    unsafe {
        let use_dark_mode = 1_i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &use_dark_mode as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );

        let backdrop = if enabled {
            DWMSBT_MAINWINDOW
        } else {
            DWMSBT_NONE
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );

        let mica_enabled = if enabled { 1_i32 } else { 0_i32 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_MICA_EFFECT,
            &mica_enabled as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );
    }
}

unsafe extern "system" fn settings_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SYSCOMMAND && (wparam.0 & 0xfff0) == SC_KEYMENU as usize {
        if SETTINGS_HOTKEY_RECORDING.load(Ordering::Relaxed) {
            SETTINGS_ALT_SPACE_RECORDED.store(true, Ordering::Relaxed);
            return LRESULT(0);
        }
        if has_alt_space_hotkey() {
            return LRESULT(0);
        }
    }

    // Raw virtual-key codes while a shortcut is being recorded. They never
    // reach GPUI, so Tab/Alt/F10 cannot move focus or open system menus.
    if SETTINGS_HOTKEY_RECORDING.load(Ordering::Relaxed)
        && matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
    {
        settings_ui::live::push_key(settings_ui::live::RawKey {
            vk: wparam.0 as u32,
            extended: (lparam.0 >> 24) & 1 == 1,
            down: matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN),
        });
        return LRESULT(0);
    }

    match msg {
        WM_AUDIO_MUTE_STATE_CHANGED => {
            settings_ui::live::push(settings_ui::live::LiveEvent::MuteChanged);
            return LRESULT(0);
        }
        WM_AUDIO_ENDPOINT_CHANGED | WM_OUTPUT_NAMES_CHANGED => {
            settings_ui::live::push(settings_ui::live::LiveEvent::EndpointsChanged);
            return LRESULT(0);
        }
        WM_OUTPUT_DEVICE_CHANGED => {
            let _ = rebind_output_volume_for_message();
            settings_ui::live::push(settings_ui::live::LiveEvent::EndpointsChanged);
            return LRESULT(0);
        }
        WM_OUTPUT_VOLUME_CHANGED | WM_DEVICE_PROPERTIES_CHANGED => {
            settings_ui::live::push(settings_ui::live::LiveEvent::DevicePropertiesChanged);
            return LRESULT(0);
        }
        WM_CONFIG_CHANGED => {
            settings_ui::live::push(settings_ui::live::LiveEvent::ConfigChanged);
            return LRESULT(0);
        }
        WM_UPDATE_NOW => {
            settings_ui::live::push(settings_ui::live::LiveEvent::OpenAbout);
            return LRESULT(0);
        }
        WM_OPEN_DEVICES => {
            settings_ui::live::push(settings_ui::live::LiveEvent::OpenDevices);
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE => settings_ui::live::push(settings_ui::live::LiveEvent::DisplaysChanged),
        _ => {}
    }

    let refresh_backdrop = matches!(
        msg,
        WM_DWMCOMPOSITIONCHANGED
            | WM_DISPLAYCHANGE
            | WM_DPICHANGED
            | WM_SETTINGCHANGE
            | WM_THEMECHANGED
            | WM_WINDOWPOSCHANGED
    );

    let previous = SETTINGS_ORIGINAL_WNDPROC.load(Ordering::Relaxed);
    let result = if previous == 0 {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    } else {
        let previous: WNDPROC = unsafe { std::mem::transmute(previous) };
        unsafe { CallWindowProcW(previous, hwnd, msg, wparam, lparam) }
    };

    if refresh_backdrop {
        apply_settings_backdrop(hwnd, SETTINGS_MICA_ENABLED.load(Ordering::Relaxed));
    }

    result
}

struct AudioEngine {
    cached_sounds: Vec<(String, SamplesBuffer)>,
    preview_sink: Option<ActiveSink>,
}

#[cfg(test)]
mod sound_cache_tests {
    use super::*;

    fn clip(samples: usize) -> SamplesBuffer {
        SamplesBuffer::new(2.try_into().unwrap(), 48000.try_into().unwrap(), vec![0.25; samples])
    }

    #[test]
    fn hit_refreshes_lru_without_reading_or_advancing_other_cursors() {
        let mut engine = AudioEngine::new().unwrap();
        for i in 0..8 {
            engine.cache_sound(i.to_string(), clip(96));
        }
        let mut active = engine.decoded_sound("0".into(), || -> Result<Vec<u8>> {
            panic!("cache hit read the asset")
        }).unwrap();
        assert_eq!(active.next(), Some(0.25));
        engine.cache_sound("8".into(), clip(96));
        assert_eq!(engine.cached_sounds[0].0, "2");
        let cached = &engine.cached_sounds[6].1;
        assert_eq!(cached.len(), 96);
        assert_eq!(cached.channels().get(), 2);
        assert_eq!(cached.sample_rate().get(), 48000);
        assert_eq!(cached.total_duration(), Some(Duration::from_millis(1)));
    }

    #[test]
    fn replacement_releases_old_version_but_active_cursor_survives() {
        let mut engine = AudioEngine::new().unwrap();
        let mut active = clip(96000);
        engine.cache_sound("custom:C:/a:8:1".into(), active.clone());
        engine.cache_sound("custom:C:/b:8:1".into(), clip(96));
        engine.cache_sound("custom:C:/a:8:2".into(), clip(48));
        assert_eq!(engine.cached_sounds.len(), 2);
        assert_eq!(engine.cached_sounds[0].0, "custom:C:/b:8:1");
        assert_eq!(engine.cached_sounds[1].1.len(), 48);
        assert_eq!(active.next(), Some(0.25));
        assert_eq!(active.len(), 95999);
    }

    #[test]
    fn stress_preview_churn_preserves_three_large_cues_and_bounds_pcm() {
        let mut engine = AudioEngine::new().unwrap();
        for i in 0..16 {
            engine.cache_sound(format!("large{i}"), clip(262144));
        }
        for i in 0..512 {
            engine.cache_sound(i.to_string(), clip(65536));
        }
        let bytes = engine.cached_sounds.iter()
            .map(|(_, sound)| sound.len() * std::mem::size_of::<rodio::Sample>())
            .sum::<usize>();
        assert_eq!(engine.cached_sounds.len(), 11);
        for key in ["large13", "large14", "large15"].into_iter().cycle().take(9) {
            engine.decoded_sound(key.into(), || -> Result<Vec<u8>> {
                panic!("reread an active microphone or volume sound")
            }).unwrap();
        }
        assert_eq!(bytes, 5 * 1024 * 1024);
        eprintln!("528 clips, 144 MiB decoded, {bytes} PCM bytes retained");
    }
}

struct ActiveSink {
    _sink: MixerDeviceSink,
    finishes_at: Instant,
}

static SOUND_PLAYBACK_TX: std::sync::OnceLock<flume::Sender<(SamplesBuffer, f32)>> =
    std::sync::OnceLock::new();

fn open_active_sink(sound: SamplesBuffer, volume: f32) -> Result<(ActiveSink, Duration)> {
    let mut sink =
        DeviceSinkBuilder::open_default_sink().context("open default audio stream")?;
    sink.log_on_drop(false);

    let clip_duration = sound.total_duration().unwrap_or(Duration::from_secs(1));
    sink.mixer().add(sound.amplify(volume));
    Ok((
        ActiveSink {
            _sink: sink,
            finishes_at: Instant::now() + clip_duration + Duration::from_millis(250),
        },
        clip_duration,
    ))
}

fn play_sound_async(sound: SamplesBuffer, volume: f32) {
    let tx = SOUND_PLAYBACK_TX.get_or_init(|| {
        let (tx, rx) = flume::unbounded::<(SamplesBuffer, f32)>();
        if let Err(err) = std::thread::Builder::new()
            .name("silence-sound-playback".to_string())
            .spawn(move || run_sound_playback_worker(rx))
        {
            eprintln!("failed to spawn sound playback worker: {err:#}");
        }
        tx
    });
    let _ = tx.send((sound, volume));
}

fn run_sound_playback_worker(rx: flume::Receiver<(SamplesBuffer, f32)>) {
    if let Err(err) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        eprintln!("failed to initialize COM on sound playback worker: {err:#}");
    }

    let mut active_sinks: Vec<ActiveSink> = Vec::new();
    loop {
        let now = Instant::now();
        active_sinks.retain(|sink| sink.finishes_at > now);

        let next_sound = if let Some(next_deadline) =
            active_sinks.iter().map(|sink| sink.finishes_at).min()
        {
            match rx.recv_timeout(next_deadline.saturating_duration_since(now)) {
                Ok(item) => Some(item),
                Err(flume::RecvTimeoutError::Timeout) => None,
                Err(flume::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(item) => Some(item),
                Err(_) => break,
            }
        };

        if let Some((sound, volume)) = next_sound {
            match open_active_sink(sound, volume) {
                Ok((active, _)) => active_sinks.push(active),
                Err(err) => eprintln!("failed to play sound cue: {err:#}"),
            }
        }
    }
}

impl AudioEngine {
    fn new() -> Result<Self> {
        Ok(Self {
            cached_sounds: Vec::new(),
            preview_sink: None,
        })
    }

    fn decoded_sound<T: AsRef<[u8]> + Send + Sync + 'static>(
        &mut self,
        key: String,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<SamplesBuffer> {
        if let Some(index) = self.cached_sounds.iter().position(|(k, _)| k == &key) {
            // rodio shares PCM via Arc. Only the playback cursor is independent.
            self.cached_sounds[index..].rotate_left(1);
            return Ok(self.cached_sounds.last().unwrap().1.clone());
        }

        let decoder = Decoder::try_from(Cursor::new(read()?)).context("decode sound asset")?;
        let sound = decoder.record();
        self.cache_sound(key, sound.clone());
        Ok(sound)
    }

    fn cache_sound(&mut self, key: String, sound: SamplesBuffer) {
        // Keep up to 2 MiB of short cues and room for three long custom
        // sounds (mute, unmute, volume tick) without decoding them on every use.
        fn large(sound: &SamplesBuffer) -> bool {
            sound.len() * std::mem::size_of::<rodio::Sample>() > 256 * 1024
        }

        // Custom keys end in :size:mtime. Paths can contain drive letters.
        if key.starts_with("custom:") {
            let path = key.rsplitn(3, ':').nth(2);
            self.cached_sounds.retain(|(old, _)| old.rsplitn(3, ':').nth(2) != path);
        }
        let is_large = large(&sound);
        let limit = if is_large { 3 } else { 8 };
        let mut matching = self.cached_sounds.iter().enumerate()
            .filter(|(_, (_, clip))| large(clip) == is_large);
        if let Some((oldest, _)) = matching.next()
            && matching.count() + 1 >= limit
        {
            self.cached_sounds.remove(oldest);
        }
        self.cached_sounds.push((key, sound));
    }

    fn play_preview_sound(&mut self, sound: SamplesBuffer, volume: f32) -> Result<Duration> {
        self.stop_preview_sound();
        let (active, clip_duration) = open_active_sink(sound, volume)?;
        self.preview_sink = Some(active);
        Ok(clip_duration)
    }

    fn stop_preview_sound(&mut self) {
        self.preview_sink = None;
    }

    fn prune_finished_sinks(&mut self) {
        let now = Instant::now();
        if self
            .preview_sink
            .as_ref()
            .is_some_and(|sink| sink.finishes_at <= now)
        {
            self.preview_sink = None;
        }
    }
}

const SOUND_THEMES: &[SoundTheme] = &[
    SoundTheme {
        id: "8bit",
        label: "8-Bit",
    },
    SoundTheme {
        id: "blob",
        label: "Blob",
    },
    SoundTheme {
        id: "digital",
        label: "Digital",
    },
    SoundTheme {
        id: "discord",
        label: "Discord",
    },
    SoundTheme {
        id: "pop",
        label: "Pop",
    },
    SoundTheme {
        id: "punchy",
        label: "Punchy",
    },
    SoundTheme {
        id: "scifi",
        label: "Sci-Fi",
    },
    SoundTheme {
        id: "vibrant",
        label: "Vibrant",
    },
];

/// Short ticks for Volume → Sounds.
const VOLUME_TICK_SOUNDS: &[SoundTheme] = &[
    SoundTheme {
        id: "square",
        label: "Square",
    },
    SoundTheme {
        id: "twang",
        label: "Twang",
    },
    SoundTheme {
        id: "dual",
        label: "Double",
    },
    SoundTheme {
        id: "ding",
        label: "Ding",
    },
    SoundTheme {
        id: "sparkle",
        label: "Sparkle",
    },
    SoundTheme {
        id: "crystal",
        label: "Crystal",
    },
    SoundTheme {
        id: "warm",
        label: "Warm",
    },
    SoundTheme {
        id: "ping",
        label: "Ping",
    },
    SoundTheme {
        id: "pure",
        label: "Pure",
    },
    SoundTheme {
        id: "soft",
        label: "Soft",
    },
    SoundTheme {
        id: "tick",
        label: "Tick",
    },
    SoundTheme {
        id: "click",
        label: "Click",
    },
    SoundTheme {
        id: "beep",
        label: "Beep",
    },
    SoundTheme {
        id: "blip",
        label: "Blip",
    },
    SoundTheme {
        id: "chime",
        label: "Chime",
    },
    SoundTheme {
        id: "glass",
        label: "Glass",
    },
    SoundTheme {
        id: "tap",
        label: "Tap",
    },
    SoundTheme {
        id: "wood",
        label: "Wood",
    },
];

fn main() -> Result<()> {
    set_dpi_awareness();

    // Hidden dev entry. Must run before the single-instance mutex so a running
    // tray app is left alone.
    if std::env::args().any(|arg| arg == "--volume-osd-demo") {
        return volume_osd::run_demo();
    }

    if std::env::args().any(|arg| arg == "--restore-handsfree") {
        let _com = ComApartment::join_mta()?;
        restore_bluetooth_handsfree_endpoints()?;
        return Ok(());
    }

    if let Some(action) = notification_action_from_args(std::env::args().skip(1)) {
        if dispatch_notification_action(action) {
            return Ok(());
        }
        PENDING_NOTIFICATION_ACTION.lock().unwrap().replace(action);
    }

    // Hidden dev entry: the welcome flow without the single-instance mutex or
    // the mouse hook, so a running app and its settings window are left alone.
    // Run it with APPDATA pointed at a scratch folder.
    // `--hotkey-picker` (screenshots of the action picker) takes the same route.
    if settings_ui::debug_arg("--welcome-preview=").is_some()
        || settings_ui::debug_arg("--hotkey-picker").is_some()
    {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
        }
        return settings_ui::run();
    }

    if std::env::args().any(|arg| arg == "--settings") {
        let settings_mutex = unsafe { CreateMutexW(None, true, SETTINGS_INSTANCE_MUTEX)? };
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            focus_settings_window();
            return Ok(());
        }

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
        }
        MOUSE_HOTKEYS_ENABLED.store(false, Ordering::Relaxed);
        spawn_settings_mouse_hook_thread();
        if gamepad_monitoring_needed(false) {
            ensure_gamepad_monitors(false);
        }
        settings_ui::run()?;
        let _settings_mutex = settings_mutex;
        return Ok(());
    }

    let Some(main_mutex) = acquire_background_mutex()? else {
        return Ok(());
    };

    let result = run_background_app();
    let _main_mutex = main_mutex;
    result
}

fn notification_action_from_args(
    args: impl IntoIterator<Item = String>,
) -> Option<NotificationAction> {
    args.into_iter()
        .find_map(|arg| notification_action_from_text(&arg))
}

fn notification_action_from_text(value: &str) -> Option<NotificationAction> {
    let lower = value.trim().trim_end_matches('/').to_ascii_lowercase();
    if lower == "--toggle-mute"
        || lower == "toggle-mute"
        || lower.ends_with("://toggle-mute")
        || lower.contains("toggle-mute")
    {
        Some(NotificationAction::ToggleMute)
    } else if lower == "--mute" || lower == "mute" || lower.ends_with("://mute") {
        Some(NotificationAction::Mute)
    } else if lower == "--unmute"
        || lower == "unmute"
        || lower.ends_with("://unmute")
        || lower.contains("unmute")
    {
        Some(NotificationAction::Unmute)
    } else if lower == "settings"
        || lower == "open-settings"
        || lower.ends_with("://settings")
        || lower.ends_with("://open-settings")
        || lower.contains("open-settings")
    {
        Some(NotificationAction::OpenSettings)
    } else if lower == "update-now"
        || lower == "--update-now"
        || lower.ends_with("://update-now")
        || lower.contains("update-now")
    {
        Some(NotificationAction::UpdateNow)
    } else if lower == "view-update"
        || lower == "--view-update"
        || lower.ends_with("://view-update")
        || lower.contains("view-update")
    {
        Some(NotificationAction::ViewUpdate)
    } else if lower == "whats-new"
        || lower == "what-s-new"
        || lower == "--whats-new"
        || lower.ends_with("://whats-new")
        || lower.ends_with("://what-s-new")
        || lower.contains("whats-new")
    {
        Some(NotificationAction::WhatsNew)
    } else if lower == "exit-all"
        || lower == "--exit-all"
        || lower == "quit"
        || lower == "--quit"
        || lower.ends_with("://exit-all")
        || lower.ends_with("://quit")
        || lower.contains("exit-all")
    {
        Some(NotificationAction::ExitAll)
    } else {
        None
    }
}

fn hidden_window() -> Option<HWND> {
    let class = wide("SilenceV2Hidden");
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(null())) }.ok()?;
    (!hwnd.0.is_null()).then_some(hwnd)
}

fn dispatch_notification_action(action: NotificationAction) -> bool {
    let Some(hwnd) = hidden_window() else {
        return false;
    };
    let message = match action {
        NotificationAction::ToggleMute => WM_TOGGLE_MUTE,
        NotificationAction::Mute => WM_MUTE,
        NotificationAction::Unmute => WM_UNMUTE,
        NotificationAction::OpenSettings => WM_OPEN_SETTINGS,
        NotificationAction::UpdateNow => WM_UPDATE_NOW,
        NotificationAction::ViewUpdate => WM_UPDATE_NOW,
        NotificationAction::WhatsNew => WM_WHATS_NEW,
        NotificationAction::ExitAll => WM_EXIT_ALL,
    };
    unsafe { PostMessageW(hwnd, message, WPARAM(0), LPARAM(0)).is_ok() }
}

fn apply_pending_notification_action() {
    let action = PENDING_NOTIFICATION_ACTION.lock().unwrap().take();
    if let Some(action) = action {
        handle_notification_action(action);
    }
}

fn handle_notification_action(action: NotificationAction) {
    match action {
        NotificationAction::ToggleMute => toggle_mute(),
        NotificationAction::Mute => set_mute_target(None, true),
        NotificationAction::Unmute => set_mute_target(None, false),
        NotificationAction::OpenSettings => launch_settings_window(Some("--about")),
        NotificationAction::UpdateNow => open_update_settings(),
        NotificationAction::ViewUpdate => open_update_settings(),
        NotificationAction::WhatsNew => open_last_update_release(),
        NotificationAction::ExitAll => exit_all_processes(),
    }
}

pub(crate) fn run_update_now_action() {
    handle_notification_action(NotificationAction::UpdateNow);
}

fn post_audio_window_message(hwnd: HWND, message: u32) {
    if hwnd.0.is_null() {
        return;
    }

    unsafe {
        let _ = PostMessageW(hwnd, message, WPARAM(0), LPARAM(0));
    }
}

fn ensure_audio_notification_registration() {
    let hwnd = STATE.lock().unwrap().hwnd;
    let outcome = ensure_audio_notification_registration_for(hwnd);
    if !hwnd.0.is_null() {
        publish_render_bind(outcome, false);
    }
}

fn ensure_audio_notification_registration_for(hwnd: HWND) -> RenderVolumeBind {
    if hwnd.0.is_null() {
        return RenderVolumeBind::Unavailable;
    }

    let ready = AUDIO_NOTIFICATION_REGISTRATION.with(|registration| {
        let mut registration = registration.borrow_mut();
        if let Some(registration) = registration.as_mut() {
            if let Err(err) = registration.rebind_indicator_capture_volume() {
                eprintln!("failed to rebind indicator capture mute notifications: {err:?}");
            }
            return true;
        }

        match AudioNotificationRegistration::new(hwnd) {
            Ok(mut value) => {
                if let Err(err) = value.rebind_indicator_capture_volume() {
                    eprintln!("failed to bind indicator capture mute notifications: {err:#}");
                }
                *registration = Some(value);
                true
            }
            Err(err) => {
                eprintln!("failed to initialize audio notifications: {err:?}");
                false
            }
        }
    });
    if ready {
        rebind_output_volume_callback(false)
    } else {
        RenderVolumeBind::Unavailable
    }
}

fn shutdown_audio_notification_registration() {
    AUDIO_NOTIFICATION_REGISTRATION.with(|registration| {
        let registration = registration.borrow_mut().take();
        if let Some(registration) = registration {
            registration.shutdown();
        }
    });
}

fn register_notification_integration() {
    if let Err(err) = register_protocol_handler() {
        eprintln!("failed to register notification protocol handler: {err:?}");
    }
    if let Err(err) = toast::register(
        APP_USER_MODEL_ID,
        "silence!",
        notification_icon_path().as_deref(),
    ) {
        eprintln!("failed to register toast app id: {err:?}");
    }
}

fn notification_icon_path() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let direct_candidates = [
        exe_dir.join("app.ico"),
        exe_dir.join("assets").join("app.ico"),
        PathBuf::from("assets").join("app.ico"),
    ]
    .into_iter()
    .find_map(|path| {
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir().ok()?.join(path)
        };
        path.exists().then_some(path)
    });
    direct_candidates
        .or_else(|| find_asset_icon(&exe_dir.join("assets")))
        .or_else(|| embedded_image_file("app.ico", include_bytes!("../../assets/app.ico")))
}

/// Portable builds ship only the exe, but toasts need image files on disk.
/// Writes the embedded copy to the config folder once and reuses it.
fn embedded_image_file(name: &str, bytes: &[u8]) -> Option<PathBuf> {
    let path = app_config_dir().ok()?.join(name);
    if fs::metadata(&path).is_ok_and(|meta| meta.len() == bytes.len() as u64) {
        return Some(path);
    }
    fs::create_dir_all(path.parent()?).ok()?;
    fs::write(&path, bytes).ok()?;
    Some(path)
}

fn find_asset_icon(asset_dir: &Path) -> Option<PathBuf> {
    fs::read_dir(asset_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                return false;
            };
            name.starts_with("app-") && name.ends_with(".ico")
        })
}

fn toast_logo_path() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let direct_candidates = [
        exe_dir.join("app.png"),
        exe_dir.join("assets").join("app.png"),
        PathBuf::from("assets").join("app.png"),
    ]
    .into_iter()
    .find_map(|path| {
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir().ok()?.join(path)
        };
        path.exists().then_some(path)
    });
    direct_candidates
        .or_else(|| find_asset_image(&exe_dir.join("assets"), "app-", ".png"))
        .or_else(|| {
            embedded_image_file("app.png", include_bytes!("../../assets/logo/app-256.png"))
        })
        .or_else(|| notification_icon_path())
}

fn find_asset_image(asset_dir: &Path, prefix: &str, suffix: &str) -> Option<PathBuf> {
    fs::read_dir(asset_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                return false;
            };
            name.starts_with(prefix) && name.ends_with(suffix)
        })
}

fn apply_toast_logo(toast: &mut toast::Toast) {
    let Some(path) = toast_logo_path() else {
        return;
    };
    toast.app_logo(path, "silence!");
}

fn register_protocol_handler() -> Result<()> {
    let exe = std::env::current_exe().context("locate current executable for protocol handler")?;
    let command = format!("\"{}\" \"%1\"", exe.display());
    let root_key = format!(r"Software\Classes\{APP_PROTOCOL}");
    let command_key = format!(r"{root_key}\shell\open\command");
    set_hkcu_string(&root_key, "", &format!("URL:{APP_PROTOCOL}"))?;
    set_hkcu_string(&root_key, "URL Protocol", "")?;
    set_hkcu_string(&command_key, "", &command)?;
    Ok(())
}

fn set_hkcu_string(subkey: &str, value_name: &str, value: &str) -> Result<()> {
    let subkey = wide(subkey);
    let value_name_wide = wide(value_name);
    let value = wide(value);
    let name = if value_name.is_empty() {
        PCWSTR(null())
    } else {
        PCWSTR(value_name_wide.as_ptr())
    };
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            name,
            REG_SZ.0,
            Some(value.as_ptr() as *const c_void),
            (value.len() * size_of::<u16>()) as u32,
        )
    };
    anyhow::ensure!(
        status == ERROR_SUCCESS,
        "registry write failed with status {status:?}"
    );
    Ok(())
}

/// The settings process only needs the low-level mouse hook to record mouse
/// shortcuts. Windows calls a `WH_MOUSE_LL` hook on the thread that installed
/// it, and every cursor move system-wide waits for it; on the GPUI thread the
/// cursor stutters whenever a frame or startup work blocks the message loop.
/// A dedicated thread that only pumps messages keeps the hook instant.
///
/// Do not start the tray hook-health timer here and do not set
/// `TRAY_VOLUME_HOOKS`. Reinstalling from this thread would replace the
/// recorder's mouse hook and would install a keyboard hook in this process.
fn spawn_settings_mouse_hook_thread() {
    thread::spawn(|| {
        let instance = match unsafe { GetModuleHandleW(None) } {
            Ok(instance) => instance,
            Err(err) => {
                eprintln!("settings mouse hook: {err:?}");
                return;
            }
        };
        if let Err(err) = install_mouse_hook(instance.into()) {
            eprintln!("settings mouse hook: {err:?}");
            return;
        }
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

fn set_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
