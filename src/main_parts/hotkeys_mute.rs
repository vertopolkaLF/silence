fn exit_all_processes() {
    // Posted so a settings thread blocked in the relaunch ShellExecuteExW
    // cannot deadlock against this handler.
    post_close_settings_window();
    let hwnd = STATE.lock().unwrap().hwnd;
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    note_hook_event(&LAST_KEYBOARD_HOOK_MILLIS);
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let event = wparam.0 as u32;
    let kb = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
    let vk = normalized_keyboard_vk(kb.vkCode, kb.scanCode, kb.flags.0);
    let is_down = event == WM_KEYDOWN || event == 0x0104;
    let is_up = event == WM_KEYUP || event == 0x0105;
    note_lock_key(kb.vkCode, is_down, is_up);
    if (is_down || is_up) && !is_volume_media_vk(vk) && !is_media_transport_vk(vk) {
        note_direct_input();
    }

    // The settings recorder pauses hotkeys (`hotkeys_paused`) and the welcome
    // flow has not finished yet. Both must still receive volume keys, so do
    // not swallow here.
    let (blocked, modifiers) = {
        let mut state = STATE.lock().unwrap();
        if is_down {
            update_modifier_state(&mut state.modifiers, vk, true);
        }
        (hotkeys_blocked(&state), state.modifiers)
    };
    if blocked && !is_up {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let mut hotkey_claimed = false;
    if is_down {
        let mut actions = Vec::new();
        let mut suppress_key = false;
        record_mouse_shortcut_with_modifiers(modifiers);
        {
            let mut state = STATE.lock().unwrap();
            if hotkeys_blocked(&state) {
                drop(state);
                return unsafe { CallNextHookEx(None, code, wparam, lparam) };
            }
            let matching_hotkeys: Vec<HotkeyBinding> = state
                .hotkeys
                .iter()
                .filter(|hotkey| hotkey.gamepad.is_none())
                .filter(|hotkey| {
                    if hotkey.shortcut.vk == 0 && !is_modifier(vk) {
                        return false;
                    }
                    hotkey.shortcut.is_pressed(
                        vk,
                        hotkey.ignore_modifiers,
                        &modifiers,
                        &state.mouse_buttons_down,
                    )
                })
                .cloned()
                .collect();
            hotkey_claimed = matching_hotkeys.iter().any(|hotkey| hotkey.shortcut.vk == vk);
            let exact_keys: HashSet<u32> = matching_hotkeys
                .iter()
                .filter(|hotkey| !hotkey.ignore_modifiers)
                .map(|hotkey| hotkey.shortcut.vk)
                .collect();

            for hotkey in matching_hotkeys {
                if hotkey.shortcut.vk == 0 && !is_modifier(vk) {
                    continue;
                }
                if hotkey.ignore_modifiers && exact_keys.contains(&hotkey.shortcut.vk) {
                    continue;
                }
                if shortcut_is_alt_space(&hotkey.shortcut) {
                    suppress_key = true;
                }
                if !state.hotkeys_down.contains(&hotkey.id) {
                    state.hotkeys_down.insert(hotkey.id.clone());
                    actions.push(hotkey_action_request(&hotkey));
                }
            }
        }
        for action in actions {
            dispatch_hook_action(action);
        }
        if suppress_key {
            return LRESULT(1);
        }
    }

    if is_up {
        let (actions, claimed, suppress_key) = {
            let mut state = STATE.lock().unwrap();
            update_modifier_state(&mut state.modifiers, vk, false);
            keyboard_release_actions(&mut state, vk)
        };
        hotkey_claimed = claimed;

        for action in actions {
            dispatch_hook_action(action);
        }
        if suppress_key {
            return LRESULT(1);
        }
    }

    if blocked {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    observe_media_transport_key(vk, is_down, is_up);
    if swallow_volume_media_key(vk, is_down, is_up, hotkey_claimed) {
        return LRESULT(1);
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn keyboard_release_actions(state: &mut AppState, vk: u32) -> (Vec<HotkeyRequest>, bool, bool) {
    let mut actions = Vec::new();
    let mut claimed = false;
    let mut suppress_key = false;
    let modifier_released = is_modifier(vk);
    for hotkey in &state.hotkeys {
        if hotkey.gamepad.is_some() || !state.hotkeys_down.contains(&hotkey.id) {
            continue;
        }
        let shortcut = &hotkey.shortcut;
        let primary_released = shortcut.vk == vk;
        if primary_released
            || (shortcut.vk == 0
                && modifier_released
                && !shortcut.is_pressed(
                    vk,
                    hotkey.ignore_modifiers,
                    &state.modifiers,
                    &state.mouse_buttons_down,
                ))
        {
            claimed |= primary_released;
            suppress_key |= shortcut_is_alt_space(shortcut);
            state.hotkeys_down.remove(&hotkey.id);
            if hotkey.action.is_hold() && !state.keyboard_holds_released.remove(&hotkey.id) {
                actions.push(HotkeyRequest::ReleaseHold {
                    id: hotkey.id.clone(),
                });
            }
        } else if shortcut.vk != 0
            && modifier_released
            && hotkey.action.is_hold()
            && !hotkey.ignore_modifiers
            && ((shortcut.ctrl && !state.modifiers.ctrl)
                || (shortcut.alt && !state.modifiers.alt)
                || (shortcut.shift && !state.modifiers.shift)
                || (shortcut.win && !state.modifiers.win))
            && state.keyboard_holds_released.insert(hotkey.id.clone())
        {
            // Keep the primary key claimed until keyup, including Alt+Space and media keys.
            actions.push(HotkeyRequest::ReleaseHold {
                id: hotkey.id.clone(),
            });
        }
    }
    if state.shortcut.vk == vk {
        state.shortcut_down = false;
    }
    (actions, claimed, suppress_key)
}

#[cfg(test)]
mod keyboard_hold_release_tests {
    use super::*;

    fn held_alt_space(ignore_modifiers: bool) -> AppState {
        AppState {
            hotkeys: vec![HotkeyBinding {
                id: "push-to-talk".into(),
                shortcut: Shortcut {
                    ctrl: false,
                    alt: true,
                    shift: false,
                    win: false,
                    vk: 0x20,
                    mouse_buttons: Vec::new(),
                },
                action: HotkeyAction::HoldToUnmute,
                ignore_modifiers,
                ..HotkeyBinding::default()
            }],
            hotkeys_down: HashSet::from(["push-to-talk".into()]),
            ..AppState::default()
        }
    }

    #[test]
    fn releasing_required_modifier_ends_hold_and_preserves_primary_keyup() {
        let mut state = held_alt_space(false);
        let (actions, claimed, suppressed) = keyboard_release_actions(&mut state, VK_MENU);
        assert!(matches!(actions.as_slice(), [HotkeyRequest::ReleaseHold { id }] if id == "push-to-talk"));
        assert!(!claimed && !suppressed);
        assert!(state.keyboard_holds_released.contains("push-to-talk"));

        let (actions, claimed, suppressed) = keyboard_release_actions(&mut state, 0x20);
        assert!(actions.is_empty());
        assert!(claimed && suppressed);
        assert!(state.hotkeys_down.is_empty());
        assert!(state.keyboard_holds_released.is_empty());
    }

    #[test]
    fn holding_either_alt_or_ignoring_modifiers_keeps_hold_until_primary_keyup() {
        for ignore_modifiers in [false, true] {
            let mut state = held_alt_space(ignore_modifiers);
            state.modifiers.alt = !ignore_modifiers;
            let (actions, _, _) = keyboard_release_actions(&mut state, 0xA4);
            assert!(actions.is_empty());
            let (actions, _, _) = keyboard_release_actions(&mut state, 0x20);
            assert!(matches!(actions.as_slice(), [HotkeyRequest::ReleaseHold { .. }]));
        }
    }
}

/// Lock keys and Shift currently held, so auto-repeat does not re-post.
static LOCK_KEYS_HELD: AtomicU8 = AtomicU8::new(0);

/// Ask the tray to re-read the lock states. Only a hint: the key may be
/// remapped or swallowed, so the tray shows the OSD only when a state really
/// changed. Shift counts because Windows can turn Caps Lock off with it.
/// Runs before hotkey handling, which may return early, and never swallows.
fn note_lock_key(vk: u32, is_down: bool, is_up: bool) {
    let bit = match volume_osd::LockKey::from_vk(vk) {
        Some(key) => 1u8 << key as u8,
        None if matches!(vk, 0x10 | 0xA0 | 0xA1) => 1u8 << 3,
        None => return,
    };
    if !TRAY_VOLUME_HOOKS.load(Ordering::Relaxed) {
        return;
    }
    let post = if is_down {
        LOCK_KEYS_HELD.fetch_or(bit, Ordering::Relaxed) & bit == 0
    } else if is_up {
        LOCK_KEYS_HELD.fetch_and(!bit, Ordering::Relaxed) & bit != 0
    } else {
        false
    };
    if !post {
        return;
    }
    let hwnd = tray_hwnd();
    if !hwnd.0.is_null() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_LOCK_KEY, WPARAM(vk as usize), LPARAM(is_down as isize));
        }
    }
}

fn normalized_keyboard_vk(vk: u32, scan_code: u32, flags: u32) -> u32 {
    if flags & LLKHF_EXTENDED != 0 {
        return vk;
    }

    match scan_code {
        0x52 => VK_NUMPAD0,
        0x4F => VK_NUMPAD0 + 1,
        0x50 => VK_NUMPAD0 + 2,
        0x51 => VK_NUMPAD0 + 3,
        0x4B => VK_NUMPAD0 + 4,
        0x4C => VK_NUMPAD0 + 5,
        0x4D => VK_NUMPAD0 + 6,
        0x47 => VK_NUMPAD0 + 7,
        0x48 => VK_NUMPAD0 + 8,
        0x49 => VK_NUMPAD0 + 9,
        0x53 => 0x6E,
        _ => vk,
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    note_hook_event(&LAST_MOUSE_HOOK_MILLIS);
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // The settings process installs this same proc. `TRAY_VOLUME_HOOKS` is set
    // only in the tray, so that thread never swallows a wheel.
    if wparam.0 as u32 == WM_MOUSEMOVE {
        taskbar_app_hover(lparam);
    }
    if wparam.0 as u32 == WM_MOUSEWHEEL
        && (taskbar_app_wheel(wparam.0 as u32, lparam)
            || volume_wheel_should_swallow(wparam.0 as u32, lparam))
    {
        return LRESULT(1);
    }

    let event = wparam.0 as u32;
    let mouse = unsafe { *(lparam.0 as *const MSLLHOOKSTRUCT) };
    if swallow_volume_osd_click(event, &mouse) {
        return LRESULT(1);
    }
    let Some(button) = mouse_button_from_event(event, mouse.mouseData) else {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    };
    note_direct_input();
    let down = mouse_button_event_is_down(event);

    if SETTINGS_HOTKEY_RECORDING.load(Ordering::Relaxed) {
        if down {
            let mut held = SETTINGS_MOUSE_HELD.lock().unwrap();
            if !held.contains(&button) {
                held.push(button);
            }
            drop(held);
            record_mouse_shortcut_with_modifiers(current_modifier_state());
        } else {
            SETTINGS_MOUSE_HELD
                .lock()
                .unwrap()
                .retain(|held| *held != button);
        }
    }

    if !MOUSE_HOTKEYS_ENABLED.load(Ordering::Relaxed) {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let mut actions = Vec::new();
    {
        let mut state = STATE.lock().unwrap();
        if hotkeys_blocked(&state) && down {
            drop(state);
            return unsafe { CallNextHookEx(None, code, wparam, lparam) };
        }

        state.modifiers = current_modifier_state();
        if down {
            state.mouse_buttons_down.insert(button);
            actions.extend(mouse_press_actions(&mut state, button));
        } else {
            state.mouse_buttons_down.remove(&button);
            actions.extend(mouse_release_actions(&mut state, button));
        }
    }

    for action in actions {
        dispatch_hook_action(action);
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn record_mouse_shortcut_with_modifiers(modifiers: ModifierState) {
    if !SETTINGS_HOTKEY_RECORDING.load(Ordering::Relaxed)
        || !(modifiers.ctrl || modifiers.alt || modifiers.shift || modifiers.win)
    {
        return;
    }

    let mut mouse_buttons = SETTINGS_MOUSE_HELD.lock().unwrap().clone();
    if mouse_buttons.is_empty() {
        return;
    }

    mouse_buttons.truncate(2);
    *SETTINGS_MOUSE_PRESSED_SHORTCUT.lock().unwrap() = Some(Shortcut {
        ctrl: modifiers.ctrl,
        alt: modifiers.alt,
        shift: modifiers.shift,
        win: modifiers.win,
        vk: 0,
        mouse_buttons,
    });
}

fn mouse_press_actions(state: &mut AppState, button: u32) -> Vec<HotkeyRequest> {
    let modifiers = state.modifiers;
    let mut matches: Vec<HotkeyBinding> = state
        .hotkeys
        .iter()
        .filter(|hotkey| hotkey.gamepad.is_none())
        .filter(|hotkey| {
            hotkey.shortcut.is_pressed(
                button,
                hotkey.ignore_modifiers,
                &modifiers,
                &state.mouse_buttons_down,
            )
        })
        .cloned()
        .collect();

    let has_combo_match = matches
        .iter()
        .any(|hotkey| hotkey.shortcut.mouse_buttons.len() > 1);
    matches.retain(|hotkey| !has_combo_match || hotkey.shortcut.mouse_buttons.len() > 1);

    matches
        .into_iter()
        .filter_map(|hotkey| {
            if state.hotkeys_down.insert(hotkey.id.clone()) {
                Some(hotkey_action_request(&hotkey))
            } else {
                None
            }
        })
        .collect()
}

fn mouse_release_actions(state: &mut AppState, button: u32) -> Vec<HotkeyRequest> {
    let released: Vec<HotkeyBinding> = state
        .hotkeys
        .iter()
        .filter(|hotkey| {
            state.hotkeys_down.contains(&hotkey.id)
                && hotkey.shortcut.mouse_buttons.contains(&button)
        })
        .cloned()
        .collect();

    let mut actions = Vec::new();
    for hotkey in released {
        state.hotkeys_down.remove(&hotkey.id);
        if hotkey.action.is_hold() {
            actions.push(HotkeyRequest::ReleaseHold {
                id: hotkey.id.clone(),
            });
        }
    }
    actions
}

enum HotkeyRequest {
    ToggleMute {
        target: Option<String>,
    },
    SetMute {
        target: Option<String>,
        muted: bool,
    },
    StartHold {
        id: String,
        target: Option<String>,
        muted: bool,
    },
    StartHoldToggle {
        id: String,
        target: Option<String>,
    },
    ReleaseHold {
        id: String,
    },
    SetDefaultInput {
        target: Option<String>,
    },
    SetDefaultOutput {
        target: Option<String>,
    },
    ToggleDefaultInput {
        target_1: Option<String>,
        target_2: Option<String>,
    },
    ToggleDefaultOutput {
        target_1: Option<String>,
        target_2: Option<String>,
    },
    SetVolume {
        target: Option<String>,
    },
    ChangeVolume {
        target: Option<String>,
        direction: i32,
    },
    ToggleOutputMute,
    NextOutputDevice,
    PreviousOutputDevice,
    OpenSettings,
    OpenDevices,
}

fn hotkey_action_request(hotkey: &HotkeyBinding) -> HotkeyRequest {
    match hotkey.action {
        HotkeyAction::ToggleMute => HotkeyRequest::ToggleMute {
            target: hotkey.target.clone(),
        },
        HotkeyAction::Mute => HotkeyRequest::SetMute {
            target: hotkey.target.clone(),
            muted: true,
        },
        HotkeyAction::Unmute => HotkeyRequest::SetMute {
            target: hotkey.target.clone(),
            muted: false,
        },
        HotkeyAction::HoldToToggle => HotkeyRequest::StartHoldToggle {
            id: hotkey.id.clone(),
            target: hotkey.target.clone(),
        },
        HotkeyAction::HoldToMute => HotkeyRequest::StartHold {
            id: hotkey.id.clone(),
            target: hotkey.target.clone(),
            muted: true,
        },
        HotkeyAction::HoldToUnmute => HotkeyRequest::StartHold {
            id: hotkey.id.clone(),
            target: hotkey.target.clone(),
            muted: false,
        },
        HotkeyAction::SetDefaultInputDevice => HotkeyRequest::SetDefaultInput {
            target: hotkey.target.clone(),
        },
        HotkeyAction::SetDefaultOutputDevice => HotkeyRequest::SetDefaultOutput {
            target: hotkey.target.clone(),
        },
        HotkeyAction::ToggleDefaultInputDevice => HotkeyRequest::ToggleDefaultInput {
            target_1: hotkey.target.clone(),
            target_2: hotkey.target_2.clone(),
        },
        HotkeyAction::ToggleDefaultOutputDevice => HotkeyRequest::ToggleDefaultOutput {
            target_1: hotkey.target.clone(),
            target_2: hotkey.target_2.clone(),
        },
        HotkeyAction::SetVolume => HotkeyRequest::SetVolume {
            target: hotkey.target.clone(),
        },
        HotkeyAction::IncreaseVolume => HotkeyRequest::ChangeVolume {
            target: hotkey.target.clone(),
            direction: 1,
        },
        HotkeyAction::DecreaseVolume => HotkeyRequest::ChangeVolume {
            target: hotkey.target.clone(),
            direction: -1,
        },
        HotkeyAction::ToggleOutputMute => HotkeyRequest::ToggleOutputMute,
        HotkeyAction::NextOutputDevice => HotkeyRequest::NextOutputDevice,
        HotkeyAction::PreviousOutputDevice => HotkeyRequest::PreviousOutputDevice,
        HotkeyAction::OpenSettings => HotkeyRequest::OpenSettings,
        HotkeyAction::OpenDevices => HotkeyRequest::OpenDevices,
    }
}

fn hotkey_request_allowed(action: &HotkeyRequest) -> bool {
    match action {
        // Key-up must restore a hold that started before the module was turned off.
        HotkeyRequest::ReleaseHold { .. } => true,
        HotkeyRequest::ToggleMute { .. } => module_enabled(HotkeyAction::ToggleMute.module()),
        HotkeyRequest::SetMute { .. } => module_enabled(HotkeyAction::Mute.module()),
        HotkeyRequest::StartHold { .. } | HotkeyRequest::StartHoldToggle { .. } => {
            module_enabled(HotkeyAction::HoldToMute.module())
        }
        HotkeyRequest::SetDefaultInput { .. } => {
            module_enabled(HotkeyAction::SetDefaultInputDevice.module())
        }
        HotkeyRequest::ToggleDefaultInput { .. } => {
            module_enabled(HotkeyAction::ToggleDefaultInputDevice.module())
        }
        HotkeyRequest::SetDefaultOutput { .. } => {
            module_enabled(HotkeyAction::SetDefaultOutputDevice.module())
        }
        HotkeyRequest::ToggleDefaultOutput { .. } => {
            module_enabled(HotkeyAction::ToggleDefaultOutputDevice.module())
        }
        HotkeyRequest::SetVolume { .. } => module_enabled(HotkeyAction::SetVolume.module()),
        HotkeyRequest::ChangeVolume { .. } => module_enabled(HotkeyAction::IncreaseVolume.module()),
        HotkeyRequest::ToggleOutputMute => module_enabled(HotkeyAction::ToggleOutputMute.module()),
        HotkeyRequest::NextOutputDevice => module_enabled(HotkeyAction::NextOutputDevice.module()),
        HotkeyRequest::PreviousOutputDevice => {
            module_enabled(HotkeyAction::PreviousOutputDevice.module())
        }
        HotkeyRequest::OpenSettings => module_enabled(HotkeyAction::OpenSettings.module()),
        HotkeyRequest::OpenDevices => module_enabled(HotkeyAction::OpenDevices.module()),
    }
}

pub(crate) fn run_overlay_action(binding: OverlayActionBinding) {
    let Some(action) = binding.action else {
        return;
    };
    let request = match action {
        HotkeyAction::HoldToToggle => HotkeyRequest::ToggleMute {
            target: binding.target.clone(),
        },
        HotkeyAction::HoldToMute => HotkeyRequest::SetMute {
            target: binding.target.clone(),
            muted: true,
        },
        HotkeyAction::HoldToUnmute => HotkeyRequest::SetMute {
            target: binding.target.clone(),
            muted: false,
        },
        _ => hotkey_action_request(&HotkeyBinding {
            id: "overlay-action".to_string(),
            action,
            shortcut: Shortcut::default(),
            gamepad: None,
            ignore_modifiers: false,
            target: binding.target,
            target_name: None,
            target_2: binding.target_2,
            target_2_name: None,
        }),
    };
    run_hotkey_action(request);
}

fn run_hotkey_action(action: HotkeyRequest) {
    if !hotkey_request_allowed(&action) {
        return;
    }
    match action {
        HotkeyRequest::ToggleMute { target } => toggle_mute_target(target.as_deref()),
        HotkeyRequest::SetMute { target, muted } => set_mute_target(target.as_deref(), muted),
        HotkeyRequest::StartHold { id, target, muted } => {
            start_hold_hotkey(&id, target.as_deref(), Some(muted));
        }
        HotkeyRequest::StartHoldToggle { id, target } => {
            start_hold_hotkey(&id, target.as_deref(), None)
        }
        HotkeyRequest::ReleaseHold { id } => release_hold_hotkey(&id),
        HotkeyRequest::SetDefaultInput { target } => {
            if let Some(device_id) = target {
                if let Err(err) = set_default_capture_device(&device_id) {
                    eprintln!("failed to set default input device from hotkey: {err:?}");
                }
            }
        }
        HotkeyRequest::SetDefaultOutput { target } => {
            if let Some(device_id) = target {
                if let Err(err) = set_default_render_device(&device_id) {
                    eprintln!("failed to set default output device from hotkey: {err:?}");
                }
            }
        }
        HotkeyRequest::ToggleDefaultInput { target_1, target_2 } => {
            if let Err(err) = toggle_default_audio_device(eCapture, target_1, target_2) {
                eprintln!("failed to toggle default input device from hotkey: {err:?}");
            }
        }
        HotkeyRequest::ToggleDefaultOutput { target_1, target_2 } => {
            if let Err(err) = toggle_default_audio_device(eRender, target_1, target_2) {
                eprintln!("failed to toggle default output device from hotkey: {err:?}");
            }
        }
        HotkeyRequest::SetVolume { target } => {
            if let Err(err) = set_output_volume_from_hotkey(target.as_deref()) {
                eprintln!("failed to set output volume from hotkey: {err:?}");
            }
        }
        HotkeyRequest::ChangeVolume { target, direction } => {
            if let Err(err) = change_output_volume_from_hotkey(target.as_deref(), direction) {
                eprintln!("failed to change output volume from hotkey: {err:?}");
            }
        }
        HotkeyRequest::ToggleOutputMute => {
            if let Err(err) = toggle_output_mute() {
                eprintln!("failed to toggle output mute from hotkey: {err:?}");
            }
        }
        HotkeyRequest::NextOutputDevice => {
            if let Err(err) = cycle_output_device(true) {
                eprintln!("failed to switch to the next output device from hotkey: {err:?}");
            }
        }
        HotkeyRequest::PreviousOutputDevice => {
            if let Err(err) = cycle_output_device(false) {
                eprintln!("failed to switch to the previous output device from hotkey: {err:?}");
            }
        }
        HotkeyRequest::OpenSettings => open_settings_window(),
        HotkeyRequest::OpenDevices => open_devices_window(),
    }
}

fn release_all_hold_hotkeys() {
    let ids: Vec<String> = STATE
        .lock()
        .unwrap()
        .active_hold_hotkeys
        .iter()
        .rev()
        .map(|hold| hold.id.clone())
        .collect();
    for id in ids {
        release_hold_hotkey(&id);
    }
}

fn toggle_mute() {
    if !microphone_module_enabled() {
        return;
    }
    toggle_mute_target(None);
}

fn toggle_mute_target(device_id: Option<&str>) {
    if !microphone_module_enabled() {
        return;
    }
    match set_mute_to_inverse(device_id) {
        Ok(target_muted) => {
            play_mute_sound(target_muted);
            set_global_mute_state(indicator_mute_state().ok(), true);
        }
        Err(err) => eprintln!("failed to toggle microphone mute: {err:?}"),
    }
}

fn set_mute_target(device_id: Option<&str>, muted: bool) {
    if !microphone_module_enabled() {
        return;
    }
    match set_mute(device_id, muted) {
        Ok(target_muted) => {
            play_mute_sound(target_muted);
            set_global_mute_state(indicator_mute_state().ok(), true);
        }
        Err(err) => eprintln!("failed to set microphone mute: {err:?}"),
    }
}

fn apply_startup_auto_mute() {
    if !microphone_module_enabled() {
        return;
    }
    let settings = STATE.lock().unwrap().auto_mute.clone();
    if !settings.mute_on_startup {
        return;
    }

    if let Err(err) = apply_auto_mute(settings.play_sounds, None) {
        eprintln!("failed to apply startup auto-mute: {err:?}");
    }
}

fn start_hold_hotkey(id: &str, target: Option<&str>, requested: Option<bool>) {
    {
        let state = STATE.lock().unwrap();
        let down = (state.hotkeys_down.contains(id) && !state.keyboard_holds_released.contains(id))
            || state.gamepad_hotkeys_down.contains(id);
        let same_binding = state.hotkeys.iter().any(|binding| {
            binding.id == id
                && binding.target.as_deref() == target
                && matches!(
                    (binding.action, requested),
                    (HotkeyAction::HoldToMute, Some(true))
                        | (HotkeyAction::HoldToUnmute, Some(false))
                        | (HotkeyAction::HoldToToggle, None)
                )
        });
        if hotkeys_blocked(&state)
            || !down
            || !same_binding
            || state.active_hold_hotkeys.iter().any(|hold| hold.id == id)
        {
            return;
        }
    }
    let target = target.filter(|id| !id.is_empty());
    let mut muted = requested;
    let mut changed = false;
    let mut endpoints = Vec::new();
    let mut pending_verification = None;
    let result = (|| -> Result<()> {
        let all_microphones = is_all_microphones_target(target);
        if all_microphones {
            if muted.is_none() {
                muted = Some(!current_mute_state()?);
            }
            let next = muted.expect("hold target mute state resolved");
            let volumes = active_capture_device_volumes()?.collect::<Vec<_>>();
            anyhow::ensure!(!volumes.is_empty(), "no active microphones");
            let mut written = Vec::with_capacity(volumes.len());
            let mut first_error = None;
            let mut succeeded = 0;
            let mut failed = 0;
            for entry in volumes {
                match entry {
                    Ok((endpoint_id, volume)) => match effective_capture_mute(&volume, &endpoint_id)
                    {
                        Ok(previous) => {
                            // Keep the original state even if verification fails after setting mute.
                            endpoints.push((endpoint_id.clone(), previous));
                            if previous != next {
                                match write_capture_mute(&volume, &endpoint_id, next).with_context(
                                    || format!("change mute on capture endpoint {endpoint_id}"),
                                ) {
                                    Ok((generation, was_pending_opposite)) => {
                                        changed = true;
                                        written.push((
                                            endpoint_id,
                                            volume,
                                            generation,
                                            was_pending_opposite,
                                        ));
                                    }
                                    Err(err) => {
                                        failed += 1;
                                        first_error.get_or_insert(err);
                                    }
                                }
                            } else {
                                succeeded += 1;
                            }
                        }
                        Err(err) => {
                            failed += 1;
                            first_error.get_or_insert(err.context(format!(
                                "change mute on capture endpoint {endpoint_id}"
                            )));
                        }
                    },
                    Err(err) => {
                        failed += 1;
                        first_error.get_or_insert(err);
                    }
                }
            }
            let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
            let mut pending = Vec::new();
            for (endpoint_id, volume, generation, was_pending_opposite) in written {
                match finish_capture_mute_verification(
                    &volume,
                    &endpoint_id,
                    next,
                    generation,
                    was_pending_opposite,
                    deadline,
                )
                .with_context(|| format!("change mute on capture endpoint {endpoint_id}"))
                {
                    Ok(MuteWriteOutcome::Confirmed) => succeeded += 1,
                    Ok(MuteWriteOutcome::Pending(target)) => pending.push(target),
                    Err(err) => {
                        failed += 1;
                        first_error.get_or_insert(err);
                    }
                }
            }
            if let Some(err) = first_error {
                if !pending.is_empty() {
                    pending_verification = Some(PendingMuteVerification::new(
                        pending,
                        next,
                        succeeded,
                        MuteVerifyKind::SyncOnly,
                        deadline,
                    ));
                }
                return if succeeded > 0 {
                    Err(err.context(PartialCaptureMute { succeeded, failed }))
                } else {
                    Err(err)
                };
            }
            if !pending.is_empty() {
                pending_verification = Some(PendingMuteVerification::new(
                    pending,
                    next,
                    succeeded,
                    MuteVerifyKind::Standard {
                        notify_failure: true,
                    },
                    deadline,
                ));
            }
            Ok(())
        } else {
            let (volume, endpoint_id) = capture_volume_with_id(target)?;
            let previous = effective_capture_mute(&volume, &endpoint_id)?;
            let next = *muted.get_or_insert(!previous);
            // Keep the original state even if verification fails after setting mute.
            endpoints.push((endpoint_id.clone(), previous));
            if previous != next {
                let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
                if let MuteWriteOutcome::Pending(target) =
                    apply_capture_mute(&volume, &endpoint_id, next, deadline)?
                {
                    pending_verification = Some(PendingMuteVerification::new(
                        vec![target],
                        next,
                        0,
                        MuteVerifyKind::Standard {
                            notify_failure: true,
                        },
                        deadline,
                    ));
                }
                changed = true;
            }
            Ok(())
        }
    })();
    if !endpoints.is_empty() {
        let mut state = STATE.lock().unwrap();
        // A new hold inherits an unresolved push-to-talk release. Its key-up
        // must never restore the accidentally open state seen on key-down.
        for (endpoint, previous) in &mut endpoints {
            if state.pending_hold_remutes.remove(endpoint).is_some() {
                *previous = true;
            }
        }
        state.active_hold_hotkeys.push(ActiveHoldHotkey {
            id: id.to_string(),
            endpoints,
        });
        drop(state);
        clear_resolved_hold_warning();
    }
    match result {
        Ok(()) => {
            if let Some(muted) = muted {
                publish_hold_mute_state(muted, changed);
            }
        }
        Err(err) => {
            set_global_mute_state(indicator_mute_state().ok(), false);
            report_mute_failure(muted, &err);
        }
    }
    if let Some(job) = pending_verification {
        queue_mute_verification(job);
    }
}

fn forget_held_endpoint(holds: &mut Vec<ActiveHoldHotkey>, endpoint: &str) {
    holds.retain_mut(|hold| {
        hold.endpoints.retain(|(id, _)| id != endpoint);
        !hold.endpoints.is_empty()
    });
}

#[test]
fn manual_mute_overrides_nested_holds_only_on_its_own_device() {
    let mut holds = vec![
        ActiveHoldHotkey {
            id: "all".into(),
            endpoints: vec![("mic".into(), false), ("other".into(), true)],
        },
        ActiveHoldHotkey {
            id: "single".into(),
            endpoints: vec![("mic".into(), true)],
        },
    ];
    forget_held_endpoint(&mut holds, "mic");
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].endpoints, vec![("other".to_string(), true)]);
}

fn record_hold_restore_failure(endpoint: &str, previous: bool, err: &anyhow::Error) {
    // A device unplugged during push-to-talk may remember its open
    // state. Remute on reconnect. Never unmute a returning device.
    if previous {
        STATE
            .lock()
            .unwrap()
            .pending_hold_remutes
            .insert(endpoint.to_string(), MuteRetry::after_failure(None, Instant::now()));
        post_mute_failure(HOLD_REMUTE_FAILED);
    } else {
        report_mute_failure(Some(false), err);
    }
    eprintln!("failed to restore hold microphone {endpoint}: {err:#}");
}

fn release_hold_hotkey(id: &str) {
    let restore = {
        let mut state = STATE.lock().unwrap();
        let Some(index) = state
            .active_hold_hotkeys
            .iter()
            .position(|hold| hold.id == id)
        else {
            return;
        };
        let hold = state.active_hold_hotkeys.remove(index);
        let mut restore = Vec::new();
        for (endpoint, previous) in hold.endpoints {
            // A newer hold still owns this endpoint. Pass down the original
            // state so releasing it also works when keys are released out of order.
            let successor = state.active_hold_hotkeys[index..]
                .iter_mut()
                .flat_map(|hold| &mut hold.endpoints)
                .find(|(id, _)| *id == endpoint);
            if let Some((_, original)) = successor {
                *original = previous;
            } else {
                restore.push((endpoint, previous));
            }
        }
        restore
    };
    let mut changed = None;
    let mut written = Vec::with_capacity(restore.len());
    for (endpoint, previous) in restore {
        let step = (|| -> Result<Option<(String, IAudioEndpointVolume, bool, u64, bool)>> {
            let (volume, id) = capture_volume_with_id(Some(&endpoint))?;
            if effective_capture_mute(&volume, &id)? == previous {
                return Ok(None);
            }
            let (generation, was_pending_opposite) = write_capture_mute(&volume, &id, previous)?;
            Ok(Some((
                id,
                volume,
                previous,
                generation,
                was_pending_opposite,
            )))
        })();
        match step {
            Ok(Some(item)) => written.push(item),
            Ok(None) => {}
            Err(err) => record_hold_restore_failure(&endpoint, previous, &err),
        }
    }
    let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
    let mut pending_jobs = Vec::new();
    for (id, volume, previous, generation, was_pending_opposite) in written {
        match finish_capture_mute_verification(
            &volume,
            &id,
            previous,
            generation,
            was_pending_opposite,
            deadline,
        ) {
            Ok(MuteWriteOutcome::Confirmed) => changed = Some(previous),
            Ok(MuteWriteOutcome::Pending(target)) => {
                changed = Some(previous);
                pending_jobs.push(PendingMuteVerification::new(
                    vec![target],
                    previous,
                    0,
                    MuteVerifyKind::HoldRelease { previous },
                    deadline,
                ));
            }
            Err(err) => record_hold_restore_failure(&id, previous, &err),
        }
    }
    if let Some(muted) = changed {
        publish_hold_mute_state(muted, true);
    } else {
        apply_overlay_visibility();
    }
    for job in pending_jobs {
        queue_mute_verification(job);
    }
}

enum HoldRestoreOutcome {
    Unchanged,
    ConfirmedChanged,
    Pending(PendingMuteTarget, Instant),
}

fn restore_hold_endpoint(endpoint: &str, previous: bool) -> Result<HoldRestoreOutcome> {
    let (volume, id) = capture_volume_with_id(Some(endpoint))?;
    if effective_capture_mute(&volume, &id)? == previous {
        return Ok(HoldRestoreOutcome::Unchanged);
    }
    let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
    match apply_capture_mute(&volume, &id, previous, deadline)? {
        MuteWriteOutcome::Confirmed => Ok(HoldRestoreOutcome::ConfirmedChanged),
        MuteWriteOutcome::Pending(target) => Ok(HoldRestoreOutcome::Pending(target, deadline)),
    }
}

fn retry_hold_remutes(device_changed: bool) {
    let now = Instant::now();
    let endpoints: Vec<_> = {
        let state = STATE.lock().unwrap();
        state
            .pending_hold_remutes
            .iter()
            .filter(|(id, retry)| {
                (device_changed || now >= retry.due) && !capture_endpoint_has_hold(&state, id)
            })
            .map(|(id, _)| id.clone())
            .collect()
    };
    if endpoints.is_empty() {
        return;
    }
    let mut pending_jobs = Vec::new();
    for id in endpoints {
        let outcome = restore_hold_endpoint(&id, true);
        let mut state = STATE.lock().unwrap();
        match outcome {
            Ok(HoldRestoreOutcome::Unchanged | HoldRestoreOutcome::ConfirmedChanged) => {
                state.pending_hold_remutes.remove(&id);
            }
            Ok(HoldRestoreOutcome::Pending(target, deadline)) => {
                if let Some(retry) = state.pending_hold_remutes.get_mut(&id) {
                    retry.due = now + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS + 250);
                }
                pending_jobs.push(PendingMuteVerification::new(
                    vec![target],
                    true,
                    0,
                    MuteVerifyKind::HoldRetry,
                    deadline,
                ));
            }
            Err(_) => {
                if let Some(retry) = state.pending_hold_remutes.get_mut(&id) {
                    *retry = MuteRetry::after_failure(Some(*retry), now);
                }
            }
        }
    }
    clear_resolved_hold_warning();
    for job in pending_jobs {
        queue_mute_verification(job);
    }
}

fn publish_hold_mute_state(muted: bool, changed: bool) {
    if changed {
        play_hold_to_mute_sound(muted);
    }
    set_global_mute_state(indicator_mute_state().ok(), false);
}

fn set_global_mute_state(muted: Option<bool>, trigger_overlay: bool) {
    let changed = {
        let mut state = STATE.lock().unwrap();
        let changed = state.muted != muted;
        state.muted = muted;
        if muted.is_none() {
            state.overlay_visible_until = None;
        }
        changed
    };

    if changed || trigger_overlay {
        refresh_tray_icon();
    }
    let overlay = STATE.lock().unwrap().overlay.clone();
    if trigger_overlay && muted.is_some() && overlay.enabled && overlay.visibility == "AfterToggle"
    {
        let millis = (overlay.duration_secs.clamp(0.1, 10.0) * 1000.0) as u32;
        show_overlay_temporarily(millis);
    } else {
        apply_overlay_visibility();
    }
}

pub fn send_test_push_notification() {
    register_notification_integration();

    let mut toast = winrt_toast::Toast::new();
    apply_toast_logo(&mut toast);
    toast
        .text1("silence! push")
        .text2("System notification pipeline is alive.")
        .duration(winrt_toast::ToastDuration::Short)
        .launch("open-settings")
        .action(
            winrt_toast::Action::new("Toggle mute", "silence://toggle-mute", "button")
                .with_activation_type(winrt_toast::content::action::ActivationType::Protocol),
        )
        .action(
            winrt_toast::Action::new("Settings", "silence://open-settings", "button")
                .with_activation_type(winrt_toast::content::action::ActivationType::Protocol),
        );

    let manager = winrt_toast::ToastManager::new(APP_USER_MODEL_ID);
    let activated = Some(Box::new(move |arguments: winrt_toast::Result<String>| {
        match arguments
            .ok()
            .and_then(|arguments| notification_action_from_text(&arguments))
        {
            Some(action) => handle_notification_action(action),
            None => open_settings_window(),
        }
    })
        as Box<dyn FnMut(winrt_toast::Result<String>) + Send + 'static>);

    if let Err(err) = manager.show_with_callbacks(&toast, activated, None, None) {
        eprintln!("failed to show push notification: {err:?}");
    }
}

pub async fn check_for_update() -> Result<updater::UpdateCheck> {
    updater::check_for_update().await
}

pub async fn check_for_stable_rollback() -> Result<Option<updater::UpdateInfo>> {
    updater::check_for_stable_rollback().await
}

pub async fn download_and_install_update(
    update: updater::UpdateInfo,
    on_progress: impl FnMut(f32),
) -> Result<()> {
    download_and_install_update_with_status(update, on_progress, || {}).await
}

/// Announces installation after the download is finalized and validated.
pub async fn download_and_install_update_with_status(
    update: updater::UpdateInfo,
    on_progress: impl FnMut(f32),
    on_installing: impl FnOnce(),
) -> Result<()> {
    download_and_install_inner(update, on_progress, on_installing, false).await
}

/// Downloads and installs the latest stable release over a beta build.
pub async fn download_and_install_stable_rollback_with_status(
    update: updater::UpdateInfo,
    on_progress: impl FnMut(f32),
    on_installing: impl FnOnce(),
) -> Result<()> {
    download_and_install_inner(update, on_progress, on_installing, true).await
}

async fn download_and_install_inner(
    update: updater::UpdateInfo,
    on_progress: impl FnMut(f32),
    on_installing: impl FnOnce(),
    rollback_to_stable: bool,
) -> Result<()> {
    let package = updater::download_update(&update, on_progress).await?;
    on_installing();
    if rollback_to_stable {
        updater::install_rollback(&update, package)?;
    } else {
        updater::install_update(&update, package)?;
    }
    request_exit_all_processes();
    std::process::exit(0);
}
