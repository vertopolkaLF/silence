// Output-volume foundation shared by the tray icon, OSD, wheel and media keys.
//
// COM callbacks only post to the hidden window. State changes land on the UI
// thread through [`on_output_volume_changed`] and [`on_output_device_changed`].

/// Event-context GUID passed to every volume or mute write this process makes.
/// Notifications that carry it are [`VolumeChangeSource::Own`].
pub const OUTPUT_VOLUME_EVENT_CONTEXT: GUID =
    GUID::from_u128(0x4f8c_2a91_6d3e_4b7a_8c15_2e9f_0b6d_4a73);

const RENDER_GENERATION_MASK: u64 = 0x3FFF_FFFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeChangeSource {
    /// silence! wrote the change (`OUTPUT_VOLUME_EVENT_CONTEXT`).
    Own,
    /// Windows or another process wrote the change.
    External,
}

/// Default console render endpoint. `level` is the master scalar, `0.0..=1.0`.
/// `device_name` is `PKEY_Device_FriendlyName`.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputVolumeState {
    pub device_id: String,
    pub device_name: String,
    pub form_factor: audio_devices::EndpointFormFactorKind,
    pub level: f32,
    pub muted: bool,
}

impl Default for OutputVolumeState {
    fn default() -> Self {
        Self {
            device_id: String::new(),
            device_name: String::new(),
            form_factor: audio_devices::EndpointFormFactorKind::Other,
            level: 0.0,
            muted: false,
        }
    }
}

enum RenderVolumeBind {
    /// Same device, callback already current. Not a device change.
    Unchanged,
    Bound(OutputVolumeState),
    /// No active console render endpoint.
    Missing,
    /// Registration is absent or the read failed for a reason other than a missing device.
    Unavailable,
}

#[windows_core::implement(IAudioEndpointVolumeCallback)]
struct OutputEndpointVolumeSink {
    hwnd: HWND,
    generation: u64,
}

impl windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback_Impl
    for OutputEndpointVolumeSink_Impl
{
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if pnotify.is_null() || self.hwnd.0.is_null() {
            return Ok(());
        }
        let notify = unsafe { &*pnotify };
        let own = notify.guidEventContext == OUTPUT_VOLUME_EVENT_CONTEXT;
        let mut flags = (self.generation & RENDER_GENERATION_MASK) << 2;
        if notify.bMuted.as_bool() {
            flags |= 1;
        }
        if own {
            flags |= 2;
        }
        unsafe {
            let _ = PostMessageW(
                self.hwnd,
                WM_OUTPUT_VOLUME_CHANGED,
                WPARAM(flags as usize),
                LPARAM(notify.fMasterVolume.to_bits() as i32 as isize),
            );
        }
        Ok(())
    }
}

impl AudioNotificationRegistration {
    fn rebind_render_volume(&mut self, force: bool) -> Result<RenderVolumeBind> {
        let device = match unsafe { self.enumerator.GetDefaultAudioEndpoint(eRender, eConsole) } {
            Ok(device) => device,
            Err(err) if err.code() == win32_not_found() => {
                self.clear_render_binding();
                return Ok(RenderVolumeBind::Missing);
            }
            Err(err) => return Err(err).context("get default render endpoint"),
        };
        let device_id = unsafe { endpoint_device_id(&device)? };
        if !force
            && self.render_volume.is_some()
            && self.render_device_id.as_deref() == Some(device_id.as_str())
        {
            return Ok(RenderVolumeBind::Unchanged);
        }

        let device_name = endpoint_friendly_name(&device);
        let form_factor = unsafe { audio_devices::read_form_factor(&device) };
        let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
            .context("activate render endpoint volume")?;
        let generation = self.render_generation.wrapping_add(1).max(1);
        let callback: IAudioEndpointVolumeCallback =
            windows_core::ComObject::new(OutputEndpointVolumeSink {
                hwnd: self.hwnd,
                generation,
            })
            .into_interface();
        unsafe {
            volume
                .RegisterControlChangeNotify(&callback)
                .context("register render volume callback")?;
        }
        // Drop the previous callback only after the new one is registered, so a
        // change that lands during the swap still has a listener.
        self.unregister_render_volume_callback();

        let level = match unsafe { volume.GetMasterVolumeLevelScalar() } {
            Ok(level) => level,
            Err(err) => {
                unsafe {
                    let _ = volume.UnregisterControlChangeNotify(&callback);
                }
                return Err(err).context("read render volume");
            }
        };
        let muted = match unsafe { volume.GetMute() } {
            Ok(muted) => muted.as_bool(),
            Err(err) => {
                unsafe {
                    let _ = volume.UnregisterControlChangeNotify(&callback);
                }
                return Err(err).context("read render mute");
            }
        };

        self.render_volume = Some(volume);
        self.render_volume_callback = Some(callback);
        self.render_device_id = Some(device_id.clone());
        self.render_device_name = Some(device_name.clone());
        self.render_form_factor = form_factor;
        self.render_generation = generation;
        Ok(RenderVolumeBind::Bound(OutputVolumeState {
            device_id,
            device_name,
            form_factor,
            level: level.clamp(0.0, 1.0),
            muted,
        }))
    }

