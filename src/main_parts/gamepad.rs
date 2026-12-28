#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum GamepadSource {
    XInput(u32),
    Gilrs(gilrs::GamepadId),
}

static GAMEPAD_INPUT_SOURCES: Lazy<Mutex<HashMap<GamepadSource, HashSet<GamepadInput>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static LAST_GAMEPAD_INPUT_TICK: AtomicU64 = AtomicU64::new(0);
const GAMEPAD_STICK_DEADZONE: f32 = 0.28;
const GAMEPAD_TRIGGER_DEADZONE: f32 = 0.12;

fn note_gamepad_activity() {
    LAST_GAMEPAD_INPUT_TICK.fetch_max(unsafe { GetTickCount64() }, Ordering::Relaxed);
}

fn gamepad_analog_level(value: f32, deadzone: f32) -> i8 {
    if value.abs() <= deadzone {
        return 0;
    }
    (value * 8.0).round() as i8
}

fn start_xinput_monitor(enable_hotkeys: bool) {
    if XINPUT_MONITOR_STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    thread::spawn(move || {
        let mut previous_buttons = [0_u16; 4];
        let mut previous_analog_levels = [([0_i8; 4], [0_i8; 2]); 4];
        let mut previous_left_trigger = [false; 4];
        let mut previous_right_trigger = [false; 4];
        let mut previous_connected = [false; 4];
        loop {
            if !gamepad_monitoring_needed(enable_hotkeys) {
                reset_gamepad_backend(true, enable_hotkeys);
                previous_buttons.fill(0);
                previous_analog_levels.fill(Default::default());
                previous_left_trigger.fill(false);
                previous_right_trigger.fill(false);
                wait_for_gamepad_monitoring(enable_hotkeys);
                continue;
            }

            let mut any_connected = false;
            for user_index in 0..4 {
                let mut state = XINPUT_STATE::default();
                let result = unsafe { XInputGetState(user_index, &mut state) };
                let connected = result == ERROR_SUCCESS.0;
                any_connected |= connected;
                if connected != previous_connected[user_index as usize] {
                    previous_connected[user_index as usize] = connected;
                    if !connected {
                        disconnect_gamepad(GamepadSource::XInput(user_index), enable_hotkeys);
                    }
                    eprintln!(
                        "xinput controller {} {}",
                        user_index,
                        if connected {
                            "connected"
                        } else {
                            "disconnected"
                        }
                    );
                }
                if !connected {
                    previous_buttons[user_index as usize] = 0;
                    previous_analog_levels[user_index as usize] = Default::default();
                    previous_left_trigger[user_index as usize] = false;
                    previous_right_trigger[user_index as usize] = false;
                    continue;
                }

                let buttons = state.Gamepad.wButtons.0;
                let changed = buttons ^ previous_buttons[user_index as usize];
                let sticks = [
                    state.Gamepad.sThumbLX,
                    state.Gamepad.sThumbLY,
                    state.Gamepad.sThumbRX,
                    state.Gamepad.sThumbRY,
                ]
                .map(|value| {
                    gamepad_analog_level(f32::from(value) / 32768.0, GAMEPAD_STICK_DEADZONE)
                });
                let triggers =
                    [state.Gamepad.bLeftTrigger, state.Gamepad.bRightTrigger].map(|value| {
                        gamepad_analog_level(f32::from(value) / 255.0, GAMEPAD_TRIGGER_DEADZONE)
                    });
                let previous_levels = &mut previous_analog_levels[user_index as usize];
                if changed != 0 || *previous_levels != (sticks, triggers) {
                    *previous_levels = (sticks, triggers);
                    note_gamepad_activity();
                }
                if changed != 0 {
                    for (mask, input) in xinput_button_inputs() {
                        if changed & mask != 0 {
                            let down = buttons & mask != 0;
                            handle_gamepad_input_change(
                                GamepadSource::XInput(user_index),
                                input,
                                down,
                                enable_hotkeys,
                            );
                        }
                    }
                    previous_buttons[user_index as usize] = buttons;
                }

                let left_trigger = update_xinput_trigger_state(
                    previous_left_trigger[user_index as usize],
                    state.Gamepad.bLeftTrigger,
                );
                if left_trigger != previous_left_trigger[user_index as usize] {
                    previous_left_trigger[user_index as usize] = left_trigger;
                    handle_gamepad_input_change(
                        GamepadSource::XInput(user_index),
                        GamepadInput::Button {
                            button: GamepadButton::LeftTrigger2,
                        },
                        left_trigger,
                        enable_hotkeys,
                    );
                }

                let right_trigger = update_xinput_trigger_state(
                    previous_right_trigger[user_index as usize],
                    state.Gamepad.bRightTrigger,
                );
                if right_trigger != previous_right_trigger[user_index as usize] {
                    previous_right_trigger[user_index as usize] = right_trigger;
                    handle_gamepad_input_change(
                        GamepadSource::XInput(user_index),
                        GamepadInput::Button {
                            button: GamepadButton::RightTrigger2,
                        },
                        right_trigger,
                        enable_hotkeys,
                    );
                }
            }
            let poll_ms = if any_connected {
                XINPUT_CONNECTED_POLL_MS
            } else {
                XINPUT_IDLE_POLL_MS
            };
            thread::sleep(Duration::from_millis(poll_ms));
        }
    });
}

