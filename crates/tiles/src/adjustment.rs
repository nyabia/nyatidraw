use crate::{TILE_EDGE, TileKey, TileSnapshot};
use nyatidraw_api::{ColorAdjustment, LayerId};
use std::collections::BTreeSet;

const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const EDGE: i64 = TILE_EDGE as i64;

/// Ordered, complete transfer set shared by preview and commit. Selection limits
/// writes; the filter still reads its neighbors outside the selection plane.
/// # Errors
/// Rejects invalid adjustments, unsupported mips, coordinate or edit-budget overflow.
pub fn adjustment_tiles(
    source: &TileSnapshot,
    target: LayerId,
    alpha_locked: bool,
    selection_rect: Option<([i32; 2], [u32; 2])>,
    adjustment: ColorAdjustment,
) -> Result<Vec<TileKey>, String> {
    if !adjustment.is_valid() {
        return Err("Invalid adjustment".into());
    }
    let selected = if let Some((origin, size)) = selection_rect {
        let [x, y] = origin.map(i64::from);
        let [w, h] = size.map(i64::from);
        if size.contains(&0)
            || u64::from(size[0]) * u64::from(size[1]) > MAX_PIXELS
            || i32::try_from(x + w - 1).is_err()
            || i32::try_from(y + h - 1).is_err()
        {
            return Err("Invalid adjustment selection".into());
        }
        Some([x, y, x + w, y + h])
    } else {
        None
    };
    if adjustment.is_identity() {
        return Ok(Vec::new());
    }
    if alpha_locked
        && matches!(
            adjustment.filter,
            nyatidraw_api::ImageFilter::PixelOutline { .. }
        )
    {
        return Err("알파 잠금을 해제한 뒤 픽셀 외곽선을 적용하세요.".into());
    }
    let radius = if alpha_locked {
        0
    } else {
        i64::from(adjustment.output_radius())
    };
    let mut keys = BTreeSet::new();
    for (key, tile) in source.iter().filter(|(key, _)| key.layer == target) {
        if key.mip != 0 {
            return Err("Unsupported adjustment mip".into());
        }
        let (x, y) = key.pixel_origin();
        if selected.is_some_and(|[l, t, r, b]| {
            x - radius >= r || y - radius >= b || x + EDGE + radius <= l || y + EDGE + radius <= t
        }) {
            continue;
        }
        let [left, top, right, bottom] = if radius == 0 {
            [0, 0, EDGE, EDGE]
        } else if let Some(ink) = tile.ink_bounds() {
            ink.map(i64::from)
        } else {
            continue;
        };
        let mut min = [x + left - radius, y + top - radius];
        let mut end = [x + right + radius, y + bottom + radius];
        if let Some([l, t, r, b]) = selected {
            min = [min[0].max(l), min[1].max(t)];
            end = [end[0].min(r), end[1].min(b)];
        }
        if min[0] >= end[0] || min[1] >= end[1] {
            continue;
        }
        let to_tile = |v| {
            i32::try_from(v)
                .map(|px| px.div_euclid(TILE_EDGE.cast_signed()))
                .map_err(|_| "Adjustment outside signed pixel coordinates")
        };
        for y in to_tile(min[1])?..=to_tile(end[1] - 1)? {
            for x in to_tile(min[0])?..=to_tile(end[0] - 1)? {
                keys.insert(TileKey { x, y, ..key });
            }
        }
        if keys.len() as u64 * EDGE.unsigned_abs().pow(2) > MAX_PIXELS {
            return Err("Adjustment exceeds the 16 MP tile budget".into());
        }
    }
    Ok(keys.into_iter().collect())
}
