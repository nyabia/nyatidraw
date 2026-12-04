// CSS-pixel coordinates. A rounded location specifies a cell, not a vertex.
const CELL_RADIUS: f64 = 0.5 + 1e-9;
const GRID_EPSILON: f64 = 1.0 / 4096.0;
const MAX_SPLITS_DEEP: u32 = 12;

pub(super) fn same_grid(anchor: [f64; 2], point: [f64; 2]) -> bool {
    sub(point, anchor)
        .into_iter()
        .all(|delta| (delta - delta.round()).abs() <= GRID_EPSILON)
}

/// Fits an exact chord where possible, otherwise reconstructs traversed rows.
/// Corners and breaks split the span; work beyond the split bound stays raw.
pub(super) fn reconstruct(points: &mut [[f64; 2]]) -> bool {
    fit_span(points, 0)
}

fn fit_span(points: &mut [[f64; 2]], depth: u32) -> bool {
    if points.len() < 3 || depth == MAX_SPLITS_DEEP {
        return false;
    }
    let start = points[0];
    let end = points.len() - 1;
    let delta = sub(points[end], start);
    let major = usize::from(delta[1].abs() > delta[0].abs());
    let length_squared = dot(delta, delta);
    let project = |offset| {
        if length_squared == 0.0 {
            0.0
        } else {
            (dot(offset, delta) / length_squared).clamp(0.0, 1.0)
        }
    };
    let mut split = None;
    let mut major_reversed = false;
    let mut previous: f64 = 0.0;
    for (i, &point) in points.iter().enumerate().skip(1) {
        let step = sub(point, points[i - 1]);
        for (axis, (direction, advance)) in delta.into_iter().zip(step).enumerate() {
            if (direction > GRID_EPSILON && advance < -CELL_RADIUS)
                || (direction < -GRID_EPSILON && advance > CELL_RADIUS)
            {
                // Even adjacent grid cells can share an edge. Don't flatten an
                // observed reversal just because its projected intervals overlap.
                let pivot = (i - 1).clamp(1, end - 1);
                major_reversed |= axis == major;
                remember_split(&mut split, pivot, advance.abs());
            }
        }
        if i == end {
            break;
        }
        let offset = sub(point, start);
        if let Some([low, high]) = cell_interval(delta, offset)
            && previous <= high
        {
            previous = project(offset).max(previous).max(low).min(high);
            continue;
        }
        let near = point_at(delta, [0.0; 2], project(offset));
        let error = sub(offset, near);
        remember_split(&mut split, i, error[0].hypot(error[1]));
    }
    if let Some((_, pivot)) = split {
        if !major_reversed && !visible_corner(points, pivot) && fit_rows(points, major) {
            return true;
        }
        return fit_span(&mut points[..=pivot], depth + 1)
            | fit_span(&mut points[pivot..], depth + 1);
    }
    if length_squared == 0.0 {
        return false;
    }
    let mut changed = false;
    let mut previous: f64 = 0.0;
    for point in &mut points[1..end] {
        let offset = sub(*point, start);
        let [low, high] = cell_interval(delta, offset).expect("the chord crosses every cell");
        let t = project(offset).max(previous).max(low).min(high);
        let fitted = point_at(delta, start, t);
        // Leave collinear, already-precise samples bit-for-bit unchanged.
        if sub(fitted, *point).into_iter().any(|d| d.abs() > 1e-9) {
            *point = fitted;
            changed = true;
        }
        previous = t;
    }
    changed
}

fn visible_corner(points: &[[f64; 2]], pivot: usize) -> bool {
    let incoming = sub(points[pivot], points[0]);
    let outgoing = sub(points[points.len() - 1], points[pivot]);
    let cross = (incoming[0] * outgoing[1] - incoming[1] * outgoing[0]).abs();
    dot(incoming, outgoing) <= cross
        && cross
            > incoming[0]
                .hypot(incoming[1])
                .max(outgoing[0].hypot(outgoing[1]))
}

struct Crossing {
    point: [f64; 2],
    rising: bool,
}

