use crate::smoothing::{MAX_PENDING, StrokeWindow};
use crate::{Point, PointerPhase, StylusSample};

const MAX_SEGMENT_SAMPLES: u32 = 64;
const MAX_BATCH_SAMPLES: usize = MAX_PENDING * MAX_SEGMENT_SAMPLES as usize;
const FLATNESS_PX: f64 = 0.05;
const INLINE: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StrokePathError {
    NonFinitePosition,
    InvalidContinuity,
    SampleBudgetExceeded,
    InvalidScale,
}

#[derive(Clone, Debug, Default)]
pub struct StrokeSampleBatch {
    inline: Option<[StylusSample; INLINE]>,
    expanded: Vec<StylusSample>,
    len: usize,
}

impl StrokeSampleBatch {
    fn push(&mut self, sample: StylusSample) {
        if self.len < INLINE {
            self.inline.get_or_insert([sample; INLINE])[self.len] = sample;
        } else {
            if self.len == INLINE {
                self.expanded.reserve(INLINE * 2);
                self.expanded
                    .extend_from_slice(self.inline.as_ref().expect("full inline batch"));
            }
            self.expanded.push(sample);
        }
        self.len += 1;
    }

    #[must_use]
    pub fn as_slice(&self) -> &[StylusSample] {
        if self.len > INLINE {
            &self.expanded
        } else {
            self.inline
                .as_ref()
                .map_or(&[], |samples| &samples[..self.len])
        }
    }
}

/// A fixed prefix and a bounded, revisable tip. Replay uses the emitted prefix only.
#[derive(Clone, Debug)]
pub struct StrokePath {
    strength: u8,
    window: StrokeWindow,
    curve: Curve,
    last_input: Option<StylusSample>,
}

#[derive(Clone, Copy, Debug)]
struct Curve {
    previous: Option<Point>,
    anchor: Option<StylusSample>,
    sequence: u64,
    scale: f64,
}

impl StrokePath {
    #[must_use]
    pub fn new(strength: u8) -> Self {
        Self::with_scale(strength, 1.0)
    }

    /// Captures document-to-logical-screen scale at Begin, without platform types.
    #[must_use]
    pub fn with_scale(strength: u8, scale: f64) -> Self {
        Self {
            strength: strength.min(100),
            window: StrokeWindow::default(),
            curve: Curve {
                previous: None,
                anchor: None,
                sequence: 0,
                scale,
            },
            last_input: None,
        }
    }

    #[must_use]
    pub const fn last_input(&self) -> Option<StylusSample> {
        self.last_input
    }

    #[must_use]
    pub fn has_preview(&self) -> bool {
        self.window.pending() != 0
    }

    /// Returns the tip relative to the last settled sample without consuming it.
    ///
    /// # Errors
    /// Rejects a curve that could not safely be recorded on release.
    pub fn preview(&self) -> Result<StrokeSampleBatch, StrokePathError> {
        let mut batch = StrokeSampleBatch::default();
        let mut cursor = self.curve;
        cursor.emit(&self.window, self.window.pending(), &mut batch)?;
        Ok(batch)
    }

    /// Returns newly settled samples. End flushes the complete tip exactly once.
    ///
    /// # Errors
    /// Broken continuity, invalid geometry or a sample budget failure cancels the path.
    pub fn process(&mut self, sample: StylusSample) -> Result<StrokeSampleBatch, StrokePathError> {
        let result = self.process_inner(sample);
        if result.is_err() {
            self.clear();
        }
        result
    }

