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
    if kb.dwExtraInfo == SILENCE_SYNTHETIC_KEY_EXTRA_INFO {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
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
    if state.shortcut.vk == vk {
        state.shortcut_down = false;
    }
    if state.hotkeys_down.is_empty() {
        return (Vec::new(), false, false);
    }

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
    (actions, claimed, suppress_key)
}

#[cfg(test)]
mod deafen_and_duck_tests {
    use super::*;

    #[test]
    fn deafen_toggle_covers_all_state_transitions() {
        // 1. Both live, no saved state -> deafen both, save (false, false).
        assert_eq!(
            decide_deafen_toggle(false, false, None),
            (true, true, Some((false, false)))
        );
        // 2. Mic already muted, output live -> deafen both, save (true, false).
        assert_eq!(
            decide_deafen_toggle(true, false, None),
            (true, true, Some((true, false)))
        );
        // 3. Deafened with saved muted mic -> restore (true, false), clear saved.
        assert_eq!(
            decide_deafen_toggle(true, true, Some((true, false))),
            (true, false, None)
        );
        // 4. Both muted with no saved state -> undeafen both, clear saved.
        assert_eq!(
            decide_deafen_toggle(true, true, None),
            (false, false, None)
        );
        // 5. Saved deafen state, user manually unmuted output -> re-deafen and save new state.
        assert_eq!(
            decide_deafen_toggle(true, false, Some((false, false))),
            (true, true, Some((true, false)))
        );
    }

    #[test]
    fn output_duck_never_boosts_restores_and_reducks_after_manual_change() {
        // Ducks down from 80% to 15%.
        let (level, saved) = decide_output_duck_toggle(0.80, 0.15, true, None);
        assert_eq!(level, Some(0.15));
        assert_eq!(saved, Some((0.80, 0.15)));

        // Toggling again near the ducked target restores 80%.
        let (level, saved) = decide_output_duck_toggle(0.17, 0.15, true, Some((0.80, 0.15)));
        assert_eq!(level, Some(0.80));
        assert_eq!(saved, None);

        // Never boosts when current level is already below target.
        let (level, saved) = decide_output_duck_toggle(0.10, 0.30, true, None);
        assert_eq!(level, Some(0.10));
        assert_eq!(saved, Some((0.10, 0.10)));

        // Manual adjustment away from ducked target re-ducks instead of restoring old volume.
        let (level, saved) = decide_output_duck_toggle(0.60, 0.15, true, Some((0.80, 0.15)));
        assert_eq!(level, Some(0.15));
        assert_eq!(saved, Some((0.60, 0.15)));

        // Device change re-ducks instead of restoring the previous device's level.
        let (level, saved) = decide_output_duck_toggle(0.50, 0.15, false, Some((0.80, 0.15)));
        assert_eq!(level, Some(0.15));
        assert_eq!(saved, Some((0.50, 0.15)));
    }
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
    fn idle_keyup_only_clears_the_matching_shortcut() {
        let mut state = held_alt_space(false);
        state.hotkeys_down.clear();
        state.shortcut.vk = 0x20;
        state.shortcut_down = true;

        let (actions, claimed, suppressed) = keyboard_release_actions(&mut state, 0x41);
        assert!(actions.is_empty() && !claimed && !suppressed);
        assert!(state.shortcut_down);

        let (actions, claimed, suppressed) = keyboard_release_actions(&mut state, 0x20);
        assert!(actions.is_empty() && !claimed && !suppressed);
        assert!(!state.shortcut_down);
    }