fn update_xinput_trigger_state(was_down: bool, value: u8) -> bool {
    if was_down {
        value > XINPUT_TRIGGER_RELEASE_THRESHOLD
    } else {
        value >= XINPUT_TRIGGER_PRESS_THRESHOLD
    }
}

fn xinput_button_inputs() -> [(u16, GamepadInput); 14] {
    [
        (
            XINPUT_GAMEPAD_A.0,
            GamepadInput::Button {
                button: GamepadButton::South,
            },
        ),
        (
            XINPUT_GAMEPAD_B.0,
            GamepadInput::Button {
                button: GamepadButton::East,
            },
        ),
        (
            XINPUT_GAMEPAD_X.0,
            GamepadInput::Button {
                button: GamepadButton::West,
            },
        ),
        (
            XINPUT_GAMEPAD_Y.0,
            GamepadInput::Button {
                button: GamepadButton::North,
            },
        ),
        (
            XINPUT_GAMEPAD_LEFT_SHOULDER.0,
            GamepadInput::Button {
                button: GamepadButton::LeftTrigger,
            },
        ),
        (
            XINPUT_GAMEPAD_RIGHT_SHOULDER.0,
            GamepadInput::Button {
                button: GamepadButton::RightTrigger,
            },
        ),
        (
            XINPUT_GAMEPAD_LEFT_THUMB.0,
            GamepadInput::Button {
                button: GamepadButton::LeftThumb,
            },
        ),
        (
            XINPUT_GAMEPAD_RIGHT_THUMB.0,
            GamepadInput::Button {
                button: GamepadButton::RightThumb,
            },
        ),
        (
            XINPUT_GAMEPAD_BACK.0,
            GamepadInput::Button {
                button: GamepadButton::Select,
            },
        ),
        (
            XINPUT_GAMEPAD_START.0,
            GamepadInput::Button {
                button: GamepadButton::Start,
            },
        ),
        (
            XINPUT_GAMEPAD_DPAD_UP.0,
            GamepadInput::Button {
                button: GamepadButton::DPadUp,
            },
        ),
        (
            XINPUT_GAMEPAD_DPAD_DOWN.0,
            GamepadInput::Button {
                button: GamepadButton::DPadDown,
            },
        ),
        (
            XINPUT_GAMEPAD_DPAD_LEFT.0,
            GamepadInput::Button {
                button: GamepadButton::DPadLeft,
            },
        ),
        (
            XINPUT_GAMEPAD_DPAD_RIGHT.0,
            GamepadInput::Button {
                button: GamepadButton::DPadRight,
            },
        ),
    ]
}

