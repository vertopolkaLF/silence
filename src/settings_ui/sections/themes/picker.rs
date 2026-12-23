use super::{SettingsApp, Target, controls, set_color, style};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

/// Retain the full coordinates across renders. RGB alone loses the hue
/// at zero saturation and both hue and saturation at zero brightness.
#[derive(Clone, Copy)]
pub(super) struct Hsv {
    h: f32,
    s: f32,
    v: f32,
}

impl Hsv {
    pub(super) fn from_rgb(color: u32) -> Self {
        let c = rgb(color);
        let v = c.r.max(c.g).max(c.b);
        let min = c.r.min(c.g).min(c.b);
        Self {
            h: Hsla::from(c).h,
            s: if v == 0. { 0. } else { (v - min) / v },
            v,
        }
    }

    pub(super) fn rgb(self) -> u32 {
        let channel = |offset: f32| {
            let k = (offset + self.h * 6.) % 6.;
            let value = self.v * (1. - self.s * k.min(4. - k).clamp(0., 1.));
            (value * 255.).round() as u32
        };
        channel(5.) << 16 | channel(3.) << 8 | channel(1.)
    }

    fn pure(self) -> u32 {
        Self {
            s: 1.,
            v: 1.,
            ..self
        }
        .rgb()
    }
}

pub(super) fn render(
    target: Target,
    muted: bool,
    hsv: Hsv,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .pt(px(15.))
        .pb(px(4.))
        .gap(px(16.))
        .child(surface(target, muted, hsv, false, window, cx))
        .child(surface(target, muted, hsv, true, window, cx))
}

fn surface(
    target: Target,
    muted: bool,
    hsv: Hsv,
    hue: bool,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Stateful<Div> {
    let id = if hue {
        "theme-hue"
    } else {
        "theme-saturation-value"
    };
    let (drag, focus) = window
        .use_keyed_state(id, cx, |_, cx| {
            (Rc::new(Cell::new(false)), cx.focus_handle().tab_stop(true))
        })
        .read(cx)
        .clone();
    let focus_color = style::palette(cx).focus.hsla();
    let apply = move |app: &mut SettingsApp, x: f32, y: f32, cx: &mut Context<SettingsApp>| {
        let x = x.clamp(0., 1.);
        let next = if hue {
            Hsv { h: x, ..hsv }
        } else {
            Hsv {
                s: x,
                v: 1. - y.clamp(0., 1.),
                ..hsv
            }
        };
        app.sections.themes.picker = Some(next);
        if next.rgb() != hsv.rgb() {
            set_color(app, target, muted, Some(next.rgb()), cx);
        }
        cx.notify();
    };
    let pick = move |app: &mut SettingsApp,
                     pos: Point<Pixels>,
                     bounds: Bounds<Pixels>,
                     cx: &mut Context<SettingsApp>| {
        let x = f32::from(pos.x - bounds.origin.x) / f32::from(bounds.size.width).max(1.);
        let y = f32::from(pos.y - bounds.origin.y) / f32::from(bounds.size.height).max(1.);
        apply(app, x, y, cx);
    };
    let area = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let measured = area.clone();
    let dragging = drag.clone();
    let weak = cx.weak_entity();
    let capture = canvas(
        move |bounds, _, _| measured.set(bounds),
        move |bounds, _, window, _| {
            let release = dragging.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || !dragging.get() {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    let _ = weak.update(cx, |app, cx| pick(app, event.position, bounds, cx));
                } else {
                    dragging.set(false);
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, _, _, _| {
                if event.button == MouseButton::Left {
                    release.set(false);
                }
            });
        },
    )
    .absolute()
    .size_full();

    let mut field = div()
        .id(id)
        .relative()
        .w_full()
        .flex_shrink_0()
        .rounded(px(8.))
        .cursor(CursorStyle::Crosshair)
        .track_focus(&focus)
        .tab_index(0)
        .focus_visible(move |s| controls::focus_outline(s, focus_color))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |app, event: &MouseDownEvent, window, cx| {
                focus.focus(window, cx);
                drag.set(true);
                pick(app, event.position, area.get(), cx);
                cx.stop_propagation();
            }),
        )
        .on_key_down(cx.listener(move |app, event: &KeyDownEvent, window, cx| {
            let step = if event.keystroke.modifiers.shift {
                0.1
            } else {
                0.01
            };
            let (x, y) = (if hue { hsv.h } else { hsv.s }, 1. - hsv.v);
            let (x, y) = match event.keystroke.key.as_str() {
                "left" => (x - step, y),
                "right" => (x + step, y),
                "up" if !hue => (x, y - step),
                "down" if !hue => (x, y + step),
                _ => return,
            };
            apply(app, x, y, cx);
            window.prevent_default();
            cx.stop_propagation();
        }));
    if hue {
        field = field.h(px(16.)).flex();
        let stops = [
            0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
        ];
        for (i, pair) in stops.windows(2).enumerate() {
            field = field.child(
                div()
                    .flex_1()
                    .h_full()
                    .when(i == 0, |d| d.rounded_l(px(8.)))
                    .when(i == 5, |d| d.rounded_r(px(8.)))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgb(pair[0]), 0.),
                        linear_color_stop(rgb(pair[1]), 1.),
                    )),
            );
        }
    } else {
        field = field
            .h(px(138.))
            .bg(linear_gradient(
                90.,
                linear_color_stop(rgb(0xffffff), 0.),
                linear_color_stop(rgb(hsv.pure()), 1.),
            ))
            .child(
                div()
                    .absolute()
                    .size_full()
                    .rounded(px(8.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0), 0.),
                        linear_color_stop(rgb(0), 1.),
                    )),
            );
    }
    field.child(capture).child(
        div()
            .absolute()
            .left(relative(if hue { hsv.h } else { hsv.s }))
            .top(relative(if hue { 0.5 } else { 1. - hsv.v }))
            .child(
                div()
                    .absolute()
                    .left(px(-10.))
                    .top(px(-10.))
                    .size(px(20.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xffffff))
                    .shadow_md()
                    .bg(rgb(if hue { hsv.pure() } else { hsv.rgb() })),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::Hsv;
    #[test]
    fn picker_round_trips_colors() {
        for color in [
            0, 0xffffff, 0x888888, 0xff0000, 0x00ff00, 0x0000ff, 0xff61c1, 0x1298aa,
        ] {
            assert_eq!(Hsv::from_rgb(color).rgb(), color);
        }
        let blue = Hsv::from_rgb(0x0000ff);
        let black = Hsv { v: 0., ..blue };
        assert_eq!(black.rgb(), 0);
        assert_eq!(Hsv { v: 1., ..black }.rgb(), 0x0000ff);
    }
}
