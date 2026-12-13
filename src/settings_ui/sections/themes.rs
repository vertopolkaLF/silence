//! Theme gallery for both overlays. Every card is a still frame of the real
//! overlay in that theme; one click applies it.
use crate::settings_ui::{
    SettingsApp, anim,
    assets::icon,
    color::lerp,
    controls::{self, SegmentedToggleOption, segmented_toggle},
    shell::nav::SettingsTab,
    style::{self, BLOCK_GAP},
};
use super::form;

mod picker;
use gpui::{prelude::*, *};

/// Which overlay the gallery dresses.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Target {
    #[default]
    Microphone,
    Volume,
}

#[derive(Default)]
pub(crate) struct State {
    pub target: Target,
    editing_color: Option<(Target, bool)>,
    picker: Option<picker::Hsv>,
}

const COLUMNS: usize = 2;
const TILE_GAP: f32 = 12.;
const STAGE_HEIGHT: f32 = 104.;
const STAGE_INSET: f32 = 6.;
/// Previews are drawn a little smaller than on screen so long labels fit.
const PREVIEW_SCALE: f32 = 0.82;
/// Volume level the OSD previews show.
const PREVIEW_PERCENT: u8 = 64;

/// Sidebar icon and one-line description of a theme.
pub(crate) fn theme_meta(id: &str) -> (&'static str, &'static str) {
    match id {
        "Opal" => ("pallete-2-linear", "Warm ivory, violet accents and a lilac edge"),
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
        "Airline" => ("volume-loud-linear", "Floating text and a fine scale"),
        _ => ("moon-linear", "Charcoal surface with a glowing status stripe"),
    }
}

fn theme_label(id: &str) -> &'static str {
    crate::gpui_overlay::theme::THEMES
        .iter()
        .find(|(theme, _)| *theme == id)
        .map_or(crate::gpui_overlay::theme::DEFAULT_THEME, |(_, label)| label)
}

