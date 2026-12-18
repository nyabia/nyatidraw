use std::sync::Arc;

use nyatidraw_api::{EditCommand, RasterEditTarget};
use nyatidraw_paint_cpu::SelectionMask;

use crate::{Artwork, CanvasUpdate, WebDocument, WebError};

/// An immutable drag source. Preview pixels never enter document history or recovery.
pub struct ArtworkMoveDraft {
    original: Artwork,
    selection: Option<Arc<SelectionMask>>,
    revision: u128,
}

impl WebDocument {
    /// # Errors
    /// Requires an idle document and an editable image target.
    pub fn begin_artwork_move(&self) -> Result<ArtworkMoveDraft, WebError> {
        self.require_idle()?;
        if matches!(self.raster_target(), RasterEditTarget::Mask { .. }) {
            return Err(WebError::EditRejected(
                "그림 이동은 이미지 대상을 선택한 뒤 사용할 수 있습니다.".into(),
            ));
        }
        if self
            .edit_tree()?
            .raster(self.artwork.active)
            .is_none_or(|layer| layer.locked)
        {
            return Err(WebError::EditRejected(
                "잠긴 레이어는 이동할 수 없습니다.".into(),
            ));
        }
        Ok(ArtworkMoveDraft {
            original: self.artwork.clone(),
            selection: self.selection.clone(),
            revision: self.revision,
        })
    }

    /// # Errors
    /// Rejects a changed source or invalid final offset without committing a preview.
    pub fn finish_artwork_move(
        &mut self,
        draft: &ArtworkMoveDraft,
        offset: [i32; 2],
    ) -> Result<CanvasUpdate, WebError> {
        if self.revision != draft.revision
            || self.artwork != draft.original
            || self.selection != draft.selection
        {
            return Err(WebError::EditRejected(
                "그림이 변경되어 이동을 취소했습니다.".into(),
            ));
        }
        self.apply_edit(EditCommand::MoveArtwork { offset })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_api::{AnimationCommand, LayerCommand, MaskCommand};

    #[test]
    fn drag_preview_preserves_original_masks_inactive_cels_and_one_undo() {
        let mut doc = WebDocument::import_rgba8(4, 2, &[255; 32]).unwrap();
        let first_layer = doc.active_layer();
        doc.apply_edit(EditCommand::SelectLasso {
            vertices: vec![[0, 0], [2, 0], [2, 2], [0, 2]],
        })
        .unwrap();
        doc.apply_mask_command(MaskCommand::AddFromSelection(first_layer))
            .unwrap();
        doc.apply_mask_command(MaskCommand::SelectImage(first_layer))
            .unwrap();
        doc.apply_edit(EditCommand::ClearSelection).unwrap();
        doc.apply_animation_command(AnimationCommand::Enable)
            .unwrap();
        let first_frame = doc.active_frame().unwrap();
        doc.apply_animation_command(AnimationCommand::Duplicate(first_frame))
            .unwrap();
        let target = doc.active_layer();
        let target_mask = doc.layers().raster(target).unwrap().mask.unwrap().id;
        doc.apply_edit(EditCommand::SelectLasso {
            vertices: vec![[0, 0], [3, 0], [3, 2], [0, 2]],
        })
        .unwrap();
        let source = doc.snapshot().clone();
        let source_selection = doc.selection().cloned();
        let history = doc.undo_len();
        let draft = doc.begin_artwork_move().unwrap();
        assert_eq!(doc.snapshot(), &source);
        assert_eq!(doc.selection(), source_selection.as_ref());
        let update = doc.finish_artwork_move(&draft, [3, -1]).unwrap();
        assert!(update.committed && update.changed);
        let moved = doc.snapshot().clone();
        assert_eq!(
            moved
                .iter()
                .filter(|(k, _)| k.layer != target)
                .collect::<Vec<_>>(),
            source
                .iter()
                .filter(|(k, _)| k.layer != target)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            moved
                .coverage_iter()
                .filter(|(k, _)| k.mask != target_mask)
                .collect::<Vec<_>>(),
            source
                .coverage_iter()
                .filter(|(k, _)| k.mask != target_mask)
                .collect::<Vec<_>>()
        );
        assert_ne!(doc.selection(), source_selection.as_ref());
        assert_eq!(doc.undo_len(), history + 1);
        doc.undo().unwrap();
        assert_eq!(doc.snapshot(), &source);
        doc.redo().unwrap();
        assert_eq!(doc.snapshot(), &moved);
    }

    #[test]
    fn discarded_invalid_or_stale_move_drafts_cannot_commit_preview_pixels() {
        let mut doc = WebDocument::import_rgba8(2, 1, &[255; 8]).unwrap();
        let original = doc.encode_portable().unwrap();
        let draft = doc.begin_artwork_move().unwrap();
        assert!(doc.finish_artwork_move(&draft, [i32::MAX, 0]).is_err());
        drop(draft);
        assert_eq!(doc.encode_portable().unwrap(), original);
        let draft = doc.begin_artwork_move().unwrap();
        doc.apply_layer_command(LayerCommand::AddRaster).unwrap();
        let changed = doc.encode_portable().unwrap();
        assert!(doc.finish_artwork_move(&draft, [2, 0]).is_err());
        assert_eq!(doc.encode_portable().unwrap(), changed);
        doc.undo().unwrap();
        let draft = doc.begin_artwork_move().unwrap();
        doc.finish_artwork_move(&draft, [2, -1]).unwrap();
        let reopened = WebDocument::decode_portable(&doc.encode_portable().unwrap()).unwrap();
        assert_eq!(reopened.snapshot(), doc.snapshot());
    }
}
