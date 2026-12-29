//! The settings window, rendered with GPUI in its own `--settings` process.
//!
//! The look is ported from the former Dioxus/CSS implementation: tokens in
//! [`theme`], CSS-like transitions in [`anim`], shared widgets in [`controls`]
//! and one module per sidebar tab in [`sections`].
pub(crate) mod anim;
pub(crate) mod assets;
pub(crate) mod color;
pub(crate) mod controls;
pub(crate) mod live;
pub(crate) mod modules;
pub(crate) mod sections;
pub(crate) mod shell;
pub(crate) mod style;
pub(crate) mod theme;
pub(crate) mod welcome;

use anyhow::Result;
use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, px, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use shell::nav::{Nav, SettingsTab};
use std::{rc::Rc, time::Duration};
use theme::Palette;

/// Logical size the settings window opens at: 1100x900 physical at 125%.
pub(crate) const WINDOW_WIDTH: f32 = 880.;
pub(crate) const WINDOW_HEIGHT: f32 = 720.;
/// Smallest logical size the settings window can be resized to.
pub(crate) const WINDOW_MIN_WIDTH: f32 = 760.;
pub(crate) const WINDOW_MIN_HEIGHT: f32 = 656.;

#[derive(Clone, PartialEq)]
pub(crate) struct SettingsSnapshot {
    pub config: crate::Config,
    pub devices: Vec<crate::MicDevice>,
    pub output_devices: Vec<crate::AudioDevice>,
    pub all_input_devices: Vec<crate::audio_devices::DeviceEntry>,
    pub all_output_devices: Vec<crate::audio_devices::DeviceEntry>,
    pub mic_using_apps: Vec<crate::MicUsingApp>,
    pub audio_apps: Vec<crate::volume_sessions::SelectableApp>,
    pub overlay_displays: Vec<crate::OverlayDisplay>,
    pub muted: Option<bool>,
}

fn snapshot_mute(config: &crate::Config) -> Option<bool> {
    let device = crate::indicator_device_id(&config.advanced.indicator_device, &config.hotkeys);
    crate::mic_mute_state(device.as_deref()).ok()
}

fn active_capture_devices(entries: &[crate::audio_devices::DeviceEntry]) -> Vec<crate::MicDevice> {
    entries
        .iter()
        .filter(|entry| entry.state.is_active())
        .map(|entry| crate::MicDevice {
            id: entry.id.clone(),
            name: entry.name.clone(),
            system_name: entry.system_name.clone(),
            is_default: entry.is_default,
        })
        .collect()
}

fn active_render_devices(entries: &[crate::audio_devices::DeviceEntry]) -> Vec<crate::AudioDevice> {
    entries
        .iter()
        .filter(|entry| entry.state.is_active())
        .map(|entry| crate::AudioDevice {
            id: entry.id.clone(),
            name: entry.name.clone(),
            system_name: entry.system_name.clone(),
            is_default: entry.is_default,
            form_factor: entry.form_factor,
        })
        .collect()
}

impl SettingsSnapshot {
    // Setup and existing bindings still need the unfiltered endpoint list.
    fn show_output(&self, name: &str, system: &str) -> bool {
        (self.config.modules.volume && self.config.volume.dual.enabled)
            || !crate::dual_output::is_vaio_input(name, system)
    }

    fn output_choices(&self) -> Vec<crate::AudioDevice> {
        self.output_devices
            .iter()
            .filter(|d| self.show_output(&d.name, &d.system_name))
            .cloned()
            .collect()
    }

    fn load() -> Self {
        let config = crate::load_config().unwrap_or_default();
        let show_disabled = config.advanced.show_disabled_devices;
        let show_disconnected = config.advanced.show_disconnected_devices;
        let all_input_devices =
            crate::audio_devices::list_devices(true, show_disabled, show_disconnected)
                .unwrap_or_default();
        let all_output_devices =
            crate::audio_devices::list_devices(false, show_disabled, show_disconnected)
                .unwrap_or_default();
        let devices = active_capture_devices(&all_input_devices);
        let output_devices = active_render_devices(&all_output_devices);
        Self {
            devices,
            output_devices,
            all_input_devices,
            all_output_devices,
            mic_using_apps: crate::current_mic_using_apps(),
            audio_apps: crate::volume_sessions::list_selectable_apps(),
            overlay_displays: crate::overlay_displays(),
            muted: snapshot_mute(&config),
            config,
        }
    }
}

