fn refresh_runtime_state() {
    prune_finished_audio();
    reload_config_if_changed();
    recover_hotkeys_after_settings_exit();
    retry_hold_remutes(false);
    evaluate_auto_mute_inactivity();
    refresh_mute_state();
    evaluate_auto_mute_silence();
    // "Microphone in use" is polled by the audio worker (`background.rs`).
}

fn mic_usage_needed(microphone: bool, tray: &TrayIconConfig, overlay: &OverlayConfig) -> bool {
    microphone && (tray.show_mic_in_use || (overlay.enabled && overlay.visibility == "WhenMicInUse"))
}

#[test]
fn background_cost_poll_only_for_visible_consumers() {
    let mut tray = TrayIconConfig::default();
    let mut overlay = OverlayConfig::default();
    tray.show_mic_in_use = false;
    overlay.enabled = true;
    overlay.visibility = "WhenMuted".into();
    assert!(!mic_usage_needed(true, &tray, &overlay));
    overlay.visibility = "WhenMicInUse".into();
    assert!(mic_usage_needed(true, &tray, &overlay));
    overlay.enabled = false;
    assert!(!mic_usage_needed(true, &tray, &overlay));
    tray.show_mic_in_use = true;
    assert!(mic_usage_needed(true, &tray, &overlay));
    assert!(!mic_usage_needed(false, &tray, &overlay));
}

fn mic_usage_polling_enabled() -> bool {
    let state = STATE.lock().unwrap();
    mic_usage_needed(state.modules.microphone, &state.tray_icon, &state.overlay)
}

/// Read "microphone in use" on this thread. Fallback without the worker.
fn refresh_mic_in_use_state_now() {
    if !mic_usage_polling_enabled() {
        return;
    }
    match current_mic_in_use() {
        Ok(mic_in_use) => apply_mic_in_use(mic_in_use),
        Err(err) => eprintln!("failed to refresh microphone use state: {err:?}"),
    }
}

/// Main thread: a new "microphone in use" reading.
fn apply_mic_in_use(mic_in_use: bool) {
    if !mic_usage_polling_enabled() {
        return;
    }
    let changed = {
        let mut state = STATE.lock().unwrap();
        let changed = state.mic_in_use != mic_in_use;
        state.mic_in_use = mic_in_use;
        changed
    };
    if changed {
        refresh_tray_icon();
        apply_overlay_visibility();
    }
}

fn refresh_mute_state() {
    let enabled = microphone_module_enabled();
    if enabled && capture_volume_zero_mute_enabled() {
        let _ = enforce_capture_mute_volumes();
    } else {
        let _ = restore_all_premute_capture_volumes();
    }
    if !enabled {
        return;
    }
    let muted = indicator_mute_state().ok();
    let changed = STATE.lock().unwrap().muted != muted;
    if changed {
        set_global_mute_state(muted, false);
    }
    clear_resolved_hold_warning();
}

#[derive(Clone, Copy)]
struct MuteRetry {
    due: Instant,
    delay: Duration,
}

impl MuteRetry {
    fn after_failure(previous: Option<Self>, now: Instant) -> Self {
        let delay = previous.map_or(Duration::from_millis(250), |retry| {
            (retry.delay * 2).min(Duration::from_secs(30))
        });
        Self {
            due: now + delay,
            delay,
        }
    }
}

#[test]
fn mute_retries_back_off_and_cap_at_thirty_seconds() {
    let mut now = Instant::now();
    let mut previous = None;
    for ms in [250, 500, 1000, 2000, 4000, 8000, 16000, 30000, 30000] {
        let retry = MuteRetry::after_failure(previous, now);
        assert_eq!(retry.due - now, Duration::from_millis(ms));
        previous = Some(retry);
        now = retry.due;
    }
}

fn evaluate_auto_mute_silence() {
    let settings = {
        let state = STATE.lock().unwrap();
        if !state.modules.microphone || !state.auto_mute.after_silence_enabled {
            return;
        }
        state.auto_mute.clone()
    };
    ensure_voice_monitor_started();
    let monitored_id = active_voice_capture_device_id();
    if capture_endpoint_has_pending_mute(monitored_id.as_deref()) {
        return;
    }
    let live = VOICE_STREAM_ALIVE.load(Ordering::Acquire)
        && matches!(mic_mute_state(monitored_id.as_deref()), Ok(false));
    let retry = {
        let mut state = STATE.lock().unwrap();
        let listening = live && state.active_hold_hotkeys.is_empty();
        let elapsed = speech_timeout_elapsed(
            &mut state.voice_live_since_ms,
            listening,
            voice_now_ms(),
            VOICE_LAST_SPEECH_MS.load(Ordering::Relaxed),
            u64::from(settings.after_silence_seconds) * 1000,
        );
        if !elapsed {
            state.speech_mute_retry = None;
            return;
        }
        state.speech_mute_retry
    };
    if retry.is_some_and(|retry| Instant::now() < retry.due) {
        return;
    }
    // A call can end between the capture worker's session checks.
    if settings.speech_only_when_in_use
        && !voice_capture_device_in_use(monitored_id.as_deref()).unwrap_or(false)
    {
        let mut state = STATE.lock().unwrap();
        state.voice_live_since_ms = None;
        state.speech_mute_retry = None;
        return;
    }
    // Warn once per silence period, even when the device keeps rejecting mute.
    match change_capture_mute_with_kind(
        Some(HOTKEY_TARGET_ALL_MICROPHONES),
        Some(true),
        MuteVerifyKind::SpeechAutoMute {
            notify_failure: retry.is_none(),
            play_sound: settings.play_sounds,
            previous_retry: retry,
        },
    ) {
        Ok(outcome) => {
            if !outcome.pending {
                STATE.lock().unwrap().speech_mute_retry = None;
                if settings.play_sounds {
                    play_auto_mute_sound();
                }
            }
            set_global_mute_state(indicator_mute_state().ok(), true);
        }
        Err(err) => {
            STATE.lock().unwrap().speech_mute_retry =
                Some(MuteRetry::after_failure(retry, Instant::now()));
            eprintln!("failed to apply speech-silence auto-mute: {err:?}");
        }
    }
}

