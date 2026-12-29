//! Volume → OSD.
use super::super::form::{self, SECTION_GAP, percent_slider};
use super::super::overlay;
use super::column;
use crate::settings_ui::{
    SettingsApp,
    controls::{self, RangeOptions, SelectOption, SelectOptions},
};
use gpui::{prelude::*, *};

fn update_osd(
    app: &mut SettingsApp,
    cx: &mut Context<SettingsApp>,
    update: impl FnOnce(&mut crate::VolumeOsdConfig),
) {
    app.update_config(cx, |config| update(&mut config.volume.osd));
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let osd = app.snapshot.config.volume.osd.clone();
    let enabled = controls::toggle(
        "volume-osd-enabled",
        osd.enabled,
        window,
        cx,
        |app, checked, _, cx| {
            update_osd(app, cx, |osd| osd.enabled = checked);
        },
    );
    let visibility = controls::select(
        "volume-osd-visibility",
        visibility_key(osd.visibility),
        SelectOptions::new(vec![
            SelectOption::new("OnChange", "When the volume changes")
                .detail("Hides after the duration below")
                .icon("volume-loud-linear"),
            SelectOption::new("OnChangeAndWhileMuted", "On change, and while muted")
                .detail("Stays on screen until you unmute")
                .icon("volume-cross-linear"),
        ])
        .row("Visibility"),
        app,
        window,
        cx,
        |app, value, _, cx| {
            let visibility = visibility_from_key(value.as_ref());
            update_osd(app, cx, |osd| osd.visibility = visibility);
        },
    );
    let duration_ms = osd.duration_ms.clamp(500, 5_000);
    let duration = controls::range_row(
        "volume-osd-duration",
        f64::from(duration_ms),
        RangeOptions {
            min: 500.,
            max: 5_000.,
            step: 100.,
            label: "Duration".into(),
            value_label: format!("{:.1} s", f64::from(duration_ms) / 1000.).into(),
            icon: None,
        },
        window,
        cx,
        |app, value, _, cx| {
            let ms = (value / 100.).round() as u32 * 100;
            update_osd(app, cx, |osd| osd.duration_ms = ms.clamp(500, 5_000));
        },
    );
    let on_device = controls::toggle(
        "volume-osd-device-change",
        osd.show_on_device_change,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| {
                config.volume.osd.show_on_device_change = checked;
            });
        },
    );
    let on_lock_keys = controls::toggle(
        "volume-osd-lock-keys",
        osd.show_on_lock_keys,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| {
                config.volume.osd.show_on_lock_keys = checked;
            });
        },
    );
    let mut displays = overlay::display_options(&app.snapshot.overlay_displays);
    displays.insert(
        0,
        SelectOption::new(crate::VOLUME_OSD_DISPLAY_CURSOR, "Monitor under cursor")
            .detail("Follows the pointer")
            .icon("cursor-linear"),
    );
    if !displays
        .iter()
        .any(|option| option.value.as_ref() == osd.display)
    {
        displays.push(
            SelectOption::new(osd.display.clone(), osd.display.clone()).icon("monitor-linear"),
        );
    }
    let display = controls::select(
        "volume-osd-display",
        osd.display.clone(),
        SelectOptions::new(displays).row("Display"),
        app,
        window,
        cx,
        |app, value, _, cx| {
            let display = value.to_string();
            update_osd(app, cx, |osd| osd.display = display);
        },
    );
    let horizontal = percent_slider(
        "volume-osd-x",
        "Horizontal position",
        f64::from(osd.position_x),
        "%",
        window,
        cx,
        |app, value, _, cx| {
            update_osd(app, cx, |osd| osd.position_x = value as f32);
        },
    );
    let vertical = percent_slider(
        "volume-osd-y",
        "Vertical position",
        f64::from(osd.position_y),
        "%",
        window,
        cx,
        |app, value, _, cx| {
            update_osd(app, cx, |osd| osd.position_y = value as f32);
        },
    );

    let positioning = controls::toggle(
        "volume-osd-positioning",
        app.sections.volume.positioning,
        window,
        cx,
        |app, active, _, cx| {
            app.sections.volume.positioning = active;
            crate::request_volume_osd_positioning(active);
            cx.notify();
        },
    );
    let appearance = appearance(&osd, window, cx);
    let dim = form::governed_opacity("volume-osd-governed", osd.enabled, window, cx);

    vec![column()
        .child(
            form::master_switch(
                "volume-osd-master",
                "volume-loud-bold",
                "Show volume overlay",
                osd.enabled,
                enabled,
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
                .child(super::super::themes::display_preview(
                    app, super::super::themes::Target::Volume, window, cx,
                ))
                .child(mouse_controls("volume-osd", &osd, window, cx))
                .child(
                    form::block()
                        .child(form::section_heading("Position", cx))
                        .child(
                            form::card(cx)
                                .row(display)
                                .row(horizontal)
                                .row(vertical)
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
                                .row(duration)
                                .row(form::setting_row(
                                    "Show when the default device changes",
                                    Some("Speakers, headphones or microphone: shows the new device's name."),
                                    on_device,
                                    window,
                                    cx,
                                ))
                                .row(form::setting_row(
                                    "Show Caps, Num and Scroll Lock",
                                    Some("Shows whether the key just turned on or off."),
                                    on_lock_keys,
                                    window,
                                    cx,
                                )),
                        ),
                )
                .child(appearance),
        )
        .into_any_element()]
}

