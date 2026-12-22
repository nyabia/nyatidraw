use crate::{CanvasUpdate, TileKey, WebDocument, WebError, transform::BrowserTransform};
use nyatidraw_api::{ColorAdjustmentCommand, ColorAdjustmentProjection};
use nyatidraw_editor::transform::TransformError;

impl WebDocument {
    #[must_use]
    pub fn color_adjustment_projection(&self) -> Option<&ColorAdjustmentProjection> {
        self.color_adjustment.projection()
    }

    pub fn invalidate_adjustment_preview(&mut self) {
        self.color_adjustment.invalidate_preview();
    }

    /// # Errors
    /// Rejects stale previews and invalid or incomplete GPU results before editing history.
    pub fn accept_adjustment(
        &mut self,
        generation: u64,
        tiles: Vec<(TileKey, Vec<u8>)>,
    ) -> Result<CanvasUpdate, WebError> {
        self.apply_color_adjustment(ColorAdjustmentCommand::Commit { generation }, Some(tiles))
    }

    pub(super) fn apply_color_adjustment(
        &mut self,
        command: ColorAdjustmentCommand,
        confirmed_tiles: Option<Vec<(TileKey, Vec<u8>)>>,
    ) -> Result<CanvasUpdate, WebError> {
        if self.is_drawing() || self.transform_projection().is_some() {
            return Err(WebError::StrokeInProgress);
        }
        let tree = self.edit_tree()?;
        let mut adjustment = std::mem::take(&mut self.color_adjustment);
        let mut next = self.next_layer_id;
        let selection = self.selection.clone();
        let target = self.active_layer();
        let result = adjustment.execute(
            command,
            target,
            &tree,
            &selection,
            &mut BrowserTransform {
                document: self,
                active: target,
            },
            &mut next,
            confirmed_tiles,
        );
        self.color_adjustment = adjustment;
        let outcome = result.map_err(|error| match error {
            TransformError::Rejected(message) | TransformError::Fatal(message) => {
                WebError::EditRejected(message)
            }
        })?;
        self.next_layer_id = next;
        Ok(CanvasUpdate {
            dirty_tiles: outcome.changed,
            changed: outcome.committed,
            committed: outcome.committed,
            ..CanvasUpdate::default()
        })
    }
}
