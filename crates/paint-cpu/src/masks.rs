use std::collections::BTreeMap;

use nyatidraw_api::MaskId;
use nyatidraw_brush::BrushDab;
use nyatidraw_document::LayerMask;
use nyatidraw_tiles::{COVERAGE_TILE_BYTE_LEN, CoverageTileKey, TILE_EDGE, TileSnapshot};

use crate::{EditError, EditLimits, PremultipliedRgba8, SelectionMask};

#[must_use]
#[allow(
    clippy::missing_panics_doc,
    reason = "byte products are bounded by 255 squared"
)]
pub fn apply_mask_pixel(
    snapshot: &TileSnapshot,
    mask: Option<LayerMask>,
    point: [i32; 2],
    pixel: [u8; 4],
) -> [u8; 4] {
    let Some(mask) = mask.filter(|mask| mask.enabled) else {
        return pixel;
    };
    let coverage = u32::from(snapshot.coverage_at(mask.id, mask.default_coverage, point));
    pixel.map(|channel| {
        u8::try_from((u32::from(channel) * coverage + 127) / 255).expect("coverage is bounded")
    })
}

/// Creates a default-hidden mask without modifying the image plane.
/// # Errors
/// Rejects unbounded selection extents before allocating coverage tiles.
#[allow(
    clippy::missing_panics_doc,
    reason = "signed remainders are bounded tile offsets and entries are inserted first"
)]
pub fn mask_from_selection(
    snapshot: &TileSnapshot,
    mask: MaskId,
    selection: &SelectionMask,
    limits: EditLimits,
) -> Result<TileSnapshot, EditError> {
    let limits = limits.bounded();
    let (origin, size) = selection.bounds_signed().ok_or(EditError::InvalidMask)?;
    let pixels = u64::from(size[0]) * u64::from(size[1]);
    if pixels > limits.max_pixels {
        return Err(EditError::LimitExceeded);
    }
    let mut tiles = BTreeMap::new();
    for y in 0..size[1] {
        for x in 0..size[0] {
            let point = [
                i64::from(origin[0]) + i64::from(x),
                i64::from(origin[1]) + i64::from(y),
            ];
            let point = [
                i32::try_from(point[0]).map_err(|_| EditError::CoordinateOutOfRange)?,
                i32::try_from(point[1]).map_err(|_| EditError::CoordinateOutOfRange)?,
            ];
            let coverage = selection.coverage_signed(point[0], point[1]);
            if coverage == 0 {
                continue;
            }
            let key = CoverageTileKey::from_pixel(mask, 128, point[0], point[1]);
            if !tiles.contains_key(&key) {
                check_workspace(tiles.len() + 1, snapshot.total_len(), limits)?;
                tiles.insert(key, vec![0; COVERAGE_TILE_BYTE_LEN]);
            }
            let index = usize::try_from(point[1].rem_euclid(128) * 128 + point[0].rem_euclid(128))
                .expect("tile offset");
            tiles.get_mut(&key).expect("inserted")[index] = coverage;
        }
    }
    snapshot
        .with_coverage_replacements(tiles)
        .map_err(EditError::Tiles)
}

pub(super) fn check_workspace(
    changed: usize,
    resident: usize,
    limits: EditLimits,
) -> Result<(), EditError> {
    let bytes = (changed as u64)
        .saturating_mul((COVERAGE_TILE_BYTE_LEN * 2 + 256) as u64)
        .saturating_add((resident as u64).saturating_mul(256))
        .saturating_add((COVERAGE_TILE_BYTE_LEN * 4) as u64);
    if bytes > limits.max_workspace_bytes {
        Err(EditError::LimitExceeded)
    } else {
        Ok(())
    }
}

/// Cumulative admission for live and isolated mask rendering.
#[derive(Clone, Copy, Debug)]
pub struct MaskStrokeBudget {
    used: u64,
    maximum: u64,
}

impl Default for MaskStrokeBudget {
    fn default() -> Self {
        Self::new(EditLimits::default())
    }
}

impl MaskStrokeBudget {
    #[must_use]
    pub fn new(limits: EditLimits) -> Self {
        Self {
            used: 0,
            maximum: limits.bounded().max_filter_work,
        }
    }

    /// Checks a batch before accepting any of its dabs. Rejection leaves the budget unchanged.
    /// # Errors
    /// Rejects invalid coordinates or cumulative work exceeding the stroke budget.
    pub fn admit(&mut self, dabs: &[BrushDab]) -> Result<(), EditError> {
        let mut next = self.used;
        for dab in dabs {
            next = next
                .checked_add(mask_dab_work(dab)?)
                .ok_or(EditError::LimitExceeded)?;
            if next > self.maximum {
                return Err(EditError::LimitExceeded);
            }
        }
        self.used = next;
        Ok(())
    }
}

