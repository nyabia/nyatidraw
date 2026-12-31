#![forbid(unsafe_code)]

//! Deterministic, platform-neutral round-brush evaluation.
//!
//! `BrushDab::opacity` is the pressure-mapped stroke opacity. `BrushDab::flow`
//! is intentionally separate: a build-up renderer uses their product as the
//! per-dab alpha, while future non-build-up modes can retain opacity without
//! changing the dab contract.

use nyatidraw_input::{Point, StylusSample};

mod imprint;
mod pencil;
mod taper;
pub use imprint::{DabSurface, Imprint};
pub use nyatidraw_api::BrushMaterial;
pub use pencil::{
    CONTINUOUS_PENCIL_ENGINE_VERSION, PENCIL_ENGINE_VERSION, PENCIL_GRAIN_VERSION,
    PENCIL_PAPER_SEED, PENCIL_PRESET_SCHEMA_VERSION, PencilGrain, PencilKind, pencil_grain_version,
    pencil_preset,
};

pub const ROUND_BRUSH_ENGINE_VERSION: u32 = 6;
pub const WIDE_ROUND_ENGINE_VERSION: u32 = 9;
pub const MATERIAL_ENGINE_VERSION: u32 = 10;
pub const TAPERED_ENGINE_VERSION: u32 = 11;
pub const TAPERED_PENCIL_ENGINE_VERSION: u32 = 12;
pub const TAPERED_CONTINUOUS_PENCIL_ENGINE_VERSION: u32 = 13;
pub const SPEED_TAPER_ENGINE_VERSION: u32 = 14;
pub const SPEED_TAPER_PENCIL_ENGINE_VERSION: u32 = 15;
pub const SPEED_TAPER_CONTINUOUS_PENCIL_ENGINE_VERSION: u32 = 16;
pub const MAX_BRUSH_ENGINE_VERSION: u32 = SPEED_TAPER_CONTINUOUS_PENCIL_ENGINE_VERSION;

#[must_use]
pub const fn records_taper_scale(engine: u32) -> bool {
    matches!(
        engine,
        SPEED_TAPER_ENGINE_VERSION..=SPEED_TAPER_CONTINUOUS_PENCIL_ENGINE_VERSION
    )
}

#[must_use]
pub const fn records_material(engine: u32) -> bool {
    matches!(engine, MATERIAL_ENGINE_VERSION..=MAX_BRUSH_ENGINE_VERSION)
}
pub const ROUND_BRUSH_PRESET_SCHEMA_VERSION: u32 = 2;
pub const MAX_PENCIL_DABS_PER_SEGMENT: u64 = 4_096;
pub const MAX_PENCIL_DABS_PER_STROKE: u64 = 1_048_576;

#[derive(Clone, Copy, Debug)]
pub struct LiveDabLimits {
    pub per_segment: u64,
    pub per_stroke: u64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BrushPresetId(pub u128);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushPreset {
    pub material: BrushMaterial,
    pub id: BrushPresetId,
    pub schema_version: u32,
    pub engine_version: u32,
    /// Full diameter at pressure 1.0, in document pixels.
    pub size_px: f32,
    /// Maximum stroke opacity at pressure 1.0.
    pub opacity: f32,
    /// Per-dab build-up amount, independent from `opacity`.
    pub flow: f32,
    /// Dab spacing divided by contact diameter (full preset diameter before v6).
    pub spacing_ratio: f32,
    pub size_pressure: bool,
    pub opacity_pressure: bool,
    /// Minimum fraction of the full diameter when size pressure is enabled.
    pub size_min_ratio: f32,
    /// Minimum fraction of opacity when opacity pressure is enabled.
    pub opacity_min_ratio: f32,
    /// Opaque inner radius fraction. One preserves the legacy hard circle.
    pub hardness: f32,
}

impl BrushPreset {
    #[must_use]
    pub fn material_matches_engine(&self) -> bool {
        let material = self.material;
        material.valid()
            && material.taper.by_speed == records_taper_scale(self.engine_version)
            && match self.engine_version {
                MATERIAL_ENGINE_VERSION => !material.taper.active(),
                TAPERED_ENGINE_VERSION | SPEED_TAPER_ENGINE_VERSION => material.taper.active(),
                TAPERED_PENCIL_ENGINE_VERSION
                | TAPERED_CONTINUOUS_PENCIL_ENGINE_VERSION
                | SPEED_TAPER_PENCIL_ENGINE_VERSION
                | SPEED_TAPER_CONTINUOUS_PENCIL_ENGINE_VERSION => {
                    material.taper.active() && material.without_taper() == BrushMaterial::PLAIN
                }
                _ => material == BrushMaterial::PLAIN,
            }
    }

