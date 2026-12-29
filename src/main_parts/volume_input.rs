// Tray-only wiring from the low-level hooks to output volume.
//
// The settings process installs `mouse_proc` on its own thread. It never sets
// [`TRAY_VOLUME_HOOKS`], so it does not swallow wheels, post volume messages,
// or reinstall hooks.

static TRAY_VOLUME_HOOKS: AtomicBool = AtomicBool::new(false);
static VOLUME_MODULE_ON: AtomicBool = AtomicBool::new(false);
static VOLUME_OSD_ENABLED: AtomicBool = AtomicBool::new(false);
/// The music widget wants play/pause/next/previous key presses.
static MUSIC_KEYS_ON: AtomicBool = AtomicBool::new(false);
/// Timestamp (`HOOK_CLOCK` millis) of the most recent keyboard volume key
/// swallowed by `WH_KEYBOARD_LL`, so matching HID Consumer Control reports do
/// not schedule a redundant external limit-OSD fallback.
static LAST_KEYBOARD_VOLUME_KEY_MILLIS: AtomicU64 = AtomicU64::new(0);
/// Transport key currently held, so auto-repeat counts as one press.
static MEDIA_KEY_HELD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Buttons whose press on the OSD was swallowed, indexed by virtual key.
static OSD_CLICKS_HELD: AtomicU32 = AtomicU32::new(0);
static TASKBAR_APP_WHEEL: AtomicBool = AtomicBool::new(false);
static WHEEL_FULLSCREEN: RwLock<Option<wheel_volume::FullscreenSnapshot>> = RwLock::new(None);
static WHEEL_ZONE: AtomicU8 = AtomicU8::new(0);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_KEYBOARD_HOOK_MILLIS: AtomicU64 = AtomicU64::new(0);
static LAST_MOUSE_HOOK_MILLIS: AtomicU64 = AtomicU64::new(0);
static HOOK_CLOCK: Lazy<Instant> = Lazy::new(Instant::now);
/// Timestamp (`HOOK_CLOCK` millis) of the latest non-media keyboard press or
/// mouse button press/release (ignores mouse movement and scroll wheel).
static LAST_DIRECT_INPUT_MILLIS: AtomicU64 = AtomicU64::new(0);
/// Latest `WheelTargets::icon_hidden_in_overflow` from the tray UI thread.
///
/// TODO: the settings process cannot see this yet. Share it over IPC when the
/// settings UI needs the "icon is in the overflow" hint.
static VOLUME_ICON_HIDDEN_IN_OVERFLOW: AtomicBool = AtomicBool::new(false);
static WHEEL_TARGETS: Lazy<RwLock<wheel_volume::WheelTargets>> =
    Lazy::new(|| RwLock::new(wheel_volume::WheelTargets::new()));
static WHEEL_ACCUMULATOR: Lazy<Mutex<wheel_volume::WheelAccumulator>> =
    Lazy::new(|| Mutex::new(wheel_volume::WheelAccumulator::new()));

/// Called once the hidden window exists, before the low-level hooks are installed.
fn mark_tray_input_hooks_ready() {
    TRAY_VOLUME_HOOKS.store(true, Ordering::Relaxed);
    reset_hook_health();
    sync_volume_input_runtime();
}

fn note_hook_event(timestamp: &AtomicU64) {
    let millis = HOOK_CLOCK.elapsed().as_millis();
    timestamp.store(millis.min(u128::from(u64::MAX)) as u64, Ordering::Relaxed);
}

fn reset_hook_health() {
    note_hook_event(&LAST_KEYBOARD_HOOK_MILLIS);
    note_hook_event(&LAST_MOUSE_HOOK_MILLIS);
}

fn last_hook_event(timestamp: &AtomicU64) -> Instant {
    *HOOK_CLOCK + Duration::from_millis(timestamp.load(Ordering::Relaxed))
}

fn tray_hwnd() -> HWND {
    HWND(TRAY_HWND.load(Ordering::Relaxed) as *mut c_void)
}

fn wheel_zone_code(zone: WheelZone) -> u8 {
    match zone {
        WheelZone::Off => 0,
        WheelZone::TrayIcon => 1,
        WheelZone::NotificationArea => 2,
        WheelZone::Taskbar => 3,
    }
}

