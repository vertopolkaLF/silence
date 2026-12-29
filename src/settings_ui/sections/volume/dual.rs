//! Two independent renderers fed by a single virtual Windows output.
use super::{super::form, column};
use crate::{
    dual_output::{self, Band, Config, Status},
    settings_ui::{
        SettingsApp,
        controls::{self, ButtonKind, RangeOptions, SelectOption, SelectOptions},
        shell::nav::SettingsTab,
        style,
    },
};
use gpui::{prelude::*, *};
use std::time::Duration;
mod setup;

#[derive(Default)]
pub(crate) struct State {
    pub(crate) master: Option<u8>,
    observed: Option<(Config, Status)>,
    measuring: bool,
    progress: &'static str,
    result: Option<(Config, String)>,
    playback_notice: Option<std::time::Instant>,
    clicking: bool,
    setup: setup::Setup,
}

impl State {
    fn observe(&mut self, config: Config, mut status: Status) -> bool {
        // The tray checks the entire config for calibration safety. While a
        // slider update is in flight it can report Starting for a live pair.
        // Keep its last good UI state until the next poll of the same values.
        let previous = self
            .observed
            .as_ref()
            .filter(|(last, _)| last.same_devices(&config));
        if status == Status::Starting
            && let Some((last, Status::Playing)) = previous
            && last != &config
        {
            status = Status::Playing;
        }
        let changed = previous.is_none_or(|(_, previous)| *previous != status);
        self.observed = Some((config, status));
        changed
    }
}

pub(crate) fn devices_changed(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    let setup = &mut app.sections.volume.dual.setup;
    if setup.busy.is_none() {
        setup.access = setup::Access::Checking;
        setup.error = None;
        if app.nav.displayed_tab == SettingsTab::DualOutput {
            cx.notify();
        }
    }
}

fn live_pair(app: &SettingsApp) -> Option<Config> {
    let output = app.snapshot.output_devices.iter().find(|d| d.is_default)?;
    app.snapshot.config.volume.dual.for_output(&output.id)
}

