//! Form pieces shared by the microphone pages and the volume pages.
use crate::settings_ui::{
    SettingsApp, anim,
    assets::icon,
    color::{gray, lerp},
    controls::{self, RangeOptions},
    style,
    theme::Tint,
};
use gpui::{prelude::*, *};

/// Page title row with an optional trailing action; every page starts with it.
/// The title sits on the card rows' text edge and the action on their control
/// edge.
pub(crate) fn page_title(title: &'static str, trailing: Option<AnyElement>) -> Div {
    style::page_header()
        .h(px(40.))
        .px(px(ROW_PAD))
        .flex_shrink_0()
        .mb(px(style::TITLE_GAP))
        .child(style::h1(title))
        .children(trailing)
}

/// Space between two tiles (cards, sliders) of one section.
pub(crate) const TILE_GAP: f32 = 8.;
/// Space between two sections of a page.
pub(crate) const SECTION_GAP: f32 = 28.;
/// Horizontal padding of a card row: every text on a page shares one left
/// edge.
pub(crate) const ROW_PAD: f32 = 18.;
/// Height of a one-line card row, the same as a hotkey row.
pub(crate) const ROW_HEIGHT: f32 = 58.;

/// One section of a page: an optional heading, then its cards.
pub(crate) fn block() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(TILE_GAP))
        .w_full()
        .max_w(px(720.))
        .flex_shrink_0()
}

/// Rows on one surface with rules between them, like the hotkey list.
pub(crate) struct Card {
    body: Div,
    rows: usize,
    rule: Hsla,
}

pub(crate) fn card(cx: &App) -> Card {
    let p = style::palette(cx);
    Card {
        body: div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(p.surface_2.hsla()),
        rows: 0,
        rule: p.border.hsla(),
    }
}

impl Card {
    fn rule(&self) -> Div {
        div().w_full().h(px(1.)).flex_shrink_0().bg(self.rule)
    }

    pub(crate) fn row(mut self, child: impl IntoElement) -> Self {
        if self.rows > 0 {
            let rule = self.rule();
            self.body = self.body.child(rule);
        }
        self.body = self.body.child(child);
        self.rows += 1;
        self
    }

    /// Attach independently animated details without another row separator.
    pub(crate) fn details(mut self, child: Div) -> Self {
        self.body = self.body.child(child);
        self
    }

    /// A row that slides open under the rows above it. Its rule is part of
    /// the animated height, so a closed row leaves nothing behind. It cannot
    /// be the first row of a card.
    pub(crate) fn reveal(
        mut self,
        id: &'static str,
        open: bool,
        child: impl IntoElement,
        window: &mut Window,
        cx: &mut Context<SettingsApp>,
    ) -> Self {
        let content = div().child(self.rule()).child(child);
        self.body = self.body.child(collapse(id, open, content, window, cx));
        self.rows += 1;
        self
    }

}

impl IntoElement for Card {
    type Element = Div;

    fn into_element(self) -> Div {
        self.body
    }
}

/// Muted note under a card, on the rows' text edge.
pub(crate) fn footnote(text: &'static str, cx: &App) -> Div {
    style::desc(text, cx)
        .flex_shrink_0()
        .px(px(ROW_PAD))
        .pt(px(2.))
}

/// Padding of a card row around free-form content (pickers, option cards).
pub(crate) fn row_box() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .px(px(ROW_PAD))
        .py(px(14.))
}

/// What ends a card row. A switch also makes the whole row flip it.
pub(crate) trait RowControl {
    fn into_row_control(self) -> (AnyElement, Option<(ElementId, controls::Flip)>);
}

impl RowControl for controls::Toggle {
    fn into_row_control(self) -> (AnyElement, Option<(ElementId, controls::Flip)>) {
        let (id, pill, flip) = self.into_parts();
        (pill.into_any_element(), Some((id, flip)))
    }
}

impl RowControl for Div {
    fn into_row_control(self) -> (AnyElement, Option<(ElementId, controls::Flip)>) {
        (self.into_any_element(), None)
    }
}

impl RowControl for Stateful<Div> {
    fn into_row_control(self) -> (AnyElement, Option<(ElementId, controls::Flip)>) {
        (self.into_any_element(), None)
    }
}

