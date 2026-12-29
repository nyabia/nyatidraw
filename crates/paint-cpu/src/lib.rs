#![forbid(unsafe_code)]

//! Bounded artwork edits, selection masks and snapshot compositing.
//! Freehand painting uses the shared GPU renderer.

mod affine;
mod affine_draft;
mod compositing;
mod flat_fill;
mod fragment;
mod masks;
mod masks_affine;
mod masks_fill;
mod masks_integer;
pub use masks::{MaskStrokeBudget, apply_mask_pixel, apply_rendered_mask, mask_from_selection};
pub use masks_affine::transform_linked_masks;
pub use masks_fill::fill_mask_selection;
mod selection;
mod transform;
pub mod wet;
pub use affine::{AffineResult, affine_preview_corners, transform_selection_affine};
pub use affine_draft::{AffineDraft, AffineDraftError};
pub use flat_fill::{FloodFillRequest, flood_fill, wand_selection_signed};
pub use fragment::{RasterFragment, copy_selection, cut_selection, paste_fragment};
pub use selection::{
    EditError, EditLimits, SelectionCombine, SelectionMask, SelectionPaint, SelectionPaintResult,
    SelectionSource, WandRequest, clear_raster, clear_selection, combine_selection,
    feather_selection, grow_selection, invert_selection, lasso_selection, lasso_selection_signed,
    paint_selection, rectangle_selection_signed, sample_artwork_pixel, sample_display_pixel,
    select_layer_alpha, selection_all, shrink_selection, wand_selection,
};
pub use transform::{
    MovableBounds, movable_bounds, move_raster, transform_raster, translate_artwork,
    translate_artwork_with_masks,
};

use nyatidraw_document::{GroupNode, LayerTree};
use nyatidraw_tiles::{FlattenError, FlattenedRgba8, MAX_FLATTENED_PIXELS, TileSnapshot};

/// A premultiplied linear-light RGBA8 colour at full dab opacity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PremultipliedRgba8(pub [u8; 4]);

impl PremultipliedRgba8 {
    #[must_use]
    pub const fn transparent() -> Self {
        Self([0, 0, 0, 0])
    }