fn hook_wheel_zone() -> wheel_volume::WheelZone {
    match WHEEL_ZONE.load(Ordering::Relaxed) {
        1 => wheel_volume::WheelZone::TrayIcon,
        2 => wheel_volume::WheelZone::NotificationArea,
        3 => wheel_volume::WheelZone::Taskbar,
        _ => wheel_volume::WheelZone::Off,
    }
}

fn wheel_targets_refresh_wanted() -> bool {
    TRAY_VOLUME_HOOKS.load(Ordering::Relaxed)
        && VOLUME_MODULE_ON.load(Ordering::Relaxed)
        && (WHEEL_ZONE.load(Ordering::Relaxed) != 0 || TASKBAR_APP_WHEEL.load(Ordering::Relaxed))
}

fn wheel_refresh_ms() -> u32 {
    wheel_volume::REFRESH_INTERVAL.as_millis().min(u128::from(u32::MAX)) as u32
}

/// Publish hook flags and start or stop the wheel-rect timer.
///
/// No-op in the settings process. Call on the tray UI thread (`apply_live_config`
/// and once at startup, because the first config load does not go through
/// `apply_live_config` after the hidden window exists).
fn sync_volume_input_runtime() {
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
        return;
    }
    let (hwnd, module_on, osd_enabled, zone, app_buttons, step, volume_sound, music) = {
        let state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            state.hwnd,
            state.modules.volume,
            state.volume.osd.enabled,
            state.volume.wheel.zone,
            state.volume.wheel.app_buttons,
            state.volume.wheel.step_percent,
            volume_sound_settings(&state),
            state.volume.music.clone(),
        )
    };
    volume_sessions::ducking::sync();
    let was_refreshing = wheel_targets_refresh_wanted();
    TASKBAR_APP_WHEEL.store(module_on && app_buttons, Ordering::Relaxed);
    taskbar_apps::configure(module_on && app_buttons, step);
    let music_on = module_on && music.enabled;
    MUSIC_KEYS_ON.store(
        music_on && (music.on_play_pause || music.on_skip),
        Ordering::Relaxed,
    );
    if music_on {
        // Up next needs the track history, not just the moments after a key.
        media_session::start();
    }
    let zone_code = wheel_zone_code(zone);
    VOLUME_MODULE_ON.store(module_on, Ordering::Relaxed);
    VOLUME_OSD_ENABLED.store(osd_enabled, Ordering::Relaxed);
    WHEEL_ZONE.store(zone_code, Ordering::Relaxed);
    TRAY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);

    if !should_suppress_native_osd() {
        cancel_external_volume_limit_timer();
        bt_media::restore_native_osd(hwnd);
    }

    if module_on {
        // The debounced tick only plays mute_theme. Loading both sides can
        // evict an active microphone sound when all three cues are large.
        if volume_sound.enabled && let Err(error) = load_configured_sound(&volume_sound, true) {
            eprintln!("failed to preload volume tick: {error:#}");
        }
    } else {
        cancel_volume_change_sound();
    }
    if hwnd.0.is_null() {
        return;
    }

    // `SetTimer` restarts the countdown, so leave a running timer alone when an
    // unrelated setting is saved. Rects still refresh on the 1s tick.
    let refresh = module_on && (zone_code != 0 || app_buttons);
    unsafe {
        if refresh && !was_refreshing {
            let _ = SetTimer(hwnd, ID_WHEEL_REFRESH_TIMER, wheel_refresh_ms(), None);
        } else if !refresh && was_refreshing {
            let _ = KillTimer(hwnd, ID_WHEEL_REFRESH_TIMER);
            if let Ok(mut accumulator) = WHEEL_ACCUMULATOR.lock() {
                *accumulator = wheel_volume::WheelAccumulator::new();
            }
        }
    }
    if refresh && !was_refreshing {
        refresh_wheel_targets();
    }
}

