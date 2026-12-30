//! Sounds tab (`src/gui/sections/sounds.rs`, `assets/styles/sounds.css`).
//! Shared by both modules: microphone mute sounds, the volume tick, and one
//! custom-file library in `sound_settings.custom_sounds` that both pick from.
use crate::settings_ui::{
    SettingsApp,
    anim::{self, Easing, Transition},
    assets::icon,
    color::{TRANSPARENT, lerp},
    controls::{self, ButtonKind, RangeOptions, SelectOption, SelectOptions},
    style,
};
use super::form;
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

const DEFAULT_SOUND_OPTION: &str = "__default__";

#[derive(Default)]
pub(crate) struct PreviewState {
    playing: Option<String>,
    // A previous completion must not clear a newer play of the same sound.
    generation: u64,
}

#[derive(Clone)]
struct LibraryRow {
    sound: crate::CustomSound,
    entering: bool,
    removing: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct State {
    pub preview: PreviewState,
    choosing_files: bool,
    library_initialized: bool,
    library: Vec<LibraryRow>,
}

/// The preview sink is shared; each page keeps its own playing flag.
#[derive(Clone, Copy)]
pub(crate) enum SoundContext {
    Sounds,
    HoldToMute,
    /// One tick stored in `config.volume.sound.mute_theme`.
    Volume,
}

impl SoundContext {
    fn preview(self, app: &mut SettingsApp) -> &mut PreviewState {
        match self {
            Self::Sounds => &mut app.sections.sounds.preview,
            Self::HoldToMute => &mut app.sections.hold_to_mute.preview,
            Self::Volume => &mut app.sections.volume.preview,
        }
    }
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let sounds = &app.snapshot.config.sound_settings;
    let sounds_enabled = sounds.enabled;
    let enabled = controls::toggle(
        "sounds-enabled",
        sounds_enabled,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.sound_settings.enabled = checked);
        },
    );
    let tick_enabled = controls::toggle(
        "volume-sounds-enabled",
        app.snapshot.config.volume.sound.enabled,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.volume.sound.enabled = checked);
        },
    );
    let volume = controls::range_row(
        "sounds-volume",
        f64::from(sounds.volume.min(100)),
        volume_options(format!("{}%", sounds.volume.min(100))),
        window,
        cx,
        |app, value, _, cx| {
            app.update_config(cx, |config| config.sound_settings.volume = value as u8);
        },
    );
    let mute = sound_picker(
        "sounds-mute",
        "Mute sound",
        true,
        SoundContext::Sounds,
        app,
        window,
        cx,
    );
    let unmute = sound_picker(
        "sounds-unmute",
        "Unmute sound",
        false,
        SoundContext::Sounds,
        app,
        window,
        cx,
    );
    let tick = sound_picker(
        "volume-sound-tick",
        "Volume change sound",
        true,
        SoundContext::Volume,
        app,
        window,
        cx,
    );
    let add = controls::button(
        "sounds-add",
        ButtonKind::Secondary,
        Some("plus-linear"),
        Some("Add sounds".into()),
        app.sections.sounds.choosing_files,
        window,
        cx,
        |app, _, _, cx| choose_files(app, cx),
    );
    let library = library(app, window, cx);
    let files = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .pl(px(form::ROW_PAD))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(style::group("Sound library", cx))
                        .child(style::desc(
                            "Custom sounds for both microphone and volume",
                            cx,
                        )),
                )
                .child(add),
        )
        .child(library);
    vec![
        form::block()
            .child(form::page_title("Sounds", None).mb(px(style::TITLE_GAP - form::TILE_GAP)))
            .child(form::section_heading("Microphone", cx))
            .child(
                form::card(cx)
                    .row(form::setting_row(
                        "Play mute and unmute sounds",
                        None,
                        enabled,
                        window,
                        cx,
                    ))
                    .reveal("sound-mute-row", sounds_enabled, mute, window, cx)
                    .reveal("sound-unmute-row", sounds_enabled, unmute, window, cx)
                    .reveal("sound-volume-row", sounds_enabled, volume, window, cx),
            )
            .into_any_element(),
        super::hold_to_mute::sound_section(app, window, cx),
        form::block()
            .pt(px(form::SECTION_GAP))
            .child(form::section_heading("Volume", cx))
            .child(
                form::card(cx)
                    .row(form::setting_row(
                        "Play a sound when the volume changes",
                        None,
                        tick_enabled,
                        window,
                        cx,
                    ))
                    .reveal(
                        "sound-tick-row",
                        app.snapshot.config.volume.sound.enabled,
                        tick,
                        window,
                        cx,
                    ),
            )
            .into_any_element(),
        form::block()
            .pt(px(form::SECTION_GAP))
            .child(files)
            .into_any_element(),
    ]
}

