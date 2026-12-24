//! Position-only stabilization in logical screen units. Keep the observed
//! positions, including endpoints, separate from the replaceable path.

use std::collections::VecDeque;

use crate::{Point, StrokePathError, StylusSample};

const NEIGHBORS: usize = 24;
const HORIZON_NS: u64 = 96_000_000;
pub(super) const MAX_PENDING: usize = NEIGHBORS + 2;

#[derive(Clone, Copy, Debug)]
struct Observation {
    input: StylusSample,
    arc: f64,
    reach: f64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct StrokeWindow {
    points: VecDeque<Observation>,
    first_pending: usize,
    mix: f64,
}

impl StrokeWindow {
    pub(super) fn reset(&mut self) {
        self.points.clear();
        self.first_pending = 0;
    }

    pub(super) fn anchor(&mut self, input: StylusSample, strength: u8) {
        self.reset();
        let weight = f64::from(strength.saturating_sub(1)) / 99.0;
        self.mix = weight * (2.0 - weight);
        self.points.push_back(Observation {
            input,
            arc: 0.0,
            reach: 0.0,
        });
        self.first_pending = 1;
    }

    pub(super) fn push(&mut self, input: StylusSample, scale: f64) -> Result<(), StrokePathError> {
        let previous = self
            .points
            .back()
            .ok_or(StrokePathError::InvalidContinuity)?;
        let p = input.position_document;
        let q = previous.input.position_document;
        let arc = previous.arc + (p.x - q.x).hypot(p.y - q.y) * scale;
        if !arc.is_finite() {
            return Err(StrokePathError::NonFinitePosition);
        }
        let baseline = self
            .points
            .iter()
            .rev()
            .take(NEIGHBORS)
            .take_while(|s| input.timestamp_ns - s.input.timestamp_ns <= 32_000_000)
            .last()
            .unwrap_or(previous);
        let dt = input.timestamp_ns - baseline.input.timestamp_ns;
        let ms = f64::from(u32::try_from(dt).unwrap_or(u32::MAX)) * 1e-6;
        let speed = if ms > 0.0 {
            (arc - baseline.arc) / ms
        } else {
            0.0
        };
        let reach = (1.0 + 11.0 * self.mix) / (1.0 + 1.4 * speed);
        self.points.push_back(Observation { input, arc, reach });
        Ok(())
    }

    pub(super) fn pending(&self) -> usize {
        self.points.len() - self.first_pending
    }

    // A settled cubic also needs its outgoing tangent to be final.
    pub(super) fn ready(&self) -> usize {
        let Some(newest) = self.points.back() else {
            return 0;
        };
        (self.first_pending..self.points.len())
            .take_while(|&i| {
                let point = self.points[i];
                newest.arc - point.arc >= point.reach
                    || newest.input.timestamp_ns - point.input.timestamp_ns > HORIZON_NS
                    || self.points.len() - i > NEIGHBORS
            })
            .count()
            .saturating_sub(1)
    }

    pub(super) fn advance(&mut self, count: usize) {
        self.first_pending += count;
        let removed = self.first_pending.saturating_sub(NEIGHBORS);
        self.points.drain(..removed);
        self.first_pending -= removed;
    }

    pub(super) fn corrected(&self, offset: usize) -> Option<StylusSample> {
        let i = self.first_pending + offset;
        let center = *self.points.get(i)?;
        let mut sample = center.input;
        if i == 0 || i + 1 == self.points.len() {
            return Some(sample);
        }
        let left = self.limit(i, false);
        let right = self.limit(i, true);
        let radius = center
            .reach
            .min(center.arc - self.points[left].arc)
            .min(self.points[right].arc - center.arc);
        if radius <= f64::EPSILON {
            return Some(sample);
        }
        let (a, before) = self.half_mean(i, left, radius);
        let (b, after) = self.half_mean(i, right, radius);
        let dot = -(before.x * after.x + before.y * after.y);
        let norm = before.x.hypot(before.y) * after.x.hypot(after.y);
        let corner_weight = if norm > f64::EPSILON && radius >= 1.5 {
            ((dot / norm - 0.3) / 0.5).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let weight = self.mix * corner_weight * 0.5;
        sample.position_document.x += (a.x + b.x) * weight;
        sample.position_document.y += (a.y + b.y) * weight;
        Some(sample)
    }

    fn limit(&self, i: usize, ahead: bool) -> usize {
        let center = &self.points[i];
        let mut edge = i;
        for _ in 0..NEIGHBORS {
            let next = if ahead {
                edge + 1
            } else {
                edge.saturating_sub(1)
            };
            let Some(point) = self.points.get(next) else {
                break;
            };
            if edge == next
                || center.input.timestamp_ns.abs_diff(point.input.timestamp_ns) > HORIZON_NS
            {
                break;
            }
            edge = next;
            if (center.arc - point.arc).abs() >= center.reach {
                break;
            }
        }
        edge
    }

    // Integrate over equal arc lengths on either side. A burst of coalesced
    // reports must not outweigh a longer, sparsely sampled portion of the line.
    fn half_mean(&self, i: usize, stop: usize, radius: f64) -> (Point, Point) {
        let center = self.points[i];
        let origin = center.input.position_document;
        let mut mean = Point::default();
        let mut prev = Point::default();
        let mut length = 0.0;
        let mut j = i;
        while j != stop && length < radius {
            j = if j < stop { j + 1 } else { j - 1 };
            let next = self.points[j];
            let distance = (next.arc - center.arc).abs();
            if distance <= length {
                continue;
            }
            let segment = distance.min(radius) - length;
            let t = segment / (distance - length);
            let end = Point {
                x: prev.x + (next.input.position_document.x - origin.x - prev.x) * t,
                y: prev.y + (next.input.position_document.y - origin.y - prev.y) * t,
            };
            let share = 0.5 * segment / radius;
            mean.x += (prev.x + end.x) * share;
            mean.y += (prev.y + end.y) * share;
            length += segment;
            prev = end;
        }
        (mean, prev)
    }
}
