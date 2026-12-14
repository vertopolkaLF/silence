//! Custom titlebar (`assets/styles/titlebar.css`): brand, update pill, drag
//! area and the close button.
use crate::settings_ui::{
    SettingsApp,
    assets::icon,
    color::lerp,
    theme::FONT_HEADING,
};
use gpui::{
    BoxShadow, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Styled, Window,
    WindowControlArea, div, img, point, prelude::*, px, svg,
};

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> impl IntoElement {
    let palette = app.palette;
    let logo = crate::settings_ui::assets::logo(24., window);
    let brand = app.snapshot.config.welcome_completed.then(|| {
        let update = app
            .available_update
            .is_some()
            .then(|| update_pill(window, cx));
        div()
            .w(px(216.))
            .h(px(34.))
            .mt(px(14.))
            .mx(px(12.))
            .mb(px(12.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .flex_shrink_0()
            .font_family(FONT_HEADING)
            .text_size(px(14.))
            .font_weight(FontWeight(620.))
            .text_color(palette.text.hsla())
            .child(img(logo).size(px(24.)).flex_shrink_0())
            .child(div().flex_1().min_w_0().child("silence!"))
            .children(update)
    });

    let (close_pointer, hover, close_press) =
        crate::settings_ui::controls::hover_tween("titlebar-close", window, cx);
    let close_bg = lerp(
        lerp(
            crate::settings_ui::color::TRANSPARENT,
            palette.danger,
            hover,
        ),
        palette.danger_hover,
        close_press * 0.7,
    );
    let close_fg = lerp(palette.muted, palette.on_accent, hover).opacity(1. - 0.15 * close_press);

    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(42.))
        .flex()
        .items_start()
        .children(brand.map(|brand| {
            brand
                .id("titlebar-brand")
                .window_control_area(WindowControlArea::Drag)
        }))
        .child(
            div()
                .id("titlebar-drag")
                .flex_1()
                .h(px(42.))
                .window_control_area(WindowControlArea::Drag),
        )
        .child(
            crate::settings_ui::controls::track_pointer(
                div()
                    .id("titlebar-close")
                    .tab_index(0)
                    .focus_visible(move |style| crate::settings_ui::controls::focus_outline(style, palette.focus.hsla()))
                    .w(px(46.))
                    .h(px(42.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .bg(close_bg.hsla())
                    .text_color(close_fg.hsla()),
                close_pointer,
            )
            .on_click(cx.listener(|app, _, window, cx| app.close(window, cx)))
            .child(
                svg()
                    .path(icon("codicon_close"))
                    .size(px(16.))
                    .text_color(close_fg.hsla()),
            ),
        )
}

/// `.titlebar-update-pill`: accent-tinted pill that lifts on hover.
fn update_pill(window: &mut Window, cx: &mut Context<SettingsApp>) -> impl IntoElement {
    let palette = crate::settings_ui::style::palette(cx);
    let (pointer, hover, press) =
        crate::settings_ui::controls::hover_tween("titlebar-update", window, cx);
    let rest_bg = palette.accent_soft;
    let hover_bg = palette.accent_soft_hover;
    let shadow_color = lerp(palette.shadow_faint, palette.shadow_soft, hover);
    crate::settings_ui::controls::track_pointer(
        div()
            .id("titlebar-update-pill")
            .h(px(22.))
            .flex()
            .items_center()
            .gap(px(5.))
            .flex_shrink_0()
            .px(px(9.))
            .rounded_full()
            .bg(lerp(lerp(rest_bg, hover_bg, hover), rest_bg, press * 0.7).hsla())
            .text_color(palette.accent_text.opacity(1. - 0.12 * press).hsla())
            .font_family(crate::settings_ui::theme::FONT_TEXT)
            .text_size(px(11.))
            .font_weight(FontWeight(760.))
            .relative()
            .top(px(-hover + 1.5 * press))
            .shadow(vec![BoxShadow {
                color: shadow_color.opacity(1. - 0.5 * press).hsla(),
                offset: point(px(0.), px(6. + 2. * hover)),
                blur_radius: px(14. + 4. * hover),
                spread_radius: px(0.),
                inset: false,
            }]),
        pointer,
    )
    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|app, _, _, cx| {
            app.nav.select(super::nav::SettingsTab::About);
            cx.notify();
        }))
        .child(
            svg()
                .path(icon("download-minimalistic-bold"))
                .size(px(13.))
                .text_color(palette.accent_text.hsla()),
        )
        .child("Update")
}