/// A request to open the hotkey editor, possibly after navigating to Hotkeys.
#[derive(Clone, PartialEq)]
pub(crate) enum HotkeyModalRequest {
    Add {
        preset_action: Option<crate::HotkeyAction>,
    },
    Edit {
        binding: crate::HotkeyBinding,
    },
}

pub(crate) struct SettingsApp {
    pub snapshot: SettingsSnapshot,
    pub palette: Palette,
    pub focus_handle: FocusHandle,
    pub nav: Nav,
    pub sections: sections::Sections,
    pub welcome: welcome::State,
    /// Id of the open select menu; only one can be open at a time.
    pub open_select: Option<SharedString>,
    pub available_update: Option<crate::updater::UpdateInfo>,
    pub hotkey_modal_request: Option<HotkeyModalRequest>,
    pub pending_hotkey_modal_after_nav: Option<HotkeyModalRequest>,
    /// Set once a close has been initiated so repeated clicks are ignored.
    pub closing: bool,
    /// Set when the welcome sequence hands over to the main screen.
    pub main_intro: Option<std::time::Instant>,
    config_error: Option<String>,
    pending_config_save: Option<crate::Config>,
    config_save_task: Option<gpui::Task<()>>,
    _tasks: Vec<gpui::Task<()>>,
}

impl SettingsApp {
    fn new(snapshot: SettingsSnapshot, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let palette = *cx.global::<Palette>();
        let startup_tab = if let Some(tab) = debug_startup_tab() {
            tab
        } else if settings_should_open_about() {
            SettingsTab::About
        } else if settings_should_open_devices() {
            SettingsTab::Devices
        } else if std::env::args().any(|arg| arg == "--dual-output") {
            SettingsTab::DualOutput
        } else if settings_should_open_volume() {
            SettingsTab::VolumeWheel
        } else {
            SettingsTab::Hotkeys
        };
        let mut app = Self {
            snapshot,
            palette,
            focus_handle: cx.focus_handle(),
            nav: Nav::new(startup_tab),
            sections: sections::Sections::default(),
            welcome: welcome::State::default(),
            open_select: None,
            available_update: None,
            hotkey_modal_request: None,
            pending_hotkey_modal_after_nav: None,
            closing: false,
            main_intro: None,
            config_error: None,
            pending_config_save: None,
            config_save_task: None,
            _tasks: Vec::new(),
        };
        app._tasks.extend(live::start(window, cx));
        if debug_arg("--hotkey-picker").is_some() {
            app.hotkey_modal_request = Some(HotkeyModalRequest::Add {
                preset_action: None,
            });
        }
        if settings_should_start_update() {
            sections::about::check(&mut app, cx);
        } else {
            app._tasks.push(check_for_update(cx));
        }
        if crate::updater::is_prerelease_build() {
            app._tasks.push(check_for_stable_rollback(cx));
        }
        if startup_tab == SettingsTab::Overlay {
            assets::register_overlay_fonts(cx.text_system());
        } else {
            let text_system = cx.text_system().clone();
            let timer = cx.background_executor().timer(Duration::from_millis(50));
            cx.background_executor()
                .spawn(async move {
                    // Wait past the first frame so `add_fonts`'s write lock never
                    // contends with initial text shaping.
                    timer.await;
                    assets::register_overlay_fonts(&text_system);
                })
                .detach();
        }
        app.focus_handle.focus(window, cx);
        app
    }

