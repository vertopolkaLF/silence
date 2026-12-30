//! Theme gallery for both overlays. Every card is a still frame of the real
//! overlay in that theme; one click applies it.
use super::form;
use crate::settings_ui::{SettingsApp, anim, assets::icon, color::lerp, controls, style};

mod fonts;
mod picker;
use gpui::{prelude::*, *};
use std::rc::Rc;

/// Which overlay the gallery dresses.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Target {
    #[default]
    Microphone,
    Volume,
}

#[derive(Default)]
pub(crate) struct State {
    gallery: Option<Target>,
    font_options: Option<Rc<Vec<controls::SelectOption>>>,
    editing_color: Option<(Target, bool)>,
    picker: Option<picker::Hsv>,
}

impl State {
    pub(crate) fn close(&mut self) {
        self.gallery = None;
        self.editing_color = None;
        self.picker = None;
    }
}

const STAGE_HEIGHT: f32 = 50.;
const LABEL_HEIGHT: f32 = 26.;
const VISIBLE_ROWS: f32 = 3.;
const GRID_HEIGHT: f32 =
    VISIBLE_ROWS * (STAGE_HEIGHT + LABEL_HEIGHT) + (VISIBLE_ROWS - 1.) * form::TILE_GAP;
// The theme row already supplies 10px below its controls.
const GALLERY_TOP: f32 = 4.;
const GALLERY_BOTTOM: f32 = 14.;
/// Previews are drawn a little smaller than on screen so long labels fit.
const PREVIEW_SCALE: f32 = 0.82;
/// Volume level the OSD previews show.
const PREVIEW_PERCENT: u8 = 64;

/// Theme icon and one-line description of a theme.
pub(crate) fn theme_meta(id: &str) -> (&'static str, &'static str) {
    match id {
        "Opal" => (
            "pallete-2-linear",
            "Warm ivory, violet accents and a lilac edge",
        ),
        "Windows" => ("microsoft-windows", "Native acrylic flyout"),
        "MaterialYou" => ("material-design", "Tonal colors from your accent"),
        "Cute" => ("heart-linear", "Pastel sticker"),
        "CuteSticker" => ("heart-linear", "Die-cut sticker, stick & peel motion"),
        "Neon" => ("bolt-linear", "Glowing tube sign"),
        "Brutalism" => ("box-linear", "Flat slab, hard shadow"),
        "Terminal" => ("monitor-linear", "Upward scan lines, blinking underscore"),
        "Blueprint" => ("tuning-2-linear", "Drafting grid, precise square frame"),
        "Cassette" => ("box-linear", "Cream tape label with a three-color stripe"),
        "Paper" => ("box-linear", "Ruled note, red margin, ink lettering"),
        "Radar" => ("monitor-linear", "Instrument panel, pulsing signal rings"),
        "Silk" => ("magic-stick-3-bold", "Soft glass and a voice waveform"),
        "Studio76" => ("tuning-2-linear", "Studio hardware and LED meters"),
        "Punch" => ("bolt-linear", "Bold ink and a striped level bar"),
        "Orbit" => ("vinyl-linear", "Circular gauge and a luminous rim"),
        "EPaper" => ("monitor-linear", "LCD segments on pale green"),
        "Sprint" => ("bolt-linear", "Condensed lettering and diagonal lime bars"),
        "Mixtape" => ("vinyl-linear", "Handwritten labels and a mint underline"),
        "Airline" => ("volume-loud-linear", "Floating text and a fine scale"),
        _ => (
            "moon-linear",
            "Charcoal surface with a glowing status stripe",
        ),
    }
}

fn theme_label(id: &str) -> &'static str {
    crate::gpui_overlay::theme::THEMES
        .iter()
        .find(|(theme, _)| *theme == id)
        .map_or(crate::gpui_overlay::theme::DEFAULT_THEME, |(_, label)| {
            label
        })
}

