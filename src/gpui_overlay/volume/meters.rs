//! Shared by the live flyout and the theme picker.
use super::{VolumeChrome, color_alpha};
use gpui::{Div, FontWeight, PathBuilder, Rgba, canvas, div, point, prelude::*, px, rgb};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Meter {
    Continuous,
    Leds,
    Stripes,
    Dial,
    Lcd,
    Ruler,
}

pub(super) struct Rail {
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub track: Rgba,
    pub fill: Rgba,
}

impl Rail {
    pub fn draw(self, kind: Meter, level: f32) -> Div {
        let Self {
            width,
            height,
            radius,
            track,
            fill,
        } = self;
        let h = height.max(1.);
        let rail = div().relative().w(px(width)).h(px(h)).rounded(px(radius));
        let count = match kind {
            Meter::Leds => 22,
            Meter::Lcd => 16,
            Meter::Ruler => 36,
            Meter::Continuous | Meter::Dial | Meter::Stripes => {
                let filled = (width * level).max(radius * 2.).max(1.).min(width);
                let mut bar = div().h(px(h)).w(px(filled)).rounded(px(radius)).bg(fill);
                if kind == Meter::Stripes {
                    bar = bar.relative().overflow_hidden();
                    let mut x = -h;
                    while x < filled {
                        bar = bar.child(
                            div().absolute().left(px(x)).top_0().size(px(h)).child(
                                gpui::svg()
                                    .data(STRIPE.as_bytes())
                                    .size(px(h))
                                    .text_color(rgb(0x201823)),
                            ),
                        );
                        x += h * 0.55;
                    }
                }
                return rail.bg(track).when(level > 0., |el| el.child(bar));
            }
        };
        let step = width / count as f32;
        let lit = (level * count as f32).round() as usize;
        let mut result = rail;
        for i in 0..count {
            let peak = kind == Meter::Ruler && i == (level * (count - 1) as f32).round() as usize;
            let length = if kind != Meter::Ruler || peak {
                h
            } else if i % 5 == 0 {
                h * 0.55
            } else {
                h * 0.3
            };
            let color = if i >= lit && !peak {
                track
            } else if kind == Meter::Leds && i >= 15 && fill.g > fill.r {
                color_alpha(if i >= 20 { 0xff7560 } else { 0xffcc5b }, 1.)
            } else {
                fill
            };
            let thickness = (step
                * match kind {
                    Meter::Lcd => 0.75,
                    Meter::Ruler => 0.4,
                    _ => 0.6,
                })
            .max(1.);
            result = result.child(
                div()
                    .absolute()
                    .left(px((i as f32 + 0.5) * step - thickness / 2.))
                    .top(px((h - length) / 2.))
                    .w(px(thickness))
                    .h(px(length))
                    .rounded(px(if kind == Meter::Lcd {
                        0.
                    } else {
                        thickness * 0.25
                    }))
                    .bg(color),
            );
        }
        result
    }
}

// A repeating diagonal cut in the Punch level fill.
const STRIPE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><path d="M2 20L15 0H18L5 20Z"/></svg>"#;

pub(super) const DIAMETER: f32 = 88.;

pub(super) fn dial(chrome: &VolumeChrome, icon: Div, level: f32, label: String, scale: f32) -> Div {
    let size = DIAMETER * scale;
    let lit = (level * 57.).round() as usize;
    let (fill, track) = (chrome.fill, chrome.track);
    // Each tick is a short radial trapezoid. Batch both colors, including
    // the endpoints, rather than allocating a view per mark.
    let ticks = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (indices, color) in [(0..lit, fill), (lit..57, track)] {
                if indices.is_empty() {
                    continue;
                }
                let mut path = PathBuilder::fill();
                for i in indices {
                    let angle = (220. + i as f32 * 5.).to_radians();
                    let vertex = |radius: f32, offset: f32| {
                        let a = angle + offset.to_radians();
                        bounds.origin
                            + point(
                                px((44. + radius * a.sin()) * scale),
                                px((44. - radius * a.cos()) * scale),
                            )
                    };
                    path.move_to(vertex(31., -1.4));
                    path.line_to(vertex(37., -1.4));
                    path.line_to(vertex(37., 1.4));
                    path.line_to(vertex(31., 1.4));
                    path.close();
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .left_0()
    .top_0()
    .size(px(size));
    let face = div()
        .relative()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .child(ticks);
    face.child(
        div()
            .size(px(52. * scale))
            .rounded(px(26. * scale))
            .bg(rgb(0x353a48))
            .flex()
            .items_center()
            .justify_center()
            .font_family(chrome.font.clone())
            .font_weight(FontWeight(700.))
            .text_size(px(21. * scale))
            .text_color(rgb(0xffffff))
            .child(label),
    )
    .child(
        icon.absolute()
            .left(px((size - chrome.icon_size * scale) / 2.))
            .bottom(px(6. * scale)),
    )
}
