use super::{ActiveCanvas, DrawingTool, LayerId, Ordering};

type Token = ((u64, u64, u64), LayerId);

#[derive(Default)]
pub(super) struct State {
    token: Option<Token>,
}

impl ActiveCanvas {
    pub(super) fn update_artwork_move_preview(&mut self) {
        if let Err(error) = self.update_artwork_move_display() {
            self.stroke.cancel_native_gesture();
            self.scene.end_artwork_move();
            self.artwork_move.token = None;
            self.stroke.live_ink.publish_activation_notice(error);
        }
    }

    fn artwork_move_gesture(&self) -> Option<(Token, [i32; 2])> {
        if self.drawing.tool != DrawingTool::MoveArtwork
            || self.stroke.temporary_picker_active
            || self.stroke.selected_mask.is_some()
        {
            return None;
        }
        let gesture = self.stroke.edit_gesture.as_ref()?;
        let (points, _) = gesture.preview();
        let [start, end] = points else {
            return None;
        };
        if self.stroke.edit_gesture_identity.2
            != self.stroke.live_ink.canvas_viewport_snapshot().revision
        {
            return None;
        }
        Some((
            (self.stroke.edit_gesture_identity, self.active_layer),
            [end[0].checked_sub(start[0])?, end[1].checked_sub(start[1])?],
        ))
    }

    fn update_artwork_move_display(&mut self) -> Result<(), String> {
        let gesture = self.artwork_move_gesture();
        if gesture.is_none()
            && self.drawing.tool == DrawingTool::MoveArtwork
            && !self.stroke.temporary_picker_active
            && self.stroke.edit_gesture.is_some()
        {
            self.stroke.cancel_native_gesture();
        }
        if let Some(offset) = self.artwork_job.as_ref().and_then(|job| job.move_offset)
            && self.artwork_move.token.is_some()
        {
            return self.scene.update_artwork_move(offset);
        }
        if self.artwork_move.token != gesture.map(|(token, _)| token) {
            self.scene.end_artwork_move();
            self.artwork_move.token = None;
        }
        let Some((token, offset)) = gesture else {
            return Ok(());
        };
        if self.artwork_move.token.is_none() {
            if offset == [0; 2]
                || self.artwork_job.is_some()
                || self.scene.active_live_stroke().is_some()
                || !self.stroke.pending_materializations.is_empty()
                || self.stroke.materializer.pending.load(Ordering::Acquire) != 0
            {
                return Ok(());
            }
            self.scene
                .begin_artwork_move(self.active_layer, self.committed_tiles.keys())?;
            self.artwork_move.token = Some(token);
        }
        self.scene.update_artwork_move(offset)
    }
}
