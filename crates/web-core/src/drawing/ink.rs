use std::collections::BTreeMap;

use nyatidraw_api::BrushEffect;
use nyatidraw_brush::LiveDabLimits;
use nyatidraw_input::{PointerPhase, ViewportTransform};

use super::{
    ActiveStroke, MAX_DABS_PER_STROKE, MAX_DABS_PER_UPDATE, MAX_UPDATE_RASTER_WORK,
    MAX_UPDATE_TILES, path_error,
};
use crate::{
    BrushDab, CanvasUpdate, LayerId, MAX_RESIDENT_TILE_KEYS, StrokePoint, TILE_BYTE_LEN, TILE_EDGE,
    TileKey, TileSnapshot, WebDocument, WebError, within_resident_tile_budget,
};

/// Only settled dabs are appended to the stroke and charged to its readback.
#[derive(Debug)]
pub struct InkBatch {
    pub dabs: Vec<BrushDab>,
    /// While painting, replace the visible tail at the next frame even when no dab settled.
    pub preview_changed: bool,
}

/// Last sample per tile bounds both the update and the complete readback
/// without allocating a new set for each pointer sample.
pub(super) struct InkFootprint {
    keys: BTreeMap<TileKey, u64>,
    min: [i32; 2],
    max: [i32; 2],
}