pub(crate) fn volume_options(label: String) -> RangeOptions {
    RangeOptions {
        min: 0.,
        max: 100.,
        step: 1.,
        label: "Volume".into(),
        value_label: label.into(),
        icon: Some("volume-loud-linear".into()),
    }
}

fn sound_options(
    mic: &crate::SoundSettings,
    volume_tick: bool,
    inherited_base: Option<&str>,
    current: Option<&str>,
) -> Vec<SelectOption> {
    let default = || {
        inherited_base.map(|base| {
            SelectOption::new(
                DEFAULT_SOUND_OPTION,
                format!("Default ({})", crate::sound_selection_label(base, mic)),
            )
        })
    };
    let option = |item: SelectOption| {
        let item = item.icon("volume-loud-linear");
        if inherited_base.is_some() {
            item
        } else {
            item.end_icon("play-bold")
        }
    };
    let custom = |sound: &crate::CustomSound| {
        option(
            SelectOption::new(
                crate::custom_sound_value(&sound.id),
                sound.original_file_name.clone(),
            )
            .group("Custom Sounds"),
        )
    };
    let ticks = if volume_tick {
        crate::volume_tick_sounds()
    } else {
        &[]
    };
    let group = if volume_tick {
        "Mute sounds"
    } else {
        "Built-in Sounds"
    };
    let mut builtins = ticks
        .iter()
        .map(|theme| (theme, "Ticks"))
        .chain(crate::sound_themes().iter().map(|theme| (theme, group)));
    let builtin = |(theme, group): (&crate::SoundTheme, &'static str)| {
        option(SelectOption::new(theme.id, theme.label).group(group))
    };
    let mut menu = std::iter::once_with(default)
        .flatten()
        .chain(mic.custom_sounds.iter().map(custom))
        .chain(builtins.clone().map(builtin));

    if let Some(value) = current {
        // Match select's first exact match, then first item. The preview
        // label has a different fallback when a file has disappeared.
        let selected = crate::custom_sound_from_selection(value, mic)
            .map(custom)
            .or_else(|| builtins.find(|(theme, _)| theme.id == value).map(builtin))
            .or_else(|| menu.next());
        return selected.into_iter().collect();
    }

    menu.collect()
}

/// Shared mute/unmute selector, with optional inherited Hold to Mute value,
/// preview and Reset. Only Sounds has independent actions in its option menu,
/// matching the original two tabs.
pub(crate) fn sound_picker(
    id: &'static str,
    title: &'static str,
    muted: bool,
    context: SoundContext,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let mic = &app.snapshot.config.sound_settings;
    let hold = &app.snapshot.config.hold_to_mute;
    let volume_tick = matches!(context, SoundContext::Volume);
    let inherited = matches!(context, SoundContext::HoldToMute);
    // Volume has one tick. It lives in `mute_theme`; unmute stays untouched.
    let base = if volume_tick {
        &app.snapshot.config.volume.sound.mute_theme
    } else if muted {
        &mic.mute_theme
    } else {
        &mic.unmute_theme
    };
    let override_theme = if muted {
        hold.mute_theme_override.as_ref()
    } else {
        hold.unmute_theme_override.as_ref()
    };
    let selection = if inherited {
        override_theme.unwrap_or(base)
    } else {
        base
    }
    .clone();
    let value = if inherited && override_theme.is_none() {
        DEFAULT_SOUND_OPTION.to_string()
    } else {
        selection.clone()
    };
    // The volume tick always previews at full sample volume, like playback.
    let playback_volume = if volume_tick {
        100
    } else if inherited {
        hold.volume_override.unwrap_or(mic.volume)
    } else {
        mic.volume
    }
    .min(100);
    let preview_title = if inherited {
        format!("Preview {title}")
    } else {
        format!("Preview {}", crate::sound_selection_label(base, mic))
    };
    let inherited_base = inherited.then(|| base.clone());
    let mut options = SelectOptions::lazy(move |app, current| {
        sound_options(
            &app.snapshot.config.sound_settings,
            volume_tick,
            inherited_base.as_deref(),
            current,
        )
    })
    .row(title);
    options.disabled = inherited && !hold.play_sounds;
    if !inherited {
        options = options.on_option_action(move |app, value, _, cx| {
            toggle_preview(app, context, value.to_string(), muted, playback_volume, cx);
        });
    }
    let select = controls::select(
        id,
        value,
        options,
        app,
        window,
        cx,
        move |app, value, _, cx| {
            app.update_config(cx, |config| {
                if volume_tick {
                    config.volume.sound.mute_theme = value.to_string();
                } else if inherited {
                    let value = (value.as_ref() != DEFAULT_SOUND_OPTION).then(|| value.to_string());
                    if muted {
                        config.hold_to_mute.mute_theme_override = value;
                    } else {
                        config.hold_to_mute.unmute_theme_override = value;
                    }
                } else if muted {
                    config.sound_settings.mute_theme = value.to_string();
                } else {
                    config.sound_settings.unmute_theme = value.to_string();
                }
            });
        },
    );
    let preview = preview_button(
        format!("{id}-preview"),
        preview_title,
        selection,
        muted,
        playback_volume,
        context,
        36.,
        app,
        window,
        cx,
    );
    // A card row: the select is the row, the preview button ends it. Hold to
    // mute goes back to the inherited sound through the "Default" option.
    div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .pr(px(10.))
        .child(div().flex_1().min_w_0().child(select))
        .child(preview)
}