fn mask_dab_work(dab: &BrushDab) -> Result<u64, EditError> {
    let radius = f64::from(dab.radius_px);
    let min = [dab.center.x - radius, dab.center.y - radius];
    let max = [dab.center.x + radius, dab.center.y + radius];
    if min.into_iter().chain(max).any(|value| {
        !value.is_finite() || value < f64::from(i32::MIN) || value > f64::from(i32::MAX)
    }) {
        return Err(EditError::CoordinateOutOfRange);
    }
    #[allow(clippy::cast_possible_truncation)]
    let first = min.map(|value| (value.floor() as i32).div_euclid(128));
    #[allow(clippy::cast_possible_truncation)]
    let last = max.map(|value| (value.ceil() as i32).div_euclid(128));
    let count = u64::try_from(i64::from(last[0]) - i64::from(first[0]) + 1)
        .map_err(|_| EditError::LimitExceeded)?
        .checked_mul(
            u64::try_from(i64::from(last[1]) - i64::from(first[1]) + 1)
                .map_err(|_| EditError::LimitExceeded)?,
        )
        .ok_or(EditError::LimitExceeded)?;
    let work = count
        .checked_mul(u64::from(TILE_EDGE).pow(2))
        .ok_or(EditError::LimitExceeded)?;
    Ok(work)
}

/// Merges only changed GPU coverage while protecting the image and unselected pixels.
///
/// # Errors
/// Rejects wrong layers, malformed mask tiles and writes outside the selection.
pub fn apply_rendered_mask(
    snapshot: &TileSnapshot,
    layer: nyatidraw_api::LayerId,
    mask: LayerMask,
    selection: Option<&SelectionMask>,
    tiles: Vec<(nyatidraw_tiles::TileKey, Vec<u8>)>,
) -> Result<TileSnapshot, EditError> {
    check_workspace(tiles.len(), snapshot.total_len(), EditLimits::default())?;
    let mut changes = Vec::with_capacity(tiles.len());
    for (key, bytes) in tiles {
        if key.layer != layer || key.mip != 0 || bytes.len() != COVERAGE_TILE_BYTE_LEN {
            return Err(EditError::InvalidMask);
        }
        let target = CoverageTileKey {
            mask: mask.id,
            mip: 0,
            x: key.x,
            y: key.y,
        };
        let prior = snapshot
            .get_coverage(target)
            .map(nyatidraw_tiles::CoverageTileObject::pixels);
        if prior.map_or_else(
            || bytes.iter().all(|&v| v == mask.default_coverage),
            |old| old == bytes,
        ) {
            continue;
        }
        if let Some(selection) = selection {
            let (ox, oy) = key.pixel_origin();
            let edge = i64::from(TILE_EDGE);
            for (i, &v) in bytes.iter().enumerate() {
                if prior.map_or(mask.default_coverage, |p| p[i]) == v {
                    continue;
                }
                let i = i64::try_from(i).map_err(|_| EditError::InvalidMask)?;
                let x = i32::try_from(ox + i % edge).map_err(|_| EditError::InvalidMask)?;
                let y = i32::try_from(oy + i / edge).map_err(|_| EditError::InvalidMask)?;
                if selection.coverage_signed(x, y) == 0 {
                    return Err(EditError::InvalidMask);
                }
            }
        }
        changes.push((target, bytes));
    }
    snapshot
        .with_coverage_replacements(changes)
        .map_err(EditError::Tiles)
}

pub(super) fn mask_gray(color: PremultipliedRgba8) -> PremultipliedRgba8 {
    let [luma, alpha] = nyatidraw_tiles::color::mask_luminance(color.0);
    PremultipliedRgba8([luma, luma, luma, alpha])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_mask_batches_cannot_bypass_the_limit_or_partially_admit_a_rejected_batch() {
        for center in [[32.0, 32.0], [-128.0, -128.0], [128.0, 32.0]] {
            let dab = BrushDab {
                center: nyatidraw_input::Point {
                    x: center[0],
                    y: center[1],
                },
                radius_px: 1.0,
                opacity: 1.0,
                flow: 1.0,
                hardness: 1.0,
                surface: nyatidraw_brush::DabSurface::Smooth,
            };
            let work = mask_dab_work(&dab).unwrap();
            for maximum in [work * 2 - 1, work * 2, work * 2 + 1] {
                let limits = EditLimits {
                    max_filter_work: maximum,
                    ..Default::default()
                };
                let mut split = MaskStrokeBudget::new(limits);
                split.admit(&[dab]).unwrap();
                let before = split.used;
                let second = split.admit(&[dab]);
                let combined = MaskStrokeBudget::new(limits).admit(&[dab, dab]);
                assert_eq!(second.is_ok(), combined.is_ok());
                if second.is_err() {
                    assert_eq!(split.used, before);
                }
                let used = split.used;
                assert!(split.admit(&[dab, dab]).is_err());
                assert_eq!(
                    split.used, used,
                    "a rejected batch must not partially consume admission"
                );
            }
        }
    }
}