    #[test]
    fn mouse_hold_releases_once_on_the_matching_button() {
        let mut state = held_alt_space(false);
        let shortcut = &mut state.hotkeys[0].shortcut;
        shortcut.alt = false;
        shortcut.vk = 0;
        shortcut.mouse_buttons = vec![VK_XBUTTON1];

        assert!(mouse_release_actions(&mut state, VK_XBUTTON2).is_empty());
        assert!(state.hotkeys_down.contains("push-to-talk"));
        let actions = mouse_release_actions(&mut state, VK_XBUTTON1);
        assert!(matches!(actions.as_slice(), [HotkeyRequest::ReleaseHold { id }] if id == "push-to-talk"));
        assert!(state.hotkeys_down.is_empty());
        assert!(mouse_release_actions(&mut state, VK_XBUTTON1).is_empty());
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
    let event = wparam.0 as u32;
    let mouse = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
    if handle_volume_osd_mouse(event, mouse) {
        return LRESULT(1);
    }
    if event == WM_MOUSEMOVE {
        taskbar_app_hover(lparam);
    }
    if event == WM_MOUSEWHEEL
        && (taskbar_app_wheel(event, lparam) || volume_wheel_should_swallow(event, lparam))
    {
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
    if state.hotkeys_down.is_empty() {
        return Vec::new();
    }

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
    ToggleDeafen,
    StartHoldDeafen {
        id: String,
    },
    ToggleMicListen {
        target: Option<String>,
    },
    StartHoldMicListen {
        id: String,
        target: Option<String>,
    },
    ToggleOverlayVisibility,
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
    ToggleOutputDuck {
        target: Option<String>,
    },
    StartHoldOutputDuck {
        id: String,
        target: Option<String>,
    },
    OpenVolumePopup,
    ToggleAppMute {
        target: Option<String>,
    },
    ChangeAppVolume {
        target: Option<String>,
        amount: Option<String>,
        direction: i32,
    },
    SetAppVolume {
        target: Option<String>,
        amount: Option<String>,
    },
    MuteAllExceptActiveApp,
    UnmuteAllApps,
    MediaCommand(media_session::MediaKey),
    ShowNowPlaying,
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
        HotkeyAction::ToggleDeafen => HotkeyRequest::ToggleDeafen,
        HotkeyAction::HoldToDeafen => HotkeyRequest::StartHoldDeafen {
            id: hotkey.id.clone(),
        },
        HotkeyAction::ToggleMicListen => HotkeyRequest::ToggleMicListen {
            target: hotkey.target.clone(),
        },
        HotkeyAction::HoldToMicListen => HotkeyRequest::StartHoldMicListen {
            id: hotkey.id.clone(),
            target: hotkey.target.clone(),
        },
        HotkeyAction::ToggleOverlayVisibility => HotkeyRequest::ToggleOverlayVisibility,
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
        HotkeyAction::ToggleOutputDuck => HotkeyRequest::ToggleOutputDuck {
            target: hotkey.target.clone(),
        },
        HotkeyAction::HoldToDuckOutput => HotkeyRequest::StartHoldOutputDuck {
            id: hotkey.id.clone(),
            target: hotkey.target.clone(),
        },
        HotkeyAction::OpenVolumePopup => HotkeyRequest::OpenVolumePopup,
        HotkeyAction::ToggleAppMute => HotkeyRequest::ToggleAppMute {
            target: hotkey.target.clone(),
        },
        HotkeyAction::IncreaseAppVolume => HotkeyRequest::ChangeAppVolume {
            target: hotkey.target.clone(),
            amount: hotkey.target_2.clone(),
            direction: 1,
        },
        HotkeyAction::DecreaseAppVolume => HotkeyRequest::ChangeAppVolume {
            target: hotkey.target.clone(),
            amount: hotkey.target_2.clone(),
            direction: -1,
        },
        HotkeyAction::SetAppVolume => HotkeyRequest::SetAppVolume {
            target: hotkey.target.clone(),
            amount: hotkey.target_2.clone(),
        },
        HotkeyAction::MuteAllExceptActiveApp => HotkeyRequest::MuteAllExceptActiveApp,
        HotkeyAction::UnmuteAllApps => HotkeyRequest::UnmuteAllApps,
        HotkeyAction::MediaPlayPause => HotkeyRequest::MediaCommand(media_session::MediaKey::PlayPause),
        HotkeyAction::MediaNextTrack => HotkeyRequest::MediaCommand(media_session::MediaKey::Next),
        HotkeyAction::MediaPreviousTrack => {
            HotkeyRequest::MediaCommand(media_session::MediaKey::Previous)
        }
        HotkeyAction::ShowNowPlaying => HotkeyRequest::ShowNowPlaying,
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
        HotkeyRequest::ToggleDeafen | HotkeyRequest::StartHoldDeafen { .. } => {
            module_enabled(HotkeyAction::ToggleDeafen.module())
        }
        HotkeyRequest::ToggleMicListen { .. } | HotkeyRequest::StartHoldMicListen { .. } => {
            module_enabled(HotkeyAction::ToggleMicListen.module())
        }
        HotkeyRequest::ToggleOverlayVisibility => {
            module_enabled(HotkeyAction::ToggleOverlayVisibility.module())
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
        HotkeyRequest::ToggleOutputDuck { .. } | HotkeyRequest::StartHoldOutputDuck { .. } => {
            module_enabled(HotkeyAction::ToggleOutputDuck.module())
        }
        HotkeyRequest::OpenVolumePopup => module_enabled(HotkeyAction::OpenVolumePopup.module()),
        HotkeyRequest::ToggleAppMute { .. } => module_enabled(HotkeyAction::ToggleAppMute.module()),
        HotkeyRequest::ChangeAppVolume { .. } => {
            module_enabled(HotkeyAction::IncreaseAppVolume.module())
        }
        HotkeyRequest::SetAppVolume { .. } => module_enabled(HotkeyAction::SetAppVolume.module()),
        HotkeyRequest::MuteAllExceptActiveApp => {
            module_enabled(HotkeyAction::MuteAllExceptActiveApp.module())
        }
        HotkeyRequest::UnmuteAllApps => module_enabled(HotkeyAction::UnmuteAllApps.module()),
        HotkeyRequest::MediaCommand(_) => module_enabled(HotkeyAction::MediaPlayPause.module()),
        HotkeyRequest::ShowNowPlaying => module_enabled(HotkeyAction::ShowNowPlaying.module()),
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
        HotkeyAction::HoldToDeafen => HotkeyRequest::ToggleDeafen,
        HotkeyAction::HoldToMicListen => HotkeyRequest::ToggleMicListen {
            target: binding.target.clone(),
        },
        HotkeyAction::HoldToDuckOutput => HotkeyRequest::ToggleOutputDuck {
            target: binding.target.clone(),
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
        HotkeyRequest::ToggleDeafen => toggle_deafen(),
        HotkeyRequest::StartHoldDeafen { id } => start_hold_deafen(&id),
        HotkeyRequest::ToggleMicListen { target } => toggle_mic_listen(target.as_deref()),
        HotkeyRequest::StartHoldMicListen { id, target } => {
            start_hold_mic_listen(&id, target.as_deref());
        }
        HotkeyRequest::ToggleOverlayVisibility => toggle_overlay_visibility(),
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
        HotkeyRequest::ToggleOutputDuck { target } => toggle_output_duck(target.as_deref()),
        HotkeyRequest::StartHoldOutputDuck { id, target } => {
            start_hold_output_duck(&id, target.as_deref());
        }
        HotkeyRequest::OpenVolumePopup => show_volume_popup(),
        HotkeyRequest::ToggleAppMute { target } => {
            if let Some(app) = volume_sessions::toggle_app_mute_target(target.as_deref()) {
                show_app_volume_osd(app, None);
            }
        }
        HotkeyRequest::ChangeAppVolume {
            target,
            amount,
            direction,
        } => {
            let step = hotkey_volume_target_percent(amount.as_deref(), 10).max(1);
            if let Some(app) = volume_sessions::change_app_volume_target(
                target.as_deref(),
                i32::from(step) * direction,
            ) {
                show_app_volume_osd(app, None);
            }
        }
        HotkeyRequest::SetAppVolume { target, amount } => {
            let level = hotkey_volume_target_percent(amount.as_deref(), 100);
            if let Some(app) = volume_sessions::set_app_volume_target(target.as_deref(), level) {
                show_app_volume_osd(app, None);
            }
        }
        HotkeyRequest::MuteAllExceptActiveApp => {
            if let Some(count) = volume_sessions::mute_all_except_active_app() {
                let label = if count == 0 {
                    "Other apps already muted"
                } else {
                    "Muted other apps"
                };
                show_status_osd(label, volume_osd::DeviceKind::Speakers);
            }
        }
        HotkeyRequest::UnmuteAllApps => {
            let count = volume_sessions::unmute_all_apps();
            let label = if count == 0 {
                "No muted apps"
            } else {
                "Unmuted all apps"
            };
            show_status_osd(label, volume_osd::DeviceKind::Speakers);
        }
        HotkeyRequest::MediaCommand(key) => media_session::send_command(key),
        HotkeyRequest::ShowNowPlaying => media_session::show_now_playing(),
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

fn decide_deafen_toggle(
    mic_muted: bool,
    out_muted: bool,
    saved: Option<(bool, bool)>,
) -> (bool, bool, Option<(bool, bool)>) {
    if let Some((prev_mic, prev_out)) = saved
        && out_muted
    {
        return (prev_mic, prev_out, None);
    }
    if mic_muted && out_muted {
        return (false, false, None);
    }
    (true, true, Some((mic_muted, out_muted)))
}

fn toggle_deafen() {
    let mic_on = microphone_module_enabled();
    let vol_on = volume_module_enabled();
    if !mic_on && !vol_on {
        return;
    }
    let mic_state = if mic_on {
        capture_volume_with_id(None)
            .ok()
            .and_then(|(volume, id)| effective_capture_mute(&volume, &id).ok().map(|m| (id, m)))
    } else {
        None
    };
    let out_muted = if vol_on {
        with_output_volume(|volume| Ok(unsafe { volume.GetMute()?.as_bool() })).ok()
    } else {
        None
    };
    let prev_restore = STATE.lock().unwrap().deafen_restore.clone();
    let saved_pair = prev_restore
        .as_ref()
        .map(|restore| (restore.mic_was_muted, restore.output_was_muted));
    let cur_mic = mic_state.as_ref().map(|(_, m)| *m).unwrap_or(true);
    let cur_out = out_muted.unwrap_or(true);
    let (next_mic, next_out, next_saved) = decide_deafen_toggle(cur_mic, cur_out, saved_pair);
    let restoring = next_saved.is_none() && prev_restore.is_some();

    {
        let mut state = STATE.lock().unwrap();
        state.deafen_restore = next_saved.map(|(mic_was_muted, output_was_muted)| DeafenRestore {
            mic_endpoint: mic_state.as_ref().map(|(id, _)| id.clone()),
            mic_was_muted,
            output_was_muted,
        });
    }

    if mic_on {
        let target_id = if restoring {
            prev_restore
                .as_ref()
                .and_then(|r| r.mic_endpoint.as_deref())
        } else {
            mic_state.as_ref().map(|(id, _)| id.as_str())
        };
        let target_changed = match target_id {
            Some(id) if mic_state.as_ref().map(|(cur, _)| cur.as_str()) == Some(id) => {
                next_mic != cur_mic
            }
            _ => true,
        };
        if target_changed {
            match set_mute(target_id, next_mic) {
                Ok(muted) => {
                    play_mute_sound(muted);
                    set_global_mute_state(indicator_mute_state().ok(), true);
                }
                Err(err) => eprintln!("failed to toggle microphone during deafen: {err:?}"),
            }
        }
    }
    if vol_on && out_muted.is_some_and(|m| m != next_out) {
        if let Err(err) = set_output_mute(next_out) {
            eprintln!("failed to toggle output mute during deafen: {err:?}");
        }
    }
}

fn decide_output_duck_toggle(
    current: f32,
    target: f32,
    same_device: bool,
    saved: Option<(f32, f32)>,
) -> (Option<f32>, Option<(f32, f32)>) {
    if same_device
        && let Some((prev, saved_target)) = saved
        && (current - saved_target).abs() <= 0.05
    {
        return (Some(prev), None);
    }
    let dimmed = current.min(target.clamp(0.0, 1.0));
    (Some(dimmed), Some((current, dimmed)))
}

fn toggle_output_duck(target: Option<&str>) {
    if !volume_module_enabled() {
        return;
    }
    let target_level = f32::from(hotkey_volume_target_percent(target, 15)) / 100.0;
    let Ok(current) = with_output_volume(|volume| {
        unsafe { volume.GetMasterVolumeLevelScalar() }.context("read output volume")
    }) else {
        eprintln!("failed to read output volume for ducking");
        return;
    };
    let device_id = output_volume_state().device_id;
    let (same_device, saved_pair) = {
        let state = STATE.lock().unwrap();
        match state.ducked_output.as_ref() {
            Some(ducked) => (
                !device_id.is_empty() && ducked.device_id == device_id,
                Some((ducked.previous_level, ducked.target_level)),
            ),
            None => (false, None),
        }
    };
    let (next_level, next_saved) =
        decide_output_duck_toggle(current, target_level, same_device, saved_pair);
    {
        let mut state = STATE.lock().unwrap();
        state.ducked_output = next_saved.map(|(previous_level, target_level)| DuckedOutput {
            device_id,
            previous_level,
            target_level,
        });
    }
    if let Some(level) = next_level
        && let Err(err) = set_output_volume(level)
    {
        eprintln!("failed to set output volume for ducking: {err:?}");
    }
}

fn start_hold_deafen(id: &str) {
    {
        let state = STATE.lock().unwrap();
        let down = (state.hotkeys_down.contains(id) && !state.keyboard_holds_released.contains(id))
            || state.gamepad_hotkeys_down.contains(id);
        let same_binding = state
            .hotkeys
            .iter()
            .any(|binding| binding.id == id && binding.action == HotkeyAction::HoldToDeafen);
        if hotkeys_blocked(&state)
            || !down
            || !same_binding
            || state.active_deafen_holds.iter().any(|hold| hold.id == id)
        {
            return;
        }
    }
    let mic_on = microphone_module_enabled();
    let vol_on = volume_module_enabled();
    let mic_endpoint = if mic_on {
        capture_volume_with_id(None)
            .ok()
            .and_then(|(volume, ep)| effective_capture_mute(&volume, &ep).ok().map(|m| (ep, m)))
    } else {
        None
    };
    let output_was_muted = if vol_on {
        with_output_volume(|volume| Ok(unsafe { volume.GetMute()?.as_bool() })).ok()
    } else {
        None
    };
    if mic_endpoint.is_none() && output_was_muted.is_none() {
        return;
    }
    STATE.lock().unwrap().active_deafen_holds.push(ActiveDeafenHold {
        id: id.to_string(),
        mic_endpoint: mic_endpoint.clone(),
        output_was_muted,
    });
    if let Some((ep, was_muted)) = mic_endpoint
        && !was_muted
    {
        match set_mute(Some(&ep), true) {
            Ok(muted) => publish_hold_mute_state(muted, true),
            Err(err) => eprintln!("failed to mute microphone for hold deafen: {err:?}"),
        }
    }
    if output_was_muted == Some(false)
        && let Err(err) = set_output_mute(true)
    {
        eprintln!("failed to mute output for hold deafen: {err:?}");
    }
}

fn release_deafen_hold(id: &str) {
    let (restore_mic, restore_out) = {
        let mut state = STATE.lock().unwrap();
        let Some(index) = state
            .active_deafen_holds
            .iter()
            .position(|hold| hold.id == id)
        else {
            return;
        };
        let hold = state.active_deafen_holds.remove(index);
        let mut restore_mic = hold.mic_endpoint;
        let mut restore_out = hold.output_was_muted;
        if let Some((ep, prev)) = restore_mic.clone() {
            let successor = state.active_deafen_holds[index..]
                .iter_mut()
                .find_map(|h| h.mic_endpoint.as_mut().filter(|(id, _)| *id == ep));
            if let Some((_, original)) = successor {
                *original = prev;
                restore_mic = None;
            }
        }
        if let Some(prev) = restore_out {
            let successor = state.active_deafen_holds[index..]
                .iter_mut()
                .find_map(|h| h.output_was_muted.as_mut());
            if let Some(original) = successor {
                *original = prev;
                restore_out = None;
            }
        }
        (restore_mic, restore_out)
    };
    if let Some((ep, prev)) = restore_mic
        && let Ok((volume, actual_id)) = capture_volume_with_id(Some(&ep))
        && effective_capture_mute(&volume, &actual_id).is_ok_and(|cur| cur != prev)
    {
        match set_mute(Some(&actual_id), prev) {
            Ok(muted) => publish_hold_mute_state(muted, true),
            Err(err) => eprintln!("failed to restore microphone after hold deafen: {err:?}"),
        }
    }
    if let Some(prev) = restore_out
        && with_output_volume(|v| Ok(unsafe { v.GetMute()?.as_bool() })).is_ok_and(|cur| cur != prev)
        && let Err(err) = set_output_mute(prev)
    {
        eprintln!("failed to restore output mute after hold deafen: {err:?}");
    }
}

fn start_hold_output_duck(id: &str, target: Option<&str>) {
    if !volume_module_enabled() {
        return;
    }
    {
        let state = STATE.lock().unwrap();
        let down = (state.hotkeys_down.contains(id) && !state.keyboard_holds_released.contains(id))
            || state.gamepad_hotkeys_down.contains(id);
        let same_binding = state.hotkeys.iter().any(|binding| {
            binding.id == id
                && binding.action == HotkeyAction::HoldToDuckOutput
                && binding.target.as_deref() == target
        });
        if hotkeys_blocked(&state)
            || !down
            || !same_binding
            || state
                .active_output_duck_holds
                .iter()
                .any(|hold| hold.id == id)
        {
            return;
        }
    }
    let Ok(current) = with_output_volume(|volume| {
        unsafe { volume.GetMasterVolumeLevelScalar() }.context("read output volume")
    }) else {
        eprintln!("failed to read output volume for hold ducking");
        return;
    };
    let device_id = output_volume_state().device_id;
    let target_level = f32::from(hotkey_volume_target_percent(target, 15)) / 100.0;
    let dimmed = current.min(target_level);
    STATE
        .lock()
        .unwrap()
        .active_output_duck_holds
        .push(ActiveOutputDuckHold {
            id: id.to_string(),
            device_id,
            previous_level: current,
        });
    if (current - dimmed).abs() > 0.0005
        && let Err(err) = set_output_volume(dimmed)
    {
        eprintln!("failed to dim output volume during hold: {err:?}");
    }
}

fn release_output_duck_hold(id: &str) {
    let restore = {
        let mut state = STATE.lock().unwrap();
        let Some(index) = state
            .active_output_duck_holds
            .iter()
            .position(|hold| hold.id == id)
        else {
            return;
        };
        let hold = state.active_output_duck_holds.remove(index);
        let successor = state.active_output_duck_holds[index..]
            .iter_mut()
            .find(|h| h.device_id == hold.device_id);
        if let Some(next) = successor {
            next.previous_level = hold.previous_level;
            None
        } else {
            Some((hold.device_id, hold.previous_level))
        }
    };
    if let Some((device_id, previous_level)) = restore
        && (device_id.is_empty() || output_volume_state().device_id == device_id)
        && let Err(err) = set_output_volume(previous_level)
    {
        eprintln!("failed to restore output volume after hold ducking: {err:?}");
    }
}

fn toggle_mic_listen(target: Option<&str>) {
    if !microphone_module_enabled() {
        return;
    }
    let target = target.filter(|id| !id.is_empty());
    let Ok((_, endpoint_id)) = capture_volume_with_id(target) else {
        eprintln!("failed to resolve capture device for listen toggle");
        return;
    };
    let Ok((enabled, listen_target)) = audio_devices::read_device_listen(&endpoint_id) else {
        eprintln!("failed to read listen state for capture device {endpoint_id}");
        return;
    };
    let next = !enabled;
    match audio_devices::set_device_listen(&endpoint_id, next, &listen_target) {
        Ok(()) => {
            notify_settings_device_properties_changed();
            show_status_osd(
                if next {
                    "Mic monitoring on"
                } else {
                    "Mic monitoring off"
                },
                volume_osd::DeviceKind::Microphone,
            );
        }
        Err(audio_devices::ListenError::AccessDenied) => {
            eprintln!("failed to toggle mic listen: access denied");
            show_status_osd(
                "Listen requires administrator",
                volume_osd::DeviceKind::Microphone,
            );
        }
        Err(audio_devices::ListenError::Other(err)) => {
            eprintln!("failed to toggle mic listen: {err:?}");
        }
    }
}

fn start_hold_mic_listen(id: &str, target: Option<&str>) {
    if !microphone_module_enabled() {
        return;
    }
    {
        let state = STATE.lock().unwrap();
        let down = (state.hotkeys_down.contains(id) && !state.keyboard_holds_released.contains(id))
            || state.gamepad_hotkeys_down.contains(id);
        let same_binding = state.hotkeys.iter().any(|binding| {
            binding.id == id
                && binding.action == HotkeyAction::HoldToMicListen
                && binding.target.as_deref() == target
        });
        if hotkeys_blocked(&state)
            || !down
            || !same_binding
            || state
                .active_mic_listen_holds
                .iter()
                .any(|hold| hold.id == id)
        {
            return;
        }
    }
    let resolved_target = target.filter(|id| !id.is_empty());
    let Ok((_, endpoint_id)) = capture_volume_with_id(resolved_target) else {
        eprintln!("failed to resolve capture device for hold listen");
        return;
    };
    let Ok((previous_enabled, listen_target)) = audio_devices::read_device_listen(&endpoint_id)
    else {
        eprintln!("failed to read listen state for capture device {endpoint_id}");
        return;
    };
    if !previous_enabled {
        match audio_devices::set_device_listen(&endpoint_id, true, &listen_target) {
            Ok(()) => {
                notify_settings_device_properties_changed();
                show_status_osd("Mic monitoring on", volume_osd::DeviceKind::Microphone);
            }
            Err(audio_devices::ListenError::AccessDenied) => {
                eprintln!("failed to enable mic listen for hold: access denied");
                show_status_osd(
                    "Listen requires administrator",
                    volume_osd::DeviceKind::Microphone,
                );
                return;
            }
            Err(audio_devices::ListenError::Other(err)) => {
                eprintln!("failed to enable mic listen for hold: {err:?}");
                return;
            }
        }
    }
    STATE
        .lock()
        .unwrap()
        .active_mic_listen_holds
        .push(ActiveMicListenHold {
            id: id.to_string(),
            endpoint_id,
            previous_enabled,
            listen_target,
        });
}

fn release_mic_listen_hold(id: &str) {
    let restore = {
        let mut state = STATE.lock().unwrap();
        let Some(index) = state
            .active_mic_listen_holds
            .iter()
            .position(|hold| hold.id == id)
        else {
            return;
        };
        let hold = state.active_mic_listen_holds.remove(index);
        let successor = state.active_mic_listen_holds[index..]
            .iter_mut()
            .find(|h| h.endpoint_id == hold.endpoint_id);
        if let Some(next) = successor {
            next.previous_enabled = hold.previous_enabled;
            next.listen_target = hold.listen_target;
            None
        } else if !hold.previous_enabled {
            Some((hold.endpoint_id, hold.listen_target))
        } else {
            None
        }
    };
    if let Some((endpoint_id, stored_target)) = restore {
        let target = audio_devices::read_device_listen(&endpoint_id)
            .map(|(_, current_target)| current_target)
            .unwrap_or(stored_target);
        match audio_devices::set_device_listen(&endpoint_id, false, &target) {
            Ok(()) => {
                notify_settings_device_properties_changed();
                show_status_osd("Mic monitoring off", volume_osd::DeviceKind::Microphone);
            }
            Err(audio_devices::ListenError::AccessDenied) => {
                eprintln!("failed to disable mic listen after hold: access denied");
                show_status_osd(
                    "Listen requires administrator",
                    volume_osd::DeviceKind::Microphone,
                );
            }
            Err(audio_devices::ListenError::Other(err)) => {
                eprintln!("failed to disable mic listen after hold: {err:?}");
            }
        }
    }
}

fn toggle_overlay_visibility() {
    match config_transaction(|config| {
        config.overlay.enabled = !config.overlay.enabled;
        Ok(())
    }) {
        Ok((config, modified)) => {
            apply_live_config(&config, modified);
            if config.overlay.enabled && config.overlay.visibility == "AfterToggle" {
                let millis = (config.overlay.duration_secs.clamp(0.1, 10.0) * 1000.0) as u32;
                show_overlay_temporarily(millis);
            }
        }
        Err(err) => eprintln!("failed to toggle mic overlay visibility: {err:#}"),
    }
}

fn release_all_hold_hotkeys() {
    let ids: Vec<String> = {
        let state = STATE.lock().unwrap();
        let mut seen = HashSet::new();
        state
            .active_hold_hotkeys
            .iter()
            .rev()
            .map(|hold| hold.id.clone())
            .chain(state.active_deafen_holds.iter().rev().map(|h| h.id.clone()))
            .chain(
                state
                    .active_output_duck_holds
                    .iter()
                    .rev()
                    .map(|h| h.id.clone()),
            )
            .chain(
                state
                    .active_mic_listen_holds
                    .iter()
                    .rev()
                    .map(|h| h.id.clone()),
            )
            .filter(|id| seen.insert(id.clone()))
            .collect()
    };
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
    release_mic_hold_hotkey(id);
    release_deafen_hold(id);
    release_output_duck_hold(id);
    release_mic_listen_hold(id);
}

fn release_mic_hold_hotkey(id: &str) {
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

    let mut toast = toast::Toast::new();
    apply_toast_logo(&mut toast);
    toast
        .text1("silence! push")
        .text2("System notification pipeline is alive.")
        .duration(toast::ToastDuration::Short)
        .launch("open-settings")
        .protocol_action("Toggle mute", "silence://toggle-mute")
        .protocol_action("Settings", "silence://open-settings");

    if let Err(err) = toast::show(APP_USER_MODEL_ID, &toast, move |arguments| {
        match arguments.and_then(|arguments| notification_action_from_text(&arguments)) {
            Some(action) => handle_notification_action(action),
            None => open_settings_window(),
        }
    }) {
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