fn run_background_app() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    ensure_startup_registration();
    ensure_v2_config_backup();
    if let Err(err) = clear_stale_hotkey_pause(false) {
        eprintln!("failed to clear stale hotkey pause: {err:?}");
    }
    let instance = unsafe { GetModuleHandleW(None)? };
    register_class(instance.into())?;
    let hwnd = create_message_window(instance.into())?;
    let muted = indicator_mute_state().ok();
    let mic_in_use = if mic_usage_polling_enabled() {
        current_mic_in_use().unwrap_or(false)
    } else {
        false
    };
    let overlay_config = STATE.lock().unwrap().overlay.clone();
    {
        let mut state = STATE.lock().unwrap();
        state.hwnd = hwnd;
        state.muted = muted;
        state.mic_in_use = mic_in_use;
    }
    start_background_workers();
    register_notification_integration();
    maybe_show_updated_notification();
    if !launched_from_installer() && !development_tools_enabled() {
        start_update_check();
    }
    let sound_settings = STATE.lock().unwrap().sound_settings.clone();
    native_overlay::init(instance.into(), muted.unwrap_or(true), &overlay_config)?;
    apply_overlay_visibility();
    prime_sound_assets(&sound_settings);

    // Flags go up before the hooks so the first wheel or volume key is covered.
    mark_tray_input_hooks_ready();
    bt_media::install(hwnd, *WINDOWS_BUILD_NUMBER);
    spawn_input_hook_thread()?;
    prime_lock_keys();
    if gamepad_monitoring_needed(true) {
        ensure_gamepad_monitors(true);
    }
    ensure_audio_notification_registration();
    queue_bluetooth_handsfree_sync();
    // Seed the default microphone so the first real switch shows the OSD.
    on_capture_endpoints_changed();
    add_tray_icon(hwnd)?;
    add_volume_tray_icon(hwnd);
    if !STATE.lock().unwrap().welcome_completed {
        open_settings_window();
    }
    apply_startup_auto_mute();
    apply_pending_notification_action();
    unsafe {
        let _ = SetTimer(hwnd, ID_STATE_TIMER, 250, None);
        let _ = SetTimer(hwnd, ID_HOOK_HEALTH_TIMER, wheel_refresh_ms(), None);
    }
    // Startup work above must not look like a hook that already died.
    reset_hook_health();

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    cleanup();
    Ok(())
}

fn register_class(instance: HINSTANCE) -> Result<()> {
    unsafe {
        let class = WNDCLASSW {
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hInstance: instance,
            lpszClassName: w!("SilenceV2Hidden"),
            lpfnWndProc: Some(main_wnd_proc),
            ..Default::default()
        };
        RegisterClassW(&class);
    }
    Ok(())
}

fn create_message_window(instance: HINSTANCE) -> Result<HWND> {
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("SilenceV2Hidden"),
            w!("SilenceV2Hidden"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )
    }?;
    if hwnd.0.is_null() {
        anyhow::bail!("failed to create hidden window");
    }
    // Allow medium-integrity senders (toasts, settings, Explorer) once the
    // tray itself is elevated. Harmless while it is not.
    allow_cross_process_window_messages(hwnd);
    Ok(hwnd)
}

/// Thread id of the tray's input hook thread; 0 before it runs.
static INPUT_HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
/// Hotkey actions the hooks decided on, run in order on the main thread.
static HOOK_ACTIONS: Lazy<Mutex<Vec<HotkeyRequest>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// Windows calls `WH_KEYBOARD_LL` / `WH_MOUSE_LL` hooks on the thread that
/// installed them, and every key press and cursor move system-wide waits for
/// that thread. The tray's main thread does audio, shell and timer work that
/// can take tens of milliseconds (explorer calls stall while it updates the
/// media flyout), which made the cursor jitter. This thread only pumps
/// messages; the hooks decide and hand real work to the main thread.
fn spawn_input_hook_thread() -> Result<()> {
    let (ready, started) = std::sync::mpsc::channel::<Result<()>>();
    thread::Builder::new()
        .name("silence-input-hooks".into())
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            }
            // A thread message queue exists once the thread calls a USER
            // function; make sure it does before anyone posts to it.
            let mut msg = MSG::default();
            unsafe {
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            }
            INPUT_HOOK_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
            let installed = unsafe { GetModuleHandleW(None) }
                .map_err(anyhow::Error::from)
                .and_then(|instance| {
                    install_keyboard_hook(instance.into())?;
                    install_mouse_hook(instance.into())
                });
            let failed = installed.is_err();
            let _ = ready.send(installed);
            if failed {
                return;
            }
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                if msg.hwnd.0.is_null() && msg.message == WM_REINSTALL_HOOKS {
                    reinstall_low_level_hooks(msg.wParam);
                    continue;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        })
        .context("start input hook thread")?;
    started
        .recv()
        .context("input hook thread exited before installing hooks")?
}