    /// Applies `update` immediately to the UI snapshot and persists it on a
    /// coalescing background worker so dragging sliders never blocks frames on
    /// disk fsyncs or COM audio rebinds.
    pub fn update_config(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut crate::Config),
    ) {
        let mica_was_enabled = self.palette.mica;
        let mut config = self.snapshot.config.clone();
        update(&mut config);
        crate::normalize_hotkeys(&mut config.hotkeys);
        crate::normalize_overlay_config(&mut config.overlay);
        crate::normalize_tray_icon_config(&mut config.tray_icon);
        crate::normalize_volume_config(&mut config.volume);
        crate::merge_volume_custom_sounds(&mut config);
        if config == self.snapshot.config {
            return;
        }
        let indicator_changed = crate::indicator_device_id(
            &self.snapshot.config.advanced.indicator_device,
            &self.snapshot.config.hotkeys,
        ) != crate::indicator_device_id(
            &config.advanced.indicator_device,
            &config.hotkeys,
        ) || self.snapshot.config.modules.microphone != config.modules.microphone;
        let devices_filter_changed = config.advanced.show_disabled_devices
            != self.snapshot.config.advanced.show_disabled_devices
            || config.advanced.show_disconnected_devices
                != self.snapshot.config.advanced.show_disconnected_devices;
        let mica = crate::effective_settings_mica_enabled(&config);
        self.snapshot.config = config.clone();
        self.config_error = None;
        if indicator_changed {
            crate::rebind_settings_audio_notifications();
            self.snapshot.muted = snapshot_mute(&config);
        }
        if devices_filter_changed {
            self.refresh_devices(cx);
        }
        if mica != mica_was_enabled {
            self.set_mica(mica, cx);
        }
        self.queue_config_save(config, cx);
        cx.notify();
    }

    fn queue_config_save(&mut self, config: crate::Config, cx: &mut Context<Self>) {
        self.pending_config_save = Some(config);
        if self.config_save_task.is_some() {
            return;
        }
        self.config_save_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = this
                    .update(cx, |app, _| app.pending_config_save.take())
                    .ok()
                    .flatten();
                let Some(config) = next else {
                    let _ = this.update(cx, |app, _| {
                        app.config_save_task = None;
                    });
                    return;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { crate::replace_config(config) })
                    .await;
                let alive = this.update(cx, |app, cx| match result {
                    Ok((saved, modified)) => {
                        app.config_error = None;
                        crate::apply_live_config(&saved, modified);
                    }
                    Err(err) => {
                        app.config_error = Some(format!("Could not save settings. {err:#}"));
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        }));
    }

    pub(crate) fn has_pending_config_save(&self) -> bool {
        self.config_save_task.is_some() || self.pending_config_save.is_some()
    }

    /// Re-reads the config from disk (after import/reset or a tray change).
    pub fn reload_config(&mut self, cx: &mut Context<Self>) {
        let modified = crate::config_modified_time();
        if let Ok(config) = crate::load_config() {
            let mica = crate::effective_settings_mica_enabled(&config);
            let changed_mica = mica != self.palette.mica;
            if self.snapshot.config != config {
                crate::apply_live_config(&config, modified);
                crate::rebind_settings_audio_notifications();
                self.snapshot.muted = snapshot_mute(&config);
                let devices_filter_changed = config.advanced.show_disabled_devices
                    != self.snapshot.config.advanced.show_disabled_devices
                    || config.advanced.show_disconnected_devices
                        != self.snapshot.config.advanced.show_disconnected_devices;
                self.snapshot.config = config;
                if devices_filter_changed {
                    self.refresh_devices(cx);
                }
                cx.notify();
            }
            if changed_mica {
                self.set_mica(mica, cx);
            }
        }
    }

    pub fn refresh_audio_apps(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let apps = cx
                .background_executor()
                .spawn(async move { crate::volume_sessions::list_selectable_apps() })
                .await;
            let _ = this.update(cx, |app, cx| {
                if apps != app.snapshot.audio_apps {
                    app.snapshot.audio_apps = apps;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        let show_disabled = self.snapshot.config.advanced.show_disabled_devices;
        let show_disconnected = self.snapshot.config.advanced.show_disconnected_devices;
        let all_input_devices =
            crate::audio_devices::list_devices(true, show_disabled, show_disconnected)
                .unwrap_or_default();
        let all_output_devices =
            crate::audio_devices::list_devices(false, show_disabled, show_disconnected)
                .unwrap_or_default();
        let devices = active_capture_devices(&all_input_devices);
        let output_devices = active_render_devices(&all_output_devices);
        let changed = devices != self.snapshot.devices
            || output_devices != self.snapshot.output_devices
            || all_input_devices != self.snapshot.all_input_devices
            || all_output_devices != self.snapshot.all_output_devices;
        if changed {
            self.snapshot.devices = devices;
            self.snapshot.output_devices = output_devices;
            self.snapshot.all_input_devices = all_input_devices;
            self.snapshot.all_output_devices = all_output_devices;
            self.sections.devices.refresh_open_properties();
            cx.notify();
        }
    }

    fn set_mica(&mut self, mica: bool, cx: &mut Context<Self>) {
        self.palette = Palette::load(mica);
        cx.set_global(self.palette);
        crate::set_settings_mica_enabled(mica);
        cx.notify();
    }

    /// Hides the window cleanly, flushes any pending config save, and quits.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        if self.snapshot.config.welcome_completed && self.snapshot.config.hotkeys_paused {
            self.update_config(cx, |config| config.hotkeys_paused = false);
        } else if !self.snapshot.config.welcome_completed
            && self.snapshot.config.welcome_hotkey_trial
        {
            // Closed on the last welcome screen: hotkeys go back off until it is finished.
            self.update_config(cx, |config| config.welcome_hotkey_trial = false);
        }
        let hwnd = HasWindowHandle::window_handle(window)
            .ok()
            .and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Win32(raw) => Some(raw.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0);
        cx.spawn(async move |this, cx| {
            let pending = this
                .update(cx, |app, _| app.config_save_task.take())
                .ok()
                .flatten();
            if let Some(task) = pending {
                task.await;
            }
            crate::close_settings_window(hwnd);
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }
}

impl Focusable for SettingsApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.palette.mica != cx.global::<Palette>().mica {
            self.palette = *cx.global::<Palette>();
        }
        let palette = self.palette;

        let body = if self.snapshot.config.welcome_completed {
            shell::render_main(self, window, cx).into_any_element()
        } else {
            welcome::render(self, window, cx).into_any_element()
        };

        div()
            .id("settings-window")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|app, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key != "tab" || !app.snapshot.config.welcome_completed
                    || key.modifiers.control || key.modifiers.alt || key.modifiers.platform
                {
                    return;
                }
                app.open_select = None;
                if key.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.notify();
                window.prevent_default();
                cx.stop_propagation();
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(palette.window_fill())
            .text_color(palette.text.hsla())
            .font_family(theme::FONT_TEXT)
            .text_size(px(16.))
            // CSS `line-height: normal` for Plus Jakarta Sans (hhea metrics);
            // GPUI's default is the golden ratio, which inflates every row.
            .line_height(gpui::relative(1.26))
            .children((!palette.mica).then(|| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(palette.bottom_fade())
            }))
            .child(body)
            .child(shell::titlebar::render(self, window, cx))
            .children(self.config_error.as_ref().map(|error| {
                div()
                    .absolute()
                    .bottom(px(20.))
                    .left(px(24.))
                    .right(px(24.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(palette.window_bg.hsla())
                    .child(error.clone())
            }))
            .children(
                self.snapshot
                    .config
                    .welcome_completed
                    .then(|| sections::hotkeys::modal_host(self, window, cx)),
            )
    }
}

fn spawn_background_check<T: Send + 'static>(
    cx: &mut Context<SettingsApp>,
    task: impl std::future::Future<Output = T> + Send + 'static,
    apply: impl FnOnce(&mut SettingsApp, T) + 'static,
) -> gpui::Task<()> {
    let (sender, receiver) = flume::bounded(1);
    cx.background_executor()
        .spawn(async move {
            live::runtime().spawn(async move {
                let _ = sender.send(task.await);
            });
        })
        .detach();
    cx.spawn(async move |this, cx| {
        let Ok(result) = receiver.recv_async().await else {
            return;
        };
        let _ = this.update(cx, |app, cx| {
            apply(app, result);
            cx.notify();
        });
    })
}