fn evaluate_auto_mute_inactivity() {
    if !microphone_module_enabled() {
        reset_auto_mute_monitoring_state();
        return;
    }
    let settings = STATE.lock().unwrap().auto_mute.clone();
    if !auto_mute_monitoring_enabled(&settings) {
        reset_auto_mute_monitoring_state();
        return;
    }

    let Some(activity) = InputActivity::read() else {
        return;
    };
    let (auto_muted, new_input) = {
        let state = STATE.lock().unwrap();
        let new_input = state
            .last_auto_mute_attempt
            .as_ref()
            .is_some_and(|(_, last_activity)| *last_activity != activity);
        (state.auto_muted_endpoint.clone(), new_input)
    };
    if let Some(id) = auto_muted.as_deref() {
        if capture_endpoint_has_hold(&STATE.lock().unwrap(), id) {
            return;
        }
        let muted = capture_volume_with_id(Some(id))
            .and_then(|(volume, _)| Ok(unsafe { volume.GetMute()?.as_bool() }));
        match muted {
            Ok(true) => {
                if settings.unmute_on_activity && new_input && set_mute(Some(id), false).is_ok() {
                    set_global_mute_state(indicator_mute_state().ok(), true);
                }
                return;
            }
            Ok(false) => {}
            Err(err) if error_is_missing_endpoint(&err) => {}
            Err(_) => return,
        }
        STATE.lock().unwrap().auto_muted_endpoint = None;
    }

    let threshold = Duration::from_secs(u64::from(settings.after_inactivity_minutes) * 60);
    if activity.idle_time() < threshold {
        return;
    }

    if let Err(err) = apply_auto_mute(settings.play_sounds, Some(activity)) {
        eprintln!("failed to apply inactivity auto-mute: {err:?}");
    }
}

fn apply_auto_mute(play_sound: bool, idle_activity: Option<InputActivity>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
    let result =
        (|| -> Result<Option<(String, Option<PendingMuteTarget>)>> {
            let (volume, id) = match capture_volume_with_id(None) {
                Err(err) if idle_activity.is_some() && error_is_missing_endpoint(&err) => {
                    return Ok(None);
                }
                result => result?,
            };
            if let Some(activity) = idle_activity {
                let mut state = STATE.lock().unwrap();
                if capture_endpoint_has_hold(&state, &id)
                    || state.last_auto_mute_attempt.as_ref().is_some_and(
                        |(last_id, last_activity)| last_id == &id && *last_activity == activity,
                    )
                {
                    return Ok(None);
                }
                state.last_auto_mute_attempt = Some((id.clone(), activity));
            }
            if effective_capture_mute(&volume, &id)? {
                return Ok(None);
            }
            let pending = match apply_capture_mute(&volume, &id, true, deadline)? {
                MuteWriteOutcome::Confirmed => None,
                MuteWriteOutcome::Pending(target) => Some(target),
            };
            Ok(Some((id, pending)))
        })();
    let Some((id, pending)) = result.inspect_err(|err| report_mute_failure(Some(true), err))? else {
        return Ok(());
    };
    let is_pending = pending.is_some();
    if let Some(target) = pending {
        queue_mute_verification(PendingMuteVerification::new(
            vec![target],
            true,
            0,
            MuteVerifyKind::InactivityAutoMute {
                activity: idle_activity,
                play_sound,
            },
            deadline,
        ));
    } else {
        STATE.lock().unwrap().auto_muted_endpoint = idle_activity.map(|_| id);
    }
    set_global_mute_state(indicator_mute_state().ok(), true);

    if !is_pending && play_sound {
        play_auto_mute_sound();
    }

    Ok(())
}

fn capture_endpoint_has_hold(state: &AppState, endpoint: &str) -> bool {
    state
        .active_hold_hotkeys
        .iter()
        .any(|hold| hold.endpoints.iter().any(|(id, _)| id == endpoint))
}

fn reset_auto_mute_monitoring_state() {
    let mut state = STATE.lock().unwrap();
    state.auto_muted_endpoint = None;
    state.last_auto_mute_attempt = None;
}

fn auto_mute_monitoring_enabled(settings: &AutoMuteSettings) -> bool {
    settings.after_inactivity_enabled && settings.after_inactivity_minutes > 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct InputActivity {
    windows_tick: u32,
    gamepad_tick: u64,
}

impl InputActivity {
    fn read() -> Option<Self> {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetLastInputInfo(&mut info) }
            .as_bool()
            .then(|| Self {
                windows_tick: info.dwTime,
                gamepad_tick: LAST_GAMEPAD_INPUT_TICK.load(Ordering::Relaxed),
            })
    }

    fn idle_time(self) -> Duration {
        let now = unsafe { GetTickCount64() };
        let windows_idle = u64::from((now as u32).wrapping_sub(self.windows_tick));
        let gamepad_idle = now.saturating_sub(self.gamepad_tick);
        Duration::from_millis(windows_idle.min(gamepad_idle))
    }
}

fn reload_config_if_changed() {
    let modified = config_modified_time();
    if modified == STATE.lock().unwrap().config_modified {
        return;
    }
    if let Ok(config) = load_config() {
        // Compare the actual saved placement before replacing the tray state.
        // A separate preview message could arrive before the new coordinates.
        let (mic_moved, osd_moved) = {
            let state = STATE.lock().unwrap();
            placement_changes(&state.overlay, &state.volume.osd, &config)
        };
        apply_live_config(&config, modified);
        if mic_moved
            && config.modules.microphone
            && config.overlay.enabled
            && !native_overlay::is_positioning()
        {
            show_overlay_temporarily(1_500);
        }
        if osd_moved && !OSD_POSITIONING.load(std::sync::atomic::Ordering::Relaxed) {
            preview_volume_osd();
        }
    }
}

fn placement_changes(mic: &OverlayConfig, osd: &VolumeOsdConfig, next: &Config) -> (bool, bool) {
    let moved_mic = mic.display != next.overlay.display
        || mic.position_x != next.overlay.position_x
        || mic.position_y != next.overlay.position_y;
    let volume = &next.volume.osd;
    let moved_osd = osd.display != volume.display
        || osd.position_x != volume.position_x
        || osd.position_y != volume.position_y;
    (moved_mic, moved_osd)
}

fn load_config() -> Result<Config> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(Config::default());
    }
    let content = fs::read_to_string(path)?;
    parse_config_content(&content)
}

#[derive(Default)]
struct ConfigFields {
    hotkeys: bool,
    modules: bool,
    volume: bool,
}

// IgnoredAny skips number range, Unicode and recursion checks. The old Value
// probe lost *all* field markers on those errors, even when Config succeeded.
// Use deserialize_any at every depth, retaining only the outer object's keys.
impl<'de> Deserialize<'de> for ConfigFields {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self::default())
    }
}

impl<'de> serde::de::Visitor<'de> for ConfigFields {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(mut self, mut map: M) -> Result<Self, M::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Field {
            Hotkeys,
            Modules,
            Volume,
            #[serde(rename = "$serde_json::private::RawValue")]
            RawValue,
            #[serde(other)]
            Other,
        }