impl InkFootprint {
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn new(stroke: &ActiveStroke) -> Self {
        let mut footprint = Self {
            keys: BTreeMap::new(),
            min: [i32::MIN; 2],
            max: [i32::MAX; 2],
        };
        if let Some(selection) = &stroke.selection {
            let origin = selection.origin().map(f64::from);
            let size = selection.dimensions();
            let tile = |pixel: f64| (pixel / f64::from(TILE_EDGE)).floor() as i32;
            footprint.min = origin.map(tile);
            footprint.max = std::array::from_fn(|i| tile(origin[i] + f64::from(size[i]) - 1.0));
        }
        footprint
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn admit(
        &mut self,
        layer: LayerId,
        sequence: u64,
        dabs: &[BrushDab],
    ) -> Result<(), WebError> {
        let mut work = 0.0;
        let mut count = 0;
        let edge = f64::from(TILE_EDGE);
        for dab in dabs {
            let radius = f64::from(dab.radius_px);
            let opacity = dab.opacity.clamp(0.0, 1.0) * dab.flow.clamp(0.0, 1.0);
            if !dab.center.x.is_finite()
                || !dab.center.y.is_finite()
                || !radius.is_finite()
                || radius <= 0.0
                || !opacity.is_finite()
                || opacity <= 0.0
            {
                continue;
            }
            work += (radius * 2.0 + 2.0).powi(2);
            if work > MAX_UPDATE_RASTER_WORK {
                return Err(WebError::LimitExceeded);
            }
            // Same half-open pixel bounds as the live renderer, including negative tiles.
            let range = |center: f64, axis: usize| {
                let min = ((center - radius).floor() / edge).floor() as i32;
                let max = (((center + radius).ceil() - 1.0) / edge).floor() as i32;
                min.max(self.min[axis])..=max.min(self.max[axis])
            };
            let columns = range(dab.center.x, 0);
            if columns.is_empty() {
                continue;
            }
            for y in range(dab.center.y, 1) {
                for x in columns.clone() {
                    let key = TileKey {
                        layer,
                        x,
                        y,
                        mip: 0,
                    };
                    if self.keys.insert(key, sequence) != Some(sequence) {
                        count += 1;
                        if count > MAX_UPDATE_TILES || self.keys.len() > MAX_RESIDENT_TILE_KEYS {
                            return Err(WebError::LimitExceeded);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl WebDocument {
    #[must_use]
    pub fn ink_effect(&self) -> Option<BrushEffect> {
        self.stroke.as_ref()?.effect
    }

    #[must_use]
    pub fn ink_mask(&self) -> Option<(nyatidraw_document::LayerMask, [u8; 4])> {
        let stroke = self.stroke.as_ref()?;
        Some((stroke.mask?, stroke.color))
    }

    /// Captures a stroke without modifying the document’s pixels.
    /// # Errors
    /// Rejects non-editable targets, invalid tool combinations and invalid samples.
    pub fn begin_ink(
        &mut self,
        point: StrokePoint,
        view: ViewportTransform,
    ) -> Result<InkBatch, WebError> {
        let dabs = self.capture_stroke(point, view.zoom)?;
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        stroke.ink = Some(InkFootprint::new(stroke));
        self.admit_ink(dabs, false)
    }

    /// # Errors
    /// Requires a live image stroke. Invalid or over-budget samples cancel it.
    pub fn move_ink(&mut self, point: StrokePoint) -> Result<InkBatch, WebError> {
        self.advance_ink(point, PointerPhase::Move)
    }

    /// Rebuilds the provisional dabs from the settled brush state once per frame.
    /// An empty result removes the previous preview.
    /// # Errors
    /// The host must roll the gesture back if the preview exceeds its work budget.
    pub fn preview_ink(&self, out: &mut Vec<BrushDab>) -> Result<(), WebError> {
        out.clear();
        let stroke = self
            .stroke
            .as_ref()
            .filter(|stroke| stroke.ink.is_some())
            .ok_or(WebError::NoStroke)?;
        let evaluation = &stroke.evaluation;
        let token = evaluation.token.as_ref().ok_or(WebError::NoStroke)?;
        let preview = evaluation.path.preview().map_err(path_error)?;
        let samples = preview.as_slice();
        let limits = LiveDabLimits {
            per_segment: u64::from(MAX_DABS_PER_UPDATE),
            per_stroke: MAX_DABS_PER_STROKE as u64,
        };
        if !self.evaluator.preview_dabs(token, samples, out, limits) {
            return Err(WebError::LimitExceeded);
        }
        if evaluation.last.phase == PointerPhase::Move {
            self.finish_smudge(samples.last().copied().unwrap_or(evaluation.last), out)?;
        }
        InkFootprint::new(stroke).admit(stroke.before.active, 1, out)
    }

    /// Closes input but holds the edit lock until `accept_ink` or `cancel_stroke`.
    /// # Errors
    /// Requires a live image stroke. Invalid or over-budget samples cancel it.
    pub fn end_ink(&mut self, point: StrokePoint) -> Result<InkBatch, WebError> {
        self.advance_ink(point, PointerPhase::End)
    }

    fn advance_ink(
        &mut self,
        point: StrokePoint,
        phase: PointerPhase,
    ) -> Result<InkBatch, WebError> {
        let stroke = self.stroke.as_ref().ok_or(WebError::NoStroke)?;
        if stroke.ink.is_none() || stroke.evaluation.token.is_none() {
            return Err(WebError::NoStroke);
        }
        let had_preview = stroke.evaluation.path.has_preview()
            || stroke
                .evaluation
                .token
                .as_ref()
                .is_some_and(|t| t.pending_dabs() != 0);
        let dabs = self.evaluate_next(point, phase).inspect_err(|_| {
            self.cancel_stroke();
        })?;
        self.admit_ink(dabs, had_preview)
    }

    fn admit_ink(&mut self, dabs: Vec<BrushDab>, had_preview: bool) -> Result<InkBatch, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        let preview_changed = stroke
            .evaluation
            .token
            .as_ref()
            .is_some_and(|t| t.pending_dabs() != 0)
            || stroke.evaluation.last.phase == PointerPhase::Move
                && (had_preview
                    || stroke.evaluation.path.has_preview()
                    || stroke.effect == Some(BrushEffect::Smudge));
        stroke
            .admit_work(&dabs)
            .and_then(|()| {
                let ink = stroke.ink.as_mut().ok_or(WebError::NoStroke)?;
                ink.admit(stroke.before.active, stroke.evaluation.last.sequence, &dabs)
            })
            .inspect_err(|_| {
                self.cancel_stroke();
            })?;
        Ok(InkBatch {
            dabs,
            preview_changed,
        })
    }

    /// Adopts the completed renderer readback as one undo step, excluding no-ops.
    /// Supply every binned tile exactly once, even unchanged and transparent tiles.
    /// The host must discard callbacks from previous gesture generations before
    /// calling this method; raw bytes do not encode a gesture ID.
    /// # Errors
    /// Rejects out-of-phase results. Invalid or over-budget readback cancels
    /// the pending stroke without publishing any part of it.
    pub fn accept_ink(&mut self, tiles: Vec<(TileKey, Vec<u8>)>) -> Result<CanvasUpdate, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        if stroke.evaluation.token.is_some() || stroke.ink.is_none() {
            return Err(WebError::NoStroke);
        }
        let result = stroke.readback(tiles);
        let next = result.inspect_err(|_| {
            self.cancel_stroke();
        })?;
        let Some(next) = next else {
            return Ok(self.cancel_stroke());
        };
        self.artwork.tiles = next;
        self.end_active_stroke()
    }
}

impl ActiveStroke {
    pub(super) fn admit_work(&mut self, dabs: &[BrushDab]) -> Result<(), WebError> {
        if self.mask.is_some() {
            self.mask_work.admit(dabs).map_err(|_|WebError::EditRejected(
                "마스크 획의 작업 한도를 넘어 현재 선을 취소했습니다. 더 짧게 나누어 그려주세요.".into()
            ))?;
        }
        if self.effect.is_some() {
            self.wet_work
                .admit(self.before.active, dabs)
                .map_err(|_| WebError::LimitExceeded)?;
        }
        Ok(())
    }

    fn readback(
        &mut self,
        mut tiles: Vec<(TileKey, Vec<u8>)>,
    ) -> Result<Option<TileSnapshot>, WebError> {
        if tiles.len() > MAX_RESIDENT_TILE_KEYS {
            return Err(WebError::LimitExceeded);
        }
        let keys = &mut self.ink.as_mut().ok_or(WebError::NoStroke)?.keys;
        if tiles.len() != keys.len() {
            return Err(WebError::InvalidPixels);
        }
        let before = &self.before.tiles;
        let expected_bytes = if self.mask.is_some() {
            nyatidraw_tiles::COVERAGE_TILE_BYTE_LEN
        } else {
            TILE_BYTE_LEN
        };
        for (key, bytes) in &tiles {
            // Removing also detects duplicate unchanged or transparent entries.
            if keys.remove(key).is_none() || bytes.len() != expected_bytes {
                return Err(WebError::InvalidPixels);
            }
        }
        if let Some(mask) = self.mask {
            let next = nyatidraw_paint_cpu::apply_rendered_mask(
                before,
                self.before.active,
                mask,
                self.selection.as_deref(),
                tiles,
            )
            .map_err(|_| WebError::InvalidPixels)?;
            if !within_resident_tile_budget(&next) {
                return Err(WebError::LimitExceeded);
            }
            return Ok((next.root() != before.root()).then_some(next));
        }
        tiles.retain(|(key, bytes)| match before.get(*key) {
            Some(old) => old.pixels() != bytes.as_slice(),
            None => bytes.iter().any(|&byte| byte != 0),
        });
        if tiles.is_empty() {
            return Ok(None);
        }
        for (key, bytes) in &tiles {
            nyatidraw_stroke::validate_ink_tile(
                before,
                *key,
                bytes,
                self.selection.as_deref(),
                self.alpha_locked,
                self.erase,
            )
            .map_err(|_| WebError::InvalidPixels)?;
        }
        let next = before
            .with_replacements(tiles)
            .map_err(|_| WebError::InvalidPixels)?;
        if !within_resident_tile_budget(&next) {
            return Err(WebError::LimitExceeded);
        }
        Ok(Some(next))
    }
}