/// One setting in a card: label, optional description, control on the right.
/// With a switch as the control, a click anywhere in the row flips it.
pub(crate) fn setting_row(
    title: impl Into<SharedString>,
    description: Option<&'static str>,
    trailing: impl RowControl,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    setting_row_with(
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .min_w_0()
            .flex_1()
            .child(style::label(title))
            .children(description.map(|text| style::desc(text, cx))),
        trailing,
        window,
        cx,
    )
}

/// [`setting_row`] with a free-form text column (status notes, links under
/// the description). Clickable children of `text` must stop propagation, or
/// they also flip the row's switch.
pub(crate) fn setting_row_with(
    text: Div,
    trailing: impl RowControl,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let (control, flip) = trailing.into_row_control();
    let row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .min_h(px(ROW_HEIGHT))
        .px(px(ROW_PAD))
        .py(px(10.))
        .flex_shrink_0();
    match flip {
        None => row.child(text).child(control),
        Some((id, flip)) => {
            let row_id = ElementId::from((id, SharedString::from("row")));
            let (pointer, hover, press) = controls::hover_tween(row_id.clone(), window, cx);
            let p = style::palette(cx);
            div().flex_shrink_0().child(controls::track_pointer(
                row.id(row_id)
                    .tab_index(0)
                    .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
                    .relative()
                    .when(hover > 0. || press > 0., |el| {
                        el.child(controls::row_highlight(p, hover, press))
                    })
                    .child(text.opacity(1. - 0.08 * press))
                    .child(control)
                    .on_click(move |_, window, cx| flip(window, cx)),
                pointer,
            ))
        }
    }
}

/// Rows with rules between them, for a block that opens inside a card.
pub(crate) fn rows(children: Vec<AnyElement>, cx: &App) -> Div {
    let rule = style::palette(cx).border.hsla();
    let mut body = div().flex().flex_col().w_full().flex_shrink_0();
    for (index, child) in children.into_iter().enumerate() {
        if index > 0 {
            body = body.child(div().w_full().h(px(1.)).flex_shrink_0().bg(rule));
        }
        body = body.child(child);
    }
    body
}