        while let Some(key) = map.next_key::<Field>()? {
            match key {
                Field::Hotkeys => self.hotkeys = true,
                Field::Modules => self.modules = true,
                Field::Volume => self.volume = true,
                // With raw_value enabled, Value can reinterpret this object.
                Field::RawValue => return Err(serde::de::Error::custom("raw JSON object")),
                Field::Other => {}
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }

    fn visit_seq<S: serde::de::SeqAccess<'de>>(self, mut seq: S) -> Result<Self, S::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
}

fn config_fields(content: &str) -> Option<ConfigFields> {
    if let Ok(fields) = serde_json::from_str::<ConfigFields>(content)
        && (fields.modules || fields.volume)
    {
        return Some(fields);
    }

    // Keep the original check for every possible v2 backup and probe failure.
    let value = serde_json::from_str::<serde_json::Value>(content).ok()?;
    let object = value.as_object()?;
    Some(ConfigFields {
        hotkeys: object.contains_key("hotkeys"),
        modules: object.contains_key("modules"),
        volume: object.contains_key("volume"),
    })
}

fn parse_config_content(content: &str) -> Result<Config> {
    let mut config: Config = serde_json::from_str(content)?;
    let fields = config_fields(content).unwrap_or_default();
    // Configs from before the volume module: keep existing output/volume
    // hotkeys working by turning the volume module on for their owners.
    if !fields.modules
        && config
            .hotkeys
            .iter()
            .any(|binding| binding.action.module() == HotkeyModule::Volume)
    {
        config.modules.volume = true;
    }
    if !config.modules.microphone && !config.modules.volume {
        config.modules.microphone = true;
    }
    if !fields.hotkeys {
        config.hotkeys = vec![HotkeyBinding {
            shortcut: config.shortcut.clone(),
            ..HotkeyBinding::default()
        }];
    }
    normalize_hotkeys(&mut config.hotkeys);
    migrate_custom_sound_settings(&mut config.sound_settings);
    normalize_overlay_config(&mut config.overlay);
    normalize_tray_icon_config(&mut config.tray_icon);
    normalize_volume_config(&mut config.volume);
    merge_volume_custom_sounds(&mut config);
    config.advanced.audio_device_name_display =
        normalize_audio_device_name_display(&config.advanced.audio_device_name_display).to_string();
    config.auto_mute.after_silence_seconds = config.auto_mute.after_silence_seconds.clamp(1, 120);
    config.auto_mute.after_inactivity_minutes =
        config.auto_mute.after_inactivity_minutes.clamp(1, 1440);
    Ok(config)
}

pub(crate) fn normalize_tray_icon_config(tray_icon: &mut TrayIconConfig) {
    let mut seen = HashSet::new();
    tray_icon.mic_in_use_ignored_apps = tray_icon
        .mic_in_use_ignored_apps
        .iter()
        .filter_map(|app| normalized_process_image_name(app))
        .filter(|app| seen.insert(app.to_ascii_lowercase()))
        .collect();
}

fn normalize_overlay_config(overlay: &mut OverlayConfig) {
    if let Some(action) = overlay.single_click_action.take() {
        overlay.single_click.action = Some(action);
    }
    if let Some(action) = overlay.double_click_action.take() {
        overlay.double_click.action = Some(action);
    }
    if let Some(action) = overlay.middle_click_action.take() {
        overlay.middle_click.action = Some(action);
    }
    if let Some(action) = overlay.right_click_action.take() {
        overlay.right_click.action = Some(action);
    }
    if let Some(action) = overlay.wheel_up_action.take() {
        overlay.wheel_up.action = Some(action);
    }
    if let Some(action) = overlay.wheel_down_action.take() {
        overlay.wheel_down.action = Some(action);
    }

    normalize_overlay_action_binding(&mut overlay.single_click);
    normalize_overlay_action_binding(&mut overlay.double_click);
    normalize_overlay_action_binding(&mut overlay.middle_click);
    normalize_overlay_action_binding(&mut overlay.right_click);
    normalize_overlay_action_binding(&mut overlay.wheel_up);
    normalize_overlay_action_binding(&mut overlay.wheel_down);

    if overlay.variant == "MicIcon" && overlay.show_text {
        overlay.variant = "IconText".to_string();
    }
    if !matches!(
        overlay.visibility.as_str(),
        "Always" | "WhenMuted" | "WhenUnmuted" | "WhenMicInUse" | "AfterToggle"
    ) {
        overlay.visibility = default_overlay_visibility();
    }
    if !matches!(
        overlay.variant.as_str(),
        "MicIcon" | "IconText" | "Text" | "Dot"
    ) {
        overlay.variant = default_overlay_variant();
    }
    overlay.corner_radii.remove("Custom");
    if !crate::gpui_overlay::theme::THEMES
        .iter()
        .any(|(id, _)| *id == overlay.theme)
    {
        overlay.theme = default_overlay_theme();
    }
    overlay.show_text = false;
}

fn normalize_overlay_action_binding(binding: &mut OverlayActionBinding) {
    let Some(action) = binding.action else {
        binding.target = None;
        binding.target_2 = None;
        return;
    };

    if !action.needs_target() {
        binding.target = None;
    }
    if !action.needs_second_target() {
        binding.target_2 = None;
    }
}

fn migrate_custom_sound_settings(settings: &mut SoundSettings) {
    if let Some(custom_sound) = settings.custom_mute_sound.take() {
        let id = add_migrated_custom_sound(settings, custom_sound, "mute");
        settings.mute_theme = custom_sound_value(&id);
    }
    if let Some(custom_sound) = settings.custom_unmute_sound.take() {
        let id = add_migrated_custom_sound(settings, custom_sound, "unmute");
        settings.unmute_theme = custom_sound_value(&id);
    }
}

fn add_migrated_custom_sound(
    settings: &mut SoundSettings,
    mut custom_sound: CustomSound,
    fallback_stem: &str,
) -> String {
    if custom_sound.id.is_empty() {
        custom_sound.id = fallback_stem.to_string();
    }
    let mut id = custom_sound.id.clone();
    if settings
        .custom_sounds
        .iter()
        .any(|existing| existing.id == id)
    {
        id = default_custom_sound_id();
        custom_sound.id = id.clone();
    }
    settings.custom_sounds.push(custom_sound);
    id
}

fn config_transaction(
    update: impl FnOnce(&mut Config) -> Result<()>,
) -> Result<(Config, Option<SystemTime>)> {
    write_config_transaction(|| {
        let mut config = load_config()?;
        update(&mut config)?;
        Ok(config)
    })
}

fn replace_config(config: Config) -> Result<(Config, Option<SystemTime>)> {
    write_config_transaction(|| Ok(config))
}

fn write_config_transaction(
    build: impl FnOnce() -> Result<Config>,
) -> Result<(Config, Option<SystemTime>)> {
    use std::os::windows::fs::OpenOptionsExt;

    let path = config_path()?;
    let parent = path
        .parent()
        .context("settings file has no parent directory")?;
    fs::create_dir_all(parent)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let lock_path = parent.join("config.lock");
    let lock = loop {
        match fs::OpenOptions::new()
            .create(true)
            .write(true)
            .share_mode(0)
            .open(&lock_path)
        {
            Ok(lock) => break lock,
            Err(err)
                if matches!(err.raw_os_error(), Some(32 | 33)) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(err).context("lock settings for writing"),
        }
    };
    // Never overwrite a v2 config if its first backup failed.
    backup_v2_config_if_needed(&path, &parent.join(V2_CONFIG_BACKUP_FILE))?;
    let config = build()?;
    write_json_atomically(&path, &config)?;
    let modified = config_modified_time();
    drop(lock);
    notify_config_changed();
    Ok((config, modified))
}

fn write_json_atomically(path: &Path, value: &impl Serialize) -> Result<()> {
    use std::io::{BufWriter, Write};
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let id = unsafe { windows::Win32::System::Com::CoCreateGuid()? };
    let temp = path.with_extension(format!("{id:?}.tmp"));
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    let mut writer = BufWriter::new(file);
    let written = serde_json::to_writer_pretty(&mut writer, value)
        .context("serialize settings")
        .and_then(|()| Ok(writer.flush()?))
        .and_then(|()| Ok(writer.get_ref().sync_all()?));
    drop(writer);
    let result = written.and_then(|()| unsafe {
        MoveFileExW(
            PCWSTR(wide_path(&temp).as_ptr()),
            PCWSTR(wide_path(path).as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .context("replace settings file")
    });
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

/// Shows a modal save dialog and writes the config there. Blocks until the
/// dialog closes, so call it off the GPUI thread: the dialog's message loop
/// re-enters GPUI's window procedure and crashes the settings process.
pub fn export_settings() -> Result<()> {
    let Some(target) = rfd::FileDialog::new()
        .add_filter("JSON", &["json"])
        .set_file_name("silence-settings.json")
        .save_file()
    else {
        return Ok(());
    };

    let config = load_config()?;
    fs::write(target, serde_json::to_string_pretty(&config)?)?;
    Ok(())
}

/// Shows a modal open dialog for a settings file. Blocks until the dialog
/// closes, so call it off the GPUI thread (see `export_settings`).
pub fn choose_settings_file() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("JSON", &["json"])
        .pick_file()
}

pub fn import_settings(source: &Path) -> Result<()> {
    let content = fs::read_to_string(source)?;
    let mut config = parse_config_content(&content)?;
    config.welcome_completed = true;
    config.hotkeys_paused = false;
    config.welcome_hotkey_trial = false;
    sync_startup_registration(config.startup.launch_on_startup)?;
    let (config, modified) = replace_config(config)?;
    apply_live_config(&config, modified);
    Ok(())
}

fn recover_hotkeys_after_settings_exit() {
    let paused = STATE.lock().unwrap().hotkeys_paused;
    if paused && let Err(err) = clear_stale_hotkey_pause(false) {
        eprintln!("failed to clear stale hotkey pause: {err:?}");
    }
}

fn settings_process_has_exited() -> bool {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};

    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, SETTINGS_INSTANCE_MUTEX) } {
        Ok(mutex) => {
            let _ = unsafe { CloseHandle(mutex) };
            false
        }
        Err(err) => err.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0),
    }
}

