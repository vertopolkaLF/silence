//! Native port of gui/sections/hotkeys.rs and hotkeys.css.
use crate::settings_ui::{
    HotkeyModalRequest, SettingsApp,
    anim::{self, Easing, Transition},
    assets::icon,
    color::{TRANSPARENT, lerp},
    controls::{
        self, ButtonKind, RangeOptions, SegmentedToggleOption, SelectOption, SelectOptions,
        TextInputEvent, TextInputOptions,
    },
    live, style,
    theme::{Palette, Tint},
};
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

const DEFAULT_TARGET_LABEL: &str = "Default";
const ALL_MICROPHONES_LABEL: &str = "All microphones";
/// Keep the original editor width, centered with equal side margins.
const DIALOG_MARGIN: f32 = 120.;
/// Horizontal padding of the editor and picker columns.
const PANEL_PADDING_X: f32 = 40.;

#[derive(Default)]
pub(crate) struct State {
    pub(super) last_removed: Option<(usize, crate::HotkeyBinding)>,
    draft: Option<crate::HotkeyBinding>,
    editing: bool,
    gamepad: bool,
    keyboard_draft: Option<crate::Shortcut>,
    gamepad_draft: Option<crate::GamepadShortcut>,
    recording: bool,
    held: HashSet<u32>,
    modifier_order: Vec<u32>,
    preview: Option<crate::Shortcut>,
    gamepad_preview: Option<crate::GamepadShortcut>,
    hold: Option<Instant>,
    progress: f32,
    entered: Option<Instant>,
    closing: Option<Instant>,
    picker: bool,
    picker_entered: Option<Instant>,
    picker_closing: Option<Instant>,
    picker_query: String,
    /// `"all"` or an [`ActionCategory::id`].
    picker_tab: SharedString,
    picker_focus_search: bool,
    /// The search input held focus; hand it back to the editor once the picker closes.
    refocus_editor: bool,
    pending_exit: Option<Instant>,
    poll: Option<Task<()>>,
    focus: Option<FocusHandle>,
}

impl State {
    pub(crate) fn is_modal_open(&self) -> bool {
        self.draft.is_some()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if self.draft.is_some() {
            crate::set_settings_hotkey_recording(false);
            crate::set_settings_gamepad_recording(false);
        }
    }
}

fn stop_recording(app: &mut SettingsApp) {
    let s = &mut app.sections.hotkeys;
    s.recording = false;
    s.hold = None;
    s.progress = 0.;
    s.pending_exit = Some(Instant::now());
    crate::set_settings_hotkey_recording(false);
    crate::set_settings_gamepad_recording(false);
}

fn open(
    app: &mut SettingsApp,
    request: HotkeyModalRequest,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) {
    stop_recording(app);
    let (mut binding, editing) = match request {
        HotkeyModalRequest::Edit { binding } => (binding, true),
        HotkeyModalRequest::Add { preset_action } => {
            let action = preset_action.unwrap_or_default();
            let target = default_target_for_action(
                action,
                &app.snapshot.devices,
                &app.snapshot.output_choices(),
                &app.snapshot.config.hotkeys,
            );
            (
                crate::HotkeyBinding {
                    action,
                    target: draft_target_for(action, target),
                    ..Default::default()
                },
                false,
            )
        }
    };
    binding.ignore_modifiers &= binding.gamepad.is_none();
    let s = &mut app.sections.hotkeys;
    s.gamepad = binding.gamepad.is_some();
    s.keyboard_draft = editing.then(|| binding.shortcut.clone());
    s.gamepad_draft = binding.gamepad.clone();
    s.draft = Some(binding);
    s.editing = editing;
    s.entered = Some(Instant::now());
    s.focus = Some(cx.focus_handle());
    s.closing = None;
    s.picker = false;
    s.picker_closing = None;
    s.preview = None;
    s.gamepad_preview = None;
    s.pending_exit = None;
    app.open_select = None;
    app.sections
        .hotkeys
        .focus
        .as_ref()
        .unwrap()
        .focus(window, cx);
    app.update_config(cx, |c| c.hotkeys_paused = true);
    app.refresh_audio_apps(cx);
    app.sections.hotkeys.poll = Some(cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            if !matches!(
                this.update(cx, |app, cx| {
                    if app.sections.hotkeys.draft.is_none() {
                        return false;
                    }
                    poll(app, cx);
                    true
                }),
                Ok(true)
            ) {
                break;
            }
        }
    }));
}

fn close(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app.sections.hotkeys.closing.is_some() {
        return;
    }
    stop_recording(app);
    app.open_select = None;
    app.sections.hotkeys.closing = Some(Instant::now());
    app.update_config(cx, |c| c.hotkeys_paused = false);
}

fn persist(app: &mut SettingsApp, create: bool, cx: &mut Context<SettingsApp>) {
    let s = &app.sections.hotkeys;
    if !create && !s.editing {
        cx.notify();
        return;
    }
    let Some(mut draft) = s.draft.clone() else {
        return;
    };
    draft.shortcut = s.keyboard_draft.clone().unwrap_or_default();
    draft.gamepad = if s.gamepad {
        s.gamepad_draft.clone()
    } else {
        None
    };
    draft.ignore_modifiers &= !s.gamepad;
    let old = app
        .snapshot
        .config
        .hotkeys
        .iter()
        .find(|b| b.id == draft.id);
    let names = &app.snapshot.config.advanced.audio_device_name_display;
    draft.target_name = draft_target_name_for(
        draft.action,
        draft.target.as_deref().unwrap_or_default(),
        old.and_then(|b| b.target.as_deref()),
        old.and_then(|b| b.target_name.clone()),
        &app.snapshot.devices,
        &app.snapshot.output_devices,
        &app.snapshot.audio_apps,
        names,
    );
    draft.target_2_name = if draft.action.needs_second_device_target() {
        draft_target_name_for(
            draft.action,
            draft.target_2.as_deref().unwrap_or_default(),
            old.and_then(|b| b.target_2.as_deref()),
            old.and_then(|b| b.target_2_name.clone()),
            &app.snapshot.devices,
            &app.snapshot.output_devices,
            &app.snapshot.audio_apps,
            names,
        )
    } else {
        None
    };
    app.sections.hotkeys.draft = Some(draft.clone());
    app.update_config(cx, move |c| {
        if create {
            c.hotkeys.push(draft);
        } else if let Some(b) = c.hotkeys.iter_mut().find(|b| b.id == draft.id) {
            *b = draft;
        }
        sync_legacy_shortcut(c);
    });
}

fn begin_recording(app: &mut SettingsApp, window: &mut Window, cx: &mut Context<SettingsApp>) {
    if app.sections.hotkeys.recording {
        stop_recording(app);
        cx.notify();
        return;
    }
    for _ in live::keys().try_iter() {}
    let _ = crate::take_settings_mouse_pressed_shortcut();
    let _ = crate::take_settings_alt_space_recorded();
    let s = &mut app.sections.hotkeys;
    s.recording = true;
    s.preview = None;
    s.gamepad_preview = None;
    s.hold = None;
    s.progress = 0.;
    s.pending_exit = None;
    s.held.clear();
    s.modifier_order.clear();
    for vk in [
        0xA0,
        0xA1,
        0xA2,
        0xA3,
        0xA4,
        0xA5,
        crate::VK_LWIN,
        crate::VK_RWIN,
    ] {
        if crate::key_down(vk) {
            s.held.insert(vk);
        }
    }
    crate::set_settings_hotkey_recording(true);
    crate::set_settings_gamepad_recording(s.gamepad);
    app.sections
        .hotkeys
        .focus
        .as_ref()
        .unwrap()
        .focus(window, cx);
    cx.notify();
}

fn capture(
    app: &mut SettingsApp,
    shortcut: Option<crate::Shortcut>,
    gamepad: Option<crate::GamepadShortcut>,
    cx: &mut Context<SettingsApp>,
) {
    let s = &mut app.sections.hotkeys;
    if let Some(shortcut) = shortcut {
        s.keyboard_draft = Some(shortcut);
    }
    if let Some(gamepad) = gamepad {
        s.gamepad_draft = Some(gamepad);
    }
    stop_recording(app);
    persist(app, false, cx);
}

fn poll(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app
        .sections
        .hotkeys
        .closing
        .is_some_and(|t| t.elapsed() >= Duration::from_millis(190))
    {
        app.sections.hotkeys.draft = None;
        cx.notify();
        return;
    }
    if app
        .sections
        .hotkeys
        .picker_closing
        .is_some_and(|t| t.elapsed() >= Duration::from_millis(180))
    {
        app.sections.hotkeys.picker = false;
        app.sections.hotkeys.picker_closing = None;
        app.sections.hotkeys.refocus_editor = true;
        cx.notify();
    }
    if !app.sections.hotkeys.recording {
        return;
    }
    if app.sections.hotkeys.gamepad {
        for _ in live::keys().try_iter() {}
        let mut inputs = crate::settings_gamepad_held_inputs();
        inputs.retain(|i| matches!(i, crate::GamepadInput::Button { .. }));
        inputs.truncate(2);
        let next = (!inputs.is_empty()).then_some(crate::GamepadShortcut { inputs });
        let s = &mut app.sections.hotkeys;
        if next != s.gamepad_preview {
            s.hold = next.as_ref().map(|_| Instant::now());
            s.progress = 0.;
        }
        s.gamepad_preview = next.clone();
        s.progress = s
            .hold
            .map(|t| t.elapsed().as_secs_f32().min(1.))
            .unwrap_or(0.);
        if next.as_ref().is_some_and(|g| g.inputs.len() == 2) || s.progress >= 1. {
            capture(app, None, next, cx);
        }
    } else {
        for key in live::keys().try_iter() {
            let vk = match key.vk {
                crate::VK_CONTROL => {
                    if key.extended {
                        0xA3
                    } else {
                        0xA2
                    }
                }
                crate::VK_MENU => {
                    if key.extended {
                        0xA5
                    } else {
                        0xA4
                    }
                }
                v => v,
            };
            let s = &mut app.sections.hotkeys;
            if key.down {
                s.held.insert(vk);
            } else {
                s.held.remove(&vk);
            }
            let modifiers = crate::ModifierState {
                ctrl: s.held.contains(&0xA2) || s.held.contains(&0xA3),
                alt: s.held.contains(&0xA4) || s.held.contains(&0xA5),
                shift: s.held.contains(&crate::VK_SHIFT)
                    || s.held.contains(&0xA0)
                    || s.held.contains(&0xA1),
                win: s.held.contains(&crate::VK_LWIN) || s.held.contains(&crate::VK_RWIN),
            };
            for (vk, down) in [
                (crate::VK_CONTROL, modifiers.ctrl),
                (crate::VK_MENU, modifiers.alt),
                (crate::VK_SHIFT, modifiers.shift),
                (crate::VK_LWIN, modifiers.win),
            ] {
                if !down {
                    s.modifier_order.retain(|v| *v != vk);
                } else if !s.modifier_order.contains(&vk) {
                    s.modifier_order.push(vk);
                }
            }
            if key.down {
                if let Some(shortcut) =
                    crate::shortcut_from_raw_vk(key.vk, key.extended, &modifiers)
                {
                    if shortcut.vk != 0 {
                        capture(app, Some(shortcut), None, cx);
                        break;
                    }
                }
            }
        }
        if app.sections.hotkeys.recording {
            if crate::take_settings_alt_space_recorded() {
                capture(
                    app,
                    Some(crate::Shortcut {
                        alt: true,
                        vk: 0x20,
                        ..Default::default()
                    }),
                    None,
                    cx,
                );
            } else if let Some(shortcut) = crate::take_settings_mouse_pressed_shortcut() {
                capture(app, Some(shortcut), None, cx);
            } else {
                let next = current_mouse_shortcut().or_else(current_modifier_shortcut);
                let s = &mut app.sections.hotkeys;
                if next != s.preview {
                    s.hold = next.as_ref().map(|_| Instant::now());
                    s.progress = 0.;
                }
                s.preview = next.clone();
                s.progress = s
                    .hold
                    .map(|t| t.elapsed().as_secs_f32().min(1.))
                    .unwrap_or(0.);
                if s.progress >= 1.
                    || next
                        .as_ref()
                        .is_some_and(|v| !v.mouse_buttons.is_empty() && shortcut_has_modifier(v))
                {
                    capture(app, next, None, cx);
                }
            }
        }
    }
    cx.notify();
}