/// Rebuild cached wheel hit rects. Tray UI thread.
///
/// Safe to call when the volume icon does not exist yet: the icon rect stays
/// empty and taskbar / notification rects still update. The tray-icon code
/// should call this again after `NIM_ADD` / `NIM_MODIFY` on [`ID_VOLUME_TRAY`].
fn refresh_wheel_targets_now() {
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
        return;
    }
    let fullscreen = wheel_volume::FullscreenSnapshot::read();
    *WHEEL_FULLSCREEN.write().unwrap() = Some(fullscreen);
    if WHEEL_ZONE.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut next = wheel_volume::WheelTargets::new();
    next.refresh(tray_hwnd(), ID_VOLUME_TRAY);
    // TODO: settings cannot read `VOLUME_ICON_HIDDEN_IN_OVERFLOW` (no IPC).
    let hidden = next.icon_hidden_in_overflow();
    // Publish only after the shell queries finish, and free the old cache after unlocking.
    let previous = std::mem::replace(
        &mut *WHEEL_TARGETS.write().unwrap_or_else(|err| err.into_inner()),
        next,
    );
    drop(previous);
    VOLUME_ICON_HIDDEN_IN_OVERFLOW.store(hidden, Ordering::Relaxed);
}

#[allow(dead_code)] // later settings bridge; this stage only stores the flag
pub(crate) fn volume_icon_hidden_in_overflow() -> bool {
    VOLUME_ICON_HIDDEN_IN_OVERFLOW.load(Ordering::Relaxed)
}

/// Pointer moved: lets the taskbar-app worker re-read the buttons while the
/// pointer is over a taskbar. Tray only, never blocks.
fn taskbar_app_hover(lparam: LPARAM) {
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) || lparam.0 == 0 {
        return;
    }
    let mouse = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
    taskbar_apps::hover(mouse.pt);
}

/// `true` when the wheel is over the taskbar button of an app playing sound:
/// that app's volume changes instead. Wins over the wheel zone. Never blocks.
fn taskbar_app_wheel(message: u32, lparam: LPARAM) -> bool {
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) || !VOLUME_MODULE_ON.load(Ordering::Relaxed) {
        return false;
    }
    match wheel_volume::decode_wheel(message, lparam) {
        Some((pt, delta, false)) if !wheel_blocked_by_fullscreen(pt) => {
            taskbar_apps::wheel(pt, delta)
        }
        _ => false,
    }
}

/// `true` when this wheel event was posted to the tray.
fn volume_wheel_should_swallow(message: u32, lparam: LPARAM) -> bool {
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) || !VOLUME_MODULE_ON.load(Ordering::Relaxed) {
        return false;
    }
    let zone = hook_wheel_zone();
    if zone == wheel_volume::WheelZone::Off {
        return false;
    }
    let Some((pt, delta, injected)) = wheel_volume::decode_wheel(message, lparam) else {
        return false;
    };
    if injected || wheel_blocked_by_fullscreen(pt) {
        return false;
    }
    let hit = WHEEL_TARGETS
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .hit(pt, zone);
    if !hit {
        return false;
    }
    let hwnd = tray_hwnd();
    !hwnd.0.is_null()
        && unsafe {
            PostMessageW(
                hwnd,
                WM_VOLUME_WHEEL,
                WPARAM(delta as u16 as usize),
                LPARAM(0),
            )
        }
        .is_ok()
}

fn wheel_blocked_by_fullscreen(point: POINT) -> bool {
    let snapshot = *WHEEL_FULLSCREEN
        .read()
        .unwrap_or_else(|err| err.into_inner());
    snapshot.is_none_or(|snapshot| snapshot.blocks(point))
}

fn handle_volume_wheel_message(delta: i16) {
    if !volume_module_enabled() {
        return;
    }
    let steps = WHEEL_ACCUMULATOR
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .feed(delta);
    if steps != 0
        && let Err(err) = step_output_volume(steps)
    {
        eprintln!("failed to step output volume from the wheel: {err:?}");
    }
}

