//! The renderer keeps previews. Only confirmed GPU tiles enter the document.
use crate::transform::{TransformError, TransformStore};
use nyatidraw_api::{
    ColorAdjustment, ColorAdjustmentCommand, ColorAdjustmentProjection, LayerId, SnapshotId,
};
use nyatidraw_document::LayerTree;
use nyatidraw_paint_cpu::SelectionMask;
use nyatidraw_stroke::validate_ink_tile;
use nyatidraw_tiles::{TileKey, TileSnapshot, adjustment_tiles};
use std::sync::Arc;

#[derive(Default)]
pub struct ColorAdjustmentSession {
    draft: Option<Draft>,
    generation: u64,
}

struct Draft {
    snapshot: SnapshotId,
    original: TileSnapshot,
    tree: LayerTree,
    selection: Option<Arc<SelectionMask>>,
    projection: ColorAdjustmentProjection,
}

pub struct ColorAdjustmentOutcome {
    pub tiles: TileSnapshot,
    pub projection: Option<ColorAdjustmentProjection>,
    pub committed: bool,
    pub changed: Vec<TileKey>,
}

fn rejected(error: impl std::fmt::Debug) -> TransformError {
    TransformError::Rejected(format!("Color correction: {error:?}"))
}

impl ColorAdjustmentSession {
    #[must_use]
    pub fn projection(&self) -> Option<&ColorAdjustmentProjection> {
        self.draft.as_ref().map(|draft| &draft.projection)
    }

    #[must_use]
    pub fn target(&self) -> Option<LayerId> {
        self.draft.as_ref().map(|draft| draft.projection.target)
    }

    pub fn invalidate_preview(&mut self) {
        if let Some(draft) = &mut self.draft {
            draft.projection.can_commit = false;
        }
    }

    /// # Errors
    /// Rejects stale sources/generations, failed previews, or failed durable commits.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        clippy::needless_pass_by_value
    )]
    pub fn execute(
        &mut self,
        command: ColorAdjustmentCommand,
        target: LayerId,
        tree: &LayerTree,
        selection: &Option<Arc<SelectionMask>>,
        store: &mut dyn TransformStore,
        next_id: &mut u128,
        confirmed_tiles: Option<Vec<(TileKey, Vec<u8>)>>,
    ) -> Result<ColorAdjustmentOutcome, TransformError> {
        match command {
            ColorAdjustmentCommand::Begin | ColorAdjustmentCommand::BeginLayer(_) => {
                let target = match command {
                    ColorAdjustmentCommand::BeginLayer(layer) => layer,
                    _ => target,
                };
                if self.draft.is_some() {
                    return Err(rejected("AlreadyAdjusting"));
                }
                let original = store.tiles().clone();
                if tree.raster(target).is_none_or(|layer| layer.locked) {
                    return Err(rejected("MissingOrLockedLayer"));
                }
                self.generation = self
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| rejected("GenerationExhausted"))?;
                self.draft = Some(Draft {
                    snapshot: store.current_snapshot(),
                    original,
                    tree: tree.clone(),
                    selection: selection.clone(),
                    projection: ColorAdjustmentProjection {
                        target,
                        generation: self.generation,
                        adjustment: ColorAdjustment::default(),
                        can_commit: true,
                    },
                });
            }
            ColorAdjustmentCommand::Preview(adjustment) => {
                let draft = self
                    .draft
                    .as_mut()
                    .ok_or_else(|| rejected("NoAdjustment"))?;
                draft.projection.can_commit = false;
                draft.guard(tree, selection, store)?;
                if !adjustment.is_valid() {
                    return Err(rejected("InvalidAdjustment"));
                }
                self.generation = self
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| rejected("GenerationExhausted"))?;
                draft.projection = ColorAdjustmentProjection {
                    target: draft.projection.target,
                    generation: self.generation,
                    adjustment,
                    can_commit: true,
                };
            }
            ColorAdjustmentCommand::Commit { generation } => {
                let draft = self
                    .draft
                    .as_ref()
                    .ok_or_else(|| rejected("NoAdjustment"))?;
                draft.guard(tree, selection, store)?;
                if !draft.projection.can_commit || generation != draft.projection.generation {
                    return Err(rejected("StalePreview"));
                }
                let (tiles, changed) = draft.confirm(confirmed_tiles)?;
                if !changed.is_empty() {
                    store
                        .validate_preview(&tiles, tree)
                        .map_err(TransformError::Rejected)?;
                    let next = next_id
                        .checked_add(1)
                        .ok_or_else(|| rejected("IdentifierExhausted"))?;
                    store
                        .commit(*next_id, tiles.clone(), tree)
                        .map_err(TransformError::Fatal)?;
                    *next_id = next;
                }
                let outcome = ColorAdjustmentOutcome {
                    tiles,
                    projection: None,
                    committed: !changed.is_empty(),
                    changed,
                };
                self.draft = None;
                return Ok(outcome);
            }
            ColorAdjustmentCommand::Cancel => {
                let draft = self
                    .draft
                    .as_ref()
                    .ok_or_else(|| rejected("NoAdjustment"))?;
                draft.guard(tree, selection, store)?;
                let outcome = ColorAdjustmentOutcome {
                    tiles: draft.original.clone(),
                    projection: None,
                    committed: false,
                    changed: Vec::new(),
                };
                self.draft = None;
                return Ok(outcome);
            }
        }
        let draft = self
            .draft
            .as_ref()
            .ok_or_else(|| rejected("NoAdjustment"))?;
        Ok(ColorAdjustmentOutcome {
            tiles: draft.original.clone(),
            projection: Some(draft.projection.clone()),
            committed: false,
            changed: Vec::new(),
        })
    }
}