    fn clear_render_binding(&mut self) {
        self.unregister_render_volume_callback();
        self.render_device_id = None;
        self.render_device_name = None;
        self.render_form_factor = audio_devices::EndpointFormFactorKind::Other;
        self.render_generation = self.render_generation.wrapping_add(1);
    }

    fn unregister_render_volume_callback(&mut self) {
        if let (Some(volume), Some(callback)) = (
            self.render_volume.take(),
            self.render_volume_callback.take(),
        ) {
            unsafe {
                if let Err(err) = volume.UnregisterControlChangeNotify(&callback) {
                    eprintln!("failed to unregister render volume callback: {err:?}");
                }
            }
        }
    }

    fn render_identity(
        &self,
    ) -> Option<(String, String, audio_devices::EndpointFormFactorKind, u64)> {
        Some((
            self.render_device_id.clone()?,
            self.render_device_name.clone().unwrap_or_default(),
            self.render_form_factor,
            self.render_generation,
        ))
    }
}

pub fn output_volume_state() -> OutputVolumeState {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .output_volume
        .clone()
}

pub fn volume_module_enabled() -> bool {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .modules
        .volume
}

pub fn microphone_module_enabled() -> bool {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .modules
        .microphone
}

pub fn module_enabled(module: HotkeyModule) -> bool {
    match module {
        HotkeyModule::Microphone => microphone_module_enabled(),
        HotkeyModule::Volume => volume_module_enabled(),
        HotkeyModule::System => true,
    }
}

/// Move the default output by `steps` notches of `volume.wheel.step_percent`.
/// The result snaps onto that grid. A positive step unmutes.
///
/// Wheel and media-key stages call this. Nothing in this stage does, yet.
#[allow(dead_code)]
pub fn step_output_volume(steps: i32) -> Result<()> {
    if steps == 0 {
        return Ok(());
    }
    let changed = with_output_volume(|volume| step_output_volume_on(volume, steps))?;
    if !changed {
        on_output_volume_at_limit();
    }
    Ok(())
}

/// A step past 100% (or below 0%) writes nothing, so Windows sends no change
/// notification. Show the OSD anyway so the press still gets an answer.
fn on_output_volume_at_limit() {
    cancel_external_volume_limit_timer();
    let state = output_volume_state();
    if !output_volume_is_seeded() || state.device_id.is_empty() {
        return;
    }
    if volume_popup::volume_popup_open() {
        return;
    }
    show_volume_osd(volume_osd::VolumeOsdContent::Level {
        percent: output_percent(&state),
        muted: state.muted,
    });
}

/// `level` is a master scalar, clamped to `0.0..=1.0`.
pub fn set_output_volume(level: f32) -> Result<()> {
    let level = level.clamp(0.0, 1.0);
    with_output_volume(|volume| {
        unsafe {
            volume
                .SetMasterVolumeLevelScalar(level, &OUTPUT_VOLUME_EVENT_CONTEXT)
                .context("set output volume")?;
        }
        Ok(())
    })
}

pub fn set_output_mute(muted: bool) -> Result<()> {
    with_output_volume(|volume| {
        unsafe {
            volume
                .SetMute(BOOL::from(muted), &OUTPUT_VOLUME_EVENT_CONTEXT)
                .context("set output mute")?;
        }
        Ok(())
    })
}

pub fn toggle_output_mute() -> Result<()> {
    with_output_volume(|volume| {
        let muted = unsafe { volume.GetMute().context("read output mute")?.as_bool() };
        unsafe {
            volume
                .SetMute(BOOL::from(!muted), &OUTPUT_VOLUME_EVENT_CONTEXT)
                .context("toggle output mute")?;
        }
        Ok(())
    })
}

// Keep enumeration for setup, device management and explicit hotkey targets
// complete. Only filter the quick switchers.
fn switchable_outputs() -> Vec<AudioDevice> {
    let mut devices = render_devices().unwrap_or_default();
    let state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.modules.volume {
        let pair = &state.volume.dual;
        if let Some(label) = pair.pair_label(&devices, &state.advanced.audio_device_name_display)
            && let Some(bus) = devices.iter_mut().find(|d| d.id.eq_ignore_ascii_case(&pair.source))
        {
            // Both fields are used by the Pretty / System / Both formatters.
            // Change only this switcher snapshot, never the Windows endpoint.
            bus.name.clone_from(&label);
            bus.system_name = label;
            bus.form_factor = audio_devices::EndpointFormFactorKind::Speakers;
        }
        hide_paired_outputs(&mut devices, &state.volume, |d| &d.id);
    }
    devices
}

fn hide_paired_outputs<T>(
    devices: &mut Vec<T>,
    volume: &VolumeConfig,
    endpoint: impl Fn(&T) -> &str,
) -> bool {
    // Headphones pause the worker, but the pair is still one selectable output.
    // Leave the surviving speaker accessible if the pair can't be selected.
    let pair = &volume.dual;
    let present = |id: &str| devices.iter().any(|d| id.eq_ignore_ascii_case(endpoint(d)));
    if !volume.hide_dual_speakers
        || !pair.enabled
        || !pair.managed
        || !pair.valid()
        || pair.contains(&pair.source)
        || !present(&pair.source)
        || !pair.speakers.iter().all(|s| present(&s.id))
    {
        return false;
    }
    devices.retain(|d| !pair.contains(endpoint(d)));
    true
}