fn apply_theme(
    app: &mut SettingsApp,
    target: Target,
    id: &'static str,
    cx: &mut Context<SettingsApp>,
) {
    app.sections.themes.picker = None;
    app.sections.themes.editing_color = None;
    app.update_config(cx, |config| match target {
        Target::Microphone if config.overlay.theme != id => {
            config.overlay.icon_pair =
                crate::gpui_overlay::theme::default_icon_pair(id).to_string();
            config.overlay.theme = id.to_string();
        }
        Target::Volume => config.volume.osd.theme = id.to_string(),
        _ => {}
    });
    cx.notify();
}

fn theme_row(
    id: &'static str,
    target: Target,
    current: &str,
    open: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let themes = crate::gpui_overlay::theme::THEMES;
    let index = themes
        .iter()
        .position(|(key, _)| *key == current)
        .unwrap_or(0);
    let previous = (index + themes.len() - 1) % themes.len();
    let next = (index + 1) % themes.len();
    let mut actions = div().flex().gap(px(6.)).flex_shrink_0();
    for (key, icon, destination) in [
        ("previous", "alt-arrow-left-linear", previous),
        ("next", "alt-arrow-right-linear", next),
    ] {
        actions = actions.child(controls::button(
            (ElementId::from(id), key),
            controls::ButtonKind::Icon,
            Some(icon),
            None,
            false,
            window,
            cx,
            move |app, _, _, cx| apply_theme(app, target, themes[destination].0, cx),
        ));
    }
    let p = style::palette(cx);
    let (icon_name, detail) = theme_meta(current);
    let browse = controls::button(
        id,
        controls::ButtonKind::Tonal,
        Some("pallete-2-linear"),
        Some(if open { "Close gallery" } else { "All themes" }.into()),
        false,
        window,
        cx,
        move |app, _, _, cx| {
            app.sections.themes.gallery = (!open).then_some(target);
            app.sections.themes.picker = None;
            app.sections.themes.editing_color = None;
            app.open_select = None;
            cx.notify();
        },
    );
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .flex_shrink_0()
        .min_h(px(super::form::ROW_HEIGHT))
        .px(px(super::form::ROW_PAD))
        .py(px(10.))
        .child(
            div()
                .size(px(36.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(10.))
                .bg(p.surface_3.hsla())
                .child(
                    svg()
                        .path(icon(icon_name))
                        .size(px(18.))
                        .text_color(p.accent_text.hsla()),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w_0()
                .flex_1()
                .child(style::label(format!("Theme: {}", theme_label(current))))
                .child(
                    style::desc(detail, cx)
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .overflow_hidden(),
                ),
        )
        .child(actions.child(browse.w(px(154.))))
}

fn gallery(
    app: &SettingsApp,
    target: Target,
    current: &str,
    width: f32,
    open: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let progress = anim::tween(
        window,
        cx,
        ("theme-gallery", target as usize),
        open as u8 as f32,
        anim::UI,
    );
    if progress <= 0.001 {
        return div().h(px(0.)).flex_shrink_0();
    }
    // Leave room for the level bar without wasting that space on microphone icons.
    let columns = match target {
        Target::Microphone => 4,
        Target::Volume => 3,
    };
    let column =
        (width - 2. * form::ROW_PAD - form::TILE_GAP * (columns - 1) as f32) / columns as f32;
    let mut grid = div().flex().flex_col().gap(px(form::TILE_GAP));
    // Keep the grid order stable while the gallery stays open and while it slides closed.
    let initial = window.use_keyed_state(("gallery-initial", target as usize), cx, |_, _| {
        current.to_owned()
    });
    let mut themes = crate::gpui_overlay::theme::THEMES.to_vec();
    themes.sort_by_key(|(id, _)| *id != initial.read(cx).as_str());
    for row in themes.chunks(columns) {
        let mut line = div().flex().flex_shrink_0().gap(px(form::TILE_GAP));
        for (id, label) in row {
            let preview = fitted_preview(
                app,
                target,
                id,
                None,
                column - 16.,
                STAGE_HEIGHT - 12.,
                PREVIEW_SCALE,
                window,
            );
            line = line.child(tile(id, label, *id == current, target, preview, window, cx));
        }
        for _ in row.len()..columns {
            line = line.child(div().flex_1());
        }
        grid = grid.child(line);
    }

    div()
        .h(px((GALLERY_TOP + GRID_HEIGHT + GALLERY_BOTTOM) * progress))
        .px(px(form::ROW_PAD))
        .flex_shrink_0()
        .overflow_hidden()
        .opacity(progress)
        // Let the grid scroll first, then keep the page behind it still.
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id(("theme-grid", target as usize))
                .mt(px(GALLERY_TOP))
                .h(px(GRID_HEIGHT))
                .overflow_y_scroll()
                .child(grid),
        )
}

/// Place a still frame of the selected overlay inside the display bounds.
/// Use the same percentages as desktop placement, including at both edges.
pub(crate) fn display_preview(
    app: &mut SettingsApp,
    target: Target,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let font_rows = fonts::rows(app, target, window, cx);
    let config = &app.snapshot.config;
    let (theme, x, y, scale, id) = match target {
        Target::Microphone => {
            let o = &config.overlay;
            (
                &o.theme,
                o.position_x as f32,
                o.position_y as f32,
                o.scale,
                "overlay-theme",
            )
        }
        Target::Volume => {
            let o = &config.volume.osd;
            (
                &o.theme,
                o.position_x,
                o.position_y,
                o.scale,
                "volume-osd-theme",
            )
        }
    };
    let x = (x / 100.).clamp(0., 1.);
    let y = (y / 100.).clamp(0., 1.);
    let width = (window.viewport_size().width.as_f32() - 240. - 76. - 10.).min(720.);
    let seeds = crate::gpui_overlay::preview::color_seeds(theme, target == Target::Volume);
    let editing = app
        .sections
        .themes
        .editing_color
        .filter(|(owner, _)| *owner == target && seeds.is_some())
        .map(|(_, muted)| muted);
    let frame = fitted_preview(
        app,
        target,
        theme,
        editing,
        width - 32.,
        126.,
        scale as f32 * 0.009,
        window,
    );
    let radius = px(14.);
    let stage = div()
        .relative()
        .w_full()
        .h(px(158.))
        .rounded(radius)
        .overflow_hidden()
        .bg(style::palette(cx).surface.hsla())
        .child(
            img(SharedString::from("settings-landscape.svg"))
                .absolute()
                .size_full()
                .rounded(radius)
                .object_fit(ObjectFit::Fill),
        )
        .child(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                .top(px(12.))
                .bottom(px(12.))
                .child(
                    div().absolute().left(relative(x)).top(relative(y)).child(
                        div()
                            .relative()
                            .left(px(-x * frame.width))
                            .top(px(-y * frame.height))
                            .w(px(frame.width))
                            .h(px(frame.height))
                            .child(frame.element),
                    ),
                ),
        );
    let open = app.sections.themes.gallery == Some(target);
    // Keep both reveals at the same level so the row never animates the
    // editor's already animated height a second time.
    let (colors_row, editor) = color_controls(
        app,
        target,
        theme,
        seeds.unwrap_or_default(),
        editing,
        window,
        cx,
    );
    form::block().child(stage).child(
        form::card(cx)
            .row(
                div()
                    .flex()
                    .flex_col()
                    .child(theme_row(id, target, theme, open, window, cx))
                    .child(gallery(app, target, theme, width, open, window, cx)),
            )
            .reveal(
                if target == Target::Volume {
                    "osd-colors"
                } else {
                    "mic-colors"
                },
                seeds.is_some(),
                colors_row,
                window,
                cx,
            )
            .details(editor)
            .row(font_rows),
    )
}

fn set_color(
    app: &mut SettingsApp,
    target: Target,
    muted: bool,
    value: Option<u32>,
    cx: &mut Context<SettingsApp>,
) {
    if app.sections.themes.picker.is_some() && value.is_none() {
        app.sections.themes.picker = None;
    }
    app.update_config(cx, |config| {
        let (theme, colors) = match target {
            Target::Microphone => (&config.overlay.theme, &mut config.overlay.theme_colors),
            Target::Volume => (
                &config.volume.osd.theme,
                &mut config.volume.osd.theme_colors,
            ),
        };
        let pair = colors.entry(theme.clone()).or_default();
        pair[muted as usize] = value;
        if *pair == [None; 2] {
            colors.remove(theme);
        }
    });
}

fn color_controls(
    app: &SettingsApp,
    target: Target,
    theme: &str,
    defaults: [u32; 2],
    editing: Option<bool>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> (Div, Div) {
    use controls::ButtonKind;
    let config = &app.snapshot.config;
    let saved = match target {
        Target::Microphone => config.overlay.theme_colors.get(theme),
        Target::Volume => config.volume.osd.theme_colors.get(theme),
    }
    .copied()
    .unwrap_or_default();
    let colors = [
        saved[0].unwrap_or(defaults[0]),
        saved[1].unwrap_or(defaults[1]),
    ];
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().child(style::label("Theme colors")));
    for (muted, id, label) in [
        (false, "color-normal", "Normal"),
        (true, "color-muted", "Muted"),
    ] {
        let active = editing == Some(muted);
        let kind = if active {
            ButtonKind::Primary
        } else {
            ButtonKind::Tonal
        };
        let button = controls::button(
            id,
            kind,
            None,
            Some(label.into()),
            false,
            window,
            cx,
            move |app, _, _, cx| {
                app.sections.themes.picker = None;
                app.sections.themes.editing_color = (!active).then_some((target, muted));
                cx.notify();
            },
        )
        .child(
            div()
                .size(px(18.))
                .rounded_full()
                .border_1()
                .border_color(gpui::rgba(0xffffff70))
                .bg(rgb(colors[muted as usize])),
        );
        row = row.child(button);
    }

    let muted = editing.unwrap_or(false);
    let selected = saved[muted as usize];
    let reset = controls::button(
        "theme-color-reset",
        ButtonKind::Tonal,
        None,
        Some("Reset".into()),
        selected.is_none(),
        window,
        cx,
        move |app, _, _, cx| set_color(app, target, muted, None, cx),
    );
    let mut palette = div().flex().items_center().gap(px(2.));
    let samples = [
        0xff5268, 0xff934d, 0xffd45c, 0xb0ed60, 0x49d69e, 0x19def5, 0x598aff, 0xa87aff, 0xff61c1,
        0xffffff,
    ];
    let focus_color = style::palette(cx).focus.hsla();
    for (index, seed) in samples.into_iter().enumerate() {
        let id = ElementId::from(("color-sample", index));
        let focus = window
            .use_keyed_state((id.clone(), "focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let swatch = div()
            .id(id)
            .track_focus(&focus)
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, focus_color))
            .size(px(29.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.opacity(0.8))
            .child(
                div()
                    .size(px(24.))
                    .rounded_full()
                    .bg(rgb(seed))
                    .border_1()
                    .border_color(gpui::rgba(0x88888855))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected == Some(seed), |d| {
                        d.child(
                            svg()
                                .path(icon("check-mark"))
                                .size(px(15.))
                                .text_color(rgb(0x19151e)),
                        )
                    }),
            )
            .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    set_color(app, target, muted, Some(seed), cx);
                    cx.stop_propagation();
                }
            }))
            .on_click(
                cx.listener(move |app, _, _, cx| set_color(app, target, muted, Some(seed), cx)),
            );
        palette = palette.child(swatch);
    }
    let color = colors[muted as usize];
    let custom = editing.and(app.sections.themes.picker);
    let toggle = controls::button(
        "theme-color-custom",
        if custom.is_some() {
            ButtonKind::Primary
        } else {
            ButtonKind::Tonal
        },
        Some("pallete-2-linear"),
        Some("Custom".into()),
        false,
        window,
        cx,
        move |app, _, _, cx| {
            app.sections.themes.picker = custom.is_none().then(|| picker::Hsv::from_rgb(color));
            cx.notify();
        },
    );
    let mut editor = div().flex().flex_col().child(
        palette
            .child(div().flex_1())
            .child(toggle)
            .child(div().w(px(6.)))
            .child(reset),
    );
    if let Some(hsv) = custom {
        let hsv = if hsv.rgb() == color {
            hsv
        } else {
            picker::Hsv::from_rgb(color)
        };
        editor = editor.child(picker::render(target, muted, hsv, window, cx));
    }
    let details = form::collapse_with_transition(
        if target == Target::Volume {
            "osd-color-editor"
        } else {
            "mic-color-editor"
        },
        editing.is_some(),
        editor.px(px(form::ROW_PAD)).pb(px(14.)),
        anim::Transition::new(120, anim::Easing::EaseOut),
        window,
        cx,
    );
    (form::row_box().child(row), details)
}