/// The switch for a whole page's feature. It is a labeled strip, so it cannot
/// be mistaken for the first setting's toggle under it. A click anywhere on
/// the strip flips it.
pub(crate) fn master_switch(
    id: &'static str,
    icon_name: &'static str,
    title: &'static str,
    on: bool,
    toggle: controls::Toggle,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let p = style::palette(cx);
    let strip_id = ElementId::from((ElementId::from(id), SharedString::from("strip")));
    let (pointer, hover, press) = controls::hover_tween(strip_id.clone(), window, cx);
    let t = anim::tween(window, cx, (ElementId::from(id), "master"), on as u8 as f32, anim::UI);
    let (_, pill, flip) = toggle.into_parts();
    controls::track_pointer(
        div()
            .id(strip_id)
            .relative()
            .top(px(1. * press))
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
            .on_click(move |_, window, cx| flip(window, cx))
            .flex()
            .items_center()
            .gap(px(14.))
            .flex_shrink_0()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            // The strip stays card-colored: the accent disc and "On" carry the
            // state, so an enabled page is not one big orange block.
            .bg(lerp(lerp(p.surface_2, p.surface_hover, hover), p.surface_2, press * 0.7).hsla())
            .opacity(1. - 0.06 * press)
            .child(
                div()
                    .size(px(34.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(lerp(p.surface_3, p.accent, t).hsla())
                    .child(
                        svg()
                            .path(icon(icon_name))
                            .size(px(18.))
                            .text_color(lerp(p.muted, p.on_accent, t).hsla()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w_0()
                    .flex_1()
                    .child(style::label(title))
                    .child(
                        style::desc(if on { "On" } else { "Off" }, cx)
                            .text_color(lerp(p.muted, p.accent_text, t).hsla()),
                    ),
            )
            .child(pill),
        pointer,
    )
}

/// Opacity for everything a master switch governs: it fades while the
/// feature is off, and stays usable.
pub(crate) fn governed_opacity(
    id: &'static str,
    on: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> f32 {
    let t = anim::tween(window, cx, (ElementId::from(id), "governed"), on as u8 as f32, anim::UI);
    0.45 + 0.55 * t
}

/// Label stacked above a control, outside a card (side panels).
pub(crate) fn field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(style::LABEL_GAP))
        .min_w_0()
        .flex_shrink_0()
        .child(style::label(label))
        .child(control)
}

/// Label stacked above free-form content inside a card row.
pub(crate) fn card_field(label: &'static str, control: impl IntoElement) -> Div {
    row_box()
        .gap(px(style::LABEL_GAP + 2.))
        .min_w_0()
        .child(style::label(label))
        .child(control)
}

/// Section title above its cards ("Appearance", "Clicks").
pub(crate) fn section_heading(label: &'static str, cx: &App) -> Div {
    style::group(label, cx)
        .flex_shrink_0()
        .pl(px(ROW_PAD))
        .mb(px(2.))
}

/// Integer slider row with a suffix ("2%", "1500 ms").
pub(crate) fn int_slider(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    suffix: &str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_change: impl Fn(&mut SettingsApp, f64, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Div {
    let value = value.clamp(min, max);
    let text = format!("{value:.0}{suffix}");
    controls::range_row(
        id,
        value,
        RangeOptions {
            min,
            max,
            step,
            label: label.into(),
            value_label: text.into(),
            icon: None,
        },
        window,
        cx,
        on_change,
    )
}

/// 0–100% slider row used for overlay placement and the volume OSD.
pub(crate) fn percent_slider(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: f64,
    suffix: &str,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_change: impl Fn(&mut SettingsApp, f64, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Div {
    int_slider(id, label, value, 0., 100., 1., suffix, window, cx, on_change)
}

/// A control and the collapsible blocks that hang under it. The parent's gap
/// applies to the group as a whole, so a closed block leaves no hole.
pub(crate) fn group() -> Div {
    div().flex().flex_col().flex_shrink_0()
}

/// [`collapse`] for a block inside a [`group`]: the space above it is part of
/// the animated height. A zero-high child of a gapped column would still take
/// a gap on each side, and GPUI lays out negative margins wrongly.
pub(crate) fn collapse_in_gap(
    id: &'static str,
    open: bool,
    gap: f32,
    content: Div,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    collapse(id, open, div().pt(px(gap)).child(content), window, cx)
}

/// Measure the unshrunk child, just as CSS grid's 0fr/1fr transition does.
pub(crate) fn collapse(
    id: &'static str,
    open: bool,
    content: Div,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    collapse_with_transition(id, open, content, anim::UI, window, cx)
}

pub(crate) fn collapse_with_transition(
    id: &'static str,
    open: bool,
    content: Div,
    transition: anim::Transition,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    let measured = window.use_keyed_state((ElementId::from(id), "measure"), cx, |_, _| 0f32);
    let height = *measured.read(cx);
    let inner = div()
        .w_full()
        .child(content.w_full().flex_shrink_0())
        .on_children_prepainted(move |bounds, _, cx| {
            if let Some(bounds) = bounds.first() {
                let height = bounds.size.height.as_f32();
                measured.update(cx, |old, cx| {
                    if (*old - height).abs() > 0.5 {
                        *old = height;
                        cx.notify();
                    }
                });
            }
        });
    if height == 0. {
        return div()
            .flex_shrink_0()
            .when(!open, |d| d.h(px(0.)).overflow_hidden())
            .child(inner);
    }
    let t = anim::tween(
        window,
        cx,
        (ElementId::from(id), "reveal"),
        open as u8 as f32,
        transition,
    );
    let animated_height = anim::tween(
        window,
        cx,
        (ElementId::from(id), "height"),
        if open { height } else { 0. },
        transition,
    );
    if !open && animated_height <= 0.01 {
        // Do not leave invisible descendants in the tab order.
        return div().h(px(0.)).flex_shrink_0();
    }
    div()
        .flex_shrink_0()
        .h(px(animated_height))
        .opacity(t)
        .when(!open || (animated_height - height).abs() > 0.5, |d| {
            d.overflow_hidden()
        })
        .child(inner)
}

/// Choice card: preview above its label, cards share the row. The selected
/// card takes a warm tint, a lift and an accent label.
pub(crate) fn choice_card(
    id: SharedString,
    label: &'static str,
    selected: bool,
    preview: AnyElement,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_select: impl Fn(&mut SettingsApp, &mut Context<SettingsApp>) + 'static,
) -> Stateful<Div> {
    let p = style::palette(cx);
    let (pointer, hover, press) = controls::hover_tween(id.clone(), window, cx);
    let active = anim::tween(
        window,
        cx,
        (ElementId::from(id.clone()), "selected"),
        selected as u8 as f32,
        anim::UI,
    );
    let focus = window
        .use_keyed_state((ElementId::from(id.clone()), "focus"), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let on_select = std::rc::Rc::new(on_select);
    let key_select = on_select.clone();
    controls::track_pointer(
        div()
            .id(id)
            .track_focus(&focus)
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
            .relative()
            .top(px(1. * press))
            .flex_1()
            .min_w_0()
            .h(px(78.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .px(px(8.))
            .rounded(px(12.))
            // One step above the card these sit on. No outline: the chosen
            // tile takes a warm tint and lifts off the card.
            .bg(lerp(
                lerp(
                    lerp(p.surface_3, p.surface_hover, hover),
                    lerp(
                        p.tint(p.accent, Tint::Selected, p.surface_3),
                        p.tint(p.accent, Tint::SelectedHover, p.surface_3),
                        hover,
                    ),
                    active,
                ),
                p.surface_2,
                press * 0.45,
            )
            .hsla())
            .opacity(1. - 0.08 * press)
            .shadow(selected_lift(active * (1. - 0.5 * press), p))
            .child(
                div()
                    .max_w_full()
                    .h(px(30.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(preview),
            )
            .child(
                div()
                    .max_w_full()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(relative(1.2))
                    .font_weight(FontWeight(600.))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(lerp(lerp(p.muted, p.text, hover), p.accent_text, active).hsla())
                    .child(label),
            ),
        pointer,
    )
    .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            key_select(app, cx);
            cx.stop_propagation();
        }
    }))
    .on_click(cx.listener(move |app, _, _, cx| on_select(app, cx)))
}

/// Inset top light plus a soft drop: what marks a chosen tile instead of an
/// outline.
fn selected_lift(active: f32, p: crate::settings_ui::theme::Palette) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: gray(100., 6.).opacity(active).hsla(),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        BoxShadow {
            color: p.shadow_medium.opacity(active).hsla(),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

/// Square icon option. Its name lives in the tooltip and, when selected, in
/// the picker's label.
fn icon_tile(
    id: SharedString,
    hint: &'static str,
    selected: bool,
    preview: AnyElement,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_click: impl Fn(&mut SettingsApp, &mut Context<SettingsApp>) + 'static,
) -> Stateful<Div> {
    let p = style::palette(cx);
    let (pointer, hover, press) = controls::hover_tween(id.clone(), window, cx);
    let active = anim::tween(
        window,
        cx,
        (ElementId::from(id.clone()), "selected"),
        selected as u8 as f32,
        anim::UI,
    );
    let focus = window
        .use_keyed_state((ElementId::from(id.clone()), "focus"), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let on_click = std::rc::Rc::new(on_click);
    let key_click = on_click.clone();
    controls::track_pointer(
        div()
            .id(id)
            .relative()
            .top(px(1. * press))
            .track_focus(&focus)
            .tab_index(0)
            .focus_visible(move |style| controls::focus_outline(style, p.focus.hsla()))
            .w_full()
            .aspect_ratio(1.)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(12.))
            // One step above the card these sit on. No outline: the chosen
            // tile takes a warm tint and lifts off the card.
            .bg(lerp(
                lerp(
                    lerp(p.surface_3, p.surface_hover, hover),
                    lerp(
                        p.tint(p.accent, Tint::Selected, p.surface_3),
                        p.tint(p.accent, Tint::SelectedHover, p.surface_3),
                        hover,
                    ),
                    active,
                ),
                p.surface_2,
                press * 0.45,
            )
            .hsla())
            .opacity(1. - 0.08 * press)
            .shadow(selected_lift(active * (1. - 0.5 * press), p))
            .child(preview),
        pointer,
    )
    .tooltip(move |_, cx| controls::tooltip(hint, cx))
    .on_key_down(cx.listener(move |app, event: &KeyDownEvent, _, cx| {
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            key_click(app, cx);
            cx.stop_propagation();
        }
    }))
    .on_click(cx.listener(move |app, _, _, cx| on_click(app, cx)))
}

/// Icons shown before the picker is expanded.
const MIC_ICONS_COLLAPSED: usize = 8;

/// Microphone icon picker shared by the overlay and the tray icon: an even
/// grid, the selected pack named in the label, the rest behind "All N".
/// `rest_id` keys the collapsed part of the grid.
pub(crate) fn mic_icon_picker(
    prefix: &'static str,
    rest_id: &'static str,
    selected: &str,
    muted: bool,
    expanded: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_select: impl Fn(&mut SettingsApp, &'static str, &mut Context<SettingsApp>) + 'static,
    on_toggle: impl Fn(&mut SettingsApp, &mut Context<SettingsApp>) + 'static,
) -> Div {
    let p = style::palette(cx);
    let on_select = std::rc::Rc::new(on_select);
    let pairs = crate::overlay_icons::featured_overlay_icon_pairs()
        .iter()
        .chain(crate::overlay_icons::extra_overlay_icon_pairs())
        .collect::<Vec<_>>();
    let total = pairs.len();
    let selected_label = pairs
        .iter()
        .find(|pair| pair.id == selected)
        .map(|pair| pair.label)
        .unwrap_or("");
    // Fixed column count: tiles stretch with the window instead of wrapping
    // a lone tile onto its own row.
    let grid = || {
        div()
            .grid()
            .grid_cols(MIC_ICONS_COLLAPSED as u16)
            .gap(px(8.))
    };
    let mut primary = grid();
    let mut rest = grid();
    for (index, pair) in pairs.into_iter().enumerate() {
        let asset = if muted {
            pair.muted_asset
        } else {
            pair.unmuted_asset
        };
        let id = pair.id;
        let on_select = on_select.clone();
        let tile = icon_tile(
            format!("{prefix}-{id}").into(),
            pair.label,
            selected == id,
            svg()
                .path(SharedString::from(
                    asset.trim_start_matches("/assets/").to_string(),
                ))
                .size(px(28.))
                .text_color(if muted { p.danger } else { p.success }.hsla())
                .into_any_element(),
            window,
            cx,
            move |app, cx| on_select(app, id, cx),
        );
        if index < MIC_ICONS_COLLAPSED {
            primary = primary.child(tile);
        } else {
            rest = rest.child(tile);
        }
    }

    let link_id = SharedString::from(format!("{prefix}-all"));
    let (pointer, hover, _) = controls::hover_tween(link_id.clone(), window, cx);
    let turn = anim::tween(
        window,
        cx,
        (ElementId::from(link_id.clone()), "turn"),
        expanded as u8 as f32,
        anim::UI,
    );
    let link_color = lerp(p.accent_text, p.text, hover).hsla();
    let link = controls::track_pointer(
        div()
            .id(link_id)
            .flex()
            .items_center()
            .gap(px(4.))
            .flex_shrink_0()
            .text_size(px(13.))
            .font_weight(FontWeight(600.))
            .text_color(link_color)
            .child(if expanded {
                "Show fewer".to_string()
            } else {
                format!("All {total}")
            })
            .child(
                svg()
                    .path(icon("alt-arrow-down-linear"))
                    .size(px(14.))
                    .text_color(link_color)
                    .with_transformation(Transformation::rotate(radians(
                        std::f32::consts::PI * turn,
                    ))),
            ),
        pointer,
    )
    .on_click(cx.listener(move |app, _, _, cx| on_toggle(app, cx)));

    div()
        .flex()
        .flex_col()
        .gap(px(style::LABEL_GAP))
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .min_w_0()
                        .child(style::label("Mic icons"))
                        .child(
                            style::label(format!("· {selected_label}"))
                                .font_weight(FontWeight(500.))
                                .text_color(p.muted.hsla()),
                        ),
                )
                .when(total > MIC_ICONS_COLLAPSED, |row| row.child(link)),
        )
        .child(
            group()
                .child(primary)
                .child(collapse_in_gap(rest_id, expanded, 8., rest, window, cx)),
        )
}