    fn process_inner(
        &mut self,
        sample: StylusSample,
    ) -> Result<StrokeSampleBatch, StrokePathError> {
        let mut output = StrokeSampleBatch::default();
        if self.strength == 0 || sample.phase == PointerPhase::Cancel {
            self.clear();
            self.last_input = (!matches!(sample.phase, PointerPhase::End | PointerPhase::Cancel))
                .then_some(sample);
            output.push(sample);
            return Ok(output);
        }
        if !finite(sample.position_document) {
            return Err(StrokePathError::NonFinitePosition);
        }
        if !self.curve.scale.is_finite() || !(0.01..=100.0).contains(&self.curve.scale) {
            return Err(StrokePathError::InvalidScale);
        }
        if sample.phase == PointerPhase::Begin {
            self.clear();
            self.curve.sequence = sample.sequence;
            self.curve.anchor = Some(sample);
            if self.strength > 1 {
                self.window.anchor(sample, self.strength);
            }
            self.last_input = Some(sample);
            output.push(sample);
            return Ok(output);
        }
        let last = self.last_input.ok_or(StrokePathError::InvalidContinuity)?;
        if sample.sequence <= last.sequence
            || sample.timestamp_ns < last.timestamp_ns
            || sample.device_id != last.device_id
        {
            return Err(StrokePathError::InvalidContinuity);
        }
        let separate = sample.viewport_revision != last.viewport_revision
            || sample.timestamp_ns - last.timestamp_ns > 250_000_000
            || sample.buttons != last.buttons
            || sample.eraser != last.eraser;
        let stopped = sample.position_document == last.position_document;
        self.last_input = Some(sample);
        if self.strength > 1
            && sample.phase == PointerPhase::Move
            && !separate
            && sample
                == (StylusSample {
                    sequence: sample.sequence,
                    timestamp_ns: sample.timestamp_ns,
                    phase: sample.phase,
                    ..last
                })
        {
            return Ok(output);
        }
        if self.strength == 1 || separate || stopped {
            self.curve
                .emit(&self.window, self.window.pending(), &mut output)?;
            if separate {
                self.curve.previous = None;
            }
            self.curve.emit_segment(sample, None, &mut output)?;
            if self.strength > 1 {
                self.window.anchor(sample, self.strength);
            }
        } else {
            self.window.push(sample, self.curve.scale)?;
            let settled = if sample.phase == PointerPhase::End {
                self.window.pending()
            } else {
                self.window.ready()
            };
            self.curve.emit(&self.window, settled, &mut output)?;
            self.window.advance(settled);
        }
        if sample.phase == PointerPhase::End {
            self.clear();
        }
        Ok(output)
    }

    fn clear(&mut self) {
        self.window.reset();
        self.curve.previous = None;
        self.curve.anchor = None;
        self.last_input = None;
    }
}

impl Curve {
    fn emit(
        &mut self,
        window: &StrokeWindow,
        count: usize,
        output: &mut StrokeSampleBatch,
    ) -> Result<(), StrokePathError> {
        if count == 0 {
            return Ok(());
        }
        let mut endpoint = window.corrected(0);
        for offset in 1..=count {
            let next = window.corrected(offset);
            self.emit_segment(
                endpoint.ok_or(StrokePathError::InvalidContinuity)?,
                next,
                output,
            )?;
            endpoint = next;
        }
        Ok(())
    }