fn preview_key(selection: &str, muted: bool) -> String {
    format!("{}:{selection}", if muted { "mute" } else { "unmute" })
}

fn preview_button(
    id: String,
    title: String,
    selection: String,
    muted: bool,
    volume: u8,
    context: SoundContext,
    size: f32,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let playing =
        context.preview(app).playing.as_deref() == Some(preview_key(&selection, muted).as_str());
    let p = app.palette;
    // The card-row icon button, as on hotkey rows: transparent until hovered,
    // a muted line icon. While playing the icon turns to an accent pause.
    let (_, hover, _) = controls::hover_tween(SharedString::from(id.clone()), window, cx);
    let fg = if playing { p.accent_text } else { p.muted };
    controls::button(
        id,
        ButtonKind::Icon,
        None,
        None,
        false,
        window,
        cx,
        move |app, _, _, cx| {
            toggle_preview(app, context, selection.clone(), muted, volume, cx);
        },
    )
    .w(px(size))
    .h(px(size))
    .bg(lerp(TRANSPARENT, p.surface_3, hover).hsla())
    .shadow(Vec::new())
    .tooltip(move |_, cx| controls::tooltip(title.clone(), cx))
    .child(
        svg()
            .path(icon(if playing { "pause-linear" } else { "play-linear" }))
            .size(px(18.))
            .text_color(fg.hsla()),
    )
}

fn clear_preview(state: &mut PreviewState) {
    state.playing = None;
    state.generation = state.generation.wrapping_add(1);
}

fn clear_all_previews(app: &mut SettingsApp) {
    clear_preview(&mut app.sections.sounds.preview);
    clear_preview(&mut app.sections.hold_to_mute.preview);
    clear_preview(&mut app.sections.volume.preview);
}