/// From a hook: run `action` on the main thread, never on the hook thread.
/// Without a tray window (the settings process) it runs right here, as before.
fn dispatch_hook_action(action: HotkeyRequest) {
    let hwnd = tray_hwnd();
    if hwnd.0.is_null() {
        run_hotkey_action(action);
        return;
    }
    HOOK_ACTIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(action);
    unsafe {
        let _ = PostMessageW(hwnd, WM_HOOK_ACTIONS, WPARAM(0), LPARAM(0));
    }
}

/// Main thread: run what the hooks queued.
fn run_hook_actions() {
    let actions = std::mem::take(
        &mut *HOOK_ACTIONS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    for action in actions {
        run_hotkey_action(action);
    }
}

fn install_keyboard_hook(instance: HINSTANCE) -> Result<()> {
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), instance, 0) }
        .context("install low-level keyboard hook")?;
    STATE.lock().unwrap().hook = hook;
    Ok(())
}

fn install_mouse_hook(instance: HINSTANCE) -> Result<()> {
    let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), instance, 0) }
        .context("install low-level mouse hook")?;
    STATE.lock().unwrap().mouse_hook = hook;
    Ok(())
}

fn start_gamepad_monitor(enable_hotkeys: bool) {
    if GILRS_MONITOR_STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    thread::spawn(move || loop {
        wait_for_gamepad_monitoring(enable_hotkeys);
        // Input only. gilrs 0.11's optional force-feedback server outlives
        // its handle, so starting it on each recording would leak a thread.
        let Ok(mut gilrs) = GilrsBuilder::new().with_force_feedback(false).build() else {
            GILRS_MONITOR_STARTED.store(false, Ordering::Relaxed);
            eprintln!("failed to initialize gamepad input");
            return;
        };
        let mut connected_gamepads = gilrs.gamepads().count();
        let mut analog_levels = HashMap::new();

        while gamepad_monitoring_needed(enable_hotkeys) {
            let timeout = if connected_gamepads == 0 {
                Duration::from_millis(GAMEPAD_INACTIVE_POLL_MS)
            } else {
                Duration::from_millis(GILRS_ACTIVE_POLL_MS)
            };

            let check_at = Instant::now() + Duration::from_millis(GILRS_ACTIVE_POLL_MS);
            while let Some(event) = gilrs.next_event_blocking(Some(timeout)) {
                let analog = match event.event {
                    EventType::Connected => {
                        connected_gamepads = gilrs.gamepads().count();
                        eprintln!("gamepad connected; connected gamepads: {connected_gamepads}");
                        None
                    }
                    EventType::Disconnected => {
                        connected_gamepads = gilrs.gamepads().count();
                        disconnect_gamepad(GamepadSource::Gilrs(event.id), enable_hotkeys);
                        analog_levels.retain(|(id, _), _| *id != event.id);
                        eprintln!("gamepad disconnected; connected gamepads: {connected_gamepads}");
                        None
                    }
                    EventType::ButtonPressed(..) | EventType::ButtonReleased(..) => {
                        note_gamepad_activity();
                        None
                    }
                    EventType::AxisChanged(axis, value, code) => {
                        let deadzone = if axis.is_stick() {
                            GAMEPAD_STICK_DEADZONE
                        } else {
                            GAMEPAD_TRIGGER_DEADZONE
                        };
                        Some((code, gamepad_analog_level(value, deadzone)))
                    }
                    EventType::ButtonChanged(
                        Button::LeftTrigger2 | Button::RightTrigger2,
                        value,
                        code,
                    ) => Some((code, gamepad_analog_level(value, GAMEPAD_TRIGGER_DEADZONE))),
                    _ => None,
                };
                if let Some((code, level)) = analog {
                    let previous = analog_levels.entry((event.id, code)).or_insert(0);
                    if *previous != level {
                        *previous = level;
                        note_gamepad_activity();
                    }
                }
                handle_gamepad_event(GamepadSource::Gilrs(event.id), event.event, enable_hotkeys);

                // Continuous axis events must not starve the disable check.
                if connected_gamepads == 0 || Instant::now() >= check_at {
                    break;
                }
            }
        }
        reset_gamepad_backend(false, enable_hotkeys);
        // Drop Gilrs before parking: its WGI thread polls even with no controllers
        // and would otherwise queue button presses throughout the pause.
    });
}

