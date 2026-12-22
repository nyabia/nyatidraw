use super::{
    MaterializationError, MaterializedStroke, StrokeCommit, StrokeSelection, TILE_BYTE_LEN,
    TILE_EDGE, TileKey, TileSnapshot,
};
use nyatidraw_tiles::TileObject;
use std::collections::BTreeSet;

static TRANSPARENT: [u8; TILE_BYTE_LEN] = [0; TILE_BYTE_LEN];

impl StrokeCommit {
    fn contains_tile(&self, key: TileKey) -> bool {
        self.affected_keys.binary_search(&key).is_ok() && self.in_selection_bounds(key)
    }

    fn in_selection_bounds(&self, key: TileKey) -> bool {
        let Some(mask) = self.selection() else {
            return true;
        };
        let (x, y) = key.pixel_origin();
        let [left, top] = mask.origin().map(i64::from);
        let [width, height] = mask.dimensions().map(i64::from);
        let edge = i64::from(TILE_EDGE);
        x < left + width && x + edge > left && y < top + height && y + edge > top
    }
}

impl MaterializedStroke {
    /// Accepts the complete unordered set of base-level tiles copied before a GPU stroke closed.
    ///
    /// # Errors
    /// Rejects a wrong parent, a missing or extraneous tile, and writes outside the brush target.
    pub fn from_gpu(
        commit: &StrokeCommit,
        before: &TileSnapshot,
        mut tiles: Vec<(TileKey, Vec<u8>)>,
    ) -> Result<Self, MaterializationError> {
        if before.root() != commit.before_root {
            return Err(MaterializationError::BeforeRootMismatch {
                expected: commit.before_root,
                actual: before.root(),
            });
        }
        tiles.sort_unstable_by_key(|(key, _)| *key);
        let expected = commit
            .affected_keys
            .iter()
            .copied()
            .filter(|key| commit.in_selection_bounds(*key));
        if !tiles.iter().map(|(key, _)| *key).eq(expected) {
            return Err(MaterializationError::AffectedTilesChanged);
        }
        tiles.retain(|(key, bytes)| {
            bytes.len() != TILE_BYTE_LEN
                || before.get(*key).map_or_else(
                    || bytes.iter().any(|byte| *byte != 0),
                    |old| old.pixels() != bytes.as_slice(),
                )
        });
        let mut changes = Vec::with_capacity(tiles.len());
        for (key, bytes) in &tiles {
            validate_ink_tile(
                before,
                *key,
                bytes,
                commit.selection(),
                commit.alpha_locked,
                commit.samples[0].eraser,
            )?;
            changes.push(*key);
        }
        let after = if changes.is_empty() {
            before.clone()
        } else {
            before
                .with_replacements(tiles)
                .map_err(MaterializationError::TileSnapshot)?
        };
        Ok(Self::with_changes(commit, after, changes))
    }

    /// Rebuilds the transition from content-addressed tiles already authenticated by storage.
    ///
    /// # Errors
    /// Rejects unrelated image or mask changes in a sealed image stroke.
    pub fn from_snapshot(
        commit: &StrokeCommit,
        before: &TileSnapshot,
        after: TileSnapshot,
    ) -> Result<Self, MaterializationError> {
        if before.root() != commit.before_root {
            return Err(MaterializationError::BeforeRootMismatch {
                expected: commit.before_root,
                actual: before.root(),
            });
        }
        if !before.coverage_iter().eq(after.coverage_iter()) {
            return Err(MaterializationError::AffectedTilesChanged);
        }
        let changed: BTreeSet<_> = before
            .iter()
            .chain(after.iter())
            .filter_map(|(key, _)| {
                (before.get(key).map(TileObject::hash) != after.get(key).map(TileObject::hash))
                    .then_some(key)
            })
            .collect();
        for &key in &changed {
            if !commit.contains_tile(key) {
                return Err(MaterializationError::AffectedTilesChanged);
            }
            let pixels = after
                .get(key)
                .map_or(TRANSPARENT.as_slice(), TileObject::pixels);
            validate_ink_tile(
                before,
                key,
                pixels,
                commit.selection(),
                commit.alpha_locked,
                commit.samples[0].eraser,
            )?;
        }
        Ok(Self::with_changes(commit, after, changed))
    }

    fn with_changes(
        commit: &StrokeCommit,
        after: TileSnapshot,
        keys: impl IntoIterator<Item = TileKey>,
    ) -> Self {
        let changed_tiles = keys
            .into_iter()
            .map(|key| (key, after.get(key).map(TileObject::hash)))
            .collect();
        Self {
            commit_id: commit.id,
            before_root: commit.before_root,
            after,
            changed_tiles,
        }
    }
}

/// Checks changed premultiplied artwork against the same constraints on every host.
///
/// # Errors
/// Rejects invalid dimensions, color, alpha or writes outside the active selection.
pub fn validate_ink_tile(
    before: &TileSnapshot,
    key: TileKey,
    bytes: &[u8],
    selection: Option<&StrokeSelection>,
    alpha_locked: bool,
    erase: bool,
) -> Result<(), MaterializationError> {
    let invalid = MaterializationError::InvalidInk(key);
    if key.mip != 0 || bytes.len() != TILE_BYTE_LEN {
        return Err(invalid);
    }
    let old = before.get(key).map(TileObject::pixels);
    let (ox, oy) = key.pixel_origin();
    for (index, pixel) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let alpha = pixel[3];
        if pixel[0] > alpha || pixel[1] > alpha || pixel[2] > alpha {
            return Err(invalid);
        }
        if alpha_locked || erase {
            let prior = old.map_or(0, |pixels| pixels[index * 4 + 3]);
            if alpha > prior || (alpha_locked && alpha != prior) {
                return Err(invalid);
            }
        }
        if let Some(mask) = selection {
            let prior = old.map_or(&[0; 4][..], |pixels| &pixels[index * 4..][..4]);
            if prior != pixel {
                let i = i64::try_from(index).map_err(|_| invalid.clone())?;
                let edge = i64::from(TILE_EDGE);
                let x = i32::try_from(ox + i % edge).map_err(|_| invalid.clone())?;
                let y = i32::try_from(oy + i / edge).map_err(|_| invalid.clone())?;
                if mask.coverage_signed(x, y) == 0 {
                    return Err(invalid);
                }
            }
        }
    }
    Ok(())
}