/// Hotkey matching has already run. A binding whose `vk` is this volume key
/// wins: the key is not swallowed, so existing hotkey behavior stays intact.
fn swallow_volume_media_key(
    vk: u32,
    is_down: bool,
    is_up: bool,
    hotkey_claimed: bool,
) -> bool {
    if hotkey_claimed || (!is_down && !is_up) {
        return false;
    }
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed)
        || !VOLUME_MODULE_ON.load(Ordering::Relaxed)
        || !VOLUME_OSD_ENABLED.load(Ordering::Relaxed)
        || !is_volume_media_vk(vk)
    {
        return false;
    }
    // Injected volume keys are taken too. Vendor software (G HUB, Stream Deck,
    // key remappers) synthesizes them, and letting those through shows the
    // Windows flyout next to ours. silence! never sends volume keys itself, so
    // this cannot loop.
    if is_down {
        let hwnd = tray_hwnd();
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(hwnd, WM_VOLUME_MEDIA_KEY, WPARAM(vk as usize), LPARAM(0));
            }
        }
    }
    true
}

/// The OSD never activates. Claim both halves of a click, even if the card
/// disappears or a slider drag ends outside it. Always forward pointer motion.
fn handle_volume_osd_mouse(event: u32, mouse: &MSLLHOOKSTRUCT) -> bool {
    use volume_osd::input;
    use windows::Win32::UI::WindowsAndMessaging::{LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED};
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
        return false;
    }
    if event == WM_MOUSEMOVE {
        if OSD_CLICKS_HELD.load(Ordering::Relaxed) & (1 << VK_LBUTTON) != 0
            && let Some(action) = input::drag_to(mouse.pt, false)
        {
            dispatch_osd_action(action);
        }
        return false;
    }
    if event == WM_MOUSEWHEEL {
        if mouse.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) == 0
            && let Some(action) = input::scroll(mouse.pt, (mouse.mouseData >> 16) as i16)
        {
            dispatch_osd_action(action);
            return true;
        }
        return false;
    }
    let Some(button) = mouse_button_from_event(event, mouse.mouseData) else {
        return false;
    };
    let bit = 1 << button;
    if !mouse_button_event_is_down(event) {
        let held = OSD_CLICKS_HELD.fetch_and(!bit, Ordering::Relaxed) & bit != 0;
        if held && button == VK_LBUTTON
            && let Some(action) = input::drag_to(mouse.pt, true)
        {
            dispatch_osd_action(action);
        }
        return held;
    }
    let Some(action) = input::press(mouse.pt, button == VK_LBUTTON) else {
        return false;
    };
    OSD_CLICKS_HELD.fetch_or(bit, Ordering::Relaxed);
    dispatch_osd_action(action);
    true
}

fn dispatch_osd_action(action: volume_osd::input::Action) {
    use volume_osd::input::{Action, Adjust};
    match action {
        Action::Hide => volume_osd::volume_osd_hide(),
        Action::PlayPause => {
            dispatch_hook_action(HotkeyRequest::MediaCommand(media_session::MediaKey::PlayPause));
        }
        Action::Volume(None, Adjust::Set(percent)) => request_popup_volume(percent),
        Action::Volume(None, Adjust::Step(steps)) => request_popup_step(steps),
        Action::Volume(None, Adjust::Mute) => request_popup_mute(),
        Action::Volume(Some(app), adjustment) => taskbar_apps::adjust_osd(app, adjustment),
        Action::Consumed => {}
    }
}

/// Play/pause, next, previous and stop are never swallowed: the player still
/// gets them. The music widget only learns that one was pressed.
fn observe_media_transport_key(vk: u32, is_down: bool, is_up: bool) {
    let key = match vk {
        0xB3 => media_session::MediaKey::PlayPause,
        0xB0 => media_session::MediaKey::Next,
        0xB1 => media_session::MediaKey::Previous,
        0xB2 => media_session::MediaKey::Stop,
        _ => return,
    };
    if is_up {
        let _ = MEDIA_KEY_HELD.compare_exchange(vk, 0, Ordering::Relaxed, Ordering::Relaxed);
        return;
    }
    if !is_down
        || !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed)
        || !MUSIC_KEYS_ON.load(Ordering::Relaxed)
    {
        return;
    }
    if MEDIA_KEY_HELD.swap(vk, Ordering::Relaxed) == vk {
        return;
    }
    media_session::media_key(key);
}

fn is_volume_media_vk(vk: u32) -> bool {
    matches!(vk, VK_VOLUME_MUTE | VK_VOLUME_DOWN | VK_VOLUME_UP)
}