fn check_for_update(cx: &mut Context<SettingsApp>) -> gpui::Task<()> {
    spawn_background_check(
        cx,
        crate::check_for_update(),
        sections::about::background_check_completed,
    )
}

fn check_for_stable_rollback(cx: &mut Context<SettingsApp>) -> gpui::Task<()> {
    spawn_background_check(
        cx,
        crate::check_for_stable_rollback(),
        sections::about::background_rollback_check_completed,
    )
}

pub(crate) fn settings_should_open_about() -> bool {
    std::env::args().any(|arg| arg == "--about" || arg == "--about-update")
}

/// Debug builds only: `--tab=<Debug name>` (e.g. `--tab=Overlay`) opens
/// that page directly, for screenshots.
fn debug_startup_tab() -> Option<SettingsTab> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let name = std::env::args().find_map(|arg| arg.strip_prefix("--tab=").map(str::to_owned))?;
    SettingsTab::ALL
        .iter()
        .copied()
        .find(|tab| format!("{tab:?}").eq_ignore_ascii_case(&name))
}

/// Value of a `--name=value` argument, in debug builds only.
pub(crate) fn debug_arg(prefix: &str) -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::args().find_map(|arg| arg.strip_prefix(prefix).map(str::to_owned))
}

fn settings_should_open_volume() -> bool {
    std::env::args().any(|arg| arg == "--volume")
}