fn change_action(
    app: &mut SettingsApp,
    action: crate::HotkeyAction,
    cx: &mut Context<SettingsApp>,
) {
    let Some(d) = app.sections.hotkeys.draft.as_mut() else {
        return;
    };
    let old = d.action;
    let outputs = app.snapshot.output_choices();
    d.action = action;
    let target = d.target.clone().unwrap_or_default();
    let target_kind_changed = old.uses_app_target() != action.uses_app_target()
        || old.uses_volume_target() != action.uses_volume_target()
        || old.uses_mic_only_target() != action.uses_mic_only_target();
    if (action_uses_volume_target(action) && old != action)
        || target_kind_changed
        || !action.needs_target()
        || !target_is_valid_for_action(
            action,
            &target,
            &app.snapshot.devices,
            &outputs,
        )
    {
        d.target = draft_target_for(
            action,
            default_target_for_action(
                action,
                &app.snapshot.devices,
                &outputs,
                &app.snapshot.config.hotkeys,
            ),
        );
        d.target_name = None;
    }
    let second_kind_changed = old.uses_volume_second_target() != action.uses_volume_second_target()
        || old.needs_second_device_target() != action.needs_second_device_target();
    if (action.uses_volume_second_target() && old != action)
        || second_kind_changed
        || !action.needs_second_target()
        || !second_target_is_valid_for_action(
            action,
            d.target_2.as_deref().unwrap_or_default(),
            &app.snapshot.devices,
            &outputs,
        )
    {
        d.target_2 = draft_second_target_for(
            action,
            default_second_target_for_action(
                action,
                d.target.as_deref().unwrap_or_default(),
                &app.snapshot.devices,
                &outputs,
            ),
        );
        d.target_2_name = None;
    }
    app.sections.hotkeys.picker_closing = Some(Instant::now());
    persist(app, false, cx);
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    // Keep cached device names current, including disconnected-device fallback.
    let mut audio_apps = AppNames::new(&app.snapshot.audio_apps);
    let updates = target_name_updates(
        &app.snapshot.config.hotkeys,
        &app.snapshot.devices,
        &app.snapshot.output_devices,
        &mut audio_apps,
        &app.snapshot.config.advanced.audio_device_name_display,
    );
    if !updates.is_empty() {
        app.update_config(cx, |c| {
            for (index, second, name) in updates {
                let b = &mut c.hotkeys[index];
                if second {
                    b.target_2_name = Some(name);
                } else {
                    b.target_name = Some(name);
                }
            }
        });
        // Only changed frames need a fresh borrow after update_config.
        audio_apps = AppNames::new(&app.snapshot.audio_apps);
    }
    let p = app.palette;
    let header = super::form::page_title(
        "Hotkeys",
        Some(
            controls::button(
            "hotkey-add",
            ButtonKind::Secondary,
            Some("plus-linear"),
            Some("Add hotkey".into()),
            false,
            window,
            cx,
            |app, _, _, cx| {
                app.hotkey_modal_request = Some(HotkeyModalRequest::Add {
                    preset_action: None,
                });
                cx.notify();
            },
            )
            .into_any_element(),
        ),
    );
    // One list: rows of equal height separated by rules.
    let has_hotkeys = !app.snapshot.config.hotkeys.is_empty();
    let mut table = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .when(has_hotkeys, |list| {
            list.rounded(px(14.)).bg(p.surface_2.hsla())
        });
    if app.snapshot.config.hotkeys.is_empty() {
        table = table.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .py(px(32.))
                .rounded(px(12.))
                .bg(p.surface.hsla())
                .border_1()
                .border_dashed()
                .border_color(p.border.hsla())
                .child(
                    svg()
                        .path(icon("keyboard-bold"))
                        .size(px(20.))
                        .text_color(p.faint.hsla()),
                )
                .child(style::p("No hotkeys configured.", cx)),
        );
    }
    for (index, b) in app.snapshot.config.hotkeys.clone().into_iter().enumerate() {
        let id = SharedString::from(format!("hotkey-row-{}", b.id));
        let (pointer, hover, _) = controls::hover_tween(id.clone(), window, cx);
        let edit = b.clone();
        let remove = b.id.clone();
        let title = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .flex_1()
            .min_w_0()
            .child(style::label(b.action.label()).text_ellipsis())
            .when(b.action.needs_target(), |el| {
                el.child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.muted.hsla())
                        .text_ellipsis()
                        .child(target_label(
                            b.action,
                            b.target.as_deref(),
                            b.target_name.as_deref(),
                            b.target_2.as_deref(),
                            b.target_2_name.as_deref(),
                            &app.snapshot.devices,
                            &app.snapshot.output_devices,
                            &mut audio_apps,
                            &app.snapshot.config.advanced.audio_device_name_display,
                        )),
                )
            });
        let identity = div()
            .flex()
            .items_center()
            .gap(px(14.))
            .flex_grow(1.)
            .flex_basis(px(0.))
            .map(|mut el| {
                el.style().flex_grow = Some(1.2);
                el
            })
            .min_w_0()
            .child(action_icon_badge(b.action, p))
            .child(title);
        let display = key_display(
            app,
            &format!("row-{}", b.id),
            Some(&b.shortcut),
            b.gamepad.as_ref(),
            false,
            false,
            window,
            cx,
        );
        let shortcut = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .flex_shrink_0()
            .when(b.gamepad.is_none() && b.ignore_modifiers, |el| {
                el.child(
                    div()
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(p.border.hsla())
                        .text_size(px(11.5))
                        .font_weight(FontWeight(600.))
                        .text_color(p.muted.hsla())
                        .child("any modifiers"),
                )
            })
            .child(display);
        // `.hotkey-row-actions .icon-button`: transparent until the button itself is hovered.
        let (ep, eh, _) = controls::hover_tween((ElementId::from(id.clone()), "edit"), window, cx);
        let edit_button = controls::track_pointer(
            div()
                .id((ElementId::from(id.clone()), "edit"))
                .tab_index(0)
                .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
                .size(px(36.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(lerp(TRANSPARENT, p.surface_3, eh).hsla())
                .child(
                    svg()
                        .path(icon("pen-linear"))
                        .size(px(18.))
                        .text_color(p.muted.hsla()),
                ),
            ep,
        )
        .tooltip(|_, cx| controls::tooltip("Edit hotkey", cx))
        .on_click(cx.listener(move |app, _, _, cx| {
            app.hotkey_modal_request = Some(HotkeyModalRequest::Edit {
                binding: edit.clone(),
            });
            cx.notify();
        }));
        let (dp, dh, _) =
            controls::hover_tween((ElementId::from(id.clone()), "remove"), window, cx);
        let delete = controls::track_pointer(
            div()
                .id((ElementId::from(id.clone()), "remove"))
                .tab_index(0)
                .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
                .size(px(36.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(lerp(TRANSPARENT, p.surface_3, dh).hsla())
                .child(
                    svg()
                        .path(icon("trash-bin-trash-linear"))
                        .size(px(18.))
                        .text_color(lerp(p.muted, p.danger, dh).hsla()),
                ),
            dp,
        )
        .tooltip(|_, cx| controls::tooltip("Remove hotkey", cx))
        .on_click(cx.listener(move |app, _, _, cx| {
            let mut removed = None;
            app.update_config(cx, |c| {
                if let Some(index) = c.hotkeys.iter().position(|b| b.id == remove) {
                    removed = Some((index, c.hotkeys.remove(index)));
                    sync_legacy_shortcut(c);
                }
            });
            if removed.is_some() {
                app.sections.hotkeys.last_removed = removed;
            }
        }));
        if index > 0 {
            table = table.child(style::divider(cx));
        }
        table = table.child(controls::track_pointer(
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .h(px(58.))
                .pl(px(14.))
                .pr(px(8.))
                .child(identity)
                .child(shortcut)
                .child(
                    div()
                        .flex()
                        .opacity(0.78 + hover * 0.22)
                        .child(edit_button)
                        .child(delete),
                ),
            pointer,
        ));
    }
    let removed = app.sections.hotkeys.last_removed.as_ref();
    let notice = removed.map(|(_, binding)| {
        let keys = binding.gamepad.as_ref().map_or_else(
            || binding.shortcut.parts(),
            |gamepad| gamepad.parts(),
        );
        format!("Removed {} · {}", binding.action.label(), keys.join(" + "))
    });
    let undo = controls::button(
        "hotkey-undo", ButtonKind::Tonal, None, Some("Undo".into()), notice.is_none(),
        window, cx, |app, _, _, cx| {
            if let Some((index, binding)) = app.sections.hotkeys.last_removed.take() {
                app.update_config(cx, |c| {
                    if !c.hotkeys.iter().any(|b| b.id == binding.id) {
                        c.hotkeys.insert(index.min(c.hotkeys.len()), binding);
                        sync_legacy_shortcut(c);
                    }
                });
            }
        },
    );
    let undo_row = super::form::collapse(
        "hotkey-undo-row", notice.is_some(),
        super::form::setting_row(notice.unwrap_or_default(), None, undo, window, cx),
        window,
        cx,
    );
    vec![
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .child(header)
            .child(table)
            .child(undo_row)
            .into_any_element(),
    ]
}

fn target_options(
    action: crate::HotkeyAction,
    devices: Vec<crate::MicDevice>,
    output_devices: Vec<crate::AudioDevice>,
    audio_apps: &[crate::volume_sessions::SelectableApp],
    current_target: Option<&str>,
    current_target_name: Option<&str>,
    name_display: &str,
) -> Vec<SelectOption> {
    if action.uses_app_target() {
        let mut options = vec![
            SelectOption::new("", "Active app")
                .detail("Currently focused window")
                .icon("window-frame-linear"),
        ];
        for app in audio_apps {
            let (group, ic, detail) = if app.has_audio_session {
                ("Playing audio", "volume-loud-linear", "Audio session active")
            } else {
                ("Open apps", "window-frame-linear", "Visible window")
            };
            options.push(
                SelectOption::new(app.key.clone(), app.name.clone())
                    .group(group)
                    .detail(detail)
                    .icon(ic),
            );
        }
        if let Some(target) = current_target.filter(|t| !t.trim().is_empty())
            && !audio_apps.iter().any(|app| app.key == target)
        {
            let label = current_target_name
                .filter(|name| !name.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    crate::volume_sessions::app_display_name_for_path(std::path::Path::new(target))
                });
            options.push(
                SelectOption::new(target.to_string(), label)
                    .group("Saved app")
                    .detail("Not currently running")
                    .icon("window-frame-linear"),
            );
        }
        return options;
    }

    match action {
        crate::HotkeyAction::SetDefaultInputDevice
        | crate::HotkeyAction::ToggleDefaultInputDevice => devices
            .into_iter()
            .map(|device| {
                let name = device.display_name(name_display);
                SelectOption::new(device.id, name).icon("microphone-3-linear")
            })
            .collect(),
        crate::HotkeyAction::SetDefaultOutputDevice
        | crate::HotkeyAction::ToggleDefaultOutputDevice => output_devices
            .into_iter()
            .map(|device| {
                let name = device.display_name(name_display);
                SelectOption::new(device.id, name).icon("volume-loud-linear")
            })
            .collect(),
        _ if action.uses_mic_only_target() => {
            let default_detail = default_target_detail(&devices, name_display);
            std::iter::once(
                SelectOption::new("", DEFAULT_TARGET_LABEL)
                    .detail(default_detail)
                    .icon("microphone-3-linear"),
            )
            .chain(devices.into_iter().map(|device| {
                let name = device.display_name(name_display);
                SelectOption::new(device.id, name).icon("microphone-3-linear")
            }))
            .collect()
        }
        _ => {
            let default_detail = default_target_detail(&devices, name_display);
            std::iter::once(
                SelectOption::new("", DEFAULT_TARGET_LABEL)
                    .detail(default_detail)
                    .icon("microphone-3-linear"),
            )
            .chain(std::iter::once(
                SelectOption::new(crate::HOTKEY_TARGET_ALL_MICROPHONES, ALL_MICROPHONES_LABEL)
                    .detail("Apply the action to every active microphone")
                    .icon("microphone-3-linear"),
            ))
            .chain(devices.into_iter().map(|device| {
                let name = device.display_name(name_display);
                SelectOption::new(device.id, name).icon("microphone-3-linear")
            }))
            .collect()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionCategory {
    Microphone,
    Volume,
    Apps,
    Media,
    Devices,
    System,
}

impl ActionCategory {
    const ALL: [Self; 6] = [
        Self::Microphone,
        Self::Volume,
        Self::Apps,
        Self::Media,
        Self::Devices,
        Self::System,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Microphone => "microphone",
            Self::Volume => "volume",
            Self::Apps => "apps",
            Self::Media => "media",
            Self::Devices => "devices",
            Self::System => "system",
        }
    }

    fn tab_label(self) -> &'static str {
        match self {
            Self::Microphone => "Mic",
            Self::Volume => "Volume",
            Self::Apps => "Apps",
            Self::Media => "Media",
            Self::Devices => "Devices",
            Self::System => "System",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Microphone => "Microphone",
            Self::Volume => "Volume",
            Self::Apps => "App volume",
            Self::Media => "Media",
            Self::Devices => "Audio devices",
            Self::System => "App",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Microphone => "microphone-3-linear",
            Self::Volume => "volume-loud-linear",
            Self::Apps => "window-frame-linear",
            Self::Media => "music-note-2-linear",
            Self::Devices => "headphones-round-sound-linear",
            Self::System => "settings-linear",
        }
    }

    fn actions(self) -> &'static [crate::HotkeyAction] {
        use crate::HotkeyAction::*;
        match self {
            Self::Microphone => &[
                ToggleMute,
                Mute,
                Unmute,
                HoldToUnmute,
                HoldToMute,
                HoldToToggle,
                ToggleDeafen,
                HoldToDeafen,
                ToggleMicListen,
                HoldToMicListen,
                ToggleOverlayVisibility,
            ],
            Self::Volume => &[
                IncreaseVolume,
                DecreaseVolume,
                SetVolume,
                ToggleOutputMute,
                ToggleOutputDuck,
                HoldToDuckOutput,
                OpenVolumePopup,
            ],
            Self::Apps => &[
                ToggleAppMute,
                IncreaseAppVolume,
                DecreaseAppVolume,
                SetAppVolume,
                MuteAllExceptActiveApp,
                UnmuteAllApps,
            ],
            Self::Media => &[
                MediaPlayPause,
                MediaNextTrack,
                MediaPreviousTrack,
                ShowNowPlaying,
            ],
            Self::Devices => &[
                NextOutputDevice,
                PreviousOutputDevice,
                SetDefaultOutputDevice,
                ToggleDefaultOutputDevice,
                SetDefaultInputDevice,
                ToggleDefaultInputDevice,
            ],
            Self::System => &[OpenSettings, OpenDevices],
        }
    }
}

/// Hotkeys of a disabled module stay configurable but do nothing.
fn action_enabled(action: crate::HotkeyAction, config: &crate::Config) -> bool {
    match action.module() {
        crate::HotkeyModule::Microphone => config.modules.microphone,
        crate::HotkeyModule::Volume => config.modules.volume,
        crate::HotkeyModule::System => true,
    }
}

fn action_search_keywords(action: crate::HotkeyAction) -> &'static str {
    use crate::HotkeyAction::*;
    match action {
        ToggleMute | Mute | Unmute => "mic microphone",
        HoldToToggle | HoldToMute | HoldToUnmute => "ptt push to talk mic microphone hold",
        ToggleDeafen | HoldToDeafen => "deafen silence all mute everything both",
        ToggleMicListen => "listen monitor sidetone playback loopback streamer",
        HoldToMicListen => "listen monitor sidetone playback loopback streamer hold",
        ToggleOverlayVisibility => "overlay hide show indicator hud screen share",
        IncreaseVolume | DecreaseVolume | SetVolume => "output master speaker level",
        ToggleOutputMute => "speaker sound mute output",
        ToggleOutputDuck | HoldToDuckOutput => "duck dim lower attenuate quiet focus",
        OpenVolumePopup => "popup mixer flyout slider tray",
        ToggleAppMute | IncreaseAppVolume | DecreaseAppVolume | SetAppVolume => {
            "app application program process discord spotify browser game active foreground"
        }
        MuteAllExceptActiveApp => "mute others focus solo active foreground app",
        UnmuteAllApps => "unmute restore apps programs",
        MediaPlayPause => "play pause resume stop music spotify media",
        MediaNextTrack => "skip next song track music spotify media",
        MediaPreviousTrack => "back previous prev song track music spotify media",
        ShowNowPlaying => "now playing song track cover artist music info",
        SetDefaultOutputDevice | ToggleDefaultOutputDevice | NextOutputDevice | PreviousOutputDevice => {
            "output speaker headphones switch cycle device"
        }
        SetDefaultInputDevice | ToggleDefaultInputDevice => "input mic microphone switch device",
        OpenSettings => "settings preferences options",
        OpenDevices => "sound devices mmsys control panel",
    }
}