fn filter_cycle_choices(devices: &mut Vec<RenderDeviceChoice>, state: &AppState) {
    let volume = &state.volume;
    let paired = state.modules.volume && hide_paired_outputs(devices, volume, |d| &d.id);
    let favorites = &volume.favorite_output_devices;
    let pair_favorite = paired && favorites.iter().any(|id| volume.dual.contains(id));
    let favorite = |d: &RenderDeviceChoice| {
        (pair_favorite && volume.dual.source.eq_ignore_ascii_case(&d.id))
            || favorites.contains(&d.id)
    };
    if !favorites.is_empty() && devices.iter().any(favorite) {
        devices.retain(favorite);
    }
}

/// Cycle the console, multimedia and communications defaults together.
/// Favorites are used when at least one of them is currently active; otherwise
/// every active render device is used. The list is ordered by friendly name.
pub fn cycle_output_device(forward: bool) -> Result<()> {
    let mut devices = list_render_devices()?;
    filter_cycle_choices(&mut devices, &STATE.lock().unwrap_or_else(|p| p.into_inner()));
    if devices.is_empty() {
        return Ok(());
    }
    devices.sort_by(|left, right| {
        left.friendly_name
            .to_lowercase()
            .cmp(&right.friendly_name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });

    let len = devices.len();
    let next_index = match devices.iter().position(|device| device.is_default) {
        Some(index) if forward => (index + 1) % len,
        Some(index) => (index + len - 1) % len,
        None if forward => 0,
        None => len - 1,
    };
    if devices[next_index].is_default {
        return Ok(());
    }
    set_default_audio_device(&devices[next_index].id)
}

pub(crate) fn popup_state(state: &OutputVolumeState) -> volume_popup::VolumePopupState {
    volume_popup::VolumePopupState {
        device_id: state.device_id.clone(),
        percent: output_percent(state),
        muted: state.muted,
        device_name: output_display_name(state),
    }
}

fn post_volume_popup(kind: usize, value: isize) {
    // Also called by the mouse hook, which must not wait on the audio state.
    let hwnd = tray_hwnd();
    if !hwnd.0.is_null() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_VOLUME_POPUP, WPARAM(kind), LPARAM(value));
        }
    }
}

/// Called from the popup's thread; the write happens on the tray thread.
pub(crate) fn request_popup_volume(percent: u8) {
    post_volume_popup(0, isize::from(percent.min(100)));
}

pub(crate) fn request_popup_step(steps: i32) {
    post_volume_popup(1, steps as isize);
}

pub(crate) fn request_popup_mute() {
    post_volume_popup(2, 0);
}

/// One active output endpoint, named as the user chose to see names.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PopupOutputDevice {
    pub id: String,
    pub name: String,
    pub kind: volume_osd::DeviceKind,
    pub is_default: bool,
}

/// Active output devices for the popup's switcher. Safe off the tray
/// thread: it joins the thread's COM apartment itself.
pub(crate) fn popup_output_devices() -> Vec<PopupOutputDevice> {
    let Ok(_com) = ComApartment::join_mta() else {
        return Vec::new();
    };
    let mode = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .advanced
        .audio_device_name_display
        .clone();
    let raw_devices = switchable_outputs();
    let pairs: Vec<(&str, &str)> = raw_devices
        .iter()
        .map(|device| (device.name.as_str(), device.system_name.as_str()))
        .collect();
    let labels = disambiguated_device_labels(&pairs, &mode);
    let mut devices: Vec<_> = raw_devices
        .into_iter()
        .zip(labels)
        .map(|(device, label)| PopupOutputDevice {
            kind: output_device_kind_for(
                device.form_factor,
                &format!("{} {}", device.name, device.system_name),
            ),
            name: label,
            id: device.id,
            is_default: device.is_default,
        })
        .collect();
    devices.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    devices
}

/// Makes `id` the default output for every role. Runs on its own thread so
/// the popup never waits on the audio service; the switch comes back to the
/// popup through `on_output_device_changed`.
pub(crate) fn request_popup_output_device(id: String) {
    std::thread::spawn(move || {
        let Ok(_com) = ComApartment::join_mta() else {
            return;
        };
        if let Err(err) = set_default_render_device(&id) {
            eprintln!("volume popup: switching output failed: {err:?}");
        }
    });
}

pub(crate) fn handle_volume_popup_request(kind: usize, value: isize) {
    let result = match kind {
        0 => set_output_volume(value.clamp(0, 100) as f32 / 100.0),
        1 => step_output_volume(value as i32),
        _ => toggle_output_mute(),
    };
    if let Err(err) = result {
        eprintln!("volume popup request failed: {err:?}");
    }
}

