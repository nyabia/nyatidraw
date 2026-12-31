#![forbid(unsafe_code)]

//! Closed stroke metadata and validated artwork transitions.

use std::{collections::BTreeSet, sync::Arc};

use nyatidraw_api::{LayerId, SnapshotId};
use nyatidraw_brush::{
    BrushDab, BrushSnapshot, RecordedStroke, RoundBrushReplayError, replay_round_stroke,
};
use nyatidraw_input::{PointerPhase, StylusSample};
pub use nyatidraw_paint_cpu::SelectionMask as StrokeSelection;
use nyatidraw_tiles::{
    ContentRoot, ObjectHash, TILE_BYTE_LEN, TILE_EDGE, TileBounds, TileKey, TileSnapshot,
    TileSnapshotError,
};

const MAX_AFFECTED_TILES_PER_STROKE: u64 = 65_536;
/// Hard upper bound for one sealed stroke's retained raw sample stream.
///
/// At 240 samples/second this permits over 18 minutes of continuous input
/// while bounding hashing, replay, and project decode allocations.
pub const MAX_SAMPLES_PER_STROKE: usize = 262_144;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StrokeCommitId(pub ObjectHash);

/// Premultiplied linear-light RGBA8 colour captured with a sealed stroke.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StrokeColor(pub [u8; 4]);

impl StrokeColor {
    /// # Errors
    ///
    /// Returns an error when an RGB channel exceeds alpha.
    pub const fn new(bytes: [u8; 4]) -> Result<Self, StrokeCommitError> {
        if bytes[0] > bytes[3] || bytes[1] > bytes[3] || bytes[2] > bytes[3] {
            return Err(StrokeCommitError::NonPremultipliedColor);
        }
        Ok(Self(bytes))
    }
}

/// Immutable semantic stroke sealed against one content root.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeCommit {
    pub id: StrokeCommitId,
    pub parent_snapshot: SnapshotId,
    pub layer: LayerId,
    pub before_root: ContentRoot,
    pub affected_tiles: TileBounds,
    pub brush: BrushSnapshot,
    pub recorded: RecordedStroke,
    pub color: StrokeColor,
    samples: Arc<[StylusSample]>,
    affected_keys: Arc<[TileKey]>,
    selection: Option<Arc<StrokeSelection>>,
    alpha_locked: bool,
}

impl StrokeCommit {
    /// Seals a closed sample stream and its exact before root.
    ///
    /// # Errors
    ///
    /// Returns an error when phase transitions, sequence ordering, brush
    /// metadata, samples, or affected bounds cannot be replayed safely.
    pub fn seal(
        parent_snapshot: SnapshotId,
        layer: LayerId,
        before: &TileSnapshot,
        brush: BrushSnapshot,
        recorded: RecordedStroke,
        color: StrokeColor,
        samples: Vec<StylusSample>,
    ) -> Result<Self, StrokeCommitError> {
        Self::seal_with_selection(
            parent_snapshot,
            layer,
            before,
            brush,
            recorded,
            color,
            samples,
            None,
        )
    }

    /// Seals the exact immutable selection observed at Begin with the stroke.
    ///
    /// # Errors
    /// Returns the same replay and phase validation failures as [`Self::seal`].
    #[allow(clippy::too_many_arguments)]
    pub fn seal_with_selection(
        parent_snapshot: SnapshotId,
        layer: LayerId,
        before: &TileSnapshot,
        brush: BrushSnapshot,
        recorded: RecordedStroke,
        color: StrokeColor,
        samples: Vec<StylusSample>,
        selection: Option<Arc<StrokeSelection>>,
    ) -> Result<Self, StrokeCommitError> {
        Self::seal_with_options(
            parent_snapshot,
            layer,
            before,
            brush,
            recorded,
            color,
            samples,
            selection,
            false,
        )
    }