// The tray and settings are separate processes. Only query while this page
// is visible, and keep cross-process waits off GPUI's foreground thread.
pub(crate) fn watch(cx: &mut Context<SettingsApp>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let Ok(config) = this.update(cx, |app, cx| {
                if app.nav.displayed_tab != SettingsTab::DualOutput {
                    return None;
                }
                let missing = dual_output::preferred(&app.snapshot.output_devices).is_none();
                let setup = &mut app.sections.volume.dual.setup;
                if missing
                    && setup.busy.is_none()
                    && matches!(setup.access, setup::Access::Checking | setup::Access::Ready)
                {
                    setup.access = setup::Access::Checking;
                    setup::start(app, setup::Action::Check, cx);
                } else if !missing && setup.busy.is_none() {
                    setup.access = setup::Access::Ready;
                    setup.error = None;
                }
                live_pair(app)
            }) else {
                break;
            };
            let Some(config) = config else { continue };
            let (config, status) = cx
                .background_executor()
                .spawn(async move {
                    let status = dual_output::status(&config);
                    (config, status)
                })
                .await;
            if this
                .update(cx, |app, cx| {
                    let current = live_pair(app);
                    let state = &mut app.sections.volume.dual;
                    if state
                        .playback_notice
                        .is_some_and(|end| std::time::Instant::now() >= end)
                    {
                        state.playback_notice = None;
                        state.result = None;
                        cx.notify();
                    }
                    if current.as_ref() == Some(&config) && state.observe(config, status) {
                        cx.notify();
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
}

fn change(app: &mut SettingsApp, cx: &mut Context<SettingsApp>, f: impl FnOnce(&mut Config)) {
    app.sections.volume.dual.result = None;
    app.sections.volume.dual.playback_notice = None;
    let live = live_pair(app);
    app.update_config(cx, |cfg| {
        if let Some(c) = live {
            cfg.volume.dual = c;
        }
        f(&mut cfg.volume.dual);
    });
}

fn start_measurement(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    let devices = app.snapshot.output_devices.clone();
    change(app, cx, |c| c.prepare_pair(&devices));
    let config = app.snapshot.config.volume.dual.clone();
    app.sections.volume.dual.measuring = true;
    app.sections.volume.dual.progress = "Waiting for quiet.";
    app.sections.volume.dual.result = None;
    cx.notify();
    cx.spawn(async move |this, cx| {
        let input = config.clone();
        let (progress, steps) = flume::unbounded();
        let task = cx
            .background_executor()
            .spawn(async move { dual_output::measure(input, progress) });
        while let Ok(step) = steps.recv_async().await {
            if this
                .update(cx, |app, cx| {
                    app.sections.volume.dual.progress = step;
                    cx.notify();
                    app.snapshot.config.volume.dual == config && app.snapshot.config.modules.volume
                })
                .ok()
                != Some(true)
            {
                break;
            }
        }
        drop(steps);
        let result = task.await;
        let _ = this.update(cx, |app, cx| {
            app.sections.volume.dual.measuring = false;
            app.refresh_devices(cx);
            if app.snapshot.config.volume.dual == config
                && app.snapshot.config.modules.volume
                && let Some(live) = live_pair(app)
            {
                let message = match result {
                    Ok(measured) if live.same_devices(&measured.pair) => {
                        let names = live.speakers.each_ref().map(|s| {
                            app.snapshot
                                .output_devices
                                .iter()
                                .find(|d| d.id == s.id)
                                .map(|d| d.name.clone())
                                .unwrap_or_else(|| "Speaker".into())
                        });
                        let message = timing_message(&measured, &names);
                        change(app, cx, |c| *c = measured.pair);
                        message
                    }
                    Ok(_) => "Playback changed. Calibrate again.".into(),
                    Err(err) => {
                        if err.is::<dual_output::PlaybackDetected>() {
                            app.sections.volume.dual.playback_notice =
                                Some(std::time::Instant::now() + Duration::from_secs(5));
                        }
                        err.to_string()
                    }
                };
                app.sections.volume.dual.result = Some((live_pair(app).unwrap_or(live), message));
            }
            cx.notify();
        });
    })
    .detach();
}

fn timing_message(result: &dual_output::Measurement, names: &[String; 2]) -> String {
    let gap = result.residual.abs();
    let offset = result.pair.offset_ms;
    let mut actions = String::new();
    if offset != 0 {
        actions.push_str(&format!(
            "Delayed {} by {} ms. ",
            names[usize::from(offset > 0)],
            offset.abs()
        ));
    }
    if !actions.is_empty() {
        format!(
            "{actions}Measured gap went from {} ms to {gap} ms.",
            result.before.abs()
        )
    } else if gap <= 3 {
        format!("Speakers in sync. Measured gap is {gap} ms.")
    } else {
        let late = &names[usize::from(result.residual < 0)];
        format!("{late} still plays {gap} ms late. The correction did not improve timing.")
    }
}

fn set_delay(app: &mut SettingsApp, cx: &mut Context<SettingsApp>, offset: i16) {
    if app.sections.volume.dual.measuring {
        return;
    }
    change(app, cx, |c| c.offset_ms = offset.clamp(-300, 300));
}

fn connect_bus(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    let devices = app.snapshot.output_devices.clone();
    change(app, cx, |c| c.prepare_pair(&devices));
    cx.notify();
}

fn play_clicks(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    let Some(config) = live_pair(app) else { return };
    app.sections.volume.dual.clicking = true;
    cx.notify();
    cx.spawn(async move |this, cx| {
        let input = config.clone();
        let result = cx
            .background_executor()
            .spawn(async move { dual_output::play_clicks(&input) })
            .await;
        let _ = this.update(cx, |app, cx| {
            app.sections.volume.dual.clicking = false;
            if let Err(err) = result
                && live_pair(app).as_ref() == Some(&config)
            {
                app.sections.volume.dual.result = Some((config, err.to_string()));
            }
            cx.notify();
        });
    })
    .detach();
}

fn speaker_options(
    index: usize,
    config: &Config,
    devices: &[crate::AudioDevice],
) -> Vec<SelectOption> {
    let mut choices = Vec::new();
    if index == 1 || config.speakers[index].id.is_empty() {
        choices.push(SelectOption::new("", "Choose a speaker"));
    }
    for device in devices.iter().filter(|d| dual_output::is_speaker(d)) {
        let mut detail = device.system_name.clone();
        if device.id == config.speakers[1 - index].id {
            detail.push_str(if index == 0 {
                " (swap with B)"
            } else {
                " (swap with A)"
            });
        }
        choices.push(
            SelectOption::new(device.id.clone(), device.name.clone())
                .detail(detail)
                .icon("speaker-minimalistic-linear"),
        );
    }
    let selected = &config.speakers[index].id;
    if !choices.iter().any(|item| item.value.as_ref() == selected) {
        choices.push(SelectOption::new(selected.clone(), "Unavailable"));
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::{Config, State, Status, speaker_options};

    #[test]
    fn live_edits_do_not_reconnect_or_mask_a_real_failure() {
        let mut state = State::default();
        let mut pair = Config::default();
        pair.speakers[0].id = "usb".into();
        pair.speakers[1].id = "realtek".into();
        assert!(state.observe(pair.clone(), Status::Playing));
        for level in [90, 64, 40, 0, 55] {
            pair.speakers[1].level = level;
            assert!(!state.observe(pair.clone(), Status::Starting));
            assert!(!state.observe(pair.clone(), Status::Playing));
        }
        pair.offset_ms = 47;
        assert!(!state.observe(pair.clone(), Status::Starting));
        assert!(state.observe(pair.clone(), Status::Starting));
        assert!(state.observe(pair.clone(), Status::Playing));
        pair.speakers[1].mono = true;
        assert!(state.observe(pair.clone(), Status::Failed));
        assert!(state.observe(pair.clone(), Status::Playing));
        pair.speakers[0].id = "other".into();
        assert!(state.observe(pair, Status::Starting));
    }

    #[test]
    fn windows_speakers_are_selectable_on_b_when_a_is_realtek() {
        let mut config = Config::default();
        config.enable(true, "usb".into());
        config.select_speaker(0, "realtek".into());
        let devices = [
            ("usb", "Speakers", "GS517 USB Speaker"),
            ("realtek", "Big Sound", "Realtek(R) Audio"),
        ]
        .map(|(id, name, system)| crate::AudioDevice {
            id: id.into(),
            name: name.into(),
            system_name: system.into(),
            is_default: id == "usb",
            form_factor: crate::audio_devices::EndpointFormFactorKind::Other,
        });
        for i in 0..2 {
            let options = speaker_options(i, &config, &devices);
            let usb = options.iter().find(|o| o.value.as_ref() == "usb").unwrap();
            assert_eq!(usb.label.as_ref(), "Speakers");
            assert!(usb.detail.as_ref().unwrap().contains("GS517 USB Speaker"));
        }
        config.select_speaker(1, "usb".into());
        config.normalize();
        assert!(config.valid());
        assert_eq!(config.speakers[1].id, "usb");
    }
}

fn speaker_picker(
    index: usize,
    config: &Config,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let speaker = &config.speakers[index];
    let choices = speaker_options(index, config, &app.snapshot.output_devices);
    let source = config.source.clone();
    controls::select(
        format!("dual-device-{index}"),
        speaker.id.clone(),
        SelectOptions {
            trigger_height: Some(58.),
            ..SelectOptions::new(choices)
        },
        app,
        window,
        cx,
        move |app, value, _, cx| {
            let devices = app.snapshot.output_devices.clone();
            change(app, cx, |c| {
                if !c.enabled {
                    c.bind_source(source.clone());
                }
                c.select_speaker(index, value.to_string());
                c.prepare_pair(&devices);
            })
        },
    )
}

fn speaker_card(
    index: usize,
    config: &Config,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let speaker = &config.speakers[index];
    let picker = speaker_picker(index, config, app, window, cx);
    let level = controls::range(
        ("dual-level", index),
        speaker.level as f64,
        RangeOptions {
            label: "Volume".into(),
            min: 0.,
            max: 100.,
            step: 1.,
            value_label: format!("{}%", speaker.level).into(),
            icon: Some("volume-loud-linear".into()),
        },
        window,
        cx,
        move |app, value, _, cx| change(app, cx, |c| c.speakers[index].level = value as u8),
    );
    let channels = controls::toggle(
        ("dual-mono", index),
        speaker.mono,
        window,
        cx,
        move |app, checked, _, cx| change(app, cx, |c| c.speakers[index].mono = checked),
    );
    let band = controls::select(
        format!("dual-band-{index}"),
        match speaker.band {
            Band::Full => "full",
            Band::Bass => "bass",
            Band::High => "high",
        },
        SelectOptions {
            show_current_detail: false,
            ..SelectOptions::new(vec![
                SelectOption::new("full", "Full range"),
                SelectOption::new("bass", "Bass only").detail("Below the crossover frequency"),
                SelectOption::new("high", "Mids and highs").detail("Above the crossover frequency"),
            ])
            .row("Band")
        },
        app,
        window,
        cx,
        move |app, value, _, cx| {
            change(app, cx, |c| {
                c.speakers[index].band = match value.as_ref() {
                    "bass" => Band::Bass,
                    "high" => Band::High,
                    _ => Band::Full,
                }
            })
        },
    );
    let rows = form::rows(
        vec![
            div()
                .px(px(12.))
                .py(px(10.))
                .child(level)
                .into_any_element(),
            band.into_any_element(),
            form::setting_row("Mono", None, channels, window, cx).into_any_element(),
        ],
        cx,
    );
    let card = form::card(cx).row(picker).reveal(
        ["dual-a-options", "dual-b-options"][index],
        !speaker.id.is_empty(),
        rows,
        window,
        cx,
    );
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(form::TILE_GAP))
        .child(form::section_heading(["Speaker A", "Speaker B"][index], cx))
        .child(card)
        .into_any_element()
}

fn timing(
    config: &Config,
    ready: bool,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let delay = config.offset_ms;
    let measuring = app.sections.volume.dual.measuring;
    let delay_label = if delay == 0 {
        "0 ms".to_owned()
    } else {
        format!("{}  {} ms", if delay < 0 { "A" } else { "B" }, delay.abs())
    };
    let reset = controls::button(
        "dual-reset",
        ButtonKind::Tonal,
        None,
        Some("Reset".into()),
        delay == 0 || measuring,
        window,
        cx,
        |app, _, _, cx| change(app, cx, |c| c.offset_ms = 0),
    );
    let slider = controls::range_row(
        "dual-delay",
        delay as f64,
        RangeOptions {
            label: "Extra delay".into(),
            min: -300.,
            max: 300.,
            step: 1.,
            value_label: delay_label.into(),
            icon: None,
        },
        window,
        cx,
        |app, v, _, cx| set_delay(app, cx, v as i16),
    )
    .child(reset);
    let mut mics = vec![SelectOption::new("", "Windows default")];
    for device in &app.snapshot.devices {
        mics.push(
            SelectOption::new(device.id.clone(), device.name.clone())
                .detail(device.system_name.clone()),
        );
    }
    let connected = mics.iter().any(|m| m.value.as_ref() == config.mic);
    if !connected {
        mics.push(SelectOption::new(config.mic.clone(), "Unavailable"));
    }
    let mic = controls::select(
        "dual-mic",
        config.mic.clone(),
        SelectOptions::new(mics).row("Microphone"),
        app,
        window,
        cx,
        |app, v, _, cx| change(app, cx, |c| c.mic = v.to_string()),
    );
    let state = &app.sections.volume.dual;
    let label = if state.measuring {
        if state.progress.starts_with("Waiting") || state.progress.starts_with("Pause") {
            "Waiting..."
        } else {
            "Listening..."
        }
    } else {
        "Calibrate"
    };
    let note = if state.measuring {
        state.progress
    } else if !connected || app.snapshot.devices.is_empty() {
        "Connect a microphone and select it above."
    } else if config.enabled && state.master == Some(0) {
        "Calibration unavailable. Windows output is muted or at zero."
    } else if !ready {
        "Turn on Dual output and connect both speakers to calibrate."
    } else if let Some((_, text)) = state.result.as_ref().filter(|(c, _)| c == config) {
        text.as_str()
    } else {
        "Pause playback and place the mic where you sit. Both speakers briefly reach 100% for quiet tones."
    };
    // Reserve room for "Listening..." so both actions stay aligned during playback.
    let action_width = px(136.);
    let can_play = ready && !state.measuring && !state.clicking;
    let can_calibrate = can_play && connected && !app.snapshot.devices.is_empty();
    let button = controls::button(
        "dual-calibrate",
        ButtonKind::Tonal,
        Some("soundwave-semibold"),
        Some(label.into()),
        !can_calibrate,
        window,
        cx,
        |app, _, _, cx| start_measurement(app, cx),
    )
    .min_w(action_width)
    .when(!can_calibrate, |button| button.opacity(0.6));
    let measure = form::setting_row_with(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(style::label("Auto calibration"))
            .child(style::desc(note.to_owned(), cx)),
        button,
        window,
        cx,
    );
    let clicks = controls::button(
        "dual-play-clicks",
        ButtonKind::Tonal,
        Some("play-circle-linear"),
        Some(
            if state.clicking {
                "Playing..."
            } else {
                "Play clicks"
            }
            .into(),
        ),
        !can_play,
        window,
        cx,
        |app, _, _, cx| play_clicks(app, cx),
    )
    .min_w(action_width)
    .when(!can_play, |button| button.opacity(0.6));
    let heading = div()
        .flex()
        .items_center()
        .justify_between()
        .pr(px(form::ROW_PAD))
        .child(form::section_heading("Speaker timing", cx))
        .child(clicks);
    form::block()
        .pt(px(18.))
        .child(heading)
        .child(form::card(cx).row(mic).row(measure).row(slider))
        .child(form::footnote(
            "Move left to delay A or right to delay B. Listen for four single clicks.",
            cx,
        ))
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let live = live_pair(app);
    let connected = live.is_some();
    let mut config = live.unwrap_or_else(|| app.snapshot.config.volume.dual.clone());
    let current = app
        .snapshot
        .output_devices
        .iter()
        .find(|d| d.is_default)
        .map(|d| d.id.clone())
        .unwrap_or_default();
    if !config.enabled
        && !config.managed
        && app
            .snapshot
            .output_devices
            .iter()
            .any(|d| d.is_default && dual_output::is_speaker(d))
    {
        config.bind_source(current.clone());
        config.normalize();
    }
    let source = &config.source;
    let bus = dual_output::preferred(&app.snapshot.output_devices);
    let can_connect = app
        .snapshot
        .output_devices
        .iter()
        .any(|d| d.is_default && (config.contains(&d.id) || dual_output::is_bridge(d)));
    let setup_needed = bus.is_some()
        && app.snapshot.config.modules.volume
        && config.enabled
        && config.valid()
        && can_connect
        && (!config.managed
            || !app
                .snapshot
                .output_devices
                .iter()
                .any(|d| d.id == config.source && dual_output::is_bridge(d)));

    let status = app
        .sections
        .volume
        .dual
        .observed
        .as_ref()
        .filter(|(c, _)| c.same_devices(&config))
        .map(|(_, s)| *s)
        .unwrap_or_default();
    let needs_driver = bus.is_none() || app.sections.volume.dual.setup.busy.is_some();
    let resume_note;
    let note = if needs_driver || !app.snapshot.config.modules.volume {
        ""
    } else if !config.valid() {
        "Choose two speakers to play the same audio on both."
    } else if !config.enabled {
        "Turn on Dual output to play through both speakers."
    } else if setup_needed {
        "Connect your speakers through Voicemeeter Input."
    } else if config
        .speakers
        .iter()
        .any(|s| !s.id.is_empty() && !app.snapshot.output_devices.iter().any(|d| d.id == s.id))
    {
        "A speaker is disconnected. Playback will resume when it returns."
    } else if !connected {
        if let Some(label) = config.pair_label(
            &app.snapshot.output_devices,
            &app.snapshot.config.advanced.audio_device_name_display,
        ) {
            resume_note = format!("Select {label} in the tray to resume playback.");
            &resume_note
        } else {
            "Select either speaker in the tray to resume playback."
        }
    } else {
        match status {
            Status::NoTray => "Start the silence! tray app to play audio.",
            Status::Starting | Status::Playing => "",
            Status::Failed => {
                "Cannot open the audio streams. Check your devices. Retrying automatically."
            }
            Status::Busy => {
                "An output is in exclusive use. Close the other mixer to free it. Retrying automatically."
            }
            Status::MixerRunning => {
                "Close the Voicemeeter mixer to prevent double playback. Silence will reconnect automatically."
            }
        }
    };
    let toggle = controls::toggle(
        "dual-toggle",
        config.enabled,
        window,
        cx,
        move |app, enabled, _, cx| {
            app.sections.volume.dual.observed = None;
            let devices = app.snapshot.output_devices.clone();
            change(app, cx, |c| c.set_enabled(enabled, &devices));
        },
    );
    let show_toggle = !needs_driver || config.enabled;
    let title = form::page_title(
        "Dual output",
        show_toggle.then(|| toggle.into_any_element()),
    );
    let onboarding = if needs_driver {
        setup::panel(app, window, cx)
    } else {
        div()
    };
    let onboarding = form::collapse("dual-setup", needs_driver, onboarding, window, cx);
    let source_row = if setup_needed {
        let connect = controls::button(
            "dual-connect",
            ButtonKind::Tonal,
            None,
            Some("Connect".into()),
            false,
            window,
            cx,
            |app, _, _, cx| connect_bus(app, cx),
        );
        form::setting_row_with(
            style::desc(note.to_owned(), cx).flex_1().min_w_0(),
            connect,
            window,
            cx,
        )
    } else {
        form::row_box().child(style::desc(note.to_owned(), cx))
    };
    let notice = form::collapse_in_gap(
        "dual-connection-notice",
        !note.is_empty(),
        form::TILE_GAP,
        source_row,
        window,
        cx,
    );
    let first = speaker_card(0, &config, app, window, cx);
    let second = speaker_card(1, &config, app, window, cx);
    let split = config
        .speakers
        .iter()
        .any(|s| !s.id.is_empty() && s.band != Band::Full);
    let hz = form::int_slider(
        "dual-hz",
        "Crossover",
        config.crossover_hz as f64,
        50.,
        350.,
        5.,
        " Hz",
        window,
        cx,
        |app, v, _, cx| change(app, cx, |c| c.crossover_hz = v as u16),
    );
    let crossover = form::collapse_in_gap(
        "dual-crossover",
        split,
        form::TILE_GAP,
        div().child(form::card(cx).row(hz)),
        window,
        cx,
    );
    let ready = config.enabled
        && app.snapshot.config.modules.volume
        && config.valid()
        && app.sections.volume.dual.master != Some(0)
        && source == &current
        && status == Status::Playing;
    let sync = timing(&config, ready, app, window, cx);
    let hide_speakers = controls::toggle(
        "dual-hide-speakers",
        app.snapshot.config.volume.hide_dual_speakers,
        window,
        cx,
        |app, checked, _, cx| {
            app.update_config(cx, |cfg| cfg.volume.hide_dual_speakers = checked);
        },
    );
    let pair = div()
        .flex()
        .items_start()
        .w_full()
        .gap(px(12.))
        .child(first)
        .child(second);
    let speakers = form::block()
        .child(form::group().child(pair).child(crossover))
        .child(form::card(cx).row(form::setting_row(
            "Hide individual speakers",
            Some("Show only the pair in output lists while Dual output is on."),
            hide_speakers,
            window,
            cx,
        )));
    let controls = column().child(notice).child(speakers).child(sync);
    column()
        .child(title)
        .child(onboarding)
        .child(form::collapse(
            "dual-controls",
            !needs_driver,
            controls,
            window,
            cx,
        ))
        .into_any_element()
}