fn action_icon(action: crate::HotkeyAction) -> &'static str {
    use crate::HotkeyAction::*;
    match action {
        ToggleMute => "refresh-circle-linear",
        Mute => "microphone-3-off-linear",
        Unmute => "microphone-3-linear",
        HoldToUnmute => "hand-shake-linear",
        HoldToMute => "hand-stars-linear",
        HoldToToggle => "oven-mitts-linear",
        ToggleDeafen | HoldToDeafen => "headphones-off-linear",
        ToggleMicListen | HoldToMicListen => "soundwave-linear",
        ToggleOverlayVisibility => "eye-closed-linear",
        SetDefaultOutputDevice => "speaker-minimalistic-linear",
        ToggleDefaultOutputDevice | ToggleDefaultInputDevice => "transfer-horizontal-linear",
        NextOutputDevice => "alt-arrow-right-linear",
        PreviousOutputDevice => "alt-arrow-left-linear",
        SetDefaultInputDevice => "microphone-large-linear",
        IncreaseVolume | IncreaseAppVolume => "volume-loud-linear",
        DecreaseVolume | DecreaseAppVolume | ToggleOutputDuck | HoldToDuckOutput => {
            "volume-small-linear"
        }
        SetVolume | SetAppVolume => "tuning-2-linear",
        ToggleOutputMute | ToggleAppMute => "volume-cross-linear",
        OpenVolumePopup => "slider-minimalistic-horizontal-linear",
        MuteAllExceptActiveApp => "forbidden-circle-linear",
        UnmuteAllApps => "check-circle-linear",
        MediaPlayPause => "play-linear",
        MediaNextTrack => "skip-next-linear",
        MediaPreviousTrack => "skip-previous-linear",
        ShowNowPlaying => "music-note-2-linear",
        OpenSettings => "settings-linear",
        OpenDevices => "headphones-round-sound-linear",
    }
}