/// Both tabs render during the slide transition, so each needs its own IDs.
pub(super) fn mouse_controls(
    id: &'static str,
    osd: &crate::VolumeOsdConfig,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let interactive = controls::toggle(
        format!("{id}-interactive"),
        osd.interactive,
        window,
        cx,
        |app, checked, _, cx| update_osd(app, cx, |osd| osd.interactive = checked),
    );
    let fade = controls::toggle(
        format!("{id}-fade-on-hover"),
        osd.fade_on_hover,
        window,
        cx,
        |app, checked, _, cx| update_osd(app, cx, |osd| osd.fade_on_hover = checked),
    );
    form::block()
        .child(form::section_heading("Mouse controls", cx))
        .child(
            form::card(cx)
                .row(form::setting_row(
                    "Interactive overlay",
                    Some("Click the track to play or pause, or the speaker to mute. Drag the bar or scroll to adjust volume. Right-click to hide."),
                    interactive,
                    window,
                    cx,
                ))
                .reveal(
                    id,
                    !osd.interactive,
                    form::setting_row(
                        "Fade out on hover",
                        Some("Turns see-through under the pointer. Click to hide."),
                        fade,
                        window,
                        cx,
                    ),
                    window,
                    cx,
                ),
        )
}

/// Integer slider bound to a volume overlay field.
fn osd_slider(
    id: &'static str,
    label: &'static str,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    suffix: &str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    write: impl Fn(&mut crate::VolumeOsdConfig, f64) + 'static,
) -> Div {
    let write = std::rc::Rc::new(write);
    form::int_slider(
        id,
        label,
        value,
        min,
        max,
        step,
        suffix,
        window,
        cx,
        move |app, value, _, cx| {
            let write = write.clone();
            update_osd(app, cx, move |osd| write(osd, value));
        },
    )
}

fn appearance(
    osd: &crate::VolumeOsdConfig,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let supports_radius = crate::gpui_overlay::theme::supports_corner_radius(
        crate::gpui_overlay::volume::normalize_theme(&osd.theme),
    );
    let radius_value = osd
        .corner_radii
        .get(&osd.theme)
        .map(|radius| f64::from(*radius))
        .unwrap_or_else(|| f64::from(crate::gpui_overlay::volume::preset_radius(&osd.theme)));
    let radius = osd_slider(
        "volume-osd-radius",
        "Border radius",
        radius_value.min(32.),
        0.,
        32.,
        1.,
        "px",
        window,
        cx,
        |osd, value| {
            osd.corner_radii.insert(osd.theme.clone(), value as u8);
        },
    );
    let scale = osd_slider(
        "volume-osd-scale",
        "Size scale",
        f64::from(osd.scale),
        10.,
        400.,
        5.,
        "%",
        window,
        cx,
        |osd, value| osd.scale = value as u32,
    );
    form::block()
        .child(form::section_heading("Appearance", cx))
        .child(form::card(cx).row(scale).reveal(
            "volume-osd-radius-collapse",
            supports_radius,
            radius,
            window,
            cx,
        ))
}

fn visibility_key(visibility: crate::VolumeOsdVisibility) -> &'static str {
    match visibility {
        crate::VolumeOsdVisibility::OnChange => "OnChange",
        crate::VolumeOsdVisibility::OnChangeAndWhileMuted => "OnChangeAndWhileMuted",
    }
}

fn visibility_from_key(key: &str) -> crate::VolumeOsdVisibility {
    match key {
        "OnChangeAndWhileMuted" => crate::VolumeOsdVisibility::OnChangeAndWhileMuted,
        _ => crate::VolumeOsdVisibility::OnChange,
    }
}
