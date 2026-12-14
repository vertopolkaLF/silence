//! Auto mute tab: the same toggle rows as every other page.
use super::form;
use crate::settings_ui::{
    SettingsApp,
    anim::{self, UI},
    controls::{self, NumericInput, TextInput, TextInputEvent, TextInputOptions},
    style,
};
use gpui::{prelude::*, *};

const MIN_MINUTES: u16 = 1;
const MAX_MINUTES: u16 = 1440;
const MIN_SECONDS: u16 = 1;
const MAX_SECONDS: u16 = 120;

#[derive(Default)]
pub(crate) struct State {
    minutes: String,
    backing_minutes: Option<u16>,
    input: Option<Entity<TextInput>>,
    focused: bool,
    seconds: String,
    backing_seconds: Option<u16>,
    seconds_input: Option<Entity<TextInput>>,
    seconds_focused: bool,
}

fn apply_minutes(app: &mut SettingsApp, value: &str, cx: &mut Context<SettingsApp>) {
    if let Ok(value) = value.parse::<u16>()
        && (MIN_MINUTES..=MAX_MINUTES).contains(&value)
    {
        app.sections.auto_mute.backing_minutes = Some(value);
        if app.snapshot.config.auto_mute.after_inactivity_minutes != value {
            app.update_config(cx, |c| c.auto_mute.after_inactivity_minutes = value);
        }
    }
}

fn stepped_numeric_draft(draft: &str, saved: u16, min: u16, max: u16, up: bool) -> u16 {
    let trimmed = draft.trim();
    let base = if !trimmed.is_empty() && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        trimmed.parse::<u16>().unwrap_or(u16::MAX).clamp(min, max)
    } else {
        saved.clamp(min, max)
    };
    if up {
        base.saturating_add(1).min(max)
    } else {
        base.saturating_sub(1).max(min)
    }
}

/// One minute up or down, from the − / + buttons or the arrow keys.
fn step_minutes(app: &mut SettingsApp, up: bool, window: &mut Window, cx: &mut Context<SettingsApp>) {
    let value = stepped_numeric_draft(
        &app.sections.auto_mute.minutes,
        app.snapshot.config.auto_mute.after_inactivity_minutes,
        MIN_MINUTES,
        MAX_MINUTES,
        up,
    )
    .to_string();
    app.sections.auto_mute.minutes = value.clone();
    apply_minutes(app, &value, cx);
    cx.defer_in(window, move |app, _, cx| {
        if let Some(input) = &app.sections.auto_mute.input {
            input.update(cx, |input, cx| input.set_value(value, cx));
        }
    });
    cx.notify();
}

fn apply_seconds(app: &mut SettingsApp, value: &str, cx: &mut Context<SettingsApp>) {
    if let Ok(value) = value.parse::<u16>()
        && (MIN_SECONDS..=MAX_SECONDS).contains(&value)
    {
        app.sections.auto_mute.backing_seconds = Some(value);
        if app.snapshot.config.auto_mute.after_silence_seconds != value {
            app.update_config(cx, |c| c.auto_mute.after_silence_seconds = value);
        }
    }
}

