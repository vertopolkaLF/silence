//! Overlay settings, ported from the Dioxus section and overlay.css.
use super::form::{
    self, SECTION_GAP, TILE_GAP, card_field, collapse_in_gap, field, percent_slider,
};
use crate::settings_ui::{
    SettingsApp,
    anim::{self, Easing, Transition},
    assets::icon,
    color::{TRANSPARENT, lerp},
    controls::{
        self, ButtonKind, RangeOptions, SelectOption, SelectOptions,
        TextInputEvent, TextInputOptions,
    },
    modules::{self, ModuleId},
    style,
    theme::Tint,
};
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

const TAB_SLIDE_DURATION: Duration = Duration::from_millis(210);
const SLIDE_EASE: Easing = Easing::Bezier(0.22, 1., 0.36, 1.);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OverlaySubTab {
    #[default]
    Microphone,
    Volume,
    NowPlaying,
}

impl OverlaySubTab {
    fn section_id(self) -> &'static str {
        match self {
            Self::Microphone => "overlay-mic",
            Self::Volume => "overlay-volume",
            Self::NowPlaying => "overlay-music",
        }
    }

    fn from_section_id(id: &str) -> Self {
        match id {
            "overlay-volume" => Self::Volume,
            "overlay-music" => Self::NowPlaying,
            _ => Self::Microphone,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Microphone => "Microphone overlay",
            Self::Volume => "Volume overlay",
            Self::NowPlaying => "Now playing",
        }
    }

    fn order(self) -> usize {
        match self {
            Self::Microphone => 0,
            Self::Volume => 1,
            Self::NowPlaying => 2,
        }
    }

    fn module(self) -> ModuleId {
        match self {
            Self::Microphone => ModuleId::Microphone,
            Self::Volume | Self::NowPlaying => ModuleId::Volume,
        }
    }
}

struct TabSlide {
    from: OverlaySubTab,
    to: OverlaySubTab,
    started_at: Instant,
}

#[derive(Default)]
pub(crate) struct State {
    active_tab: OverlaySubTab,
    tab_slide: Option<TabSlide>,
    positioning: bool,
    icons_expanded: bool,
    editor: Option<OverlayActionSlot>,
    editor_closing: Option<Instant>,
    picker: bool,
    picker_closing: Option<Instant>,
    focus_pending: bool,
}

impl State {
    pub(crate) fn active_section_id(&self) -> &'static str {
        self.active_tab.section_id()
    }

    pub(crate) fn is_editor_open(&self) -> bool {
        self.editor.is_some()
    }
}

/// Switches the active overlay sub-page from the sidebar outline.
pub(crate) fn select_section(app: &mut SettingsApp, id: &'static str) {
    let next = OverlaySubTab::from_section_id(id);
    let prev = app.sections.overlay.active_tab;
    app.nav.active_section = next.section_id();
    if prev != next {
        app.sections.overlay.active_tab = next;
        app.sections.overlay.tab_slide = Some(TabSlide {
            from: prev,
            to: next,
            started_at: Instant::now(),
        });
        app.sections.overlay.editor = None;
        app.sections.overlay.editor_closing = None;
        app.sections.overlay.picker = false;
        app.sections.overlay.picker_closing = None;
        app.open_select = None;
        app.sections.themes.close();
        app.nav.smooth_scroll = None;
        app.nav.scroll.set_offset(point(px(0.), px(0.)));
    }
}

fn slider(
    id: &'static str,
    label: &'static str,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    suffix: &str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    change: impl Fn(&mut crate::OverlayConfig, f64) + 'static,
) -> AnyElement {
    let value = value.clamp(min, max);
    let text = if step < 1. {
        format!("{value:.1}{suffix}")
    } else {
        format!("{value:.0}{suffix}")
    };
    // The action editor is a side panel: it keeps the wide bar. Pages get
    // the card row.
    let panel = matches!(id, "overlay-action-volume" | "overlay-action-app-volume");
    let options = RangeOptions {
        min,
        max,
        step,
        label: label.into(),
        value_label: text.into(),
        icon: panel.then(|| "volume-loud-linear".into()),
    };
    let on_change =
        move |app: &mut SettingsApp, value: f64, _: &mut Window, cx: &mut Context<SettingsApp>| {
            app.update_config(cx, |c| change(&mut c.overlay, value))
        };
    if panel {
        controls::range(id, value, options, window, cx, on_change).into_any_element()
    } else {
        controls::range_row(id, value, options, window, cx, on_change).into_any_element()
    }
}
fn choose(
    id: &'static str,
    label: &'static str,
    value: String,
    options: SelectOptions,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    change: impl Fn(&mut crate::OverlayConfig, String) + 'static,
) -> Stateful<Div> {
    controls::select(
        id,
        value,
        options.row(label),
        app,
        window,
        cx,
        move |app, value, _, cx| {
            app.update_config(cx, |c| change(&mut c.overlay, value.to_string()))
        },
    )
}
fn options(values: &[(&str, &str, &str)]) -> SelectOptions {
    SelectOptions::new(
        values
            .iter()
            .map(|(v, l, i)| SelectOption::new(v.to_string(), l.to_string()).icon(i.to_string()))
            .collect(),
    )
}

/// Monitor options shared with the volume OSD. The OSD prepends "under cursor".
pub(crate) fn display_options(displays: &[crate::OverlayDisplay]) -> Vec<SelectOption> {
    displays
        .iter()
        .map(|display| {
            SelectOption::new(display.id.clone(), display.label.clone())
                .detail(display.detail.clone())
                .icon("monitor-linear")
        })
        .collect()
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let active_tab = app.sections.overlay.active_tab;

    let tab_anim = if let Some(ts) = app.sections.overlay.tab_slide.as_ref() {
        let raw = (ts.started_at.elapsed().as_secs_f32() / TAB_SLIDE_DURATION.as_secs_f32())
            .clamp(0., 1.);
        if raw < 1. {
            window.request_animation_frame();
            Some((ts.from, ts.to, SLIDE_EASE.apply(raw)))
        } else {
            app.sections.overlay.tab_slide = None;
            None
        }
    } else {
        None
    };

    let off_banner = modules::off_banner(app, active_tab.module(), window, cx);
    let incoming = render_tab(active_tab, app, window, cx);

    let body: AnyElement = if let Some((from_tab, to_tab, eased)) = tab_anim
        && from_tab != to_tab
    {
        let outgoing = render_tab(from_tab, app, window, cx);
        let dir = if to_tab.order() > from_tab.order() {
            1.
        } else {
            -1.
        };
        div()
            .relative()
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(-28. * dir * eased))
                    .w_full()
                    .opacity(1. - eased)
                    .child(outgoing),
            )
            .child(
                div()
                    .relative()
                    .left(px(28. * dir * (1. - eased)))
                    .opacity(eased)
                    .child(incoming),
            )
            .into_any_element()
    } else {
        div()
            .relative()
            .w_full()
            .flex_shrink_0()
            .child(incoming)
            .into_any_element()
    };

    vec![
        div()
            .flex()
            .flex_col()
            .max_w(px(720.))
            .w_full()
            .flex_shrink_0()
            .child(form::page_title(active_tab.title(), None))
            .children(off_banner)
            .child(body)
            .into_any_element(),
    ]
}