// Both activation paths (settings recording and live config) call ensure.
// Recheck under the same mutex as notify to avoid losing a concurrent activation.
static GAMEPAD_WAIT: Mutex<()> = Mutex::new(());
static GAMEPAD_WAKE: std::sync::Condvar = std::sync::Condvar::new();

fn wait_for_gamepad_monitoring(enable_hotkeys: bool) {
    let mut guard = GAMEPAD_WAIT.lock().unwrap();
    while !gamepad_monitoring_needed(enable_hotkeys) {
        guard = GAMEPAD_WAKE.wait(guard).unwrap();
    }
}

fn ensure_gamepad_monitors(enable_hotkeys: bool) {
    start_gamepad_monitor(enable_hotkeys);
    start_xinput_monitor(enable_hotkeys);
    let _guard = GAMEPAD_WAIT.lock().unwrap();
    GAMEPAD_WAKE.notify_all();
}

fn gamepad_monitoring_needed(enable_hotkeys: bool) -> bool {
    if SETTINGS_GAMEPAD_RECORDING.load(Ordering::Relaxed) {
        return true;
    }

    if !enable_hotkeys {
        return false;
    }
    let state = STATE.lock().unwrap();
    (state.modules.microphone && auto_mute_monitoring_enabled(&state.auto_mute))
        || state.hotkeys.iter().any(|hotkey| {
            hotkey.gamepad.is_some() && gamepad_module_enabled(hotkey.action.module(), &state.modules)
        })
}

fn gamepad_module_enabled(module: HotkeyModule, modules: &ModulesConfig) -> bool {
    match module {
        HotkeyModule::Microphone => modules.microphone,
        HotkeyModule::Volume => modules.volume,
        HotkeyModule::System => true,
    }
}

#[test]
fn background_cost_gamepad_system_bindings_survive_disabled_modules() {
    let mut modules = ModulesConfig { microphone: false, volume: false };
    assert!(gamepad_module_enabled(HotkeyModule::System, &modules));
    assert!(!gamepad_module_enabled(HotkeyModule::Microphone, &modules));
    assert!(!gamepad_module_enabled(HotkeyModule::Volume, &modules));
    modules.volume = true;
    assert!(gamepad_module_enabled(HotkeyModule::Volume, &modules));
}

fn reset_gamepad_backend(xinput: bool, enable_hotkeys: bool) {
    let mut sources = GAMEPAD_INPUT_SOURCES.lock().unwrap();
    let previous: HashSet<_> = sources.values().flatten().copied().collect();
    sources.retain(|source, _| matches!(source, GamepadSource::XInput(_)) != xinput);
    for input in previous {
        if !sources.values().any(|held| held.contains(&input)) {
            apply_gamepad_input_change(input, false, enable_hotkeys);
        }
    }
}

fn disconnect_gamepad(source: GamepadSource, enable_hotkeys: bool) {
    let mut sources = GAMEPAD_INPUT_SOURCES.lock().unwrap();
    if let Some(inputs) = sources.remove(&source) {
        for input in inputs {
            if !sources.values().any(|held| held.contains(&input)) {
                apply_gamepad_input_change(input, false, enable_hotkeys);
            }
        }
    }
}

fn handle_gamepad_event(source: GamepadSource, event: EventType, enable_hotkeys: bool) {
    let (button, down) = match event {
        EventType::ButtonPressed(button, _) => (button, true),
        EventType::ButtonReleased(button, _) => (button, false),
        _ => return,
    };
    if let Some(button) = GamepadButton::from_gilrs(button) {
        handle_gamepad_input_change(
            source,
            GamepadInput::Button { button },
            down,
            enable_hotkeys,
        );
    }
}