/// One second up or down, mirroring `step_minutes` for the speech timeout.
fn step_seconds(app: &mut SettingsApp, up: bool, window: &mut Window, cx: &mut Context<SettingsApp>) {
    let value = stepped_numeric_draft(
        &app.sections.auto_mute.seconds,
        app.snapshot.config.auto_mute.after_silence_seconds,
        MIN_SECONDS,
        MAX_SECONDS,
        up,
    )
    .to_string();
    app.sections.auto_mute.seconds = value.clone();
    apply_seconds(app, &value, cx);
    cx.defer_in(window, move |app, _, cx| {
        if let Some(input) = &app.sections.auto_mute.seconds_input {
            input.update(cx, |input, cx| input.set_value(value, cx));
        }
    });
    cx.notify();
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let config = app.snapshot.config.auto_mute.clone();
    let enabled = config.after_inactivity_enabled;
    let minutes = config
        .after_inactivity_minutes
        .clamp(MIN_MINUTES, MAX_MINUTES);
    if app.sections.auto_mute.backing_minutes != Some(minutes) {
        app.sections.auto_mute.backing_minutes = Some(minutes);
        if !app.sections.auto_mute.focused {
            app.sections.auto_mute.minutes = minutes.to_string();
        }
    }
    let draft = app.sections.auto_mute.minutes.clone();
    let input = controls::text_input(
        "auto-mute-minutes-input",
        draft,
        TextInputOptions {
            disabled: !enabled,
            numeric: Some(NumericInput {
                min: u64::from(MIN_MINUTES),
                max: u64::from(MAX_MINUTES),
            }),
            centered: true,
            ..Default::default()
        },
        window,
        cx,
        |app, event, window, cx| {
            if !app.snapshot.config.auto_mute.after_inactivity_enabled {
                if matches!(event, TextInputEvent::Blur(_)) {
                    app.sections.auto_mute.focused = false;
                    app.sections.auto_mute.minutes = app
                        .snapshot
                        .config
                        .auto_mute
                        .after_inactivity_minutes
                        .clamp(MIN_MINUTES, MAX_MINUTES)
                        .to_string();
                    cx.notify();
                }
                return;
            }
            match event {
                TextInputEvent::Change(value) => {
                    app.sections.auto_mute.minutes = value.to_string();
                    apply_minutes(app, &value, cx);
                }
                TextInputEvent::Focus => app.sections.auto_mute.focused = true,
                TextInputEvent::Blur(value) => {
                    app.sections.auto_mute.focused = false;
                    app.sections.auto_mute.minutes = value.to_string();
                    apply_minutes(app, &value, cx);
                }
                TextInputEvent::Enter(value) => {
                    app.sections.auto_mute.minutes = value.to_string();
                    apply_minutes(app, &value, cx);
                }
                TextInputEvent::Up | TextInputEvent::Down => {
                    step_minutes(app, matches!(event, TextInputEvent::Up), window, cx);
                }
                TextInputEvent::Escape => {
                    let value = app
                        .snapshot
                        .config
                        .auto_mute
                        .after_inactivity_minutes
                        .clamp(MIN_MINUTES, MAX_MINUTES)
                        .to_string();
                    app.sections.auto_mute.minutes = value.clone();
                    cx.defer_in(window, move |app, window, cx| {
                        if let Some(input) = &app.sections.auto_mute.input {
                            input.update(cx, |input, cx| input.set_value(value, cx));
                        }
                        app.focus_handle.focus(window, cx);
                    });
                }
            }
            cx.notify();
        },
    );
    app.sections.auto_mute.input = Some(input.clone());
    let disabled = anim::tween(
        window,
        cx,
        "auto-mute-subgroup-disabled",
        (!enabled) as u8 as f32,
        UI,
    );
    let number = controls::stepper(
        "auto-mute-number",
        &input,
        u64::from(minutes),
        u64::from(MIN_MINUTES),
        u64::from(MAX_MINUTES),
        !enabled,
        window,
        cx,
        |app, up, window, cx| step_minutes(app, up, window, cx),
    );
    let startup = controls::toggle(
        "auto-mute-startup",
        config.mute_on_startup,
        window,
        cx,
        |app, value, _, cx| app.update_config(cx, |c| c.auto_mute.mute_on_startup = value),
    );
    let inactivity = controls::toggle(
        "auto-mute-inactivity",
        enabled,
        window,
        cx,
        |app, value, window, cx| {
            // A disabled number field must also release any existing keyboard focus.
            if !value && app.sections.auto_mute.focused {
                app.sections.auto_mute.focused = false;
                app.focus_handle.focus(window, cx);
            }
            app.update_config(cx, |c| c.auto_mute.after_inactivity_enabled = value);
        },
    );
    let unmute = controls::toggle(
        "auto-mute-unmute",
        config.unmute_on_activity,
        window,
        cx,
        |app, value, _, cx| app.update_config(cx, |c| c.auto_mute.unmute_on_activity = value),
    );
    let speech = controls::toggle(
        "auto-mute-speech",
        config.after_silence_enabled,
        window,
        cx,
        |app, value, window, cx| {
            if !value && app.sections.auto_mute.seconds_focused {
                app.sections.auto_mute.seconds_focused = false;
                app.focus_handle.focus(window, cx);
            }
            app.update_config(cx, |c| c.auto_mute.after_silence_enabled = value);
        },
    );
    let only_in_use = controls::toggle(
        "auto-mute-speech-in-use",
        config.speech_only_when_in_use,
        window,
        cx,
        |app, value, _, cx| app.update_config(cx, |c| c.auto_mute.speech_only_when_in_use = value),
    );
    // The speech timeout is typed/stepped like the inactivity minutes
    // above: hitting an exact small value such as 5 s on a 1-120
    // slider is fiddly, while a number field takes it directly.
    let speech_enabled = config.after_silence_enabled;
    let seconds = config
        .after_silence_seconds
        .clamp(MIN_SECONDS, MAX_SECONDS);
    if app.sections.auto_mute.backing_seconds != Some(seconds) {
        app.sections.auto_mute.backing_seconds = Some(seconds);
        if !app.sections.auto_mute.seconds_focused {
            app.sections.auto_mute.seconds = seconds.to_string();
        }
    }
    let seconds_draft = app.sections.auto_mute.seconds.clone();
    let seconds_text_input = controls::text_input(
        "auto-mute-speech-seconds-input",
        seconds_draft,
        TextInputOptions {
            disabled: !speech_enabled,
            numeric: Some(NumericInput {
                min: u64::from(MIN_SECONDS),
                max: u64::from(MAX_SECONDS),
            }),
            centered: true,
            ..Default::default()
        },
        window,
        cx,
        |app, event, window, cx| {
            if !app.snapshot.config.auto_mute.after_silence_enabled {
                if matches!(event, TextInputEvent::Blur(_)) {
                    app.sections.auto_mute.seconds_focused = false;
                    app.sections.auto_mute.seconds = app
                        .snapshot
                        .config
                        .auto_mute
                        .after_silence_seconds
                        .clamp(MIN_SECONDS, MAX_SECONDS)
                        .to_string();
                    cx.notify();
                }
                return;
            }
            match event {
                TextInputEvent::Change(value) => {
                    app.sections.auto_mute.seconds = value.to_string();
                    apply_seconds(app, &value, cx);
                }
                TextInputEvent::Focus => app.sections.auto_mute.seconds_focused = true,
                TextInputEvent::Blur(value) => {
                    app.sections.auto_mute.seconds_focused = false;
                    app.sections.auto_mute.seconds = value.to_string();
                    apply_seconds(app, &value, cx);
                }
                TextInputEvent::Enter(value) => {
                    app.sections.auto_mute.seconds = value.to_string();
                    apply_seconds(app, &value, cx);
                }
                TextInputEvent::Up | TextInputEvent::Down => {
                    step_seconds(app, matches!(event, TextInputEvent::Up), window, cx);
                }
                TextInputEvent::Escape => {
                    let value = app
                        .snapshot
                        .config
                        .auto_mute
                        .after_silence_seconds
                        .clamp(MIN_SECONDS, MAX_SECONDS)
                        .to_string();
                    app.sections.auto_mute.seconds = value.clone();
                    cx.defer_in(window, move |app, window, cx| {
                        if let Some(input) = &app.sections.auto_mute.seconds_input {
                            input.update(cx, |input, cx| input.set_value(value, cx));
                        }
                        app.focus_handle.focus(window, cx);
                    });
                }
            }
            cx.notify();
        },
    );
    app.sections.auto_mute.seconds_input = Some(seconds_text_input.clone());
    let seconds_stepper = controls::stepper(
        "auto-mute-speech-seconds",
        &seconds_text_input,
        u64::from(seconds),
        u64::from(MIN_SECONDS),
        u64::from(MAX_SECONDS),
        !speech_enabled,
        window,
        cx,
        |app, up, window, cx| step_seconds(app, up, window, cx),
    );
    let timeout = form::setting_row(
        "Time without speech",
        None,
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .flex_shrink_0()
            .child(style::desc("after", cx))
            .child(seconds_stepper)
            .child(style::desc("s", cx)),
        window,
        cx,
    );
    let sounds = controls::toggle(
        "auto-mute-sounds",
        config.play_sounds,
        window,
        cx,
        |app, value, _, cx| app.update_config(cx, |c| c.auto_mute.play_sounds = value),
    );
    // The minutes sit in the row, next to the switch they belong to.
    let minutes_field = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .flex_shrink_0()
        .opacity(1. - 0.32 * disabled)
        .child(style::desc("after", cx))
        .child(number)
        .child(style::desc("min", cx));
    let inactivity_row = form::setting_row(
        "Mute after inactivity",
        Some("No keyboard, mouse, or gamepad input."),
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .flex_shrink_0()
            .child(minutes_field)
            .child(inactivity),
        window,
        cx,
    );
    vec![
        div()
            .flex()
            .flex_col()
            .max_w(px(720.))
            .pt(px(form::SECTION_GAP))
            .child(form::page_title("Auto mute", None))
            .child(
                form::card(cx)
                    .row(form::setting_row(
                        "Mute on app launch",
                        Some("silence! starts with the microphone muted."),
                        startup,
                        window,
                        cx,
                    ))
                    .row(inactivity_row)
                    // Only meaningful while the inactivity mute is on, so it
                    // opens with it, indented under its parent.
                    .reveal(
                        "auto-mute-dependent",
                        enabled,
                        form::setting_row("Unmute on activity", None, unmute, window, cx).pl(px(22.)),
                        window,
                        cx,
                    )
                    .row(form::setting_row(
                        "Mute all microphones after silence",
                        Some("Detect speech locally on the default microphone."),
                        speech,
                        window,
                        cx,
                    ))
                    .reveal(
                        "auto-mute-speech-timeout-row",
                        config.after_silence_enabled,
                        timeout.pl(px(22.)),
                        window,
                        cx,
                    )
                    .reveal(
                        "auto-mute-speech-in-use-row",
                        config.after_silence_enabled,
                        form::setting_row(
                            "Only while another app uses the mic",
                            Some("Stop listening when the app releases the default microphone."),
                            only_in_use,
                            window,
                            cx,
                        )
                        .pl(px(22.)),
                        window,
                        cx,
                    )
                    .row(form::setting_row(
                        "Play sounds on auto-mute",
                        None,
                        sounds,
                        window,
                        cx,
                    )),
            )
            .into_any_element(),
    ]
}

