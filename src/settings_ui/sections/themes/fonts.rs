//! Only the settings process enumerates families. Overlay configs carry names.
use super::{SettingsApp, Target, controls, form};
use crate::gpui_overlay::{fonts::FAMILIES, theme::THEMES};
use controls::{SelectOption, SelectOptions};
use gpui::{prelude::*, *};
use std::rc::Rc;

fn option(name: &str) -> SelectOption {
    let family = SharedString::from(name.to_owned());
    let mut item = SelectOption::new(family.clone(), family.clone());
    item.value_font = Some(family);
    item
}

fn catalogue(names: Vec<String>) -> Rc<Vec<SelectOption>> {
    let mut options = vec![SelectOption::new("", "Theme default")];
    options.extend(FAMILIES.iter().map(|name| option(name).group("Bundled")));
    // GPUI includes our private settings subsets in all_font_names too.
    for name in names {
        if name.is_empty()
            || name.starts_with('@')
            || name.starts_with("Bricolage Grotesque Welcome")
            || matches!(
                name.as_str(),
                "Bricolage Grotesque" | "Bricolage Grotesque Display" | "Plus Jakarta Sans"
            )
            || FAMILIES.iter().any(|f| f.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        options.push(option(&name).group("Windows"));
    }
    Rc::new(options)
}

fn picker_options(catalogue: &Rc<Vec<SelectOption>>, value: &str) -> Rc<Vec<SelectOption>> {
    let mut items = Rc::clone(catalogue);
    if !items.iter().any(|item| item.value.as_ref() == value) {
        // A missing family belongs only to this picker, never to the cached catalogue.
        Rc::make_mut(&mut items).push(
            SelectOption::new(value.to_owned(), format!("{value} (unavailable)"))
                .group("Unavailable"),
        );
    }
    items
}

#[derive(Clone, Copy)]
enum Role {
    Mic,
    Main,
    Artist,
}

impl Role {
    fn current(self, config: &crate::Config) -> Option<&str> {
        let osd = &config.volume.osd;
        let pair = osd.theme_fonts.get(&osd.theme);
        match self {
            Self::Mic => config
                .overlay
                .theme_fonts
                .get(&config.overlay.theme)
                .map(String::as_str),
            Self::Main => pair?.main.as_deref(),
            Self::Artist => pair?.secondary.as_deref(),
        }
    }

    fn set(self, config: &mut crate::Config, theme: &str, family: Option<String>) {
        if matches!(self, Self::Mic) {
            let map = &mut config.overlay.theme_fonts;
            if let Some(name) = family {
                map.insert(theme.into(), name);
            } else {
                map.remove(theme);
            }
            return;
        }
        let map = &mut config.volume.osd.theme_fonts;
        let pair = map.entry(theme.into()).or_default();
        if matches!(self, Self::Main) {
            pair.main = family;
        } else {
            pair.secondary = family;
        }
        if pair.main.is_none() && pair.secondary.is_none() {
            map.remove(theme);
        }
    }

    fn picker(
        self,
        app: &mut SettingsApp,
        window: &mut Window,
        cx: &mut Context<SettingsApp>,
    ) -> Stateful<Div> {
        let (id, label) = match self {
            Self::Mic => ("mic-font", "Main font"),
            Self::Main => ("volume-font", "Main font"),
            Self::Artist => ("artist-font", "Secondary font · Artist"),
        };
        let value = self
            .current(&app.snapshot.config)
            .unwrap_or_default()
            .to_owned();
        let mut options = if app.open_select.as_deref() == Some(id) {
            let catalogue_items = app
                .sections
                .themes
                .font_options
                .get_or_insert_with(|| catalogue(cx.text_system().all_font_names()));
            SelectOptions::shared(picker_options(catalogue_items, &value))
        } else if value.is_empty() {
            SelectOptions::new(vec![SelectOption::new("", "Theme default")])
        } else {
            SelectOptions::new(vec![option(&value)])
        }
        .row(label);
        options.searchable = true;
        controls::select(
            id,
            value,
            options,
            app,
            window,
            cx,
            move |app, value, _, cx| {
                app.update_config(cx, |config| {
                    let theme = match self {
                        Self::Mic => config.overlay.theme.clone(),
                        _ => config.volume.osd.theme.clone(),
                    };
                    self.set(
                        config,
                        &theme,
                        (!value.is_empty()).then(|| value.to_string()),
                    );
                });
            },
        )
    }
}

pub(super) fn rows(
    app: &mut SettingsApp,
    target: Target,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let (id, roles): (_, &'static [Role]) = match target {
        Target::Microphone => ("mic-fonts-all", &[Role::Mic]),
        Target::Volume => ("volume-fonts-all", &[Role::Main, Role::Artist]),
    };
    let mut rows = div().flex().flex_col().flex_shrink_0();
    for role in roles {
        rows = rows.child(role.picker(app, window, cx));
    }
    let apply = controls::button(
        id,
        controls::ButtonKind::Tonal,
        None,
        Some("Apply to all themes".into()),
        false,
        window,
        cx,
        move |app, _, _, cx| {
            app.update_config(cx, |config| {
                for role in roles {
                    let family = role.current(config).map(str::to_owned);
                    for (theme, _) in THEMES {
                        role.set(config, theme, family.clone());
                    }
                }
            });
        },
    );
    rows.child(
        div()
            .flex()
            .justify_end()
            .px(px(form::ROW_PAD))
            .py(px(8.))
            .child(apply),
    )
}

#[cfg(test)]
mod tests {
    use super::{FAMILIES, Rc, Role, catalogue, picker_options};

    #[test]
    fn picker_options_keep_unavailable_families_out_of_the_shared_catalogue() {
        let items = catalogue(vec!["Georgia".into()]);
        let len = items.len();
        for value in ["", FAMILIES[0], "Georgia"] {
            assert!(Rc::ptr_eq(&items, &picker_options(&items, value)));
        }
        for value in ["Missing", "Another"] {
            let options = picker_options(&items, value);
            assert_eq!(options.len(), len + 1);
            assert_eq!(&options[..len], items.as_slice());
            let missing = &options[len];
            assert_eq!(missing.value.as_ref(), value);
            assert_eq!(missing.label.as_ref(), format!("{value} (unavailable)"));
            assert_eq!(missing.group_label.as_deref(), Some("Unavailable"));
        }
        assert_eq!(items.len(), len);
    }

    #[test]
    fn overlay_font_catalogue_excludes_private_subsets_and_duplicate_names() {
        let items = catalogue(
            [
                "INTER",
                "Georgia",
                "Plus Jakarta Sans",
                "@Vertical",
                "Bricolage Grotesque Welcome Logo",
            ]
            .map(String::from)
            .to_vec(),
        );
        assert_eq!(items.len(), FAMILIES.len() + 2);
        assert_eq!(items.last().unwrap().value.as_ref(), "Georgia");
        assert!(crate::gpui_overlay::fonts::embedded("Georgia").is_none());
        for name in FAMILIES {
            assert!(crate::gpui_overlay::fonts::embedded(name).is_some());
        }
    }

    #[test]
    fn overlay_font_config_round_trip_and_reset() {
        let mut config = crate::Config::default();
        let legacy = serde_json::to_string(&config).unwrap();
        assert!(!legacy.contains("theme_fonts"));
        config = serde_json::from_str(&legacy).unwrap();
        let theme = config.volume.osd.theme.clone();
        let mic = config.overlay.theme.clone();
        Role::Mic.set(&mut config, &mic, Some("Consolas".into()));
        Role::Main.set(&mut config, &theme, Some("Anton".into()));
        Role::Artist.set(&mut config, &theme, Some("Georgia".into()));
        config = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(Role::Mic.current(&config), Some("Consolas"));
        assert_eq!(Role::Main.current(&config), Some("Anton"));
        assert_eq!(
            crate::volume_osd_style(&config.volume)
                .fonts
                .secondary
                .as_deref(),
            Some("Georgia")
        );
        Role::Main.set(&mut config, &theme, None);
        assert_eq!(Role::Artist.current(&config), Some("Georgia"));
        Role::Artist.set(&mut config, &theme, None);
        Role::Mic.set(&mut config, &mic, None);
        assert!(config.volume.osd.theme_fonts.is_empty());
        assert!(config.overlay.theme_fonts.is_empty());
    }
}