// An adjacent row change locates a crossing more tightly than either cell center.
// A row entered and left at the same boundary instead contains a true extremum.
fn fit_rows(points: &mut [[f64; 2]], major: usize) -> bool {
    let minor = 1 - major;
    let end = points.len() - 1;
    let direction = (points[end][major] - points[0][major]).signum();
    let chart = |p: [f64; 2]| [direction * p[major], p[minor]];
    let start = chart(points[0]);
    let finish = chart(points[end]);
    if finish[0] <= start[0] {
        return false;
    }
    let mut gates: Vec<Crossing> = Vec::new();
    let mut previous = start;
    for (i, &point) in points.iter().enumerate().skip(1) {
        let mut point = chart(point);
        if point[0] < start[0] - CELL_RADIUS || point[0] > finish[0] + CELL_RADIUS {
            return false;
        }
        point[0] = point[0].clamp(start[0], finish[0]);
        let advance = point[0] - previous[0];
        if advance < -GRID_EPSILON {
            return false;
        }
        let change = point[1] - previous[1];
        let rows = change.abs();
        // Down and Up can use a different grid. They are exact end knots,
        // not evidence about transitions between quantized Move rows.
        if i > 1 && i < end && rows > GRID_EPSILON {
            if !(1.0 - GRID_EPSILON..=2.0 * CELL_RADIUS).contains(&rows)
                || advance > 2.0 * CELL_RADIUS
            {
                return false;
            }
            let gate = [
                f64::midpoint(previous[0], point[0]),
                f64::midpoint(previous[1], point[1]),
            ];
            let last_x = gates.last().map_or(start[0], |gate| gate.point[0]);
            if gate[0] - last_x <= GRID_EPSILON || finish[0] - gate[0] <= GRID_EPSILON {
                return false;
            }
            gates.push(Crossing {
                point: gate,
                rising: change > 0.0,
            });
        }
        previous = point;
    }
    if gates.len() < 2 {
        return false;
    }

    let mut knots = Vec::with_capacity(gates.len() + 2);
    knots.push(start);
    for (i, gate) in gates.iter().enumerate() {
        knots.push(gate.point);
        let Some(exit) = gates.get(i + 1) else {
            break;
        };
        let [x, y] = gate.point;
        if (exit.point[1] - y).abs() <= GRID_EPSILON
            && gate.rising != exit.rising
            && exit.point[0] - x > 1.0
        {
            let before = i.checked_sub(1).map(|j| gates[j].point);
            let after = gates.get(i + 2).map(|j| j.point);
            let sign = if gate.rising { 1.0 } else { -1.0 };
            let depth = extremum_depth(gate.point, exit.point, sign, before, after);
            knots.push([f64::midpoint(x, exit.point[0]), y + sign * depth]);
        }
    }
    knots.push(finish);

    let mut changed = false;
    let mut segment = 0;
    let mut slopes = [tangent(&knots, 0), tangent(&knots, 1)];
    for point in &mut points[1..end] {
        let [x, y] = chart(*point);
        let x = x.clamp(start[0], finish[0]);
        while segment + 2 < knots.len() && x > knots[segment + 1][0] {
            segment += 1;
            slopes = [slopes[1], tangent(&knots, segment + 1)];
        }
        let a = knots[segment];
        let b = knots[segment + 1];
        let width = b[0] - a[0];
        let t = ((x - a[0]) / width).clamp(0.0, 1.0);
        let v = a[1]
            + (b[1] - a[1]) * t * t * (3.0 - 2.0 * t)
            + width * t * (1.0 - t) * (slopes[0] * (1.0 - t) - slopes[1] * t);
        let fitted = v.clamp(y - CELL_RADIUS, y + CELL_RADIUS);
        if (fitted - y).abs() > 1e-9 {
            point[minor] = fitted;
            changed = true;
        }
        let major_value = x * direction;
        if (major_value - point[major]).abs() > 1e-9 {
            point[major] = major_value;
            changed = true;
        }
    }
    changed
}

fn extremum_depth(
    entry: [f64; 2],
    exit: [f64; 2],
    sign: f64,
    before: Option<[f64; 2]>,
    after: Option<[f64; 2]>,
) -> f64 {
    let width = exit[0] - entry[0];
    let spans = [
        before
            .filter(|p| (entry[1] - p[1]) * sign > CELL_RADIUS)
            .map(|p| entry[0] - p[0]),
        after
            .filter(|p| (exit[1] - p[1]) * sign > CELL_RADIUS)
            .map(|p| p[0] - exit[0]),
    ];
    // Estimate the unseen tip of a parabola from the neighboring thresholds,
    // tempered toward the cell center so wide shelves cannot overshoot a cell.
    let mut total = 0.5;
    let mut weight = 1.0;
    for span in spans.into_iter().flatten() {
        total += (width * width / (4.0 * span * (span + width))).clamp(0.0, 1.0);
        weight += 1.0;
    }
    total / weight
}

