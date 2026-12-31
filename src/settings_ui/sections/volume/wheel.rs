//! Volume → Wheel & clicks.
use super::super::form::{self, SECTION_GAP};
use super::column;
use crate::settings_ui::{
    SettingsApp,
    controls::{self, SelectOption, SelectOptions},
    style,
};
use gpui::{prelude::*, *};

const ZONES: &[(crate::WheelZone, &str, &str, &str)] = &[
    (
        crate::WheelZone::Off,
        "Off",
        "Off",
        "forbidden-circle-linear",
    ),
    (
        crate::WheelZone::TrayIcon,
        "TrayIcon",
        "Tray icon",
        "volume-loud-linear",
    ),
    (
        crate::WheelZone::NotificationArea,
        "NotificationArea",
        "Notification area",
        "bell-linear",
    ),
    (
        crate::WheelZone::Taskbar,
        "Taskbar",
        "Whole taskbar",
        "window-frame-linear",
    ),
];

/// (key, label, detail, group, icon). Options are listed group by group.
const CLICKS: &[(&str, &str, &str, Option<&str>, &str)] = &[
    ("None", "None", "Do nothing", None, "close-circle-linear"),
    (
        "Popup",
        "Tray mixer",
        "Adjust the output and individual apps",
        Some("Volume"),
        "slider-minimalistic-horizontal-linear",
    ),
    (
        "ToggleMute",
        "Mute",
        "Toggle mute on the output device",
        Some("Volume"),
        "volume-cross-linear",
    ),
    (
        "NextOutputDevice",
        "Next output device",
        "Switch to the next speakers or headphones",
        Some("Volume"),
        "round-transfer-horizontal-linear",
    ),
    (
        "OpenMixer",
        "Windows volume mixer",
        "Per-app volume levels",
        Some("Windows"),
        "tuning-2-linear",
    ),
    (
        "OpenSoundSettings",
        "Windows sound settings",
        "Sound page in Windows Settings",
        Some("Windows"),
        "settings-linear",
    ),
    (
        "OpenSettings",
        "Open silence! settings",
        "This window",
        Some("silence!"),
        "settings-minimalistic-linear",
    ),
];

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let wheel = app.snapshot.config.volume.wheel.clone();
    let clicks = app.snapshot.config.volume.clicks.clone();
    let zone_id = zone_key(wheel.zone);
    let zone_options = SelectOptions::new(
        ZONES
            .iter()
            .map(|(_, key, label, icon)| SelectOption::new(*key, *label).icon(*icon))
            .collect(),
    );
    let zone_options = zone_options.row("Scroll zone");
    let zone = controls::select(
        "volume-wheel-zone",
        zone_id,
        zone_options,
        app,
        window,
        cx,
        |app, value, _, cx| {
            let zone = zone_from_key(value.as_ref());
            app.update_config(cx, |config| config.volume.wheel.zone = zone);
        },
    );
    let step = form::int_slider(
        "volume-wheel-step",
        "Step per notch",
        f64::from(wheel.step_percent.clamp(1, 10)),
        1.,
        10.,
        1.,
        "%",
        window,
        cx,
        |app, value, _, cx| {
            let value = value.round().clamp(1., 10.) as u8;
            app.update_config(cx, |config| config.volume.wheel.step_percent = value);
        },
    );
    let fullscreen = controls::toggle(
        "volume-wheel-fullscreen",
        wheel.allow_fullscreen,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.volume.wheel.allow_fullscreen = checked);
        },
    );
    let app_buttons = controls::toggle(
        "volume-wheel-app-buttons",
        wheel.app_buttons,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.volume.wheel.app_buttons = checked);
        },
    );
    let left = click_select(
        "volume-click-left",
        "Left click",
        clicks.left,
        app,
        window,
        cx,
        |clicks, action| {
            clicks.left = action;
        },
    );
    let double = click_select(
        "volume-click-double",
        "Double click",
        clicks.double,
        app,
        window,
        cx,
        |clicks, action| clicks.double = action,
    );
    let middle = click_select(
        "volume-click-middle",
        "Middle click",
        clicks.middle,
        app,
        window,
        cx,
        |clicks, action| clicks.middle = action,
    );
    let wheel_block = column()
        .child(form::page_title("Volume", None).mb(px(style::TITLE_GAP - form::TILE_GAP)))
        .child(
            form::block()
                .child(form::section_heading("Scroll wheel", cx))
                .child(
                    form::card(cx)
                        .row(zone)
                        .row(step)
                        .row(form::setting_row(
                            "Allow scrolling in fullscreen",
                            Some("Adjust system volume in the selected zone, even over app buttons."),
                            fullscreen,
                            window,
                            cx,
                        ))
                        .row(form::setting_row(
                            "Per-app volume on the taskbar",
                            Some("Scroll over an app's taskbar button to change only that app's volume."),
                            app_buttons,
                            window,
                            cx,
                        )),
                ),
        )
        .into_any_element();
    let clicks_block = column()
        .pt(px(SECTION_GAP))
        .child(
            form::block()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .pl(px(form::ROW_PAD))
                        .child(style::group("Tray icon clicks", cx))
                        .child(style::desc(
                            "Actions when clicking the volume icon in the system tray.",
                            cx,
                        )),
                )
                .child(form::card(cx).row(left).row(double).row(middle)),
        )
        .into_any_element();
    let popup_block = slider_popup_block(app, window, cx).into_any_element();
    vec![
        wheel_block,
        clicks_block,
        popup_block,
        super::ducking::render(app, window, cx),
    ]
}

