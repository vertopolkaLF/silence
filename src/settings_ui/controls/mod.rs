//! Shared widgets ported from `assets/styles/controls.css`, `global.css` and
//! `sounds.css`. Every widget takes a stable `id` (unique within the window)
//! that keys its hover/transition state.
//!
//! Callbacks receive the app, so sections can call `app.update_config(...)`:
//! `toggle(id, checked, window, cx, |app, checked, _, cx| app.update_config(cx, |c| ...))`.
mod range;
mod segmented_toggle;
mod select;
mod text_input;

pub(crate) use range::{RangeOptions, range, range_row};
pub(crate) use segmented_toggle::{SegmentedToggleOption, segmented_toggle};
pub(crate) use select::{SelectOption, SelectOptions, select};
pub(crate) use text_input::{
    NumericInput, TextInput, TextInputEvent, TextInputOptions, text_input, text_input_container,
};

use super::{
    SettingsApp,
    anim::{self, UI},
    assets::icon,
    color::{TRANSPARENT, gray, lerp},
    style::palette,
    theme::{Palette, Tint},
};
use gpui::{
    BoxShadow, Context, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, Styled, Transformation, Window, div, point, prelude::*, px, size, svg,
};

/// Card-row hover + press surface wash, clipped cleanly to rounded card corners.
pub(crate) fn row_highlight(p: Palette, hover: f32, press: f32) -> impl IntoElement {
    let hover_color = lerp(TRANSPARENT, p.tint(p.text, Tint::Faint, TRANSPARENT), hover);
    let color = lerp(hover_color, p.tint(p.text, Tint::Hint, TRANSPARENT), press).hsla();
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let card = window.content_mask().bounds;
            let top = if (bounds.top().as_f32() - card.top().as_f32()).abs() <= 1. {
                px(14.)
            } else {
                px(0.)
            };
            let bottom = if (bounds.bottom().as_f32() - card.bottom().as_f32()).abs() <= 1. {
                px(14.)
            } else {
                px(0.)
            };
            window.paint_quad(gpui::fill(bounds, color).corner_radii(gpui::Corners {
                top_left: top,
                top_right: top,
                bottom_left: bottom,
                bottom_right: bottom,
            }));
        },
    )
    .absolute()
    .size_full()
    .top_0()
    .left_0()
}

/// CSS `outline: 2px solid var(--focus); outline-offset: -1px` without
/// changing layout or hover borders. One pixel paints on either side.
pub(crate) fn focus_outline(
    style: gpui::StyleRefinement,
    color: gpui::Hsla,
) -> gpui::StyleRefinement {
    style.shadow(vec![
        BoxShadow {
            color,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        },
        BoxShadow {
            color,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: false,
        },
    ])
}

/// Soft 2px halo outside a focused field, faded in by `t`. Pairs with a 1px
/// focus border, or with [`focus_ring`]'s inset line on borderless fields.
pub(crate) fn focus_halo(p: Palette, t: f32) -> BoxShadow {
    BoxShadow {
        color: p.focus.opacity(0.2 * t).hsla(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }
}

/// Focus ring for a borderless field being edited: a 1px inset line in
/// `--focus` plus [`focus_halo`], both faded in by `t`.
pub(crate) fn focus_ring(p: Palette, t: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: p.focus.opacity(t).hsla(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        },
        focus_halo(p, t),
    ]
}