fn render_tab(
    tab: OverlaySubTab,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let blocks = match tab {
        OverlaySubTab::Microphone => render_microphone(app, window, cx),
        OverlaySubTab::Volume => super::volume::osd::render(app, window, cx),
        OverlaySubTab::NowPlaying => super::volume::music::render(app, window, cx),
    };
    div()
        .flex()
        .flex_col()
        .w_full()
        .flex_shrink_0()
        .children(blocks)
        .into_any_element()
}

fn render_microphone(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let o = app.snapshot.config.overlay.clone();
    let p = app.palette;
    let supports_dot = o.theme == crate::gpui_overlay::theme::DEFAULT_THEME;
    let has_icon = matches!(o.variant.as_str(), "MicIcon" | "IconText")
        || (!supports_dot && o.variant == "Dot");
    let has_text =
        matches!(o.variant.as_str(), "IconText" | "Text") || (!supports_dot && o.variant == "Dot");
    let enable = controls::toggle("overlay-enable", o.enabled, window, cx, |app, v, _, cx| {
        app.update_config(cx, |c| c.overlay.enabled = v)
    });
    let duration = slider(
        "overlay-duration",
        "Duration",
        o.duration_secs,
        0.5,
        10.,
        0.5,
        "s",
        window,
        cx,
        |o, v| o.duration_secs = v,
    );
    let displays = SelectOptions::new(display_options(&app.snapshot.overlay_displays));
    let positioning = controls::toggle(
        "overlay-positioning",
        app.sections.overlay.positioning,
        window,
        cx,
        |app, v, _, cx| {
            app.sections.overlay.positioning = v;
            if let Some(next) = crate::set_overlay_positioning(v) {
                app.update_config(cx, |c| c.overlay = next);
            }
            cx.notify();
        },
    );
    let dim = form::governed_opacity("overlay-governed", o.enabled, window, cx);
    let fade_on_hover = controls::toggle(
        "overlay-fade-on-hover",
        o.fade_on_hover,
        window,
        cx,
        |app, v, _, cx| app.update_config(cx, |c| c.overlay.fade_on_hover = v),
    );
    let visibility = choose(
        "overlay-visibility",
        "Visibility",
        o.visibility.clone(),
        options(&[
            ("Always", "Always visible", "widget-linear"),
            ("WhenMuted", "Visible when muted", "mic-off"),
            ("WhenUnmuted", "Visible when unmuted", "mic"),
            ("WhenMicInUse", "Visible while mic is used", "record-bold"),
            ("AfterToggle", "Show after toggle", "clock-circle-linear"),
        ]),
        app,
        window,
        cx,
        |o, v| o.visibility = v,
    );
    let display = choose(
        "overlay-display",
        "Display",
        o.display.clone(),
        displays,
        app,
        window,
        cx,
        |o, v| o.display = v,
    );
    let position_x = percent_slider(
        "overlay-x",
        "Horizontal position",
        o.position_x,
        "%",
        window,
        cx,
        |app, value, _, cx| {
            app.update_config(cx, |config| config.overlay.position_x = value);
        },
    );
    let position_y = percent_slider(
        "overlay-y",
        "Vertical position",
        o.position_y,
        "%",
        window,
        cx,
        |app, value, _, cx| {
            app.update_config(cx, |config| config.overlay.position_y = value);
        },
    );
    let overview = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .max_w(px(720.))
        .child(
            form::master_switch(
                "overlay-master",
                "microphone-3-bold",
                "Show microphone overlay",
                o.enabled,
                enable,
                window,
                cx,
            )
            .mb(px(14.)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(SECTION_GAP))
                .opacity(dim)
                .child(super::themes::display_preview(
                    app, super::themes::Target::Microphone, window, cx,
                ))
                .child(
                    form::block()
                        .child(form::section_heading("Position", cx))
                        .child(
                            form::card(cx)
                                .row(display)
                                .row(position_x)
                                .row(position_y)
                                .row(form::setting_row(
                                    "Move overlay",
                                    Some("Drag the overlay into place, then turn this off."),
                                    positioning,
                                    window,
                                    cx,
                                )),
                        ),
                )
                .child(
                    form::block()
                        .child(form::section_heading("When to show", cx))
                        .child(
                            form::card(cx)
                                .row(visibility)
                                .reveal(
                                    "overlay-duration-collapse",
                                    o.visibility == "AfterToggle",
                                    duration,
                                    window,
                                    cx,
                                )
                                .row(form::setting_row(
                                    "Fade out on hover",
                                    Some("Turns see-through while the pointer is over it. Not in Button mode."),
                                    fade_on_hover,
                                    window,
                                    cx,
                                )),
                        ),
                ),
        );
    let mut variants = div().w_full().flex().gap(px(8.));
    for (value, label) in [
        ("MicIcon", "Icon"),
        ("IconText", "Icon + Text"),
        ("Text", "Text"),
        ("Dot", "Dot"),
    ] {
        if value == "Dot" && !supports_dot {
            continue;
        }
        // A miniature overlay: a dark chip showing the live state with the
        // user's own unmuted label, so it reads as a picture, not as text.
        let sample: SharedString = if o.unmuted_label.trim().is_empty() {
            "On".into()
        } else {
            o.unmuted_label.clone().into()
        };
        let mic = || {
            svg()
                .path(icon("microphone-3-linear"))
                .size(px(16.))
                .flex_shrink_0()
                .text_color(p.success.hsla())
        };
        let text = |label: SharedString| {
            div()
                .min_w_0()
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight(700.))
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(p.success.hsla())
                .child(label)
        };
        let chip = div()
            .max_w_full()
            .min_w_0()
            .h(px(28.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(px(8.))
            .bg(p.neutral_bg.hsla());
        let preview = match value {
            "MicIcon" => chip.child(mic()).into_any_element(),
            "IconText" => chip
                .child(mic())
                .child(text(sample.clone()))
                .into_any_element(),
            "Text" => chip.child(text(sample.clone())).into_any_element(),
            _ => chip
                .child(div().size(px(10.)).rounded_full().bg(p.success.hsla()))
                .into_any_element(),
        };
        variants = variants.child(form::choice_card(
            format!("overlay-variant-{value}").into(),
            label,
            o.variant == value || (value == "IconText" && !supports_dot && o.variant == "Dot"),
            preview,
            window,
            cx,
            move |app, cx| app.update_config(cx, |c| c.overlay.variant = value.to_string()),
        ));
    }
    let mut labels = div().flex().flex_wrap().gap(px(14.));
    for (muted, label, value) in [
        (true, "Muted label", o.muted_label.clone()),
        (false, "Unmuted label", o.unmuted_label.clone()),
    ] {
        let id = if muted {
            "overlay-muted-label"
        } else {
            "overlay-unmuted-label"
        };
        let input = controls::text_input(
            id,
            value,
            TextInputOptions::default(),
            window,
            cx,
            move |app, e, _, cx| {
                if let TextInputEvent::Change(v) = e {
                    app.update_config(cx, |c| {
                        if muted {
                            c.overlay.muted_label = v.to_string()
                        } else {
                            c.overlay.unmuted_label = v.to_string()
                        }
                    });
                }
            },
        );
        let (pointer, hover, _) = controls::hover_tween(format!("{id}-shell"), window, cx);
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let focus = anim::tween(
            window,
            cx,
            (ElementId::from(id), "input-focus"),
            focused as u8 as f32,
            anim::UI,
        );
        let shell =
            controls::text_input_container(SharedString::from(format!("{id}-shell")), &input)
                .h(px(44.))
                .px(px(14.))
                .rounded(px(12.))
                .border_1()
                .border_color(lerp(TRANSPARENT, p.focus, focus).hsla())
                .shadow(vec![controls::focus_halo(p, focus)])
                .bg(lerp(p.surface_3, p.surface_hover, hover).hsla())
                // The input sits in a `<label>` (global.css: 14px / 600).
                .text_size(px(14.))
                .font_weight(FontWeight(600.))
                .text_color(p.text.hsla());
        labels = labels.child(
            div()
                .flex_basis(px(220.))
                .flex_grow(1.)
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                // `.overlay-text-field { color: var(--muted) }`.
                .child(style::label(label).text_color(p.muted.hsla()))
                .child(controls::track_pointer(shell, pointer)),
        );
    }
    let icons = form::mic_icon_picker(
        "overlay-icon",
        "overlay-icon-rest",
        &o.icon_pair,
        app.snapshot.muted.unwrap_or(true),
        app.sections.overlay.icons_expanded,
        window,
        cx,
        |app, id, cx| app.update_config(cx, |c| c.overlay.icon_pair = id.to_string()),
        |app, cx| {
            app.sections.overlay.icons_expanded = !app.sections.overlay.icons_expanded;
            cx.notify();
        },
    );
    let radius = slider(
        "overlay-radius",
        "Border radius",
        crate::gpui_overlay::theme::corner_radius(&o) as f64,
        0.,
        32.,
        1.,
        "px",
        window,
        cx,
        |o, v| {
            o.corner_radii.insert(o.theme.clone(), v as u8);
        },
    );
    let appearance = form::block()
        .mt(px(SECTION_GAP))
        .opacity(dim)
        .child(form::section_heading("Appearance", cx))
        .child(
            form::card(cx)
                .row(card_field("Overlay style", variants))
                .reveal(
                    "overlay-labels",
                    has_text,
                    form::row_box().child(labels),
                    window,
                    cx,
                )
                .reveal(
                    "overlay-icons",
                    has_icon,
                    form::row_box().child(icons),
                    window,
                    cx,
                )
                .reveal(
                    "overlay-radius-collapse",
                    crate::gpui_overlay::theme::supports_corner_radius(&o.theme),
                    radius,
                    window,
                    cx,
                )
                .row(slider(
                    "overlay-scale",
                    "Size scale",
                    o.scale as f64,
                    10.,
                    400.,
                    5.,
                    "%",
                    window,
                    cx,
                    |o, v| o.scale = v as u32,
                )),
        );
    let behaviour = behaviour(app, window, cx);
    vec![
        overview.into_any_element(),
        appearance.into_any_element(),
        behaviour.into_any_element(),
    ]
}

// Binding semantics mirror the original Overlay action editor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OverlayActionSlot {
    SingleClick,
    DoubleClick,
    MiddleClick,
    RightClick,
    WheelUp,
    WheelDown,
}