fn is_media_transport_vk(vk: u32) -> bool {
    matches!(vk, 0xB0 | 0xB1 | 0xB2 | 0xB3)
}

fn note_direct_input() {
    let millis = HOOK_CLOCK.elapsed().as_millis().max(1);
    LAST_DIRECT_INPUT_MILLIS.store(millis.min(u128::from(u64::MAX)) as u64, Ordering::Relaxed);
}

pub(crate) fn direct_input_was_recent(window: Duration) -> bool {
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
        return false;
    }
    let last = LAST_DIRECT_INPUT_MILLIS.load(Ordering::Relaxed);
    if last == 0 {
        return false;
    }
    let now = HOOK_CLOCK.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let limit = window.as_millis().min(u128::from(u64::MAX)) as u64;
    now.saturating_sub(last) <= limit
}

fn should_suppress_native_osd() -> bool {
    TRAY_VOLUME_HOOKS.load(Ordering::Relaxed)
        && VOLUME_MODULE_ON.load(Ordering::Relaxed)
        && VOLUME_OSD_ENABLED.load(Ordering::Relaxed)
}

fn note_keyboard_volume_key() {
    let millis = HOOK_CLOCK.elapsed().as_millis().max(1);
    LAST_KEYBOARD_VOLUME_KEY_MILLIS
        .store(millis.min(u128::from(u64::MAX)) as u64, Ordering::Relaxed);
}

fn keyboard_volume_key_was_recent() -> bool {
    let last = LAST_KEYBOARD_VOLUME_KEY_MILLIS.load(Ordering::Relaxed);
    if last == 0 {
        return false;
    }
    let now = HOOK_CLOCK.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    now.saturating_sub(last) < 80
}

fn cancel_external_volume_limit_timer() {
    let hwnd = tray_hwnd();
    if !hwnd.0.is_null() {
        unsafe {
            let _ = KillTimer(hwnd, ID_EXTERNAL_VOLUME_LIMIT_TIMER);
        }
    }
}

fn handle_bt_media_event(event: bt_media::BtMediaEvent) {
    match event {
        bt_media::BtMediaEvent::Volume => {
            if !should_suppress_native_osd() {
                return;
            }
            let hwnd = tray_hwnd();
            bt_media::suppress_native_osd(hwnd, *WINDOWS_BUILD_NUMBER);
            // If this HID/shell volume press was not already handled by
            // `WH_KEYBOARD_LL` and volume is pinned at 0% or 100% (so Core
            // Audio emits no change notification), still show silence!'s OSD.
            if !keyboard_volume_key_was_recent() && !hwnd.0.is_null() {
                unsafe {
                    let _ = SetTimer(
                        hwnd,
                        ID_EXTERNAL_VOLUME_LIMIT_TIMER,
                        EXTERNAL_VOLUME_LIMIT_DELAY_MS,
                        None,
                    );
                }
            }
        }
        bt_media::BtMediaEvent::Transport(key) => {
            if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
                return;
            }
            if MUSIC_KEYS_ON.load(Ordering::Relaxed) {
                media_session::media_key(key);
                // Windows 10's legacy media+volume flyout also appears on
                // transport buttons; suppress it while our widget handles them.
                if *WINDOWS_BUILD_NUMBER < 22_620 && should_suppress_native_osd() {
                    bt_media::suppress_native_osd(tray_hwnd(), *WINDOWS_BUILD_NUMBER);
                }
            }
        }
    }
}

fn handle_volume_media_key(vk: usize) {
    if !volume_module_enabled() {
        return;
    }
    // The keys are ours only while our OSD replaces the Windows flyout.
    if !VOLUME_OSD_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    note_keyboard_volume_key();
    cancel_external_volume_limit_timer();
    let result = match vk as u32 {
        VK_VOLUME_UP => step_output_volume(1),
        VK_VOLUME_DOWN => step_output_volume(-1),
        VK_VOLUME_MUTE => toggle_output_mute(),
        _ => return,
    };
    if let Err(err) = result {
        eprintln!("volume media key failed: {err:?}");
    }
}