    /// Clamps colour channels to alpha to preserve the premultiplied invariant.
    #[must_use]
    pub fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self([red.min(alpha), green.min(alpha), blue.min(alpha), alpha])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuCompositeError {
    InvalidCanvas,
    Flatten(FlattenError),
}

/// Flattens the visible raster/group hierarchy into the finite project page.
///
/// Children are stored bottom-to-top. Group opacity is applied once to the
/// completed child composite, matching the GPU compositor contract.
///
/// # Errors
///
/// Returns an error for invalid or excessively large canvas metadata and for
/// unsupported tile mip levels.
pub fn flatten_layer_tree_rgba8(
    snapshot: &TileSnapshot,
    tree: &LayerTree,
    canvas: nyatidraw_api::CanvasSpec,
) -> Result<FlattenedRgba8, CpuCompositeError> {
    flatten_layer_region_rgba8(snapshot, tree, canvas, [0, 0])
}

/// Composes an export region in signed document coordinates. Origin does not
/// move layers, masks or their tile grids.
/// # Errors
/// Rejects invalid bounds, unsupported mips and excessive export allocations.
pub fn flatten_layer_region_rgba8(
    snapshot: &TileSnapshot,
    tree: &LayerTree,
    canvas: nyatidraw_api::CanvasSpec,
    origin: [i32; 2],
) -> Result<FlattenedRgba8, CpuCompositeError> {
    canvas
        .validate()
        .map_err(|_| CpuCompositeError::InvalidCanvas)?;
    for (start, len) in origin.into_iter().zip([canvas.width_px, canvas.height_px]) {
        start
            .checked_add_unsigned(len - 1)
            .ok_or(CpuCompositeError::InvalidCanvas)?;
    }
    let pixel_count = u64::from(canvas.width_px)
        .checked_mul(u64::from(canvas.height_px))
        .filter(|count| *count <= MAX_FLATTENED_PIXELS)
        .ok_or(CpuCompositeError::InvalidCanvas)?;
    let byte_len = pixel_count
        .checked_mul(4)
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or(CpuCompositeError::InvalidCanvas)?;
    let mut pixels = vec![0; byte_len];
    compositing::flatten_group(
        snapshot,
        tree.root(),
        canvas,
        origin.map(i64::from),
        &mut pixels,
    )?;
    Ok(FlattenedRgba8 {
        origin_x: origin[0].into(),
        origin_y: origin[1].into(),
        width: canvas.width_px,
        height: canvas.height_px,
        pixels,
    })
}

/// Renders a bounded, nearest-sampled preview of the finite project page.
///
/// Source lookup is restricted to `[0, width) x [0, height)`, so signed
/// outside artwork remains durable but cannot appear in a navigator preview.
/// Unlike export flattening this allocates only the requested preview surface.
///
/// # Errors
///
/// Returns an error for invalid canvas/preview dimensions or unsupported tile
/// mip levels.
pub fn render_page_preview_rgba8(
    snapshot: &TileSnapshot,
    tree: &LayerTree,
    canvas: nyatidraw_api::CanvasSpec,
    max_width: u32,
    max_height: u32,
) -> Result<FlattenedRgba8, CpuCompositeError> {
    canvas
        .validate()
        .map_err(|_| CpuCompositeError::InvalidCanvas)?;
    if max_width == 0 || max_height == 0 {
        return Err(CpuCompositeError::InvalidCanvas);
    }
    if let Some((key, _)) = snapshot.iter().find(|(key, _)| key.mip != 0) {
        return Err(CpuCompositeError::Flatten(FlattenError::UnsupportedMip {
            mip: key.mip,
        }));
    }

    let (width, height) = preview_dimensions(canvas, max_width, max_height);
    let byte_len = usize::try_from(u64::from(width) * u64::from(height) * 4)
        .map_err(|_| CpuCompositeError::InvalidCanvas)?;
    let mut pixels = vec![0; byte_len];
    for output_y in 0..height {
        let source_y = preview_source_coordinate(output_y, height, canvas.height_px);
        for output_x in 0..width {
            let source_x = preview_source_coordinate(output_x, width, canvas.width_px);
            let offset =
                usize::try_from((u64::from(output_y) * u64::from(width) + u64::from(output_x)) * 4)
                    .map_err(|_| CpuCompositeError::InvalidCanvas)?;
            composite_preview_group(
                snapshot,
                tree.root(),
                source_x,
                source_y,
                &mut pixels[offset..offset + 4],
            );
        }
    }
    Ok(FlattenedRgba8 {
        origin_x: 0,
        origin_y: 0,
        width,
        height,
        pixels,
    })
}

fn preview_dimensions(
    canvas: nyatidraw_api::CanvasSpec,
    max_width: u32,
    max_height: u32,
) -> (u32, u32) {
    let page_width = u64::from(canvas.width_px);
    let page_height = u64::from(canvas.height_px);
    let width_from_height = (u64::from(max_height) * page_width / page_height).max(1);
    let height_from_width = (u64::from(max_width) * page_height / page_width).max(1);
    if width_from_height <= u64::from(max_width) {
        (
            u32::try_from(width_from_height).expect("preview width is bounded by max width"),
            max_height,
        )
    } else {
        (
            max_width,
            u32::try_from(height_from_width).expect("preview height is bounded by max height"),
        )
    }
}

fn preview_source_coordinate(output: u32, output_extent: u32, source_extent: u32) -> u32 {
    let numerator = (u64::from(output) * 2 + 1) * u64::from(source_extent);
    u32::try_from(numerator / (u64::from(output_extent) * 2))
        .expect("preview source coordinate is within the canvas")
}

fn composite_preview_group(
    snapshot: &TileSnapshot,
    group: &GroupNode,
    x: u32,
    y: u32,
    destination: &mut [u8],
) {
    let pixel = match [i32::try_from(x), i32::try_from(y)] {
        [Ok(x), Ok(y)] => compositing::group_pixel(snapshot, group, [x, y], None),
        _ => [0; 4],
    };
    destination.copy_from_slice(&pixel);
}

fn composite_surface(destination: &mut [u8], source: &[u8], opacity_u16: u16) {
    debug_assert_eq!(destination.len(), source.len());
    for (destination, source) in destination
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(source.as_chunks::<4>().0)
    {
        compositing::blend_pixel(
            destination,
            source,
            opacity_u16,
            nyatidraw_api::LayerBlendMode::Normal,
            false,
        );
    }
}

pub(crate) fn composite_source_atop(
    destination: &mut [u8],
    colour: PremultipliedRgba8,
    coverage_alpha: f32,
) {
    let alpha_byte = destination[3];
    let destination_alpha = f32::from(alpha_byte) / 255.0;
    let source_alpha = f32::from(colour.0[3]) / 255.0 * coverage_alpha;
    for (channel, destination_channel_byte) in destination.iter_mut().take(3).enumerate() {
        let source = f32::from(colour.0[channel]) / 255.0 * coverage_alpha;
        let previous = f32::from(*destination_channel_byte) / 255.0;
        *destination_channel_byte =
            normalized_byte(source * destination_alpha + previous * (1.0 - source_alpha))
                .min(alpha_byte);
    }
}

#[must_use]
fn normalized_byte(value: f32) -> u8 {
    let rounded = (255.0 * value).round().clamp(0.0, 255.0);
    // Clamping proves this finite conversion is inside the u8 range.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        rounded as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_page_reference_composite(
        snapshot: &TileSnapshot,
        group: &GroupNode,
        canvas: nyatidraw_api::CanvasSpec,
        output: &mut [u8],
    ) -> Result<(), CpuCompositeError> {
        for child in &group.children {
            match child {
                LayerTreeNode::Raster(layer) if layer.visible => {
                    let raster = snapshot
                        .crop_base_layer_rgba8_to_canvas(layer.id, canvas)
                        .map_err(CpuCompositeError::Flatten)?;
                    composite_surface(output, &raster.pixels, layer.opacity_u16);
                }
                LayerTreeNode::Group(group) if group.visible => {
                    let mut isolated = vec![0; output.len()];
                    full_page_reference_composite(snapshot, group, canvas, &mut isolated)?;
                    composite_surface(output, &isolated, group.opacity_u16);
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[test]
    fn tile_row_composite_preserves_crop_rounding_group_isolation_and_mip_errors() {
        // Product risk: replacing full-page raster intermediates must not
        // change saved pixels, leak signed outside tiles, or hide corrupt mips.
        use nyatidraw_api::{CanvasSpec, ContentRootId, GroupId, LayerId};
        use nyatidraw_document::LayerNode;
        use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey};

        for (width, height, opacity, hidden, mip) in [
            (1, 1, 0, false, 0),
            (129, 131, 1, false, 0),
            (257, 129, 32_768, false, 0),
            (256, 257, 65_535, false, 0),
            (129, 129, 32_767, true, 0),
            (1, 1, 0, false, 1),
            (1, 1, 65_535, true, 1),
        ] {
            let canvas = CanvasSpec {
                width_px: width,
                height_px: height,
                pixels_per_inch: 96,
            };
            let raster = |id, visible| {
                LayerTreeNode::Raster(LayerNode {
                    mask: None,
                    alpha_locked: false,
                    clip_to_below: false,
                    blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                    id: LayerId(id),
                    name: format!("{id}"),
                    visible,
                    locked: false,
                    reference: id == 2,
                    opacity_u16: opacity,
                    content_root: ContentRootId(0),
                    color_effect: None,
                })
            };
            let tree = LayerTree::new(GroupNode {
                clip_to_below: false,
                blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                id: GroupId(100),
                name: "Root".into(),
                visible: true,
                opacity_u16: u16::MAX,
                children: vec![
                    raster(1, true),
                    LayerTreeNode::Group(GroupNode {
                        clip_to_below: false,
                        blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                        id: GroupId(101),
                        name: "Isolated".into(),
                        visible: true,
                        opacity_u16: 32_768,
                        children: vec![raster(2, !hidden), raster(3, true)],
                    }),
                ],
            })
            .unwrap();
            let mut entries = Vec::new();
            for layer in [1, 2] {
                for (x, y) in [
                    (i32::MIN, 0),
                    (-1, -1),
                    (0, 0),
                    (1, 0),
                    (0, 1),
                    (i32::MAX, i32::MAX),
                ] {
                    let mut bytes = vec![0; TILE_BYTE_LEN];
                    for (index, pixel) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let alpha = u8::try_from(index % 256).unwrap();
                        pixel.copy_from_slice(&[alpha / 2, alpha / 3, alpha, alpha]);
                    }
                    entries.push((
                        TileKey {
                            layer: LayerId(layer),
                            mip: if layer == 2 { mip } else { 0 },
                            x,
                            y,
                        },
                        bytes,
                    ));
                }
            }
            let snapshot = TileSnapshot::from_tiles(entries).unwrap();
            let mut expected = vec![0; usize::try_from(width * height * 4).unwrap()];
            let expected_result =
                full_page_reference_composite(&snapshot, tree.root(), canvas, &mut expected);
            let actual = flatten_layer_tree_rgba8(&snapshot, &tree, canvas);
            match expected_result {
                Ok(()) => assert_eq!(actual.unwrap().pixels, expected),
                Err(error) => assert_eq!(actual, Err(error)),
            }
        }
    }
    use nyatidraw_api::{ContentRootId, GroupId, LayerId};
    use nyatidraw_document::{GroupNode, LayerNode, LayerTree, LayerTreeNode};
    use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey, TileSnapshot};

    #[test]
    fn group_opacity_is_applied_once_to_the_completed_child_composite() {
        // Product risk: applying group opacity once per child changes artwork.
        let layer = LayerId(7);
        let mut tile = vec![0; TILE_BYTE_LEN];
        tile[..4].copy_from_slice(&[128, 0, 0, 128]);
        let snapshot = TileSnapshot::from_tiles([(
            TileKey {
                layer,
                mip: 0,
                x: 0,
                y: 0,
            },
            tile,
        )])
        .expect("valid fixture tile");
        let tree = LayerTree::new(GroupNode {
            clip_to_below: false,
            blend_mode: nyatidraw_api::LayerBlendMode::Normal,
            id: GroupId(1),
            name: "Root".into(),
            visible: true,
            opacity_u16: u16::MAX,
            children: vec![LayerTreeNode::Group(GroupNode {
                clip_to_below: false,
                blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                id: GroupId(2),
                name: "Half".into(),
                visible: true,
                opacity_u16: 32_768,
                children: vec![LayerTreeNode::Raster(LayerNode {
                    mask: None,
                    alpha_locked: false,
                    clip_to_below: false,
                    blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                    id: layer,
                    name: "Ink".into(),
                    visible: true,
                    locked: false,
                    reference: false,
                    opacity_u16: u16::MAX,
                    content_root: ContentRootId(0),
                    color_effect: None,
                })],
            })],
        })
        .expect("valid fixture tree");
        let output = flatten_layer_tree_rgba8(
            &snapshot,
            &tree,
            nyatidraw_api::CanvasSpec {
                width_px: 1,
                height_px: 1,
                pixels_per_inch: 96,
            },
        )
        .expect("composite succeeds");
        assert_eq!(&output.pixels[..4], &[64, 0, 0, 64]);
    }

    #[test]
    fn animation_preview_crops_signed_outside_artwork_without_losing_it_from_tiles() {
        // Product risk: an outside-workspace stroke must remain durable while
        // never leaking into the finite page navigator.
        let layer = LayerId(7);
        let mut inside = vec![0; TILE_BYTE_LEN];
        let inside_offset = (usize::from(1_u8) * 128 + usize::from(1_u8)) * 4;
        inside[inside_offset..inside_offset + 4].copy_from_slice(&[20, 40, 60, 255]);
        let mut outside = vec![0; TILE_BYTE_LEN];
        outside[(127 * 128 + 127) * 4..(127 * 128 + 127) * 4 + 4]
            .copy_from_slice(&[200, 10, 10, 255]);
        let baseline = TileSnapshot::from_tiles([(
            TileKey {
                layer,
                mip: 0,
                x: 0,
                y: 0,
            },
            inside.clone(),
        )])
        .expect("valid inside tile");
        let with_outside = TileSnapshot::from_tiles([
            (
                TileKey {
                    layer,
                    mip: 0,
                    x: 0,
                    y: 0,
                },
                inside,
            ),
            (
                TileKey {
                    layer,
                    mip: 0,
                    x: -1,
                    y: -1,
                },
                outside,
            ),
        ])
        .expect("valid signed sparse tiles");
        let tree = LayerTree::new(GroupNode {
            clip_to_below: false,
            blend_mode: nyatidraw_api::LayerBlendMode::Normal,
            id: GroupId(1),
            name: "Root".into(),
            visible: true,
            opacity_u16: u16::MAX,
            children: vec![LayerTreeNode::Raster(LayerNode {
                mask: None,
                alpha_locked: false,
                clip_to_below: false,
                blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                id: layer,
                name: "Ink".into(),
                visible: true,
                locked: false,
                reference: false,
                opacity_u16: u16::MAX,
                content_root: ContentRootId(0),
                color_effect: None,
            })],
        })
        .expect("valid tree");
        let canvas = nyatidraw_api::CanvasSpec {
            width_px: 4,
            height_px: 4,
            pixels_per_inch: 96,
        };
        let expected =
            render_page_preview_rgba8(&baseline, &tree, canvas, 4, 4).expect("page preview");
        let actual = render_page_preview_rgba8(&with_outside, &tree, canvas, 4, 4)
            .expect("page preview with outside tile");
        assert_eq!(actual, expected);
        assert_eq!(with_outside.len(), 2, "outside artwork remains durable");
    }

    #[test]
    fn raster_thumbnail_crops_signed_outside_artwork_without_hiding_layer_pixels() {
        // Product risk: a per-layer thumbnail could expose signed outside
        // artwork or accidentally composite another layer into its row.
        let selected = LayerId(7);
        let other = LayerId(8);
        let mut selected_inside = vec![0; TILE_BYTE_LEN];
        selected_inside[4..8].copy_from_slice(&[20, 40, 60, 255]);
        selected_inside[16..20].copy_from_slice(&[30, 10, 15, 255]);
        let mut selected_outside = vec![0; TILE_BYTE_LEN];
        selected_outside[(127 * 128 + 127) * 4..(127 * 128 + 127) * 4 + 4]
            .copy_from_slice(&[200, 10, 10, 255]);
        let mut other_inside = vec![0; TILE_BYTE_LEN];
        other_inside[..4].copy_from_slice(&[1, 2, 3, 255]);
        let snapshot = TileSnapshot::from_tiles([
            (
                TileKey {
                    layer: selected,
                    mip: 0,
                    x: 0,
                    y: 0,
                },
                selected_inside,
            ),
            (
                TileKey {
                    layer: selected,
                    mip: 0,
                    x: -1,
                    y: -1,
                },
                selected_outside,
            ),
            (
                TileKey {
                    layer: other,
                    mip: 0,
                    x: 0,
                    y: 0,
                },
                other_inside,
            ),
        ])
        .expect("valid signed sparse tiles");
        let (partial, identity) = snapshot.layer_crop(selected, [4, 2]);
        assert_eq!(partial, [1, 0, 1, 1]);
        assert_eq!(snapshot.layer_crop(selected, [128; 2]).0, [1, 0, 4, 1]);
        assert_eq!(snapshot.layer_crop(other, [4, 2]).0, [0, 0, 1, 1]);
        assert_eq!(snapshot.layer_crop(selected, [4, 2]), (partial, identity));
        assert_eq!(snapshot.len(), 3, "outside artwork remains durable");
    }
}