/// Single place later stages attach to a level or mute change.
pub fn on_output_volume_changed(state: &OutputVolumeState, source: VolumeChangeSource) {
    cancel_external_volume_limit_timer();
    if source == VolumeChangeSource::External && should_suppress_native_osd() {
        // Bluetooth AVRCP Absolute Volume (and other external hardware volume
        // events) update Core Audio directly and also trigger Explorer's native
        // OSD. Hide it so only silence!'s OSD appears.
        bt_media::suppress_native_osd(tray_hwnd(), *WINDOWS_BUILD_NUMBER);
    }
    // Own writes only: wheel, media keys, and any other silence! call that
    // passes `OUTPUT_VOLUME_EVENT_CONTEXT`. External changes from other apps
    // do not play. Device switches go through `on_output_device_changed` and
    // stay silent. Playback itself is debounced and skipped while muted.
    let arm = if let Ok(mut app) = STATE.lock() {
        app.output_volume = state.clone();
        app.output_volume_seeded = true;
        source == VolumeChangeSource::Own
            && app.modules.volume
            && app.volume.sound.enabled
            && !state.muted
    } else {
        false
    };
    dual_output::sync();
    refresh_volume_tray();
    if volume_popup::volume_popup_open() {
        // The popup already shows the level; a second readout would be noise.
        volume_popup::volume_popup_update(popup_state(state));
        consider_volume_change_sound(source, state.muted, arm);
        return;
    }
    show_volume_osd(volume_osd::VolumeOsdContent::Level {
        percent: output_percent(state),
        muted: state.muted,
    });
    consider_volume_change_sound(source, state.muted, arm);
}

/// Single place later stages attach to a default-output switch.
/// Fires once per device id change, whether silence! or Windows switched it.
pub fn on_output_device_changed(state: &OutputVolumeState) {
    if let Ok(mut app) = STATE.lock() {
        app.output_volume = state.clone();
        app.output_volume_seeded = true;
    }
    dual_output::sync();
    refresh_volume_tray();
    volume_popup::volume_popup_update(popup_state(state));
    let show_device = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .volume
        .osd
        .show_on_device_change;
    if show_device && !state.device_id.is_empty() {
        show_volume_osd(volume_osd::VolumeOsdContent::Device {
            name: output_display_name(state),
            kind: output_device_kind_for(state.form_factor, &state.device_name),
            percent: output_percent(state),
            muted: state.muted,
        });
    }
    // No sound for device switches; volume ticks are own level/mute changes only.
    cancel_volume_change_sound();
}

/// Last seen on/off of Caps, Num and Scroll Lock, one bit per
/// [`volume_osd::LockKey`]. `LOCK_KEYS_UNKNOWN` until the first read.
static LOCK_KEYS_ON: AtomicU8 = AtomicU8::new(LOCK_KEYS_UNKNOWN);
const LOCK_KEYS_UNKNOWN: u8 = 0xFF;
const LOCK_KEYS: [volume_osd::LockKey; 3] = [
    volume_osd::LockKey::Caps,
    volume_osd::LockKey::Num,
    volume_osd::LockKey::Scroll,
];

fn read_lock_keys() -> u8 {
    LOCK_KEYS.iter().fold(0, |bits, key| {
        let on = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(key.vk() as i32) } & 1 != 0;
        bits | (u8::from(on) << *key as u8)
    })
}

/// Record the lock states at startup, so the first change has something to
/// compare against.
pub(crate) fn prime_lock_keys() {
    LOCK_KEYS_ON.store(read_lock_keys(), Ordering::Relaxed);
}

/// A lock key or Shift moved a moment ago. Show the OSD only for a state that
/// actually changed: a remapped or swallowed key toggles nothing.
pub(crate) fn check_lock_keys() {
    let now = read_lock_keys();
    let before = LOCK_KEYS_ON.swap(now, Ordering::Relaxed);
    if before == LOCK_KEYS_UNKNOWN {
        return;
    }
    let changed = now ^ before;
    let Some(key) = LOCK_KEYS.into_iter().find(|key| changed & (1 << *key as u8) != 0) else {
        return;
    };
    let wanted = {
        let app = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        app.volume.osd.show_on_lock_keys
    };
    if wanted {
        let on = now & (1 << key as u8) != 0;
        show_volume_osd(volume_osd::VolumeOsdContent::LockKey { key, on });
    }
}

static LAST_DEFAULT_CAPTURE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The default microphone changed: show the device OSD with its name, like
/// an output switch. The first call only records the current default.
pub(crate) fn on_capture_endpoints_changed() {
    let Some(device) = capture_devices()
        .ok()
        .and_then(|devices| devices.into_iter().find(|device| device.is_default))
    else {
        return;
    };
    let changed = {
        let mut last = LAST_DEFAULT_CAPTURE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = last.as_deref().is_some_and(|id| id != device.id);
        *last = Some(device.id.clone());
        changed
    };
    if !changed {
        return;
    }
    let (show, mode) = {
        let app = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            app.volume.osd.show_on_device_change,
            app.advanced.audio_device_name_display.clone(),
        )
    };
    if show {
        show_volume_osd(volume_osd::VolumeOsdContent::Device {
            name: device.display_name(&mode),
            kind: volume_osd::DeviceKind::Microphone,
            percent: 0,
            muted: false,
        });
    }
}

// The tray tip asks on every volume step. The same bus ID can represent a
// different pair after a settings change or a physical speaker rename.
static OUTPUT_NAME_CACHE: Mutex<Option<(String, String, String, String)>> = Mutex::new(None);

