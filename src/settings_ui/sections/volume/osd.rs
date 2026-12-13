//! Volume → OSD.
use super::super::form::{self, SECTION_GAP, percent_slider};
use super::super::overlay;
use super::column;
use crate::settings_ui::{
    SettingsApp,
    controls::{self, RangeOptions, SelectOption, SelectOptions},
};
use gpui::{prelude::*, *};

/// Saves an OSD setting and flashes the OSD so the change is visible at once.
pub(crate) fn update_and_preview(
    app: &mut SettingsApp,
    cx: &mut Context<SettingsApp>,
    update: impl FnOnce(&mut crate::VolumeOsdConfig),
) {
    app.update_config(cx, |config| update(&mut config.volume.osd));
    crate::request_volume_osd_preview();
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
            update_and_preview(app, cx, |osd| osd.enabled = checked);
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
            update_and_preview(app, cx, |osd| osd.visibility = visibility);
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
            update_and_preview(app, cx, |osd| osd.duration_ms = ms.clamp(500, 5_000));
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
    let fade_on_hover = controls::toggle(
        "volume-osd-fade-on-hover",
        osd.fade_on_hover,
        window,
        cx,
        |app, checked, _, cx| {
            update_and_preview(app, cx, |osd| osd.fade_on_hover = checked);
        },
    );

    let mut displays = overlay::display_options(&app.snapshot.overlay_displays);
    displays.insert(
        0,
        SelectOption::new(crate::VOLUME_OSD_DISPLAY_CURSOR, "Monitor under cursor")
            .detail("Follows the pointer")
            .icon("cursor-linear"),
    );
    if !displays.iter().any(|option| option.value.as_ref() == osd.display) {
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
            update_and_preview(app, cx, |osd| osd.display = display);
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
            update_and_preview(app, cx, |osd| osd.position_x = value as f32);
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
            update_and_preview(app, cx, |osd| osd.position_y = value as f32);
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
    let appearance = appearance(&osd, app, window, cx);
    let dim = form::governed_opacity("volume-osd-governed", osd.enabled, window, cx);
    let master = form::master_switch(
        "volume-osd-master",
        "slider-minimalistic-horizontal-bold",
        "Show the volume OSD",
        osd.enabled,
        enabled,
        window,
        cx,
    );

    vec![column()
        .child(form::page_title("OSD", None))
        .child(master)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(SECTION_GAP))
                .mt(px(SECTION_GAP))
                .opacity(dim)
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
                                ))
                                .row(form::setting_row(
                                    "Fade out on hover",
                                    Some("Turns see-through while the pointer is over it."),
                                    fade_on_hover,
                                    window,
                                    cx,
                                )),
                        ),
                )
                .child(
                    form::block()
                        .child(form::section_heading("Position", cx))
                        .child(
                            form::card(cx)
                                .row(display)
                                .row(horizontal)
                                .row(vertical)
                                .row(form::setting_row(
                                    "Move OSD",
                                    Some("Shows the OSD so you can drag it into place, until this is turned off."),
                                    positioning,
                                    window,
                                    cx,
                                )),
                        ),
                )
                .child(appearance),
        )
        .into_any_element()]
}

/// Integer slider bound to an OSD field; flashes the OSD on change.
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
            update_and_preview(app, cx, move |osd| write(osd, value));
        },
    )
}

fn osd_select(
    id: &'static str,
    label: &'static str,
    value: String,
    options: SelectOptions,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    write: impl Fn(&mut crate::VolumeOsdConfig, String) + 'static,
) -> Stateful<Div> {
    let write = std::rc::Rc::new(write);
    controls::select(
        id,
        value,
        options.row(label),
        app,
        window,
        cx,
        move |app, value, _, cx| {
            let value = value.to_string();
            let write = write.clone();
            update_and_preview(app, cx, move |osd| write(osd, value));
        },
    )
}

