//! Convex polygon clipping for decorative geometry inside rounded card surfaces.
//! GPUI's content mask clips rectangles only; rounded corners need geometry clipping.
pub(super) type Vertex = (f32, f32);

const MAX_ROUNDED_RECT_VERTICES: usize = 4 * 25;

pub(super) fn rounded_rect(width: f32, height: f32, radius: f32) -> Vec<Vertex> {
    let radius = radius.max(0.).min(width / 2.).min(height / 2.);
    if radius < 0.001 {
        return vec![(0., 0.), (width, 0.), (width, height), (0., height)];
    }
    let mut boundary = Vec::with_capacity(MAX_ROUNDED_RECT_VERTICES);
    for (cx, cy, start) in [
        (radius, radius, std::f32::consts::PI),
        (width - radius, radius, std::f32::consts::PI * 1.5),
        (width - radius, height - radius, 0.),
        (radius, height - radius, std::f32::consts::FRAC_PI_2),
    ] {
        for step in 0..=24 {
            let angle = start + step as f32 / 24. * std::f32::consts::FRAC_PI_2;
            boundary.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
        }
    }
    // At full pill radius adjacent quarter-arcs share an endpoint. Floating
    // trig error can turn that duplicate into a reversed microscopic edge,
    // whose half-plane wrongly clips away the entire decoration.
    boundary.dedup_by(|a, b| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) < 0.00000001);
    if let (Some(first), Some(last)) = (boundary.first(), boundary.last()) {
        if (first.0 - last.0).powi(2) + (first.1 - last.1).powi(2) < 0.00000001 {
            boundary.pop();
        }
    }
    boundary
}

fn distance(a: Vertex, b: Vertex, p: Vertex) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

pub(super) fn polygon(subject: Vec<Vertex>, boundary: &[Vertex]) -> Vec<Vertex> {
    clip_polygon(subject, boundary, |_, _, _| false)
}

fn clip_polygon(
    mut subject: Vec<Vertex>,
    boundary: &[Vertex],
    contains_subject: impl Fn(Vertex, Vertex, f32) -> bool,
) -> Vec<Vertex> {
    let mut output = Vec::with_capacity(subject.len() + boundary.len());
    for index in 0..boundary.len() {
        if subject.is_empty() {
            break;
        }
        output.clear();
        let a = boundary[index];
        let b = boundary[(index + 1) % boundary.len()];
        let length_sq = (b.0 - a.0).powi(2) + (b.1 - a.1).powi(2);
        if length_sq < 0.00000001 || contains_subject(a, b, length_sq) {
            continue;
        }
        let mut previous = *subject.last().unwrap();
        let mut previous_distance = distance(a, b, previous);
        for &current in &subject {
            let current_distance = distance(a, b, current);
            if (previous_distance >= 0.) != (current_distance >= 0.) {
                let t = previous_distance / (previous_distance - current_distance);
                output.push((
                    previous.0 + t * (current.0 - previous.0),
                    previous.1 + t * (current.1 - previous.1),
                ));
            }
            if current_distance >= 0. {
                output.push(current);
            }
            previous = current;
            previous_distance = current_distance;
        }
        std::mem::swap(&mut subject, &mut output);
    }
    subject
}

