//! `.hotkey-source-toggle` / `.source-option` from `hotkeys.css`.
use super::{SettingsApp, anim, hover_tween, track_pointer};
use crate::settings_ui::{
    assets::icon,
    color::{TRANSPARENT, lerp},
    style::palette,
};
use gpui::{prelude::*, *};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SegmentedToggleOption {
    pub value: SharedString,
    pub label: SharedString,
    /// Asset name without `icons/` or `.svg`, e.g. `keyboard-linear`.
    pub icon: Option<SharedString>,
    accent_selected: bool,
}

impl SegmentedToggleOption {
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            icon: None,
            accent_selected: false,
        }
    }
    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = Some(icon.into());
        self
    }
    pub fn accent_selected(mut self) -> Self {
        self.accent_selected = true;
        self
    }
}

/// Equal-width segments; returns a caller-stylable shell.
/// ```ignore
/// segmented_toggle("source", source, vec![
///     SegmentedToggleOption::new("keyboard", "Keyboard").icon("keyboard-linear"),
///     SegmentedToggleOption::new("gamepad", "Gamepad").icon("gamepad-bold"),
/// ], window, cx, |app, value, _, cx| { /* apply immediately */ })
/// ```
pub(crate) fn segmented_toggle(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    options: Vec<SegmentedToggleOption>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_change: impl Fn(&mut SettingsApp, SharedString, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let value = value.into();
    let p = palette(cx);
    let callback = Rc::new(on_change);
    let children = options
        .into_iter()
        .map(|option| {
            let key = ElementId::from((id.clone(), option.value.clone()));
            let active = anim::tween(
                window,
                cx,
                (key.clone(), "active"),
                (value == option.value) as u8 as f32,
                anim::UI,
            );
            let (pointer, hover, press) = hover_tween(key.clone(), window, cx);
            let callback = callback.clone();
            let focus = window
                .use_keyed_state((key.clone(), "focus"), cx, |_, cx| cx.focus_handle().tab_stop(true))
                .read(cx)
                .clone();
            let key_callback = callback.clone();
            let key_value = option.value.clone();
            let (selected_bg, selected_fg) = if option.accent_selected {
                (p.accent, p.on_accent)
            } else {
                (p.surface_color[3], p.text)
            };
            let fg = lerp(lerp(p.muted, p.text, hover), selected_fg, active)
                .opacity(1. - 0.12 * press);
            let squish = 1. - 0.08 * press;
            track_pointer(
                div()
                    .id(key)
                    .relative()
                    .top(px(1. * press))
                    .track_focus(&focus)
                    .focus_visible(move |style| super::focus_outline(style, p.focus.hsla()))
                    .flex_1()
                    .min_w_0()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .rounded(px(12.))
                    .text_size(px(13.))
                    .font_weight(FontWeight(650.))
                    .bg(lerp(
                        lerp(
                            lerp(TRANSPARENT, p.surface_hover, hover),
                            selected_bg,
                            active,
                        ),
                        if option.accent_selected {
                            lerp(p.surface_2, p.accent_strong, active)
                        } else {
                            p.surface_2
                        },
                        press * 0.5,
                    )
                    .hsla())
                    .text_color(fg.hsla())
                    .shadow(vec![BoxShadow {
                        color: p.shadow_soft.opacity(active * (1. - 0.5 * press)).hsla(),
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(2.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .when_some(option.icon, |this, name| {
                        this.child(
                            svg()
                                .path(icon(&name))
                                .size(px(16.))
                                .flex_shrink_0()
                                .with_transformation(Transformation::scale(size(squish, squish)))
                                .text_color(fg.hsla()),
                        )
                    })
                    .child(option.label),
                pointer,
            )
            .on_key_down(cx.listener(move |app, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    key_callback(app, key_value.clone(), window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(move |app, _, window, cx| {
                callback(app, option.value.clone(), window, cx)
            }))
        })
        .collect::<Vec<_>>();
    div()
        .id(id)
        .w_full()
        .flex()
        .gap(px(4.))
        .p(px(4.))
        .border_1()
        .border_color(TRANSPARENT.hsla())
        .rounded(px(16.))
        .bg(p.surface_2.hsla())
        .children(children)
}
