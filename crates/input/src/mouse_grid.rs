// One display pixel is one unit. A rounded location specifies a cell, not a vertex.
const CELL_RADIUS: f64 = 0.5 + 1e-9;
const GRID_EPSILON: f64 = 1.0 / 4096.0;
const MAX_SPLITS_DEEP: u32 = 12;

#[must_use]
pub fn same_grid(anchor: [f64; 2], point: [f64; 2]) -> bool {
    sub(point, anchor)
        .into_iter()
        .all(|delta| (delta - delta.round()).abs() <= GRID_EPSILON)
}

/// Fits an exact chord where possible, otherwise reconstructs traversed rows.
/// Corners and breaks split the span; work beyond the split bound stays raw.
pub fn reconstruct(points: &mut [[f64; 2]]) -> bool {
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
    for (sample_index, &point) in points.iter().enumerate().skip(1) {
        let step = sub(point, points[sample_index - 1]);
        for (axis, (direction, advance)) in delta.into_iter().zip(step).enumerate() {
            if (direction > GRID_EPSILON && advance < -CELL_RADIUS)
                || (direction < -GRID_EPSILON && advance > CELL_RADIUS)
            {
                // Even adjacent grid cells can share an edge. Don't flatten an
                // observed reversal just because its projected intervals overlap.
                let pivot = (sample_index - 1).clamp(1, end - 1);
                major_reversed |= axis == major;
                remember_split(&mut split, pivot, advance.abs());
            }
        }
        if sample_index == end {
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
        remember_split(&mut split, sample_index, error[0].hypot(error[1]));
    }
    if let Some((_, pivot)) = split {
        if !major_reversed
            && !visible_corner(points, pivot)
            && ((depth == 0 && fit_quantized_line(points, major)) || fit_rows(points, major))
        {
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
        let chord_fraction = project(offset).max(previous).max(low).min(high);
        let fitted = point_at(delta, start, chord_fraction);
        // Leave collinear, already-precise samples bit-for-bit unchanged.
        if sub(fitted, *point)
            .into_iter()
            .any(|displacement| displacement.abs() > 1e-9)
        {
            *point = fitted;
            changed = true;
        }
        previous = chord_fraction;
    }
    changed
}

// A rounded release can tilt the endpoint chord enough to miss intermediate cells.
// Intersect all admissible slopes from the press, without moving either endpoint.
fn fit_quantized_line(points: &mut [[f64; 2]], major: usize) -> bool {
    let minor = 1 - major;
    let end = points.len() - 1;
    let start = points[0];
    let delta = sub(points[end], start);
    let direction = delta.map(f64::signum);
    let chart = |p: [f64; 2]| [major, minor].map(|i| (p[i] - start[i]) * direction[i]);
    let [width, height] = chart(points[end]);
    if width <= 1.0 || height <= GRID_EPSILON {
        return false;
    }
    let mut previous = [0.0; 2];
    let mut low = 0.0_f64;
    let mut high = f64::INFINITY;
    for &point in &points[1..] {
        let [x, y] = chart(point);
        if x < previous[0] || y < previous[1] {
            return false;
        }
        previous = [x, y];
        low = low.max((y - 0.5) / (x + 0.5).min(width));
        if x > 0.5 {
            high = high.min((y + 0.5).min(height) / (x - 0.5));
        }
        if low > high {
            return false;
        }
    }
    let slope = f64::midpoint(low, high);
    for point in &mut points[1..end] {
        let [x, y] = chart(*point);
        if (width - x).abs() < GRID_EPSILON && (height - y).abs() < GRID_EPSILON {
            continue;
        }
        let projected = (x + y * slope) / (1.0 + slope * slope);
        let t = projected
            .clamp((y - 0.5) / slope, (y + 0.5).min(height) / slope)
            .clamp(x - 0.5, (x + 0.5).min(width));
        point[major] = direction[major].mul_add(t, start[major]);
        point[minor] = direction[minor].mul_add(t * slope, start[minor]);
    }
    true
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
    let chart = |sample: [f64; 2]| [direction * sample[major], sample[minor]];
    let start = chart(points[0]);
    let finish = chart(points[end]);
    if finish[0] <= start[0] {
        return false;
    }
    let mut gates: Vec<Crossing> = Vec::new();
    let mut previous = start;
    for (sample_index, &point) in points.iter().enumerate().skip(1) {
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
        if sample_index > 1 && sample_index < end && rows > GRID_EPSILON {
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

    let knots = row_knots(start, &gates, finish);

    let mut changed = false;
    let mut segment = 0;
    let mut slopes = [tangent(&knots, 0), tangent(&knots, 1)];
    for point in &mut points[1..end] {
        let [sample_position, sample_row] = chart(*point);
        let clamped_position = sample_position.clamp(start[0], finish[0]);
        while segment + 2 < knots.len() && clamped_position > knots[segment + 1][0] {
            segment += 1;
            slopes = [slopes[1], tangent(&knots, segment + 1)];
        }
        let start_knot = knots[segment];
        let end_knot = knots[segment + 1];
        let width = end_knot[0] - start_knot[0];
        let fraction = ((clamped_position - start_knot[0]) / width).clamp(0.0, 1.0);
        let interpolated_row = start_knot[1]
            + (end_knot[1] - start_knot[1]) * fraction * fraction * (3.0 - 2.0 * fraction)
            + width
                * fraction
                * (1.0 - fraction)
                * (slopes[0] * (1.0 - fraction) - slopes[1] * fraction);
        let fitted = interpolated_row.clamp(sample_row - CELL_RADIUS, sample_row + CELL_RADIUS);
        if (fitted - sample_row).abs() > 1e-9 {
            point[minor] = fitted;
            changed = true;
        }
        let major_value = clamped_position * direction;
        if (major_value - point[major]).abs() > 1e-9 {
            point[major] = major_value;
            changed = true;
        }
    }
    changed
}

fn row_knots(start: [f64; 2], gates: &[Crossing], finish: [f64; 2]) -> Vec<[f64; 2]> {
    let mut knots = Vec::with_capacity(gates.len() + 2);
    knots.push(start);
    for (gate_index, gate) in gates.iter().enumerate() {
        knots.push(gate.point);
        let Some(exit) = gates.get(gate_index + 1) else {
            break;
        };
        let [entry_position, entry_row] = gate.point;
        if (exit.point[1] - entry_row).abs() <= GRID_EPSILON
            && gate.rising != exit.rising
            && exit.point[0] - entry_position > 1.0
        {
            let before = gate_index
                .checked_sub(1)
                .map(|previous_index| gates[previous_index].point);
            let after = gates.get(gate_index + 2).map(|next_gate| next_gate.point);
            let sign = if gate.rising { 1.0 } else { -1.0 };
            let depth = extremum_depth(gate.point, exit.point, sign, before, after);
            knots.push([
                f64::midpoint(entry_position, exit.point[0]),
                entry_row + sign * depth,
            ]);
        }
    }
    knots.push(finish);
    knots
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
            .filter(|prior_crossing| (entry[1] - prior_crossing[1]) * sign > CELL_RADIUS)
            .map(|prior_crossing| entry[0] - prior_crossing[0]),
        after
            .filter(|next_crossing| (exit[1] - next_crossing[1]) * sign > CELL_RADIUS)
            .map(|next_crossing| next_crossing[0] - exit[0]),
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

fn tangent(knots: &[[f64; 2]], knot_index: usize) -> f64 {
    let previous_knot = knots[knot_index.saturating_sub(1)];
    let current_knot = knots[knot_index];
    let next_knot = knots[(knot_index + 1).min(knots.len() - 1)];
    let left = current_knot[0] - previous_knot[0];
    let right = next_knot[0] - current_knot[0];
    if left == 0.0 {
        return (next_knot[1] - current_knot[1]) / right;
    }
    if right == 0.0 {
        return (current_knot[1] - previous_knot[1]) / left;
    }
    let slope_left = (current_knot[1] - previous_knot[1]) / left;
    let slope_right = (next_knot[1] - current_knot[1]) / right;
    if slope_left * slope_right <= 0.0 {
        return 0.0;
    }
    let left_weight = 2.0 * right + left;
    let right_weight = right + 2.0 * left;
    (left_weight + right_weight) / (left_weight / slope_left + right_weight / slope_right)
}

fn remember_split(split: &mut Option<(f64, usize)>, index: usize, error: f64) {
    if split.is_none_or(|(best, _)| error > best) {
        *split = Some((error, index));
    }
}

fn cell_interval(delta: [f64; 2], offset: [f64; 2]) -> Option<[f64; 2]> {
    let mut low: f64 = 0.0;
    let mut high: f64 = 1.0;
    for (axis_delta, cell_offset) in delta.into_iter().zip(offset) {
        if axis_delta == 0.0 {
            if cell_offset.abs() > CELL_RADIUS {
                return None;
            }
        } else {
            let first_fraction = (cell_offset - CELL_RADIUS) / axis_delta;
            let second_fraction = (cell_offset + CELL_RADIUS) / axis_delta;
            low = low.max(first_fraction.min(second_fraction));
            high = high.min(first_fraction.max(second_fraction));
        }
    }
    (low <= high).then_some([low, high])
}

fn sub(minuend: [f64; 2], subtrahend: [f64; 2]) -> [f64; 2] {
    [minuend[0] - subtrahend[0], minuend[1] - subtrahend[1]]
}

fn dot(left: [f64; 2], right: [f64; 2]) -> f64 {
    left[0] * right[0] + left[1] * right[1]
}

fn point_at(delta: [f64; 2], start: [f64; 2], fraction: f64) -> [f64; 2] {
    [
        delta[0].mul_add(fraction, start[0]),
        delta[1].mul_add(fraction, start[1]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within_cells(raw: &[[f64; 2]], fitted: &[[f64; 2]]) {
        assert_eq!(fitted.first(), raw.first());
        assert_eq!(fitted.last(), raw.last());
        assert!(raw.iter().zip(fitted).all(|(&raw_point, &fitted_point)| {
            sub(raw_point, fitted_point)
                .into_iter()
                .all(|displacement| displacement.abs() <= CELL_RADIUS + 1e-10)
        }));
    }

    #[test]
    fn a_quantized_line_is_straight_from_down_to_up_even_at_rounding_ties() {
        for (scale, sign) in [(0.05_f64, 1.0), (0.1, -1.0)] {
            let mut points: Vec<_> = (0..=200)
                .map(|sample_index| {
                    let grid_x = (f64::from(sample_index) * 5.0 * scale).round() * sign;
                    let grid_y = (f64::from(sample_index) * 0.5 * scale).round() * sign;
                    [grid_x + 0.375, grid_y + 0.625]
                })
                .collect();
            let raw = points.clone();
            assert!(reconstruct(&mut points));
            within_cells(&raw, &points);
            for segment in points.windows(2) {
                assert!((segment[1][1] - 0.625 - 0.1 * (segment[1][0] - 0.375)).abs() < 1e-9);
                assert!((segment[1][0] - segment[0][0]) * sign >= 0.0);
            }
        }
    }

    #[test]
    fn sparse_integer_motion_with_a_rounded_release_does_not_saw_back_and_forth() {
        for (span, samples) in [(520., 62), (113., 125)] {
            for swapped in [false, true] {
                let orient = |[x, y]: [f64; 2]| if swapped { [-y, x] } else { [x, -y] };
                let raw: Vec<_> = (0..=samples)
                    .chain([samples])
                    .map(|i| {
                        let x = span * f64::from(i) / f64::from(samples);
                        orient([x.round(), (0.13 * x).round()])
                    })
                    .collect();
                let mut points = raw.clone();
                assert!(reconstruct(&mut points));
                within_cells(&raw, &points);
                for &point in &points[1..points.len() - 2] {
                    let [x, y] = point.map(f64::abs);
                    let (x, y) = if swapped { (y, x) } else { (x, y) };
                    assert!((0.13 * x - y).abs() < 0.1);
                }
                assert_eq!(
                    points[points.len() - 2].map(f64::to_bits),
                    raw.last().unwrap().map(f64::to_bits)
                );
            }
        }
    }

    #[test]
    fn a_curve_is_less_staircased_without_flattening_or_reversing_its_shape() {
        let curve = |horizontal_position: f64| {
            0.003 * horizontal_position * horizontal_position + 0.025 * horizontal_position
        };
        let raw: Vec<_> = (0..=200)
            .map(|sample_index| {
                let sample_position = f64::from(sample_index) / 4.0;
                [sample_position.round(), curve(sample_position).round()]
            })
            .collect();
        let rms_squared = |points: &[[f64; 2]]| {
            points
                .iter()
                .map(|&[sample_x, sample_y]| (sample_y - curve(sample_x)).powi(2))
                .sum::<f64>()
        };
        let mut points = raw.clone();
        assert!(reconstruct(&mut points));
        within_cells(&raw, &points);
        assert!(
            points
                .windows(2)
                .all(|segment| segment[1][0] >= segment[0][0] && segment[1][1] >= segment[0][1])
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
