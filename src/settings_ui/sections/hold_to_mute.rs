//! Mic muting controls and the hold-specific overrides on the Sounds page.
use super::{
    form,
    sounds::{self, PreviewState, SoundContext},
};
use crate::settings_ui::{
    HotkeyModalRequest, SettingsApp,
    controls::{self, ButtonKind, SelectOptions},
    shell::nav::SettingsTab,
    style,
};
use gpui::{prelude::*, *};

#[derive(Default)]
pub(crate) struct State {
    pub preview: PreviewState,
}

fn sound_link(
    id: &'static str,
    section: &'static str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    controls::button(
        id,
        ButtonKind::Secondary,
        Some("music-note-2-linear"),
        Some("Sounds".into()),
        false,
        window,
        cx,
        move |app, _, _, cx| {
            app.nav.select_section(SettingsTab::Sounds, section);
            cx.notify();
        },
    )
}

pub(crate) fn muting(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let indicator = controls::select(
        "mic-indicator-device",
        app.snapshot.config.advanced.indicator_device.clone(),
        SelectOptions::new(super::devices::indicator_device_options(
            &app.snapshot.devices,
            &app.snapshot.config.hotkeys,
            &app.snapshot.config.advanced.indicator_device,
            &app.snapshot.config.advanced.audio_device_name_display,
        ))
        .row("Microphone for tray and overlay"),
        app,
        window,
        cx,
        |app, value, _, cx| {
            app.update_config(cx, |c| c.advanced.indicator_device = value.to_string())
        },
    );
    let zero = controls::toggle(
        "mic-volume-zero",
        app.snapshot.config.advanced.set_mic_volume_to_zero_on_mute,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |c| c.advanced.set_mic_volume_to_zero_on_mute = checked)
        },
    );
    form::block()
        .child(
            form::page_title(
                "Microphone",
                Some(sound_link("mic-sounds", "sounds-overview", window, cx).into_any_element()),
            )
            .mb(px(style::TITLE_GAP - form::TILE_GAP)),
        )
        .child(form::section_heading("Muting", cx))
        .child(
            form::card(cx)
                .row(indicator)
                .row(form::setting_row(
                    "Set microphone volume to 0 when muting",
                    Some("Turn on if some apps still hear you while muted"),
                    zero,
                    window,
                    cx,
                )),
        )
        .into_any_element()
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let hold = app.snapshot.config.hold_to_mute.clone();
    let configure = controls::button(
        "hold-configure-hotkeys",
        ButtonKind::Secondary,
        Some("keyboard-linear"),
        Some("Configure hotkeys".into()),
        false,
        window,
        cx,
        |app, _, _, cx| {
            app.pending_hotkey_modal_after_nav = Some(HotkeyModalRequest::Add {
                preset_action: Some(crate::HotkeyAction::HoldToMute),
            });
            app.open_select = None;
            app.nav.select(SettingsTab::Hotkeys);
            cx.notify();
        },
    );
    let overlay = controls::toggle(
        "hold-show-overlay",
        hold.show_overlay,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.hold_to_mute.show_overlay = checked)
        },
    );
    let options = form::card(cx).row(form::setting_row(
        "Show overlay",
        Some("The overlay appears while the key is held."),
        overlay,
        window,
        cx,
    ));
    vec![
        form::block()
            .pt(px(form::SECTION_GAP))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .px(px(form::ROW_PAD))
                    .child(style::group("Hold to mute", cx))
                    .child(configure),
            )
            .child(options.row(form::setting_row(
                "Mute and unmute sounds",
                None,
                sound_link("hold-sounds", "sounds-hold", window, cx),
                window,
                cx,
            )))
            .into_any_element(),
    ]
}

pub(crate) fn sound_section(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let hold = app.snapshot.config.hold_to_mute.clone();
    let play = controls::toggle(
        "hold-play-sounds",
        hold.play_sounds,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |config| config.hold_to_mute.play_sounds = checked)
        },
    );
    if !hold.play_sounds
        && app
            .open_select
            .as_deref()
            .is_some_and(|id| matches!(id, "hold-mute" | "hold-unmute"))
    {
        app.open_select = None;
    }
    let sounds_config = &app.snapshot.config.sound_settings;
    let volume = hold
        .volume_override
        .unwrap_or(sounds_config.volume)
        .min(100);
    let volume_label = if hold.volume_override.is_some() {
        format!("{volume}%")
    } else {
        format!("Default ({}%)", sounds_config.volume.min(100))
    };
    let range = controls::range_row(
        "hold-volume",
        f64::from(volume),
        sounds::volume_options(volume_label),
        window,
        cx,
        |app, value, _, cx| {
            app.update_config(cx, |config| {
                config.hold_to_mute.volume_override = Some(value as u8)
            })
        },
    );
    let reset = controls::button(
        "hold-volume-reset",
        ButtonKind::Tonal,
        None,
        Some("Reset".into()),
        hold.volume_override.is_none(),
        window,
        cx,
        |app, _, _, cx| app.update_config(cx, |config| config.hold_to_mute.volume_override = None),
    )
    // Same corners as the bar it ends.
    .rounded(px(10.));
    let mute = sounds::sound_picker(
        "hold-mute",
        "Mute sound",
        true,
        SoundContext::HoldToMute,
        app,
        window,
        cx,
    );
    let unmute = sounds::sound_picker(
        "hold-unmute",
        "Unmute sound",
        false,
        SoundContext::HoldToMute,
        app,
        window,
        cx,
    );
    form::block()
        .pt(px(form::SECTION_GAP))
        .child(form::section_heading("Hold to mute", cx))
        .child(
            form::card(cx)
                .row(form::setting_row(
                    "Play sounds while holding",
                    Some("Use the microphone defaults or choose separate sounds."),
                    play,
                    window,
                    cx,
                ))
                .reveal("hold-mute-row", hold.play_sounds, mute, window, cx)
                .reveal("hold-unmute-row", hold.play_sounds, unmute, window, cx)
                .reveal(
                    "hold-volume-row",
                    hold.play_sounds,
                    range.pr(px(10.)).child(reset.px(px(14.))),
                    window,
                    cx,
                ),
        )
        .into_any_element()
}