#[cfg(test)]
mod tests {
    use super::{MAX_MINUTES, MAX_SECONDS, MIN_MINUTES, MIN_SECONDS, stepped_numeric_draft};

    #[test]
    fn stepped_numeric_draft_steps_from_clamped_draft_or_saved_fallback() {
        assert_eq!(
            stepped_numeric_draft("15", 15, MIN_SECONDS, MAX_SECONDS, true),
            16
        );
        assert_eq!(
            stepped_numeric_draft("15", 15, MIN_SECONDS, MAX_SECONDS, false),
            14
        );

        assert_eq!(
            stepped_numeric_draft("150", 15, MIN_SECONDS, MAX_SECONDS, true),
            120
        );
        assert_eq!(
            stepped_numeric_draft("150", 15, MIN_SECONDS, MAX_SECONDS, false),
            119
        );

        assert_eq!(
            stepped_numeric_draft("999999", 15, MIN_SECONDS, MAX_SECONDS, true),
            120
        );
        assert_eq!(
            stepped_numeric_draft("999999", 15, MIN_SECONDS, MAX_SECONDS, false),
            119
        );

        assert_eq!(
            stepped_numeric_draft("0", 15, MIN_SECONDS, MAX_SECONDS, true),
            2
        );
        assert_eq!(
            stepped_numeric_draft("0", 15, MIN_SECONDS, MAX_SECONDS, false),
            1
        );

        assert_eq!(
            stepped_numeric_draft("", 15, MIN_SECONDS, MAX_SECONDS, true),
            16
        );
        assert_eq!(
            stepped_numeric_draft("", 15, MIN_SECONDS, MAX_SECONDS, false),
            14
        );

        assert_eq!(
            stepped_numeric_draft("1", 15, MIN_SECONDS, MAX_SECONDS, false),
            1
        );
        assert_eq!(
            stepped_numeric_draft("120", 15, MIN_SECONDS, MAX_SECONDS, true),
            120
        );

        assert_eq!(
            stepped_numeric_draft("2000", 200, MIN_MINUTES, MAX_MINUTES, true),
            1440
        );
    }
}
