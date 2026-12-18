use std::collections::BTreeMap;

use nyatidraw_api::BrushEffect;
use nyatidraw_input::{PointerPhase, ViewportTransform};

use super::{ActiveStroke, MAX_UPDATE_RASTER_WORK, MAX_UPDATE_TILES, grid_view_for};
use crate::{
    BrushDab, CanvasUpdate, LayerId, MAX_RESIDENT_TILE_KEYS, StrokePoint, TILE_BYTE_LEN, TILE_EDGE,
    TileKey, TileSnapshot, WebDocument, WebError, within_resident_tile_budget,
};

/// Ordered renderer input. When `replace` is true, start again from the artwork
/// at Begin, not from the current live preview.
#[derive(Debug)]
pub struct InkBatch {
    pub dabs: Vec<BrushDab>,
    pub replace: bool,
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

    /// Captures a stroke without modifying the document's pixels. The host must
    /// retain the same mouse grid view or invalidate it before Move and End.
    /// # Errors
    /// Rejects non-editable targets, invalid tool combinations and invalid samples.
    pub fn begin_ink(
        &mut self,
        point: StrokePoint,
        view: ViewportTransform,
        mouse_grid: bool,
    ) -> Result<InkBatch, WebError> {
        let grid = if mouse_grid {
            grid_view_for(view)
        } else {
            None
        };
        let dabs = self.capture_stroke(point, view.zoom, grid)?;
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        stroke.ink = Some(InkFootprint::new(stroke));
        self.admit_ink(dabs)
    }

    /// # Errors
    /// Requires a live image stroke. Invalid or over-budget samples cancel it.
    pub fn move_ink(&mut self, point: StrokePoint) -> Result<InkBatch, WebError> {
        self.advance_ink(point, PointerPhase::Move)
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
        if phase == PointerPhase::End
            && let Some(dabs) = self.grid_dabs(point)
        {
            // A refinement that exceeds the batch budget is optional. Keep the
            // unmodified live evaluator and footprint for the ordinary endpoint.
            let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
            let mut replay = InkFootprint::new(stroke);
            if replay.admit(stroke.before.active, 1, &dabs).is_ok() {
                stroke.evaluation.token = None;
                stroke.ink = Some(replay);
                return Ok(InkBatch {
                    dabs,
                    replace: true,
                });
            }
        }
        let dabs = self.evaluate_next(point, phase).inspect_err(|_| {
            self.cancel_stroke();
        })?;
        self.admit_ink(dabs)
    }

    fn admit_ink(&mut self, dabs: Vec<BrushDab>) -> Result<InkBatch, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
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
            replace: false,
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
        self.end_active_stroke(None)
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
