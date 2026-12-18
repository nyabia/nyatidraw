//! Bounds the GPU work and signed coordinates of image-only brush effects.
use crate::EditError;
use nyatidraw_api::{DrawingTool, LayerId};
use nyatidraw_brush::BrushDab;
use nyatidraw_input::Point;
use nyatidraw_tiles::{TILE_EDGE, TileKey};
use std::collections::BTreeSet;

const EDGE: i32 = TILE_EDGE.cast_signed();
const MAX_TILES: usize = 1024;
const MAX_WORK: u64 = 256 * 1024 * 1024;
#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Rect {
    #[allow(clippy::cast_possible_truncation)]
    fn dab(dab: BrushDab) -> Result<Self, EditError> {
        let radius = f64::from(dab.radius_px);
        let maximum = f64::from(DrawingTool::Brush.max_size_tenths()) / 20.0;
        if !(0.0..=maximum).contains(&radius) {
            return Err(EditError::InvalidPaint);
        }
        // Reserve a source halo, including the preceding contact at a different pressure.
        let margin = maximum + 52.0;
        let range = (f64::from(i32::MIN) + margin)..=(f64::from(i32::MAX) - margin);
        let Point { x, y } = dab.center;
        if !range.contains(&x) || !range.contains(&y) {
            return Err(EditError::CoordinateOutOfRange);
        }
        Ok(Self {
            left: (x - radius).floor() as i32,
            top: (y - radius).floor() as i32,
            right: (x + radius).ceil() as i32,
            bottom: (y + radius).ceil() as i32,
        })
    }

    fn width(self) -> usize {
        (self.right - self.left).unsigned_abs() as usize
    }

    fn height(self) -> usize {
        (self.bottom - self.top).unsigned_abs() as usize
    }

    fn tiles(self, layer: LayerId) -> impl Iterator<Item = TileKey> {
        let first = TileKey::from_pixel(layer, EDGE, self.left, self.top);
        let last = TileKey::from_pixel(layer, EDGE, self.right - 1, self.bottom - 1);
        (first.y..=last.y)
            .flat_map(move |y| (first.x..=last.x).map(move |x| TileKey { x, y, ..first }))
    }
}

#[derive(Default)]
pub struct WetBudget {
    work: u64,
    tiles: BTreeSet<TileKey>,
}

impl WetBudget {
    /// # Errors
    /// Discard the entire gesture on an invalid contact or excessive replay work.
    pub fn admit(&mut self, layer: LayerId, dabs: &[BrushDab]) -> Result<(), EditError> {
        for &dab in dabs {
            let rect = Rect::dab(dab)?;
            if dab.radius_px == 0.0 || dab.opacity * dab.flow <= 0.0 {
                continue;
            }
            self.work += (rect.width() * rect.height()) as u64;
            if self.work > MAX_WORK {
                return Err(EditError::LimitExceeded);
            }
            for key in rect.tiles(layer) {
                self.tiles.insert(key);
                if self.tiles.len() > MAX_TILES {
                    return Err(EditError::LimitExceeded);
                }
            }
        }
        Ok(())
    }
}