fn refresh_output_names() {
    OUTPUT_NAME_CACHE.lock().unwrap().take();
    refresh_volume_tray();
    if volume_popup::volume_popup_open() {
        volume_popup::volume_popup_update(popup_state(&output_volume_state()));
    }
}

fn output_display_name(state: &OutputVolumeState) -> String {
    let mode = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .advanced
        .audio_device_name_display
        .clone();
    if let Some((id, cached_mode, raw, name)) = OUTPUT_NAME_CACHE.lock().unwrap().as_ref()
        && *id == state.device_id
        && *cached_mode == mode
        && *raw == state.device_name
    {
        return name.clone();
    }
    let name = switchable_outputs()
        .into_iter()
        .find(|device| device.id == state.device_id)
        .map(|device| device.display_name(&mode))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| state.device_name.clone());
    *OUTPUT_NAME_CACHE.lock().unwrap() = Some((
        state.device_id.clone(),
        mode,
        state.device_name.clone(),
        name.clone(),
    ));
    name
}

fn output_percent(state: &OutputVolumeState) -> u8 {
    (state.level.clamp(0.0, 1.0) * 100.0).round() as u8
}

fn output_device_kind_for(
    form_factor: audio_devices::EndpointFormFactorKind,
    name: &str,
) -> volume_osd::DeviceKind {
    match form_factor {
        audio_devices::EndpointFormFactorKind::Headphones
        | audio_devices::EndpointFormFactorKind::Headset => volume_osd::DeviceKind::Headphones,
        audio_devices::EndpointFormFactorKind::Monitor => volume_osd::DeviceKind::Display,
        audio_devices::EndpointFormFactorKind::Speakers => match output_device_kind(name) {
            kind @ (volume_osd::DeviceKind::Headphones | volume_osd::DeviceKind::Display) => kind,
            _ => volume_osd::DeviceKind::Speakers,
        },
        _ => output_device_kind(name),
    }
}

/// Friendly names are all we have cheaply; good enough to pick a glyph.
fn output_device_kind(name: &str) -> volume_osd::DeviceKind {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["headphone", "headset", "earphone", "buds", "airpods", "наушник", "гарнитур"]) {
        volume_osd::DeviceKind::Headphones
    } else if has(&["hdmi", "displayport", "display", "monitor", "nvidia high definition", "монитор"]) {
        volume_osd::DeviceKind::Display
    } else if has(&["speaker", "динамик", "колонк", "realtek"]) {
        volume_osd::DeviceKind::Speakers
    } else {
        volume_osd::DeviceKind::Other
    }
}

fn volume_osd_style(config: &VolumeConfig) -> volume_osd::VolumeOsdStyle {
    let osd = &config.osd;
    volume_osd::VolumeOsdStyle {
        theme: osd.theme.clone(),
        fonts: osd.theme_fonts.get(&osd.theme).cloned().unwrap_or_default(),
        colors: osd.theme_colors.get(&osd.theme).copied().unwrap_or_default(),
        display: osd.display.clone(),
        position_x: osd.position_x,
        position_y: osd.position_y,
        duration_ms: osd.duration_ms,
        while_muted: osd.visibility == VolumeOsdVisibility::OnChangeAndWhileMuted,
        enabled: osd.enabled,
        scale: osd.scale.clamp(10, 400) as f32 / 100.0,
        corner_radius: osd.corner_radii.get(&osd.theme).map(|radius| f32::from(*radius)),
        show_media: config.music.enabled && config.music.on_volume_change,
        fade_on_hover: osd.fade_on_hover,
        interactive: osd.interactive,
    }
}

fn show_volume_osd(content: volume_osd::VolumeOsdContent) {
    let (enabled, style) = {
        let app = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            app.modules.volume && app.volume.osd.enabled,
            volume_osd_style(&app.volume),
        )
    };
    if !enabled {
        return;
    }
    volume_osd::volume_osd_show(content, &style);
}

/// The wheel moved one app's volume (over its taskbar button). Any thread.
/// `preview` is where the taskbar's window preview probably is.
pub(crate) fn show_app_volume_osd(app: volume_sessions::AppVolume, preview: Option<RECT>) {
    let icon = app
        .icon_path
        .as_deref()
        .and_then(|path| volume_sessions::app_icon_png(path, APP_OSD_ICON_PX));
    show_volume_osd(volume_osd::VolumeOsdContent::App {
        key: app.key,
        icon,
        percent: app.percent,
        muted: app.muted,
        avoid: preview,
    });
}

/// App icons in the OSD are drawn from this many pixels, enough for 2x scale.
const APP_OSD_ICON_PX: u32 = 64;

static OSD_POSITIONING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// "Move OSD" belongs to the settings window; end it if that window closed.
pub(crate) fn check_volume_osd_positioning() {
    if !OSD_POSITIONING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let title = wide(SETTINGS_WINDOW_TITLE);
    let settings_open = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) }
        .is_ok_and(|hwnd| !hwnd.0.is_null());
    if !settings_open {
        set_volume_osd_positioning(false);
    }
}

