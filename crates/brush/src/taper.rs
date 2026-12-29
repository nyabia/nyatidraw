use super::{BrushDab, BrushPreset};
use nyatidraw_api::{TaperLength, TipShape};
use std::collections::VecDeque;

fn span(length: TaperLength, diameter: f64) -> f64 {
    diameter
        * match length {
            TaperLength::Off => 0.,
            TaperLength::Short => 1.,
            TaperLength::Medium => 2.,
            TaperLength::Long => 3.5,
        }
}

#[derive(Clone, Debug)]
pub(super) struct Tail {
    diameter: f64,
    start: f64,
    end: f64,
    length: f64,
    pending: VecDeque<(f64, BrushDab)>,
    continuous: bool,
    previous: Option<(BrushDab, bool)>,
    pub(super) extra: u64,
}

impl Tail {
    pub(super) fn new(preset: &BrushPreset) -> Option<Box<Self>> {
        let material = preset.material;
        let taper = material.taper;
        if !taper.active() {
            return None;
        }
        let diameter = f64::from(preset.size_px);
        Some(Box::new(Self {
            diameter,
            start: span(taper.start, diameter),
            end: span(taper.end, diameter),
            length: 0.,
            pending: VecDeque::new(),
            continuous: preset.spacing_ratio <= 0.25
                && material.scatter == 0
                && matches!(
                    material.shape,
                    TipShape::Round | TipShape::Flat | TipShape::Bristle | TipShape::Chalk
                ),
            previous: None,
            extra: 0,
        }))
    }

    pub(super) fn pending(&self) -> usize {
        self.pending.len()
    }

    pub(super) fn push(&mut self, travel: f64, dab: BrushDab, out: &mut Vec<BrushDab>) -> bool {
        if self.pending.len() >= 65_536 {
            return false;
        }
        self.length += travel;
        self.pending.push_back((self.length, dab));
        // Short marks share the available length between both ends. Only emit
        // permanently when extending the stroke can no longer change a radius.
        if self.length >= ((self.start + self.end) / 0.9).max(2. + self.diameter) {
            self.release(self.length - self.end, out);
        }
        true
    }

    pub(super) fn finish(&mut self, out: &mut Vec<BrushDab>) {
        self.release(self.length, out);
    }

    fn release(&mut self, through: f64, out: &mut Vec<BrushDab>) {
        let scale = (0.9 * self.length / (self.start + self.end)).min(1.);
        let strength = ((self.length - 2.) / self.diameter).clamp(0., 1.);
        let ramp = |distance: f64, span: f64| {
            if span * scale > 0. {
                (distance / (span * scale)).clamp(0., 1.)
            } else {
                1.
            }
        };
        while let Some((at, mut dab)) = self.pending.pop_front_if(|(at, _)| *at <= through) {
            let fraction = ramp(at, self.start).min(ramp(self.length - at, self.end));
            #[allow(clippy::cast_possible_truncation)]
            let cap = (0.5 * self.diameter * (1. - strength * (1. - fraction))) as f32;
            let before = dab.radius_px;
            dab.radius_px = before.min(cap.max(0.25));
            let narrowed = dab.radius_px < before;
            if self.continuous
                && let Some((last, changed)) = self.previous
                && (changed || narrowed)
            {
                let n = out.len();
                join_tip(last, dab, 6, out);
                self.extra += (out.len() - n) as u64;
            }
            out.push(dab);
            self.previous = Some((dab, narrowed));
        }
    }
}

// The original spacing can be wider than the narrowed tip. Join continuous
// strokes locally without changing the random sequence of the original dabs.
fn join_tip(a: BrushDab, b: BrushDab, depth: u8, out: &mut Vec<BrushDab>) {
    let spacing = f64::from((a.radius_px + b.radius_px).max(1.)) * 0.42;
    if depth == 0 || (b.center.x - a.center.x).hypot(b.center.y - a.center.y) <= spacing {
        return;
    }
    let mut mid = a;
    mid.center.x = a.center.x.midpoint(b.center.x);
    mid.center.y = a.center.y.midpoint(b.center.y);
    mid.radius_px = a.radius_px.midpoint(b.radius_px);
    mid.opacity = a.opacity.midpoint(b.opacity);
    join_tip(a, mid, depth - 1, out);
    out.push(mid);
    join_tip(mid, b, depth - 1, out);
}
