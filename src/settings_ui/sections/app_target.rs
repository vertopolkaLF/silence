//! Application targets shared by the hotkey and overlay action editors.
use crate::{
    settings_ui::controls::{SelectOption, SelectOptions},
    volume_sessions::SelectableApp,
};
use gpui::SharedString;

pub(super) fn options(current: &SharedString, saved_name: Option<String>) -> SelectOptions {
    let current = current.clone();
    let mut options = SelectOptions::lazy(move |app, trigger| {
        app_options(
            &app.snapshot.audio_apps,
            trigger.unwrap_or(&current),
            saved_name.as_deref(),
            trigger.is_some(),
        )
    });
    options.searchable = true;
    options
}

fn running_app(app: &SelectableApp) -> SelectOption {
    let (group, icon, detail) = if app.has_audio_session {
        ("Playing audio", "volume-loud-linear", "Audio session active")
    } else {
        ("Open apps", "window-frame-linear", "Visible window")
    };
    SelectOption::new(app.key.clone(), app.name.clone())
        .group(group)
        .detail(detail)
        .icon(icon)
}

fn app_options(
    apps: &[SelectableApp],
    current: &str,
    saved_name: Option<&str>,
    trigger_only: bool,
) -> Vec<SelectOption> {
    let active = || {
        SelectOption::new("", "Active app")
            .detail("Currently focused window")
            .icon("window-frame-linear")
    };
    let saved = || {
        let label = saved_name
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                crate::volume_sessions::app_display_name_for_path(std::path::Path::new(current))
            });
        SelectOption::new(current.to_owned(), label)
            .group("Saved app")
            .detail("Not currently running")
            .icon("window-frame-linear")
    };

    // Match the first exact value in menu order, including the leading empty key.
    let selected = if current.is_empty() {
        None
    } else {
        apps.iter().find(|app| app.key == current)
    };
    let missing = selected.is_none() && !current.trim().is_empty();
    if trigger_only {
        return vec![match selected {
            Some(app) => running_app(app),
            None if missing => saved(),
            None => active(),
        }];
    }

    let mut options = Vec::with_capacity(1 + apps.len() + usize::from(missing));
    options.push(active());
    options.extend(apps.iter().map(running_app));
    if missing {
        options.push(saved());
    }
    options
}

#[cfg(test)]
mod tests {
    use super::{SelectOption, SelectableApp, app_options};

    fn app(key: &str, name: &str, has_audio_session: bool) -> SelectableApp {
        SelectableApp {
            key: key.into(),
            name: name.into(),
            path: None,
            has_audio_session,
        }
    }

    #[test]
    fn empty_or_unmatched_blank_target_defaults_to_active_app() {
        let apps = [app("", "Duplicate", true), app("other", "Other", false)];
        let active = SelectOption::new("", "Active app")
            .detail("Currently focused window")
            .icon("window-frame-linear");
        for current in ["", "  "] {
            let menu = app_options(&apps, current, Some("Stale"), false);
            assert_eq!(menu.len(), 3);
            assert_eq!(menu[0], active);
            assert_eq!(app_options(&apps, current, None, true), [active.clone()]);
        }
    }

    #[test]
    fn first_exact_key_wins_and_menu_keeps_duplicate_names_and_keys() {
        let apps = [
            app("Player", "Music", true),
            app("player", "Music", false),
            app("player", "Duplicate", true),
        ];
        let menu = app_options(&apps, "player", Some("Stale"), false);
        assert_eq!(menu.len(), 4);
        assert_eq!(
            menu[1],
            SelectOption::new("Player", "Music")
                .group("Playing audio")
                .detail("Audio session active")
                .icon("volume-loud-linear")
        );
        assert_eq!(
            menu[2],
            SelectOption::new("player", "Music")
                .group("Open apps")
                .detail("Visible window")
                .icon("window-frame-linear")
        );
        assert_eq!(menu[3].label.as_ref(), "Duplicate");
        for (key, index) in [("Player", 1), ("player", 2)] {
            assert_eq!(
                app_options(&apps, key, Some("Stale"), true),
                [menu[index].clone()]
            );
        }
    }

    #[test]
    fn missing_target_uses_saved_name_or_executable_stem_until_it_appears() {
        let key = "<missing>/Player.exe";
        let apps = [app("other", "Player", true), app(key, "Running", false)];
        let cases = [
            (Some("Saved"), "Saved"),
            (Some(" "), "Player"),
            (None, "Player"),
        ];
        for (name, label) in cases {
            let pending = &apps[..1];
            let saved = SelectOption::new(key, label)
                .group("Saved app")
                .detail("Not currently running")
                .icon("window-frame-linear");
            let menu = app_options(pending, key, name, false);
            assert_eq!(menu.len(), 3);
            assert_eq!(menu[2], saved);
            assert_eq!(app_options(pending, key, name, true), [saved]);

            let menu = app_options(&apps, key, name, false);
            assert_eq!(menu.len(), 3);
            assert_eq!(menu[2].label.as_ref(), "Running");
            assert_eq!(app_options(&apps, key, name, true), [menu[2].clone()]);
        }
    }
}
