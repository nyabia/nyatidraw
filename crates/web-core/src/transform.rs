use crate::{CanvasUpdate, WebDocument, WebError, difference, tile_difference};
use nyatidraw_api::{LayerId, SnapshotId, TransformCommand, TransformProjection};
use nyatidraw_document::LayerTree;
use nyatidraw_editor::transform::{TransformError, TransformStore};
use nyatidraw_tiles::TileSnapshot;

impl WebDocument {
    /// # Errors
    /// Keeps the draft and current tool intact if its last valid preview cannot commit.
    pub fn finish_transform_for_tool_switch(&mut self) -> Result<CanvasUpdate, WebError> {
        let Some(mut command) = self.transform.tool_switch_command() else {
            return Ok(CanvasUpdate::default());
        };
        if matches!(command, TransformCommand::Preview(_)) {
            self.apply_transform(command)?;
            command = self
                .transform
                .tool_switch_command()
                .ok_or(WebError::InvalidInput)?;
        }
        self.apply_transform(command)
    }

    #[must_use]
    pub fn transform_projection(&self) -> Option<&TransformProjection> {
        self.transform.projection()
    }
    #[must_use]
    pub fn display_snapshot(&self) -> &TileSnapshot {
        if let Some(display) = &self.animation_display {
            return &display.tiles;
        }
        if let Some(preview) = &self.color_adjustment_preview {
            return &preview.tiles;
        }
        self.transform_preview
            .as_ref()
            .map_or(self.snapshot(), |preview| &preview.tiles)
    }
    #[must_use]
    pub fn display_layers(&self) -> &LayerTree {
        if let Some(display) = &self.animation_display {
            return &display.tree;
        }
        if let Some(tree) = &self.playback_tree {
            return tree;
        }
        if let Some(tree) = &self.render_preview_tree {
            return tree;
        }
        self.transform_preview
            .as_ref()
            .map_or(self.render_layers(), |preview| &preview.tree)
    }
    #[must_use]
    pub fn display_active_layer(&self) -> LayerId {
        self.transform_preview
            .as_ref()
            .map_or(self.active_layer(), |preview| preview.active_layer)
    }

    pub(super) fn apply_transform(
        &mut self,
        command: TransformCommand,
    ) -> Result<CanvasUpdate, WebError> {
        if self.is_drawing() || self.color_adjustment_projection().is_some() {
            return Err(WebError::StrokeInProgress);
        }
        let mut transform = std::mem::take(&mut self.transform);
        let mut clipboard = std::mem::take(&mut self.clipboard);
        let mut selection = self.selection.clone();
        let mut next_id = self.next_layer_id;
        let tree = self.edit_tree()?;
        let before =
            matches!(command, TransformCommand::Commit { .. }).then(|| self.artwork.clone());
        let reuse_scene = matches!(
            command,
            TransformCommand::Begin | TransformCommand::BeginGroup(_) | TransformCommand::Preview(_)
        );
        let target = transform.target().unwrap_or(self.active_layer());
        let result = transform.execute(
            command,
            target,
            self.canvas(),
            &tree,
            &mut selection,
            &mut BrowserTransform {
                document: self,
                active: target,
            },
            &mut next_id,
            &mut clipboard,
        );
        self.transform = transform;
        self.clipboard = clipboard;
        let mut outcome = result.map_err(|error| match error {
            TransformError::Rejected(message) | TransformError::Fatal(message) => {
                WebError::EditRejected(message)
            }
        })?;
        outcome.tree = self.merge_edit_tree(&outcome.tree)?;
        self.next_layer_id = next_id;
        self.selection = selection;
        let update = if reuse_scene {
            // Compare consecutive displays so a preview also erases tiles that
            // only the previous angle occupied.
            tile_difference(self.display_snapshot(), &outcome.tiles, false)
        } else {
            let mut update = before.map_or_else(CanvasUpdate::default, |before| {
                difference(&before, &self.artwork, outcome.committed)
            });
            update.structure_changed = true;
            update
        };
        self.transform_preview = outcome.projection.is_some().then_some(outcome);
        self.refresh_preview_projection()?;
        Ok(update)
    }
}

pub(super) struct BrowserTransform<'a> {
    pub(super) document: &'a mut WebDocument,
    pub(super) active: LayerId,
}
impl TransformStore for BrowserTransform<'_> {
    fn current_snapshot(&self) -> SnapshotId {
        SnapshotId(self.document.revision)
    }
    fn tiles(&self) -> &TileSnapshot {
        self.document.snapshot()
    }
    fn validate_preview(&self, tiles: &TileSnapshot, tree: &LayerTree) -> Result<(), String> {
        let artwork = crate::Artwork {
            canvas: self.document.canvas(),
            tiles: tiles.clone(),
            layers: self
                .document
                .merge_edit_tree(tree)
                .map_err(|error| error.to_string())?,
            active: self.document.active_layer(),
            timeline: self.document.animation_timeline().cloned(),
        };
        crate::editing::validate_artwork(&artwork).map_err(|error| error.to_string())
    }
    fn commit(&mut self, _id: u128, tiles: TileSnapshot, tree: &LayerTree) -> Result<(), String> {
        let mut artwork = self.document.artwork.clone();
        artwork.tiles = tiles;
        artwork.layers = self
            .document
            .merge_edit_tree(tree)
            .map_err(|error| error.to_string())?;
        artwork.active = self.active;
        crate::editing::validate_artwork(&artwork).map_err(|error| error.to_string())?;
        self.document.commit_artwork(artwork);
        Ok(())
    }
}