/// Settings "Move OSD": show the OSD with the current level and let it be dragged.
pub(crate) fn set_volume_osd_positioning(active: bool) {
    OSD_POSITIONING.store(active, std::sync::atomic::Ordering::Relaxed);
    if active {
        let state = output_volume_state();
        show_volume_osd(volume_osd::VolumeOsdContent::Level {
            percent: output_percent(&state),
            muted: state.muted,
        });
    }
    volume_osd::volume_osd_set_positioning(active);
}

/// A drag ended: save the new display and position like any other setting.
pub(crate) fn save_moved_volume_osd() {
    let Some((display, x, y)) = volume_osd::take_moved_position() else {
        return;
    };
    match config_transaction(|config| {
        config.volume.osd.display = display;
        config.volume.osd.position_x = x;
        config.volume.osd.position_y = y;
        Ok(())
    }) {
        Ok((config, modified)) => apply_live_config(&config, modified),
        Err(err) => eprintln!("failed to save volume OSD position: {err:#}"),
    }
}

pub(crate) fn show_status_osd(label: impl Into<String>, kind: volume_osd::DeviceKind) {
    show_volume_osd(volume_osd::VolumeOsdContent::Device {
        name: label.into(),
        kind,
        percent: 0,
        muted: false,
    });
}

/// Explicitly show the current track on the music OSD regardless of event toggles.
pub(crate) fn show_now_playing_osd(
    track: std::sync::Arc<media_session::NowPlaying>,
    playing: bool,
) {
    let style = {
        let app = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        music_osd_style(&app.volume)
    };
    let action = if playing {
        volume_osd::MediaAction::Play
    } else {
        volume_osd::MediaAction::Pause
    };
    volume_osd::volume_osd_show(volume_osd::VolumeOsdContent::Media { track, action }, &style);
}

/// The music widget, from the media session watcher's thread. Each kind of
/// event has its own switch on the Music page.
pub(crate) fn show_music_osd(
    track: std::sync::Arc<media_session::NowPlaying>,
    action: volume_osd::MediaAction,
) {
    let style = {
        let app = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let music = &app.volume.music;
        let wanted = match action {
            volume_osd::MediaAction::Play | volume_osd::MediaAction::Pause => music.on_play_pause,
            volume_osd::MediaAction::Next | volume_osd::MediaAction::Previous => music.on_skip,
            volume_osd::MediaAction::UpNext => music.up_next,
        };
        if !app.modules.volume || !music.enabled || !wanted {
            return;
        }
        music_osd_style(&app.volume)
    };
    volume_osd::volume_osd_show(volume_osd::VolumeOsdContent::Media { track, action }, &style);
}

/// The volume OSD's look and place, with the Music page's own duration. The
/// widget shows even while the volume OSD itself is switched off.
fn music_osd_style(config: &VolumeConfig) -> volume_osd::VolumeOsdStyle {
    let mut style = volume_osd_style(config);
    style.enabled = true;
    style.while_muted = false;
    style.duration_ms = config.music.duration_ms;
    style
}

pub(crate) fn preview_volume_osd() {
    let state = output_volume_state();
    if state.device_id.is_empty() {
        return;
    }
    show_volume_osd(volume_osd::VolumeOsdContent::Level {
        percent: output_percent(&state),
        muted: state.muted,
    });
}

/// Called after a config reload so a visible OSD restyles, hides or (in
/// "while muted" mode) appears without waiting for the next volume change.
pub(crate) fn apply_volume_osd_config(config: &Config, was_pinned: bool) {
    let style = volume_osd_style(&config.volume);
    if volume_popup::volume_popup_open() {
        volume_popup::volume_popup_update(popup_state(&output_volume_state()));
    }
    if !config.modules.volume {
        volume_osd::volume_osd_hide();
        return;
    }
    let music = &config.volume.music;
    volume_osd::volume_osd_apply_style(&style, music.enabled.then_some(music.duration_ms));
    // Only entering "while muted" should summon a hidden OSD.
    if !style.enabled || was_pinned || !style.while_muted {
        return;
    }
    let state = output_volume_state();
    if state.muted && !state.device_id.is_empty() {
        show_volume_osd(volume_osd::VolumeOsdContent::Level {
            percent: output_percent(&state),
            muted: true,
        });
    }
}

pub(crate) fn handle_output_volume_message(wparam: WPARAM, lparam: LPARAM) {
    let generation = (wparam.0 as u64) >> 2;
    let muted = wparam.0 & 1 != 0;
    let own = wparam.0 & 2 != 0;
    let level = f32::from_bits(lparam.0 as u32);
    if !level.is_finite() {
        return;
    }
    let Some((device_id, device_name, form_factor, bound_generation)) = render_identity() else {
        return;
    };
    if generation != (bound_generation & RENDER_GENERATION_MASK) {
        return;
    }
    observe_output_state(
        OutputVolumeState {
            device_id,
            device_name,
            form_factor,
            level: level.clamp(0.0, 1.0),
            muted,
        },
        Some(if own {
            VolumeChangeSource::Own
        } else {
            VolumeChangeSource::External
        }),
    );
}