/// Elevation for floating menus (select popover, context menu): no border, a
/// hairline inset ring and lit top edge define the shape, and two drop
/// shadows (faded in by `reveal`) lift it off the card.
pub(crate) fn popover_shadows(reveal: f32) -> Vec<BoxShadow> {
    let light = |alpha: f32| gray(100., alpha).hsla();
    let dark = |alpha: f32| gray(0., alpha * reveal).hsla();
    vec![
        BoxShadow {
            color: light(5.5),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        },
        BoxShadow {
            color: light(5.),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        BoxShadow {
            color: dark(28.),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: dark(42.),
            offset: point(px(0.), px(16.)),
            blur_radius: px(40.),
            spread_radius: px(-4.),
            inset: false,
        },
    ]
}

/// Hover state plus a 0..1 hover tween for an element keyed by `id`.
pub(crate) fn hover_tween(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> (gpui::Entity<anim::Pointer>, f32, f32) {
    let id: ElementId = id.into();
    let pointer = anim::pointer(window, cx, (id.clone(), "pointer"));
    let state = *pointer.read(cx);
    let hover = anim::tween(
        window,
        cx,
        (id.clone(), "hover"),
        state.highlighted() as u8 as f32,
        UI,
    );
    let press = anim::tween(
        window,
        cx,
        (id, "press"),
        state.pressed as u8 as f32,
        anim::Transition::new(90, anim::Easing::EaseOut),
    );
    (pointer, hover, press)
}

/// Wires hover/press tracking onto an interactive element.
pub(crate) fn track_pointer(
    element: Stateful<Div>,
    pointer: gpui::Entity<anim::Pointer>,
) -> Stateful<Div> {
    let down = pointer.clone();
    let up = pointer.clone();
    let outside = pointer.clone();
    element
        .on_hover(move |hovered, _, cx| anim::set_hovered(&pointer, *hovered, cx))
        .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
            anim::set_pressed(&down, true, cx)
        })
        .on_mouse_up(gpui::MouseButton::Left, move |_, _, cx| {
            anim::set_pressed(&up, false, cx)
        })
        .on_mouse_up_out(gpui::MouseButton::Left, move |_, _, cx| {
            if outside.read(cx).pressed {
                anim::set_pressed(&outside, false, cx);
            }
        })
}

/// Native replacement for a button's HTML `title`. Use with
/// `.tooltip(move |_, cx| controls::tooltip(title.clone(), cx))`.
pub(crate) fn tooltip(text: impl Into<SharedString>, cx: &mut gpui::App) -> gpui::AnyView {
    let text = text.into();
    cx.new(|_| Tooltip(text)).into()
}

struct Tooltip(SharedString);

impl gpui::Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        div()
            .max_w(px(280.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(palette.select_menu_bg.hsla())
            .text_color(palette.text.hsla())
            .font_family(crate::settings_ui::theme::FONT_TEXT)
            .text_size(px(12.))
            .line_height(gpui::relative(1.35))
            .child(self.0.clone())
    }
}

/// A switch and the action that flips it. As an element it flips on a click
/// on the pill. A card row takes it apart and flips on a click anywhere in
/// the row instead.
pub(crate) struct Toggle {
    id: ElementId,
    pill: Stateful<Div>,
    focus_color: gpui::Hsla,
    flip: Flip,
}

pub(crate) type Flip = std::rc::Rc<dyn Fn(&mut Window, &mut gpui::App)>;

impl Toggle {
    /// The pill without a click handler, and the flip for the row to call.
    pub(crate) fn into_parts(self) -> (ElementId, Stateful<Div>, Flip) {
        (self.id, self.pill, self.flip)
    }
}

impl IntoElement for Toggle {
    type Element = Stateful<Div>;

    fn into_element(self) -> Stateful<Div> {
        let flip = self.flip;
        let color = self.focus_color;
        self.pill
            .tab_index(0)
            .focus_visible(move |style| focus_outline(style, color))
            .on_click(move |_, window, cx| flip(window, cx))
    }
}