fn toggle_preview(
    app: &mut SettingsApp,
    context: SoundContext,
    selection: String,
    muted: bool,
    volume: u8,
    cx: &mut Context<SettingsApp>,
) {
    let key = preview_key(&selection, muted);
    let stop = context.preview(app).playing.as_ref() == Some(&key);
    if stop {
        crate::stop_preview_sound();
        clear_all_previews(app);
        cx.notify();
        return;
    }
    match crate::preview_sound(&selection, muted, volume) {
        Ok(duration_ms) => {
            clear_all_previews(app);
            let state = context.preview(app);
            state.playing = Some(key);
            let generation = state.generation;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(duration_ms))
                    .await;
                let _ = this.update(cx, |app, cx| {
                    let state = context.preview(app);
                    if state.generation == generation {
                        state.playing = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
        Err(error) => eprintln!("failed to preview sound: {error:?}"),
    }
}

fn choose_files(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app.sections.sounds.choosing_files {
        return;
    }
    app.sections.sounds.choosing_files = true;
    // rfd's synchronous Windows dialog and copying files run off the UI thread.
    let task = cx
        .background_executor()
        .spawn(async { crate::choose_custom_sounds() });
    cx.spawn(async move |this, cx| {
        let result = task.await;
        let _ = this.update(cx, |app, cx| {
            app.sections.sounds.choosing_files = false;
            match result {
                Ok(sounds) if !sounds.is_empty() => {
                    app.update_config(cx, |config| {
                        config.sound_settings.custom_sounds.extend(sounds)
                    });
                }
                Ok(_) => {}
                Err(error) => eprintln!("failed to add custom sounds: {error:?}"),
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

fn remove_sound(app: &mut SettingsApp, id: &str, cx: &mut Context<SettingsApp>) {
    app.update_config(cx, |config| {
        config
            .sound_settings
            .custom_sounds
            .retain(|sound| sound.id != id);
        let removed = format!("custom:{id}");
        if config.sound_settings.mute_theme == removed {
            config.sound_settings.mute_theme = "8bit".into();
        }
        if config.sound_settings.unmute_theme == removed {
            config.sound_settings.unmute_theme = "8bit".into();
        }
        if config.hold_to_mute.mute_theme_override.as_deref() == Some(&removed) {
            config.hold_to_mute.mute_theme_override = None;
        }
        if config.hold_to_mute.unmute_theme_override.as_deref() == Some(&removed) {
            config.hold_to_mute.unmute_theme_override = None;
        }
        if config.volume.sound.mute_theme == removed {
            config.volume.sound.mute_theme = "soft".into();
        }
        if config.volume.sound.unmute_theme == removed {
            config.volume.sound.unmute_theme = "soft".into();
        }
    });
}

const LIBRARY_TRANSITION_MS: u64 = 220;

fn sync_rows(sounds: &[crate::CustomSound], state: &mut State, now: Instant) -> Vec<LibraryRow> {
    use std::collections::HashMap;

    // Most frames only redraw an unchanged library. Compare paths verbatim:
    // Path equality would hide changes to separators and "." components.
    if state.library_initialized
        && state.library.len() == sounds.len()
        && state.library.iter().zip(sounds).all(|(row, sound)| {
            row.removing.is_none()
                && row.sound.id == sound.id
                && row.sound.original_file_name == sound.original_file_name
                && row.sound.path.as_os_str() == sound.path.as_os_str()
        })
    {
        return state.library.clone();
    }

    state.library.retain(|row| {
        !row.removing.is_some_and(|started| {
            now.duration_since(started) >= Duration::from_millis(LIBRARY_TRANSITION_MS)
        })
    });
    // Each ID has one row. The first occurrence wins, including on updates.
    let mut pending = HashMap::with_capacity(sounds.len());
    for sound in sounds {
        pending.entry(sound.id.as_str()).or_insert(sound);
    }
    for row in &mut state.library {
        if let Some(sound) = pending.remove(row.sound.id.as_str()) {
            row.sound = sound.clone();
            row.removing = None;
        } else if row.removing.is_none() {
            row.removing = Some(now);
        }
    }
    // Keep existing rows in place and append new IDs in configuration order.
    for sound in sounds {
        if pending.remove(sound.id.as_str()).is_some() {
            state.library.push(LibraryRow {
                sound: sound.clone(),
                entering: state.library_initialized,
                removing: None,
            });
        }
    }
    state.library_initialized = true;
    state.library.clone()
}

fn library(app: &mut SettingsApp, window: &mut Window, cx: &mut Context<SettingsApp>) -> Div {
    let sounds = &app.snapshot.config.sound_settings.custom_sounds;
    let rows = sync_rows(sounds, &mut app.sections.sounds, Instant::now());
    let count = rows.len();
    // One card, like the hotkey list; with no files there is no card at all.
    let mut library = div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(14.))
        .when(count > 0, |this| this.bg(app.palette.surface_2.hsla()));
    for (index, row) in rows.into_iter().enumerate() {
        let config = &app.snapshot.config;
        let key = format!("custom:{}", row.sound.id);
        let mut uses = Vec::new();
        for (selection, label) in [
            (Some(config.sound_settings.mute_theme.as_str()), "Mute"),
            (Some(config.sound_settings.unmute_theme.as_str()), "Unmute"),
            (
                config.hold_to_mute.mute_theme_override.as_deref(),
                "Hold mute",
            ),
            (
                config.hold_to_mute.unmute_theme_override.as_deref(),
                "Hold unmute",
            ),
            (
                Some(config.volume.sound.mute_theme.as_str()),
                "Volume change",
            ),
        ] {
            if selection == Some(key.as_str()) {
                uses.push(label);
            }
        }
        let usage = if uses.is_empty() {
            "Unused".to_string()
        } else {
            uses.join(", ")
        };
        let id = format!("sounds-file-{}", row.sound.id);
        let progress = anim::tween_from(
            window,
            cx,
            SharedString::from(format!("{id}-presence")),
            if row.entering { 0. } else { 1. },
            if row.removing.is_some() { 0. } else { 1. },
            Transition::new(LIBRARY_TRANSITION_MS, Easing::Ease),
        );
        let preview = preview_button(
            format!("{id}-preview"),
            format!("Preview {}", row.sound.original_file_name),
            format!("custom:{}", row.sound.id),
            true,
            app.snapshot.config.sound_settings.volume.min(100),
            SoundContext::Sounds,
            36.,
            app,
            window,
            cx,
        );
        let p = app.palette;
        let (_, hover, _) =
            controls::hover_tween(SharedString::from(format!("{id}-remove")), window, cx);
        let fg = lerp(p.muted, p.danger, hover).hsla();
        let remove_title = format!("Remove {}", row.sound.original_file_name);
        let remove = controls::button(
            format!("{id}-remove"),
            ButtonKind::Icon,
            None,
            None,
            row.removing.is_some(),
            window,
            cx,
            move |app, _, _, cx| remove_sound(app, &row.sound.id, cx),
        )
        .w(px(36.))
        .h(px(36.))
        .bg(lerp(TRANSPARENT, p.surface_3, hover).hsla())
        .shadow(Vec::new())
        .text_color(fg)
        .tooltip(move |_, cx| controls::tooltip(remove_title.clone(), cx))
        .child(
            svg()
                .path(icon("trash-bin-trash-linear"))
                .size(px(18.))
                .text_color(fg),
        );
        library = library.child(
            div()
                .w_full()
                .h(px(form::ROW_HEIGHT * progress))
                .flex_shrink_0()
                .overflow_hidden()
                .opacity(progress)
                .child(
                    div()
                        .w_full()
                        .h(px(form::ROW_HEIGHT))
                        .py(px(10.))
                        .pl(px(form::ROW_PAD))
                        .pr(px(10.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .when(index + 1 < count, |this| {
                            this.border_b_1().border_color(p.border.hsla())
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .font_weight(FontWeight(600.))
                                .line_height(relative(1.25))
                                .flex()
                                .flex_col()
                                .child(div().truncate().child(row.sound.original_file_name))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(p.muted.hsla())
                                        .child(usage),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .min_h(px(42.))
                                .child(preview)
                                .child(remove),
                        ),
                ),
        );
    }
    library
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SOUND_OPTION, Duration, Instant, State, sound_options, sync_rows};
    use crate::{CustomSound, SoundSettings};

    fn sound(id: &str, file: &str) -> CustomSound {
        CustomSound {
            id: id.into(),
            path: file.into(),
            original_file_name: file.into(),
        }
    }

    #[test]
    fn closed_picker_matches_the_first_selected_or_fallback_menu_item() {
        let mut mic = SoundSettings::default();
        for library in [
            vec![],
            vec![
                sound("a", "first.wav"),
                sound("a", "duplicate.wav"),
                sound("", "empty-id.wav"),
                sound("z", "last.wav"),
            ],
        ] {
            mic.custom_sounds = library;
            for (tick, base) in [(false, None), (true, None), (false, Some("custom:a"))] {
                let menu = sound_options(&mic, tick, base, None);
                let missing = ["custom:missing", "bad", "soft", DEFAULT_SOUND_OPTION];
                for value in menu.iter().map(|o| o.value.as_ref()).chain(missing) {
                    let expected = menu
                        .iter()
                        .find(|o| o.value.as_ref() == value)
                        .unwrap_or(&menu[0]);
                    let closed = sound_options(&mic, tick, base, Some(value));
                    assert_eq!(closed.as_slice(), std::slice::from_ref(expected), "{value}");
                }
            }
        }
    }

    #[test]
    fn menu_preserves_default_duplicates_ticks_and_preview_actions() {
        let mic = SoundSettings {
            custom_sounds: vec![sound("a", "one.wav"), sound("a", "two.wav")],
            ..Default::default()
        };
        let hold = sound_options(&mic, false, Some("custom:a"), None);
        assert_eq!(hold[0].value.as_ref(), DEFAULT_SOUND_OPTION);
        assert_eq!(hold[0].label.as_ref(), "Default (one.wav)");
        assert!(hold[0].icon.is_none());
        assert_eq!(hold[1].label.as_ref(), "one.wav");
        assert_eq!(hold[2].label.as_ref(), "two.wav");
        assert_eq!(hold[3].group_label.as_deref(), Some("Built-in Sounds"));
        assert!(hold.iter().all(|o| o.end_icon.is_none()));

        let tick = sound_options(&mic, true, None, None);
        assert_eq!(tick[0].group_label.as_deref(), Some("Custom Sounds"));
        assert_eq!(tick[2].group_label.as_deref(), Some("Ticks"));
        assert_eq!(
            tick.last().unwrap().group_label.as_deref(),
            Some("Mute sounds")
        );
        assert!(
            tick.iter()
                .all(|o| o.end_icon.as_deref() == Some("play-bold"))
        );
    }

    #[test]
    fn keeps_row_order_and_uses_the_first_sound_per_id() {
        let mut state = State::default();
        let now = Instant::now();
        let initial = [sound("a", "a"), sound("a", "ignored"), sound("b", "b")];
        let rows = sync_rows(&initial, &mut state, now);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].sound, initial[0]);
        assert!(rows.iter().all(|row| !row.entering));

        let next = [
            sound("c", "c"),
            sound("b", "b"),
            sound("a", "updated"),
            sound("a", "ignored"),
            sound("d", "d"),
            sound("c", "ignored"),
        ];
        let rows = sync_rows(&next, &mut state, now);
        assert_eq!(rows.len(), 4);
        for (row, index) in rows.iter().zip([2, 1, 0, 4]) {
            assert_eq!(row.sound, next[index]);
            assert!(row.removing.is_none());
        }
        assert!(!rows[0].entering && !rows[1].entering);
        assert!(rows[2].entering && rows[3].entering);
    }

    #[test]
    fn empty_first_render_still_animates_additions_and_refreshes_metadata() {
        let mut state = State::default();
        let now = Instant::now();
        assert!(sync_rows(&[], &mut state, now).is_empty());
        let sounds = [sound("a", "a")];
        assert!(sync_rows(&sounds, &mut state, now)[0].entering);
        let mut changed = [sound("a", "renamed")];
        for _ in 0..2 {
            let rows = sync_rows(&changed, &mut state, now);
            assert_eq!(rows[0].sound, changed[0]);
            assert!(rows[0].entering);
        }
        changed[0].path = "./renamed".into();
        let rows = sync_rows(&changed, &mut state, now);
        assert_eq!(rows[0].sound.path.as_os_str(), "./renamed");
    }

    #[test]
    fn return_cancels_removal_until_expiry_then_appends_as_new() {
        let mut state = State::default();
        let now = Instant::now();
        let sounds = [sound("a", "a"), sound("b", "b")];
        sync_rows(&sounds, &mut state, now);
        let rows = sync_rows(&sounds[1..], &mut state, now);
        assert_eq!(rows[0].removing, Some(now));
        let before = now + Duration::from_millis(219);
        let rows = sync_rows(&sounds[1..], &mut state, before);
        assert_eq!(rows[0].removing, Some(now));
        let rows = sync_rows(&sounds, &mut state, before);
        assert_eq!(rows[0].sound, sounds[0]);
        assert!(rows[0].removing.is_none());
        assert!(!rows[0].entering);

        sync_rows(&sounds[1..], &mut state, before);
        let rows = sync_rows(&sounds, &mut state, before + Duration::from_millis(220));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].sound, sounds[1]);
        assert_eq!(rows[1].sound, sounds[0]);
        assert!(rows[1].entering);
        assert!(rows[1].removing.is_none());

        let later = now + Duration::from_secs(1);
        assert_eq!(sync_rows(&[], &mut state, later).len(), 2);
        assert!(sync_rows(&[], &mut state, later + Duration::from_millis(220)).is_empty());
    }
}
