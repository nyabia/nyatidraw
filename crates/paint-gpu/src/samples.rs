use nyatidraw_api::{BrushEffect, ContentRootId, GroupId, LayerBlendMode, LayerId};
use nyatidraw_brush::BrushDab;
use nyatidraw_document::{GroupNode, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_tiles::color::srgb8_to_linear_premultiplied;

use super::GpuCompositeScene;
use crate::{GpuRoundDabPainter, GpuWorkingTile, LiveStrokeDisposition, StagedPlane, stage_plane};

const WIDTH: u32 = 160;
const HEIGHT: u32 = 48;
const LAYER: LayerId = LayerId(1);

/// Isolated swatch target, using the editor's device and brush shaders.
pub struct BrushSamplePainter {
    brush: GpuRoundDabPainter,
    eraser: Option<GpuRoundDabPainter>,
    tile: GpuWorkingTile,
    wet: Option<(GpuCompositeScene, Vec<u8>)>,
}

impl BrushSamplePainter {
    #[must_use]
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let brush = GpuRoundDabPainter::new(device, queue, [0.; 4]);
        let tile = brush.create_working_tile(WIDTH, HEIGHT);
        Self {
            brush,
            eraser: None,
            tile,
            wet: None,
        }
    }

    /// # Errors
    /// Returns a failure if the preview cannot be submitted on this device.
    pub fn paint(
        &mut self,
        dabs: &[BrushDab],
        color: [u8; 4],
        erase: bool,
        effect: Option<BrushEffect>,
    ) -> Result<StagedPlane, String> {
        let device = &self.brush.device;
        let queue = &self.brush.queue;
        let texture = if let Some(effect) = effect {
            if self.wet.is_none() {
                self.wet = Some(wet_target(device, queue)?);
            }
            let (scene, background) = self.wet.as_mut().ok_or("missing wet sample")?;
            scene
                .upload_layer_rgba8(LAYER, background)
                .map_err(|e| format!("{e:?}"))?;
            let token = scene
                .begin_live_stroke(LAYER)
                .map_err(|e| format!("{e:?}"))?;
            let result = scene
                .set_brush_effect(token, effect, false)
                .and_then(|()| scene.apply_live_dabs(&mut self.brush, token, dabs));
            scene
                .finish_live_stroke(token, LiveStrokeDisposition::Commit)
                .map_err(|e| format!("{e:?}"))?;
            result.map_err(|e| format!("{e:?}"))?;
            &scene.rasters[&LAYER].tile.texture
        } else {
            let background = if erase { [32, 32, 32, 255] } else { [0; 4] };
            queue.write_texture(
                self.tile.texture.as_image_copy(),
                &background.repeat((WIDTH * HEIGHT) as usize),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WIDTH * 4),
                    rows_per_image: None,
                },
                self.tile.texture.size(),
            );
            if erase {
                let eraser = self
                    .eraser
                    .get_or_insert_with(|| GpuRoundDabPainter::new_eraser(device, queue));
                eraser.apply(&self.tile, dabs);
            } else {
                let [r, g, b, a] = color.map(f32::from);
                let straight = if a > 0. {
                    [r / a, g / a, b / a, a / 255.]
                } else {
                    [0.; 4]
                };
                self.brush.set_brush_rgba(straight);
                self.brush.apply(&self.tile, dabs);
            }
            &self.tile.texture
        };
        stage_plane(
            &self.brush.device,
            &self.brush.queue,
            texture,
            wgpu::Origin3d::ZERO,
            WIDTH,
            HEIGHT,
        )
        .map_err(|e| format!("{e:?}"))
    }
}

fn wet_target(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Result<(GpuCompositeScene, Vec<u8>), String> {
    let tree = sample_tree(None)?;
    let scene =
        GpuCompositeScene::new(device, queue, [256, 128], tree).map_err(|e| format!("{e:?}"))?;
    let cold = srgb8_to_linear_premultiplied([28, 85, 154, 255]);
    let warm = srgb8_to_linear_premultiplied([249, 167, 73, 255]);
    let row: Vec<_> = (0..256)
        .flat_map(|x| {
            if x < 72 || (80..88).contains(&x) {
                cold
            } else {
                warm
            }
        })
        .collect();
    Ok((scene, row.repeat(128)))
}

pub(super) fn sample_tree(
    mask: Option<nyatidraw_document::LayerMask>,
) -> Result<LayerTree, String> {
    LayerTree::new(GroupNode {
        id: GroupId(1),
        name: "Root".into(),
        visible: true,
        opacity_u16: u16::MAX,
        clip_to_below: false,
        blend_mode: LayerBlendMode::Normal,
        children: vec![LayerTreeNode::Raster(LayerNode {
            mask,
            id: LAYER,
            name: "Sample".into(),
            visible: true,
            locked: false,
            reference: false,
            opacity_u16: u16::MAX,
            content_root: ContentRootId(0),
            color_effect: None,
            alpha_locked: false,
            clip_to_below: false,
            blend_mode: LayerBlendMode::Normal,
        })],
    })
    .map_err(|e| format!("{e:?}"))
}
