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
    effects: Option<EffectSample>,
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
            effects: None,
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
            if self.effects.is_none() {
                self.effects = Some(EffectSample::new(device, queue)?);
            }
            let sample = self.effects.as_mut().ok_or("missing effect sample")?;
            let background = if uses_pickup(effect, dabs) {
                &sample.paint
            } else {
                &sample.values
            };
            let scene = &mut sample.scene;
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

fn uses_pickup(effect: BrushEffect, dabs: &[BrushDab]) -> bool {
    !matches!(effect, BrushEffect::Blend(..)) || dabs.iter().any(|dab| {
        matches!(dab.surface, nyatidraw_brush::DabSurface::Material(mark) if mark.pickup > 0)
    })
}

struct EffectSample {
    scene: GpuCompositeScene,
    paint: Vec<u8>,
    values: Vec<u8>,
}

impl EffectSample {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, String> {
        let scene = GpuCompositeScene::new(device, queue, [256, 128], sample_tree(None)?)
            .map_err(|e| format!("{e:?}"))?;
        let cold = srgb8_to_linear_premultiplied([28, 85, 154, 255]);
        let warm = srgb8_to_linear_premultiplied([249, 167, 73, 255]);
        let paint = (0..256)
            .flat_map(|x| {
                if x < 72 || (80..88).contains(&x) {
                    cold
                } else {
                    warm
                }
            })
            .collect::<Vec<_>>()
            .repeat(128);
        let dark = srgb8_to_linear_premultiplied([104, 104, 104, 255]);
        let light = srgb8_to_linear_premultiplied([215, 215, 215, 255]);
        let values = (0..256)
            .flat_map(|x| {
                if x < WIDTH / 3 {
                    dark
                } else if x < WIDTH * 2 / 3 {
                    [0; 4]
                } else {
                    light
                }
            })
            .collect::<Vec<_>>()
            .repeat(128);
        Ok(Self {
            scene,
            paint,
            values,
        })
    }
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
