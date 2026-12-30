use super::{super::form, column};
use crate::settings_ui::{
    SettingsApp,
    controls::{self, SelectOption, SelectOptions},
};
use crate::volume_sessions::SelectableApp;
use gpui::{prelude::*, *};

fn app_options(
    apps: &[SelectableApp],
    source: bool,
    current: &str,
    trigger_only: bool,
) -> Vec<SelectOption> {
    let first = if source {
        SelectOption::new("discord.exe", "Discord").icon("volume-loud-linear")
    } else {
        SelectOption::new("", "Active app").icon("window-frame-linear")
    };
    let mut items = apps.iter().filter_map(|item| {
        // A closed picker only needs the first eligible exact match.
        if trigger_only && item.key != current {
            return None;
        }
        let exe = item.path.as_ref()?.file_name()?.to_str()?;
        if crate::is_own_executable_name(exe) || (source && exe.eq_ignore_ascii_case("discord.exe"))
        {
            return None;
        }
        Some(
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
        )
    });
    let saved = || {
        let name = std::path::Path::new(current)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        SelectOption::new(current.to_owned(), name)
            .group("Saved app")
            .icon("window-frame-linear")
    };
    if trigger_only {
        return vec![if first.value.as_ref() == current {
            first
        } else {
            items.next().unwrap_or_else(saved)
        }];
    }
    let mut options = vec![first];
    options.extend(items);
    if !options.iter().any(|o| o.value.as_ref() == current) {
        options.push(saved());
    }
    options
}

fn picker(
    source: bool,
    current: String,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let (id, label) = if source {
        ("duck-source", "Listen to")
    } else {
        ("duck-target", "Turn down")
    };
    let current = SharedString::from(current);
    let saved = current.clone();
    let mut options = SelectOptions::lazy(move |app, trigger| {
        app_options(
            &app.snapshot.audio_apps,
            source,
            trigger.unwrap_or(&saved),
            trigger.is_some(),
        )
    })
    .row(label);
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

#[cfg(test)]
mod tests {
    use super::{SelectOption, SelectableApp, app_options};

    fn app(key: &str, name: &str, path: Option<&str>, session: bool) -> SelectableApp {
        SelectableApp {
            key: key.into(),
            name: name.into(),
            path: path.map(Into::into),
            has_audio_session: session,
        }
    }

    #[test]
    fn trigger_matches_first_eligible_row_as_apps_arrive() {
        let key = r"C:\Music\Player.exe";
        let apps = [
            app(key, "No path", None, false),
            app("other", "Other", Some("other.exe"), false),
            app(key, "Player session", Some(key), true),
            app(key, "Duplicate", Some(key), false),
        ];
        for source in [true, false] {
            for count in 0..=apps.len() {
                let apps = &apps[..count];
                let menu = app_options(apps, source, key, false);
                let trigger = app_options(apps, source, key, true);
                let selected = menu.iter().find(|o| o.value.as_ref() == key).unwrap();
                assert_eq!(trigger, [selected.clone()]);
                let expected = if count < 3 {
                    SelectOption::new(key, "Player")
                        .group("Saved app")
                        .icon("window-frame-linear")
                } else {
                    SelectOption::new(key, "Player session")
                        .group("Audio sessions")
                        .icon("volume-loud-linear")
                };
                assert_eq!(selected, &expected);
                if count == 4 {
                    assert_eq!(menu.len(), 4);
                    assert_eq!(menu[3].label.as_ref(), "Duplicate");
                }
            }
        }
    }

    #[test]
    fn builtins_win_and_only_target_lists_discord() {
        let key = r"C:\Apps\DiScOrD.EXE";
        let own = std::env::current_exe().unwrap();
        let apps = [
            app("discord.exe", "Duplicate", Some("other.exe"), true),
            app("", "Duplicate", Some("other.exe"), false),
            app(key, "Discord session", Some(key), true),
            app("own", "Self", own.to_str(), false),
        ];
        for (source, value, label) in [(true, "discord.exe", "Discord"), (false, "", "Active app")]
        {
            for apps in [&apps[..0], &apps[..]] {
                let menu = app_options(apps, source, value, false);
                assert_eq!(menu[0].label.as_ref(), label);
                assert_eq!(app_options(apps, source, value, true), [menu[0].clone()]);
                assert!(!menu.iter().any(|o| o.value.as_ref() == "own"));
            }
            let menu = app_options(&apps, source, key, false);
            let last = menu.last().unwrap();
            assert_eq!(app_options(&apps, source, key, true), [last.clone()]);
            assert_eq!(
                last.group_label.as_deref(),
                Some(if source {
                    "Saved app"
                } else {
                    "Audio sessions"
                })
            );
        }
    }
}