/// A recorder can only be open while the settings process is running. At
/// settings startup the process already owns its mutex but no editor is open.
pub(crate) fn clear_stale_hotkey_pause(settings_startup: bool) -> Result<()> {
    let may_clear = || settings_startup || settings_process_has_exited();
    if !may_clear() || !load_config()?.hotkeys_paused {
        return Ok(());
    }
    let (config, modified) = config_transaction(|config| {
        if may_clear() {
            config.hotkeys_paused = false;
        }
        Ok(())
    })?;
    apply_live_config(&config, modified);
    Ok(())
}

pub fn complete_welcome() -> Result<()> {
    let (config, modified) = config_transaction(|config| {
        config.welcome_completed = true;
        config.hotkeys_paused = false;
        config.welcome_hotkey_trial = false;
        Ok(())
    })?;
    apply_live_config(&config, modified);
    Ok(())
}

pub fn set_welcome_toggle_shortcut(shortcut: Shortcut) -> Result<()> {
    let (config, modified) =
        config_transaction(|config| {
            let shortcut = shortcut.normalized();
            if let Some(binding) = config.hotkeys.iter_mut().find(|binding| {
                binding.action == HotkeyAction::ToggleMute && binding.gamepad.is_none()
            }) {
                binding.shortcut = shortcut.clone();
                binding.gamepad = None;
                binding.target = None;
                binding.target_name = None;
                binding.target_2 = None;
                binding.target_2_name = None;
            } else {
                config.hotkeys.insert(
                    0,
                    HotkeyBinding {
                        action: HotkeyAction::ToggleMute,
                        shortcut: shortcut.clone(),
                        gamepad: None,
                        target: None,
                        target_name: None,
                        target_2: None,
                        target_2_name: None,
                        ..HotkeyBinding::default()
                    },
                );
            }
            config.shortcut = shortcut;
            normalize_hotkeys(&mut config.hotkeys);
            Ok(())
        })?;
    apply_live_config(&config, modified);
    Ok(())
}

pub fn reset_settings() -> Result<()> {
    let config = Config::default();
    sync_startup_registration(config.startup.launch_on_startup)?;
    let (config, modified) = replace_config(config)?;
    apply_live_config(&config, modified);
    Ok(())
}

pub fn open_external(target: &str) -> Result<()> {
    Command::new("explorer")
        .arg(target)
        .spawn()
        .with_context(|| format!("open external target {target}"))?;
    Ok(())
}

fn unchanged_tracked_hotkeys<'new, 'id>(
    old: &[HotkeyBinding],
    new: &'new [HotkeyBinding],
    tracked: impl Iterator<Item = &'id String>,
) -> HashSet<&'new String> {
    let mut old_by_id: HashMap<_, Vec<_>> = tracked.map(|id| (id, Vec::new())).collect();
    if old_by_id.is_empty() {
        return HashSet::new();
    }

    // IDs can repeat on either side. Any matching pair keeps the entire ID live.
    for binding in old {
        if let Some(candidates) = old_by_id.get_mut(&binding.id) {
            candidates.push(binding);
        }
    }
    new.iter()
        .filter(|binding| {
            old_by_id.get(&binding.id).is_some_and(|candidates| {
                candidates
                    .iter()
                    .any(|old| old.same_action_and_input(binding))
            })
        })
        .map(|binding| &binding.id)
        .collect()
}