fn maintain_low_level_hooks() {
    // Settings never starts this timer and never sets the flag. Reinstalling
    // here would unhook that process's mouse-recording thread.
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
        return;
    }
    let keyboard_stale =
        wheel_volume::should_reinstall_hook(last_hook_event(&LAST_KEYBOARD_HOOK_MILLIS));
    let mouse_stale = wheel_volume::should_reinstall_hook(last_hook_event(&LAST_MOUSE_HOOK_MILLIS));
    let thread = INPUT_HOOK_THREAD.load(Ordering::Acquire);
    if thread == 0 || (!keyboard_stale && !mouse_stale) {
        return;
    }
    // Only restart the quiet hook. Keeping the peer installed avoids dropping
    // input on an active keyboard while the mouse is idle, and vice versa.
    let flags = WPARAM(usize::from(keyboard_stale) | (usize::from(mouse_stale) << 1));
    if unsafe { PostThreadMessageW(thread, WM_REINSTALL_HOOKS, flags, LPARAM(0)) }.is_err() {
        eprintln!("failed to ask the input hook thread to reinstall hooks");
    }
    if keyboard_stale {
        note_hook_event(&LAST_KEYBOARD_HOOK_MILLIS);
    }
    if mouse_stale {
        note_hook_event(&LAST_MOUSE_HOOK_MILLIS);
    }
}

fn reinstall_low_level_hooks(flags: WPARAM) {
    let instance = match unsafe { GetModuleHandleW(None) } {
        Ok(instance) => instance,
        Err(err) => {
            eprintln!("failed to reinstall low-level hooks: {err:?}");
            return;
        }
    };
    let (keyboard, mouse) = {
        let mut state = STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let keyboard = (flags.0 & 1 != 0).then(|| std::mem::take(&mut state.hook));
        let mouse = (flags.0 & 2 != 0).then(|| std::mem::take(&mut state.mouse_hook));
        (keyboard, mouse)
    };
    for (hook, install) in [
        (
            keyboard,
            install_keyboard_hook as fn(HINSTANCE) -> Result<()>,
        ),
        (mouse, install_mouse_hook as fn(HINSTANCE) -> Result<()>),
    ] {
        if let Some(hook) = hook {
            if !hook.0.is_null() {
                let _ = unsafe { UnhookWindowsHookEx(hook) };
            }
            if let Err(err) = install(instance.into()) {
                eprintln!("failed to reinstall low-level hook: {err:#}");
            }
        }
    }
}

/// `arm` is already "own change, module on, sound enabled, not muted".
fn consider_volume_change_sound(source: VolumeChangeSource, muted: bool, arm: bool) {
    if arm && !muted {
        schedule_volume_change_sound();
        return;
    }
    // External changes leave a pending own tick queued. Mute, or an own change
    // that is no longer eligible, cancels it.
    if muted || source == VolumeChangeSource::Own {
        cancel_volume_change_sound();
    }
}

fn schedule_volume_change_sound() {
    let hwnd = tray_hwnd();
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = KillTimer(hwnd, ID_VOLUME_SOUND_TIMER);
        let _ = SetTimer(hwnd, ID_VOLUME_SOUND_TIMER, VOLUME_SOUND_DEBOUNCE_MS, None);
    }
}

fn cancel_volume_change_sound() {
    let hwnd = tray_hwnd();
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = KillTimer(hwnd, ID_VOLUME_SOUND_TIMER);
    }
}

fn play_debounced_volume_change_sound() {
    let (module_on, muted, settings) = {
        let state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            state.modules.volume,
            state.output_volume.muted,
            volume_sound_settings(&state),
        )
    };
    // Scheduled only for silence!'s own writes (wheel, media keys, other
    // `OUTPUT_VOLUME_EVENT_CONTEXT` calls). External apps do not arm the timer.
    // Full sample volume: the tick is there to hear the new output level, so
    // only the system volume may scale it.
    // The tick is `mute_theme` (the settings page picks and previews that
    // sample). Skipped while the output is muted. Device changes never get here.
    if !module_on || muted || !settings.enabled {
        return;
    }
    if let Err(err) = play_configured_sound(&settings, true, 100) {
        eprintln!("failed to play volume change sound: {err:?}");
    }
}
