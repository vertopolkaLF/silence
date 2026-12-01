fn write_last_update_notification(update: &updater::UpdateInfo) -> Result<()> {
    let marker = LastUpdateNotification {
        version: update.version.clone(),
        release_url: update.release_url.clone(),
        shown: false,
    };
    let path = last_update_notification_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string_pretty(&marker)?)?;
    Ok(())
}

fn clear_last_update_notification() {
    if let Ok(path) = last_update_notification_path() {
        let _ = fs::remove_file(path);
    }
}

const BETA_NOTICE_FILE: &str = "beta_notice.json";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct BetaNoticeState {
    #[serde(default)]
    shown: bool,
}

fn beta_notice_path() -> Result<PathBuf> {
    Ok(app_config_dir()?.join(BETA_NOTICE_FILE))
}

fn is_beta_notice_shown_at(path: &Path) -> bool {
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    serde_json::from_str::<BetaNoticeState>(&content).is_ok_and(|state| state.shown)
}

fn is_beta_notice_shown() -> bool {
    beta_notice_path().is_ok_and(|path| is_beta_notice_shown_at(&path))
}

fn mark_beta_notice_shown_at(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string(&BetaNoticeState { shown: true })?)?;
    Ok(())
}

pub(crate) fn mark_beta_notice_shown() -> Result<()> {
    mark_beta_notice_shown_at(&beta_notice_path()?)
}

fn maybe_show_updated_notification() -> bool {
    let Ok(Some(mut marker)) = read_last_update_notification() else {
        return false;
    };
    if marker.shown {
        return false;
    }

    show_updated_notification(&marker.version);
    marker.shown = true;
    if let Ok(path) = last_update_notification_path() {
        let _ = fs::write(
            path,
            serde_json::to_string_pretty(&marker).unwrap_or_else(|_| "{}".to_string()),
        );
    }
    true
}

fn show_toast(
    toast: &winrt_toast::Toast,
    label: &str,
    fallback: Option<NotificationAction>,
) {
    let manager = winrt_toast::ToastManager::new(APP_USER_MODEL_ID);
    let activated = Some(Box::new(move |arguments: winrt_toast::Result<String>| {
        let action = arguments
            .ok()
            .and_then(|arguments| notification_action_from_text(&arguments))
            .or(fallback);
        if let Some(action) = action {
            handle_notification_action(action);
        }
    })
        as Box<dyn FnMut(winrt_toast::Result<String>) + Send + 'static>);

    if let Err(err) = manager.show_with_callbacks(toast, activated, None, None) {
        eprintln!("failed to show {label}: {err:?}");
    }
}

fn show_updated_notification(version: &str) {
    register_notification_integration();

    let mut toast = winrt_toast::Toast::new();
    apply_toast_logo(&mut toast);
    toast
        .text1(format!("Updated to {version} successfully"))
        .duration(winrt_toast::ToastDuration::Long)
        .launch("whats-new")
        .action(
            winrt_toast::Action::new("What's new", "silence://whats-new", "button")
                .with_activation_type(winrt_toast::content::action::ActivationType::Protocol),
        );

    show_toast(&toast, "updated notification", None);
}

fn open_last_update_release() {
    let target = read_last_update_notification()
        .ok()
        .flatten()
        .map(|marker| marker.release_url)
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| "https://github.com/vertopolkaLF/silence/releases/latest".to_string());
    if let Err(err) = open_external(&target) {
        eprintln!("failed to open update release: {err:?}");
    }
}

fn read_last_update_notification() -> Result<Option<LastUpdateNotification>> {
    let path = last_update_notification_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)?;
    Ok(Some(serde_json::from_str(&content)?))
}

fn last_update_notification_path() -> Result<PathBuf> {
    Ok(app_config_dir()?.join("last_update.json"))
}

fn start_update_check() {
    thread::spawn(|| {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(err) => {
                eprintln!("failed to create update check runtime: {err:?}");
                return;
            }
        };
        let result = runtime.block_on(updater::check_for_update());
        match result {
            Ok(updater::UpdateCheck::Available(update)) => {
                set_available_update(Some(update.clone()));
                if !auto_update_notifications_disabled() && updater::should_prompt_update(&update)
                {
                    show_update_notification(&update);
                }
            }
            Ok(updater::UpdateCheck::UpToDate) => {
                set_available_update(None);
            }
            Err(err) => eprintln!("update check failed: {err:?}"),
        }
    });
}

fn set_available_update(update: Option<updater::UpdateInfo>) {
    STATE.lock().unwrap().available_update = update;
}

fn auto_update_notifications_disabled() -> bool {
    load_config()
        .map(|config| config.advanced.disable_auto_updates)
        .unwrap_or(false)
}

pub(crate) fn development_tools_enabled() -> bool {
    cfg!(debug_assertions)
}

fn launched_from_installer() -> bool {
    std::env::args().any(|arg| arg == ARG_POST_INSTALL)
}

fn start_beta_notice_check(after_updated_toast: bool) {
    if is_beta_notice_shown() || auto_update_notifications_disabled() {
        return;
    }
    thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(err) => {
                eprintln!("failed to create beta check runtime: {err:?}");
                return;
            }
        };
        let result = runtime.block_on(updater::check_for_beta());
        match result {
            Ok(Some(beta)) => {
                if after_updated_toast {
                    thread::sleep(Duration::from_millis(2000));
                }
                if is_beta_notice_shown() || auto_update_notifications_disabled() {
                    return;
                }
                let _ = mark_beta_notice_shown();
                show_beta_available_notification(&beta);
            }
            Ok(None) => {}
            Err(err) => eprintln!("beta check failed: {err:?}"),
        }
    });
}