pub(crate) fn apply_live_config(config: &Config, modified: Option<SystemTime>) {
    let mut state = STATE.lock().unwrap();
    if state.modules.volume != config.modules.volume
        || state.volume.dual.enabled != config.volume.dual.enabled
        || state.volume.dual.managed != config.volume.dual.managed
        || !state.volume.dual.same_devices(&config.volume.dual)
    {
        OUTPUT_NAME_CACHE.lock().unwrap().take();
    }
    let volume_zero_mute_changed =
        state.advanced.set_mic_volume_to_zero_on_mute != config.advanced.set_mic_volume_to_zero_on_mute;
    let handsfree_block_changed =
        state.advanced.block_bluetooth_handsfree != config.advanced.block_bluetooth_handsfree;
    let indicator_device_changed =
        indicator_device_id(&state.advanced.indicator_device, &state.hotkeys)
            != indicator_device_id(&config.advanced.indicator_device, &config.hotkeys);
    let microphone_was_enabled = state.modules.microphone;
    let usage_was_needed = mic_usage_needed(microphone_was_enabled, &state.tray_icon, &state.overlay);
    let usage_needed = mic_usage_needed(config.modules.microphone, &config.tray_icon, &config.overlay);
    let usage_changed = usage_needed != usage_was_needed
        || (usage_needed && state.tray_icon.mic_in_use_ignored_apps != config.tray_icon.mic_in_use_ignored_apps);
    if !usage_needed {
        state.mic_in_use = false;
    }
    let osd_was_pinned = state.modules.volume && state.volume.osd.enabled
        && state.volume.osd.visibility == VolumeOsdVisibility::OnChangeAndWhileMuted;
    let mut holds_to_release = Vec::new();
    // Keep active holds and their key-up tracking across unrelated edits or a recorder pause.
    if state.hotkeys != config.hotkeys {
        let tracked = state
            .hotkeys_down
            .iter()
            .chain(&state.keyboard_holds_released)
            .chain(&state.gamepad_hotkeys_down)
            .chain(state.active_hold_hotkeys.iter().map(|hold| &hold.id))
            .chain(state.active_deafen_holds.iter().map(|hold| &hold.id))
            .chain(state.active_output_duck_holds.iter().map(|hold| &hold.id))
            .chain(state.active_mic_listen_holds.iter().map(|hold| &hold.id));
        let unchanged = unchanged_tracked_hotkeys(&state.hotkeys, &config.hotkeys, tracked);
        state.hotkeys_down.retain(|id| unchanged.contains(id));
        state
            .keyboard_holds_released
            .retain(|id| unchanged.contains(id));
        state
            .gamepad_hotkeys_down
            .retain(|id| unchanged.contains(id));
        holds_to_release.extend(
            state
                .active_hold_hotkeys
                .iter()
                .rev()
                .filter(|hold| !unchanged.contains(&hold.id))
                .map(|hold| hold.id.clone()),
        );
        holds_to_release.extend(
            state
                .active_deafen_holds
                .iter()
                .rev()
                .filter(|hold| !unchanged.contains(&hold.id))
                .map(|hold| hold.id.clone()),
        );
        holds_to_release.extend(
            state
                .active_output_duck_holds
                .iter()
                .rev()
                .filter(|hold| !unchanged.contains(&hold.id))
                .map(|hold| hold.id.clone()),
        );
        holds_to_release.extend(
            state
                .active_mic_listen_holds
                .iter()
                .rev()
                .filter(|hold| !unchanged.contains(&hold.id))
                .map(|hold| hold.id.clone()),
        );
    }
    state.shortcut = config.shortcut.clone();
    state.hotkeys = config.hotkeys.clone();
    state.hotkeys_paused = config.hotkeys_paused;
    state.sound_settings = config.sound_settings.clone();
    state.hold_to_mute = config.hold_to_mute.clone();
    if !config.modules.microphone
        || !config.auto_mute.after_silence_enabled
        || state.auto_mute.speech_only_when_in_use != config.auto_mute.speech_only_when_in_use
    {
        state.voice_live_since_ms = None;
        state.speech_mute_retry = None;
    }
    state.auto_mute = config.auto_mute.clone();
    if indicator_device_changed
        || !config.overlay.enabled
        || state.overlay.visibility != config.overlay.visibility
    {
        state.overlay_visible_until = None;
    }
    state.overlay = config.overlay.clone();
    state.tray_icon = config.tray_icon.clone();
    state.advanced = config.advanced.clone();
    state.modules = config.modules.clone();
    state.volume = config.volume.clone();
    state.welcome_completed = config.welcome_completed;
    state.welcome_hotkey_trial = config.welcome_hotkey_trial;
    state.config_modified = modified;
    if !auto_mute_monitoring_enabled(&state.auto_mute) {
        state.last_auto_mute_attempt = None;
        state.auto_muted_endpoint = None;
    }
    let hwnd = state.hwnd;
    drop(state);
    for id in holds_to_release {
        release_hold_hotkey(&id);
    }
    if indicator_device_changed && !hwnd.0.is_null() {
        set_global_mute_state(indicator_mute_state().ok(), false);
        // Rebind mute notifications and republish the state on the tray thread.
        post_audio_window_message(hwnd, WM_AUDIO_ENDPOINT_CHANGED);
    }
    if !hwnd.0.is_null() && gamepad_monitoring_needed(true) {
        ensure_gamepad_monitors(true);
    }
    if !hwnd.0.is_null() && usage_changed {
        refresh_mic_in_use_state();
    }
    sync_microphone_module(microphone_was_enabled);
    if !hwnd.0.is_null() {
        // Tray process only; the settings process has no OSD.
        dual_output::sync();
        apply_volume_osd_config(config, osd_was_pinned);
        if handsfree_block_changed {
            queue_bluetooth_handsfree_sync();
        }
    }
    sync_volume_tray_icon();
    prime_sound_assets(&config.sound_settings);
    sync_volume_input_runtime();
    if !hwnd.0.is_null()
        && volume_zero_mute_changed
        && config.modules.microphone
        && let Err(err) = sync_capture_volume_zero_mute_setting(
            config.advanced.set_mic_volume_to_zero_on_mute,
        )
    {
        eprintln!("failed to sync capture volume mute setting: {err:?}");
    }
}

fn hotkeys_blocked(state: &AppState) -> bool {
    state.hotkeys_paused || !(state.welcome_completed || state.welcome_hotkey_trial)
}

fn sync_microphone_module(was_enabled: bool) {
    let enabled = microphone_module_enabled();
    if was_enabled && !enabled {
        let auto_muted = STATE.lock().unwrap().auto_muted_endpoint.clone();
        release_all_hold_hotkeys();
        if let Some(id) = auto_muted {
            match set_mute(Some(&id), false) {
                Ok(_) => {
                    let muted = indicator_mute_state().ok();
                    STATE.lock().unwrap().muted = muted;
                }
                Err(err) => eprintln!(
                    "failed to clear inactivity auto-mute while disabling the microphone: {err:?}"
                ),
            }
        }
        reset_auto_mute_monitoring_state();
        let _ = restore_all_premute_capture_volumes();
    }

    let hwnd = STATE.lock().unwrap().hwnd;
    if !hwnd.0.is_null() {
        if enabled {
            let _ = add_tray_icon(hwnd);
            refresh_tray_icon();
            if !was_enabled {
                refresh_mute_state();
            }
        } else {
            remove_tray_icon();
        }
    }
    apply_overlay_visibility();
}