    fn emit_segment(
        &mut self,
        endpoint: StylusSample,
        following: Option<StylusSample>,
        output: &mut StrokeSampleBatch,
    ) -> Result<(), StrokePathError> {
        let start = self.anchor.ok_or(StrokePathError::InvalidContinuity)?;
        let points = controls(
            self.previous,
            start.position_document,
            endpoint.position_document,
            following.map(|s| s.position_document),
        )?;
        let divisions = subdivisions(points, self.scale)?;
        if output.len + divisions > MAX_BATCH_SAMPLES {
            return Err(StrokePathError::SampleBudgetExceeded);
        }
        for step in 1..=divisions {
            let sequence = self
                .sequence
                .checked_add(1)
                .ok_or(StrokePathError::SampleBudgetExceeded)?;
            let mut evaluated = if step == divisions {
                endpoint
            } else {
                interpolate(start, endpoint, points, step, divisions)
            };
            if !finite(evaluated.position_document) {
                return Err(StrokePathError::NonFinitePosition);
            }
            evaluated.sequence = sequence;
            self.sequence = sequence;
            output.push(evaluated);
        }
        self.previous = Some(start.position_document);
        self.anchor = Some(endpoint);
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Vector {
    x: f64,
    y: f64,
}

impl Vector {
    fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    fn scaled(self, scale: f64) -> Self {
        Self {
            x: self.x * scale,
            y: self.y * scale,
        }
    }
}

fn vector(start: Point, end: Point) -> Result<Vector, StrokePathError> {
    let value = Vector {
        x: end.x - start.x,
        y: end.y - start.y,
    };
    if !value.length().is_finite() {
        return Err(StrokePathError::NonFinitePosition);
    }
    Ok(value)
}

fn finite(point: Point) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

fn mix(left: Point, right: Point, t: f64) -> Point {
    Point {
        x: left.x * (1.0 - t) + right.x * t,
        y: left.y * (1.0 - t) + right.y * t,
    }
}

fn corner(incoming: Vector, outgoing: Vector) -> bool {
    let left = incoming.length();
    let right = outgoing.length();
    if left <= f64::EPSILON || right <= f64::EPSILON {
        return true;
    }
    let cosine =
        (incoming.x / left) * (outgoing.x / right) + (incoming.y / left) * (outgoing.y / right);
    cosine <= 0.5
}

fn tangent(incoming: Vector, outgoing: Vector, length: f64) -> Vector {
    let left = incoming.scaled(1.0 / incoming.length());
    let right = outgoing.scaled(1.0 / outgoing.length());
    let sum = Vector {
        x: left.x + right.x,
        y: left.y + right.y,
    };
    sum.scaled(length / sum.length())
}

fn controls(
    previous: Option<Point>,
    start: Point,
    end: Point,
    following: Option<Point>,
) -> Result<[Point; 4], StrokePathError> {
    let chord = vector(start, end)?;
    let before = previous.map(|point| vector(point, start)).transpose()?;
    let after = following.map(|point| vector(end, point)).transpose()?;
    let linear = chord.length() <= f64::EPSILON
        || before.is_some_and(|before| corner(before, chord))
        || after.is_some_and(|after| corner(chord, after));
    if linear {
        return Ok([
            start,
            mix(start, end, 1.0 / 3.0),
            mix(start, end, 2.0 / 3.0),
            end,
        ]);
    }
    let handle = chord.length() / 3.0;
    let left = before.map_or(chord.scaled(1.0 / 3.0), |before| {
        tangent(before, chord, handle.min(before.length() / 3.0))
    });
    let right = after.map_or(chord.scaled(1.0 / 3.0), |after| {
        tangent(chord, after, handle.min(after.length() / 3.0))
    });
    let points = [
        start,
        Point {
            x: start.x + left.x,
            y: start.y + left.y,
        },
        Point {
            x: end.x - right.x,
            y: end.y - right.y,
        },
        end,
    ];
    if points.iter().all(|point| finite(*point)) {
        Ok(points)
    } else {
        Err(StrokePathError::NonFinitePosition)
    }
}

fn subdivisions(points: [Point; 4], scale: f64) -> Result<usize, StrokePathError> {
    let differences = [
        vector(points[0], points[1])?,
        vector(points[1], points[2])?,
        vector(points[2], points[3])?,
    ];
    let curvature = differences.windows(2).fold(0.0_f64, |largest, pair| {
        largest.max((pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y))
    });
    if curvature * scale * 0.75 > FLATNESS_PX {
        // The handles project inside the chord. Uneven sample spacing can
        // change speed along a straight line without bending the path.
        let chord = vector(points[0], points[3])?;
        let tolerance = FLATNESS_PX * chord.length();
        let inside = |v: Vector| (v.x * chord.y - v.y * chord.x).abs() * scale <= tolerance;
        if tolerance > 0.0 && inside(differences[0]) && inside(differences[2]) {
            return Ok(1);
        }
    }
    let mut divisions = 1_u32;
    // |B''| <= 6 * curvature; linear subdivision error <= |B''| / (8 * divisions^2).
    while curvature * scale * 0.75 / f64::from(divisions * divisions) > FLATNESS_PX {
        if divisions >= MAX_SEGMENT_SAMPLES {
            return Err(StrokePathError::SampleBudgetExceeded);
        }
        divisions *= 2;
    }
    Ok(divisions as usize)
}

fn interpolate(
    start: StylusSample,
    end: StylusSample,
    points: [Point; 4],
    step: usize,
    divisions: usize,
) -> StylusSample {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let (t, axis_t) = (
        step as f64 / divisions as f64,
        step as f32 / divisions as f32,
    );
    let first = mix(points[0], points[1], t);
    let second = mix(points[1], points[2], t);
    let third = mix(points[2], points[3], t);
    let timestamp_delta = end.timestamp_ns - start.timestamp_ns;
    let timestamp = u128::from(start.timestamp_ns)
        + u128::from(timestamp_delta) * step as u128 / divisions as u128;
    StylusSample {
        phase: PointerPhase::Move,
        position_document: mix(mix(first, second, t), mix(second, third, t), t),
        pressure: start.pressure * (1.0 - axis_t) + end.pressure * axis_t,
        timestamp_ns: u64::try_from(timestamp).expect("interpolation is bounded by its endpoints"),
        ..end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PenButtons;

    fn sample(sequence: u64, phase: PointerPhase, x: f64, y: f64) -> StylusSample {
        StylusSample {
            sequence,
            timestamp_ns: sequence * 4_000_000,
            device_id: 7,
            phase,
            position_document: Point { x, y },
            pressure: 0.5,
            tilt: Some([0.2, -0.1]),
            twist_radians: Some(0.7),
            tangential_pressure: Some(-0.3),
            buttons: PenButtons(1),
            eraser: false,
            viewport_revision: 3,
        }
    }

    #[test]
    fn disabled_path_preserves_recorded_input_bits_and_all_transitions() {
        let mut path = StrokePath::with_scale(0, f64::NAN);
        for phase in [
            PointerPhase::Begin,
            PointerPhase::Move,
            PointerPhase::End,
            PointerPhase::Cancel,
        ] {
            for x in [-0.0, 0.7, f64::INFINITY, f64::NAN] {
                let input = sample(17, phase, x, 0.0);
                let output = path.process(input).unwrap();
                assert_eq!(output.as_slice().len(), 1);
                let output = output.as_slice()[0];
                assert_eq!(output.position_document.x.to_bits(), x.to_bits());
                assert_eq!(
                    StylusSample {
                        position_document: Point::default(),
                        ..output
                    },
                    StylusSample {
                        position_document: Point::default(),
                        ..input
                    }
                );
            }
        }
    }

    #[test]
    fn light_curves_reach_every_fractional_input_immediately_without_rounding_a_corner() {
        for zoom in [0.16, 1.0, 2.12] {
            let mut path = StrokePath::with_scale(1, zoom);
            let mut curved = false;
            for (i, (phase, x, y)) in [
                (PointerPhase::Begin, -0.25, 0.125),
                (PointerPhase::Move, 0.25, 0.125),
                (PointerPhase::Move, 12.5, 0.125),
                (PointerPhase::Move, 24.75, 4.625),
                (PointerPhase::Move, 24.75, 20.25),
                (PointerPhase::End, 24.75, 20.25),
            ]
            .into_iter()
            .enumerate()
            {
                let input = sample(i as u64 + 1, phase, x / zoom, y / zoom);
                let batch = path.process(input).unwrap();
                let points = batch.as_slice();
                let tip = *points
                    .last()
                    .expect("the displayed endpoint must never wait");
                assert_eq!(
                    StylusSample {
                        sequence: input.sequence,
                        ..tip
                    },
                    input
                );
                if i == 3 {
                    curved = points.len() > 1;
                }
                if i != 3 {
                    assert_eq!(
                        points.len(),
                        1,
                        "straight segments, corners and taps stay exact"
                    );
                }
            }
            assert!(
                curved,
                "sparse samples on a gentle turn must produce a curve"
            );
        }
    }

    #[test]
    fn an_input_gap_on_a_straight_line_cannot_exhaust_the_curve_budget_and_drop_the_stroke() {
        for zoom in [0.16, 1.0, 2.12] {
            let mut path = StrokePath::with_scale(1, zoom);
            for (i, (phase, x)) in [
                (PointerPhase::Begin, 0.0),
                (PointerPhase::Move, 0.25),
                (PointerPhase::Move, 1024.75),
                (PointerPhase::End, 1025.25),
            ]
            .into_iter()
            .enumerate()
            {
                let input = sample(i as u64 + 1, phase, x / zoom, 0.125 * x / zoom);
                assert_eq!(path.process(input).unwrap().as_slice(), &[input]);
            }
        }
    }

    #[test]
    fn short_strokes_stationary_pressure_and_endpoints_survive_curve_expansion() {
        for scale in [0.25, 0.5, 1.0, 2.0] {
            for strength in [1, 50, 100] {
                let inputs = [
                    sample(10, PointerPhase::Begin, 0.0, 0.0),
                    sample(11, PointerPhase::Move, 1.0 / scale, 0.5 / scale),
                    StylusSample {
                        pressure: 0.9,
                        ..sample(12, PointerPhase::Move, 1.0 / scale, 0.5 / scale)
                    },
                    sample(13, PointerPhase::Move, 2.0 / scale, 0.0),
                    sample(14, PointerPhase::End, 2.3 / scale, -0.3 / scale),
                ];
                let mut path = StrokePath::with_scale(strength, scale);
                let mut evaluated = Vec::new();
                for input in inputs {
                    let batch = path.process(input).unwrap();
                    assert!(batch.as_slice().len() <= MAX_BATCH_SAMPLES);
                    if input.sequence == 12 {
                        assert_eq!(
                            batch.as_slice().last().unwrap().pressure.to_bits(),
                            0.9_f32.to_bits(),
                            "stationary pressure must not wait for another movement"
                        );
                    }
                    evaluated.extend_from_slice(batch.as_slice());
                }
                assert_eq!(evaluated.first(), inputs.first());
                let last = evaluated.last().unwrap();
                assert_eq!(last.position_document, inputs[4].position_document);
                assert_eq!(last.phase, PointerPhase::End);
                assert!(
                    evaluated[1..evaluated.len() - 1]
                        .iter()
                        .all(|s| s.phase == PointerPhase::Move)
                );
                assert!(evaluated.windows(2).all(
                    |p| p[1].sequence > p[0].sequence && p[1].timestamp_ns >= p[0].timestamp_ns
                ));
                for input in inputs {
                    assert!(
                        evaluated
                            .iter()
                            .any(|s| s.timestamp_ns == input.timestamp_ns
                                && s.pressure.to_bits() == input.pressure.to_bits()
                                && s.tilt == input.tilt
                                && s.twist_radians == input.twist_radians
                                && s.tangential_pressure == input.tangential_pressure)
                    );
                }
                assert!(path.last_input().is_none());
            }
        }
    }

    #[test]
    fn slow_small_zigzags_and_sharp_corners_cannot_be_replaced_by_overshooting_curves() {
        let mut path = StrokePath::new(100);
        let mut output = Vec::new();
        for index in 0_u32..8 {
            let input = StylusSample {
                timestamp_ns: u64::from(index) * 100_000_000,
                ..sample(
                    u64::from(index) + 1,
                    if index == 0 {
                        PointerPhase::Begin
                    } else if index == 7 {
                        PointerPhase::End
                    } else {
                        PointerPhase::Move
                    },
                    f64::from(index) * 0.25,
                    if index % 2 == 0 { 0.25 } else { -0.25 },
                )
            };
            output.extend_from_slice(path.process(input).unwrap().as_slice());
        }
        for pair in output.windows(2) {
            assert!(
                pair[0].position_document.y * pair[1].position_document.y < 0.0,
                "slow deliberate subpixel zigzags must keep every alternating turn"
            );
        }
        for following in [Point { x: 1.0, y: 1.0 }, Point { x: 0.0, y: 0.0 }] {
            let points = controls(
                None,
                Point::default(),
                Point { x: 1.0, y: 0.0 },
                Some(following),
            )
            .unwrap();
            assert!(
                points.iter().all(|p| p.y == 0.0),
                "corners and cusps cannot grow a rounded hook"
            );
        }
        let points = controls(
            Some(Point { x: -10.0, y: -2.0 }),
            Point::default(),
            Point { x: 10.0, y: 0.0 },
            Some(Point { x: 20.0, y: -2.0 }),
        )
        .unwrap();
        assert!(
            points[1].y > 0.0 && points[2].y > 0.0,
            "a broad smooth turn must use a curve even above the lookahead distance"
        );
        assert!(subdivisions(points, 1.0).unwrap() > 1);
    }

    #[test]
    fn zoom_and_batching_cannot_change_screen_space_curve_geometry() {
        let mut reference = None;
        for scale in [0.25, 0.5, 1.0, 2.0] {
            let inputs = [
                sample(1, PointerPhase::Begin, 0.0, 0.0),
                sample(2, PointerPhase::Move, 1.0 / scale, 0.2 / scale),
                sample(3, PointerPhase::Move, 2.0 / scale, 0.7 / scale),
                sample(4, PointerPhase::Move, 3.0 / scale, 1.7 / scale),
                sample(5, PointerPhase::End, 4.0 / scale, 3.0 / scale),
            ];
            for chunk_size in 1..=inputs.len() {
                let mut path = StrokePath::with_scale(50, scale);
                let mut output = Vec::new();
                for chunk in inputs.chunks(chunk_size) {
                    for input in chunk {
                        for sample in path.process(*input).unwrap().as_slice() {
                            output.push((
                                sample.position_document.x * scale,
                                sample.position_document.y * scale,
                                sample.pressure,
                                sample.sequence,
                            ));
                        }
                    }
                }
                if let Some(expected) = &reference {
                    assert_eq!(&output, expected);
                } else {
                    reference = Some(output);
                }
            }
        }
    }

    #[test]
    fn integer_mouse_stairs_are_reduced_without_bending_the_end_or_changing_pressure() {
        for zoom in [0.16, 1.0] {
            let mut path = StrokePath::with_scale(100, zoom);
            let mut evaluated = Vec::new();
            let mut tip = None;
            for i in 0_u32..=64 {
                let x = f64::from(i) * 2.;
                let y = (x / 8.).round();
                let input = StylusSample {
                    timestamp_ns: u64::from(i) * 8_000_000,
                    pressure: f32::from(u16::try_from(i).unwrap()) / 64.,
                    ..sample(
                        2 * u64::from(i) + 1,
                        if i == 0 {
                            PointerPhase::Begin
                        } else {
                            PointerPhase::Move
                        },
                        x / zoom,
                        y / zoom,
                    )
                };
                let settled = path.process(input).unwrap();
                evaluated.extend_from_slice(settled.as_slice());
                let preview = path.preview().unwrap();
                let latest = preview
                    .as_slice()
                    .last()
                    .or_else(|| evaluated.last())
                    .unwrap();
                assert_eq!(latest.position_document, input.position_document);
                assert_eq!(latest.pressure.to_bits(), input.pressure.to_bits());
                let mut duplicate = input;
                duplicate.sequence += 1;
                duplicate.phase = PointerPhase::Move;
                assert_eq!(path.process(duplicate).unwrap().as_slice(), []);
                assert_eq!(path.preview().unwrap().as_slice(), preview.as_slice());
                tip = Some(preview);
            }
            let end = StylusSample {
                phase: PointerPhase::End,
                sequence: 131,
                ..path.last_input().unwrap()
            };
            let flushed = path.process(end).unwrap();
            let (release, final_tip) = flushed.as_slice().split_last().unwrap();
            assert_eq!(final_tip, tip.unwrap().as_slice());
            assert_eq!(release.position_document, end.position_document);
            evaluated.extend_from_slice(final_tip);
            let mut peak_error = 0.0_f64;
            for s in evaluated {
                let p = s.position_document;
                if (20.0..=108.0).contains(&(p.x * zoom)) {
                    peak_error = peak_error.max((p.y - p.x / 8.).abs() * zoom);
                }
            }
            assert!(
                peak_error > 0. && peak_error < 0.3,
                "screen error {peak_error}"
            );
        }
    }

    #[test]
    fn coalesced_input_cannot_overflow_the_tip_or_make_the_saved_path_depend_on_redraws() {
        let mut reference = StrokePath::new(100);
        let mut displayed = reference.clone();
        for i in 0_u32..=256 {
            let input = StylusSample {
                timestamp_ns: u64::from(i / 80) * 96_000_000,
                ..sample(
                    u64::from(i) + 1,
                    match i {
                        0 => PointerPhase::Begin,
                        256 => PointerPhase::End,
                        _ => PointerPhase::Move,
                    },
                    f64::from(i) * 0.02,
                    f64::from(i % 2) * 0.03,
                )
            };
            let expected = reference.process(input).unwrap();
            let actual = displayed.process(input).unwrap();
            assert_eq!(expected.as_slice(), actual.as_slice());
            assert!(displayed.window.pending() < MAX_PENDING);
            let preview = displayed.preview().unwrap();
            assert_eq!(displayed.preview().unwrap().as_slice(), preview.as_slice());
        }
        assert!(!displayed.has_preview());
    }

    #[test]
    fn pending_tail_cancellation_and_invalid_input_cannot_leak_into_another_stroke() {
        let begin = sample(1, PointerPhase::Begin, 0.0, 0.0);
        let pending = sample(2, PointerPhase::Move, 1.0, 0.0);
        for phase in [PointerPhase::Cancel, PointerPhase::End] {
            let mut path = StrokePath::new(100);
            path.process(begin).unwrap();
            assert_eq!(path.process(pending).unwrap().as_slice(), []);
            assert_eq!(path.last_input(), Some(pending));
            let output = path.process(sample(3, phase, 1.0, 0.0)).unwrap();
            if phase == PointerPhase::Cancel {
                assert_eq!(
                    output.as_slice().len(),
                    1,
                    "cancel must discard, not paint, the pending tail"
                );
            } else {
                assert!(
                    output.as_slice().len() >= 2,
                    "shutdown End must flush the pending endpoint"
                );
            }
            assert!(path.last_input().is_none());
            assert!(path.process(pending).is_err());
            assert_eq!(path.process(begin).unwrap().as_slice(), &[begin]);
        }
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut path = StrokePath::new(100);
            path.process(begin).unwrap();
            path.process(pending).unwrap();
            assert_eq!(
                path.process(sample(3, PointerPhase::End, bad, 0.0))
                    .unwrap_err(),
                StrokePathError::NonFinitePosition
            );
            assert!(path.process(pending).is_err());
            assert_eq!(path.process(begin).unwrap().as_slice(), &[begin]);
        }
        let mut path = StrokePath::new(100);
        path.process(sample(u64::MAX / 4_000_000, PointerPhase::Begin, 0.0, 0.0))
            .unwrap();
        path.curve.sequence = u64::MAX;
        let end = StylusSample {
            sequence: u64::MAX,
            timestamp_ns: u64::MAX,
            ..sample(2, PointerPhase::End, 1.0, 1.0)
        };
        assert_eq!(
            path.process(end).unwrap_err(),
            StrokePathError::SampleBudgetExceeded
        );
        let too_curved = [
            Point::default(),
            Point { x: 1.0e6, y: 1.0e6 },
            Point {
                x: 2.0e6,
                y: -1.0e6,
            },
            Point { x: 3.0e6, y: 0.0 },
        ];
        assert_eq!(
            subdivisions(too_curved, 1.0),
            Err(StrokePathError::SampleBudgetExceeded)
        );
    }
}