pub(crate) fn handle_output_device_changed() {
    let previous_id = output_volume_state().device_id;
    let outcome = rebind_output_volume_for_message();
    // A same-id rebind means the old interface was dead. Publish the level we
    // just read; a real device switch is reported by `observe_output_state`.
    let same_device = matches!(
        &outcome,
        RenderVolumeBind::Bound(state) if state.device_id == previous_id
    );
    publish_render_bind(outcome, same_device);
}

/// Rebind the console render callback. If the cached interface is dead but the
/// device id did not change, replace it. Does not publish hub events.
pub(crate) fn rebind_output_volume_for_message() -> RenderVolumeBind {
    let outcome = rebind_output_volume_callback(false);
    if matches!(outcome, RenderVolumeBind::Unchanged) && read_bound_render_state().is_err() {
        rebind_output_volume_callback(true)
    } else {
        outcome
    }
}

/// Bind the render callback without telling the volume hub.
/// The settings process uses this so it does not run tray/OSD hooks.
pub(crate) fn rebind_output_volume_callback(force: bool) -> RenderVolumeBind {
    AUDIO_NOTIFICATION_REGISTRATION.with(|registration| {
        let mut registration = registration.borrow_mut();
        let Some(registration) = registration.as_mut() else {
            return RenderVolumeBind::Unavailable;
        };
        let rebound = registration.rebind_render_volume(force);
        match rebound {
            Ok(outcome) => outcome,
            Err(err) if error_is_device_invalidated(&err) && !force => {
                match registration.rebind_render_volume(true) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        eprintln!("failed to rebind render volume after invalidation: {err:?}");
                        registration.clear_render_binding();
                        RenderVolumeBind::Missing
                    }
                }
            }
            Err(err) if error_is_missing_endpoint(&err) => {
                registration.clear_render_binding();
                RenderVolumeBind::Missing
            }
            Err(err) => {
                eprintln!("failed to rebind render volume: {err:?}");
                RenderVolumeBind::Unavailable
            }
        }
    })
}

fn publish_render_bind(outcome: RenderVolumeBind, level_refresh: bool) {
    match outcome {
        RenderVolumeBind::Unavailable => {}
        RenderVolumeBind::Unchanged => {
            if !output_volume_is_seeded()
                && let Ok(state) = read_bound_render_state()
            {
                observe_output_state(state, None);
            }
        }
        RenderVolumeBind::Missing => observe_output_state(OutputVolumeState::default(), None),
        RenderVolumeBind::Bound(state) => observe_output_state(
            state,
            level_refresh.then_some(VolumeChangeSource::External),
        ),
    }
}

fn observe_output_state(state: OutputVolumeState, volume_source: Option<VolumeChangeSource>) {
    let previous = output_volume_state();
    let seeded = output_volume_is_seeded();
    if !seeded {
        {
            let mut app = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            app.output_volume = state;
            app.output_volume_seeded = true;
        }
        // The hub stays quiet on the first sample so startup does not show an OSD.
        dual_output::sync();
        // The tray icon still has to leave the placeholder level.
        refresh_volume_tray();
        return;
    }
    if previous.device_id != state.device_id {
        on_output_device_changed(&state);
        return;
    }
    if let Some(source) = volume_source
        && output_snapshot_changed(&previous, &state)
    {
        on_output_volume_changed(&state, source);
    }
}

fn output_volume_is_seeded() -> bool {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .output_volume_seeded
}

fn output_snapshot_changed(previous: &OutputVolumeState, next: &OutputVolumeState) -> bool {
    previous.device_id != next.device_id
        || previous.device_name != next.device_name
        || previous.muted != next.muted
        || (previous.level - next.level).abs() > 0.0005
}

fn render_identity() -> Option<(String, String, audio_devices::EndpointFormFactorKind, u64)> {
    AUDIO_NOTIFICATION_REGISTRATION
        .with(|registration| registration.borrow().as_ref().and_then(|registration| registration.render_identity()))
}

fn read_bound_render_state() -> Result<OutputVolumeState> {
    AUDIO_NOTIFICATION_REGISTRATION.with(|registration| {
        let registration = registration.borrow();
        let registration = registration
            .as_ref()
            .context("audio notifications are not registered")?;
        let volume = registration
            .render_volume
            .as_ref()
            .context("render volume is not bound")?;
        let device_id = registration
            .render_device_id
            .clone()
            .context("render device is not bound")?;
        let device_name = registration.render_device_name.clone().unwrap_or_default();
        let form_factor = registration.render_form_factor;
        let level = unsafe { volume.GetMasterVolumeLevelScalar().context("read render volume")? };
        let muted = unsafe { volume.GetMute().context("read render mute")?.as_bool() };
        Ok(OutputVolumeState {
            device_id,
            device_name,
            form_factor,
            level: level.clamp(0.0, 1.0),
            muted,
        })
    })
}

#[allow(dead_code)]
/// `false` when the level and mute were already where the step lands.
fn step_output_volume_on(volume: &IAudioEndpointVolume, steps: i32) -> Result<bool> {
    let step_percent = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .volume
        .wheel
        .step_percent
        .max(1);
    let current = unsafe { volume.GetMasterVolumeLevelScalar().context("read output volume")? };
    let muted = unsafe { volume.GetMute().context("read output mute")?.as_bool() };
    let next = stepped_output_percent(current, steps, step_percent);
    let unmute = steps > 0 && muted;
    let target = f32::from(next) / 100.0;
    if (current - target).abs() < 0.0005 && !unmute {
        return Ok(false);
    }
    unsafe {
        volume
            .SetMasterVolumeLevelScalar(target, &OUTPUT_VOLUME_EVENT_CONTEXT)
            .context("step output volume")?;
        if unmute {
            volume
                .SetMute(BOOL::from(false), &OUTPUT_VOLUME_EVENT_CONTEXT)
                .context("unmute output while increasing volume")?;
        }
    }
    Ok(true)
}