impl OverlayActionSlot {
    fn id(self) -> &'static str {
        match self {
            Self::SingleClick => "single-click",
            Self::DoubleClick => "double-click",
            Self::MiddleClick => "middle-click",
            Self::RightClick => "right-click",
            Self::WheelUp => "wheel-up",
            Self::WheelDown => "wheel-down",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::SingleClick => "Single click",
            Self::DoubleClick => "Double click",
            Self::MiddleClick => "Middle click",
            Self::RightClick => "Right click",
            Self::WheelUp => "Mouse wheel up",
            Self::WheelDown => "Mouse wheel down",
        }
    }
}

#[derive(Clone, PartialEq)]
struct OverlayActionEntry {
    slot: OverlayActionSlot,
    binding: crate::OverlayActionBinding,
}

const OVERLAY_ACTION_SLOTS: &[OverlayActionSlot] = &[
    OverlayActionSlot::SingleClick,
    OverlayActionSlot::DoubleClick,
    OverlayActionSlot::MiddleClick,
    OverlayActionSlot::RightClick,
    OverlayActionSlot::WheelUp,
    OverlayActionSlot::WheelDown,
];

fn overlay_action_entries(overlay: &crate::OverlayConfig) -> Vec<OverlayActionEntry> {
    OVERLAY_ACTION_SLOTS
        .iter()
        .copied()
        .filter_map(|slot| {
            let binding = overlay_slot_binding(overlay, slot);
            binding.action.map(|_| OverlayActionEntry { slot, binding })
        })
        .collect()
}

fn first_empty_overlay_action_slot(overlay: &crate::OverlayConfig) -> OverlayActionSlot {
    OVERLAY_ACTION_SLOTS
        .iter()
        .copied()
        .find(|slot| overlay_slot_binding(overlay, *slot).action.is_none())
        .unwrap_or(OverlayActionSlot::SingleClick)
}

fn overlay_slot_binding(
    overlay: &crate::OverlayConfig,
    slot: OverlayActionSlot,
) -> crate::OverlayActionBinding {
    match slot {
        OverlayActionSlot::SingleClick => overlay.single_click.clone(),
        OverlayActionSlot::DoubleClick => overlay.double_click.clone(),
        OverlayActionSlot::MiddleClick => overlay.middle_click.clone(),
        OverlayActionSlot::RightClick => overlay.right_click.clone(),
        OverlayActionSlot::WheelUp => overlay.wheel_up.clone(),
        OverlayActionSlot::WheelDown => overlay.wheel_down.clone(),
    }
}

fn set_overlay_slot_binding(
    overlay: &mut crate::OverlayConfig,
    slot: OverlayActionSlot,
    binding: crate::OverlayActionBinding,
) {
    match slot {
        OverlayActionSlot::SingleClick => overlay.single_click = binding,
        OverlayActionSlot::DoubleClick => overlay.double_click = binding,
        OverlayActionSlot::MiddleClick => overlay.middle_click = binding,
        OverlayActionSlot::RightClick => overlay.right_click = binding,
        OverlayActionSlot::WheelUp => overlay.wheel_up = binding,
        OverlayActionSlot::WheelDown => overlay.wheel_down = binding,
    }
}