fn show_beta_available_notification(beta: &updater::UpdateInfo) {
    register_notification_integration();
    let mut toast = winrt_toast::Toast::new();
    apply_toast_logo(&mut toast);
    toast
        .text1(&format!("silence! {} is available", beta.version))
        .text2("Try the v3 beta in About — you can switch back to stable anytime")
        .duration(winrt_toast::ToastDuration::Long)
        .launch("view-update")
        .action(
            winrt_toast::Action::new("Open About", "silence://view-update", "button")
                .with_activation_type(winrt_toast::content::action::ActivationType::Protocol),
        );

    show_toast(
        &toast,
        "beta notification",
        Some(NotificationAction::ViewUpdate),
    );
}

fn show_update_notification(update: &updater::UpdateInfo) {
    register_notification_integration();
    let mut toast = winrt_toast::Toast::new();
    apply_toast_logo(&mut toast);
    toast
        .text1("silence! update available")
        .text2(&format!(
            "{} -> {}",
            updater::current_version_text(),
            update.version
        ))
        .duration(winrt_toast::ToastDuration::Long)
        .launch("view-update")
        .action(
            winrt_toast::Action::new("Update now", "silence://update-now", "button")
                .with_activation_type(winrt_toast::content::action::ActivationType::Protocol),
        )
        .action(
            winrt_toast::Action::new("View Release", "silence://view-update", "button")
                .with_activation_type(winrt_toast::content::action::ActivationType::Protocol),
        );

    show_toast(&toast, "update notification", None);
}

fn apply_overlay_visibility() {
    let (hwnd, muted, mic_in_use, overlay, failure) = {
        let state = STATE.lock().unwrap();
        (
            state.hwnd,
            state.muted,
            state.mic_in_use,
            state.overlay.clone(),
            state.mute_failure.filter(|notice| notice.expires_at > Instant::now()),
        )
    };

    if let Some(failure) = failure {
        let warning = mute_failure_overlay(&overlay, failure.label);
        native_overlay::update(muted, &warning);
        native_overlay::show();
        sync_overlay_drag_timer(hwnd, &warning);
        return;
    }

    if native_overlay::is_positioning() {
        native_overlay::update(muted, &overlay);
        native_overlay::show();
        sync_overlay_drag_timer(hwnd, &overlay);
        return;
    }

    if !overlay.enabled {
        native_overlay::hide();
        sync_overlay_drag_timer(hwnd, &overlay);
        return;
    }

    let should_show = match overlay.visibility.as_str() {
        "Always" => true,
        "WhenMuted" => muted,
        "WhenUnmuted" => !muted,
        "WhenMicInUse" => mic_in_use,
        "AfterToggle" => false,
        _ => muted,
    };

    if should_show {
        native_overlay::update(muted, &overlay);
        native_overlay::show();
    } else {
        native_overlay::hide();
    }
    sync_overlay_drag_timer(hwnd, &overlay);
}

fn show_overlay_temporarily(duration_ms: u32) {
    if STATE.lock().unwrap().mute_failure.is_some_and(|notice| notice.expires_at > Instant::now()) {
        apply_overlay_visibility();
        return;
    }
    let (hwnd, muted, overlay) = {
        let state = STATE.lock().unwrap();
        (state.hwnd, state.muted, state.overlay.clone())
    };
    native_overlay::update(muted, &overlay);
    native_overlay::show();
    sync_overlay_drag_timer(hwnd, &overlay);
    unsafe {
        let _ = KillTimer(hwnd, ID_OVERLAY_HIDE_TIMER);
        let _ = SetTimer(hwnd, ID_OVERLAY_HIDE_TIMER, duration_ms, None);
    }
}

fn sync_overlay_drag_timer(hwnd: HWND, overlay: &OverlayConfig) {
    unsafe {
        if native_overlay::is_positioning() || (overlay.enabled && overlay.behaviour == "Button") {
            let _ = SetTimer(hwnd, ID_OVERLAY_DRAG_TIMER, 16, None);
        } else {
            let _ = KillTimer(hwnd, ID_OVERLAY_DRAG_TIMER);
        }
    }
}

pub fn set_overlay_positioning(active: bool) -> Option<OverlayConfig> {
    let class = wide("SilenceV2Hidden");
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(null())) };
    let Ok(hwnd) = hwnd else {
        return None;
    };
    if hwnd.0.is_null() {
        return None;
    }
    let _ = unsafe {
        SendMessageW(
            hwnd,
            WM_OVERLAY_POSITIONING,
            WPARAM(usize::from(active)),
            LPARAM(0),
        )
    };

    if active {
        None
    } else {
        load_config().ok().map(|config| config.overlay)
    }
}

pub(crate) fn save_overlay_position(position_x: f64, position_y: f64) {
    let mut config = load_config().unwrap_or_default();
    config.overlay.position_x = position_x;
    config.overlay.position_y = position_y;
    let _ = save_config(&config);

    let mut state = STATE.lock().unwrap();
    state.overlay.position_x = position_x;
    state.overlay.position_y = position_y;
    state.config_modified = config_modified_time();
}

#[cfg(test)]
mod beta_notice_tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn beta_notice_marker_round_trip() {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("silence-beta-notice-{}-{id}", std::process::id()));
        let path = dir.join(BETA_NOTICE_FILE);

        assert!(!is_beta_notice_shown_at(&path));
        mark_beta_notice_shown_at(&path).unwrap();
        assert!(is_beta_notice_shown_at(&path));

        // Ensure compact JSON written by v3 rollback helper is accepted.
        fs::write(&path, r#"{"shown":true}"#).unwrap();
        assert!(is_beta_notice_shown_at(&path));

        let _ = fs::remove_dir_all(&dir);
    }
}