fn normalize_volume_config(volume: &mut VolumeConfig) {
    volume.dual.normalize();
    volume.ducking.depth = volume.ducking.depth.clamp(5, 95);
    volume.ducking.hold_ms = volume.ducking.hold_ms.clamp(100, 2000);
    volume.ducking.release_ms = volume.ducking.release_ms.clamp(100, 2000);
    volume.wheel.step_percent = volume.wheel.step_percent.clamp(1, 100);
    volume.tray_icon.custom_color = normalize_hex_color(&volume.tray_icon.custom_color)
        .unwrap_or_else(default_volume_tray_color);
    volume.osd.corner_radii.remove("Custom");
    if !gpui_overlay::theme::THEMES
        .iter()
        .any(|(id, _)| *id == volume.osd.theme)
    {
        volume.osd.theme = default_volume_osd_theme();
    }
    volume.osd.display = volume.osd.display.trim().to_string();
    if volume.osd.display.is_empty() {
        volume.osd.display = default_volume_osd_display();
    }
    volume.osd.position_x = volume.osd.position_x.clamp(0.0, 100.0);
    volume.osd.position_y = volume.osd.position_y.clamp(0.0, 100.0);
    volume.osd.duration_ms = volume.osd.duration_ms.min(60_000);
    volume.music.duration_ms = volume.music.duration_ms.clamp(1_000, 10_000);
    volume.osd.scale = volume.osd.scale.clamp(10, 400);
    for radius in volume.osd.corner_radii.values_mut() {
        *radius = (*radius).min(32);
    }
    migrate_custom_sound_settings(&mut volume.sound);
    volume.sound.mute_theme = remap_volume_tick_id(&volume.sound.mute_theme).to_string();
    volume.sound.unmute_theme = remap_volume_tick_id(&volume.sound.unmute_theme).to_string();
    volume.sound.volume = volume.sound.volume.min(100);

    let mut seen = HashSet::new();
    volume.favorite_output_devices = volume
        .favorite_output_devices
        .iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .collect();
}

/// Custom files live in one library, `sound_settings.custom_sounds`. Files
/// added on the old Volume → Sounds page move there.
pub(crate) fn merge_volume_custom_sounds(config: &mut Config) {
    if config.volume.sound.custom_sounds.is_empty() {
        return;
    }

    let volume = std::mem::take(&mut config.volume.sound.custom_sounds);
    let shared = &mut config.sound_settings.custom_sounds;
    let mut seen = HashSet::with_capacity(shared.len() + volume.len());
    seen.extend(shared.iter().map(|sound| sound.id.as_str()));

    // Decide before moving the sounds so the set can borrow IDs from both lists.
    let keep: Vec<_> = volume
        .iter()
        .map(|sound| seen.insert(sound.id.as_str()))
        .collect();
    for (sound, keep) in volume.into_iter().zip(keep) {
        if keep {
            shared.push(sound);
        }
    }
}

fn remap_volume_tick_id(id: &str) -> &str {
    match id {
        "win31" => "square",
        "win95" => "twang",
        "win98" => "dual",
        "win2000" => "ding",
        "winxp" => "sparkle",
        "winvista" => "crystal",
        "win7" => "warm",
        "win8" => "ping",
        "win10" => "pure",
        "win11" => "soft",
        other => other,
    }
}

fn normalize_hex_color(value: &str) -> Option<String> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        Some(format!("#{hex}").to_ascii_uppercase())
    } else {
        None
    }
}

fn normalize_hotkeys(hotkeys: &mut [HotkeyBinding]) {
    let mut seen = HashSet::new();
    for hotkey in hotkeys {
        if hotkey.id.is_empty() || !seen.insert(hotkey.id.clone()) {
            hotkey.id = default_hotkey_id();
            while !seen.insert(hotkey.id.clone()) {
                hotkey.id = default_hotkey_id();
            }
        }
        hotkey.shortcut = hotkey.shortcut.clone().normalized();
        hotkey.gamepad = hotkey.gamepad.take().and_then(GamepadShortcut::normalized);
    }
}

const V2_CONFIG_BACKUP_FILE: &str = "config.v2.backup.json";

fn config_path() -> Result<PathBuf> {
    Ok(app_config_dir()?.join("config.json"))
}

fn v2_config_backup_path() -> Result<PathBuf> {
    Ok(app_config_dir()?.join(V2_CONFIG_BACKUP_FILE))
}

pub(crate) fn has_v2_config_backup() -> bool {
    v2_config_backup_path().is_ok_and(|path| path.is_file())
}

fn is_v2_config_json(content: &str) -> bool {
    config_fields(content).is_some_and(|fields| !fields.modules && !fields.volume)
}

fn backup_v2_config_if_needed(config_path: &Path, backup_path: &Path) -> Result<bool> {
    use std::io::{ErrorKind, Write};

    if backup_path.is_file() || !config_path.try_exists()? {
        return Ok(false);
    }
    let content = fs::read_to_string(config_path).context("read v2 config for backup")?;
    if !is_v2_config_json(&content) {
        return Ok(false);
    }
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(backup_path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::AlreadyExists && backup_path.is_file() => {
            return Ok(false);
        }
        Err(err) => return Err(err).context("create v2 config backup"),
    };
    if let Err(err) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(backup_path);
        return Err(err).context("write v2 config backup");
    }
    Ok(true)
}

pub(crate) fn ensure_v2_config_backup() {
    // Users can upgrade directly from v2 to stable v3 without installing a beta.
    let (Ok(config), Ok(backup)) = (config_path(), v2_config_backup_path()) else {
        return;
    };
    if let Err(err) = backup_v2_config_if_needed(&config, &backup) {
        eprintln!("failed to back up v2 config: {err:#}");
    }
}

fn app_config_dir() -> Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA").context("APPDATA is not set")?;
    Ok(PathBuf::from(appdata).join("SilenceV2"))
}

fn config_modified_time() -> Option<SystemTime> {
    config_path().ok()?.metadata().ok()?.modified().ok()
}

#[cfg(test)]
mod merge_volume_custom_sounds_tests {
    use super::*;

    fn sound(id: &str, file: &str) -> CustomSound {
        CustomSound {
            id: id.into(),
            path: file.into(),
            original_file_name: file.into(),
        }
    }

