use super::{LayerId, ObjectHash, TILE_EDGE, TILE_EDGE_USIZE, TileKey, TileObject, TileSnapshot};

impl TileObject {
    /// Bounds of nonzero alpha in tile coordinates. The upper edges are exclusive.
    #[must_use]
    pub fn ink_bounds(&self) -> Option<[u32; 4]> {
        *self.bounds.get_or_init(|| self.scan_alpha([TILE_EDGE; 2]))
    }

    fn clipped_ink_bounds(&self, size: [u32; 2]) -> Option<[u32; 4]> {
        let full = self.ink_bounds()?;
        if full[2] <= size[0] && full[3] <= size[1] {
            Some(full)
        } else if full[0] >= size[0] || full[1] >= size[1] {
            None
        } else {
            self.scan_alpha(size)
        }
    }

    fn scan_alpha(&self, [width, height]: [u32; 2]) -> Option<[u32; 4]> {
        let mut bounds = [width, height, 0, 0];
        for (y, row) in (0..height).zip(self.pixels().as_chunks::<{ TILE_EDGE_USIZE * 4 }>().0) {
            let mut pixels = row[..width as usize * 4].as_chunks::<4>().0.iter();
            let Some(first) = pixels.clone().position(|p| p[3] != 0) else {
                continue;
            };
            let last = pixels.rposition(|p| p[3] != 0)?;
            bounds[0] = bounds[0].min(u32::try_from(first).ok()?);
            bounds[1] = bounds[1].min(y);
            bounds[2] = bounds[2].max(u32::try_from(last).ok()? + 1);
            bounds[3] = y + 1;
        }
        (bounds[2] != 0).then_some(bounds)
    }
}

impl TileSnapshot {
    /// Finite-page image crop and cache identity for a raster row, before layer effects.
    /// Off-page pixels in a partial edge tile must never enlarge the crop.
    #[must_use]
    pub fn layer_crop(&self, layer: LayerId, [width, height]: [u32; 2]) -> ([u32; 4], ObjectHash) {
        let mut bounds = [width, height, 0, 0];
        let mut version = blake3::Hasher::new();
        let key = |x, y| TileKey {
            layer,
            mip: 0,
            x,
            y,
        };
        let origin = |tile| u32::try_from(tile).ok()?.checked_mul(TILE_EDGE);
        for (key, tile) in self.tiles.range(key(0, 0)..=key(i32::MAX, i32::MAX)) {
            let Some(x) = origin(key.x).filter(|&v| v < width) else {
                continue;
            };
            let Some(y) = origin(key.y).filter(|&v| v < height) else {
                continue;
            };
            let size = [(width - x).min(TILE_EDGE), (height - y).min(TILE_EDGE)];
            let Some([left, top, right, bottom]) = tile.clipped_ink_bounds(size) else {
                continue;
            };
            version.update(&x.to_le_bytes());
            version.update(&y.to_le_bytes());
            version.update(&tile.hash().0);
            bounds[0] = bounds[0].min(x + left);
            bounds[1] = bounds[1].min(y + top);
            bounds[2] = bounds[2].max(x + right);
            bounds[3] = bounds[3].max(y + bottom);
        }
        let [x, y, right, bottom] = bounds;
        let region = if right == 0 {
            [0, 0, width, height]
        } else {
            [x, y, right - x, bottom - y]
        };
        (region, ObjectHash(*version.finalize().as_bytes()))
    }
}