fn tangent(knots: &[[f64; 2]], i: usize) -> f64 {
    let a = knots[i.saturating_sub(1)];
    let b = knots[i];
    let c = knots[(i + 1).min(knots.len() - 1)];
    let left = b[0] - a[0];
    let right = c[0] - b[0];
    if left == 0.0 {
        return (c[1] - b[1]) / right;
    }
    if right == 0.0 {
        return (b[1] - a[1]) / left;
    }
    let slope_left = (b[1] - a[1]) / left;
    let slope_right = (c[1] - b[1]) / right;
    if slope_left * slope_right <= 0.0 {
        return 0.0;
    }
    let w1 = 2.0 * right + left;
    let w2 = right + 2.0 * left;
    (w1 + w2) / (w1 / slope_left + w2 / slope_right)
}

fn remember_split(split: &mut Option<(f64, usize)>, index: usize, error: f64) {
    if split.is_none_or(|(best, _)| error > best) {
        *split = Some((error, index));
    }
}

fn cell_interval(delta: [f64; 2], offset: [f64; 2]) -> Option<[f64; 2]> {
    let mut low: f64 = 0.0;
    let mut high: f64 = 1.0;
    for (d, v) in delta.into_iter().zip(offset) {
        if d == 0.0 {
            if v.abs() > CELL_RADIUS {
                return None;
            }
        } else {
            let a = (v - CELL_RADIUS) / d;
            let b = (v + CELL_RADIUS) / d;
            low = low.max(a.min(b));
            high = high.min(a.max(b));
        }
    }
    (low <= high).then_some([low, high])
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn point_at(delta: [f64; 2], start: [f64; 2], t: f64) -> [f64; 2] {
    [delta[0].mul_add(t, start[0]), delta[1].mul_add(t, start[1])]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within_cells(raw: &[[f64; 2]], fitted: &[[f64; 2]]) {
        assert_eq!(fitted.first(), raw.first());
        assert_eq!(fitted.last(), raw.last());
        assert!(raw.iter().zip(fitted).all(|(&a, &b)| {
            sub(a, b)
                .into_iter()
                .all(|d| d.abs() <= CELL_RADIUS + 1e-10)
        }));
    }

    #[test]
    fn a_quantized_line_is_straight_from_down_to_up_even_at_rounding_ties() {
        for (scale, sign) in [(0.05_f64, 1.0), (0.1, -1.0)] {
            let mut points: Vec<_> = (0..=200)
                .map(|i| {
                    let x = (f64::from(i) * 5.0 * scale).round() * sign;
                    let y = (f64::from(i) * 0.5 * scale).round() * sign;
                    [x + 0.375, y + 0.625]
                })
                .collect();
            let raw = points.clone();
            assert!(reconstruct(&mut points));
            within_cells(&raw, &points);
            for w in points.windows(2) {
                assert!((w[1][1] - 0.625 - 0.1 * (w[1][0] - 0.375)).abs() < 1e-9);
                assert!((w[1][0] - w[0][0]) * sign >= 0.0);
            }
        }
    }

    #[test]
    fn a_curve_is_less_staircased_without_flattening_or_reversing_its_shape() {
        let curve = |x: f64| 0.003 * x * x + 0.025 * x;
        let raw: Vec<_> = (0..=200)
            .map(|i| {
                let x = f64::from(i) / 4.0;
                [x.round(), curve(x).round()]
            })
            .collect();
        let rms_squared = |points: &[[f64; 2]]| {
            points
                .iter()
                .map(|&[x, y]| (y - curve(x)).powi(2))
                .sum::<f64>()
        };
        let mut points = raw.clone();
        assert!(reconstruct(&mut points));
        within_cells(&raw, &points);
        assert!(
            points
                .windows(2)
                .all(|w| w[1][0] >= w[0][0] && w[1][1] >= w[0][1])
        );
        assert!(rms_squared(&points) < 0.7 * rms_squared(&raw));
    }

    #[test]
    fn corners_and_observed_reversals_remain_vertices() {
        let mut corner = [[0.0, 0.0], [4.0, 0.0], [8.0, 0.0], [8.0, 4.0], [8.0, 8.0]];
        let original = corner;
        assert!(!reconstruct(&mut corner));
        assert_eq!(corner, original);
        let mut reversal = [[0.0, 0.0], [4.0, 0.0], [3.0, 0.0], [8.0, 0.0]];
        let original = reversal;
        assert!(!reconstruct(&mut reversal));
        assert_eq!(reversal, original);
    }

    #[test]
    fn translated_grid_does_not_hide_a_finer_axis() {
        assert!(same_grid([0.125, -0.375], [123.125, -50.375]));
        assert!(!same_grid([0.125, -0.375], [123.125, -50.125]));
    }
}