impl Draft {
    fn confirm(
        &self,
        tiles: Option<Vec<(TileKey, Vec<u8>)>>,
    ) -> Result<(TileSnapshot, Vec<TileKey>), TransformError> {
        let adjustment = self.projection.adjustment;
        if adjustment == ColorAdjustment::default() {
            return if tiles.is_none_or(|readback| readback.is_empty()) {
                Ok((self.original.clone(), Vec::new()))
            } else {
                Err(rejected("UnexpectedReadback"))
            };
        }
        let mut tiles = tiles.ok_or_else(|| rejected("MissingGpuReadback"))?;
        let target = self.projection.target;
        let layer = self
            .tree
            .raster(target)
            .ok_or_else(|| rejected("MissingLayer"))?;
        let selection = self.selection.as_deref();
        let expected = adjustment_tiles(
            &self.original,
            target,
            layer.alpha_locked,
            selection.map(|mask| (mask.origin(), mask.dimensions())),
            adjustment,
        )
        .map_err(TransformError::Rejected)?;
        tiles.sort_unstable_by_key(|(key, _)| *key);
        if tiles.iter().map(|(key, _)| *key).ne(expected) {
            return Err(rejected("IncompleteGpuReadback"));
        }
        tiles.retain(|(key, pixels)| {
            self.original.get(*key).map_or_else(
                || pixels.len() != nyatidraw_tiles::TILE_BYTE_LEN || pixels.iter().any(|&v| v != 0),
                |old| old.pixels() != pixels,
            )
        });
        if tiles.is_empty() {
            return Ok((self.original.clone(), Vec::new()));
        }
        for (key, bytes) in &tiles {
            validate_ink_tile(
                &self.original,
                *key,
                bytes,
                selection,
                layer.alpha_locked || adjustment.blur_radius_px == 0,
                false,
            )
            .map_err(rejected)?;
        }
        let changed = tiles.iter().map(|(key, _)| *key).collect();
        let snapshot = self.original.with_replacements(tiles).map_err(rejected)?;
        Ok((snapshot, changed))
    }

    #[allow(clippy::ref_option)]
    fn guard(
        &self,
        tree: &LayerTree,
        selection: &Option<Arc<SelectionMask>>,
        store: &dyn TransformStore,
    ) -> Result<(), TransformError> {
        if tree != &self.tree
            || selection != &self.selection
            || store.current_snapshot() != self.snapshot
            || store.tiles().root() != self.original.root()
        {
            return Err(rejected("SourceChanged"));
        }
        Ok(())
    }
}