    #[must_use]
    pub fn with_wide_round_spacing(mut self) -> Self {
        if self.size_px > 400.0 {
            self.engine_version = WIDE_ROUND_ENGINE_VERSION;
        }
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ArtistTip {
    InkPen,
    HardRound,
    SoftRound,
    Eraser,
    Wet,
}

impl ArtistTip {
    /// Resolves a working tip into ordinary, immutable round replay parameters.
    #[must_use]
    pub fn configure(self, mut preset: BrushPreset) -> BrushPreset {
        preset.flow = 1.0;
        preset.spacing_ratio = match self {
            Self::InkPen => 0.12,
            Self::HardRound | Self::Eraser => 0.18,
            Self::SoftRound | Self::Wet => 0.16,
        };
        if matches!(self, Self::HardRound) {
            preset.opacity_pressure = false;
        }
        preset
    }
}

/// Immutable brush configuration captured when a stroke is sealed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushSnapshot {
    pub preset: BrushPreset,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushDab {
    pub center: Point,
    pub radius_px: f32,
    pub opacity: f32,
    pub flow: f32,
    pub hardness: f32,
    pub surface: DabSurface,
}

impl BrushDab {
    /// Translates geometry without moving the paper grain into tile-local space.
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn to_local(mut self, origin_x: i64, origin_y: i64) -> Self {
        self.center.x -= origin_x as f64;
        self.center.y -= origin_y as f64;
        match &mut self.surface {
            DabSurface::Graphite(grain) => {
                grain.origin[0] = grain.origin[0].wrapping_add(origin_x as u32);
                grain.origin[1] = grain.origin[1].wrapping_add(origin_y as u32);
            }
            DabSurface::Material(mark) => mark.translate_paper([origin_x, origin_y]),
            DabSurface::Smooth => {}
        }
        self
    }
}

/// Metadata required to replay the same deterministic brush engine version.
///
/// The owning stroke/history layer records the source `StylusSample` stream
/// separately. This small value captures the evaluator inputs that are not in
/// the samples themselves.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordedStroke {
    pub brush_engine_version: u32,
    pub preset_id: BrushPresetId,
    pub preset_schema_version: u32,
    pub random_seed: u64,
    pub sample_count: u64,
    pub first_sample_sequence: u64,
    pub last_sample_sequence: u64,
    /// Display pixels per 1000 document pixels. Zero for engines that ignore speed.
    pub taper_scale_milli: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoundBrushReplayError {
    UnsupportedEngineVersion(u32),
    PresetIdentityMismatch,
    EmptySampleStream,
    SampleCountMismatch,
    SampleSequenceMismatch,
    NonFiniteSample,
    InvalidPreset,
    DabBudgetExceeded,
}

pub trait BrushEvaluator {
    type StrokeToken;

    fn begin(&mut self, preset: &BrushPreset, first: StylusSample) -> Self::StrokeToken;
    fn push(
        &mut self,
        token: &mut Self::StrokeToken,
        samples: &[StylusSample],
        out: &mut Vec<BrushDab>,
    );
    fn end(&mut self, token: Self::StrokeToken, out: &mut Vec<BrushDab>) -> RecordedStroke;
}

/// A round tip with independently switchable size/opacity pressure mappings.
///
/// Every stroke begins with a dab, so a tap remains visible. Subsequent dabs are
/// emitted on a fixed arc-length spacing calculated from the immutable preset.
#[derive(Clone, Debug)]
pub struct RoundBrushEvaluator {
    session_seed: u64,
    stroke_index: u64,
}

impl RoundBrushEvaluator {
    #[must_use]
    pub const fn new(session_seed: u64) -> Self {
        Self {
            session_seed,
            stroke_index: 0,
        }
    }

    /// Bounds live input without imposing new limits on recorded replay.
    /// A rejected segment emits no dabs and permanently marks this token for cancellation.
    pub fn push_live(
        &mut self,
        token: &mut RoundBrushStroke,
        samples: &[StylusSample],
        out: &mut Vec<BrushDab>,
        limits: LiveDabLimits,
    ) {
        for &sample in samples {
            let segment_start = out.len();
            resample_segment(token, sample, out, Some(limits));
            if token.is_discontinuous() {
                out.truncate(segment_start);
            }
        }
    }

    /// Evaluate a replaceable tip without advancing spacing, pressure, or grain.
    /// A budget failure discards the entire proposed tip.
    #[must_use]
    pub fn preview_dabs(
        &self,
        token: &RoundBrushStroke,
        samples: &[StylusSample],
        out: &mut Vec<BrushDab>,
        limits: LiveDabLimits,
    ) -> bool {
        let mut preview = token.clone();
        let mut evaluator = self.clone();
        let start = out.len();
        for sample in samples {
            let emitted = (out.len() - start) as u64;
            evaluator.push_live(
                &mut preview,
                std::slice::from_ref(sample),
                out,
                LiveDabLimits {
                    per_segment: limits.per_segment.saturating_sub(emitted),
                    ..limits
                },
            );
            if preview.is_discontinuous() {
                out.truncate(start);
                return false;
            }
        }
        preview.finish_tip(out);
        if preview.is_discontinuous() || preview.exceeds_budget(out.len() - start, limits) {
            out.truncate(start);
            return false;
        }
        true
    }
}

impl Default for RoundBrushEvaluator {
    fn default() -> Self {
        Self::new(0)
    }
}

#[derive(Clone, Debug)]
pub struct RoundBrushStroke {
    preset: BrushPreset,
    last_input: StylusSample,
    distance_since_dab: f64,
    random_seed: u64,
    sample_count: u64,
    first_sample_sequence: u64,
    emitted_dabs: u64,
    evaluation_failed: bool,
    contact_started: bool,
    tail: Option<Box<taper::Tail>>,
}

impl RoundBrushStroke {
    #[must_use]
    pub fn pending_dabs(&self) -> usize {
        self.tail.as_ref().map_or(0, |tail| tail.pending())
    }

    fn emit(&mut self, dab: BrushDab, travel: f64, out: &mut Vec<BrushDab>) {
        if let Some(tail) = &mut self.tail {
            self.evaluation_failed |= !tail.push(travel, dab, out);
        } else {
            out.push(dab);
        }
    }

    fn finish_tip(&mut self, out: &mut Vec<BrushDab>) {
        if let Some(tail) = &mut self.tail
            && !self.evaluation_failed
        {
            tail.finish(out);
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn available_dabs(&self, limits: LiveDabLimits) -> f64 {
        limits
            .per_stroke
            .saturating_sub(self.emitted_dabs)
            .min(limits.per_segment) as f64
    }

    fn exceeds_budget(&self, added: usize, limits: LiveDabLimits) -> bool {
        added as u64 > limits.per_segment
            || self
                .emitted_dabs
                .saturating_add(self.tail.as_ref().map_or(0, |tail| tail.extra))
                > limits.per_stroke
    }

    /// A budget failure requires cancellation, never a shortened valid stroke.
    #[must_use]
    pub const fn is_discontinuous(&self) -> bool {
        self.evaluation_failed
    }
}

impl BrushEvaluator for RoundBrushEvaluator {
    type StrokeToken = RoundBrushStroke;

    fn begin(&mut self, preset: &BrushPreset, first: StylusSample) -> Self::StrokeToken {
        let random_seed = stroke_seed(self.session_seed, self.stroke_index, *preset, first);
        self.stroke_index = self.stroke_index.wrapping_add(1);

        RoundBrushStroke {
            preset: *preset,
            tail: taper::Tail::new(preset),
            last_input: first,
            distance_since_dab: 0.0,
            random_seed,
            sample_count: 1,
            first_sample_sequence: first.sequence,
            emitted_dabs: 1,
            evaluation_failed: false,
            contact_started: first.pressure > 0.0
                || (!preset.size_pressure && !preset.opacity_pressure),
        }
    }

    fn push(
        &mut self,
        token: &mut Self::StrokeToken,
        samples: &[StylusSample],
        out: &mut Vec<BrushDab>,
    ) {
        for &sample in samples {
            resample_segment(token, sample, out, None);
        }
    }

    fn end(&mut self, mut token: Self::StrokeToken, out: &mut Vec<BrushDab>) -> RecordedStroke {
        token.finish_tip(out);
        RecordedStroke {
            brush_engine_version: token.preset.engine_version,
            preset_id: token.preset.id,
            preset_schema_version: token.preset.schema_version,
            random_seed: token.random_seed,
            sample_count: token.sample_count,
            first_sample_sequence: token.first_sample_sequence,
            last_sample_sequence: token.last_input.sequence,
            taper_scale_milli: token.tail.as_ref().map_or(0, |tail| tail.scale_milli()),
        }
    }
}

/// Emits the tap dab required at a stroke begin.
pub fn begin_round_stroke(
    evaluator: &mut RoundBrushEvaluator,
    preset: &BrushPreset,
    first: StylusSample,
    out: &mut Vec<BrushDab>,
) -> RoundBrushStroke {
    begin_round_stroke_at_scale(evaluator, preset, first, 1., out)
}

/// Capture the same view scale used by the input path. Replay never reads a live viewport.
pub fn begin_round_stroke_at_scale(
    evaluator: &mut RoundBrushEvaluator,
    preset: &BrushPreset,
    first: StylusSample,
    scale: f64,
    out: &mut Vec<BrushDab>,
) -> RoundBrushStroke {
    let mut token = evaluator.begin(preset, first);
    if let Some(tail) = &mut token.tail {
        tail.set_scale(scale);
    }
    token.emit(token.contact(first, 0, [0.; 2]), 0., out);
    token
}

/// Replays a sealed round-brush sample stream using its recorded seed.
///
/// # Errors
///
/// Returns an error when the brush engine is unsupported or the immutable
/// snapshot, record metadata, and sample stream do not describe one stroke.
pub fn replay_round_stroke(
    snapshot: &BrushSnapshot,
    recorded: &RecordedStroke,
    samples: &[StylusSample],
    out: &mut Vec<BrushDab>,
) -> Result<(), RoundBrushReplayError> {
    let preset = snapshot.preset;
    if !matches!(preset.engine_version, 1..=MAX_BRUSH_ENGINE_VERSION)
        || recorded.brush_engine_version != preset.engine_version
    {
        return Err(RoundBrushReplayError::UnsupportedEngineVersion(
            recorded.brush_engine_version,
        ));
    }
    if !valid_preset(&preset) || (recorded.taper_scale_milli != 0) != preset.material.taper.by_speed
    {
        return Err(RoundBrushReplayError::InvalidPreset);
    }
    if recorded.preset_id != preset.id || recorded.preset_schema_version != preset.schema_version {
        return Err(RoundBrushReplayError::PresetIdentityMismatch);
    }
    let Some((&first, remaining)) = samples.split_first() else {
        return Err(RoundBrushReplayError::EmptySampleStream);
    };
    let sample_count =
        u64::try_from(samples.len()).map_err(|_| RoundBrushReplayError::SampleCountMismatch)?;
    if recorded.sample_count != sample_count {
        return Err(RoundBrushReplayError::SampleCountMismatch);
    }
    let last_sequence = remaining.last().unwrap_or(&first).sequence;
    if recorded.first_sample_sequence != first.sequence
        || recorded.last_sample_sequence != last_sequence
    {
        return Err(RoundBrushReplayError::SampleSequenceMismatch);
    }
    if samples.iter().any(|sample| {
        !sample.position_document.x.is_finite()
            || !sample.position_document.y.is_finite()
            || !sample.pressure.is_finite()
    }) {
        return Err(RoundBrushReplayError::NonFiniteSample);
    }

    let mut token = RoundBrushStroke {
        preset,
        tail: taper::Tail::new(&preset),
        last_input: first,
        distance_since_dab: 0.0,
        random_seed: recorded.random_seed,
        sample_count: 1,
        first_sample_sequence: first.sequence,
        emitted_dabs: 1,
        evaluation_failed: false,
        contact_started: first.pressure > 0.0
            || (!preset.size_pressure && !preset.opacity_pressure),
    };
    if let Some(tail) = &mut token.tail {
        tail.set_scale(f64::from(recorded.taper_scale_milli) / 1000.);
    }
    token.emit(token.contact(first, 0, [0.; 2]), 0., out);
    let mut evaluator = RoundBrushEvaluator::default();
    evaluator.push(&mut token, remaining, out);
    if token.evaluation_failed {
        return Err(RoundBrushReplayError::DabBudgetExceeded);
    }
    let replayed = evaluator.end(token, out);
    debug_assert_eq!(&replayed, recorded);
    Ok(())
}

fn segment_limits(engine: u32, live_limits: Option<LiveDabLimits>) -> Option<LiveDabLimits> {
    if pencil_grain_version(engine).is_some() {
        Some(LiveDabLimits {
            per_segment: live_limits.map_or(MAX_PENCIL_DABS_PER_SEGMENT, |limits| {
                limits.per_segment.min(MAX_PENCIL_DABS_PER_SEGMENT)
            }),
            per_stroke: live_limits.map_or(MAX_PENCIL_DABS_PER_STROKE, |limits| {
                limits.per_stroke.min(MAX_PENCIL_DABS_PER_STROKE)
            }),
        })
    } else {
        live_limits
    }
}

fn resample_segment(
    token: &mut RoundBrushStroke,
    next: StylusSample,
    out: &mut Vec<BrushDab>,
    live_limits: Option<LiveDabLimits>,
) {
    let start = token.last_input;
    token.sample_count = token.sample_count.saturating_add(1);
    if token.evaluation_failed {
        token.last_input = next;
        return;
    }

    let limits = segment_limits(token.preset.engine_version, live_limits);
    let dx = next.position_document.x - start.position_document.x;
    let dy = next.position_document.y - start.position_document.y;
    let mut remaining = dx.hypot(dy);
    if !remaining.is_finite() {
        if limits.is_some() {
            token.evaluation_failed = true;
        }
        token.last_input = next;
        return;
    }

    if let Some(tail) = &mut token.tail {
        tail.observe_segment(
            remaining,
            next.timestamp_ns.saturating_sub(start.timestamp_ns),
        );
    }
    let spacing = f64::from(segment_spacing_px(&token.preset, start, next));
    if let Some(limits) = limits
        && projected_dabs(remaining, token.distance_since_dab, spacing)
            > token.available_dabs(limits)
    {
        token.evaluation_failed = true;
        token.last_input = next;
        return;
    }
    let segment_start = out.len();
    let mut segment_progress = 0.0_f64;
    let mut segment_dabs = 0_u64;
    while remaining + token.distance_since_dab >= spacing {
        if dab_limit_reached(limits, token.emitted_dabs, segment_dabs) {
            token.evaluation_failed = true;
            token.last_input = next;
            return;
        }
        let advance = if token.preset.engine_version >= 6 {
            (spacing - token.distance_since_dab).max(0.0)
        } else {
            spacing - token.distance_since_dab
        };
        let step = if remaining > 0.0 {
            (advance / remaining).clamp(0.0, 1.0)
        } else {
            1.0
        };
        segment_progress += (1.0 - segment_progress) * step;
        let dab_sample = interpolate_sample(start, next, segment_progress);
        token.emit(
            token.contact(dab_sample, token.emitted_dabs, [dx, dy]),
            token.distance_since_dab + advance,
            out,
        );
        token.contact_started |= dab_sample.pressure > 0.0;
        token.emitted_dabs = token.emitted_dabs.saturating_add(1);
        segment_dabs += 1;
        remaining -= advance;
        token.distance_since_dab = 0.0;

        if remaining <= f64::EPSILON {
            break;
        }
    }

    token.distance_since_dab += remaining.max(0.0);
    if token.preset.engine_version >= 4 && !token.contact_started && next.pressure > 0.0 {
        let fallback_limit = if live_limits.is_some() {
            dab_limit_reached(limits, token.emitted_dabs, segment_dabs)
        } else {
            pencil_grain_version(token.preset.engine_version).is_some()
                && token.emitted_dabs >= MAX_PENCIL_DABS_PER_STROKE
        };
        if fallback_limit {
            token.evaluation_failed = true;
            token.last_input = next;
            return;
        }
        token.emit(
            token.contact(next, token.emitted_dabs, [dx, dy]),
            token.distance_since_dab,
            out,
        );
        token.emitted_dabs = token.emitted_dabs.saturating_add(1);
        token.contact_started = true;
        token.distance_since_dab = 0.0;
    }
    if token.tail.is_some() {
        if next.phase == nyatidraw_input::PointerPhase::End {
            token.finish_tip(out);
        }
        if limits.is_some_and(|limit| token.exceeds_budget(out.len() - segment_start, limit)) {
            token.evaluation_failed = true;
        }
    }
    token.last_input = next;
}

fn projected_dabs(distance: f64, carry: f64, spacing: f64) -> f64 {
    ((distance + carry) / spacing).floor()
}

fn dab_limit_reached(limits: Option<LiveDabLimits>, stroke_dabs: u64, segment_dabs: u64) -> bool {
    limits.is_some_and(|limits| {
        stroke_dabs >= limits.per_stroke || segment_dabs >= limits.per_segment
    })
}

#[must_use]
fn spacing_px(preset: &BrushPreset) -> f32 {
    if !preset.size_px.is_finite() || !preset.spacing_ratio.is_finite() {
        return 0.25;
    }
    (preset.size_px.max(0.0) * preset.spacing_ratio.clamp(0.01, 4.0)).max(0.25)
}

/// Smallest contact spacing for a sample segment, also used to bound imported replay.
#[must_use]
pub fn segment_spacing_px(preset: &BrushPreset, start: StylusSample, end: StylusSample) -> f32 {
    if preset.engine_version < 6 {
        return spacing_px(preset);
    }
    let diameter = if preset.wide_contact() {
        // A zero-pressure endpoint must not turn a broad pressure ramp into
        // hundreds of nearly full-size stamps at the minimum spacing.
        2.0 * base_dab(
            preset,
            StylusSample {
                pressure: unit(start.pressure).midpoint(unit(end.pressure)),
                ..start
            },
        )
        .radius_px
    } else {
        2.0 * base_dab(preset, start)
            .radius_px
            .min(base_dab(preset, end).radius_px)
    };
    (diameter * preset.spacing_ratio.clamp(0.01, 4.0)).max(0.25)
}

/// Evaluates a single contact, including pressure mapping, without advancing stroke spacing.
#[must_use]
pub fn dab_for(preset: &BrushPreset, sample: StylusSample) -> BrushDab {
    let mut dab = base_dab(preset, sample);
    if preset.imprinted() {
        imprint::apply(preset.material, &mut dab, sample, 0, [0.; 2], 0);
    }
    dab
}

fn base_dab(preset: &BrushPreset, sample: StylusSample) -> BrushDab {
    if pencil_grain_version(preset.engine_version).is_some() {
        return pencil::dab_for(preset, sample);
    }
    let pressure = unit(sample.pressure);
    let legacy = preset.engine_version == 1;
    let size = if legacy {
        pressure.sqrt()
    } else {
        pressure_factor(preset.size_pressure, preset.size_min_ratio, pressure.sqrt())
    };
    let opacity = if legacy {
        pressure
    } else {
        pressure_factor(preset.opacity_pressure, preset.opacity_min_ratio, pressure)
    };
    BrushDab {
        center: sample.position_document,
        radius_px: if preset.size_px.is_finite() {
            preset.size_px.max(0.0) * size * 0.5
        } else {
            0.0
        },
        opacity: unit(preset.opacity) * opacity,
        flow: unit(preset.flow),
        hardness: if legacy { 1.0 } else { unit(preset.hardness) },
        surface: crate::DabSurface::Smooth,
    }
}

fn unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn pressure_factor(enabled: bool, minimum: f32, pressure: f32) -> f32 {
    if enabled {
        let minimum = unit(minimum);
        minimum + (1.0 - minimum) * pressure
    } else {
        1.0
    }
}

fn valid_preset(preset: &BrushPreset) -> bool {
    if !preset.material_matches_engine() {
        return false;
    }
    if pencil_grain_version(preset.engine_version).is_some() {
        return pencil::valid_preset(preset);
    }
    [
        preset.size_px,
        preset.opacity,
        preset.flow,
        preset.spacing_ratio,
    ]
    .iter()
    .all(|value| value.is_finite())
        && (preset.engine_version == 1
            || (preset.schema_version == ROUND_BRUSH_PRESET_SCHEMA_VERSION
                && [
                    preset.size_min_ratio,
                    preset.opacity_min_ratio,
                    preset.hardness,
                ]
                .iter()
                .all(|value| value.is_finite() && (0.0..=1.0).contains(value))))
}

#[must_use]
fn interpolate_sample(start: StylusSample, end: StylusSample, t: f64) -> StylusSample {
    // `t` is clamped by the segment resampler to [0, 1], while the input axis
    // is already f32. This conversion cannot change the brush's axis domain.
    #[allow(clippy::cast_possible_truncation)]
    let axis_t = t as f32;
    let pressure = start.pressure + (end.pressure - start.pressure) * axis_t;
    StylusSample {
        position_document: Point {
            x: start.position_document.x
                + (end.position_document.x - start.position_document.x) * t,
            y: start.position_document.y
                + (end.position_document.y - start.position_document.y) * t,
        },
        pressure,
        tilt: match (start.tilt, end.tilt) {
            (Some(a), Some(b)) => Some([0, 1].map(|i| a[i] + (b[i] - a[i]) * axis_t)),
            (_, end) => end,
        },
        ..end
    }
}

#[must_use]
fn stroke_seed(
    session_seed: u64,
    stroke_index: u64,
    preset: BrushPreset,
    first: StylusSample,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let preset_id_bytes = preset.id.0.to_le_bytes();
    let preset_id_low = u64::from_le_bytes(preset_id_bytes[..8].try_into().expect("exact slice"));
    let preset_id_high = u64::from_le_bytes(preset_id_bytes[8..].try_into().expect("exact slice"));
    for value in [
        session_seed,
        stroke_index,
        preset_id_low,
        preset_id_high,
        u64::from(preset.schema_version),
        u64::from(preset.engine_version),
        first.sequence,
        first.timestamp_ns,
        first.device_id,
    ] {
        hash ^= value;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_input::{PenButtons, PointerPhase};

    fn sample(sequence: u64, x: f64, pressure: f32) -> StylusSample {
        StylusSample {
            sequence,
            timestamp_ns: sequence * 1_000,
            device_id: 9,
            phase: PointerPhase::Move,
            position_document: Point { x, y: 0.0 },
            pressure,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        }
    }

    fn preset() -> BrushPreset {
        BrushPreset {
            material: crate::BrushMaterial::PLAIN,
            id: BrushPresetId(7),
            schema_version: ROUND_BRUSH_PRESET_SCHEMA_VERSION,
            engine_version: ROUND_BRUSH_ENGINE_VERSION,
            size_px: 10.0,
            opacity: 0.8,
            flow: 0.5,
            spacing_ratio: 0.5,
            size_pressure: true,
            opacity_pressure: true,
            size_min_ratio: 0.0,
            opacity_min_ratio: 0.0,
            hardness: 1.0,
        }
    }

    #[test]
    fn speed_taper_preserves_short_marks_and_replays_the_visible_tip_at_any_zoom() {
        use nyatidraw_api::{StrokeTaper, TaperLength};
        let brush = BrushPreset {
            spacing_ratio: 0.1,
            ..preset()
        }
        .with_material(BrushMaterial {
            taper: StrokeTaper {
                start: TaperLength::Medium,
                end: TaperLength::Medium,
                by_speed: true,
            },
            ..BrushMaterial::PLAIN
        });
        let render = |scale: f64, points: &[(f64, u64)]| {
            let samples: Vec<_> = points
                .iter()
                .enumerate()
                .map(|(i, &(x, millis))| {
                    let phase = if i == 0 {
                        PointerPhase::Begin
                    } else if i + 1 == points.len() {
                        PointerPhase::End
                    } else {
                        PointerPhase::Move
                    };
                    StylusSample {
                        timestamp_ns: millis * 1_000_000,
                        phase,
                        ..sample(i as u64 + 1, x / scale, 1.)
                    }
                })
                .collect();
            let mut evaluator = RoundBrushEvaluator::default();
            let mut ink = Vec::new();
            let mut token =
                begin_round_stroke_at_scale(&mut evaluator, &brush, samples[0], scale, &mut ink);
            let (end, moves) = samples[1..].split_last().unwrap();
            evaluator.push(&mut token, moves, &mut ink);
            let mut preview = ink.clone();
            let mut predicted = Vec::new();
            assert!(evaluator.preview_dabs(
                &token,
                &[],
                &mut predicted,
                LiveDabLimits {
                    per_segment: 4096,
                    per_stroke: 8192
                }
            ));
            preview.extend(predicted);
            evaluator.push(&mut token, &[*end], &mut ink);
            let record = evaluator.end(token, &mut ink);
            assert_eq!(ink, preview, "stationary release changed the last preview");
            let mut replayed = Vec::new();
            replay_round_stroke(
                &BrushSnapshot { preset: brush },
                &record,
                &samples,
                &mut replayed,
            )
            .unwrap();
            assert_eq!(ink, replayed);
            [
                ink.first().unwrap().radius_px,
                ink.last().unwrap().radius_px,
            ]
        };
        for scale in [0.16, 1., 2.] {
            let slow = render(scale, &[(0., 0), (50., 1000), (100., 2000), (100., 2010)]);
            let fast = render(scale, &[(0., 0), (50., 50), (100., 100), (100., 152)]);
            let changing = render(scale, &[(0., 0), (50., 50), (100., 1050), (100., 1058)]);
            assert_eq!(slow, [5., 5.]);
            assert_eq!(fast, [0.25, 0.25]);
            assert!(changing[0] < 0.5 && changing[1] > 4.9);
        }
        assert_eq!(
            render(
                nyatidraw_input::ViewportTransform::MAX_ZOOM,
                &[
                    (0., 0),
                    (5_000., 6_250),
                    (10_000., 12_500),
                    (10_000., 12_512),
                ]
            ),
            [0.25, 0.25]
        );
        assert_eq!(render(1., &[(0., 0), (0., 1)]), [5., 5.]);
        assert_eq!(render(1., &[(0., 0), (2., 1), (2., 4)]), [5., 5.]);
        let middle = render(1., &[(0., 0), (20., 0), (80., 200), (80., 220)]);
        assert!(middle.iter().all(|r| (1.5..4.).contains(r)));
    }

    #[test]
    fn taper_keeps_taps_and_never_changes_the_last_preview_on_release_or_replay() {
        use nyatidraw_api::{
            StrokeTaper,
            TaperLength::{Long, Medium, Off, Short},
        };
        let limits = LiveDabLimits {
            per_segment: 4096,
            per_stroke: 8192,
        };
        let pen = BrushPreset {
            spacing_ratio: 0.12,
            ..preset()
        };
        let pencil = pencil_preset(PencilKind::Graphite2B);
        for base in [pen, pencil] {
            for (start, end) in [(Off, Long), (Short, Off), (Medium, Short)] {
                let preset = base.with_material(BrushMaterial {
                    taper: StrokeTaper {
                        start,
                        end,
                        by_speed: false,
                    },
                    ..BrushMaterial::PLAIN
                });
                let mut path = [
                    sample(1, -52., 1.),
                    sample(2, -45., 1.),
                    sample(3, -22., 1.),
                    sample(4, 5., 0.48),
                    sample(5, 32., 1.),
                    sample(6, 84., 1.),
                    sample(7, 84., 1.),
                ];
                path[0].phase = PointerPhase::Begin;
                path[6].phase = PointerPhase::End;
                let mut e = RoundBrushEvaluator::default();
                let mut ink = Vec::new();
                let mut token = begin_round_stroke(&mut e, &preset, path[0], &mut ink);
                let mut provisional = Vec::new();
                assert!(e.preview_dabs(&token, &[], &mut provisional, limits));
                assert_eq!(provisional, [dab_for(&base, path[0])]);
                let mut predicted = Vec::new();
                assert!(e.preview_dabs(&token, &path[1..6], &mut predicted, limits));
                for point in &path[1..6] {
                    e.push_live(&mut token, std::slice::from_ref(point), &mut ink, limits);
                }
                assert!(ink.len() > 1);
                let mut shown = ink.clone();
                assert!(e.preview_dabs(&token, &[], &mut shown, limits));
                e.push_live(&mut token, &path[6..], &mut ink, limits);
                assert!(!token.is_discontinuous());
                let record = e.end(token, &mut ink);
                assert_eq!(shown, ink);
                assert_eq!(predicted, ink);
                assert_eq!(ink[0].radius_px <= 0.25, start != Off);
                assert_eq!(ink.last().unwrap().radius_px <= 0.25, end != Off);
                let mut replayed = Vec::new();
                replay_round_stroke(&BrushSnapshot { preset }, &record, &path, &mut replayed)
                    .unwrap();
                assert_eq!(ink, replayed);
            }
        }
    }

    #[test]
    fn scattered_tilted_imprints_do_not_reroll_when_a_preview_is_replaced_or_a_project_replays() {
        use nyatidraw_api::{Grain, TipDirection, TipShape};
        let mut path = [
            sample(1, -30.25, 0.1),
            sample(2, -5., 0.4),
            sample(3, 39., 1.),
        ];
        path[0].tilt = Some([-55., 24.]);
        path[1].tilt = Some([9., -23.]);
        path[2].tilt = Some([40., 60.]);
        for &direction in TipDirection::ALL {
            let preset = preset().with_material(BrushMaterial {
                shape: TipShape::Stamp,
                direction,
                grain: Grain::Paper,
                depth: 85,
                scatter: 80,
                size_jitter: 66,
                pickup: 88,
                ..BrushMaterial::PLAIN
            });
            let mut e = RoundBrushEvaluator::new(4321);
            let mut dabs = Vec::new();
            let mut token = begin_round_stroke(&mut e, &preset, path[0], &mut dabs);
            let mut trail = Vec::new();
            assert!(e.preview_dabs(
                &token,
                &path[1..],
                &mut trail,
                LiveDabLimits {
                    per_segment: 1024,
                    per_stroke: 2048
                }
            ));
            for sample in &path[1..] {
                e.push(&mut token, std::slice::from_ref(sample), &mut dabs);
            }
            let record = e.end(token, &mut dabs);
            assert_eq!(trail, dabs[1..]);
            assert!(trail.iter().any(|d| d.center.y != 0.));
            let mut restored = Vec::new();
            replay_round_stroke(&BrushSnapshot { preset }, &record, &path, &mut restored).unwrap();
            assert_eq!(restored, dabs);
        }
    }

    #[test]
    fn arc_length_resampling_is_deterministic_and_preserves_pressure_dynamics() {
        let preset = BrushPreset {
            engine_version: 4,
            ..preset()
        };
        let first = sample(10, 0.0, 0.25);
        let last = sample(11, 20.0, 1.0);
        let mut left = RoundBrushEvaluator::new(99);
        let mut right = RoundBrushEvaluator::new(99);
        let mut left_dabs = Vec::new();
        let mut right_dabs = Vec::new();

        let mut left_token = begin_round_stroke(&mut left, &preset, first, &mut left_dabs);
        left.push(&mut left_token, &[last], &mut left_dabs);
        let left_record = left.end(left_token, &mut left_dabs);
        let mut right_token = begin_round_stroke(&mut right, &preset, first, &mut right_dabs);
        right.push(&mut right_token, &[last], &mut right_dabs);
        let right_record = right.end(right_token, &mut right_dabs);

        assert_eq!(left_dabs, right_dabs, "same stroke must replay identically");
        assert_eq!(
            left_record, right_record,
            "record metadata must replay identically"
        );
        assert_eq!(
            left_dabs.len(),
            5,
            "5px spacing must cover the 20px segment"
        );
        assert_eq!(
            left_dabs.iter().map(|dab| dab.center.x).collect::<Vec<_>>(),
            vec![0.0, 5.0, 10.0, 15.0, 20.0]
        );
        assert!(left_dabs[0].radius_px < left_dabs[4].radius_px);
        assert!(left_dabs[0].opacity < left_dabs[4].opacity);
        assert!((left_dabs[0].flow - left_dabs[4].flow).abs() < f32::EPSILON);
    }

    #[test]
    fn pressure_axes_and_legacy_replay_preserve_the_recorded_artwork() {
        // Risk: disabling opacity pressure must not change size pressure, and
        // opening a v1 stroke must never reinterpret its tip or pressure curve.
        for (size_pressure, opacity_pressure, expected_radius, expected_opacity) in [
            (false, false, 5.0, 0.8),
            (true, false, 3.0, 0.8),
            (false, true, 5.0, 0.5),
            (true, true, 3.0, 0.5),
        ] {
            let configured = BrushPreset {
                size_pressure,
                opacity_pressure,
                size_min_ratio: 0.2,
                opacity_min_ratio: 0.5,
                hardness: 0.3,
                ..preset()
            };
            let dab = dab_for(&configured, sample(1, 0.0, 0.25));
            assert!((dab.radius_px - expected_radius).abs() < 0.000_001);
            assert!((dab.opacity - expected_opacity).abs() < 0.000_001);
            let mut evaluator = RoundBrushEvaluator::default();
            let mut dabs = Vec::new();
            let samples = [sample(1, 0.0, 0.25), sample(2, 10.0, 1.0)];
            let mut token = begin_round_stroke(&mut evaluator, &configured, samples[0], &mut dabs);
            evaluator.push(&mut token, &samples[1..], &mut dabs);
            let record = evaluator.end(token, &mut dabs);
            let mut replay = Vec::new();
            replay_round_stroke(
                &BrushSnapshot { preset: configured },
                &record,
                &samples,
                &mut replay,
            )
            .unwrap();
            assert_eq!(dabs, replay);
        }
        let legacy = BrushPreset {
            engine_version: 1,
            schema_version: 1,
            size_pressure: false,
            opacity_pressure: false,
            hardness: 0.0,
            size_min_ratio: 0.9,
            opacity_min_ratio: 0.9,
            ..preset()
        };
        let dab = dab_for(&legacy, sample(1, 0.0, 0.25));
        assert_eq!(
            dab,
            BrushDab {
                center: Point { x: 0.0, y: 0.0 },
                radius_px: 2.5,
                opacity: 0.2,
                flow: 0.5,
                hardness: 1.0,
                surface: crate::DabSurface::Smooth,
            }
        );
        for value in [f32::NAN, f32::INFINITY, -1.0, 2.0] {
            let configured = BrushPreset {
                size_min_ratio: value,
                opacity_min_ratio: value,
                hardness: value,
                ..preset()
            };
            let dab = dab_for(&configured, sample(1, 0.0, value));
            assert!(
                dab.radius_px.is_finite() && dab.opacity.is_finite() && dab.hardness.is_finite()
            );
        }
    }

    #[test]
    fn live_limits_preserve_round_replay_and_minimum_spacing_4k_and_8k_gestures() {
        let limits = LiveDabLimits {
            per_segment: 65_536,
            per_stroke: 1_048_576,
        };
        for engine_version in [1, 2, ROUND_BRUSH_ENGINE_VERSION] {
            for distance in [0.0, 4_096.0, 8_192.0] {
                let preset = BrushPreset {
                    engine_version,
                    size_px: 1.0,
                    spacing_ratio: 0.01,
                    ..preset()
                };
                let samples = [
                    StylusSample {
                        phase: PointerPhase::Begin,
                        ..sample(1, 0.0, 0.0)
                    },
                    StylusSample {
                        position_document: Point {
                            x: distance,
                            y: distance,
                        },
                        ..sample(2, distance, 1.0)
                    },
                    StylusSample {
                        phase: PointerPhase::End,
                        position_document: Point {
                            x: distance,
                            y: distance,
                        },
                        ..sample(3, distance, 0.0)
                    },
                ];
                let mut evaluator = RoundBrushEvaluator::default();
                let mut dabs = Vec::new();
                let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut dabs);
                for next in &samples[1..] {
                    evaluator.push_live(&mut token, &[*next], &mut dabs, limits);
                    assert!(!token.is_discontinuous());
                }
                if distance > 0.0 {
                    assert!(dabs.len() > 16_384 && dabs.len() < 65_536);
                }
                let record = evaluator.end(token, &mut dabs);
                let mut replay = Vec::new();
                replay_round_stroke(&BrushSnapshot { preset }, &record, &samples, &mut replay)
                    .unwrap();
                assert_eq!(dabs, replay, "live admission must not change saved pixels");
            }
        }
    }

    #[test]
    fn rejected_live_segments_and_contact_fallback_cannot_publish_partial_or_resumed_ink() {
        let preset = BrushPreset {
            size_px: 1.0,
            spacing_ratio: 0.01,
            ..preset()
        };
        let generous = LiveDabLimits {
            per_segment: 65_536,
            per_stroke: 1_048_576,
        };
        let only_begin = LiveDabLimits {
            per_stroke: 1,
            ..generous
        };
        for phase in [PointerPhase::Move, PointerPhase::End] {
            for (x, first_pressure, limits) in [
                (16_384.25, 1.0, generous),
                (0.25, 1.0, only_begin),
                (0.0, 0.0, only_begin),
                (
                    0.0,
                    0.0,
                    LiveDabLimits {
                        per_segment: 0,
                        per_stroke: 10,
                    },
                ),
                (
                    0.3,
                    -10.0,
                    LiveDabLimits {
                        per_segment: 1,
                        ..generous
                    },
                ),
                (f64::INFINITY, 1.0, generous),
                (f64::NAN, 1.0, generous),
                (f64::MAX, 1.0, generous),
            ] {
                let mut evaluator = RoundBrushEvaluator::default();
                let mut dabs = Vec::new();
                let mut token = begin_round_stroke(
                    &mut evaluator,
                    &preset,
                    sample(1, 0.0, first_pressure),
                    &mut dabs,
                );
                let before = dabs.clone();
                evaluator.push_live(
                    &mut token,
                    &[StylusSample {
                        phase,
                        ..sample(2, x, 1.0)
                    }],
                    &mut dabs,
                    limits,
                );
                assert!(token.is_discontinuous());
                assert_eq!(
                    dabs, before,
                    "rejected segment must publish no partial dabs"
                );
                evaluator.push_live(&mut token, &[sample(3, 0.25, 1.0)], &mut dabs, limits);
                assert!(token.is_discontinuous());
                assert_eq!(dabs, before, "a rejected token cannot recover on its tail");
            }
        }
        let limits = LiveDabLimits {
            per_segment: 1,
            per_stroke: 2,
        };
        let mut evaluator = RoundBrushEvaluator::default();
        let mut dabs = Vec::new();
        let mut fresh = begin_round_stroke(&mut evaluator, &preset, sample(1, 0.0, 0.0), &mut dabs);
        evaluator.push_live(&mut fresh, &[sample(2, 0.0, 1.0)], &mut dabs, limits);
        assert!(
            !fresh.is_discontinuous(),
            "a fresh contact fallback may use the exact remaining budget"
        );
        assert_eq!(dabs.len(), 2);
        evaluator.push_live(&mut fresh, &[sample(3, 0.25, 1.0)], &mut dabs, limits);
        assert!(fresh.is_discontinuous());
        assert_eq!(
            dabs.len(),
            2,
            "fallback counts toward the cumulative stroke budget"
        );
    }

    #[test]
    fn broad_round_contact_ramps_do_not_flood_the_raster_or_change_on_replay() {
        let preset = BrushPreset {
            size_px: 2_000.0,
            size_min_ratio: 0.0,
            opacity_pressure: true,
            ..ArtistTip::InkPen.configure(preset())
        }
        .with_wide_round_spacing();
        let samples = [
            sample(1, 0.0, 0.0),
            sample(2, 48.0, 0.65),
            sample(3, 120.0, 1.0),
            sample(4, 360.0, 1.0),
            sample(5, 376.0, 0.0),
        ];
        let mut evaluator = RoundBrushEvaluator::default();
        let mut drawn = Vec::new();
        let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut drawn);
        for &entry in &samples[1..] {
            evaluator.push_live(
                &mut token,
                &[entry],
                &mut drawn,
                LiveDabLimits {
                    per_segment: 4,
                    per_stroke: 12,
                },
            );
        }
        assert!(!token.is_discontinuous());
        let recorded = evaluator.end(token, &mut drawn);
        assert_eq!(drawn[0].opacity.to_bits(), 0);
        assert!(drawn.iter().skip(1).any(|dab| dab.radius_px > 900.0));
        let mut replayed = Vec::new();
        replay_round_stroke(
            &BrushSnapshot { preset },
            &recorded,
            &samples,
            &mut replayed,
        )
        .unwrap();
        assert_eq!(drawn, replayed);
    }

    #[test]
    fn legacy_round_recordings_above_live_limits_still_replay_every_dab() {
        for engine_version in [1, 2, ROUND_BRUSH_ENGINE_VERSION] {
            let preset = BrushPreset {
                engine_version,
                size_px: 1.0,
                spacing_ratio: 0.01,
                ..preset()
            };
            let samples = [sample(1, 0.0, 1.0), sample(2, 16_384.25, 1.0)];
            let mut evaluator = RoundBrushEvaluator::default();
            let mut original = Vec::new();
            let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut original);
            evaluator.push(&mut token, &samples[1..], &mut original);
            let recorded = evaluator.end(token, &mut original);
            let mut replay = Vec::new();
            replay_round_stroke(&BrushSnapshot { preset }, &recorded, &samples, &mut replay)
                .unwrap();
            assert_eq!(replay.len(), 65_538);
            assert_eq!(original, replay);
        }
    }

    #[test]
    fn pencil_artwork_is_packet_stable_and_paper_does_not_restart_at_tiles() {
        // Product risk: batching, grade aliasing, or tile-local grain changes
        // the pixels shown live versus the same saved stroke.
        let samples = [
            sample(1, -3.0, 0.1),
            sample(2, 2.0, 0.6),
            sample(3, 130.0, 1.0),
        ];
        let mut outputs = Vec::new();
        for kind in [PencilKind::Mechanical2H, PencilKind::Graphite2B] {
            let preset = BrushPreset {
                size_px: 5.0,
                ..pencil_preset(kind)
            };
            let mut evaluator = RoundBrushEvaluator::new(9);
            let mut dabs = Vec::new();
            let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut dabs);
            for next in &samples[1..] {
                evaluator.push(&mut token, &[*next], &mut dabs);
            }
            let recorded = evaluator.end(token, &mut dabs);
            let mut replay = Vec::new();
            replay_round_stroke(&BrushSnapshot { preset }, &recorded, &samples, &mut replay)
                .unwrap();
            assert_eq!(dabs, replay);
            let mut tilted = samples;
            for sample in &mut tilted {
                sample.tilt = Some([65.0, -25.0]);
            }
            replay.clear();
            replay_round_stroke(&BrushSnapshot { preset }, &recorded, &tilted, &mut replay)
                .unwrap();
            assert_eq!(
                dabs, replay,
                "v3 upright fallback must not depend on device tilt"
            );
            let full = dab_for(&preset, sample(8, 130.0, 1.0));
            let local = full.to_local(128, 0);
            assert_eq!(local.center.x.to_bits(), (full.center.x - 128.0).to_bits());
            let DabSurface::Graphite(grain) = local.surface else {
                panic!("missing graphite")
            };
            assert_eq!(grain.origin, [128, 0]);
            assert_eq!(full.to_local(-128, 0).to_local(128, 0), full);
            let invalid = BrushPreset {
                material: crate::BrushMaterial::PLAIN,
                id: BrushPresetId(0),
                ..preset
            };
            assert!(
                !valid_preset(&invalid),
                "unknown material must not silently become 2H"
            );
            outputs.push(dabs);
            let discontinuous = [samples[0], sample(2, 1_000_000.0, 1.0)];
            let mut evaluator = RoundBrushEvaluator::default();
            let mut partial = Vec::new();
            let mut token =
                begin_round_stroke(&mut evaluator, &preset, discontinuous[0], &mut partial);
            evaluator.push(&mut token, &discontinuous[1..], &mut partial);
            assert!(
                token.is_discontinuous(),
                "oversized input jump must be explicit"
            );
            assert_eq!(
                partial.len(),
                1,
                "budget rejection must happen before allocation"
            );
            let recorded = evaluator.end(token, &mut partial);
            assert_eq!(
                replay_round_stroke(
                    &BrushSnapshot { preset },
                    &recorded,
                    &discontinuous,
                    &mut Vec::new()
                ),
                Err(RoundBrushReplayError::DabBudgetExceeded)
            );
        }
        assert_ne!(outputs[0][0].surface, outputs[1][0].surface);
        assert_ne!(
            outputs[0][0].radius_px.to_bits(),
            outputs[1][0].radius_px.to_bits()
        );
    }
}