/// "Theme" card row for the Overlay and OSD pages: the current theme and a way
/// to the gallery, already showing that overlay.
pub(crate) fn theme_link(
    id: &'static str,
    target: Target,
    current: &str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let p = style::palette(cx);
    let (icon_name, detail) = theme_meta(current);
    let browse = controls::button(
        id,
        controls::ButtonKind::Tonal,
        Some("pallete-2-linear"),
        Some("Browse themes".into()),
        false,
        window,
        cx,
        move |app, _, _, cx| {
            app.sections.themes.target = target;
            app.sections.themes.picker = None;
            app.sections.themes.editing_color = None;
            app.open_select = None;
            app.nav.select(SettingsTab::Themes);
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
                .child(style::desc(detail, cx)),
        )
        .child(browse)
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let target = app.sections.themes.target;
    let switch = segmented_toggle(
        "themes-target",
        match target {
            Target::Microphone => "mic",
            Target::Volume => "volume",
        },
        vec![
            SegmentedToggleOption::new("mic", "Microphone overlay").icon("microphone-3-linear"),
            SegmentedToggleOption::new("volume", "Volume OSD")
                .icon("slider-minimalistic-horizontal-linear"),
        ],
        window,
        cx,
        |app, value, _, cx| {
            app.sections.themes.target = if value.as_ref() == "volume" {
                Target::Volume
            } else {
                Target::Microphone
            };
            cx.notify();
        },
    );
    // The previews swap at once and settle in, so the grid itself never moves.
    let swap = anim::tween(
        window,
        cx,
        (ElementId::from("themes-target"), "swap"),
        (target == Target::Volume) as u8 as f32,
        anim::UI,
    );
    let settle = 1. - (swap - (target == Target::Volume) as u8 as f32).abs();

    let current = match target {
        Target::Microphone => app.snapshot.config.overlay.theme.clone(),
        Target::Volume => app.snapshot.config.volume.osd.theme.clone(),
    };
    // Room for one preview: the content column split into the grid's columns.
    let viewport = window.viewport_size().width.as_f32();
    let column = ((viewport.min(240. + 76. + 10. + 720.) - 240. - 76. - 10.
        - TILE_GAP * (COLUMNS - 1) as f32)
        / COLUMNS as f32)
        .max(160.);
    let stage_width = column - STAGE_INSET * 2. - 2.;

    let mut grid = div().flex().flex_col().gap(px(TILE_GAP)).max_w(px(720.));
    // Pin the entry selection only. Reordering under the pointer on each
    // click would make it difficult to compare neighboring themes.
    let initial = window.use_keyed_state(
        ("gallery-initial", target as usize), cx, |_, _| current.clone(),
    );
    let mut themes = crate::gpui_overlay::theme::THEMES.to_vec();
    themes.sort_by_key(|(id, _)| *id != initial.read(cx).as_str());
    for row in themes.chunks(COLUMNS) {
        let mut line = div().flex().gap(px(TILE_GAP));
        for (id, label) in row {
            let preview = fitted_preview(
                app, target, id, None, stage_width - 24.,
                STAGE_HEIGHT - 2. * STAGE_INSET - 16., PREVIEW_SCALE, window,
            );
            line = line.child(tile(
                id,
                label,
                *id == current,
                target,
                preview,
                settle,
                window,
                cx,
            ));
        }
        for _ in row.len()..COLUMNS {
            line = line.child(div().flex_1());
        }
        grid = grid.child(line);
    }

    vec![
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .max_w(px(720.))
            .child(form::page_title("Themes", None))
            .child(switch)
            .child(grid.mt(px(BLOCK_GAP)))
            .into_any_element(),
    ]
}

/// Place a still frame of the selected overlay inside the display bounds.
/// Use the same percentages as desktop placement, including at both edges.
pub(crate) fn display_preview(
    app: &SettingsApp,
    target: Target,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let config = &app.snapshot.config;
    let (theme, x, y, scale, id) = match target {
        Target::Microphone => {
            let o = &config.overlay;
            (&o.theme, o.position_x as f32, o.position_y as f32, o.scale, "overlay-theme")
        }
        Target::Volume => {
            let o = &config.volume.osd;
            (&o.theme, o.position_x, o.position_y, o.scale, "volume-osd-theme")
        }
    };
    let x = (x / 100.).clamp(0., 1.);
    let y = (y / 100.).clamp(0., 1.);
    let width = (window.viewport_size().width.as_f32() - 240. - 76. - 10.).min(720.);
    let seeds = crate::gpui_overlay::preview::color_seeds(theme, target == Target::Volume);
    let editing = app.sections.themes.editing_color
        .filter(|(owner, _)| *owner == target && seeds.is_some())
        .map(|(_, muted)| muted);
    let frame = fitted_preview(app, target, theme, editing, width - 32., 126., scale as f32 * 0.009, window);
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
                    div()
                        .absolute()
                        .left(relative(x))
                        .top(relative(y))
                        .child(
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
    form::block()
        .child(stage)
        .child(
            form::card(cx)
                .row(theme_link(id, target, theme, window, cx))
                .reveal(
                    if target == Target::Volume { "osd-colors" } else { "mic-colors" },
                    seeds.is_some(),
                    color_controls(app, target, theme, seeds.unwrap_or_default(), editing, window, cx),
                    window,
                    cx,
                ),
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
            Target::Volume => (&config.volume.osd.theme, &mut config.volume.osd.theme_colors),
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
) -> Div {
    use controls::ButtonKind;
    let config = &app.snapshot.config;
    let saved = match target {
        Target::Microphone => config.overlay.theme_colors.get(theme),
        Target::Volume => config.volume.osd.theme_colors.get(theme),
    }
    .copied()
    .unwrap_or_default();
    let colors = [saved[0].unwrap_or(defaults[0]), saved[1].unwrap_or(defaults[1])];
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().child(style::label("Theme colors")));
    for (muted, id, label) in [(false, "color-normal", "Normal"), (true, "color-muted", "Muted")] {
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
    let mut palette = div().flex().items_center().gap(px(2.)).pt(px(12.));
    let samples = [
        0xff5268, 0xff934d, 0xffd45c, 0xb0ed60, 0x49d69e, 0x19def5, 0x598aff, 0xa87aff, 0xff61c1, 0xffffff,
    ];
    let focus_color = style::palette(cx).focus.hsla();
    for (index, seed) in samples.into_iter().enumerate() {
        let id = ElementId::from(("color-sample", index));
        let focus = window
            .use_keyed_state((id.clone(), "focus"), cx, |_, cx| cx.focus_handle().tab_stop(true))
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
                        d.child(svg().path(icon("check-mark")).size(px(15.)).text_color(rgb(0x19151e)))
                    }),
            )
            .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    set_color(app, target, muted, Some(seed), cx);
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(move |app, _, _, cx| set_color(app, target, muted, Some(seed), cx)));
        palette = palette.child(swatch);
    }
    let color = colors[muted as usize];
    let custom = editing.and(app.sections.themes.picker);
    let toggle = controls::button(
        "theme-color-custom",
        if custom.is_some() { ButtonKind::Primary } else { ButtonKind::Tonal },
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
        palette.child(div().flex_1()).child(toggle).child(div().w(px(6.))).child(reset),
    );
    if let Some(hsv) = custom {
        let hsv = if hsv.rgb() == color { hsv } else { picker::Hsv::from_rgb(color) };
        editor = editor.child(picker::render(target, muted, hsv, window, cx));
    }
    form::row_box().child(row).child(form::collapse(
        if target == Target::Volume {
            "osd-color-editor"
        } else {
            "mic-color-editor"
        },
        editing.is_some(),
        editor,
        window,
        cx,
    ))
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
    settle: f32,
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
    let (_, detail) = theme_meta(id);
    let apply = move |app: &mut SettingsApp, cx: &mut Context<SettingsApp>| match target {
        Target::Microphone => app.update_config(cx, |config| {
            if config.overlay.theme != id {
                config.overlay.icon_pair =
                    crate::gpui_overlay::theme::default_icon_pair(id).to_string();
                config.overlay.theme = id.to_string();
            }
        }),
        Target::Volume => app.update_config(cx, |config| {
            config.volume.osd.theme = id.to_string();
        }),
    };
    let apply = std::rc::Rc::new(apply);
    let key_apply = apply.clone();
    let stage = div()
        .relative()
        .h(px(STAGE_HEIGHT))
        .m(px(STAGE_INSET))
        .mb_0()
        .rounded(px(10.))
        .overflow_hidden()
        // A flat, quiet stage for the overlay to sit on.
        .bg(p.surface.hsla())
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .top(px(6. * (1. - settle)))
                .opacity(settle)
                .w(px(preview.width))
                .h(px(preview.height))
                .child(preview.element),
        );
    let footer = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .pt(px(10.))
        .pb(px(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight(650.))
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(lerp(p.text, p.accent_text, active).hsla())
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(relative(1.3))
                        .text_color(p.muted.hsla())
                        .child(detail),
                ),
        )
        .child(
            div()
                .size(px(20.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(p.accent.opacity(active).hsla())
                .child(
                    svg()
                        .path(icon("check-mark"))
                        .size(px(12.))
                        .text_color(p.on_accent.opacity(active).hsla()),
                ),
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
            .rounded(px(14.))
            // The check badge marks the chosen theme; no outline.
            .bg(lerp(
                lerp(p.surface_2, p.surface_hover, hover),
                p.accent_soft,
                active * 0.6,
            )
            .hsla())
            .child(stage)
            .child(footer),
        pointer,
    )
    .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            key_apply(app, cx);
            cx.stop_propagation();
        }
    }))
    .on_click(cx.listener(move |app, _, _, cx| apply(app, cx)))
}