fn action_icon_badge(action: crate::HotkeyAction, p: Palette) -> Div {
    div()
        .size(px(34.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(p.tint(p.accent, Tint::Selected, p.surface_3).hsla())
        .child(
            svg()
                .path(icon(action_icon(action)))
                .size(px(19.))
                .text_color(p.accent_text.hsla()),
        )
}

fn action_options() -> Vec<SelectOption> {
    ActionCategory::ALL
        .iter()
        .flat_map(|category| {
            category.actions().iter().map(move |action| {
                SelectOption::new(action.id(), action.label())
                    .group(category.title())
                    .icon(action_icon(*action))
            })
        })
        .collect()
}

/// Shared by name refresh and row labels for one snapshot only.
struct AppNames<'a> {
    apps: &'a [crate::volume_sessions::SelectableApp],
    scanned: usize,
    by_key: Option<HashMap<&'a str, &'a str>>,
}

impl<'a> AppNames<'a> {
    fn new(apps: &'a [crate::volume_sessions::SelectableApp]) -> Self {
        Self {
            apps,
            scanned: 0,
            by_key: None,
        }
    }

    fn get(&mut self, target: &str) -> Option<&'a str> {
        // Hashing every path only pays off after several full scans. Count actual
        // comparisons so a few hotkeys or frequent early hits skip the index.
        const MIN_APPS: usize = 64;
        const LINEAR_SCANS: usize = 16;
        if self.apps.len() < MIN_APPS || self.scanned < LINEAR_SCANS * self.apps.len() {
            let mut remaining = self.apps.iter();
            let found = remaining.find(|app| app.key == target);
            self.scanned += self.apps.len() - remaining.len();
            return found.map(|app| app.name.as_str());
        }
        let names = self.by_key.get_or_insert_with(|| {
            let mut names = HashMap::with_capacity(self.apps.len());
            for app in self.apps {
                names.entry(app.key.as_str()).or_insert(app.name.as_str());
            }
            names
        });
        names.get(target).copied()
    }
}

fn target_label(
    action: crate::HotkeyAction,
    target: Option<&str>,
    target_name: Option<&str>,
    target_2: Option<&str>,
    target_2_name: Option<&str>,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &mut AppNames<'_>,
    name_display: &str,
) -> String {
    if action.uses_volume_second_target() {
        let app = app_target_label(target, target_name, audio_apps);
        let value = volume_second_target_value(target_2.unwrap_or_default(), action);
        return format!("{app} · {value}%");
    }

    if action.needs_second_device_target() {
        let first = device_target_label(
            action,
            target,
            target_name,
            devices,
            output_devices,
            audio_apps,
            name_display,
        );
        let second = device_target_label(
            action,
            target_2,
            target_2_name,
            devices,
            output_devices,
            audio_apps,
            name_display,
        );
        return format!("{first} / {second}");
    }

    device_target_label(
        action,
        target,
        target_name,
        devices,
        output_devices,
        audio_apps,
        name_display,
    )
}

#[cfg(test)]
mod app_name_tests {
    use super::{
        AppNames, app_target_label, device_name_for_action, draft_target_name_for, target_label,
        target_name_updates,
    };
    use crate::{HotkeyAction, HotkeyBinding, volume_sessions::SelectableApp};

    fn app(key: &str, name: &str) -> SelectableApp {
        SelectableApp {
            key: key.into(),
            name: name.into(),
            path: None,
            has_audio_session: true,
        }
    }

    #[test]
    fn small_lists_and_early_hits_skip_the_index() {
        let apps: Vec<_> = (0..128).map(|_| app("player", "Player")).collect();
        let mut small = AppNames::new(&apps[..8]);
        let mut large = AppNames::new(&apps);
        for _ in 0..128 {
            assert_eq!(small.get("missing"), None);
            assert_eq!(large.get("player"), Some("Player"));
        }
        assert!(small.by_key.is_none());
        assert!(large.by_key.is_none());
    }

    #[test]
    fn indexed_labels_trim_but_name_updates_match_exact_keys() {
        let mut apps: Vec<_> = (0..128).map(|_| app("other", "Other")).collect();
        apps.push(app("player", "First"));
        apps.push(app("player", "Duplicate"));
        apps.push(app(" player ", "Exact"));
        let mut names = AppNames::new(&apps);
        let binding = HotkeyBinding {
            action: HotkeyAction::SetAppVolume,
            target: Some(" player ".into()),
            target_name: Some("Saved".into()),
            target_2: Some("42".into()),
            ..Default::default()
        };
        for _ in 0..64 {
            assert_eq!(
                target_name_updates(std::slice::from_ref(&binding), &[], &[], &mut names, ""),
                vec![(0, false, "Exact".into())]
            );
        }
        assert!(names.by_key.is_some());
        assert_eq!(
            target_label(
                binding.action,
                binding.target.as_deref(),
                binding.target_name.as_deref(),
                binding.target_2.as_deref(),
                None,
                &[],
                &[],
                &mut names,
                "",
            ),
            "First · 42%"
        );
        assert_eq!(app_target_label(Some("  "), None, &mut names), "Active app");
        assert_eq!(
            app_target_label(Some("absent"), Some("Saved"), &mut names),
            "Saved"
        );
        assert_eq!(
            app_target_label(Some("missing.exe"), Some(" "), &mut names),
            "missing"
        );
    }

    #[test]
    fn pending_audio_apps_preserve_saved_hotkey_name() {
        let action = HotkeyAction::ToggleAppMute;
        let target = "player.exe";
        let saved = "Saved player";
        let mut apps = AppNames::new(&[]);
        assert_eq!(
            app_target_label(Some(target), Some(saved), &mut apps),
            saved
        );
        // Rendering must not write a fallback over the cached name.
        assert_eq!(
            device_name_for_action(action, target, &[], &[], &mut apps, ""),
            None
        );
        assert_eq!(
            draft_target_name_for(
                action,
                target,
                Some(target),
                Some(saved.into()),
                &[],
                &[],
                &[],
                "",
            )
            .as_deref(),
            Some(saved)
        );
        let refreshed = [app(target, "Player")];
        let mut apps = AppNames::new(&refreshed);
        assert_eq!(
            app_target_label(Some(target), Some(saved), &mut apps),
            "Player"
        );
        assert_eq!(
            device_name_for_action(action, target, &[], &[], &mut apps, "").as_deref(),
            Some("Player")
        );
    }
}

fn app_target_label(
    target: Option<&str>,
    saved_name: Option<&str>,
    audio_apps: &mut AppNames<'_>,
) -> String {
    let Some(target) = target.map(str::trim).filter(|t| !t.is_empty()) else {
        return "Active app".to_string();
    };
    audio_apps
        .get(target)
        .or_else(|| saved_name.filter(|name| !name.trim().is_empty()))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            crate::volume_sessions::app_display_name_for_path(std::path::Path::new(target))
        })
}