fn settings_should_open_devices() -> bool {
    std::env::args().any(|arg| arg == "--devices")
}

pub(crate) fn settings_should_start_update() -> bool {
    std::env::args().any(|arg| arg == "--about-update")
}

/// Runs the settings window until it closes. Blocks the calling thread.
pub(crate) fn run() -> Result<()> {
    // Load config + COM audio/display state in parallel with DirectWrite/DirectX init.
    let snapshot_loader = std::thread::spawn(|| {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        // No hotkey editor is open yet, so a set pause flag is left over
        // from a settings process that died mid-edit.
        crate::ensure_v2_config_backup();
        if let Err(err) = crate::clear_stale_hotkey_pause(true) {
            eprintln!("failed to clear stale hotkey pause: {err:?}");
        }
        let snapshot = SettingsSnapshot::load();
        if com_ok {
            unsafe { CoUninitialize() };
        }
        snapshot
    });

    let platform = Rc::new(gpui_windows::WindowsPlatform::new(false)?);
    let mut snapshot_loader = Some(snapshot_loader);
    gpui::Application::with_platform(platform)
        .with_assets(assets::SettingsAssets)
        .run(move |cx: &mut App| {
            cx.set_cursor_hide_mode(gpui::CursorHideMode::Never);
            assets::register_ui_fonts(cx);
            let snapshot = snapshot_loader
                .take()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_else(SettingsSnapshot::load);
            let mica = crate::effective_settings_mica_enabled(&snapshot.config);
            cx.set_global(Palette::load(mica));
            let window_size = size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT));
            // Debug: `--preview-at=X,Y` opens at that screen pixel, unfocused.
            let preview_at = debug_arg("--preview-at=").and_then(|value| {
                let (x, y) = value.split_once(',')?;
                Some((x.parse::<i32>().ok()?, y.parse::<i32>().ok()?))
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    window_size,
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some(crate::SETTINGS_WINDOW_TITLE.into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT))),
                is_resizable: true,
                focus: preview_at.is_none(),
                show: preview_at.is_none(),
                window_background: if mica {
                    WindowBackgroundAppearance::MicaBackdrop
                } else {
                    WindowBackgroundAppearance::Opaque
                },
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                cx.new(|cx| SettingsApp::new(snapshot, window, cx))
            });
            match opened {
                Ok(handle) => {
                    let _ = handle.update(cx, |_, window, _| {
                        if let Ok(handle) = HasWindowHandle::window_handle(window) {
                            if let RawWindowHandle::Win32(raw) = handle.as_raw() {
                                crate::install_settings_window_guard(raw.hwnd.get(), mica);
                                if let Some((x, y)) = preview_at {
                                    // A hidden window keeps the system default size.
                                    let scale = window.scale_factor();
                                    crate::show_settings_preview_window(
                                        raw.hwnd.get(),
                                        x,
                                        y,
                                        (WINDOW_WIDTH * scale) as i32,
                                        (WINDOW_HEIGHT * scale) as i32,
                                    );
                                }
                            }
                        }
                    });
                }
                Err(error) => {
                    eprintln!("open settings window: {error:#}");
                    cx.quit();
                }
            }
        });
    Ok(())
}