pub(super) fn clipped_circle(center: Vertex, radius: f32, boundary: &[Vertex]) -> Vec<Vertex> {
    const STEPS: usize = 192;
    static UNIT: std::sync::LazyLock<[Vertex; STEPS]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|step| {
            let angle = step as f32 / STEPS as f32 * std::f32::consts::TAU;
            (angle.cos(), angle.sin())
        })
    });
    let subject = UNIT
        .iter()
        .map(|&(x, y)| (center.0 + radius * x, center.1 + radius * y))
        .collect();

    // Each intersection is a convex combination, with up to three rounded
    // operations per coordinate. Allow 8 epsilons of the coordinate scale
    // per edge for drift in both axes, plus four such budgets for generating
    // the circle and comparing the squared cross product near tangency.
    let extent = boundary.iter().fold(
        1. + center.0.abs() + center.1.abs() + radius.abs(),
        |size, &(x, y)| size.max(x.abs()).max(y.abs()),
    );
    // Keep the error budget small and the squared products finite. Rounded
    // cards have at most 100 edges and fit comfortably in exact f32 pixels.
    if boundary.len() > MAX_ROUNDED_RECT_VERTICES || extent > 16_777_216. {
        return polygon(subject, boundary);
    }
    let padding = 8. * f32::EPSILON * extent * (boundary.len() as f32 + 4.);
    let radius_sq = (radius.abs() + padding).powi(2);
    clip_polygon(subject, boundary, |a, b, length_sq| {
        // d / |b - a| is the signed distance to the edge. Only skip
        // half-planes containing the entire padded disk on the inside.
        let d = distance(a, b, center);
        d > 0. && d * d > radius_sq * length_sq
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within_round_rect((x, y): Vertex, w: f32, h: f32, r: f32) -> bool {
        let r = r.min(w / 2.).min(h / 2.);
        let cx = x.clamp(r, w - r);
        let cy = y.clamp(r, h - r);
        x >= -0.001
            && y >= -0.001
            && x <= w + 0.001
            && y <= h + 0.001
            && (x - cx).powi(2) + (y - cy).powi(2) <= r * r + 0.01
    }

    fn assert_matches_full_clip((cx, cy): Vertex, radius: f32, boundary: &[Vertex]) {
        let circle = (0..192)
            .map(|step| {
                let angle = step as f32 / 192. * std::f32::consts::TAU;
                (cx + radius * angle.cos(), cy + radius * angle.sin())
            })
            .collect();
        let expected = polygon(circle, boundary);
        let actual = clipped_circle((cx, cy), radius, boundary);
        assert_eq!(
            actual.len(),
            expected.len(),
            "center=({cx}, {cy}), r={radius}"
        );
        let bits = |(x, y): Vertex| (x.to_bits(), y.to_bits());
        for (i, (&a, &b)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(
                bits(a),
                bits(b),
                "center=({cx}, {cy}), r={radius}, vertex={i}"
            );
        }
    }

    #[test]
    fn radar_matches_full_clip_at_tangencies_and_across_dpi() {
        for (w, h, r, cx) in [
            (180., 54., 8., 23.),
            (54., 54., 27., 27.),
            (310., 52., 26., 155.),
            (310., 52., 0., 23.),
        ] {
            let boundary = rounded_rect(w, h, r);
            let tangent = h / 2.;
            for radius in [0., tangent.next_down(), tangent, tangent.next_up()] {
                assert_matches_full_clip((cx, tangent), radius, &boundary);
            }
            for step in 0..72 {
                let outer = 11. + step as f32 / 72. * 32.;
                for inset in [0., 1. / 0.82, 1., 1. / 1.5, 0.5] {
                    assert_matches_full_clip((cx, tangent), outer - inset, &boundary);
                }
            }
        }
    }

    #[test]
    fn radar_accounts_for_rounding_at_large_coordinates() {
        // The first edge clears the ideal circle by 0.016, but vertex 9
        // rounds outside it. A fixed 0.01 padding would skip this cut.
        let boundary = [
            (262_181.4, 262_134.45),
            (262_169.78, 262_172.72),
            (262_069.78, 262_172.72),
            (262_081.4, 262_134.45),
        ];
        assert_matches_full_clip((262_144., 262_144.), 33., &boundary);
    }

    #[test]
    fn radar_preserves_wraparound_intersections_and_degenerate_edges() {
        let mut boundary = rounded_rect(54., 54., 0.);
        boundary.insert(1, boundary[0]);
        // The first vertex is inside but the closing segment crosses the top.
        assert_matches_full_clip((27., 0.1), 12., &boundary);
        assert_matches_full_clip((-20., -20.), 12., &boundary);
        assert_matches_full_clip((27., 27.), 12., &[]);
    }

    #[test]
    fn animated_radar_never_leaks_past_rounded_corners() {
        for (w, h) in [(54., 54.), (180., 54.)] {
            for radius in [0., 8., 24., 32.] {
                let boundary = rounded_rect(w, h, radius);
                for step in 0..120 {
                    let ring_radius = (22. + step as f32 / 120. * 64.) / 2.;
                    for thickness in [0., -1.] {
                        let clipped =
                            clipped_circle((23., h / 2.), ring_radius + thickness, &boundary);
                        assert!(clipped.iter().all(|&p| within_round_rect(p, w, h, radius)));
                    }
                }
            }
        }
    }

    #[test]
    fn radar_remains_visible_at_full_pill_radius() {
        for (w, h, cx) in [(54., 54., 27.), (180., 54., 23.)] {
            for radius in [26., 27., 28., 32.] {
                let boundary = rounded_rect(w, h, radius);
                let clipped = clipped_circle((cx, h / 2.), 12., &boundary);
                assert!(
                    clipped.len() >= 3,
                    "visible ring vanished: width={w}, radius={radius}"
                );
                let area = clipped
                    .iter()
                    .zip(clipped.iter().cycle().skip(1))
                    .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
                    .sum::<f32>()
                    .abs()
                    / 2.;
                assert!(
                    area > 400.,
                    "interior circle was incorrectly cut away: {area}"
                );
            }
        }
    }

    #[test]
    fn paper_and_terminal_lines_remain_visible_at_full_pill_radius() {
        for h in [42., 54.] {
            for radius in 0..=32 {
                let boundary = rounded_rect(180., h, radius as f32);
                for y in [h / 2. - 12., h / 2. + 12.] {
                    let clipped = polygon(
                        vec![(0., y), (180., y), (180., y + 1.), (0., y + 1.)],
                        &boundary,
                    );
                    assert!(clipped.len() >= 3, "ruled line vanished: h={h}, r={radius}");
                    let area = clipped
                        .iter()
                        .zip(clipped.iter().cycle().skip(1))
                        .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
                        .sum::<f32>()
                        .abs()
                        / 2.;
                    assert!(
                        area > 100.,
                        "ruled line lost its interior: h={h}, r={radius}, area={area}"
                    );
                }
            }
        }
    }

    #[test]
    fn moving_terminal_lines_are_trimmed_at_every_radius() {
        for radius in [0., 3., 21., 32.] {
            let boundary = rounded_rect(160., 42., radius);
            for step in 0..80 {
                let offset = step as f32 / 80. * 4.;
                for row in -1..13 {
                    let y = 3. + row as f32 * 4. - offset;
                    let clipped = polygon(
                        vec![(0., y), (160., y), (160., y + 1.), (0., y + 1.)],
                        &boundary,
                    );
                    assert!(
                        clipped
                            .iter()
                            .all(|&p| within_round_rect(p, 160., 42., radius))
                    );
                    if y > 42. || y + 1. < 0. {
                        assert!(clipped.is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn square_and_pill_contours_keep_the_expected_bounds() {
        let square = rounded_rect(80., 40., 0.);
        assert_eq!(
            polygon(
                vec![(-10., -10.), (90., -10.), (90., 50.), (-10., 50.)],
                &square
            )
            .len(),
            4
        );
        let pill = rounded_rect(40., 40., 32.);
        assert!(pill.iter().all(|&p| within_round_rect(p, 40., 40., 32.)));
    }
}
