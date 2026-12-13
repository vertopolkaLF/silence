//! About (`src/gui/sections/about.rs`, `assets/styles/about.css`).
use super::form;
use crate::settings_ui::{
    SettingsApp,
    anim::{self, Easing, Transition},
    assets::icon,
    color::lerp,
    controls::{self, ButtonKind},
    live, style,
    theme::{Palette, Tint},
};
use gpui::{
    AnyElement, BoxShadow, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Stateful, Styled, Transformation, Window, div, img, point, prelude::*, px,
    radians, relative, svg,
};
use std::time::Instant;
use windows::{
    Win32::Globalization::{GetLocaleInfoEx, GetTimeFormatEx, LOCALE_SSHORTTIME, TIME_NOSECONDS},
    core::PCWSTR,
};

const GITHUB: &str = "https://github.com/vertopolkaLF/silence";
const RELEASES: &str = "https://github.com/vertopolkaLF/silence/releases";
const ISSUES: &str = "https://github.com/vertopolkaLF/silence/issues";
const AUTHOR: &str = "https://github.com/vertopolkaLF";
const DONATE: &str = "http://vertopolkalf.ru/donate";
const LAYER: Transition = Transition::new(400, Easing::Bezier(0.4, 0., 0.2, 1.));

#[derive(Clone, Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate(String),
    Available(crate::updater::UpdateInfo),
    Downloading(f32),
    Installing,
    Failed(String),
}