/// Still frame of `theme`, shrunk further when it would not fit the stage.
fn fitted_preview(
    app: &SettingsApp,
    target: Target,
    theme: &str,
    preview_muted: Option<bool>,
    max_width: f32,
    limit: f32,
    scale: f32,
    window: &mut Window,
) -> crate::gpui_overlay::preview::Preview {
    let draw = |scale: f32, window: &mut Window| match target {
        Target::Microphone => crate::gpui_overlay::preview::mic(
            &app.snapshot.config.overlay,
            theme,
            preview_muted.unwrap_or_else(|| app.snapshot.muted.unwrap_or(true)),
            scale,
            window,
        ),
        Target::Volume => crate::gpui_overlay::volume::preview::level(
            &app.snapshot.config.volume,
            theme,
            PREVIEW_PERCENT,
            preview_muted.unwrap_or(false),
            scale,
            window,
        ),
    };
    let first = draw(scale, window);
    let fit = (max_width / first.width.max(1.)).min(limit / first.height.max(1.));
    if fit < 1. {
        draw(scale * fit, window)
    } else {
        first
    }
}

#[allow(clippy::too_many_arguments)]
fn tile(
    id: &'static str,
    label: &'static str,
    selected: bool,
    target: Target,
    preview: crate::gpui_overlay::preview::Preview,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let p = style::palette(cx);
    let key: SharedString = match target {
        Target::Microphone => format!("theme-tile-mic-{id}"),
        Target::Volume => format!("theme-tile-volume-{id}"),
    }
    .into();
    let (pointer, hover, _) = controls::hover_tween(key.clone(), window, cx);
    let active = anim::tween(
        window,
        cx,
        (ElementId::from(key.clone()), "selected"),
        selected as u8 as f32,
        anim::UI,
    );
    let focus = window
        .use_keyed_state((ElementId::from(key.clone()), "focus"), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let stage = div()
        .h(px(STAGE_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .w(px(preview.width))
                .h(px(preview.height))
                .child(preview.element),
        );
    let footer = div()
        .h(px(LABEL_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .px(px(4.))
        .pb(px(8.))
        .text_size(px(12.))
        .font_weight(FontWeight(600.))
        .text_color(lerp(p.text, p.accent_text, active).hsla())
        .when(selected, |row| {
            row.child(
                svg()
                    .path(icon("check-mark"))
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(p.accent_text.hsla()),
            )
        })
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .child(label),
        );
    controls::track_pointer(
        div()
            .id(key)
            .track_focus(&focus)
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(lerp(
                lerp(p.surface_3, p.surface_hover, hover),
                lerp(p.accent_soft, p.accent_soft_hover, hover),
                active,
            )
            .hsla())
            .child(stage)
            .child(footer),
        pointer,
    )
    .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            apply_theme(app, target, id, cx);
            cx.stop_propagation();
        }
    }))
    .on_click(cx.listener(move |app, _, _, cx| apply_theme(app, target, id, cx)))
}