fn overlay_target_label(
    action: crate::HotkeyAction,
    target: Option<&str>,
    target_2: Option<&str>,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &[crate::volume_sessions::SelectableApp],
    name_display: &str,
) -> String {
    if action.uses_volume_second_target() {
        let app = overlay_app_target_label(target, audio_apps);
        let value = volume_second_target_value(target_2.unwrap_or_default(), action);
        return format!("{app} · {value}%");
    }

    if action.needs_second_device_target() {
        let first = overlay_single_target_label(
            action,
            target,
            devices,
            output_devices,
            audio_apps,
            name_display,
        );
        let second = overlay_single_target_label(
            action,
            target_2,
            devices,
            output_devices,
            audio_apps,
            name_display,
        );
        return format!("{first} / {second}");
    }

    overlay_single_target_label(
        action,
        target,
        devices,
        output_devices,
        audio_apps,
        name_display,
    )
}

fn overlay_app_target_label(
    target: Option<&str>,
    audio_apps: &[crate::volume_sessions::SelectableApp],
) -> String {
    let Some(target) = target.map(str::trim).filter(|t| !t.is_empty()) else {
        return "Active app".to_string();
    };
    audio_apps
        .iter()
        .find(|app| app.key == target)
        .map(|app| app.name.clone())
        .unwrap_or_else(|| {
            crate::volume_sessions::app_display_name_for_path(std::path::Path::new(target))
        })
}

fn overlay_single_target_label(
    action: crate::HotkeyAction,
    target: Option<&str>,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    audio_apps: &[crate::volume_sessions::SelectableApp],
    name_display: &str,
) -> String {
    if action_uses_volume_target(action) {
        let value = volume_target_value(target.unwrap_or_default(), action);
        return format!("{value}%");
    }

    if action.uses_app_target() {
        return overlay_app_target_label(target, audio_apps);
    }

    if matches!(
        action,
        crate::HotkeyAction::SetDefaultInputDevice | crate::HotkeyAction::ToggleDefaultInputDevice
    ) {
        return target
            .and_then(|target| devices.iter().find(|device| device.id == target))
            .map(|device| device.display_name(name_display))
            .unwrap_or_else(|| "Choose an input device".to_string());
    }

    if matches!(
        action,
        crate::HotkeyAction::SetDefaultOutputDevice
            | crate::HotkeyAction::ToggleDefaultOutputDevice
    ) {
        return target
            .and_then(|target| output_devices.iter().find(|device| device.id == target))
            .map(|device| device.display_name(name_display))
            .unwrap_or_else(|| "Choose an output device".to_string());
    }

    if matches!(target, Some(crate::HOTKEY_TARGET_ALL_MICROPHONES)) {
        return "All microphones".to_string();
    }

    target
        .filter(|target| !target.is_empty())
        .and_then(|target| devices.iter().find(|device| device.id == target))
        .map(|device| device.display_name(name_display))
        .unwrap_or_else(|| "Default".to_string())
}

fn overlay_binding_for_action(
    mut binding: crate::OverlayActionBinding,
    action: Option<crate::HotkeyAction>,
    devices: &[crate::MicDevice],
    output_devices: &[crate::AudioDevice],
    hotkeys: &[crate::HotkeyBinding],
) -> crate::OverlayActionBinding {
    let previous_action = binding.action;
    binding.action = action;
    let Some(action) = action else {
        binding.target = None;
        binding.target_2 = None;
        return binding;
    };

    let target_kind_changed = previous_action.is_some_and(|prev| {
        prev.uses_app_target() != action.uses_app_target()
            || prev.uses_volume_target() != action.uses_volume_target()
            || prev.uses_mic_only_target() != action.uses_mic_only_target()
    });
    let mut target = binding.target.clone().unwrap_or_default();
    if (action_uses_volume_target(action) && previous_action != Some(action))
        || target_kind_changed
        || !action.needs_target()
        || !target_is_valid_for_action(action, &target, devices, output_devices)
    {
        target = default_target_for_action(action, devices, output_devices, hotkeys);
    }
    binding.target = action.needs_target().then_some(target.clone());

    let second_kind_changed = previous_action.is_some_and(|prev| {
        prev.uses_volume_second_target() != action.uses_volume_second_target()
            || prev.needs_second_device_target() != action.needs_second_device_target()
    });
    let mut target_2 = binding.target_2.clone().unwrap_or_default();
    if (action.uses_volume_second_target() && previous_action != Some(action))
        || second_kind_changed
        || !action.needs_second_target()
        || !second_target_is_valid_for_action(action, &target_2, devices, output_devices)
    {
        target_2 = default_second_target_for_action(action, &target, devices, output_devices);
    }
    binding.target_2 = action.needs_second_target().then_some(target_2);
    binding
}

