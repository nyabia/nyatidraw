use nyatidraw_input::Point;
use std::collections::VecDeque;

const RADIUS_PX: f64 = 8.0;
const MAX_NEIGHBORS: usize = 12;
const MAX_LOOKAHEAD_MS: u32 = 8;

#[derive(Clone, Copy)]
struct Knot {
    point: Point,
    time: u32,
    arc: f64,
}

/// The window is in physical cursor pixels, not device counts, time or document pixels.
/// Keep the first move immediate and never wait for more input on button release.
pub(super) struct RawInkPath {
    knots: VecDeque<Knot>,
    next: usize,
    first_move: bool,
}

impl RawInkPath {
    pub(super) fn new(point: Point, time: u32) -> Self {
        let mut knots = VecDeque::with_capacity(2 * MAX_NEIGHBORS + 2);
        knots.push_back(Knot {
            point,
            time,
            arc: 0.0,
        });
        Self {
            knots,
            next: 1,
            first_move: true,
        }
    }

    pub(super) fn append(&mut self, point: Point, time: u32) {
        let last = self.knots.back().expect("path starts at Down");
        let arc = last.arc + (point.x - last.point.x).hypot(point.y - last.point.y);
        self.knots.push_back(Knot { point, time, arc });
    }

    pub(super) fn pop_ready(&mut self, now: u32, finishing: bool) -> Option<(Point, u32)> {
        let center = *self.knots.get(self.next)?;
        let last = *self.knots.back()?;
        let ahead = self.knots.len() - self.next - 1;
        if finishing && ahead == 0 {
            return None; // The caller owns the exact Up.
        }
        if !finishing
            && !self.first_move
            && ahead < MAX_NEIGHBORS
            && last.arc - center.arc < RADIUS_PX
            && now.wrapping_sub(center.time) < MAX_LOOKAHEAD_MS
        {
            return None;
        }
        let radius = RADIUS_PX
            .min(last.arc - center.arc)
            .min(center.arc - self.knots[0].arc);
        let point = if radius > 1e-6 {
            self.fit(center, radius)
        } else {
            center.point
        };
        self.first_move = false;
        self.next += 1;
        while self.next > 1
            && (self.next > MAX_NEIGHBORS || center.arc - self.knots[1].arc > RADIUS_PX)
        {
            self.knots.pop_front();
            self.next -= 1;
        }
        Some((point, center.time))
    }

    fn fit(&self, center: Knot, radius: f64) -> Point {
        let p = center.point;
        let mut edge = 1;
        let mut offset = Point::default();
        let mut weight_sum = 0.0;
        let mut first = p;
        let mut last = p;
        // Equal arc-length taps keep high polling rates and duplicate reports
        // from weighting one cursor location more heavily than its neighbors.
        for tap in -7..=7 {
            let t = f64::from(tap) / 7.0;
            let at = center.arc + radius * t;
            while edge + 1 < self.knots.len() && self.knots[edge].arc < at {
                edge += 1;
            }
            let left = self.knots[edge - 1];
            let right = self.knots[edge];
            let fraction = if right.arc > left.arc {
                ((at - left.arc) / (right.arc - left.arc)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let q = Point {
                x: (right.point.x - left.point.x).mul_add(fraction, left.point.x),
                y: (right.point.y - left.point.y).mul_add(fraction, left.point.y),
            };
            if tap == -7 {
                first = q;
            }
            if tap == 7 {
                last = q;
            }
            let weight = 1.0 - 0.8 * t * t;
            offset.x += (q.x - p.x) * weight;
            offset.y += (q.y - p.y) * weight;
            weight_sum += weight;
        }
        let (ax, ay) = (p.x - first.x, p.y - first.y);
        let (bx, by) = (last.x - p.x, last.y - p.y);
        if ax * bx + ay * by <= 0.5 * ax.hypot(ay) * bx.hypot(by) {
            return p;
        }
        let (dx, dy) = (last.x - first.x, last.y - first.y);
        let len = dx.hypot(dy);
        let (nx, ny) = (-dy / len, dx / len);
        let normal = ((offset.x * nx + offset.y * ny) / weight_sum).clamp(-1.0, 1.0);
        Point {
            x: nx.mul_add(normal, p.x),
            y: ny.mul_add(normal, p.y),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_reversal_and_stationary_tail_survive_slow_or_batched_reports() {
        for interval in [0_u32, 1, 10] {
            let mut path = RawInkPath::new(Point::default(), u32::MAX - 2);
            let mut out = Vec::new();
            let mut time = u32::MAX - 2;
            let mut feed = |x: f64, y: f64| {
                time = time.wrapping_add(interval);
                path.append(Point { x, y }, time);
                while let Some((point, _)) = path.pop_ready(time, false) {
                    out.push(point);
                }
            };
            for x in 1..=20 {
                feed(f64::from(x), 0.0);
            }
            for y in 1..=20 {
                feed(20.0, f64::from(y));
            }
            for y in (4..20).rev() {
                feed(20.0, f64::from(y));
            }
            for _ in 0..40 {
                feed(20.0, 4.0);
            }
            while let Some((point, _)) = path.pop_ready(time.wrapping_add(50), false) {
                out.push(point);
            }
            assert_eq!(out.len(), 96);
            assert_eq!(out[19], Point { x: 20.0, y: 0.0 });
            assert_eq!(out[39], Point { x: 20.0, y: 20.0 });
            assert_eq!(out.last(), Some(&Point { x: 20.0, y: 4.0 }));
        }
    }
}