    /// Seals Begin-captured selection and alpha-lock behavior independently of
    /// future layer metadata. Legacy wrappers keep the original replay hash.
    ///
    /// # Errors
    /// Returns stroke validation failures or rejects alpha-locked erasing.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_with_options(
        parent_snapshot: SnapshotId,
        layer: LayerId,
        before: &TileSnapshot,
        brush: BrushSnapshot,
        recorded: RecordedStroke,
        color: StrokeColor,
        samples: Vec<StylusSample>,
        selection: Option<Arc<StrokeSelection>>,
        alpha_locked: bool,
    ) -> Result<Self, StrokeCommitError> {
        validate_closed_samples(&samples)?;
        if alpha_locked && samples.first().is_some_and(|sample| sample.eraser) {
            return Err(StrokeCommitError::AlphaLockedEraser);
        }
        let mut dabs = Vec::new();
        replay_round_stroke(&brush, &recorded, &samples, &mut dabs)
            .map_err(StrokeCommitError::BrushReplay)?;
        let affected_keys = affected_tile_keys(layer, &dabs)?;
        let affected_tiles = TileBounds::from_keys(affected_keys.iter().copied())
            .ok_or(StrokeCommitError::NoAffectedTiles)?;
        let samples: Arc<[StylusSample]> = samples.into();
        let mut commit = Self {
            id: StrokeCommitId(ObjectHash([0; 32])),
            parent_snapshot,
            layer,
            before_root: before.root(),
            affected_tiles,
            affected_keys: affected_keys.into_iter().collect(),
            brush,
            recorded,
            color,
            samples,
            selection,
            alpha_locked,
        };
        commit.id = StrokeCommitId(hash_commit(&commit));
        Ok(commit)
    }

    #[must_use]
    pub fn samples(&self) -> &[StylusSample] {
        &self.samples
    }

    #[must_use]
    pub fn selection(&self) -> Option<&StrokeSelection> {
        self.selection.as_deref()
    }

    #[must_use]
    pub const fn alpha_locked(&self) -> bool {
        self.alpha_locked
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StrokeCommitError {
    EmptySampleStream,
    TooManySamples,
    InvalidPhaseTransition,
    NonIncreasingSequence,
    DecreasingTimestamp,
    DeviceChanged,
    EraserModeChanged,
    AlphaLockedEraser,
    NonPremultipliedColor,
    BrushReplay(RoundBrushReplayError),
    NoAffectedTiles,
    CoordinateOutOfRange,
    TooManyAffectedTiles,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MaterializationError {
    Render(String),
    BeforeRootMismatch {
        expected: ContentRoot,
        actual: ContentRoot,
    },
    BrushReplay(RoundBrushReplayError),
    AffectedTilesChanged,
    InvalidInk(TileKey),
    TileSnapshot(TileSnapshotError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaterializedStroke {
    pub commit_id: StrokeCommitId,
    pub before_root: ContentRoot,
    pub after: TileSnapshot,
    pub changed_tiles: Vec<(TileKey, Option<ObjectHash>)>,
}

mod pixels;
pub use pixels::validate_ink_tile;

pub trait StrokeMaterializer {
    /// # Errors
    ///
    /// Returns an error when the before root or deterministic replay contract
    /// does not match the sealed commit.
    fn materialize(
        &self,
        commit: &StrokeCommit,
        before: &TileSnapshot,
    ) -> Result<MaterializedStroke, MaterializationError>;
}

fn validate_closed_samples(samples: &[StylusSample]) -> Result<(), StrokeCommitError> {
    if samples.len() > MAX_SAMPLES_PER_STROKE {
        return Err(StrokeCommitError::TooManySamples);
    }
    let Some((first, remaining)) = samples.split_first() else {
        return Err(StrokeCommitError::EmptySampleStream);
    };
    if first.phase != PointerPhase::Begin
        || samples.last().map(|sample| sample.phase) != Some(PointerPhase::End)
        || remaining
            .iter()
            .take(remaining.len().saturating_sub(1))
            .any(|sample| sample.phase != PointerPhase::Move)
    {
        return Err(StrokeCommitError::InvalidPhaseTransition);
    }
    for pair in samples.windows(2) {
        if pair[1].sequence <= pair[0].sequence {
            return Err(StrokeCommitError::NonIncreasingSequence);
        }
        if pair[1].timestamp_ns < pair[0].timestamp_ns {
            return Err(StrokeCommitError::DecreasingTimestamp);
        }
        if pair[1].device_id != pair[0].device_id {
            return Err(StrokeCommitError::DeviceChanged);
        }
        if pair[1].eraser != pair[0].eraser {
            return Err(StrokeCommitError::EraserModeChanged);
        }
    }
    Ok(())
}

fn affected_tile_keys(
    layer: LayerId,
    dabs: &[BrushDab],
) -> Result<BTreeSet<TileKey>, StrokeCommitError> {
    let tile_edge = i32::try_from(TILE_EDGE).expect("tile edge fits i32");
    let mut keys = BTreeSet::new();
    for dab in dabs {
        let radius = f64::from(dab.radius_px);
        let alpha = dab.opacity * dab.flow;
        if !radius.is_finite() || !alpha.is_finite() {
            return Err(StrokeCommitError::CoordinateOutOfRange);
        }
        if radius <= 0.0 || alpha <= 0.0 {
            continue;
        }
        let left = floor_to_i32(dab.center.x - radius)?;
        let top = floor_to_i32(dab.center.y - radius)?;
        let right_exclusive = ceil_to_i32(dab.center.x + radius)?;
        let bottom_exclusive = ceil_to_i32(dab.center.y + radius)?;
        if right_exclusive <= left || bottom_exclusive <= top {
            continue;
        }
        let min_tile_x = left.div_euclid(tile_edge);
        let min_tile_y = top.div_euclid(tile_edge);
        let max_tile_x = right_exclusive.saturating_sub(1).div_euclid(tile_edge);
        let max_tile_y = bottom_exclusive.saturating_sub(1).div_euclid(tile_edge);
        let width = i64::from(max_tile_x) - i64::from(min_tile_x) + 1;
        let height = i64::from(max_tile_y) - i64::from(min_tile_y) + 1;
        let tile_count = u64::try_from(width)
            .ok()
            .and_then(|width| {
                u64::try_from(height)
                    .ok()
                    .and_then(|height| width.checked_mul(height))
            })
            .ok_or(StrokeCommitError::TooManyAffectedTiles)?;
        if tile_count > MAX_AFFECTED_TILES_PER_STROKE {
            return Err(StrokeCommitError::TooManyAffectedTiles);
        }
        for y in min_tile_y..=max_tile_y {
            for x in min_tile_x..=max_tile_x {
                keys.insert(TileKey {
                    layer,
                    mip: 0,
                    x,
                    y,
                });
            }
        }
        if u64::try_from(keys.len()).unwrap_or(u64::MAX) > MAX_AFFECTED_TILES_PER_STROKE {
            return Err(StrokeCommitError::TooManyAffectedTiles);
        }
    }
    Ok(keys)
}

fn floor_to_i32(value: f64) -> Result<i32, StrokeCommitError> {
    bounded_f64_to_i32(value.floor())
}

fn ceil_to_i32(value: f64) -> Result<i32, StrokeCommitError> {
    bounded_f64_to_i32(value.ceil())
}

#[allow(clippy::cast_possible_truncation)]
fn bounded_f64_to_i32(value: f64) -> Result<i32, StrokeCommitError> {
    if !value.is_finite() || value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
        return Err(StrokeCommitError::CoordinateOutOfRange);
    }
    Ok(value as i32)
}

fn hash_commit(commit: &StrokeCommit) -> ObjectHash {
    let legacy = hash_legacy_commit(commit);
    if commit.alpha_locked() {
        ObjectHash::digest_tagged(b"nyatidraw-stroke-alpha-lock-v1", &legacy.0)
    } else {
        legacy
    }
}

fn hash_legacy_commit(commit: &StrokeCommit) -> ObjectHash {
    let mut payload = Vec::new();
    payload.extend_from_slice(&commit.parent_snapshot.0.to_le_bytes());
    payload.extend_from_slice(&commit.layer.0.to_le_bytes());
    payload.extend_from_slice(&commit.before_root.hash.0);
    payload.extend_from_slice(&commit.affected_tiles.min_x.to_le_bytes());
    payload.extend_from_slice(&commit.affected_tiles.min_y.to_le_bytes());
    payload.extend_from_slice(&commit.affected_tiles.max_x_exclusive.to_le_bytes());
    payload.extend_from_slice(&commit.affected_tiles.max_y_exclusive.to_le_bytes());
    let preset = commit.brush.preset;
    payload.extend_from_slice(&preset.id.0.to_le_bytes());
    payload.extend_from_slice(&preset.schema_version.to_le_bytes());
    payload.extend_from_slice(&preset.engine_version.to_le_bytes());
    payload.extend_from_slice(&preset.size_px.to_bits().to_le_bytes());
    payload.extend_from_slice(&preset.opacity.to_bits().to_le_bytes());
    payload.extend_from_slice(&preset.flow.to_bits().to_le_bytes());
    payload.extend_from_slice(&preset.spacing_ratio.to_bits().to_le_bytes());
    if preset.engine_version >= 2 {
        payload.extend_from_slice(&[
            u8::from(preset.size_pressure),
            u8::from(preset.opacity_pressure),
        ]);
        for value in [
            preset.size_min_ratio,
            preset.opacity_min_ratio,
            preset.hardness,
        ] {
            payload.extend_from_slice(&value.to_bits().to_le_bytes());
        }
    }
    if nyatidraw_brush::records_material(preset.engine_version) {
        payload.extend_from_slice(&preset.material.encode());
    }
    if let Some(grain_version) = nyatidraw_brush::pencil_grain_version(preset.engine_version) {
        payload.push(grain_version);
        payload.extend_from_slice(&nyatidraw_brush::PENCIL_PAPER_SEED.to_le_bytes());
    }
    payload.extend_from_slice(&commit.recorded.random_seed.to_le_bytes());
    payload.extend_from_slice(&commit.recorded.sample_count.to_le_bytes());
    payload.extend_from_slice(&commit.recorded.first_sample_sequence.to_le_bytes());
    payload.extend_from_slice(&commit.recorded.last_sample_sequence.to_le_bytes());
    if nyatidraw_brush::records_taper_scale(commit.recorded.brush_engine_version) {
        payload.extend_from_slice(&commit.recorded.taper_scale_milli.to_le_bytes());
    }
    payload.extend_from_slice(&commit.color.0);
    payload.extend_from_slice(
        &u64::try_from(commit.samples.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    for sample in commit.samples() {
        encode_sample(&mut payload, sample);
    }
    if let Some(selection) = commit.selection() {
        let origin = selection.origin();
        let fractional = !selection.is_binary();
        if origin != [0, 0] || fractional {
            payload.extend_from_slice(&origin[0].to_le_bytes());
            payload.extend_from_slice(&origin[1].to_le_bytes());
        }
        let [width, height] = selection.dimensions();
        payload.extend_from_slice(&width.to_le_bytes());
        payload.extend_from_slice(&height.to_le_bytes());
        if fractional {
            payload.extend_from_slice(selection.coverage_bytes());
        } else {
            payload.extend_from_slice(&selection.packed_bits());
        }
        ObjectHash::digest_tagged(
            if fractional {
                b"nyatidraw-stroke-commit-selected-v3"
            } else if origin == [0, 0] {
                b"nyatidraw-stroke-commit-selected-v1"
            } else {
                b"nyatidraw-stroke-commit-selected-v2"
            },
            &payload,
        )
    } else {
        ObjectHash::digest_tagged(b"nyatidraw-stroke-commit-v1", &payload)
    }
}

fn encode_sample(output: &mut Vec<u8>, sample: &StylusSample) {
    output.extend_from_slice(&sample.sequence.to_le_bytes());
    output.extend_from_slice(&sample.timestamp_ns.to_le_bytes());
    output.extend_from_slice(&sample.device_id.to_le_bytes());
    output.push(match sample.phase {
        PointerPhase::Begin => 0,
        PointerPhase::Move => 1,
        PointerPhase::End => 2,
        PointerPhase::Cancel => 3,
    });
    output.extend_from_slice(&sample.position_document.x.to_bits().to_le_bytes());
    output.extend_from_slice(&sample.position_document.y.to_bits().to_le_bytes());
    output.extend_from_slice(&sample.pressure.to_bits().to_le_bytes());
    encode_optional_pair(output, sample.tilt);
    encode_optional_f32(output, sample.twist_radians);
    encode_optional_f32(output, sample.tangential_pressure);
    output.extend_from_slice(&sample.buttons.0.to_le_bytes());
    output.push(u8::from(sample.eraser));
    output.extend_from_slice(&sample.viewport_revision.to_le_bytes());
}

fn encode_optional_pair(output: &mut Vec<u8>, value: Option<[f32; 2]>) {
    match value {
        Some([x, y]) => {
            output.push(1);
            output.extend_from_slice(&x.to_bits().to_le_bytes());
            output.extend_from_slice(&y.to_bits().to_le_bytes());
        }
        None => output.push(0),
    }
}

fn encode_optional_f32(output: &mut Vec<u8>, value: Option<f32>) {
    match value {
        Some(value) => {
            output.push(1);
            output.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        None => output.push(0),
    }
}
