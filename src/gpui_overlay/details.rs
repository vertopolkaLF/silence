//! Small, state-aware material details painted behind the readable content.
use super::{
    clip,
    theme::{Detail, Look, color_alpha},
};
use gpui::{Div, PathBuilder, canvas, div, point, prelude::*, px};
use std::{
    borrow::Borrow,
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

const PREVIEW_PHASE: f32 = 0.3;
// The gallery can build each of seven decorations twice to fit its tile.
const PREVIEW_LIMIT: usize = 16;
const PREVIEW_SHAPE_LIMIT: usize = 64;

#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    detail: Detail,
    w: f32,
    h: f32,
    scale: f32,
    radius: f32,
    radar_x: f32,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct Shape {
    contours: Vec<Vec<clip::Vertex>>,
    // None follows the current accent, even on a preview cache hit.
    color: Option<u32>,
    alpha: f32,
}

// Each canvas owns its shape until paint, even after eviction.
type Preview = Vec<Rc<Shape>>;

thread_local! {
    static PREVIEWS: RefCell<VecDeque<(Geometry, Preview)>> = const { RefCell::new(VecDeque::new()) };
    static LAST_LIVE: Cell<Option<Geometry>> = const { Cell::new(None) };
}

pub(super) fn preview(look: &Look, width: f32, height: f32, scale: f32, radius: f32) -> Div {
    layer(look, width, height, scale, 1., None, radius)
}

pub(super) fn render(
    look: &Look,
    width: f32,
    height: f32,
    scale: f32,
    opacity: f32,
    phase: f32,
    radius: f32,
) -> Div {
    layer(look, width, height, scale, opacity, Some(phase), radius)
}

fn layer(
    look: &Look,
    width: f32,
    height: f32,
    scale: f32,
    opacity: f32,
    live_phase: Option<f32>,
    radius: f32,
) -> Div {
    let mut layer = div()
        .absolute()
        .left_0()
        .top_0()
        .size_full()
        .opacity(opacity);
    match look.detail {
        Detail::None => return layer,
        Detail::Sprint => return layer.child(sprint_marks(width, height, scale, look.icon)),
        Detail::Mixtape => return layer.child(underline(width, height, scale, look.icon)),
        Detail::Silk(_) if !look.has_icon || look.has_text => return layer,
        _ => {}
    }
    let geometry = Geometry::new(look, width, height, scale, radius);
    if let Some(phase) = live_phase
        && !geometry.use_live_preview()
    {
        draw(geometry, phase, |shape| {
            let element = painted(shape, width, height, scale, look.icon);
            layer.extend(std::iter::once(element.into_any_element()));
        });
        layer
    } else {
        layer.children(
            geometry
                .preview()
                .into_iter()
                .map(|shape| painted(shape, width, height, scale, look.icon)),
        )
    }
}

impl Geometry {
    fn new(look: &Look, width: f32, height: f32, scale: f32, radius: f32) -> Self {
        let w = width / scale;
        let radar_x = if matches!(look.detail, Detail::Radar) && look.has_icon && look.has_text {
            let holder_size = look.icon_box.as_ref().map_or(look.icon_size, |b| b.size);
            look.pad_icon + holder_size / 2.
        } else {
            w / 2.
        };
        Self {
            detail: look.detail,
            w,
            h: height / scale,
            scale,
            radius: radius / scale,
            radar_x,
        }
    }

    fn use_live_preview(self) -> bool {
        // Never displace gallery entries for transient sizes during a resize.
        if LAST_LIVE.replace(Some(self)) != Some(self) {
            return false;
        }
        match self.detail {
            Detail::Blueprint => {
                // Match draw's two grids and four corner marks before allocating any Rc.
                (self.w as usize).div_ceil(12) + (self.h as usize).div_ceil(12) + 4
                    <= PREVIEW_SHAPE_LIMIT
            }
            Detail::Cassette | Detail::Paper | Detail::Signal | Detail::Silk(true) => true,
            _ => false,
        }
    }

    fn preview(self) -> Preview {
        PREVIEWS.with_borrow_mut(|entries| {
            if let Some((_, shapes)) = entries.iter().find(|(key, _)| *key == self) {
                return shapes.clone();
            }
            let mut shapes = Vec::new();
            draw(self, PREVIEW_PHASE, |shape| shapes.push(Rc::new(shape)));
            // Cap both shape overhead and backing storage for long custom labels.
            let vertices: usize = shapes
                .iter()
                .flat_map(|s| &s.contours)
                .map(Vec::capacity)
                .sum();
            if shapes.len() <= PREVIEW_SHAPE_LIMIT && vertices <= 4096 {
                if entries.len() == PREVIEW_LIMIT {
                    entries.pop_front();
                }
                entries.push_back((self, shapes.clone()));
            }
            shapes
        })
    }
}

fn draw(geometry: Geometry, phase: f32, mut emit: impl FnMut(Shape)) {
    let Geometry { w, h, scale, .. } = geometry;
    // Clip before tessellation. Rounded Div backgrounds do not round GPUI's
    // descendant content mask; painting clipped paths also avoids an SVG cache
    // entry for every animation frame.
    let boundary = clip::rounded_rect(w, h, geometry.radius);
    let line =
        |x: f32, y: f32, line_width: f32, line_height: f32, color: Option<u32>, alpha: f32| {
            let points = clip::polygon(
                vec![
                    (x, y),
                    (x + line_width.max(0.), y),
                    (x + line_width.max(0.), y + line_height.max(0.)),
                    (x, y + line_height.max(0.)),
                ],
                &boundary,
            );
            Shape {
                contours: vec![points],
                color,
                alpha,
            }
        };
    let ring = |x: f32, y: f32, diameter: f32, alpha: f32| {
        let center = (x + diameter / 2., y + diameter / 2.);
        // Border strokes sit inside the bounds, like the original GPUI ring.
        let outer = clip::polygon(clip::circle(center.0, center.1, diameter / 2.), &boundary);
        let mut inner = clip::polygon(
            clip::circle(center.0, center.1, (diameter / 2. - 1. / scale).max(0.)),
            &boundary,
        );
        inner.reverse();
        Shape {
            contours: vec![outer, inner],
            color: None,
            alpha,
        }
    };
    match geometry.detail {
        Detail::None | Detail::Sprint | Detail::Mixtape => {}
        Detail::Signal => {
            let y = (h - 20.) / 2.;
            emit(line(0., y - 3., 7., 26., None, 0.04));
            emit(line(0., y - 1., 5., 22., None, 0.09));
            emit(line(0., y, 3., 20., None, 1.));
        }
        Detail::Silk(muted) => {
            for (i, peak) in [8., 15., 24., 12., 20., 28., 18., 10., 19., 11., 6.]
                .into_iter()
                .enumerate()
            {
                let beat = (phase * std::f32::consts::TAU * 2. + i as f32 * 1.3).sin();
                let bar = if muted { 3. } else { peak * (0.7 + 0.3 * beat) };
                emit(line(
                    60. + i as f32 * 6.,
                    (h - bar) / 2.,
                    3.,
                    bar,
                    Some(if muted { 0xff9189 } else { 0x9fffd6 }),
                    1.,
                ));
            }
        }
        Detail::Terminal => {
            // Move one scan-line spacing every 800 ms. Extra rows beyond both
            // edges keep the clipped pattern identical when the offset wraps.
            let spacing = 4.;
            let offset = (phase * 3.).rem_euclid(1.) * spacing;
            for index in -1..(h / spacing).ceil() as i32 + 2 {
                let y = 3. + index as f32 * spacing - offset;
                emit(line(0., y, w, 1., None, 0.045));
            }
        }
        Detail::Blueprint => {
            for x in (0..w as usize).step_by(12) {
                emit(line(x as f32, 0., 1., h, Some(0xa7d6ff), 0.10));
            }
            for y in (0..h as usize).step_by(12) {
                emit(line(0., y as f32, w, 1., Some(0xa7d6ff), 0.10));
            }
            for x in [5., w - 10.] {
                emit(line(x, 5., 5., 1., Some(0xebf5ff), 0.75));
                emit(line(x, h - 6., 5., 1., Some(0xebf5ff), 0.75));
            }
        }
        Detail::Cassette => {
            // A single three-colour tape label follows the lower corners.
            for (index, color) in [0xbd5745, 0xdf993c, 0x38817c].into_iter().enumerate() {
                emit(line(
                    index as f32 * w / 3.,
                    h - 5.,
                    w / 3.,
                    5.,
                    Some(color),
                    1.,
                ));
            }
        }
        Detail::Paper => {
            for y in [h / 2. - 12., h / 2. + 12.] {
                emit(line(0., y, w, 1., Some(0x6c91bc), 0.17));
            }
            emit(line(10., 0., 1., h, Some(0xc75b68), 0.45));
        }
        Detail::Radar => {
            // Three staggered waves fade in at the mic and dissolve at the edge.
            // The zero opacity at both ends makes the wrapping cycle seamless.
            for index in 0..3 {
                let progress = (phase + index as f32 / 3.).rem_euclid(1.);
                let diameter = 22. + progress * 64.;
                let alpha = (std::f32::consts::PI * progress).sin() * 0.22;
                emit(ring(
                    geometry.radar_x - diameter / 2.,
                    (h - diameter) / 2.,
                    diameter,
                    alpha,
                ));
            }
        }
    }
}

pub(super) fn sprint_marks(width: f32, height: f32, scale: f32, ink: u32) -> Div {
    let x = width / scale - 30.;
    let y = (height / scale - 26.) / 2.;
    let strokes =
        [x, x + 10.].map(|x| vec![(x, y + 26.), (x + 7., y), (x + 13., y), (x + 6., y + 26.)]);
    div().absolute().inset_0().child(painted(
        Shape::solid(strokes.into()),
        width,
        height,
        scale,
        ink,
    ))
}

pub(super) fn underline(width: f32, height: f32, scale: f32, ink: u32) -> Div {
    let w = width / scale;
    let y = height / scale - 6.;
    let stroke = vec![
        (w * 0.06, y),
        (w * 0.32, y - 3.),
        (w * 0.8, y - 5.),
        (w * 0.95, y - 4.),
        (w * 0.64, y - 2.),
        (w * 0.27, y),
    ];
    div().absolute().inset_0().child(painted(
        Shape::solid(vec![stroke]),
        width,
        height,
        scale,
        ink,
    ))
}

impl Shape {
    fn solid(contours: Vec<Vec<clip::Vertex>>) -> Self {
        Self {
            contours,
            color: None,
            alpha: 1.,
        }
    }
}

fn painted(
    shape: impl Borrow<Shape> + 'static,
    width: f32,
    height: f32,
    scale: f32,
    ink: u32,
) -> impl gpui::IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut path = PathBuilder::fill();
            let mut has_geometry = false;
            let shape = shape.borrow();
            for points in &shape.contours {
                if points.len() < 3 {
                    continue;
                }
                let to_point =
                    |&(x, y): &clip::Vertex| bounds.origin + point(px(x * scale), px(y * scale));
                path.move_to(to_point(&points[0]));
                for vertex in &points[1..] {
                    path.line_to(to_point(vertex));
                }
                path.close();
                has_geometry = true;
            }
            if has_geometry {
                if let Ok(path) = path.build() {
                    window.paint_path(path, color_alpha(shape.color.unwrap_or(ink), shape.alpha));
                }
            }
        },
    )
    .absolute()
    .left_0()
    .top_0()
    .w(px(width))
    .h(px(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RADAR: Geometry = Geometry {
        detail: Detail::Radar,
        w: 180.,
        h: 54.,
        scale: 0.82,
        radius: 8.,
        radar_x: 23.,
    };

    fn fresh(geometry: Geometry, phase: f32) -> Preview {
        let mut shapes = Vec::new();
        draw(geometry, phase, |shape| shapes.push(Rc::new(shape)));
        shapes
    }

    #[test]
    fn preview_reuses_contours_and_tracks_layout_and_style() {
        let first = RADAR.preview();
        assert!(first.iter().all(|shape| shape.color.is_none()));
        for geometry in [
            RADAR,
            Geometry {
                scale: 0.5,
                ..RADAR
            },
            Geometry {
                radar_x: 90.,
                ..RADAR
            },
            Geometry {
                w: 54.,
                h: 54.,
                radius: 27.,
                radar_x: 27.,
                ..RADAR
            },
            Geometry {
                w: 210.,
                h: 52.,
                radius: 0.,
                ..RADAR
            },
            Geometry {
                radius: 27.,
                ..RADAR
            },
            Geometry {
                detail: Detail::Silk(false),
                ..RADAR
            },
            Geometry {
                detail: Detail::Silk(true),
                ..RADAR
            },
        ] {
            let cached = geometry.preview();
            assert_eq!(cached, fresh(geometry, PREVIEW_PHASE));
            assert!(Rc::ptr_eq(&cached[0], &geometry.preview()[0]));
        }
        assert!(Rc::ptr_eq(&first[0], &RADAR.preview()[0]));
    }

    #[test]
    fn repeated_static_frames_match_live_drawing_at_every_sampled_phase() {
        LAST_LIVE.set(None);
        for detail in [
            Detail::Blueprint,
            Detail::Cassette,
            Detail::Paper,
            Detail::Signal,
            Detail::Silk(true),
        ] {
            let geometry = Geometry { detail, ..RADAR };
            assert!(!geometry.use_live_preview());
            assert!(geometry.use_live_preview());
            let cached = geometry.preview();
            for phase in [0., 0.125, 0.5, 0.875, 1.] {
                assert_eq!(cached, fresh(geometry, phase));
            }
            assert!(Rc::ptr_eq(&cached[0], &geometry.preview()[0]));
            if detail == Detail::Signal {
                assert!(cached.iter().all(|shape| shape.color.is_none()));
            }
        }
    }

    #[test]
    fn animated_live_frames_leave_preview_cache_alone() {
        PREVIEWS.with_borrow_mut(VecDeque::clear);
        for detail in [Detail::Radar, Detail::Terminal, Detail::Silk(false)] {
            let geometry = Geometry { detail, ..RADAR };
            let still = fresh(geometry, PREVIEW_PHASE);
            for phase in [0., 0.5, 1.] {
                assert!(!geometry.use_live_preview());
                assert_ne!(fresh(geometry, phase), still);
            }
        }
        PREVIEWS.with_borrow(|entries| assert!(entries.is_empty()));
    }

    #[test]
    fn resizing_and_oversized_live_grids_bypass_previews() {
        LAST_LIVE.set(None);
        let grid = Geometry {
            detail: Detail::Blueprint,
            w: 660.,
            h: 60.,
            radius: 0.,
            ..RADAR
        };
        for i in (0..=PREVIEW_LIMIT).rev() {
            let resized = Geometry {
                w: grid.w - i as f32,
                ..grid
            };
            assert!(!resized.use_live_preview());
        }
        assert_eq!(fresh(grid, 0.).len(), PREVIEW_SHAPE_LIMIT);
        assert!(grid.use_live_preview());
        for (w, h) in [(661., 60.), (660., 61.), (1600., 50.)] {
            let oversized = Geometry { w, h, ..grid };
            assert!(fresh(oversized, 0.).len() > PREVIEW_SHAPE_LIMIT);
            assert!(!oversized.use_live_preview());
            assert!(!oversized.use_live_preview());
        }
    }

    #[test]
    fn preview_cache_evicts_old_entries_and_skips_oversized_grids() {
        PREVIEWS.with_borrow_mut(VecDeque::clear);
        let grid = Geometry {
            detail: Detail::Blueprint,
            w: 1600.,
            ..RADAR
        };
        assert!(grid.preview().len() > 64);
        PREVIEWS.with_borrow(|entries| assert!(entries.is_empty()));

        let first = RADAR.preview();
        for i in 1..=PREVIEW_LIMIT {
            Geometry {
                w: RADAR.w + i as f32,
                ..RADAR
            }
            .preview();
        }
        PREVIEWS.with_borrow(|entries| assert_eq!(entries.len(), PREVIEW_LIMIT));
        assert!(!Rc::ptr_eq(&first[0], &RADAR.preview()[0]));
        assert_eq!(first, RADAR.preview());
    }
}
