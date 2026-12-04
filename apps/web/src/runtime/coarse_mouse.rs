//! Optional correction for a measured lattice, not a guess at sensor precision.

const FULL_STRENGTH_ZOOM: f64 = 0.125;
const MAX_STEP: f64 = 2.0;
const MIN_RUN: f64 = 3.0;

#[derive(Clone, Copy)]
struct RowChange {
    along: f64,
    direction: f64,
    credible: bool,
    spacing: Option<f64>,
}

#[derive(Clone, Copy)]
struct Trend {
    axis: usize,
    direction: f64,
    change: Option<RowChange>,
}

pub(super) struct CoarseMouse {
    previous: [f64; 2],
    time_ms: f64,
    revision: u64,
    strength: f64,
    trend: Option<Trend>,
}

impl CoarseMouse {
    pub(super) fn begin(
        position: [f64; 2],
        time_ms: f64,
        revision: u64,
        strength: u8,
        zoom: f64,
    ) -> Option<Self> {
        (strength > 0 && zoom < 1.0).then(|| Self {
            previous: position,
            time_ms,
            revision,
            strength: f64::from(strength)
                * 0.01
                * ((1.0 - zoom) / (1.0 - FULL_STRENGTH_ZOOM)).min(1.0),
            trend: None,
        })
    }

    pub(super) fn move_sample(
        state: &mut Option<Self>,
        mut position: [f64; 2],
        time_ms: f64,
        revision: u64,
        is_coarse: bool,
    ) -> [f64; 2] {
        let Some(stroke) = state else {
            return position;
        };
        if !is_coarse || revision != stroke.revision {
            *state = None;
            return position;
        }
        let [x, y] = std::mem::replace(&mut stroke.previous, position);
        let elapsed = time_ms - std::mem::replace(&mut stroke.time_ms, time_ms);
        if !(elapsed > 0.0 && elapsed <= 250.0) {
            stroke.trend = None;
            return position;
        }
        let delta = [position[0] - x, position[1] - y];
        if stroke.trend.is_none() {
            let axis = usize::from(delta[1].abs() > delta[0].abs());
            if delta[axis].abs() <= delta[1 - axis].abs() {
                return position;
            }
            stroke.trend = Some(Trend {
                axis,
                direction: delta[axis].signum(),
                change: None,
            });
        }
        let Some(trend) = &mut stroke.trend else {
            return position;
        };
        let minor = 1 - trend.axis;
        let along = position[trend.axis] * trend.direction;
        let step = delta[trend.axis] * trend.direction;
        let rise = delta[minor];
        // A small epsilon only tolerates subtraction of the canvas's fractional origin.
        if !(0.0..=MAX_STEP + 1e-6).contains(&step) || rise.abs() > 1.0 + 1e-6 {
            stroke.trend = None;
            return position;
        }
        if rise != 0.0 {
            let crossing = along - step * 0.5;
            let direction = rise.signum();
            if step == 0.0 && trend.change.is_some_and(|last| crossing == last.along) {
                stroke.trend = None;
                return position;
            }
            let spacing = trend.change.and_then(|previous| {
                let distance = crossing - previous.along;
                (previous.direction == direction && distance >= MIN_RUN).then_some(distance)
            });
            let credible = spacing.is_some_and(|distance| {
                trend
                    .change
                    .and_then(|previous| previous.spacing)
                    .is_none_or(|last| distance.min(last) * 2.0 >= distance.max(last))
            });
            trend.change = Some(RowChange {
                along: crossing,
                direction,
                spacing,
                credible,
            });
        }
        if let Some(change) = trend.change
            && let Some(spacing) = change.spacing
            && change.credible
        {
            let phase = (along - change.along) / spacing;
            // Blend only across the minor axis. Trust the last observed crossing
            // more than a predicted one; fade before an overdue tick causes a hook.
            let confidence = (2.0 - 1.5 * phase).clamp(0.0, 1.0);
            position[minor] +=
                change.direction * (phase - 0.5).clamp(-0.5, 0.15) * confidence * stroke.strength;
        }
        position
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refine(points: &[[f64; 2]], strength: u8) -> Vec<[f64; 2]> {
        let mut state = CoarseMouse::begin(points[0], 0.0, 1, strength, 0.125);
        let mut output = vec![points[0]];
        for (sample, &point) in points.iter().enumerate().take(points.len() - 1).skip(1) {
            output.push(CoarseMouse::move_sample(
                &mut state,
                point,
                f64::from(u32::try_from(sample).unwrap()) * 24.0,
                1,
                true,
            ));
        }
        output.push(*points.last().unwrap());
        output
    }

    #[test]
    fn slow_shallow_curve_improves_over_integer_rows() {
        let ideal: Vec<_> = (0..=120)
            .map(|x| {
                let t = f64::from(x) / 120.0;
                [
                    f64::from(x),
                    10.0 * t + 1.75 * (t * std::f64::consts::PI).sin(),
                ]
            })
            .collect();
        let raw: Vec<_> = ideal.iter().map(|&[x, y]| [x, y.round()]).collect();
        let mse = |samples: &[[f64; 2]]| {
            samples
                .iter()
                .zip(&ideal)
                .map(|(sample, goal)| (sample[1] - goal[1]).powi(2))
                .sum::<f64>()
        };
        let half = refine(&raw, 50);
        let full = refine(&raw, 100);
        assert!(mse(&half) < mse(&raw) * 0.8);
        assert!(mse(&full) < mse(&half));
        assert_eq!((full[0], full[120]), (raw[0], raw[120]));
        assert!(full.iter().zip(&raw).all(|(after, before)| {
            after[0] == before[0] && (after[1] - before[1]).abs() <= 0.5
        }));
    }

    #[test]
    fn cardinal_corner_and_fractional_input_are_not_adjusted() {
        let corner: Vec<_> = (0_i32..=80)
            .map(|i| [f64::from(i.min(40)), f64::from((i - 40).max(0))])
            .collect();
        assert_eq!(refine(&corner, 100), corner);
        let mut state = CoarseMouse::begin([0.0, 0.0], 0.0, 1, 100, 0.125);
        let fractional = [1.0, 0.125];
        assert_eq!(
            CoarseMouse::move_sample(&mut state, fractional, 12.0, 1, false),
            fractional
        );
        for x in 2..=40 {
            let point = [f64::from(x), f64::from(x / 8)];
            assert_eq!(
                CoarseMouse::move_sample(&mut state, point, f64::from(x) * 12.0, 1, true),
                point
            );
        }
    }
}
