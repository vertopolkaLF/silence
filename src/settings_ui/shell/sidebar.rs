//! Task navigation with a single animated outline for the current page.
use super::nav::SettingsTab;
use crate::settings_ui::{
    SettingsApp,
    anim::{self, Easing, Transition, UI},
    assets::icon,
    color::{Oklch, TRANSPARENT, lerp},
    controls,
};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Styled, Transformation,
    Window, div, prelude::*, px, radians, size, svg,
};

const ITEM_INSET: f32 = 16.;
const CHILD_H: f32 = 28.;
const CHILD_GAP: f32 = 2.;
const OUTLINE_PAD: f32 = 4.;
const GROUP: Transition = Transition::new(260, Easing::EaseInOut);
const PRESS: Transition = Transition::new(90, Easing::EaseOut);

fn group_label(text: &'static str, palette: crate::settings_ui::theme::Palette) -> gpui::Div {
    div()
        .h(px(22.))
        .px(px(ITEM_INSET))
        .flex()
        .items_center()
        .flex_shrink_0()
        .text_size(px(10.5))
        .font_weight(FontWeight(700.))
        .text_color(palette.faint.hsla())
        .child(text)
}

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> impl IntoElement {
    let mut sidebar = div()
        .id("sidebar")
        .w(px(240.))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .pt(px(62.))
        .px(px(12.))
        .pb(px(12.))
        .overflow_hidden();
    for &tab in SettingsTab::ALL {
        if tab == SettingsTab::Hotkeys {
            sidebar = sidebar.child(group_label("CONTROLS", app.palette));
        }
        if tab == SettingsTab::Overlay {
            sidebar = sidebar
                .child(
                    div()
                        .mx(px(ITEM_INSET))
                        .mt(px(8.))
                        .mb(px(4.))
                        .h(px(1.))
                        .flex_shrink_0()
                        .bg(app.palette.border.hsla()),
                )
                .child(group_label("FEEDBACK", app.palette));
        }
        if tab == SettingsTab::General {
            sidebar = sidebar.child(div().flex_1());
        }
        let open = app.nav.active_tab == tab && app.nav.outline_open;
        let t = anim::tween(
            window,
            cx,
            ("outline", tab.order()),
            open as u8 as f32,
            GROUP,
        );
        sidebar = sidebar.child(nav_item(app, tab, t, window, cx));
        if t <= 0.001 || tab.outline().is_empty() {
            continue;
        }
        let count = tab.outline().len();
        let outline_h =
            CHILD_H * count as f32 + CHILD_GAP * count.saturating_sub(1) as f32 + OUTLINE_PAD;
        let mut outline = div()
            .flex()
            .flex_col()
            .gap(px(CHILD_GAP))
            .flex_shrink_0()
            .overflow_hidden()
            .h(px(outline_h * t))
            .opacity(t);
        for (index, section) in tab.outline().iter().enumerate() {
            let key = tab.order() * 16 + index;
            let id = section.id;
            let active = if tab == SettingsTab::Overlay {
                app.sections.overlay.active_section_id() == id
            } else {
                app.nav.active_section == id
            };
            let p = app.palette;
            let pointer = anim::pointer(window, cx, ("anchor-pointer", key));
            let ptr = *pointer.read(cx);
            let hover = anim::tween(window, cx, ("anchor-hover", key), ptr.highlighted() as u8 as f32, UI);
            let press = anim::tween(
                window,
                cx,
                ("anchor-press", key),
                ptr.pressed as u8 as f32,
                PRESS,
            );
            let on = anim::tween(window, cx, ("outline-active", key), active as u8 as f32, UI);
            let bg = lerp(
                lerp(TRANSPARENT, p.surface_color(2), hover),
                p.surface_color(3),
                press * 0.75,
            );
            let fg = lerp(lerp(p.muted, p.text, hover), p.accent_text, on);
            let row = div()
                .id(("anchor", key))
                .relative()
                .top(px(1. * press))
                .ml(px(ITEM_INSET))
                .flex()
                .items_center()
                .h(px(CHILD_H))
                .flex_shrink_0()
                .rounded(px(7.))
                .pl(px(31.))
                .bg(bg.hsla())
                .text_size(px(13.))
                .text_color(fg.opacity(1. - 0.12 * press).hsla())
                .font_weight(FontWeight(500.))
                .when(open, |el| {
                    controls::track_pointer(el, pointer)
                        .tab_index(0)
                        .focus_visible(move |s| controls::focus_outline(s, p.focus.hsla()))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if tab == SettingsTab::Overlay {
                                app.nav.select(tab);
                                crate::settings_ui::sections::overlay::select_section(app, id);
                            } else {
                                app.nav.select_section(tab, id);
                            }
                            cx.notify();
                        }))
                })
                .child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .w(px(1.))
                        .h_full()
                        .bg(p.border.hsla()),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(9.))
                        .top(px((CHILD_H - 16.) * 0.5))
                        .w(px(3.))
                        .h(px(16.))
                        .rounded_full()
                        .bg(p.accent_text.opacity(on).hsla()),
                )
                .child(section.label);
            outline = outline.child(row);
        }
        sidebar = sidebar.child(outline);
    }
    sidebar
}