#[allow(dead_code)]
fn stepped_output_percent(current: f32, steps: i32, step_percent: u8) -> u8 {
    let step = i32::from(step_percent.max(1));
    let current_percent = (current.clamp(0.0, 1.0) * 100.0).round() as i32;
    if steps == 0 {
        return current_percent.clamp(0, 100) as u8;
    }
    let remainder = current_percent.rem_euclid(step);
    let (on_grid, consumed) = if remainder == 0 {
        (current_percent, 0)
    } else if steps > 0 {
        (current_percent + (step - remainder), 1)
    } else {
        (current_percent - remainder, 1)
    };
    let remaining_steps = steps - steps.signum() * consumed;
    (on_grid + remaining_steps * step).clamp(0, 100) as u8
}

fn with_output_volume<T>(operation: impl Fn(&IAudioEndpointVolume) -> Result<T>) -> Result<T> {
    match output_volume() {
        Ok(volume) => match operation(&volume) {
            Err(err) if error_is_device_invalidated(&err) => {
                recover_invalidated_output_volume();
                operation(&output_volume()?)
            }
            other => other,
        },
        Err(err) if error_is_device_invalidated(&err) => {
            recover_invalidated_output_volume();
            operation(&output_volume()?)
        }
        Err(err) => Err(err),
    }
}

fn recover_invalidated_output_volume() {
    let hwnd = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .hwnd;
    if hwnd.0.is_null() {
        return;
    }
    let on_window_thread =
        unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() };
    if on_window_thread {
        publish_render_bind(rebind_output_volume_callback(true), true);
    } else {
        post_audio_window_message(hwnd, WM_OUTPUT_DEVICE_CHANGED);
    }
}

#[derive(Clone)]
struct RenderDeviceChoice {
    id: String,
    friendly_name: String,
    is_default: bool,
}

fn list_render_devices() -> Result<Vec<RenderDeviceChoice>> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|device| endpoint_device_id(&device).ok());
        let collection = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .context("enumerate render endpoints")?;
        let count = collection.GetCount().context("count render endpoints")?;
        let mut devices = Vec::with_capacity(count as usize);
        for index in 0..count {
            let device = collection.Item(index).context("get render endpoint")?;
            let id = endpoint_device_id(&device)?;
            let friendly_name = endpoint_friendly_name(&device);
            let is_default = default_id.as_deref() == Some(id.as_str());
            devices.push(RenderDeviceChoice {
                id,
                friendly_name,
                is_default,
            });
        }
        Ok(devices)
    }
}

fn win32_not_found() -> HRESULT {
    HRESULT::from_win32(ERROR_NOT_FOUND.0)
}

fn error_is_device_invalidated(err: &anyhow::Error) -> bool {
    windows_error_code(err).is_some_and(|code| code == AUDCLNT_E_DEVICE_INVALIDATED)
}

fn error_is_missing_endpoint(err: &anyhow::Error) -> bool {
    windows_error_code(err)
        .is_some_and(|code| code == win32_not_found() || code == AUDCLNT_E_DEVICE_INVALIDATED)
}

fn windows_error_code(err: &anyhow::Error) -> Option<HRESULT> {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<windows::core::Error>().map(|error| error.code()))
}

#[cfg(test)]
mod output_device_kind_tests {
    use super::*;

    #[test]
    fn overlay_controls_are_opt_in_and_shared_with_music() {
        let mut volume = VolumeConfig::default();
        volume.osd = serde_json::from_str("{}").unwrap();
        assert!(volume.osd.fade_on_hover);
        assert!(!volume_osd_style(&volume).interactive);
        volume.osd.interactive = true;
        let saved = serde_json::to_string(&volume).unwrap();
        let restored: VolumeConfig = serde_json::from_str(&saved).unwrap();
        assert!(volume_osd_style(&restored).interactive);
        assert!(music_osd_style(&restored).interactive);
        assert!(restored.osd.fade_on_hover);
    }

    #[test]
    fn form_factor_detects_renamed_bluetooth_headphones() {
        assert_eq!(
            output_device_kind_for(
                audio_devices::EndpointFormFactorKind::Headphones,
                "Sony WF (WF-1000XM5)",
            ),
            volume_osd::DeviceKind::Headphones
        );
        assert_eq!(
            output_device_kind_for(
                audio_devices::EndpointFormFactorKind::Headset,
                "Headset",
            ),
            volume_osd::DeviceKind::Headphones
        );
        assert_eq!(
            output_device_kind_for(
                audio_devices::EndpointFormFactorKind::Speakers,
                "Big Sound (Realtek(R) Audio)",
            ),
            volume_osd::DeviceKind::Speakers
        );
    }
}