fn icon_options(values: &[(&str, &str, &str)]) -> SelectOptions {
    SelectOptions::new(
        values
            .iter()
            .map(|(value, label, icon)| SelectOption::new(*value, *label).icon(*icon))
            .collect(),
    )
}

/// Theme, the Custom theme's knobs, corner radius and size: the same set as
/// the microphone overlay's Appearance block.
fn appearance(
    osd: &crate::VolumeOsdConfig,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let theme = super::super::themes::theme_link(
        "volume-osd-theme",
        super::super::themes::Target::Volume,
        &osd.theme,
        window,
        cx,
    );
    let custom = osd.theme == "Custom";
    let mut fonts = app
        .snapshot
        .system_fonts
        .iter()
        .map(|f| SelectOption::new(f.family.clone(), f.family.clone()))
        .collect::<Vec<_>>();
    if !osd.text_font.is_empty()
        && !fonts.iter().any(|f| f.value.eq_ignore_ascii_case(&osd.text_font))
    {
        fonts.insert(
            0,
            SelectOption::new(osd.text_font.clone(), osd.text_font.clone()),
        );
    }
    // Hovering a font tries it on the OSD, which flashes to show it.
    let mut font_options = SelectOptions::new(fonts).on_preview(|app, value, _, cx| {
        update_and_preview(app, cx, |osd| osd.text_font = value.to_string());
    });
    font_options.searchable = true;
    let font = osd_select(
        "volume-osd-font",
        "Font",
        osd.text_font.clone(),
        font_options,
        app,
        window,
        cx,
        |osd, value| osd.text_font = value,
    );
    let weight = osd_slider(
        "volume-osd-weight",
        "Font weight",
        f64::from(osd.text_font_weight),
        100.,
        900.,
        100.,
        "",
        window,
        cx,
        |osd, value| osd.text_font_weight = value as u16,
    );
    let icon_style = osd_select(
        "volume-osd-icon-style",
        "Icon style",
        osd.icon_style.clone(),
        icon_options(&[
            ("Colored", "Colored", "pallete-2-linear"),
            ("Monochrome", "Monochrome", "ic-baseline-contrast"),
            ("SystemColor", "System color", "widget-linear"),
        ]),
        app,
        window,
        cx,
        |osd, value| osd.icon_style = value,
    );
    let background = osd_select(
        "volume-osd-background",
        "Background",
        osd.background_style.clone(),
        icon_options(&[("Dark", "Dark", "moon-linear"), ("Light", "Light", "sun-2-linear")]),
        app,
        window,
        cx,
        |osd, value| osd.background_style = value,
    );
    let background_opacity = osd_slider(
        "volume-osd-bg-opacity",
        "Background opacity",
        f64::from(osd.background_opacity),
        0.,
        100.,
        5.,
        "%",
        window,
        cx,
        |osd, value| osd.background_opacity = value as u8,
    );
    let border = form::setting_row(
        "Show border",
        None,
        controls::toggle(
            "volume-osd-border",
            osd.show_border,
            window,
            cx,
            |app, value, _, cx| update_and_preview(app, cx, |osd| osd.show_border = value),
        ),
        window,
        cx,
    );
    let opacity = osd_slider(
        "volume-osd-opacity",
        "Opacity",
        f64::from(osd.content_opacity),
        20.,
        100.,
        5.,
        "%",
        window,
        cx,
        |osd, value| osd.content_opacity = value as u8,
    );
    // The Custom theme's knobs open as more rows of the Appearance card.
    let custom_content = form::rows(
        vec![
            font.into_any_element(),
            weight.into_any_element(),
            icon_style.into_any_element(),
            background.into_any_element(),
            background_opacity.into_any_element(),
            border.into_any_element(),
            opacity.into_any_element(),
        ],
        cx,
    );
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
        .child(
            form::card(cx)
                .row(theme)
                .reveal("volume-osd-custom", custom, custom_content, window, cx)
                .reveal(
                    "volume-osd-radius-collapse",
                    supports_radius,
                    radius,
                    window,
                    cx,
                )
                .row(scale),
        )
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