#[derive(Clone, Default)]
enum RollbackState {
    #[default]
    Idle,
    Checking,
    Ready(crate::updater::UpdateInfo),
    Unavailable,
    Downloading(f32),
    Installing,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct State {
    update: UpdateState,
    checking_started: Option<Instant>,
    rollback: RollbackState,
    rollback_checking_started: Option<Instant>,
    has_v2_backup: Option<bool>,
}

impl State {
    fn busy(&self) -> bool {
        matches!(
            self.update,
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Installing
        ) || matches!(
            self.rollback,
            RollbackState::Checking | RollbackState::Downloading(_) | RollbackState::Installing
        )
    }
}

/// The passive startup check must not overwrite a newer user-initiated flow.
/// Like the old parent signal, a passive up-to-date result leaves About idle.
pub(crate) fn background_check_completed(
    app: &mut SettingsApp,
    result: anyhow::Result<crate::updater::UpdateCheck>,
) {
    if !matches!(app.sections.about.update, UpdateState::Idle) {
        return;
    }
    match result {
        Ok(crate::updater::UpdateCheck::Available(update)) => {
            set_update(app, UpdateState::Available(update))
        }
        Ok(crate::updater::UpdateCheck::UpToDate) => app.available_update = None,
        Err(error) => eprintln!("settings update check failed: {error:?}"),
    }
}

pub(crate) fn background_rollback_check_completed(
    app: &mut SettingsApp,
    result: anyhow::Result<Option<crate::updater::UpdateInfo>>,
) {
    app.sections.about.has_v2_backup = Some(crate::has_v2_config_backup());
    if !matches!(app.sections.about.rollback, RollbackState::Idle) {
        return;
    }
    match result {
        Ok(Some(info)) => app.sections.about.rollback = RollbackState::Ready(info),
        Ok(None) => app.sections.about.rollback = RollbackState::Unavailable,
        Err(error) => eprintln!("stable rollback check failed: {error:?}"),
    }
}

fn set_update(app: &mut SettingsApp, state: UpdateState) {
    app.available_update = match &state {
        UpdateState::Available(update) => Some(update.clone()),
        _ => None,
    };
    app.sections.about.update = state;
}

/// Check for updates and let the user choose whether to install.
pub(crate) fn check(app: &mut SettingsApp, cx: &mut Context<SettingsApp>) {
    if app.sections.about.busy() {
        return;
    }
    set_update(app, UpdateState::Checking);
    app.sections.about.checking_started = Some(Instant::now());
    let (sender, receiver) = flume::bounded(1);
    live::runtime().spawn(async move {
        let _ = sender.send_async(crate::check_for_update().await).await;
    });
    cx.spawn(async move |this, cx| {
        let Ok(result) = receiver.recv_async().await else {
            return;
        };
        let _ = this.update(cx, |app, cx| {
            app.sections.about.checking_started = None;
            match result {
                Ok(crate::updater::UpdateCheck::Available(update)) => {
                    set_update(app, UpdateState::Available(update))
                }
                Ok(crate::updater::UpdateCheck::UpToDate) => {
                    set_update(app, UpdateState::UpToDate(current_check_time()))
                }
                Err(error) => set_update(app, UpdateState::Failed(failure_text(&error))),
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

fn download(
    app: &mut SettingsApp,
    update: crate::updater::UpdateInfo,
    cx: &mut Context<SettingsApp>,
) {
    if app.sections.about.busy() {
        return;
    }
    start_package_install(
        app,
        cx,
        update,
        false,
        UpdateState::Downloading(0.),
        UpdateState::Downloading,
        UpdateState::Installing,
        UpdateState::Failed,
        set_update,
    );
}

fn check_rollback(app: &mut SettingsApp, auto_install: bool, cx: &mut Context<SettingsApp>) {
    if app.sections.about.busy() {
        return;
    }
    app.sections.about.rollback = RollbackState::Checking;
    app.sections.about.rollback_checking_started = Some(Instant::now());
    let (sender, receiver) = flume::bounded(1);
    live::runtime().spawn(async move {
        let _ = sender
            .send_async(crate::check_for_stable_rollback().await)
            .await;
    });
    cx.spawn(async move |this, cx| {
        let Ok(result) = receiver.recv_async().await else {
            return;
        };
        let _ = this.update(cx, |app, cx| {
            app.sections.about.rollback_checking_started = None;
            app.sections.about.has_v2_backup = Some(crate::has_v2_config_backup());
            match result {
                Ok(Some(stable)) if auto_install => download_rollback(app, stable, cx),
                Ok(Some(stable)) => app.sections.about.rollback = RollbackState::Ready(stable),
                Ok(None) => app.sections.about.rollback = RollbackState::Unavailable,
                Err(error) => {
                    app.sections.about.rollback = RollbackState::Failed(failure_text(&error));
                }
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

fn download_rollback(
    app: &mut SettingsApp,
    stable: crate::updater::UpdateInfo,
    cx: &mut Context<SettingsApp>,
) {
    if app.sections.about.busy() {
        return;
    }
    start_package_install(
        app,
        cx,
        stable,
        true,
        RollbackState::Downloading(0.),
        RollbackState::Downloading,
        RollbackState::Installing,
        RollbackState::Failed,
        |app, state| app.sections.about.rollback = state,
    );
}

#[allow(clippy::too_many_arguments)]
fn start_package_install<S: Clone + Send + 'static>(
    app: &mut SettingsApp,
    cx: &mut Context<SettingsApp>,
    update: crate::updater::UpdateInfo,
    rollback_to_stable: bool,
    initial: S,
    downloading: fn(f32) -> S,
    installing: S,
    failed: fn(String) -> S,
    apply: impl Fn(&mut SettingsApp, S) + 'static,
) {
    apply(app, initial);
    let (sender, receiver) = flume::unbounded();
    live::runtime().spawn(async move {
        let progress_sender = sender.clone();
        // The shared helper stages the update and requests a graceful shutdown.
        let install_sender = sender.clone();
        let installing_callback = installing.clone();
        let on_progress = move |progress| {
            let _ = progress_sender.send(downloading(progress));
        };
        let on_installing = move || {
            let _ = install_sender.send(installing_callback);
        };
        let result = if rollback_to_stable {
            crate::download_and_install_stable_rollback_with_status(
                update,
                on_progress,
                on_installing,
            )
            .await
        } else {
            crate::download_and_install_update_with_status(update, on_progress, on_installing)
                .await
        };
        let state = match result {
            Ok(()) => installing,
            Err(error) => failed(failure_text(&error)),
        };
        let _ = sender.send(state);
    });
    cx.spawn(async move |this, cx| {
        while let Ok(first) = receiver.recv_async().await {
            // Chunk callbacks can be much faster than the render loop.
            let state = receiver.try_iter().last().unwrap_or(first);
            if this
                .update(cx, |app, cx| {
                    apply(app, state);
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
    cx.notify();
}

/// Windows short-time pattern, padded like JS hour/minute: '2-digit'.
/// Preserve the user's separators, clock convention and localized AM/PM.
fn current_check_time() -> String {
    let mut pattern = [0_u16; 128];
    let count = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SSHORTTIME, Some(&mut pattern)) };
    let format = if count > 1 {
        let pattern = String::from_utf16_lossy(&pattern[..count as usize - 1]);
        let mut chars = pattern.chars().peekable();
        let mut quoted = false;
        let mut padded = String::new();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                quoted = !quoted;
            }
            padded.push(ch);
            if !quoted && matches!(ch, 'h' | 'H' | 'm') {
                if chars.peek() == Some(&ch) {
                    while chars.peek() == Some(&ch) {
                        chars.next();
                    }
                }
                padded.push(ch);
            }
        }
        Some(padded.encode_utf16().chain(Some(0)).collect::<Vec<_>>())
    } else {
        None
    };
    let mut text = [0_u16; 128];
    let count = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            None,
            format
                .as_ref()
                .map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr())),
            Some(&mut text),
        )
    };
    if count > 1 {
        String::from_utf16_lossy(&text[..count as usize - 1])
    } else {
        "now".into()
    }
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let palette = app.palette;
    let hero = div()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pt(px(8.))
        .child(
            div()
                .size(px(LOGO))
                .flex_shrink_0()
                .rounded(px(22.))
                .shadow(vec![shadow(
                    palette.shadow_soft.hsla(),
                    10.,
                    28.,
                )])
                .child(
                    img(crate::settings_ui::assets::logo(LOGO, window))
                        .size(px(LOGO))
                        .rounded(px(22.)),
                ),
        )
        .child(style::h1("silence!").mt(px(18.)).text_size(px(28.)))
        .child(
            div()
                .mt(px(8.))
                .max_w(px(400.))
                .text_center()
                .text_size(px(14.))
                .line_height(relative(1.5))
                .text_color(palette.muted.hsla())
                .child("Free, open-source mic mute and volume control for Windows, with global hotkeys, an on-screen overlay and sounds."),
        )
        .child(
            div()
                .mt(px(14.))
                .h(px(26.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded_full()
                .bg(palette.accent_soft.hsla())
                .text_color(palette.accent_text.hsla())
                .text_size(px(12.))
                .font_weight(FontWeight(600.))
                .child(format!("Version {}", env!("CARGO_PKG_VERSION"))),
        );

    let state = app.sections.about.update.clone();
    let is_prerelease = crate::updater::is_prerelease_build();
    let has_v2_backup = if is_prerelease {
        *app.sections
            .about
            .has_v2_backup
            .get_or_insert_with(crate::has_v2_config_backup)
    } else {
        false
    };
    let notify = !app.snapshot.config.advanced.disable_auto_updates;
    let notify_toggle =
        controls::toggle("about-notify", notify, window, cx, |app, checked, _, cx| {
            app.update_config(cx, |config| config.advanced.disable_auto_updates = !checked)
        });
    let updates_card = form::card(cx)
        .row(status_row(app, &state, window, cx))
        .row(form::setting_row(
            "Notify when a new version is found",
            Some("Update checks still run when this is off"),
            notify_toggle,
            cx,
        ));
    let updates_card = if is_prerelease {
        let show_rollback = !matches!(app.sections.about.rollback, RollbackState::Unavailable);
        updates_card.reveal(
            "about-beta-rollback",
            show_rollback,
            rollback_row(app, has_v2_backup, window, cx),
            window,
            cx,
        )
    } else {
        updates_card
    };
    let updates = form::block()
        .child(form::section_heading("Updates", cx))
        .child(updates_card);

    let grid_row =
        |a: Stateful<Div>, b: Stateful<Div>| div().flex().gap(px(form::TILE_GAP)).child(a).child(b);
    let github = resource(
        "about-github",
        "github",
        "GitHub",
        "Source code",
        GITHUB,
        window,
        cx,
    );
    let donate = resource(
        "about-donate",
        "hand-heart-bold",
        "Donate",
        "Support development",
        DONATE,
        window,
        cx,
    );
    let issues = resource(
        "about-issues",
        "bug-bold",
        "Report an issue",
        "Found a bug?",
        ISSUES,
        window,
        cx,
    );
    let author = resource(
        "about-author",
        "user-bold",
        "Author",
        "@vertopolkaLF",
        AUTHOR,
        window,
        cx,
    );
    let resources = form::block()
        .child(form::section_heading("Resources", cx))
        .child(grid_row(github, donate))
        .child(grid_row(issues, author));

    vec![
        div()
            .id("about-overview")
            .w_full()
            .max_w(px(720.))
            .flex()
            .flex_col()
            .gap(px(form::SECTION_GAP + 4.))
            .child(hero)
            .child(updates)
            .child(resources)
            .into_any_element(),
    ]
}

const LOGO: f32 = 88.;

fn shadow(color: gpui::Hsla, y: f32, blur: f32) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

/// Link tile: icon chip, title and hint, an external-link mark on the right.
/// Hover lifts the tile and brightens it; the border never changes.
fn resource(
    id: &'static str,
    name: &'static str,
    title: &'static str,
    hint: &'static str,
    url: &'static str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let p = style::palette(cx);
    let (pointer, hover, _) = controls::hover_tween(id, window, cx);
    controls::track_pointer(
        div()
            .id(id)
            .relative()
            .top(px(-hover))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(16.))
            .py(px(14.))
            .rounded(px(14.))
            .bg(lerp(p.surface_2, p.surface_hover, hover * 0.6).hsla())
            .shadow(vec![shadow(p.shadow_faint.opacity(hover).hsla(), 8., 20.)])
            .cursor_pointer()
            .child(
                div()
                    .size(px(40.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(p.accent_soft.hsla())
                    .child(
                        svg()
                            .path(icon(name))
                            .size(px(20.))
                            .text_color(p.accent_text.hsla()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(style::label(title))
                    .child(style::desc(hint, cx)),
            )
            .child(
                svg()
                    .path(icon("square-arrow-right-up-linear"))
                    .size(px(18.))
                    .flex_shrink_0()
                    .text_color(lerp(p.muted, p.text, hover).hsla()),
            ),
        pointer,
    )
    .on_click(move |_, _, _| {
        let _ = crate::open_external(url);
    })
}

/// Widths of the control sets that share the status row's right edge.
const CHECK_W: f32 = 168.;
const RELEASE_W: f32 = 124.;
const INSTALL_W: f32 = 104.;
const PROGRESS_W: f32 = 180.;
const ROLLBACK_W: f32 = 156.;
const RETRY_W: f32 = 116.;

/// Status icon and text on the left, the action for the current state on the
/// right. Actions swap by sliding and fading; the slot's width follows them.
fn status_row(
    app: &SettingsApp,
    state: &UpdateState,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let p = app.palette;
    let busy = app.sections.about.busy();
    let checking = matches!(state, UpdateState::Checking);
    let available = matches!(state, UpdateState::Available(_));
    let downloading = matches!(state, UpdateState::Downloading(_) | UpdateState::Installing);
    let failed = matches!(state, UpdateState::Failed(_));
    let initial = !available && !failed && !downloading;

    let (title, detail): (String, Option<String>) = match state {
        UpdateState::Idle => ("Ready to check for updates".into(), None),
        UpdateState::Checking => ("Checking for updates…".into(), None),
        UpdateState::UpToDate(time) => (
            "You're up to date".into(),
            Some(format!("Checked at {time}")),
        ),
        UpdateState::Available(update) => (
            format!("Version {} is available", update.version),
            Some("Install it now or read what changed".into()),
        ),
        UpdateState::Downloading(progress) => (
            "Downloading update…".into(),
            Some(format!("{}%", progress.round() as u32)),
        ),
        UpdateState::Installing => ("Launching installer…".into(), None),
        UpdateState::Failed(error) => ("Update failed".into(), Some(error.clone())),
    };
    let (icon_name, ok, highlight, error) = match state {
        UpdateState::Idle => ("info-circle-linear", 0., 0., 0.),
        UpdateState::Checking => ("refresh-linear", 0., 0., 0.),
        UpdateState::UpToDate(_) => ("check-circle-bold", 1., 0., 0.),
        UpdateState::Available(_) | UpdateState::Downloading(_) | UpdateState::Installing => {
            ("download-minimalistic-bold", 0., 1., 0.)
        }
        UpdateState::Failed(_) => ("solar-danger-triangle-linear", 0., 0., 1.),
    };

    let (check_layer, check_opacity) = layer(
        "about-check-layer",
        initial,
        if initial { 0. } else { -10. },
        window,
        cx,
    );
    let (release_layer, release_opacity) = layer(
        "about-release-layer",
        available || failed,
        if available || failed {
            0.
        } else if downloading {
            -10.
        } else {
            10.
        },
        window,
        cx,
    );
    let (progress_layer, progress_opacity) = layer(
        "about-progress-layer",
        downloading,
        if downloading { 0. } else { 10. },
        window,
        cx,
    );
    let slot_w = anim::tween(
        window,
        cx,
        "about-actions-width",
        if available {
            RELEASE_W + 8. + INSTALL_W
        } else if failed {
            RELEASE_W + 8. + CHECK_W
        } else if downloading {
            PROGRESS_W
        } else {
            CHECK_W
        },
        LAYER,
    );

    let mut slot = div().relative().flex_shrink_0().h(px(38.)).w(px(slot_w));
    if check_opacity > 0. {
        let button = controls::button(
            "about-check",
            ButtonKind::Primary,
            None,
            Some("Check for updates".into()),
            busy,
            window,
            cx,
            |app, _, _, cx| {
                // Exiting layers stay visible while they fade; only the
                // states this button belongs to may start a check.
                if !app.sections.about.busy()
                    && !matches!(app.sections.about.update, UpdateState::Available(_))
                {
                    check(app, cx);
                }
            },
        )
        .w(px(CHECK_W));
        slot = slot.child(check_layer.child(button));
    }
    if release_opacity > 0. {
        let release_url = match state {
            UpdateState::Available(update) => update.release_url.clone(),
            _ => RELEASES.into(),
        };
        let release = controls::button(
            "about-release",
            ButtonKind::Tonal,
            None,
            Some("View release".into()),
            false,
            window,
            cx,
            move |_, _, _, _| {
                let _ = crate::open_external(&release_url);
            },
        )
        .w(px(RELEASE_W));
        let install = controls::button(
            "about-install",
            ButtonKind::Primary,
            None,
            Some(if failed { "Check for updates" } else { "Update" }.into()),
            busy,
            window,
            cx,
            |app, _, _, cx| {
                if app.sections.about.busy() {
                    return;
                }
                match app.sections.about.update.clone() {
                    UpdateState::Available(update) => download(app, update, cx),
                    UpdateState::Failed(_) => check(app, cx),
                    _ => {}
                }
            },
        )
        .w(px(if failed { CHECK_W } else { INSTALL_W }));
        slot = slot.child(release_layer.child(release).child(install));
    }
    let progress = match state {
        UpdateState::Downloading(progress) => *progress,
        UpdateState::Installing => 100.,
        _ => 0.,
    };
    if progress_opacity > 0. {
        slot = slot.child(progress_layer.child(progress_bar(
            "about-progress-width",
            progress,
            p,
            window,
            cx,
        )));
    }

    update_card_row(
        "about-status",
        icon_name,
        ok,
        highlight,
        error,
        app.sections.about.checking_started,
        checking,
        title,
        detail,
        slot,
        p,
        window,
        cx,
    )
}

fn rollback_row(
    app: &SettingsApp,
    has_v2_backup: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let p = app.palette;
    let state = &app.sections.about.rollback;
    let busy = app.sections.about.busy();
    let checking = matches!(state, RollbackState::Checking);
    let downloading = matches!(
        state,
        RollbackState::Downloading(_) | RollbackState::Installing
    );
    let failed = matches!(state, RollbackState::Failed(_));
    let initial = !downloading && !failed;

    let (title, detail): (String, Option<String>) = match state {
        RollbackState::Idle => (
            "Beta channel".into(),
            Some("Switch back to the latest stable release".into()),
        ),
        RollbackState::Checking => ("Finding stable release…".into(), None),
        RollbackState::Ready(stable) => (
            format!("Return to stable ({})", stable.version),
            Some(
                if has_v2_backup && crate::updater::rollback_restores_v2_config(&stable.version) {
                    "Restores your v2 settings backup and switches to stable"
                } else {
                    "Switches back to the latest stable release"
                }
                .into(),
            ),
        ),
        RollbackState::Downloading(progress) => (
            "Downloading stable release…".into(),
            Some(format!("{}%", progress.round() as u32)),
        ),
        RollbackState::Installing => ("Switching to stable…".into(), None),
        RollbackState::Failed(error) => ("Rollback failed".into(), Some(error.clone())),
        RollbackState::Unavailable => ("Beta channel".into(), None),
    };
    let (icon_name, highlight, error) = match state {
        RollbackState::Idle | RollbackState::Ready(_) | RollbackState::Unavailable => {
            ("restart-linear", 0., 0.)
        }
        RollbackState::Checking => ("refresh-linear", 0., 0.),
        RollbackState::Downloading(_) | RollbackState::Installing => {
            ("download-minimalistic-bold", 1., 0.)
        }
        RollbackState::Failed(_) => ("solar-danger-triangle-linear", 0., 1.),
    };

    let (action_layer, action_opacity) = layer(
        "about-rollback-action-layer",
        initial,
        if initial { 0. } else { -10. },
        window,
        cx,
    );
    let (failed_layer, failed_opacity) = layer(
        "about-rollback-failed-layer",
        failed,
        if failed {
            0.
        } else if downloading {
            -10.
        } else {
            10.
        },
        window,
        cx,
    );
    let (progress_layer, progress_opacity) = layer(
        "about-rollback-progress-layer",
        downloading,
        if downloading { 0. } else { 10. },
        window,
        cx,
    );
    let slot_w = anim::tween(
        window,
        cx,
        "about-rollback-actions-width",
        if failed {
            RELEASE_W + 8. + RETRY_W
        } else if downloading {
            PROGRESS_W
        } else {
            ROLLBACK_W
        },
        LAYER,
    );

    let mut slot = div().relative().flex_shrink_0().h(px(38.)).w(px(slot_w));
    if action_opacity > 0. {
        let button = controls::button(
            "about-rollback-switch",
            ButtonKind::Tonal,
            None,
            Some("Switch to stable".into()),
            busy,
            window,
            cx,
            |app, _, _, cx| {
                if app.sections.about.busy() {
                    return;
                }
                match app.sections.about.rollback.clone() {
                    RollbackState::Ready(stable) => download_rollback(app, stable, cx),
                    RollbackState::Idle => check_rollback(app, true, cx),
                    _ => {}
                }
            },
        )
        .w(px(ROLLBACK_W));
        slot = slot.child(action_layer.child(button));
    }
    if failed_opacity > 0. {
        let release = controls::button(
            "about-rollback-release",
            ButtonKind::Tonal,
            None,
            Some("View release".into()),
            false,
            window,
            cx,
            |_, _, _, _| {
                let _ = crate::open_external(RELEASES);
            },
        )
        .w(px(RELEASE_W));
        let retry = controls::button(
            "about-rollback-retry",
            ButtonKind::Tonal,
            None,
            Some("Try again".into()),
            busy,
            window,
            cx,
            |app, _, _, cx| {
                if !app.sections.about.busy()
                    && matches!(app.sections.about.rollback, RollbackState::Failed(_))
                {
                    check_rollback(app, true, cx);
                }
            },
        )
        .w(px(RETRY_W));
        slot = slot.child(failed_layer.child(release).child(retry));
    }
    let progress = match state {
        RollbackState::Downloading(progress) => *progress,
        RollbackState::Installing => 100.,
        _ => 0.,
    };
    if progress_opacity > 0. {
        slot = slot.child(progress_layer.child(progress_bar(
            "about-rollback-progress-width",
            progress,
            p,
            window,
            cx,
        )));
    }

    update_card_row(
        "about-rollback",
        icon_name,
        0.,
        highlight,
        error,
        app.sections.about.rollback_checking_started,
        checking,
        title,
        detail,
        slot,
        p,
        window,
        cx,
    )
}

fn progress_bar(
    id: &'static str,
    progress: f32,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let fill = anim::tween(window, cx, id, progress, Transition::new(240, Easing::Ease));
    // Overflow clips to a rectangle, so a partial fill paints square corners
    // outside this track. Reveal a full-size rounded bar through a width mask.
    div()
        .relative()
        .w(px(PROGRESS_W))
        .h(px(38.))
        .rounded(px(8.))
        .bg(p.surface_3.hsla())
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h(px(38.))
                .w(relative(fill / 100.))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(PROGRESS_W))
                        .h(px(38.))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .bg(p.tint(p.accent, Tint::Strong, p.surface_3).hsla()),
                ),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight(600.))
                .child(format!("{}%", progress.round() as u32)),
        )
}

#[allow(clippy::too_many_arguments)]
fn update_card_row(
    id_prefix: &'static str,
    icon_name: &'static str,
    ok: f32,
    highlight: f32,
    error: f32,
    checking_started: Option<Instant>,
    checking: bool,
    title: String,
    detail: Option<String>,
    slot: Div,
    p: Palette,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let ok = anim::tween(window, cx, (gpui::ElementId::from(id_prefix), "ok"), ok, anim::UI);
    let highlight = anim::tween(
        window,
        cx,
        (gpui::ElementId::from(id_prefix), "highlight"),
        highlight,
        anim::UI,
    );
    let error = anim::tween(
        window,
        cx,
        (gpui::ElementId::from(id_prefix), "error"),
        error,
        anim::UI,
    );
    let tone = lerp(
        lerp(lerp(p.muted, p.success, ok), p.accent_text, highlight),
        p.danger,
        error,
    );
    let angle = checking_started
        .map(|start| start.elapsed().as_secs_f32() % 1. * std::f32::consts::TAU)
        .unwrap_or(0.);
    if checking {
        window.request_animation_frame();
    }

    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .min_h(px(form::ROW_HEIGHT + 8.))
        .px(px(form::ROW_PAD))
        .py(px(12.))
        .flex_shrink_0()
        .child(
            svg()
                .path(icon(icon_name))
                .size(px(22.))
                .flex_shrink_0()
                .text_color(tone.hsla())
                .with_transformation(Transformation::rotate(radians(angle))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .flex_1()
                .min_w_0()
                .child(style::label(title))
                .children(detail.map(|text| style::desc(text, cx))),
        )
        .child(slot)
}

/// One set of actions in the status row's slot, anchored to its right edge.
fn layer(
    id: &'static str,
    active: bool,
    offset: f32,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> (Div, f32) {
    let opacity = anim::tween(
        window,
        cx,
        (gpui::ElementId::from(id), "opacity"),
        active as u8 as f32,
        LAYER,
    );
    let y = anim::tween(window, cx, (gpui::ElementId::from(id), "y"), offset, LAYER);
    (
        div()
            .absolute()
            .right_0()
            .top(px(y))
            .h(px(38.))
            .flex()
            .gap(px(8.))
            .opacity(opacity),
        opacity,
    )
}

/// A sentence for the status row. The anyhow chain is for the log: its top
/// context ("latest GitHub release response") means nothing to a person.
fn failure_text(error: &anyhow::Error) -> String {
    eprintln!("update failed: {error:?}");
    if error.to_string().starts_with("Use View release") {
        return error.to_string();
    }
    if error.to_string().contains("SHA-256") || error.to_string().contains("checksum") {
        return "Could not verify the update package. Open the release page to check the download."
            .into();
    }
    let http = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<reqwest::Error>());
    match http {
        Some(http) if matches!(http.status().map(|s| s.as_u16()), Some(403 | 429)) => {
            "GitHub is limiting update checks right now. Try again in an hour.".into()
        }
        Some(http) if http.status().is_some_and(|s| s.is_server_error()) => {
            "GitHub is having trouble. Try again later.".into()
        }
        Some(http) if http.is_connect() || http.is_timeout() || http.is_request() => {
            "Couldn't reach GitHub. Check your internet connection.".into()
        }
        _ => "Something went wrong. Try again later.".into(),
    }
}