/// `.toggle`: 46x26 pill switch; the knob slides 20px.
pub(crate) fn toggle(
    id: impl Into<ElementId>,
    checked: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_change: impl Fn(&mut SettingsApp, bool, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Toggle {
    let id: ElementId = id.into();
    let app = cx.weak_entity();
    let flip: Flip = std::rc::Rc::new(move |window, cx| {
        let _ = app.update(cx, |app, cx| on_change(app, !checked, window, cx));
    });
    let palette = palette(cx);
    let on = anim::tween(
        window,
        cx,
        (id.clone(), "checked"),
        checked as u8 as f32,
        UI,
    );
    let pill = div()
        .id(id.clone())
        .relative()
        .w(px(46.))
        .h(px(26.))
        .flex_shrink_0()
        .rounded_full()
        .bg(lerp(palette.surface_3, palette.accent, on).hsla())
        .shadow(vec![BoxShadow {
            color: palette.shadow_medium.hsla(),
            offset: point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: true,
        }])
        .child(
            div()
                .absolute()
                .top(px(5.))
                .left(px(5. + 20. * on))
                .size(px(16.))
                .rounded_full()
                .bg(palette.text.hsla())
                .shadow(vec![BoxShadow {
                    color: palette.shadow_medium.hsla(),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(2.),
                    spread_radius: px(0.),
                    inset: false,
                }]),
        );
    Toggle { id, pill, flip, focus_color: palette.focus.hsla() }
}

/// `.ui-checkbox`: 20px rounded box with a scaling check mark and a label.
pub(crate) fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    disabled: bool,
    label: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_change: impl Fn(&mut SettingsApp, bool, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let palette = palette(cx);
    let (pointer, hover, press) = hover_tween(id.clone(), window, cx);
    let on = anim::tween(
        window,
        cx,
        (id.clone(), "checked"),
        checked as u8 as f32,
        UI,
    );
    // Disabled colors and the inset highlight follow the same 200ms CSS transition.
    let off = anim::tween(
        window,
        cx,
        (id.clone(), "disabled"),
        disabled as u8 as f32,
        UI,
    );
    let fg = lerp(
        lerp(palette.muted, palette.text, hover.max(press).max(on)),
        palette.faint,
        off,
    );
    let box_bg = lerp(
        lerp(palette.surface_3, palette.accent, on),
        crate::settings_ui::color::mix_pct(palette.surface_3, 88., TRANSPARENT),
        off,
    );
    let mark_scale = 0.2 + 0.8 * on;
    let element = div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(12.))
        .min_w_0()
        .text_size(px(14.))
        .font_weight(FontWeight(500.))
        .text_color(fg.hsla())
        .when(disabled, |this| this.cursor_not_allowed())
        .child(
            div()
                .size(px(20.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(box_bg.hsla())
                .when(off < 1., |this| {
                    this.shadow(vec![BoxShadow {
                        color: palette.highlight_line.opacity(1. - off).hsla(),
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: true,
                    }])
                })
                .child(
                    svg()
                        .path(icon("check-mark"))
                        .size(px(14.))
                        .with_transformation(Transformation::scale(size(mark_scale, mark_scale)))
                        .text_color(palette.on_accent.opacity(on).hsla()),
                ),
        )
        .child(
            div()
                .min_w_0()
                .line_height(gpui::relative(1.35))
                .child(label.into()),
        );
    let element = track_pointer(element, pointer);
    if disabled {
        element
    } else {
        element
            .tab_index(0)
            .focus_visible(move |style| focus_outline(style, palette.focus.hsla()))
            .on_click(cx.listener(move |app, _, window, cx| on_change(app, !checked, window, cx)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    /// `.secondary`: surface-2 button that brightens on hover.
    Secondary,
    /// [`ButtonKind::Secondary`] for a card row: one step above the card.
    Tonal,
    /// `.save`: accent-filled primary button.
    Primary,
    /// `.icon-button`: 38x38 square with a muted icon.
    Icon,
}

/// Buttons from `global.css` (`.secondary`, `.save`, `.icon-button`): 38px
/// tall, 8px radius. Returns the element so callers can adjust layout.
pub(crate) fn button(
    id: impl Into<ElementId>,
    kind: ButtonKind,
    icon_name: Option<&str>,
    label: Option<SharedString>,
    disabled: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_click: impl Fn(&mut SettingsApp, (), &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let palette = palette(cx);
    let (pointer, hover, press) = hover_tween(id.clone(), window, cx);
    let hover = if disabled { 0. } else { hover };
    let press = if disabled { 0. } else { press };
    let (bg, fg, weight, shadow) = match kind {
        ButtonKind::Primary if disabled => (palette.surface_3, palette.faint, 600., None),
        ButtonKind::Primary => (
            lerp(
                lerp(palette.accent, palette.accent_strong, hover),
                palette.accent,
                press * 0.75,
            ),
            palette.on_accent,
            600.,
            Some(2. * (1. - 0.5 * press)),
        ),
        ButtonKind::Secondary => (
            lerp(
                lerp(palette.surface_2, palette.surface_hover, hover),
                palette.surface_2,
                press * 0.65,
            ),
            palette.text,
            500.,
            Some(1. * (1. - 0.5 * press)),
        ),
        ButtonKind::Tonal => (
            lerp(
                lerp(palette.surface_3, palette.surface_hover, hover),
                palette.surface_2,
                press * 0.65,
            ),
            palette.text,
            500.,
            Some(1. * (1. - 0.5 * press)),
        ),
        ButtonKind::Icon => (
            lerp(
                lerp(palette.surface_2, palette.surface_hover, hover),
                palette.surface_2,
                press * 0.65,
            ),
            palette.muted,
            500.,
            Some(1. * (1. - 0.5 * press)),
        ),
    };
    let icon_size = if kind == ButtonKind::Icon { 18. } else { 17. };
    let squish = 1. - 0.08 * press;
    let element = div()
        .id(id)
        .relative()
        .top(px(1. * press))
        .h(px(38.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .flex_shrink_0()
        .rounded(px(8.))
        .bg(bg.hsla())
        .text_color(fg.opacity(1. - 0.1 * press).hsla())
        .text_size(px(14.))
        .font_weight(FontWeight(weight))
        .when(kind == ButtonKind::Icon, |this| this.w(px(38.)))
        .when(kind != ButtonKind::Icon, |this| this.px(px(16.)))
        .when(kind == ButtonKind::Primary, |this| this.min_w(px(104.)))
        .when_some(shadow, |this, y| {
            this.shadow(vec![BoxShadow {
                color: palette.shadow_soft.hsla(),
                offset: point(px(0.), px(y)),
                blur_radius: px(y),
                spread_radius: px(0.),
                inset: false,
            }])
        })
        .when_some(icon_name, |this, name| {
            this.child(
                svg()
                    .path(icon(name))
                    .size(px(icon_size))
                    .with_transformation(Transformation::scale(size(squish, squish)))
                    .text_color(fg.opacity(1. - 0.1 * press).hsla()),
            )
        })
        .when_some(label, |this, label| this.child(label));
    let element = track_pointer(element, pointer);
    if disabled {
        element
    } else {
        element
            .tab_index(0)
            .focus_visible(move |style| focus_outline(style, palette.focus.hsla()))
            .on_click(cx.listener(move |app, _, window, cx| on_click(app, (), window, cx)))
    }
}

/// Number field with quick − / + buttons on either side, one pill on the
/// card. The buttons step by one and stop at the bounds; typing still works.
/// The input should be created with `centered: true`.
pub(crate) fn stepper(
    id: impl Into<ElementId>,
    input: &gpui::Entity<TextInput>,
    value: u64,
    min: u64,
    max: u64,
    disabled: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_step: impl Fn(&mut SettingsApp, bool, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Div {
    let id: ElementId = id.into();
    let p = palette(cx);
    let focused = !disabled && gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window);
    let focus = anim::tween(window, cx, (id.clone(), "focus"), focused as u8 as f32, UI);
    let on_step = std::rc::Rc::new(on_step);
    let step_button = |up: bool, window: &mut Window, cx: &mut Context<SettingsApp>| {
        let key = ElementId::from((id.clone(), if up { "plus" } else { "minus" }));
        let enabled = !disabled && if up { value < max } else { value > min };
        let (pointer, hover, press) = hover_tween(key.clone(), window, cx);
        let lit = if enabled { hover } else { 0. };
        let press = if enabled { press } else { 0. };
        let fg = if enabled {
            lerp(p.muted, p.text, lit)
        } else {
            p.faint
        };
        let on_step = on_step.clone();
        let button = div()
            .id(key)
            .size(px(26.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .bg(lerp(TRANSPARENT, p.surface_hover, lit).hsla())
            .child(
                svg()
                    .path(icon(if up { "plus-linear" } else { "minus-linear" }))
                    .size(px(13.))
                    .with_transformation(Transformation::scale(size(
                        1. - 0.12 * press,
                        1. - 0.12 * press,
                    )))
                    .text_color(fg.hsla()),
            );
        let button = track_pointer(button, pointer)
            // Keep the click off the row (a switch row would flip).
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if enabled {
            button.tab_index(0)
                .focus_visible(move |style| focus_outline(style, p.focus.hsla()))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    on_step(app, up, window, cx);
                }))
        } else {
            button
        }
    };
    let minus = step_button(false, window, cx);
    let plus = step_button(true, window, cx);
    let (pointer, hover, _) = hover_tween((id.clone(), "field"), window, cx);
    let field = track_pointer(
        text_input_container((id.clone(), "field"), input)
            .w(px(40.))
            .h_full()
            .text_size(px(14.))
            .font_weight(FontWeight(600.))
            .text_color(p.text.hsla())
            .rounded(px(6.))
            .bg(lerp(TRANSPARENT, p.surface_hover, 0.5 * hover * (!disabled) as u8 as f32).hsla())
            .when(disabled, |this| this.cursor_not_allowed()),
        pointer,
    );
    div()
        .h(px(32.))
        .flex()
        .items_center()
        .gap(px(1.))
        .px(px(3.))
        .flex_shrink_0()
        .rounded(px(9.))
        .bg(p.surface_3.hsla())
        .shadow(focus_ring(p, focus))
        .child(minus)
        .child(field)
        .child(plus)
}