fn handle_gamepad_input_change(
    source: GamepadSource,
    input: GamepadInput,
    down: bool,
    enable_hotkeys: bool,
) {
    let mut sources = GAMEPAD_INPUT_SOURCES.lock().unwrap();
    let was_down = sources.values().any(|held| held.contains(&input));
    if down {
        sources.entry(source).or_default().insert(input);
    } else if let Some(held) = sources.get_mut(&source) {
        held.remove(&input);
        if held.is_empty() {
            sources.remove(&source);
        }
    }
    let now_down = sources.values().any(|held| held.contains(&input));
    if was_down != now_down {
        apply_gamepad_input_change(input, now_down, enable_hotkeys);
    }
}

fn apply_gamepad_input_change(input: GamepadInput, down: bool, enable_hotkeys: bool) {
    if SETTINGS_GAMEPAD_RECORDING.load(Ordering::Relaxed) {
        let mut held = SETTINGS_GAMEPAD_HELD.lock().unwrap();
        if down {
            held.insert(input);
        } else {
            held.remove(&input);
        }
    }

    if !enable_hotkeys {
        return;
    }

    let actions = {
        let mut state = STATE.lock().unwrap();
        if down {
            if hotkeys_blocked(&state) {
                return;
            }
            state.gamepad_inputs_down.insert(input);
            gamepad_press_actions(&mut state, input)
        } else {
            state.gamepad_inputs_down.remove(&input);
            gamepad_release_actions(&mut state, input)
        }
    };

    for action in actions {
        dispatch_hook_action(action);
    }
}

fn gamepad_press_actions(state: &mut AppState, input: GamepadInput) -> Vec<HotkeyRequest> {
    let mut matches: Vec<HotkeyBinding> = state
        .hotkeys
        .iter()
        .filter(|hotkey| {
            hotkey.gamepad.as_ref().is_some_and(|shortcut| {
                gamepad_shortcut_matches(shortcut, &state.gamepad_inputs_down)
            })
        })
        .cloned()
        .collect();

    let has_combo_match = matches.iter().any(|hotkey| {
        hotkey
            .gamepad
            .as_ref()
            .is_some_and(|shortcut| shortcut.inputs.len() > 1 && shortcut.inputs.contains(&input))
    });

    matches.retain(|hotkey| {
        hotkey.gamepad.as_ref().is_some_and(|shortcut| {
            !has_combo_match || shortcut.inputs.len() > 1 || !shortcut.inputs.contains(&input)
        })
    });

    matches
        .into_iter()
        .filter_map(|hotkey| {
            if state.gamepad_hotkeys_down.insert(hotkey.id.clone()) {
                Some(hotkey_action_request(&hotkey))
            } else {
                None
            }
        })
        .collect()
}

fn gamepad_release_actions(state: &mut AppState, input: GamepadInput) -> Vec<HotkeyRequest> {
    let released: Vec<HotkeyBinding> = state
        .hotkeys
        .iter()
        .filter(|hotkey| {
            state.gamepad_hotkeys_down.contains(&hotkey.id)
                && hotkey
                    .gamepad
                    .as_ref()
                    .is_some_and(|shortcut| shortcut.inputs.contains(&input))
        })
        .cloned()
        .collect();

    let mut actions = Vec::new();
    for hotkey in released {
        state.gamepad_hotkeys_down.remove(&hotkey.id);
        if hotkey.action.is_hold() {
            actions.push(HotkeyRequest::ReleaseHold {
                id: hotkey.id.clone(),
            });
        }
    }
    actions
}

fn gamepad_shortcut_matches(shortcut: &GamepadShortcut, pressed: &HashSet<GamepadInput>) -> bool {
    !shortcut.inputs.is_empty()
        && shortcut.inputs.len() <= MAX_GAMEPAD_COMBO_INPUTS
        && shortcut.inputs.iter().all(|input| pressed.contains(input))
}