pub(crate) fn action_options() -> Vec<SelectOption> {
    const ORDERED_ACTIONS: &[crate::HotkeyAction] = &[
        crate::HotkeyAction::Mute,
        crate::HotkeyAction::Unmute,
        crate::HotkeyAction::ToggleMute,
        crate::HotkeyAction::ToggleDeafen,
        crate::HotkeyAction::ToggleMicListen,
        crate::HotkeyAction::ToggleOverlayVisibility,
        crate::HotkeyAction::HoldToMute,
        crate::HotkeyAction::HoldToUnmute,
        crate::HotkeyAction::HoldToToggle,
        crate::HotkeyAction::HoldToDeafen,
        crate::HotkeyAction::HoldToMicListen,
        crate::HotkeyAction::HoldToDuckOutput,
        crate::HotkeyAction::IncreaseVolume,
        crate::HotkeyAction::DecreaseVolume,
        crate::HotkeyAction::SetVolume,
        crate::HotkeyAction::ToggleOutputMute,
        crate::HotkeyAction::ToggleOutputDuck,
        crate::HotkeyAction::OpenVolumePopup,
        crate::HotkeyAction::ToggleAppMute,
        crate::HotkeyAction::IncreaseAppVolume,
        crate::HotkeyAction::DecreaseAppVolume,
        crate::HotkeyAction::SetAppVolume,
        crate::HotkeyAction::MuteAllExceptActiveApp,
        crate::HotkeyAction::UnmuteAllApps,
        crate::HotkeyAction::MediaPlayPause,
        crate::HotkeyAction::MediaNextTrack,
        crate::HotkeyAction::MediaPreviousTrack,
        crate::HotkeyAction::ShowNowPlaying,
        crate::HotkeyAction::SetDefaultOutputDevice,
        crate::HotkeyAction::ToggleDefaultOutputDevice,
        crate::HotkeyAction::NextOutputDevice,
        crate::HotkeyAction::PreviousOutputDevice,
        crate::HotkeyAction::SetDefaultInputDevice,
        crate::HotkeyAction::ToggleDefaultInputDevice,
        crate::HotkeyAction::OpenSettings,
        crate::HotkeyAction::OpenDevices,
    ];

    ORDERED_ACTIONS
        .iter()
        .map(|action| {
            let option = SelectOption::new(action.id(), action.label());
            match action {
                crate::HotkeyAction::ToggleMute
                | crate::HotkeyAction::Mute
                | crate::HotkeyAction::Unmute => {
                    option.group("Mute").icon("microphone-3-linear")
                }
                crate::HotkeyAction::ToggleDeafen => {
                    option.group("Mute").icon("headphones-off-linear")
                }
                crate::HotkeyAction::ToggleMicListen => {
                    option.group("Mute").icon("soundwave-linear")
                }
                crate::HotkeyAction::ToggleOverlayVisibility => {
                    option.group("Mute").icon("eye-closed-linear")
                }
                crate::HotkeyAction::HoldToToggle
                | crate::HotkeyAction::HoldToMute
                | crate::HotkeyAction::HoldToUnmute => {
                    option.group("Hold to mute").icon("oven-mitts-linear")
                }
                crate::HotkeyAction::HoldToDeafen => {
                    option.group("Hold to mute").icon("headphones-off-linear")
                }
                crate::HotkeyAction::HoldToMicListen => {
                    option.group("Hold to mute").icon("soundwave-linear")
                }
                crate::HotkeyAction::HoldToDuckOutput => {
                    option.group("Hold to mute").icon("volume-small-linear")
                }
                crate::HotkeyAction::SetDefaultInputDevice
                | crate::HotkeyAction::ToggleDefaultInputDevice => {
                    option.group("Devices").icon("microphone-3-linear")
                }
                crate::HotkeyAction::SetDefaultOutputDevice
                | crate::HotkeyAction::ToggleDefaultOutputDevice
                | crate::HotkeyAction::NextOutputDevice
                | crate::HotkeyAction::PreviousOutputDevice => {
                    option.group("Devices").icon("volume-loud-linear")
                }
                crate::HotkeyAction::SetVolume
                | crate::HotkeyAction::IncreaseVolume
                | crate::HotkeyAction::DecreaseVolume
                | crate::HotkeyAction::ToggleOutputMute => {
                    option.group("Volume").icon("volume-loud-linear")
                }
                crate::HotkeyAction::ToggleOutputDuck => {
                    option.group("Volume").icon("volume-small-linear")
                }
                crate::HotkeyAction::OpenVolumePopup => option
                    .group("Volume")
                    .icon("slider-minimalistic-horizontal-linear"),
                crate::HotkeyAction::ToggleAppMute => {
                    option.group("Apps").icon("volume-cross-linear")
                }
                crate::HotkeyAction::IncreaseAppVolume => {
                    option.group("Apps").icon("volume-loud-linear")
                }
                crate::HotkeyAction::DecreaseAppVolume => {
                    option.group("Apps").icon("volume-small-linear")
                }
                crate::HotkeyAction::SetAppVolume => option.group("Apps").icon("tuning-2-linear"),
                crate::HotkeyAction::MuteAllExceptActiveApp => {
                    option.group("Apps").icon("forbidden-circle-linear")
                }
                crate::HotkeyAction::UnmuteAllApps => {
                    option.group("Apps").icon("check-circle-linear")
                }
                crate::HotkeyAction::MediaPlayPause => option.group("Media").icon("play-linear"),
                crate::HotkeyAction::MediaNextTrack => {
                    option.group("Media").icon("skip-next-linear")
                }
                crate::HotkeyAction::MediaPreviousTrack => {
                    option.group("Media").icon("skip-previous-linear")
                }
                crate::HotkeyAction::ShowNowPlaying => {
                    option.group("Media").icon("music-note-2-linear")
                }
                crate::HotkeyAction::OpenSettings => option.group("System").icon("settings-linear"),
                crate::HotkeyAction::OpenDevices => {
                    option.group("System").icon("headphones-round-sound-linear")
                }
            }
        })
        .collect()
}

