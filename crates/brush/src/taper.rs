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
struct Motion {
    scale_milli: u16,
    pending_distance: f64,
    pending_ns: u64,
    onset_ms: f64,
    onset_distance: f64,
    exit_speed: f64,
}

impl Motion {
    const ONSET_MS: f64 = 32.;
    const EXIT_MS: f64 = 16.;

    fn new() -> Self {
        Self {
            scale_milli: 1000,
            pending_distance: 0.,
            pending_ns: 0,
            onset_ms: 0.,
            onset_distance: 0.,
            exit_speed: 0.,
        }
    }

    fn observe(&mut self, travel: f64, elapsed_ns: u64, onset_settled: bool) {
        // Coalesced events may share a timestamp. A stationary release must
        // not blunt the last preview just because button-up arrived later.
        self.pending_distance += travel;
        self.pending_ns = self.pending_ns.saturating_add(elapsed_ns);
        if self.pending_ns == 0 || self.pending_distance == 0. {
            return;
        }
        #[allow(clippy::cast_precision_loss)]
        let ms = self.pending_ns as f64 * 1e-6;
        let distance = self.pending_distance * f64::from(self.scale_milli) / 1000.;
        self.pending_ns = 0;
        self.pending_distance = 0.;
        if self.onset_ms == 0. {
            self.exit_speed = distance / ms;
        } else {
            self.exit_speed = (Self::EXIT_MS * self.exit_speed + distance) / (Self::EXIT_MS + ms);
        }
        if !onset_settled && self.onset_ms < Self::ONSET_MS {
            let part = ms.min(Self::ONSET_MS - self.onset_ms);
            self.onset_ms += part;
            self.onset_distance += distance * (part / ms);
        }
    }

    fn strengths(&self) -> (f64, f64) {
        let strength = |pixels_per_ms: f64| {
            let x = ((pixels_per_ms - 0.06) / 0.64).clamp(0., 1.);
            x * x * (3. - 2. * x)
        };
        (
            strength(self.onset_distance / self.onset_ms.max(1e-6)),
            strength(self.exit_speed),
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct Tail {
    motion: Option<Motion>,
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
            motion: taper.by_speed.then(Motion::new),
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

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(super) fn set_scale(&mut self, scale: f64) {
        if let Some(motion) = &mut self.motion
            && scale.is_finite()
            && scale > 0.
        {
            motion.scale_milli = (scale * 1000.).round().clamp(1., f64::from(u16::MAX)) as u16;
        }
    }

    pub(super) fn scale_milli(&self) -> u16 {
        self.motion.as_ref().map_or(0, |motion| motion.scale_milli)
    }

    pub(super) fn observe_segment(&mut self, distance: f64, elapsed_ns: u64) {
        if let Some(motion) = &mut self.motion {
            motion.observe(distance, elapsed_ns, self.previous.is_some());
        }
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
        let (onset, exit) = self.motion.as_ref().map_or((1., 1.), Motion::strengths);
        let ramp = |distance: f64, span: f64, effect: f64| {
            if span * scale > 0. {
                let fraction = (distance / (span * scale)).clamp(0., 1.);
                if effect >= 1. {
                    fraction
                } else {
                    1. - effect * (1. - fraction)
                }
            } else {
                1.
            }
        };
        while let Some((at, mut dab)) = self.pending.pop_front_if(|(at, _)| *at <= through) {
            let fraction = ramp(at, self.start, onset).min(ramp(self.length - at, self.end, exit));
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