/// The slider popup opened by clicking the volume tray icon.
fn slider_popup_block(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let popup = app.snapshot.config.volume.popup.clone();
    let appearance = controls::select(
        "volume-popup-style",
        match popup.style {
            crate::VolumePopupStyle::Fluent => "Fluent",
            crate::VolumePopupStyle::Mini => "Mini",
        },
        SelectOptions::new(vec![
            SelectOption::new("Fluent", "Fluent").detail("App names and round handles"),
            SelectOption::new("Mini", "Mini").detail("Compact sliders with names on hover"),
        ])
        .row("Style"),
        app,
        window,
        cx,
        |app, value, _, cx| {
            let style = if value.as_ref() == "Mini" {
                crate::VolumePopupStyle::Mini
            } else {
                crate::VolumePopupStyle::Fluent
            };
            app.update_config(cx, |config| config.volume.popup.style = style);
        },
    );
    let layout = controls::select(
        "volume-popup-layout",
        match popup.layout {
            crate::VolumePopupLayout::Horizontal => "Horizontal",
            crate::VolumePopupLayout::Vertical => "Vertical",
        },
        SelectOptions::new(vec![
            SelectOption::new("Horizontal", "Horizontal"),
            SelectOption::new("Vertical", "Vertical"),
        ])
        .row("Orientation"),
        app,
        window,
        cx,
        |app, value, _, cx| {
            let layout = if value.as_ref() == "Vertical" {
                crate::VolumePopupLayout::Vertical
            } else {
                crate::VolumePopupLayout::Horizontal
            };
            app.update_config(cx, |config| config.volume.popup.layout = layout);
        },
    );
    let header = controls::toggle(
        "volume-popup-header",
        popup.device_header,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.volume.popup.device_header = checked);
        },
    );
    let device_at_bottom = controls::toggle(
        "volume-popup-device-bottom",
        popup.device_at_bottom,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.volume.popup.device_at_bottom = checked);
        },
    );
    column().pt(px(SECTION_GAP)).child(
        form::block()
            .child(form::section_heading("Tray mixer", cx))
            .child(
                form::card(cx)
                    .row(appearance)
                    .row(layout)
                    .row(form::setting_row(
                        "Output selector",
                        Some("Show the device name and switch outputs."),
                        header,
                        window,
                        cx,
                    ))
                    .row(form::setting_row(
                        if popup.layout == crate::VolumePopupLayout::Vertical {
                            "Output on the right"
                        } else {
                            "Output at the bottom"
                        },
                        None,
                        device_at_bottom,
                        window,
                        cx,
                    )),
            ),
    )
}

fn click_select(
    id: &'static str,
    label: &'static str,
    action: crate::VolumeClickAction,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    write: impl Fn(&mut crate::VolumeClicksConfig, crate::VolumeClickAction) + 'static,
) -> Stateful<Div> {
    let mut options = SelectOptions::new(
        CLICKS
            .iter()
            .map(|(key, label, detail, group, icon)| {
                let option = SelectOption::new(*key, *label).detail(*detail).icon(*icon);
                match group {
                    Some(group) => option.group(*group),
                    None => option,
                }
            })
            .collect(),
    )
    .row(label);
    // The details explain options inside the menu; the row stays one line.
    options.show_current_detail = false;
    controls::select(
        id,
        click_key(action),
        options,
        app,
        window,
        cx,
        move |app, value, _, cx| {
            let action = click_from_key(value.as_ref());
            app.update_config(cx, |config| write(&mut config.volume.clicks, action));
        },
    )
}

fn zone_key(zone: crate::WheelZone) -> &'static str {
    ZONES
        .iter()
        .find(|(item, ..)| *item == zone)
        .map(|(_, key, ..)| *key)
        .unwrap_or("TrayIcon")
}

fn zone_from_key(key: &str) -> crate::WheelZone {
    ZONES
        .iter()
        .find(|(_, item, ..)| *item == key)
        .map(|(zone, ..)| *zone)
        .unwrap_or(crate::WheelZone::TrayIcon)
}

fn click_key(action: crate::VolumeClickAction) -> &'static str {
    match action {
        crate::VolumeClickAction::None => "None",
        crate::VolumeClickAction::Popup => "Popup",
        crate::VolumeClickAction::ToggleMute => "ToggleMute",
        crate::VolumeClickAction::OpenMixer => "OpenMixer",
        crate::VolumeClickAction::OpenSoundSettings => "OpenSoundSettings",
        crate::VolumeClickAction::NextOutputDevice => "NextOutputDevice",
        crate::VolumeClickAction::OpenSettings => "OpenSettings",
    }
}

fn click_from_key(key: &str) -> crate::VolumeClickAction {
    match key {
        "Popup" => crate::VolumeClickAction::Popup,
        "ToggleMute" => crate::VolumeClickAction::ToggleMute,
        "OpenMixer" => crate::VolumeClickAction::OpenMixer,
        "OpenSoundSettings" => crate::VolumeClickAction::OpenSoundSettings,
        "NextOutputDevice" => crate::VolumeClickAction::NextOutputDevice,
        "OpenSettings" => crate::VolumeClickAction::OpenSettings,
        _ => crate::VolumeClickAction::None,
    }
}