fn nav_item(
    app: &mut SettingsApp,
    tab: SettingsTab,
    expansion: f32,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> gpui::Stateful<gpui::Div> {
    let palette = app.palette;
    let key = tab.order();
    let pointer = anim::pointer(window, cx, ("nav-pointer", key));
    let ptr = *pointer.read(cx);
    let active = app.nav.active_tab == tab;
    let hover = anim::tween(window, cx, ("nav-hover", key), ptr.highlighted() as u8 as f32, UI);
    let press = anim::tween(
        window,
        cx,
        ("nav-press", key),
        ptr.pressed as u8 as f32,
        PRESS,
    );
    let on = anim::tween(window, cx, ("nav-active", key), active as u8 as f32, UI);

    let rest_bg = lerp(TRANSPARENT, palette.surface_color(2), hover);
    let base_bg = lerp(rest_bg, palette.surface_color(3), on);
    let press_target = lerp(palette.surface_color(3), palette.surface_color(2), on);
    let bg = lerp(base_bg, press_target, press * 0.8);
    let rest_fg = lerp(palette.muted, palette.text, hover);
    let fg = lerp(rest_fg, palette.accent_text, on);
    controls::track_pointer(
        div()
            .id(("nav-item", key))
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, palette.focus.hsla()))
            .relative()
            .top(px(1. * press))
            .flex()
            .items_center()
            .min_h(px(36.))
            .gap(px(10.))
            .w_full()
            .h(px(42.))
            .px(px(ITEM_INSET))
            .rounded(px(8.))
            .bg(bg.hsla())
            .text_color(fg.opacity(1. - 0.12 * press).hsla())
            .text_size(px(14.))
            .font_weight(FontWeight(600.)),
        pointer,
    )
    .on_click(cx.listener(move |app, _, _, cx| {
        if app.nav.active_tab == tab && !tab.outline().is_empty() {
            app.nav.outline_open = !app.nav.outline_open;
        } else {
            app.nav.select(tab);
        }
        cx.notify();
    }))
    .child(icon_pair(tab.icon(), tab.active_icon(), on, press, fg, 21.))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(tab.label()),
    )
    .when(!tab.outline().is_empty(), |el| {
        el.child(
            svg()
                .size(px(14.))
                .path(icon("alt-arrow-right-linear"))
                .with_transformation(Transformation::rotate(radians(
                    std::f32::consts::FRAC_PI_2 * expansion,
                )))
                .text_color(fg.opacity(0.75 * (1. - 0.15 * press)).hsla()),
        )
    })
}

fn icon_pair(
    linear: &'static str,
    bold: &'static str,
    on: f32,
    press: f32,
    fg: Oklch,
    icon_size: f32,
) -> impl IntoElement {
    let squish = 1. - 0.08 * press;
    let line_scale = (1. - 0.5 * on) * squish;
    let filled_scale = (0.5 + 0.6 * on) * squish;
    div()
        .relative()
        .size(px(icon_size))
        .flex_shrink_0()
        .child(
            svg()
                .absolute()
                .inset_0()
                .size(px(icon_size))
                .path(icon(linear))
                .with_transformation(Transformation::scale(size(line_scale, line_scale)))
                .text_color(fg.opacity(1. - on).hsla()),
        )
        .child(
            svg()
                .absolute()
                .inset_0()
                .size(px(icon_size))
                .path(icon(bold))
                .with_transformation(Transformation::scale(size(filled_scale, filled_scale)))
                .text_color(fg.opacity(on).hsla()),
        )
}
