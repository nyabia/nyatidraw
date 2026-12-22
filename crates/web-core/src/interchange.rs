use crate::{
    Artwork, BrushSettings, CanvasSpec, LayerId, LayerTree, MAX_LAYERS, TileSnapshot, WebDocument,
    WebError, WebTool, within_resident_tile_budget,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WebPreferences {
    pub edit_settings: nyatidraw_api::EditSettings,
    pub tool: WebTool,
    pub brushes: [BrushSettings; WebTool::ALL.len()],
    pub foreground: [u8; 4],
    pub background: [u8; 4],
}

impl WebPreferences {
    /// Older portable snapshots and worker packets used a single Brush slot.
    pub fn split_legacy_wet_brush(&mut self) {
        let brush = &mut self.brushes[WebTool::SoftBrush as usize];
        if brush.mode.is_wet() {
            let wet = std::mem::replace(brush, BrushSettings::for_tool(WebTool::SoftBrush));
            self.brushes[WebTool::Smudge as usize] = wet;
            if self.tool == WebTool::SoftBrush {
                self.tool = WebTool::Smudge;
            }
        }
    }
}

impl WebDocument {
    /// Adopts exact linear-premultiplied native pixels without flattening or cropping.
    /// # Errors
    /// Rejects missing layers, non-base tiles and browser limits.
    pub fn from_snapshot(
        canvas: CanvasSpec,
        tiles: TileSnapshot,
        layers: LayerTree,
        active: LayerId,
    ) -> Result<Self, WebError> {
        Self::from_animation_snapshot(canvas, tiles, layers, active, None, None)
    }

    /// Restores all cels before deriving the current frame's disposable display tree.
    /// # Errors
    /// Rejects malformed animation ownership and resource limits without adopting pixels.
    pub fn from_animation_snapshot(
        canvas: CanvasSpec,
        tiles: TileSnapshot,
        layers: LayerTree,
        active: LayerId,
        timeline: Option<nyatidraw_document::AnimationTimeline>,
        active_frame: Option<nyatidraw_api::FrameId>,
    ) -> Result<Self, WebError> {
        let mut document = Self::new(canvas)?;
        if layers.root().children.is_empty()
            || (timeline.is_none() && crate::editing::node_count(&layers) > MAX_LAYERS)
            || !within_resident_tile_budget(&tiles)
        {
            return Err(WebError::LimitExceeded);
        }
        let next = nyatidraw_editor::layer_edit::next_layer_node_id(&layers)
            .map_err(WebError::EditRejected)?;
        if layers.raster(active).is_none() {
            return Err(WebError::InvalidLayer);
        }
        for (key, tile) in tiles.iter() {
            if key.mip != 0 || key.x.unsigned_abs() > 257 || key.y.unsigned_abs() > 257 {
                return Err(WebError::LimitExceeded);
            }
            if layers.raster(key.layer).is_none() {
                return Err(WebError::InvalidLayer);
            }
            if tile
                .pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[..3].iter().any(|c| *c > pixel[3]))
            {
                return Err(WebError::InvalidPixels);
            }
        }
        document.artwork = Artwork {
            canvas,
            tiles,
            layers,
            active,
            timeline,
        };
        crate::editing::validate_artwork(&document.artwork)?;
        document.next_layer_id = next;
        document.active_frame = active_frame;
        document.refresh_frame_projection();
        Ok(document)
    }

    #[must_use]
    pub const fn preferences(&self) -> WebPreferences {
        WebPreferences {
            edit_settings: self.edit_settings,
            tool: self.tool,
            brushes: self.settings,
            foreground: self.foreground,
            background: self.background,
        }
    }

    /// Replaces all remembered settings atomically, outside artwork undo.
    /// # Errors
    /// Rejects invalid settings and active strokes without partial replacement.
    pub fn restore_preferences(&mut self, preferences: WebPreferences) -> Result<(), WebError> {
        self.require_idle()?;
        for (tool, settings) in WebTool::ALL.into_iter().zip(preferences.brushes) {
            settings.validate(tool)?;
        }
        if preferences.edit_settings.fill.gap_close_px > 8
            || preferences.edit_settings.fill.expand_px > 64
        {
            return Err(WebError::InvalidInput);
        }
        self.tool = preferences.tool;
        self.edit_settings = preferences.edit_settings;
        self.settings = preferences.brushes;
        self.foreground = preferences.foreground;
        self.background = preferences.background;
        Ok(())
    }
}