    #[test]
    fn preserves_shared_duplicates_and_appends_first_volume_entries_in_order() {
        let mut config = Config::default();
        config.sound_settings.custom_sounds = vec![sound("a", "one"), sound("a", "two")];
        config.volume.sound.custom_sounds = vec![
            sound("c", "first"),
            sound("a", "shadowed"),
            sound("b", "second"),
            sound("c", "duplicate"),
            sound("A", "case-sensitive"),
        ];

        merge_volume_custom_sounds(&mut config);
        assert!(config.volume.sound.custom_sounds.is_empty());
        assert_eq!(
            config.sound_settings.custom_sounds,
            [
                sound("a", "one"),
                sound("a", "two"),
                sound("c", "first"),
                sound("b", "second"),
                sound("A", "case-sensitive"),
            ]
        );
        let merged = config.clone();
        merge_volume_custom_sounds(&mut config);
        assert_eq!(config, merged);
    }

    #[test]
    fn empty_ids_collide_but_an_omitted_id_gets_its_default() {
        let config = parse_config_content(
            r#"{"volume":{"sound":{"custom_sounds":[
                {"id":"","path":"one","original_file_name":"one"},
                {"path":"two","original_file_name":"two"},
                {"id":"","path":"three","original_file_name":"three"}
            ]}}}"#,
        )
        .unwrap();
        assert!(config.volume.sound.custom_sounds.is_empty());
        let shared = &config.sound_settings.custom_sounds;
        assert_eq!(shared.len(), 2);
        assert_eq!(shared[0], sound("", "one"));
        assert!(shared[1].id.starts_with("custom-"));
        assert_eq!(shared[1].original_file_name, "two");
    }
}

#[cfg(test)]
mod live_hotkey_tests {
    use super::*;

    fn binding(id: &str, vk: u32) -> HotkeyBinding {
        HotkeyBinding {
            id: id.into(),
            shortcut: Shortcut {
                vk,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn any_matching_duplicate_preserves_a_tracked_id_even_after_renaming() {
        let old = [
            binding("a", 1),
            binding("a", 2),
            binding("a", 3),
            binding("b", 4),
        ];
        let mut new = [
            binding("b", 4),
            binding("a", 5),
            binding("a", 2),
            binding("a", 6),
        ];
        new[2].target_name = Some("Renamed".into());
        new[2].target_2_name = Some("Also renamed".into());
        let tracked = [&old[0].id, &old[1].id];
        assert_eq!(
            unchanged_tracked_hotkeys(&old, &new, tracked.into_iter()),
            HashSet::from([&new[2].id])
        );
        assert!(unchanged_tracked_hotkeys(&old, &new, std::iter::empty()).is_empty());
    }

    #[test]
    fn changed_removed_and_new_bindings_do_not_inherit_key_state() {
        let old = [
            "action", "key", "pad", "mods", "target", "target2", "removed",
        ]
        .map(|id| binding(id, 1));
        let mut new = old.clone();
        new[0].action = HotkeyAction::HoldToMute;
        new[1].shortcut.vk = 2;
        new[2].gamepad = Some(GamepadShortcut {
            inputs: vec![GamepadInput::Button {
                button: GamepadButton::South,
            }],
        });
        new[3].ignore_modifiers = true;
        new[4].target = Some("mic".into());
        new[5].target_2 = Some("speaker".into());
        new[6].id = "added".into();
        let tracked = old.iter().chain(&new).map(|binding| &binding.id);
        assert!(unchanged_tracked_hotkeys(&old, &new, tracked).is_empty());
    }
}

#[cfg(test)]
mod overlay_theme_tests {
    use super::*;

    #[test]
    fn only_placement_changes_request_desktop_previews() {
        let old = Config::default();
        let mut next = old.clone();
        let changes = |next: &Config| placement_changes(&old.overlay, &old.volume.osd, next);
        next.overlay.theme = "Radar".into();
        next.overlay.scale = 125;
        next.volume.osd.theme_colors.insert("Neon".into(), [Some(0xff0000), None]);
        next.volume.osd.corner_radii.insert("Neon".into(), 9);
        next.volume.music.enabled = !old.volume.music.enabled;
        assert_eq!(changes(&next), (false, false));
        next.overlay.position_x += 1.;
        assert_eq!(changes(&next), (true, false));
        next.volume.osd.position_y += 1.;
        assert_eq!(changes(&next), (true, true));
        next.overlay = old.overlay.clone();
        next.volume.osd = old.volume.osd.clone();
        next.volume.osd.display = "Monitor42".into();
        assert_eq!(changes(&next), (false, true));
        next.overlay.display = "Monitor42".into();
        assert_eq!(changes(&next), (true, true));
    }

    #[test]
    fn default_and_retired_themes_use_silence() {
        let mut mic = OverlayConfig::default();
        let mut volume = VolumeConfig::default();
        assert_eq!(mic.theme, "silence!");
        assert_eq!(volume.osd.theme, "silence!");
        for (saved, expected) in [
            ("Custom", "silence!"),
            ("Frosted", "silence!"),
            ("Porcelain", "silence!"),
            ("Arcade", "silence!"),
            ("Opal", "Opal"),
            ("Windows", "Windows"),
            ("Radar", "Radar"),
            ("Blueprint", "Blueprint"),
            ("Paper", "Paper"),
        ] {
            mic.theme = saved.into();
            volume.osd.theme = saved.into();
            normalize_overlay_config(&mut mic);
            normalize_volume_config(&mut volume);
            assert_eq!(mic.theme, expected);
            assert_eq!(volume.osd.theme, expected);
        }
    }
}

#[cfg(test)]
mod runtime_config_file_tests {
    use super::*;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "silence-v2-config-test-{}-{id}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self { path }
        }

        fn assert_only_config(&self, expected: &[u8]) {
            assert_eq!(fs::read(self.path.join("config.json")).unwrap(), expected);
            assert_eq!(fs::read_dir(&self.path).unwrap().count(), 1);
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn config_with_hotkeys(count: usize) -> Config {
        Config {
            hotkeys: (0..count)
                .map(|i| HotkeyBinding {
                    id: format!("hotkey-{i:019}"),
                    ..HotkeyBinding::default()
                })
                .collect(),
            ..Config::default()
        }
    }

    #[test]
    fn atomic_write_creates_and_replaces_pretty_json_across_buffers() {
        let dir = TempDir::new();
        let path = dir.path.join("config.json");
        for config in [config_with_hotkeys(1000), Config::default()] {
            write_json_atomically(&path, &config).unwrap();
            dir.assert_only_config(&serde_json::to_vec_pretty(&config).unwrap());
        }
    }

    #[test]
    fn atomic_write_discards_partial_json_on_serialization_error() {
        struct Fail;
        impl Serialize for Fail {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("injected failure"))
            }
        }

        let dir = TempDir::new();
        let path = dir.path.join("config.json");
        fs::write(&path, b"{}").unwrap();
        let err = write_json_atomically(&path, &("x".repeat(64 * 1024), Fail)).unwrap_err();
        assert_eq!(err.to_string(), "serialize settings");
        dir.assert_only_config(b"{}");
    }

    #[test]
    fn atomic_write_preserves_locked_destination_and_removes_temp() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = TempDir::new();
        let path = dir.path.join("config.json");
        fs::write(&path, b"{}").unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let err = write_json_atomically(&path, &Config::default()).unwrap_err();
        drop(lock);
        assert_eq!(err.to_string(), "replace settings file");
        dir.assert_only_config(b"{}");
    }