pub(crate) fn target_options(
    action: crate::HotkeyAction,
    devices: Vec<crate::MicDevice>,
    output_devices: Vec<crate::AudioDevice>,
    audio_apps: &[crate::volume_sessions::SelectableApp],
    current_target: Option<&str>,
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
            let label =
                crate::volume_sessions::app_display_name_for_path(std::path::Path::new(target));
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
                SelectOption::new("", "Default")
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
                SelectOption::new("", "Default")
                    .detail(default_detail)
                    .icon("microphone-3-linear"),
            )
            .chain(std::iter::once(
                SelectOption::new(crate::HOTKEY_TARGET_ALL_MICROPHONES, "All microphones")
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

pub(crate) fn target_is_valid_for_action(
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

pub(crate) fn default_target_for_action(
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

pub(crate) fn action_uses_volume_target(action: crate::HotkeyAction) -> bool {
    action.uses_volume_target()
}

pub(crate) fn volume_target_value(target: &str, action: crate::HotkeyAction) -> u8 {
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

pub(crate) fn default_second_target_for_action(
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

fn open_editor(app: &mut SettingsApp, slot: OverlayActionSlot, cx: &mut Context<SettingsApp>) {
    let s = &mut app.sections.overlay;
    s.editor = Some(slot);
    s.editor_closing = None;
    s.picker = false;
    s.picker_closing = None;
    s.focus_pending = true;
    app.refresh_audio_apps(cx);
    cx.notify();
}
fn close_editor(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app.sections.overlay.editor_closing.is_some() {
        return;
    }
    app.open_select = None;
    app.sections.overlay.editor_closing = Some(Instant::now());
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = this.update(cx, |app, cx| {
            app.sections.overlay.editor = None;
            app.sections.overlay.editor_closing = None;
            app.sections.overlay.picker = false;
            app.sections.overlay.picker_closing = None;
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}
fn close_picker(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app.sections.overlay.picker_closing.is_some() {
        return;
    }
    app.sections.overlay.picker_closing = Some(Instant::now());
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(180))
            .await;
        let _ = this.update(cx, |app, cx| {
            app.sections.overlay.picker = false;
            app.sections.overlay.picker_closing = None;
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}
fn behaviour(app: &mut SettingsApp, window: &mut Window, cx: &mut Context<SettingsApp>) -> Div {
    let o = app.snapshot.config.overlay.clone();
    let p = app.palette;
    let pass_through = o.behaviour == "PassThrough";
    let dim = form::governed_opacity("overlay-governed", o.enabled, window, cx);
    let mut rows = form::card(cx);
    let entries = overlay_action_entries(&o);
    let action_count = entries.len();
    if entries.is_empty() {
        rows = rows.row(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .py(px(28.))
                .child(
                    svg()
                        .path(icon("widget-linear"))
                        .size(px(24.))
                        .text_color(p.faint.hsla()),
                )
                .child(style::p("No overlay actions configured.", cx)),
        );
    }
    for entry in entries {
        let slot = entry.slot;
        let action = entry.binding.action.unwrap();
        let (pointer, hover, _) = controls::hover_tween(
            SharedString::from(format!("overlay-action-{}", slot.id())),
            window,
            cx,
        );
        let target = overlay_target_label(
            action,
            entry.binding.target.as_deref(),
            entry.binding.target_2.as_deref(),
            &app.snapshot.devices,
            &app.snapshot.output_devices,
            &app.snapshot.audio_apps,
            &app.snapshot.config.advanced.audio_device_name_display,
        );
        let mut actions = div().flex().opacity(0.4 + 0.6 * hover);
        for (remove, ic) in [(false, "pen-linear"), (true, "trash-bin-trash-linear")] {
            let id = SharedString::from(format!(
                "overlay-{}-{}",
                slot.id(),
                if remove { "remove" } else { "edit" }
            ));
            let (_, h, _) = controls::hover_tween(id.clone(), window, cx);
            actions = actions.child(
                controls::button(
                    id,
                    ButtonKind::Icon,
                    Some(ic),
                    None,
                    false,
                    window,
                    cx,
                    move |app, _, _, cx| {
                        if remove {
                            app.update_config(cx, |c| {
                                set_overlay_slot_binding(
                                    &mut c.overlay,
                                    slot,
                                    crate::OverlayActionBinding::default(),
                                )
                            });
                        } else {
                            open_editor(app, slot, cx);
                        }
                    },
                )
                .size(px(36.))
                .bg(lerp(TRANSPARENT, p.surface_3, h).hsla())
                .shadow(Vec::<BoxShadow>::new())
                .text_color(lerp(p.muted, if remove { p.danger } else { p.text }, h).hsla())
                .tooltip(move |_, cx| {
                    controls::tooltip(
                        if remove {
                            "Remove overlay action"
                        } else {
                            "Edit overlay action"
                        },
                        cx,
                    )
                }),
            );
        }
        rows = rows.row(controls::track_pointer(
            div()
                .id(SharedString::from(format!("overlay-action-{}", slot.id())))
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(form::ROW_HEIGHT))
                .pl(px(form::ROW_PAD))
                .pr(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(style::label(action.label()).text_ellipsis())
                        .when(action.needs_target(), |d| {
                            d.child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(p.muted.hsla())
                                    .text_ellipsis()
                                    .child(target),
                            )
                        }),
                )
                .child(
                    div()
                        .min_w(px(132.))
                        .text_size(px(13.))
                        .font_weight(FontWeight(650.))
                        .text_color(p.muted.hsla())
                        .child(slot.label()),
                )
                .child(actions),
            pointer,
        ));
    }
    let (add_pointer, add_hover, _) = controls::hover_tween("overlay-add-action", window, cx);
    let add_bg = lerp(p.surface_2, p.surface_hover, add_hover);
    let add = controls::track_pointer(
        div()
            .id("overlay-add-action")
            .h(px(38.))
            .px(px(16.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded(px(8.))
            .bg(add_bg.hsla())
            .text_size(px(14.))
            .font_weight(FontWeight(500.))
            .text_color(p.text.hsla())
            .shadow(vec![BoxShadow {
                color: p.shadow_soft.hsla(),
                offset: point(px(0.), px(1.)),
                blur_radius: px(1.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                svg()
                    .path(icon("plus-linear"))
                    .size(px(17.))
                    .text_color(p.text.hsla()),
            )
            .child("Add action"),
        add_pointer,
    )
    .on_click(cx.listener(|app, _, _, cx| {
        let slot = first_empty_overlay_action_slot(&app.snapshot.config.overlay);
        open_editor(app, slot, cx);
    }));
    // Click actions do nothing while clicks pass through, so the list folds
    // away and one line says why. The actions themselves are kept.
    let hint_text = match action_count {
        0 => "Clicks go through the overlay to the window underneath.".to_string(),
        1 => "Clicks go through the overlay to the window underneath. 1 click action is kept and comes back when you switch to Button.".to_string(),
        count => format!(
            "Clicks go through the overlay to the window underneath. {count} click actions are kept and come back when you switch to Button."
        ),
    };
    let hint = div()
        .flex()
        .items_start()
        .gap(px(10.))
        .px(px(form::ROW_PAD))
        .child(
            svg()
                .path(icon("info-circle-linear"))
                .size(px(16.))
                .mt(px(1.))
                .flex_shrink_0()
                .text_color(p.faint.hsla()),
        )
        .child(
            style::desc(hint_text, cx)
                .line_height(relative(1.45))
                .flex_1()
                .min_w_0(),
        );
    let actions = div()
        .flex()
        .flex_col()
        .gap(px(TILE_GAP))
        .child(rows)
        .child(div().flex().child(add));
    form::block()
        .mt(px(SECTION_GAP))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(TILE_GAP))
                .opacity(dim)
                .child(form::section_heading("Clicks on the overlay", cx))
                .child(
                    form::group()
                        .child(controls::segmented_toggle(
                            "overlay-click-mode",
                            o.behaviour.clone(),
                            vec![
                                controls::SegmentedToggleOption::new("PassThrough", "Pass-through"),
                                controls::SegmentedToggleOption::new("Button", "Button"),
                            ],
                            window,
                            cx,
                            |app, v, _, cx| {
                                app.update_config(cx, |c| c.overlay.behaviour = v.to_string())
                            },
                        ))
                        .child(collapse_in_gap(
                            "overlay-pass-hint",
                            pass_through,
                            TILE_GAP + 2.,
                            hint,
                            window,
                            cx,
                        ))
                        .child(collapse_in_gap(
                            "overlay-action-list",
                            !pass_through,
                            TILE_GAP,
                            actions,
                            window,
                            cx,
                        )),
                ),
        )
        .children(editor(app, window, cx))
}
fn editor(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Option<AnyElement> {
    let slot = app.sections.overlay.editor?;
    let p = app.palette;
    let closing = app.sections.overlay.editor_closing.is_some();
    let t = anim::tween_from(
        window,
        cx,
        "overlay-editor-slide",
        0.,
        if closing { 0. } else { 1. },
        Transition::new(
            if closing { 180 } else { 220 },
            if closing {
                Easing::Bezier(0.4, 0., 1., 1.)
            } else {
                Easing::Bezier(0.22, 1., 0.36, 1.)
            },
        ),
    );
    let scrim = anim::tween_from(
        window,
        cx,
        "overlay-editor-scrim",
        0.,
        if closing { 0. } else { 1. },
        Transition::new(if closing { 180 } else { 160 }, Easing::Ease),
    );
    let focus = window
        .use_keyed_state("overlay-editor-focus", cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    if app.sections.overlay.focus_pending {
        focus.focus(window, cx);
        app.sections.overlay.focus_pending = false;
    }
    let binding = overlay_slot_binding(&app.snapshot.config.overlay, slot);
    let gestures = SelectOptions::new(
        OVERLAY_ACTION_SLOTS
            .iter()
            .map(|s| SelectOption::new(s.id(), s.label()))
            .collect(),
    );
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .px(px(40.))
        .pb(px(32.))
        .child(field(
            "Gesture",
            controls::select(
                "overlay-gesture",
                slot.id(),
                gestures,
                app,
                window,
                cx,
                |app, v, _, cx| {
                    if let Some(slot) = OVERLAY_ACTION_SLOTS.iter().find(|s| s.id() == v.as_ref()) {
                        app.sections.overlay.editor = Some(*slot);
                        cx.notify();
                    }
                },
            ),
        ));
    let current = action_options()
        .into_iter()
        .find(|v| Some(crate::HotkeyAction::from_id(v.value.as_ref())) == binding.action)
        .unwrap_or_else(|| SelectOption::new("", "Empty").icon("codicon_close"));
    let trigger = controls::button(
        "overlay-action-trigger",
        ButtonKind::Secondary,
        None,
        None,
        false,
        window,
        cx,
        |app, _, _, cx| {
            app.sections.overlay.picker = true;
            app.sections.overlay.picker_closing = None;
            cx.notify();
        },
    )
    .h(px(48.))
    .w_full()
    .rounded(px(12.))
    .pl(px(14.))
    .pr(px(12.))
    .child(
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .children(current.icon.as_ref().map(|i| {
                svg()
                    .path(icon(i))
                    .size(px(18.))
                    .text_color(p.accent_text.hsla())
            }))
            .child(current.label),
    )
    .justify_between()
    .child(
        svg()
            .path(icon("alt-arrow-down-linear"))
            .size(px(17.))
            .flex_shrink_0()
            .text_color(p.faint.hsla()),
    );
    body = body.child(field("Action", trigger));
    if let Some(action) = binding.action {
        if action_uses_volume_target(action) {
            let value = volume_target_value(binding.target.as_deref().unwrap_or_default(), action);
            let label = match action {
                crate::HotkeyAction::SetVolume => "Volume",
                crate::HotkeyAction::ToggleOutputDuck | crate::HotkeyAction::HoldToDuckOutput => {
                    "Dim to"
                }
                _ => "Amount",
            };
            body = body.child(slider(
                "overlay-action-volume",
                label,
                value as f64,
                0.,
                100.,
                1.,
                "%",
                window,
                cx,
                move |o, v| {
                    let mut b = overlay_slot_binding(o, slot);
                    b.target = Some((v as u8).to_string());
                    set_overlay_slot_binding(o, slot, b);
                },
            ));
        } else if action.uses_app_target() {
            let mut opts = SelectOptions::new(target_options(
                action,
                app.snapshot.devices.clone(),
                app.snapshot.output_devices.clone(),
                &app.snapshot.audio_apps,
                binding.target.as_deref(),
                &app.snapshot.config.advanced.audio_device_name_display,
            ));
            opts.searchable = true;
            let select = controls::select(
                "overlay-action-target",
                binding.target.clone().unwrap_or_default(),
                opts,
                app,
                window,
                cx,
                move |app, v, _, cx| {
                    app.update_config(cx, |c| {
                        let mut b = overlay_slot_binding(&c.overlay, slot);
                        b.target = (!v.is_empty()).then(|| v.to_string());
                        set_overlay_slot_binding(&mut c.overlay, slot, b);
                    });
                },
            );
            let browse = controls::button(
                "overlay-action-browse-app",
                ButtonKind::Secondary,
                Some("folder-open-linear"),
                Some("Browse .exe".into()),
                false,
                window,
                cx,
                move |_, _, _, cx| {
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
                            let _ = this.update(cx, |app, cx| {
                                app.update_config(cx, |c| {
                                    let mut b = overlay_slot_binding(&c.overlay, slot);
                                    b.target = Some(key);
                                    set_overlay_slot_binding(&mut c.overlay, slot, b);
                                });
                            });
                        }
                    })
                    .detach();
                },
            )
            .h(px(44.));
            body = body.child(field(
                "Application",
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(select))
                    .child(browse),
            ));
            if action.uses_volume_second_target() {
                let value = volume_second_target_value(
                    binding.target_2.as_deref().unwrap_or_default(),
                    action,
                );
                let is_set = action == crate::HotkeyAction::SetAppVolume;
                body = body.child(slider(
                    "overlay-action-app-volume",
                    if is_set { "Volume" } else { "Amount" },
                    value as f64,
                    if is_set { 0. } else { 1. },
                    100.,
                    1.,
                    "%",
                    window,
                    cx,
                    move |o, v| {
                        let mut b = overlay_slot_binding(o, slot);
                        b.target_2 = Some((v as u8).to_string());
                        set_overlay_slot_binding(o, slot, b);
                    },
                ));
            }
        } else if action.needs_target() {
            for second in [false, true] {
                if second && !action.needs_second_device_target() {
                    continue;
                }
                let value = if second {
                    binding.target_2.clone()
                } else {
                    binding.target.clone()
                }
                .unwrap_or_default();
                let opts = target_options(
                    action,
                    app.snapshot.devices.clone(),
                    app.snapshot.output_devices.clone(),
                    &app.snapshot.audio_apps,
                    Some(&value),
                    &app.snapshot.config.advanced.audio_device_name_display,
                );
                body = body.child(field(
                    if second {
                        "Target 2"
                    } else if action.needs_second_device_target() {
                        "Target 1"
                    } else {
                        "Target"
                    },
                    controls::select(
                        if second {
                            "overlay-action-target-2"
                        } else {
                            "overlay-action-target"
                        },
                        value,
                        SelectOptions::new(opts),
                        app,
                        window,
                        cx,
                        move |app, v, _, cx| {
                            let devices = app.snapshot.devices.clone();
                            let outputs = app.snapshot.output_devices.clone();
                            app.update_config(cx, |c| {
                                let mut b = overlay_slot_binding(&c.overlay, slot);
                                if second {
                                    b.target_2 = Some(v.to_string());
                                } else {
                                    b.target = Some(v.to_string());
                                    if action.needs_second_device_target() {
                                        let old = b.target_2.as_deref().unwrap_or_default();
                                        if old == v.as_ref()
                                            || !target_is_valid_for_action(
                                                action, old, &devices, &outputs,
                                            )
                                        {
                                            b.target_2 = Some(default_second_target_for_action(
                                                action,
                                                v.as_ref(),
                                                &devices,
                                                &outputs,
                                            ));
                                        }
                                    }
                                }
                                set_overlay_slot_binding(&mut c.overlay, slot, b);
                            });
                        },
                    ),
                ));
            }
        }
    }
    let viewport = window.viewport_size();
    let panel = div()
        .id("overlay-editor")
        .track_focus(&focus)
        .w(px(480.))
        .h_full()
        .flex_shrink_0()
        .relative()
        .left(px(480. * (1. - t)))
        .rounded_tl(px(24.))
        .rounded_bl(px(24.))
        .bg(p.hotkey_panel_bg.hsla())
        .pt(px(32.))
        .flex()
        .flex_col()
        .gap(px(24.))
        .shadow(vec![BoxShadow {
            color: p.shadow_medium.hsla(),
            offset: point(px(-18.), px(0.)),
            blur_radius: px(44.),
            spread_radius: px(0.),
            inset: false,
        }])
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(|app, e: &KeyDownEvent, _, cx| {
            if e.keystroke.key == "escape" {
                if app.sections.overlay.picker {
                    close_picker(app, cx);
                } else {
                    close_editor(app, cx);
                }
                cx.stop_propagation();
            }
        }))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .px(px(40.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            style::h2(if binding.action.is_some() {
                                "Edit overlay action"
                            } else {
                                "Add overlay action"
                            })
                            .text_size(px(23.)),
                        )
                        .child(style::p("Changes apply immediately.", cx).text_size(px(13.))),
                )
                .child(controls::button(
                    "overlay-editor-close",
                    ButtonKind::Icon,
                    Some("codicon_close"),
                    None,
                    false,
                    window,
                    cx,
                    |app, _, _, cx| close_editor(app, cx),
                )),
        )
        .child(
            div()
                .id("overlay-editor-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        );
    let backdrop = div()
        .id("overlay-editor-backdrop")
        .occlude()
        .w(viewport.width)
        .h(viewport.height)
        .flex()
        .justify_end()
        .bg(p.scrim.opacity(scrim).hsla())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|app, _, _, cx| close_editor(app, cx)))
        .child(panel);
    Some(
        deferred(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(backdrop)
                .children(picker(app, slot, &binding, window, cx)),
        )
        .with_priority(10)
        .into_any_element(),
    )
}
fn picker(
    app: &mut SettingsApp,
    slot: OverlayActionSlot,
    binding: &crate::OverlayActionBinding,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Option<AnyElement> {
    if !app.sections.overlay.picker {
        return None;
    }
    let p = app.palette;
    let closing = app.sections.overlay.picker_closing.is_some();
    let t = anim::tween_from(
        window,
        cx,
        "overlay-picker-slide",
        0.,
        if closing { 0. } else { 1. },
        Transition::new(
            if closing { 180 } else { 220 },
            if closing {
                Easing::Bezier(0.4, 0., 1., 1.)
            } else {
                Easing::Bezier(0.22, 1., 0.36, 1.)
            },
        ),
    );
    let viewport = window.viewport_size();
    let width = viewport.width.as_f32() * 0.7;
    let opts = std::iter::once(
        SelectOption::new("", "Empty")
            .group("Other")
            .icon("codicon_close"),
    )
    .chain(action_options())
    .collect::<Vec<_>>();
    let mut groups = div()
        .flex()
        .flex_col()
        .gap(px(18.))
        .pt(px(32.))
        .pl(px(32.))
        .pr(px(24.))
        .pb(px(32.));
    for name in [
        "Other",
        "Mute",
        "Hold to mute",
        "Volume",
        "Apps",
        "Media",
        "Devices",
        "System",
    ] {
        let group = opts
            .iter()
            .filter(|o| o.group_label.as_deref() == Some(name))
            .collect::<Vec<_>>();
        let mut cards = div().flex().flex_col().gap(px(10.));
        for chunk in group.chunks(2) {
            let mut row = div().flex().gap(px(10.));
            for option in chunk {
                let id = SharedString::from(format!("overlay-pick-{}", option.value));
                let value = option.value.clone();
                let selected = if value.is_empty() {
                    binding.action.is_none()
                } else {
                    binding.action == Some(crate::HotkeyAction::from_id(value.as_ref()))
                };
                let (pointer, h, _) = controls::hover_tween(id.clone(), window, cx);
                let active = anim::tween(
                    window,
                    cx,
                    (ElementId::from(id.clone()), "selected"),
                    selected as u8 as f32,
                    anim::UI,
                );
                row = row.child(
                    controls::track_pointer(
                        div()
                            .id(id)
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(16.))
                            .py(px(12.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(TRANSPARENT.hsla())
                            .bg(lerp(
                                lerp(p.surface_2, p.surface_hover, h),
                                lerp(
                                    p.tint(p.accent, Tint::Selected, p.surface_2),
                                    p.tint(p.accent, Tint::SelectedHover, p.surface_2),
                                    h,
                                ),
                                active,
                            )
                            .hsla())
                            .relative()
                            .top(px(-h.max(active)))
                            .shadow(vec![BoxShadow {
                                color: p.shadow_faint.opacity(h.max(active)).hsla(),
                                offset: point(px(0.), px(8.)),
                                blur_radius: px(20.),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                            .children(option.icon.as_ref().map(|i| {
                                svg()
                                    .path(icon(i))
                                    .size(px(22.))
                                    .flex_shrink_0()
                                    .text_color(p.accent_text.hsla())
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(650.))
                                    .line_height(relative(1.16))
                                    .child(option.label.clone()),
                            ),
                        pointer,
                    )
                    .on_click(cx.listener(move |app, _, _, cx| {
                        let action = if value.is_empty() {
                            None
                        } else {
                            Some(crate::HotkeyAction::from_id(value.as_ref()))
                        };
                        let next = overlay_binding_for_action(
                            overlay_slot_binding(&app.snapshot.config.overlay, slot),
                            action,
                            &app.snapshot.devices,
                            &app.snapshot.output_devices,
                            &app.snapshot.config.hotkeys,
                        );
                        app.update_config(cx, |c| {
                            set_overlay_slot_binding(&mut c.overlay, slot, next)
                        });
                        close_picker(app, cx);
                    })),
                );
            }
            if chunk.len() == 1 {
                row = row.child(div().flex_1());
            }
            cards = cards.child(row);
        }
        groups = groups.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight(700.))
                        .text_color(p.muted.hsla())
                        .child(name.to_uppercase()),
                )
                .child(cards),
        );
    }
    Some(
        div()
            .id("overlay-picker-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .justify_end()
            // Second layer over the editor's scrim, so it only dims a little.
            .bg(p.scrim.opacity(0.56 * t).hsla())
            .on_click(cx.listener(|app, _, _, cx| close_picker(app, cx)))
            .child(
                div()
                    .id("overlay-picker-panel")
                    .w(px(width))
                    .h_full()
                    .relative()
                    .left(px(width * (1. - t)))
                    .rounded_tl(px(24.))
                    .rounded_bl(px(24.))
                    .bg(p.hotkey_panel_bg.hsla())
                    .overflow_y_scroll()
                    .shadow(vec![BoxShadow {
                        color: p.shadow_medium.hsla(),
                        offset: point(px(-24.), px(0.)),
                        blur_radius: px(54.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(groups),
            )
            .into_any_element(),
    )
}
