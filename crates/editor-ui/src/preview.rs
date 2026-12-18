use std::sync::Arc;

use nyatidraw_api::{LayerId, MaskId};
use nyatidraw_tiles::{ObjectHash, TileSnapshot};

pub type PreviewResult = Result<(u32, u32, Vec<u8>), String>;

pub use crate::mask_preview::mask_thumbnail_frame;
#[path = "frame_preview.rs"]
mod frames;
pub use frames::{
    FrameThumbnailCache, FrameThumbnailFrame, FrameThumbnailRequest, FrameThumbnailSnapshot,
    frame_thumbnail_frame,
};

/// The navigator is a small, disposable UI artifact, never a second document
/// representation.
pub const NAVIGATOR_MAX_EDGE: u32 = 256;
/// This is a chrome-memory bound, not a document limit. Layers beyond this
/// retain their durable pixels and display the transparent fallback.
pub const MAX_LAYER_THUMBNAILS: usize = 128;
pub const LAYER_THUMBNAIL_MAX_WIDTH: u32 = 50;
pub const LAYER_THUMBNAIL_MAX_HEIGHT: u32 = 56;
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NavigatorViewport {
    /// Page-relative ten-thousandths. Values outside the page are clipped by UI.
    pub quad_page_10k: [[i32; 2]; 4],
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NavigatorSnapshot {
    pub revision: u64,
    pub viewport: Option<NavigatorViewport>,
}

/// One disposable, browser-safe raster-layer thumbnail. It is presentation-only
/// and deliberately absent from `UiProjection`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayerThumbnailFrame {
    pub layer: LayerId,
    pub width: u16,
    pub height: u16,
    pub crop: [u32; 4],
    pub source: ObjectHash,
    pub mask: Option<Arc<MaskThumbnailFrame>>,
}

/// Coverage encoded as white alpha, displayed on black to preserve scalar gray.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaskThumbnailFrame {
    pub mask: MaskId,
    pub surface: Arc<nyatidraw_tiles::FlattenedRgba8>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LayerThumbnailSnapshot {
    pub generation: u64,
    pub frames: std::collections::BTreeMap<LayerId, Arc<LayerThumbnailFrame>>,
}

impl LayerThumbnailSnapshot {
    #[must_use]
    pub fn frame(&self, layer: LayerId) -> Option<Arc<LayerThumbnailFrame>> {
        self.frames.get(&layer).cloned()
    }
}

/// # Errors
/// Rejects invalid pages or mask previews.
pub fn layer_thumbnail_frame(
    layer: LayerId,
    snapshot: &TileSnapshot,
    canvas: nyatidraw_api::CanvasSpec,
    mask: Option<(MaskId, u8)>,
) -> Result<LayerThumbnailFrame, String> {
    canvas
        .validate()
        .map_err(|error| format!("layer-preview-page:{error:?}"))?;
    let (crop, source) = snapshot.layer_crop(layer, [canvas.width_px, canvas.height_px]);
    let [_, _, w, h] = crop.map(u64::from);
    let max_width = u64::from(LAYER_THUMBNAIL_MAX_WIDTH);
    let max_height = u64::from(LAYER_THUMBNAIL_MAX_HEIGHT);
    let dimensions = if w * max_height <= h * max_width {
        [(w * max_height / h).max(1), max_height]
    } else {
        [max_width, (h * max_width / w).max(1)]
    };
    let [width, height] = dimensions.map(|d| u16::try_from(d).unwrap_or(u16::MAX));
    let mask = mask
        .map(|(id, default)| {
            mask_thumbnail_frame(id, default, snapshot, canvas, [width, height], crop).map(Arc::new)
        })
        .transpose()?;
    Ok(LayerThumbnailFrame {
        layer,
        width,
        height,
        crop,
        source,
        mask,
    })
}

/// # Errors
/// Rejects an encoded URI larger than the caller's memory bound.
pub fn png_data_uri(png: &[u8], maximum: usize, label: &str) -> Result<Arc<str>, String> {
    const PREFIX: &str = "data:image/png;base64,";
    let encoded_len = png.len().div_ceil(3).saturating_mul(4);
    let total_len = PREFIX.len().saturating_add(encoded_len);
    if total_len > maximum {
        return Err(format!(
            "{label}-too-large encoded_bytes={total_len} cap={maximum}"
        ));
    }
    let mut output = String::with_capacity(total_len);
    output.push_str(PREFIX);
    for chunk in png.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        output.push(char::from(BASE64_ALPHABET[usize::from(first >> 2)]));
        output.push(char::from(
            BASE64_ALPHABET[usize::from(((first & 3) << 4) | (second >> 4))],
        ));
        output.push(if chunk.len() > 1 {
            char::from(BASE64_ALPHABET[usize::from(((second & 15) << 2) | (third >> 6))])
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            char::from(BASE64_ALPHABET[usize::from(third & 63)])
        } else {
            '='
        });
    }
    Ok(Arc::from(output))
}