    // cargo test --locked --bin silence bench_write_json_atomically -- --ignored --nocapture
    #[test]
    #[ignore = "measures filesystem latency"]
    fn bench_write_json_atomically() {
        let dir = TempDir::new();
        let path = dir.path.join("config.json");
        for config in [
            Config::default(),
            config_with_hotkeys(16),
            config_with_hotkeys(256),
            config_with_hotkeys(1000),
        ] {
            let expected = serde_json::to_vec_pretty(&config).unwrap();
            write_json_atomically(&path, &config).unwrap();
            let mut times = [Duration::ZERO; 31];
            for time in &mut times {
                let start = Instant::now();
                write_json_atomically(&path, &config).unwrap();
                *time = start.elapsed();
            }
            times.sort_unstable();
            dir.assert_only_config(&expected);
            println!(
                "hotkeys={} bytes={} p50={:?} p90={:?}",
                config.hotkeys.len(),
                expected.len(),
                times[times.len() / 2],
                times[times.len() * 9 / 10]
            );
        }
    }

    #[test]
    fn config_markers_match_value_for_legacy_and_unusual_json() {
        fn check(content: &str) {
            let value = serde_json::from_str::<serde_json::Value>(content).ok();
            let object = value.as_ref().and_then(|v| v.as_object());
            let expected = object.map(|o| {
                (
                    o.contains_key("hotkeys"),
                    o.contains_key("modules"),
                    o.contains_key("volume"),
                )
            });
            let actual = config_fields(content).map(|f| (f.hotkeys, f.modules, f.volume));
            assert_eq!(actual, expected, "{content}");
            assert_eq!(
                is_v2_config_json(content),
                matches!(expected, Some((_, false, false))),
                "{content}"
            );
        }

        for json in [
            "null",
            r#"[{"modules":{}}]"#,
            r#"{"other":[{"modules":null,"volume":{},"hotkeys":[]}]}"#,
            r#"{"mod\u0075les":null,"hotkeys":[],"modules":false}"#,
            r#"{"vol\u0075me":null,"hotkeys":null,"hotkeys":[]}"#,
            r#"{"unknown":1e999}"#,
            r#"{"modules":{},"unknown":{"bad":"\uD800"}}"#,
            r#"{"modules":{},"unknown":1e999,"unknown":0}"#,
            r#"{"modules":{},"other":{"\u0024serde_json::private::RawValue":"bad"}}"#,
            r#"{"$serde_json::private::RawValue":"{\"volume\":{}}"}"#,
            r#"{"modules":{},"unfinished":["#,
            r#"{"hotkeys":[]} trailing"#,
        ] {
            check(json);
        }
        for depth in [126, 127, 256] {
            let nested = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
            check(&format!(r#"{{"extra":{nested}}}"#));
            check(&format!(
                r#"{{"modules":{{}},"hotkeys":[],"extra":{nested}}}"#
            ));
        }
    }

    #[test]
    fn hotkey_migration_uses_only_valid_top_level_markers() {
        let parse = |json| parse_config_content(json).unwrap();
        let nested = parse(r#"{"volume":{},"extra":{"hotkeys":[]}}"#);
        assert_eq!(nested.hotkeys.len(), 1);
        assert_eq!(nested.hotkeys[0].shortcut, nested.shortcut);
        assert!(
            parse(r#"{"hot\u006beys":[],"modules":{}}"#)
                .hotkeys
                .is_empty()
        );
        let old = parse(r#"{"hotkeys":[{"action":"SetVolume"}],"extra":{"modules":{}}}"#);
        assert!(old.modules.volume);
        let new = parse(r#"{"hotkeys":[{"action":"SetVolume"}],"mod\u0075les":{}}"#);
        assert!(!new.modules.volume);

        // Config tolerates the unknown value, but Value discarded both markers.
        let invalid = parse(r#"{"hotkeys":[{"action":"SetVolume"}],"modules":{},"extra":1e999}"#);
        assert!(invalid.modules.volume);
        assert_eq!(invalid.hotkeys[0].action, HotkeyAction::ToggleMute);
    }

    #[test]
    fn config_parse_preserves_typed_errors() {
        for json in [
            r#"{"hotkeys":null}"#,
            r#"{"modules":null}"#,
            r#"{"hotkeys":[],"hot\u006beys":[]}"#,
            r#"{"modules":{},"modules":{}}"#,
            r#"{"hotkeys":[],"extra":}"#,
        ] {
            let expected = serde_json::from_str::<Config>(json).unwrap_err();
            assert_eq!(
                parse_config_content(json).unwrap_err().to_string(),
                expected.to_string()
            );
        }
    }

    #[test]
    fn backs_up_v2_config_once_without_overwriting() {
        let dir = TempDir::new();
        let config = dir.path.join("config.json");
        let backup = dir.path.join(V2_CONFIG_BACKUP_FILE);
        let v2_json = r#"{"welcome_completed":true,"hotkeys":[],"sound_settings":{"volume":70}}"#;

        fs::write(&config, v2_json).unwrap();
        assert!(backup_v2_config_if_needed(&config, &backup).unwrap());
        assert_eq!(fs::read_to_string(&backup).unwrap(), v2_json);

        fs::write(&config, r#"{"welcome_completed":false,"hotkeys":[]}"#).unwrap();
        assert!(!backup_v2_config_if_needed(&config, &backup).unwrap());
        assert_eq!(fs::read_to_string(&backup).unwrap(), v2_json);
    }

    #[test]
    fn directory_at_backup_path_does_not_count_as_a_backup() {
        let dir = TempDir::new();
        let config = dir.path.join("config.json");
        let backup = dir.path.join(V2_CONFIG_BACKUP_FILE);
        fs::write(&config, r#"{"hotkeys":[]}"#).unwrap();
        fs::create_dir(&backup).unwrap();
        assert!(backup_v2_config_if_needed(&config, &backup).is_err());
    }

    #[test]
    fn skips_v3_configs_with_modules_or_volume() {
        let dir = TempDir::new();
        let config = dir.path.join("config.json");
        let backup = dir.path.join(V2_CONFIG_BACKUP_FILE);

        fs::write(&config, r#"{"modules":{"microphone":true}}"#).unwrap();
        assert!(!backup_v2_config_if_needed(&config, &backup).unwrap());
        assert!(!backup.exists());

        fs::write(&config, r#"{"volume":{"osd":{}}}"#).unwrap();
        assert!(!backup_v2_config_if_needed(&config, &backup).unwrap());
        assert!(!backup.exists());
    }
}

