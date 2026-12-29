use super::{super::form, column};
use crate::settings_ui::{
    SettingsApp,
    controls::{self, SelectOption, SelectOptions},
};
use gpui::{prelude::*, *};

fn picker(
    source: bool,
    current: String,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let (id, label, first) = if source {
        (
            "duck-source",
            "Listen to",
            SelectOption::new("discord.exe", "Discord").icon("volume-loud-linear"),
        )
    } else {
        (
            "duck-target",
            "Turn down",
            SelectOption::new("", "Active app").icon("window-frame-linear"),
        )
    };
    let mut options = vec![first];
    for item in &app.snapshot.audio_apps {
        let Some(exe) = item
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
        else {
            continue;
        };
        if crate::is_own_executable_name(exe) || (source && exe.eq_ignore_ascii_case("discord.exe"))
        {
            continue;
        }
        options.push(
            SelectOption::new(item.key.clone(), item.name.clone())
                .group(if item.has_audio_session {
                    "Audio sessions"
                } else {
                    "Open apps"
                })
                .icon(if item.has_audio_session {
                    "volume-loud-linear"
                } else {
                    "window-frame-linear"
                }),
        );
    }
    if !options.iter().any(|o| o.value.as_ref() == current) {
        let name = std::path::Path::new(&current)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        options.push(
            SelectOption::new(current.clone(), name)
                .group("Saved app")
                .icon("window-frame-linear"),
        );
    }
    let mut options = SelectOptions::new(options).row(label);
    options.searchable = true;
    controls::select(
        id,
        current,
        options,
        app,
        window,
        cx,
        move |app, value, _, cx| {
            app.update_config(cx, |config| {
                let rule = &mut config.volume.ducking;
                if source {
                    rule.source = value.to_string()
                } else {
                    rule.target = value.to_string()
                }
            });
        },
    )
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let rule = app.snapshot.config.volume.ducking.clone();
    let toggle = controls::toggle(
        "smart-ducking",
        rule.enabled,
        window,
        cx,
        |app, on, _, cx| {
            app.update_config(cx, |c| c.volume.ducking.enabled = on);
        },
    );
    let source = picker(true, rule.source.clone(), app, window, cx);
    let target = picker(false, rule.target.clone(), app, window, cx);
    let depth = form::int_slider(
        "duck-depth",
        "Reduce volume by",
        rule.depth as f64,
        5.,
        95.,
        5.,
        "%",
        window,
        cx,
        |app, v, _, cx| {
            app.update_config(cx, |c| c.volume.ducking.depth = v as u8);
        },
    );
    let hold = form::int_slider(
        "duck-hold",
        "Hold after speech",
        rule.hold_ms as f64,
        100.,
        2000.,
        50.,
        " ms",
        window,
        cx,
        |app, v, _, cx| {
            app.update_config(cx, |c| c.volume.ducking.hold_ms = v as u16);
        },
    );
    let release = form::int_slider(
        "duck-release",
        "Fade back in",
        rule.release_ms as f64,
        100.,
        2000.,
        50.,
        " ms",
        window,
        cx,
        |app, v, _, cx| {
            app.update_config(cx, |c| c.volume.ducking.release_ms = v as u16);
        },
    );
    let detail = if rule.conflict() {
        "Choose two different apps. Ducking is paused."
    } else {
        "Detect speech locally in the source app. If app capture is unavailable, sustained sound also triggers ducking."
    };
    column()
        .pt(px(form::SECTION_GAP))
        .child(
            form::block()
                .child(form::section_heading("Smart ducking", cx))
                .child(
                    form::card(cx)
                        .row(form::setting_row(
                            "Lower volume during speech",
                            Some(detail),
                            toggle,
                            window,
                            cx,
                        ))
                        .row(source)
                        .row(target)
                        .row(depth)
                        .row(hold)
                        .row(release),
                ),
        )
        .into_any_element()
}