fn device_target_label(
    action: crate::HotkeyAction,
    target: Option<&str>,
    saved_name: Option<&str>,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &mut AppNames<'_>,
    name_display: &str,
) -> String {
    if action_uses_volume_target(action) {
        let value = volume_target_value(target.unwrap_or_default(), action);
        return format!("{value}%");
    }

    if action.uses_app_target() {
        return app_target_label(target, saved_name, audio_apps);
    }

    if matches!(
        action,
        crate::HotkeyAction::SetDefaultInputDevice | crate::HotkeyAction::ToggleDefaultInputDevice
    ) {
        return target
            .and_then(|target| {
                device_name_for_action(
                    action,
                    target,
                    devices,
                    output_devices,
                    audio_apps,
                    name_display,
                )
            })
            .or_else(|| {
                saved_name
                    .filter(|name| !name.trim().is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "Choose an input device".to_string());
    }

    if matches!(
        action,
        crate::HotkeyAction::SetDefaultOutputDevice
            | crate::HotkeyAction::ToggleDefaultOutputDevice
    ) {
        return target
            .and_then(|target| {
                device_name_for_action(
                    action,
                    target,
                    devices,
                    output_devices,
                    audio_apps,
                    name_display,
                )
            })
            .or_else(|| {
                saved_name
                    .filter(|name| !name.trim().is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "Choose an output device".to_string());
    }

    if matches!(target, Some(crate::HOTKEY_TARGET_ALL_MICROPHONES)) {
        return ALL_MICROPHONES_LABEL.to_string();
    }

    target
        .filter(|target| !target.is_empty())
        .and_then(|target| {
            device_name_for_action(
                action,
                target,
                devices,
                output_devices,
                audio_apps,
                name_display,
            )
        })
        .or_else(|| {
            saved_name
                .filter(|name| !name.trim().is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| DEFAULT_TARGET_LABEL.to_string())
}

fn device_name_for_action(
    action: crate::HotkeyAction,
    target: &str,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &mut AppNames<'_>,
    name_display: &str,
) -> Option<String> {
    if action_uses_volume_target(action) {
        return None;
    }
    if action.uses_app_target() {
        if target.trim().is_empty() {
            return None;
        }
        return audio_apps.get(target).map(str::to_owned);
    }
    if matches!(
        action,
        crate::HotkeyAction::SetDefaultOutputDevice
            | crate::HotkeyAction::ToggleDefaultOutputDevice
    ) {
        return output_devices
            .iter()
            .find(|device| device.id == target)
            .map(|device| device.display_name(name_display));
    }

    devices
        .iter()
        .find(|device| device.id == target)
        .map(|device| device.display_name(name_display))
}

fn target_name_updates(
    hotkeys: &[crate::HotkeyBinding],
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &mut AppNames<'_>,
    name_display: &str,
) -> Vec<(usize, bool, String)> {
    let mut updates = Vec::new();
    let mut first_by_id = None;
    for b in hotkeys {
        for (second, target, saved) in [
            (false, &b.target, &b.target_name),
            (true, &b.target_2, &b.target_2_name),
        ] {
            if second && !b.action.needs_second_device_target() {
                continue;
            }
            let Some(name) = target.as_deref().and_then(|t| {
                device_name_for_action(
                    b.action,
                    t,
                    devices,
                    output_devices,
                    audio_apps,
                    name_display,
                )
            }) else {
                continue;
            };
            if saved.as_ref() == Some(&name) {
                continue;
            }
            // Only index changed frames. As with find(), duplicate IDs update the
            // first binding, in encounter order. update_config clones this list.
            let indices = first_by_id.get_or_insert_with(|| {
                let mut indices = HashMap::with_capacity(hotkeys.len());
                for (i, binding) in hotkeys.iter().enumerate() {
                    indices.entry(binding.id.as_str()).or_insert(i);
                }
                indices
            });
            updates.push((indices[b.id.as_str()], second, name));
        }
    }
    updates
}

fn target_is_valid_for_action(
    action: crate::HotkeyAction,
    target: &str,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
) -> bool {
    match action {
        crate::HotkeyAction::SetDefaultInputDevice
        | crate::HotkeyAction::ToggleDefaultInputDevice => {
            devices.iter().any(|device| device.id == target)
        }
        crate::HotkeyAction::SetDefaultOutputDevice
        | crate::HotkeyAction::ToggleDefaultOutputDevice => {
            output_devices.iter().any(|device| device.id == target)
        }
        _ if action.uses_mic_only_target() => {
            target != crate::HOTKEY_TARGET_ALL_MICROPHONES
                && (target.is_empty() || devices.iter().any(|device| device.id == target))
        }
        _ if action.uses_volume_target() => {
            target.trim().parse::<u8>().is_ok_and(|value| value <= 100)
        }
        _ => true,
    }
}

fn second_target_is_valid_for_action(
    action: crate::HotkeyAction,
    target: &str,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
) -> bool {
    if action.uses_volume_second_target() {
        let min = if action == crate::HotkeyAction::SetAppVolume {
            0
        } else {
            1
        };
        return target
            .trim()
            .parse::<u8>()
            .is_ok_and(|value| (min..=100).contains(&value));
    }
    target_is_valid_for_action(action, target, devices, output_devices)
}

fn default_target_for_action(
    action: crate::HotkeyAction,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    hotkeys: &[crate::HotkeyBinding],
) -> String {
    match action {
        crate::HotkeyAction::SetDefaultInputDevice
        | crate::HotkeyAction::ToggleDefaultInputDevice => devices
            .first()
            .map(|device| device.id.clone())
            .unwrap_or_default(),
        crate::HotkeyAction::SetDefaultOutputDevice
        | crate::HotkeyAction::ToggleDefaultOutputDevice => output_devices
            .first()
            .map(|device| device.id.clone())
            .unwrap_or_default(),
        crate::HotkeyAction::SetVolume => "100".to_string(),
        crate::HotkeyAction::ToggleOutputDuck | crate::HotkeyAction::HoldToDuckOutput => {
            "15".to_string()
        }
        crate::HotkeyAction::IncreaseVolume | crate::HotkeyAction::DecreaseVolume => hotkeys
            .iter()
            .find(|hotkey| {
                matches!(
                    hotkey.action,
                    crate::HotkeyAction::IncreaseVolume | crate::HotkeyAction::DecreaseVolume
                )
            })
            .and_then(|hotkey| hotkey.target.as_deref())
            .map(|target| volume_target_value(target, action).to_string())
            .unwrap_or_else(|| "10".to_string()),
        _ => String::new(),
    }
}

fn action_uses_volume_target(action: crate::HotkeyAction) -> bool {
    action.uses_volume_target()
}

fn volume_target_value(target: &str, action: crate::HotkeyAction) -> u8 {
    target
        .trim()
        .parse::<u8>()
        .unwrap_or_else(|_| match action {
            crate::HotkeyAction::SetVolume => 100,
            crate::HotkeyAction::ToggleOutputDuck | crate::HotkeyAction::HoldToDuckOutput => 15,
            _ => 10,
        })
        .min(100)
}

fn volume_second_target_value(target: &str, action: crate::HotkeyAction) -> u8 {
    let parsed = target.trim().parse::<u8>().unwrap_or_else(|_| {
        if action == crate::HotkeyAction::SetAppVolume {
            100
        } else {
            10
        }
    });
    if action == crate::HotkeyAction::SetAppVolume {
        parsed.min(100)
    } else {
        parsed.clamp(1, 100)
    }
}

fn default_second_target_for_action(
    action: crate::HotkeyAction,
    target_1: &str,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
) -> String {
    match action {
        crate::HotkeyAction::ToggleDefaultInputDevice => devices
            .iter()
            .find(|device| device.id != target_1)
            .or_else(|| devices.first())
            .map(|device| device.id.clone())
            .unwrap_or_default(),
        crate::HotkeyAction::ToggleDefaultOutputDevice => output_devices
            .iter()
            .find(|device| device.id != target_1)
            .or_else(|| output_devices.first())
            .map(|device| device.id.clone())
            .unwrap_or_default(),
        crate::HotkeyAction::SetAppVolume => "100".to_string(),
        crate::HotkeyAction::IncreaseAppVolume | crate::HotkeyAction::DecreaseAppVolume => {
            "10".to_string()
        }
        _ => String::new(),
    }
}

fn default_target_detail(devices: &[crate::MicDevice], name_display: &str) -> String {
    devices
        .iter()
        .find(|device| device.is_default)
        .map(|device| device.display_name(name_display))
        .unwrap_or_else(|| "Use the current Windows default microphone".to_string())
}

fn sync_legacy_shortcut(config: &mut crate::Config) {
    if let Some(shortcut) = config
        .hotkeys
        .iter()
        .find(|binding| {
            binding.gamepad.is_none() && binding.action == crate::HotkeyAction::ToggleMute
        })
        .map(|binding| binding.shortcut.clone())
    {
        config.shortcut = shortcut;
    }
}

fn draft_second_target_for(action: crate::HotkeyAction, target: String) -> Option<String> {
    if action.needs_second_target() && !target.is_empty() {
        Some(target)
    } else {
        None
    }
}

fn draft_target_for(action: crate::HotkeyAction, target: String) -> Option<String> {
    if action.needs_target() && !target.is_empty() {
        Some(target)
    } else {
        None
    }
}

fn draft_target_name_for(
    action: crate::HotkeyAction,
    target: &str,
    previous_target: Option<&str>,
    previous_name: Option<String>,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &[crate::volume_sessions::SelectableApp],
    name_display: &str,
) -> Option<String> {
    if !action.needs_target()
        || action_uses_volume_target(action)
        || target.is_empty()
        || matches!(target, crate::HOTKEY_TARGET_ALL_MICROPHONES)
    {
        return None;
    }

    device_name_for_action(
        action,
        target,
        devices,
        output_devices,
        &mut AppNames::new(audio_apps),
        name_display,
    )
    .or_else(|| {
        (previous_target == Some(target))
            .then_some(previous_name)
            .flatten()
    })
    .or_else(|| {
        action.uses_app_target().then(|| {
            crate::volume_sessions::app_display_name_for_path(std::path::Path::new(target))
        })
    })
}

fn current_modifier_shortcut() -> Option<crate::Shortcut> {
    let ctrl = crate::key_down(crate::VK_CONTROL);
    let alt = crate::key_down(crate::VK_MENU);
    let shift = crate::key_down(crate::VK_SHIFT);
    let win = crate::key_down(crate::VK_LWIN) || crate::key_down(crate::VK_RWIN);
    if ctrl || alt || shift || win {
        Some(crate::Shortcut {
            ctrl,
            alt,
            shift,
            win,
            vk: 0,
            mouse_buttons: Vec::new(),
        })
    } else {
        None
    }
}

fn current_mouse_shortcut() -> Option<crate::Shortcut> {
    let mut mouse_buttons = crate::settings_mouse_held_buttons();
    mouse_buttons.truncate(2);
    if mouse_buttons.is_empty() {
        return None;
    }

    Some(crate::Shortcut {
        ctrl: crate::key_down(crate::VK_CONTROL),
        alt: crate::key_down(crate::VK_MENU),
        shift: crate::key_down(crate::VK_SHIFT),
        win: crate::key_down(crate::VK_LWIN) || crate::key_down(crate::VK_RWIN),
        vk: 0,
        mouse_buttons,
    })
}

fn shortcut_has_modifier(shortcut: &crate::Shortcut) -> bool {
    shortcut.ctrl || shortcut.alt || shortcut.shift || shortcut.win
}

fn key_display(
    app: &SettingsApp,
    id: &str,
    shortcut: Option<&crate::Shortcut>,
    gamepad: Option<&crate::GamepadShortcut>,
    boxed: bool,
    recording: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let p = app.palette;
    let s = &app.sections.hotkeys;
    let mut parts = shortcut.map(|s| s.parts()).unwrap_or_default();
    if recording && gamepad.is_none() {
        if let Some(shortcut) = shortcut {
            let mut ordered = Vec::new();
            for vk in &s.modifier_order {
                let (down, label) = match *vk {
                    crate::VK_CONTROL => (shortcut.ctrl, "Ctrl"),
                    crate::VK_MENU => (shortcut.alt, "Alt"),
                    crate::VK_SHIFT => (shortcut.shift, "Shift"),
                    _ => (shortcut.win, "Win"),
                };
                if down {
                    ordered.push(label.to_string());
                }
            }
            for part in parts {
                if !ordered.contains(&part) {
                    ordered.push(part);
                }
            }
            parts = ordered;
        }
    }
    let mut caps = div().flex().items_center().gap(px(6.)).min_w_0();
    let labels = gamepad.map(|g| g.parts()).unwrap_or(parts);
    for (i, label) in labels.into_iter().enumerate() {
        let cap_id = SharedString::from(format!("hotkey-cap-{id}-{i}-{label}"));
        let rise = if boxed {
            anim::tween_from(
                window,
                cx,
                cap_id,
                0.,
                1.,
                Transition::new(200, Easing::Ease),
            )
        } else {
            1.
        };
        let image = gamepad
            .and_then(|g| g.inputs.get(i))
            .and_then(|input| input.icon_id());
        if let Some(image) = image {
            caps = caps.child(
                div()
                    .relative()
                    .top(px(8. * (1. - rise)))
                    .opacity(rise)
                    .flex_shrink_0()
                    .h(px(26.))
                    .child(
                        img(SharedString::from(format!("gamepad/{image}.png")))
                            .h(px(26.))
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        } else {
            caps = caps.child(
                div()
                    .relative()
                    .top(px(8. * (1. - rise)))
                    .opacity(rise)
                    .flex_shrink_0()
                    .min_w(px(28.))
                    .max_w(px(92.))
                    .h(px(26.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(if recording {
                        p.tint(p.accent, Tint::Strong, p.surface_3)
                    } else {
                        p.surface_3
                    }
                    .hsla())
                    .text_size(px(13.))
                    .font_weight(FontWeight(620.))
                    .text_ellipsis()
                    .shadow(vec![BoxShadow {
                        color: p.shadow_medium.hsla(),
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(label),
            );
        }
    }
    let pending = recording && s.hold.is_some();
    let exiting = boxed
        && s.pending_exit
            .is_some_and(|t| t.elapsed() < Duration::from_millis(200));
    if pending || exiting {
        let t = anim::tween_from(
            window,
            cx,
            SharedString::from(format!("hotkey-pending-{id}")),
            0.,
            if pending { 1. } else { 0. },
            Transition::new(200, Easing::Ease),
        );
        // Text here is the source's pending-input prompt, not a substitute icon.
        caps = caps.child(
            div()
                .relative()
                .top(px(8. * (1. - t)))
                .opacity(t)
                .text_size(px(14.))
                .text_color(p.text.hsla())
                .child("+ ..."),
        );
    }
    div()
        .relative()
        .flex()
        .items_center()
        .min_w_0()
        .w_full()
        .min_h(px(28.))
        .overflow_hidden()
        .when(boxed, |el| {
            el.h(px(38.))
                .p(px(5.))
                .border_1()
                .border_color(
                    if recording {
                        p.focus.opacity(0.5)
                    } else {
                        TRANSPARENT
                    }
                    .hsla(),
                )
                .rounded(px(8.))
                .bg(if recording {
                    p.tint(p.accent, Tint::Selected, p.surface_2)
                } else {
                    p.surface_2
                }
                .hsla())
                .shadow(vec![BoxShadow {
                    color: p.shadow_soft.hsla(),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(2.),
                    spread_radius: px(0.),
                    inset: true,
                }])
        })
        .child(caps)
        .when(recording, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .h(px(2.))
                    .w(relative(s.progress))
                    .bg(p.accent.hsla()),
            )
        })
}

fn open_picker(app: &mut SettingsApp) {
    stop_recording(app);
    app.open_select = None;
    let s = &mut app.sections.hotkeys;
    s.picker = true;
    s.picker_entered = Some(Instant::now());
    s.picker_closing = None;
    s.picker_query.clear();
    s.picker_tab = "all".into();
    s.picker_focus_search = true;
}

fn dismiss_picker(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app.sections.hotkeys.picker_closing.is_none() {
        app.sections.hotkeys.picker_closing = Some(Instant::now());
    }
    cx.notify();
}

fn picker_matches(
    category: ActionCategory,
    action: crate::HotkeyAction,
    tab: &str,
    query: &str,
) -> bool {
    (tab == "all" || tab == category.id())
        && (query.is_empty()
            || [action.label(), category.title(), action_search_keywords(action)]
                .iter()
                .any(|text| text.to_lowercase().contains(query)))
}

fn visible_actions(app: &SettingsApp) -> Vec<crate::HotkeyAction> {
    let s = &app.sections.hotkeys;
    let query = s.picker_query.trim().to_lowercase();
    ActionCategory::ALL
        .iter()
        .flat_map(|category| {
            category
                .actions()
                .iter()
                .copied()
                .filter(|action| picker_matches(*category, *action, &s.picker_tab, &query))
        })
        .collect()
}

/// Shortcut of another hotkey that already runs `action`, for the "In use" hint.
fn shortcut_in_use(
    config: &crate::Config,
    action: crate::HotkeyAction,
    draft_id: &str,
) -> Option<String> {
    config
        .hotkeys
        .iter()
        .filter(|b| b.action == action && b.id != draft_id)
        .map(|b| {
            b.gamepad
                .as_ref()
                .map(|g| g.parts())
                .unwrap_or_else(|| b.shortcut.parts())
                .join(" + ")
        })
        .find(|keys| !keys.is_empty())
}

fn action_picker(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let p = app.palette;
    let s = &app.sections.hotkeys;
    let draft = s.draft.as_ref().unwrap();
    let action = draft.action;
    let draft_id = draft.id.clone();
    let closing = s.picker_closing;
    let t = if let Some(start) = closing {
        1. - Easing::Bezier(0.4, 0., 1., 1.).apply(start.elapsed().as_secs_f32() / 0.18)
    } else {
        Easing::Bezier(0.22, 1., 0.36, 1.)
            .apply(s.picker_entered.unwrap().elapsed().as_secs_f32() / 0.22)
    };
    if t > 0. && t < 1. {
        window.request_animation_frame();
    }
    let tab = s.picker_tab.clone();
    let raw_query = s.picker_query.trim().to_string();
    let query = raw_query.to_lowercase();
    let focus_search = std::mem::take(&mut app.sections.hotkeys.picker_focus_search);

    let back = controls::button(
        "hotkey-picker-back",
        ButtonKind::Icon,
        Some("alt-arrow-left-linear"),
        None,
        false,
        window,
        cx,
        |app, _, _, cx| dismiss_picker(app, cx),
    );
    let header = div()
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(PANEL_PADDING_X))
        .child(back)
        .child(style::h2("Choose action").text_size(px(23.)));

    let input = controls::text_input(
        "hotkey-picker-search",
        app.sections.hotkeys.picker_query.clone(),
        TextInputOptions {
            placeholder: "Search actions, like \u{201c}mute\u{201d} or \u{201c}next\u{201d}".into(),
            caret_color: Some(p.accent.hsla()),
            ..Default::default()
        },
        window,
        cx,
        |app, event, _, cx| match event {
            TextInputEvent::Change(value) => {
                app.sections.hotkeys.picker_query = value.to_string();
                cx.notify();
            }
            TextInputEvent::Enter(_) => {
                if let Some(first) = visible_actions(app).first().copied() {
                    change_action(app, first, cx);
                }
            }
            TextInputEvent::Escape => dismiss_picker(app, cx),
            _ => {}
        },
    );
    if focus_search {
        let input = input.clone();
        cx.defer_in(window, move |_, window, cx| {
            input.update(cx, |input, cx| input.focus_at_end(window, cx));
        });
    }
    let (pointer, hover, _) = controls::hover_tween("hotkey-picker-search-shell", window, cx);
    let focus_input = input.clone();
    let search = controls::track_pointer(
        div()
            .id("hotkey-picker-search-shell")
            .h(px(44.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(12.))
            .cursor_text()
            .bg(lerp(p.surface_2, p.surface_3, hover).hsla())
            .child(
                svg()
                    .path(icon("magnifer-linear"))
                    .size(px(18.))
                    .flex_shrink_0()
                    .text_color(p.muted.hsla()),
            )
            .child(
                controls::text_input_container("hotkey-picker-search-input", &input)
                    .flex_1()
                    .text_size(px(14.))
                    .font_weight(FontWeight(560.)),
            ),
        pointer,
    )
    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
        focus_input.update(cx, |input, cx| input.focus_at_end(window, cx));
    });

    // Content-sized segments: equal widths would clip "Microphone".
    // Same 12px outer radius as the search field; pills stay concentric (12 - 4).
    let mut tabs = div()
        .id("hotkey-picker-tabs")
        .w_full()
        .flex()
        .overflow_x_scroll()
        .gap(px(4.))
        .p(px(4.))
        .rounded(px(12.))
        .bg(p.surface_2.hsla());
    for (value, label, tab_icon) in std::iter::once(("all", "All", "widget-linear")).chain(
        ActionCategory::ALL
            .iter()
            .map(|c| (c.id(), c.tab_label(), c.icon())),
    ) {
        let id = SharedString::from(format!("hotkey-picker-tab-{value}"));
        let active = anim::tween(
            window,
            cx,
            (ElementId::from(id.clone()), "active"),
            (tab.as_ref() == value) as u8 as f32,
            anim::UI,
        );
        let (pointer, hover, _) = controls::hover_tween(id.clone(), window, cx);
        let color = lerp(lerp(p.muted, p.text, 0.5 * hover), p.text, active);
        tabs = tabs.child(
            controls::track_pointer(
                div()
                    .id(id)
                    .tab_index(0)
                    .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
                    .flex_grow(1.)
                    .flex_shrink_0()
                    .h(px(34.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .rounded(px(8.))
                    .text_size(px(12.5))
                    .font_weight(FontWeight(650.))
                    .bg(lerp(TRANSPARENT, p.surface_color[3], active).hsla())
                    .text_color(color.hsla())
                    .shadow(vec![BoxShadow {
                        color: p.shadow_soft.opacity(active).hsla(),
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(2.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(
                        svg()
                            .path(icon(tab_icon))
                            .size(px(15.))
                            .flex_shrink_0()
                            .text_color(color.hsla()),
                    )
                    .child(label),
                pointer,
            )
            .on_click(cx.listener(move |app, _, _, cx| {
                app.sections.hotkeys.picker_tab = value.into();
                cx.notify();
            })),
        );
    }

    // A new tab key restarts the reveal, so switching tabs slides the list in.
    let reveal = anim::tween_from(
        window,
        cx,
        SharedString::from(format!("hotkey-picker-list-{tab}")),
        0.,
        1.,
        Transition::new(220, Easing::Bezier(0.22, 1., 0.36, 1.)),
    );
    let mut column = div()
        .relative()
        .top(px(10. * (1. - reveal)))
        .opacity(reveal)
        .flex()
        .flex_col()
        .gap(px(20.));
    let mut any = false;
    for category in ActionCategory::ALL {
        let actions: Vec<_> = category
            .actions()
            .iter()
            .copied()
            .filter(|a| picker_matches(category, *a, &tab, &query))
            .collect();
        if actions.is_empty() {
            continue;
        }
        any = true;
        let group_any_enabled = actions
            .iter()
            .any(|a| action_enabled(*a, &app.snapshot.config));
        let mut rows = div()
            .flex()
            .flex_col()
            .p(px(4.))
            .rounded(px(14.))
            .bg(p.surface_2.hsla());
        for (i, row_action) in actions.into_iter().enumerate() {
            if i > 0 {
                rows = rows.child(
                    div()
                        .h(px(1.))
                        .ml(px(60.))
                        .mr(px(12.))
                        .bg(p.border.hsla()),
                );
            }
            let enabled = action_enabled(row_action, &app.snapshot.config);
            let in_use = shortcut_in_use(&app.snapshot.config, row_action, &draft_id);
            let selected = row_action == action;
            let id = SharedString::from(format!("hotkey-action-row-{}", row_action.id()));
            let (pointer, hover, _) = controls::hover_tween(id.clone(), window, cx);
            let row = div()
                .id(id)
                .when(enabled, |el| el.tab_index(0)
                    .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla())))
                .flex()
                .items_center()
                .gap(px(14.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(if selected {
                    lerp(
                        p.tint(p.accent, Tint::Selected, TRANSPARENT),
                        p.tint(p.accent, Tint::SelectedHover, TRANSPARENT),
                        hover,
                    )
                } else {
                    lerp(TRANSPARENT, p.surface_3, hover)
                }
                .hsla())
                .when(!enabled, |el| el.opacity(0.55))
                .child(action_icon_badge(row_action, p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(15.))
                        .font_weight(FontWeight(650.))
                        .text_ellipsis()
                        .child(row_action.label()),
                )
                .when(!enabled && group_any_enabled, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(p.surface_3.hsla())
                            .text_size(px(11.))
                            .font_weight(FontWeight(650.))
                            .text_color(p.faint.hsla())
                            .child("Module is off"),
                    )
                })
                .when_some(in_use, |el, keys| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .font_weight(FontWeight(600.))
                            .text_color(p.faint.hsla())
                            .child("In use")
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(p.surface_3.hsla())
                                    .text_color(p.muted.hsla())
                                    .child(keys),
                            ),
                    )
                })
                .when(row_action.is_hold(), |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .bg(p.surface_3.hsla())
                            .text_size(px(11.))
                            .font_weight(FontWeight(700.))
                            .text_color(p.muted.hsla())
                            .child(
                                svg()
                                    .path(icon("hand-shake-linear"))
                                    .size(px(13.))
                                    .text_color(p.muted.hsla()),
                            )
                            .child("Hold"),
                    )
                });
            rows = rows.child(
                controls::track_pointer(row, pointer).on_click(cx.listener(
                    move |app, _, _, cx| change_action(app, row_action, cx),
                )),
            );
        }
        column = column.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        // Rows: 4px card padding + 12px row padding.
                        .pl(px(16.))
                        .child(style::group(category.title(), cx))
                        .when(!group_any_enabled, |el| {
                            el.child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(p.surface_2.hsla())
                                    .text_size(px(11.))
                                    .font_weight(FontWeight(650.))
                                    .text_color(p.faint.hsla())
                                    .child("Module is off"),
                            )
                        }),
                )
                .child(rows),
        );
    }
    if !any {
        column = column.child(
            div()
                .py(px(60.))
                .flex()
                .justify_center()
                .text_size(px(14.))
                .text_color(p.muted.hsla())
                .child(format!("No actions match \u{201c}{raw_query}\u{201d}")),
        );
    }
    let list = div()
        .id("hotkey-action-groups")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(PANEL_PADDING_X))
        .pt(px(4.))
        .pb(px(32.))
        .child(column);

    let content_width = window.viewport_size().width.as_f32() - 2. * DIALOG_MARGIN;
    div()
        .id("hotkey-action-panel")
        .track_focus(app.sections.hotkeys.focus.as_ref().unwrap())
        .absolute()
        .top(px(28. + 14. * (1. - t)))
        .left(px(DIALOG_MARGIN))
        .w(px(content_width))
        .h(window.viewport_size().height - px(56.))
        .overflow_hidden()
        .opacity(t)
        .flex()
        .flex_col()
        .gap(px(18.))
        .pt(px(32.))
        .rounded(px(16.))
        .bg(p.neutral_bg.relative(20., 1.).hsla())
        .shadow(vec![BoxShadow {
            color: p.shadow_medium.hsla(),
            offset: point(px(0.), px(12.)),
            blur_radius: px(54.),
            spread_radius: px(0.),
            inset: false,
        }])
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(header)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .px(px(PANEL_PADDING_X))
                .child(search)
                .child(tabs),
        )
        .child(list)
        .into_any_element()
}

pub(crate) fn modal_host(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> impl IntoElement {
    if let Some(request) = app.hotkey_modal_request.take() {
        open(app, request, window, cx);
        // Debug: `--hotkey-picker` opens straight into the action picker, for screenshots.
        if crate::settings_ui::debug_arg("--hotkey-picker").is_some() {
            open_picker(app);
        }
    }
    let Some(draft) = app.sections.hotkeys.draft.clone() else {
        if app.sections.hotkeys.poll.take().is_some() {
            app.focus_handle.focus(window, cx);
        }
        return div().into_any_element();
    };
    if app.sections.hotkeys.refocus_editor && !app.sections.hotkeys.picker {
        app.sections.hotkeys.refocus_editor = false;
        if let Some(focus) = &app.sections.hotkeys.focus {
            focus.focus(window, cx);
        }
    }
    let p = app.palette;
    let s = &app.sections.hotkeys;
    let editing = s.editing;
    let gamepad = s.gamepad;
    let can_create = if gamepad {
        s.gamepad_draft.is_some()
    } else {
        s.keyboard_draft.is_some()
    };
    let target_missing = draft.action.requires_explicit_target()
        && (draft.target.as_deref().unwrap_or_default().is_empty()
            || (draft.action.needs_second_target()
                && draft.target_2.as_deref().unwrap_or_default().is_empty()));
    let closing = s.closing;
    let elapsed = s.entered.unwrap().elapsed().as_secs_f32();
    let (panel_t, scrim_t) = if let Some(start) = closing {
        let t = start.elapsed().as_secs_f32() / 0.18;
        (
            1. - Easing::Bezier(0.4, 0., 1., 1.).apply(t),
            1. - Easing::Ease.apply(t),
        )
    } else {
        (
            Easing::Bezier(0.22, 1., 0.36, 1.).apply(elapsed / 0.22),
            Easing::Ease.apply(elapsed / 0.16),
        )
    };
    if panel_t > 0. && panel_t < 1. {
        window.request_animation_frame();
    }
    let source = controls::segmented_toggle(
        "hotkey-source",
        if gamepad { "Gamepad" } else { "Keyboard" },
        vec![
            SegmentedToggleOption::new("Keyboard", "Keyboard")
                .icon("keyboard-bold")
                .accent_selected(),
            SegmentedToggleOption::new("Gamepad", "Gamepad")
                .icon("gamepad-bold")
                .accent_selected(),
        ],
        window,
        cx,
        |app, value, _, cx| {
            stop_recording(app);
            app.sections.hotkeys.gamepad = value.as_ref() == "Gamepad";
            app.sections.hotkeys.preview = None;
            app.sections.hotkeys.gamepad_preview = None;
            cx.notify();
        },
    );
    let action_option = action_options()
        .into_iter()
        .find(|o| o.value.as_ref() == draft.action.id())
        .unwrap();
    let (pointer, hover, _) = controls::hover_tween("hotkey-action-trigger", window, cx);
    let trigger = controls::track_pointer(
        div()
            .id("hotkey-action-trigger")
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
            .h(px(48.))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.))
            .pl(px(14.))
            .pr(px(12.))
            .border_1()
            .border_color(TRANSPARENT.hsla())
            .rounded(px(12.))
            .bg(lerp(p.surface_2, p.surface_3, hover).hsla())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when_some(action_option.icon, |el, name| {
                        el.child(
                            svg()
                                .path(icon(&name))
                                .size(px(18.))
                                .text_color(p.accent_text.hsla()),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight(560.))
                            .child(action_option.label),
                    ),
            )
            .child(
                svg()
                    .path(icon("alt-arrow-down-linear"))
                    .size(px(16.))
                    .text_color(p.muted.hsla()),
            ),
        pointer,
    )
    .on_click(cx.listener(|app, _, _, cx| {
        open_picker(app);
        cx.notify();
    }));
    let content_width = window.viewport_size().width.as_f32() - 2. * DIALOG_MARGIN;
    let recorder = record_panes(app, content_width - 2. * PANEL_PADDING_X, window, cx);
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .px(px(PANEL_PADDING_X))
        .pb(px(4.));
    let mut fields = super::form::group().child(
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(style::label("Action"))
            .child(trigger),
    );
    let mut targets = div().flex().flex_col().gap(px(14.));
    if draft.action.needs_target() {
        if action_uses_volume_target(draft.action) {
            let value =
                volume_target_value(draft.target.as_deref().unwrap_or_default(), draft.action);
            let label = match draft.action {
                crate::HotkeyAction::SetVolume => "Volume",
                crate::HotkeyAction::ToggleOutputDuck | crate::HotkeyAction::HoldToDuckOutput => {
                    "Dim to"
                }
                _ => "Amount",
            };
            targets = targets.child(controls::range(
                "hotkey-volume",
                value as f64,
                RangeOptions {
                    min: 0.,
                    max: 100.,
                    step: 1.,
                    label: label.into(),
                    value_label: format!("{value}%").into(),
                    icon: Some("volume-loud-linear".into()),
                },
                window,
                cx,
                |app, value, _, cx| {
                    if let Some(d) = app.sections.hotkeys.draft.as_mut() {
                        d.target = Some((value as u8).to_string());
                    }
                    persist(app, false, cx);
                },
            ));
        } else if draft.action.uses_app_target() {
            let mut options = SelectOptions::new(target_options(
                draft.action,
                app.snapshot.devices.clone(),
                app.snapshot.output_devices.clone(),
                &app.snapshot.audio_apps,
                draft.target.as_deref(),
                draft.target_name.as_deref(),
                &app.snapshot.config.advanced.audio_device_name_display,
            ));
            options.searchable = true;
            options.trigger_height = Some(48.);
            let select = controls::select(
                "hotkey-target",
                draft.target.clone().unwrap_or_default(),
                options,
                app,
                window,
                cx,
                move |app, value, _, cx| {
                    if let Some(d) = app.sections.hotkeys.draft.as_mut() {
                        d.target = draft_target_for(d.action, value.to_string());
                        d.target_name = None;
                    }
                    persist(app, false, cx);
                },
            );
            let browse = controls::button(
                "hotkey-browse-app",
                ButtonKind::Secondary,
                Some("folder-open-linear"),
                Some("Browse .exe".into()),
                false,
                window,
                cx,
                |_, _, _, cx| {
                    cx.spawn(async move |this, cx| {
                        let picked = cx
                            .background_executor()
                            .spawn(async move {
                                rfd::FileDialog::new()
                                    .set_title("Choose application")
                                    .add_filter("Applications", &["exe"])
                                    .pick_file()
                            })
                            .await;
                        if let Some(path) = picked {
                            let key = path.to_string_lossy().to_lowercase();
                            let name = crate::volume_sessions::app_display_name_for_path(&path);
                            let _ = this.update(cx, |app, cx| {
                                if let Some(d) = app.sections.hotkeys.draft.as_mut() {
                                    d.target = Some(key);
                                    d.target_name = Some(name);
                                }
                                persist(app, false, cx);
                            });
                        }
                    })
                    .detach();
                },
            )
            .h(px(48.));
            targets = targets.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(style::label("Application"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(div().flex_1().min_w_0().child(select))
                            .child(browse),
                    ),
            );
            if draft.action.uses_volume_second_target() {
                let value = volume_second_target_value(
                    draft.target_2.as_deref().unwrap_or_default(),
                    draft.action,
                );
                let is_set = draft.action == crate::HotkeyAction::SetAppVolume;
                targets = targets.child(controls::range(
                    "hotkey-app-volume",
                    value as f64,
                    RangeOptions {
                        min: if is_set { 0. } else { 1. },
                        max: 100.,
                        step: 1.,
                        label: if is_set { "Volume" } else { "Amount" }.into(),
                        value_label: format!("{value}%").into(),
                        icon: Some("volume-loud-linear".into()),
                    },
                    window,
                    cx,
                    |app, value, _, cx| {
                        if let Some(d) = app.sections.hotkeys.draft.as_mut() {
                            d.target_2 = Some((value as u8).to_string());
                        }
                        persist(app, false, cx);
                    },
                ));
            }
        } else {
            for second in [false, true] {
                if second && !draft.action.needs_second_device_target() {
                    continue;
                }
                let target = if second {
                    &draft.target_2
                } else {
                    &draft.target
                };
                let mut options = SelectOptions::new(target_options(
                    draft.action,
                    app.snapshot.devices.clone(),
                    app.snapshot.output_choices(),
                    &app.snapshot.audio_apps,
                    target.as_deref(),
                    if second {
                        draft.target_2_name.as_deref()
                    } else {
                        draft.target_name.as_deref()
                    },
                    &app.snapshot.config.advanced.audio_device_name_display,
                ));
                options.trigger_height = Some(48.);
                let select = controls::select(
                    if second {
                        "hotkey-target-2"
                    } else {
                        "hotkey-target"
                    },
                    target.clone().unwrap_or_default(),
                    options,
                    app,
                    window,
                    cx,
                    move |app, value, _, cx| {
                        if let Some(d) = app.sections.hotkeys.draft.as_mut() {
                            if second {
                                d.target_2 = draft_second_target_for(d.action, value.to_string());
                            } else {
                                d.target = draft_target_for(d.action, value.to_string());
                            }
                        }
                        persist(app, false, cx);
                    },
                );
                targets = targets.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(style::label(if second {
                            "Target 2"
                        } else if draft.action.needs_second_device_target() {
                            "Target 1"
                        } else {
                            "Target"
                        }))
                        .child(select),
                );
            }
        }
    }
    fields = fields.child(super::form::collapse_in_gap(
        "hotkey-targets",
        draft.action.needs_target(),
        14.,
        targets,
        window,
        cx,
    ));
    body = body.child(fields);
    let ignore = controls::checkbox(
        "hotkey-ignore",
        draft.ignore_modifiers,
        false,
        "Ignore modifiers",
        window,
        cx,
        |app, checked, _, cx| {
            if let Some(d) = app.sections.hotkeys.draft.as_mut() {
                d.ignore_modifiers = checked;
            }
            persist(app, false, cx);
        },
    );
    let shortcut = super::form::group()
        .child(style::label(if gamepad { "Gamepad input" } else { "Shortcut" }))
        .child(recorder.mt(px(10.)))
        .child(super::form::collapse_in_gap(
            "hotkey-modifiers",
            !gamepad,
            12.,
            div().child(ignore),
            window,
            cx,
        ));
    body = body.child(source).child(shortcut);
    let mut actions = div()
        .flex()
        .flex_shrink_0()
        .justify_end()
        .gap(px(14.))
        .px(px(PANEL_PADDING_X))
        .pb(px(32.));
    if editing {
        actions = actions
            .child(controls::button(
                "hotkey-cancel",
                ButtonKind::Secondary,
                None,
                Some("Cancel".into()),
                false,
                window,
                cx,
                |app, _, _, cx| close(app, cx),
            ))
            .child(controls::button(
                "hotkey-done",
                ButtonKind::Primary,
                None,
                Some("Done".into()),
                false,
                window,
                cx,
                |app, _, _, cx| close(app, cx),
            ));
    } else {
        actions = actions.child(controls::button(
            "hotkey-create",
            ButtonKind::Primary,
            Some("plus-linear"),
            Some("Add hotkey".into()),
            !can_create || target_missing || closing.is_some(),
            window,
            cx,
            |app, _, _, cx| {
                persist(app, true, cx);
                close(app, cx);
            },
        ));
    }
    let close_button = controls::button(
        "hotkey-close",
        ButtonKind::Icon,
        Some("codicon_close"),
        None,
        false,
        window,
        cx,
        |app, _, _, cx| close(app, cx),
    );
    let panel = div()
        .id("hotkey-editor-panel")
        .when(!app.sections.hotkeys.picker, |panel| {
            panel.track_focus(app.sections.hotkeys.focus.as_ref().unwrap())
        })
        .absolute()
        .top(px(28. + 14. * (1. - panel_t)))
        .left(px(DIALOG_MARGIN))
        .w(px(content_width))
        .h(window.viewport_size().height - px(56.))
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(24.))
        .pt(px(32.))
        .rounded(px(16.))
        .bg(p.neutral_bg.relative(20., 1.).hsla())
        .opacity(panel_t)
        .shadow(vec![BoxShadow {
            color: p.shadow_medium.hsla(),
            offset: point(px(0.), px(12.)),
            blur_radius: px(44.),
            spread_radius: px(0.),
            inset: false,
        }])
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .px(px(PANEL_PADDING_X))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            style::h2(if editing { "Edit hotkey" } else { "Add hotkey" })
                                .text_size(px(23.)),
                        )
                        .child(div().text_size(px(13.)).text_color(p.muted.hsla()).child(
                            if editing {
                                "Changes apply as soon as you make them."
                            } else {
                                "Choose the action, then record the shortcut."
                            },
                        )),
                )
                .child(close_button),
        )
        .child(
            div()
                .id("hotkey-panel-scroll")
                .min_h_0()
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .child(body),
        )
        .child(actions);
    let viewport = window.viewport_size();
    let mut overlay = div()
        .id("hotkey-panel-backdrop")
        .occlude()
        .relative()
        .w(viewport.width)
        .h(viewport.height)
        .bg(p.scrim.opacity(scrim_t).hsla())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|app, _, _, cx| {
            if app.sections.hotkeys.picker {
                dismiss_picker(app, cx);
            } else {
                close(app, cx);
            }
        }))
        .on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "tab" {
                // Raw input owns Tab while recording. Otherwise keep keyboard
                // navigation inside the currently visible layer.
                if !app.sections.hotkeys.recording {
                    let scope = app.sections.hotkeys.focus.as_ref().unwrap();
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    if !scope.contains_focused(window, cx) {
                        scope.focus(window, cx);
                        window.focus_next(cx);
                    }
                }
                window.prevent_default();
                cx.stop_propagation();
            } else if event.keystroke.key == "escape" && !app.sections.hotkeys.recording {
                if app.sections.hotkeys.picker {
                    dismiss_picker(app, cx);
                } else {
                    close(app, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(panel);
    if app.sections.hotkeys.picker {
        overlay = overlay.child(action_picker(app, window, cx));
    }
    deferred(anchored().position(point(px(0.), px(0.))).child(overlay))
        .with_priority(10)
        .into_any_element()
}

/// The CSS track is 200% wide and translates by one pane; both sides stay mounted.
fn record_panes(
    app: &mut SettingsApp,
    pane_width: f32,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let active_gamepad = app.sections.hotkeys.gamepad;
    let slide = anim::tween(
        window,
        cx,
        "hotkey-record-source",
        active_gamepad as u8 as f32,
        Transition::new(240, Easing::Bezier(0.22, 1., 0.36, 1.)),
    );
    let height = anim::tween(
        window,
        cx,
        "hotkey-record-height",
        if active_gamepad { 75.2 } else { 59.6 },
        Transition::new(220, Easing::Bezier(0.22, 1., 0.36, 1.)),
    );
    let mut track = div()
        .relative()
        .left(px(-pane_width * slide))
        .w(px(2. * pane_width))
        .flex();
    for gamepad in [false, true] {
        let s = &app.sections.hotkeys;
        let recording = s.recording && gamepad == active_gamepad;
        let keyboard = if recording {
            s.preview.as_ref()
        } else {
            s.keyboard_draft.as_ref()
        }
        .cloned();
        let controller = if recording {
            s.gamepad_preview.as_ref()
        } else {
            s.gamepad_draft.as_ref()
        }
        .cloned();
        let id = if gamepad {
            "editor-gamepad"
        } else {
            "editor-keyboard"
        };
        let display = key_display(
            app,
            id,
            if gamepad { None } else { keyboard.as_ref() },
            if gamepad { controller.as_ref() } else { None },
            true,
            recording,
            window,
            cx,
        );
        let record = controls::button(
            SharedString::from(format!("hotkey-record-{id}")),
            ButtonKind::Secondary,
            Some("record-circle-linear"),
            Some(if recording { "Cancel" } else { "Record" }.into()),
            s.closing.is_some() || gamepad != active_gamepad,
            window,
            cx,
            move |app, _, window, cx| {
                app.sections.hotkeys.gamepad = gamepad;
                begin_recording(app, window, cx);
            },
        );
        let opacity = anim::tween(
            window,
            cx,
            SharedString::from(format!("hotkey-record-opacity-{id}")),
            (gamepad == active_gamepad) as u8 as f32,
            Transition::new(180, Easing::Ease),
        );
        let offset = if gamepad {
            10. * (1. - slide)
        } else {
            -10. * slide
        };
        track = track.child(div().relative().left(px(offset)).w(px(pane_width)).flex_shrink_0().opacity(opacity).flex().flex_col().gap(px(6.))
            .child(div().flex().gap(px(10.)).items_center().child(div().flex_1().min_w_0().child(display)).child(record))
            .child(div().text_size(px(12.)).line_height(relative(1.3)).text_color(app.palette.muted.hsla())
                .child(if gamepad { "Hold one control to bind it, or press a second while the first is still held" } else { "Hold to bind only modifier keys" })));
    }
    div().h(px(height)).w_full().overflow_hidden().child(track)
}

#[cfg(test)]
mod tests {
    use super::{AppNames, target_name_updates};
    use crate::{AUDIO_DEVICE_NAME_SYSTEM, HotkeyAction, HotkeyBinding, MicDevice};

    fn mic(id: &str) -> MicDevice {
        MicDevice {
            id: id.into(),
            name: format!("Mic {id}"),
            system_name: format!("USB {id}"),
            is_default: false,
        }
    }

    fn toggle(id: &str, first: &str, second: &str) -> HotkeyBinding {
        HotkeyBinding {
            id: id.into(),
            action: HotkeyAction::ToggleDefaultInputDevice,
            target: Some(first.into()),
            target_2: Some(second.into()),
            ..Default::default()
        }
    }

    #[test]
    fn duplicate_ids_update_first_binding_in_encounter_order() {
        let bindings = [
            toggle("shared", "a", "b"),
            toggle("other", "b", "a"),
            toggle("shared", "b", "a"),
        ];
        assert_eq!(
            target_name_updates(
                &bindings,
                &[mic("a"), mic("b")],
                &[],
                &mut AppNames::new(&[]),
                AUDIO_DEVICE_NAME_SYSTEM,
            ),
            vec![
                (0, false, "USB a".into()),
                (0, true, "USB b".into()),
                (1, false, "USB b".into()),
                (1, true, "USB a".into()),
                (0, false, "USB b".into()),
                (0, true, "USB a".into()),
            ]
        );
    }

    #[test]
    fn stale_duplicate_updates_even_an_unchanged_first_binding() {
        let mut first = toggle("shared", "a", "b");
        first.target_name = Some("USB a".into());
        first.target_2_name = Some("Saved offline name".into());
        let bindings = [first, toggle("shared", "a", "b")];
        assert_eq!(
            target_name_updates(
                &bindings,
                &[mic("a")],
                &[],
                &mut AppNames::new(&[]),
                AUDIO_DEVICE_NAME_SYSTEM,
            ),
            vec![(0, false, "USB a".into())]
        );
    }

    #[test]
    fn only_stale_connected_device_names_are_updated() {
        let mut b = toggle("switch", "a", "b");
        b.target_name = Some("Mic a".into());
        b.target_2_name = Some("Mic b".into());
        let updates = |binding: &HotkeyBinding| {
            target_name_updates(
                std::slice::from_ref(binding),
                &[mic("b")],
                &[],
                &mut AppNames::new(&[]),
                AUDIO_DEVICE_NAME_SYSTEM,
            )
        };
        assert_eq!(updates(&b), vec![(0, true, "USB b".into())]);
        b.target_2_name = Some("USB b".into());
        assert!(updates(&b).is_empty());
        b.action = HotkeyAction::SetDefaultInputDevice;
        b.target_2_name = None;
        assert!(updates(&b).is_empty());
    }
}
