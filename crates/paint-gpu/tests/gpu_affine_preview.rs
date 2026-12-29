#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;

use nyatidraw_api::{
    AffineTransform, ColorAdjustment, ContentRootId, GroupId, ImageFilter, LayerBlendMode, LayerId,
    MaskId, TileCoordinate, TransformProjection,
};
use nyatidraw_document::{GroupNode, LayerMask, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_input::{Point, ViewportTransform};
use nyatidraw_paint_cpu::{
    EditLimits, SelectionMask, sample_display_pixel, transform_selection_affine,
};
use nyatidraw_paint_gpu::GpuCompositeScene;
use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey, TileSnapshot};

const PAGE: [u32; 2] = [278, 112];
const ROOT: GroupId = GroupId(1);
const GROUP: GroupId = GroupId(2);
const UNDER: LayerId = LayerId(3);
const INK: LayerId = LayerId(4);
const CLIP: LayerId = LayerId(5);
const OVER: LayerId = LayerId(6);
const VIEW: ViewportTransform = ViewportTransform {
    revision: 1,
    window_origin_physical: Point { x: 0.0, y: 0.0 },
    physical_size: [368, 176],
    dpi_scale: 1.0,
    pan: Point { x: 32.0, y: 24.0 },
    zoom: 1.0,
    rotation_radians: 0.0,
    mirrored_horizontal: false,
};

fn raster(id: LayerId, opacity_u16: u16, clip_to_below: bool) -> LayerTreeNode {
    LayerTreeNode::Raster(LayerNode {
        id,
        mask: (id == OVER).then_some(LayerMask {
            id: MaskId(7),
            enabled: true,
            default_coverage: 210,
        }),
        alpha_locked: false,
        clip_to_below,
        blend_mode: if clip_to_below {
            LayerBlendMode::Screen
        } else {
            LayerBlendMode::Normal
        },
        name: format!("Ink {id:?}"),
        visible: true,
        locked: false,
        reference: false,
        opacity_u16,
        content_root: ContentRootId(0),
        color_effect: None,
    })
}

fn group(id: GroupId, opacity_u16: u16, children: Vec<LayerTreeNode>) -> GroupNode {
    GroupNode {
        id,
        clip_to_below: false,
        blend_mode: LayerBlendMode::Normal,
        name: format!("Group {id:?}"),
        visible: true,
        opacity_u16,
        children,
    }
}

fn fixture() -> (LayerTree, TileSnapshot, SelectionMask) {
    let tree = LayerTree::new(group(
        ROOT,
        u16::MAX,
        vec![
            raster(UNDER, u16::MAX, false),
            LayerTreeNode::Group(group(
                GROUP,
                51_904,
                vec![raster(INK, 52_883, false), raster(CLIP, 38_016, true)],
            )),
            raster(OVER, u16::MAX, false),
        ],
    ))
    .unwrap();
    let mut tiles = BTreeMap::<TileKey, Vec<u8>>::new();
    let mut set = |layer, x: i32, y: i32, color: [u8; 4]| {
        let key = TileKey {
            layer,
            mip: 0,
            x: x.div_euclid(128),
            y: y.div_euclid(128),
        };
        let at = usize::try_from(y.rem_euclid(128) * 128 + x.rem_euclid(128)).unwrap() * 4;
        tiles.entry(key).or_insert_with(|| vec![0; TILE_BYTE_LEN])[at..at + 4]
            .copy_from_slice(&color);
    };
    let mut coverage = [0; 21 * 13];
    for y in 25_i32..34 {
        for x in -8_i32..9 {
            let at = usize::try_from((y - 23) * 21 + x + 10).unwrap();
            let chroma = u8::try_from((x * 11 + y * 19).rem_euclid(95)).unwrap();
            coverage[at] = match (x, y) {
                (0, 29) => 105,
                (_, _) if (x - y).rem_euclid(7) == 0 => 0,
                (_, _) if chroma < 35 => 119,
                _ => 255,
            };
            if (x + y).rem_euclid(5) != 0 {
                set(INK, x, y, [chroma, 16, 126 - chroma, 151]);
            }
            set(UNDER, x, y, [0, 64, 0, 96]);
        }
    }
    for x in 255..281 {
        for y in 100..119 {
            set(CLIP, x, y, [32, 14, 12, 45]);
            set(UNDER, x, y, [24, 0, 17, 73]);
            if x % 3 == 0 {
                set(OVER, x, y, [7, 25, 44, 111]);
            }
        }
    }
    set(INK, 9, 31, [19, 33, 60, 91]);
    set(INK, 266, 108, [27, 1, 0, 65]);
    set(INK, 144, 13, [92, 21, 10, 112]);
    (
        tree,
        TileSnapshot::from_tiles(tiles).unwrap(),
        SelectionMask::from_coverage_at([-10, 23], [21, 13], &coverage).unwrap(),
    )
}

fn projection(
    generation: u64,
    mask: &SelectionMask,
    transform: AffineTransform,
) -> TransformProjection {
    let (origin, size) = mask.bounds_signed().unwrap();
    TransformProjection {
        generation,
        transform,
        origin,
        size,
        corners_milli: [[0; 2]; 4],
        can_commit: true,
    }
}

fn pixel(scene: &GpuCompositeScene, p: [i32; 2]) -> [u8; 4] {
    let tile = TileCoordinate {
        mip: 0,
        x: p[0].div_euclid(128),
        y: p[1].div_euclid(128),
    };
    let image = scene
        .readback_resident_group_tile(ROOT, tile)
        .unwrap()
        .unwrap();
    let at = usize::try_from(p[1].rem_euclid(128)).unwrap() * usize::try_from(image.width).unwrap()
        + usize::try_from(p[0].rem_euclid(128)).unwrap();
    image.pixels[at * 4..at * 4 + 4].try_into().unwrap()
}

fn assert_display(scene: &GpuCompositeScene, expected: &TileSnapshot, delta: u8) -> Vec<u8> {
    let display = scene.readback_display().unwrap().unwrap();
    let width = usize::try_from(display.width).unwrap();
    for (at, actual) in display.pixels.as_chunks::<4>().0.iter().enumerate() {
        let [x, y] = [
            i32::try_from(at % width).unwrap() - 32,
            i32::try_from(at / width).unwrap() - 24,
        ];
        if !((-20..25).contains(&x) && (12..49).contains(&y)
            || (253..294).contains(&x) && (86..126).contains(&y)
            || [x, y] == [144, 13])
        {
            continue;
        }
        let raw = sample_display_pixel(expected, scene.tree(), [x, y], None).unwrap();
        let checker = (x.div_euclid(16) + y.div_euclid(16)) & 1 == 0;
        let outside_x = (-x).max(x - 277);
        let outside_y = (-y).max(y - 111);
        if (1..=2).contains(&outside_x.max(outside_y)) {
            assert_eq!(*actual, [0, 0, 0, 255], "viewport page border at {x},{y}");
            continue;
        }
        let background = match outside_x.max(outside_y) {
            3.. => 0.035,
            _ if checker => 0.72,
            _ => 0.58,
        };
        for (actual, raw_channel) in actual.iter().zip(raw).take(3) {
            let expected = (f64::from(raw_channel) + background * f64::from(255 - raw[3])).round();
            assert!(
                (f64::from(*actual) - expected).abs() <= f64::from(delta + 1),
                "display mismatch at {x},{y}: {actual} vs {expected}; raw {raw:?}"
            );
        }
        assert_eq!(actual[3], 255);
    }
    display.pixels
}

#[test]
fn adjustments_keep_signed_halos_partial_coverage_and_committed_composites_in_sync() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    eprintln!("GPU adjustment {} {:?}", info.name, info.backend);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let (mut tree, _, _) = fixture();
    let key = TileKey::from_pixel(INK, 128, 0, 0);
    let mut pixels = vec![0; TILE_BYTE_LEN];
    pixels[..8].copy_from_slice(&[255, 0, 0, 255, 0, 0, 255, 0]);
    let source = TileSnapshot::from_tiles([(key, pixels)]).unwrap();
    let build = |tree: &LayerTree, tiles: &TileSnapshot| {
        let mut scene = GpuCompositeScene::new(&device, &queue, PAGE, tree.clone()).unwrap();
        for (key, tile) in tiles.iter() {
            scene.upload_snapshot_tile(key, Some(tile)).unwrap();
        }
        scene.render_viewport(VIEW).unwrap();
        scene
    };
    let transfer = |scene: &GpuCompositeScene| {
        source
            .with_replacements(scene.read_adjustment_async().unwrap().resolve().unwrap())
            .unwrap()
    };
    let mut scene = build(&tree, &source);
    let before = scene.readback_display().unwrap().unwrap().pixels;
    let blur = ColorAdjustment {
        blur_radius_px: 2,
        ..Default::default()
    };
    scene
        .stage_adjustment_preview(&source, INK, None, blur)
        .unwrap();
    scene.render_viewport(VIEW).unwrap();
    let after = transfer(&scene);
    assert_eq!(after.len(), 4);
    assert_eq!(
        &after.get(key).unwrap().pixels()[..8],
        &[41, 0, 0, 41, 25, 0, 0, 25]
    );
    let diagonal = TileKey {
        x: -1,
        y: -1,
        ..key
    };
    assert_eq!(
        &after.get(diagonal).unwrap().pixels()[TILE_BYTE_LEN - 4..],
        &[15, 0, 0, 15]
    );
    let committed = build(&tree, &after)
        .readback_display()
        .unwrap()
        .unwrap()
        .pixels;
    assert_eq!(scene.readback_display().unwrap().unwrap().pixels, committed);
    assert_ne!(before, committed);
    scene.end_adjustment_preview();
    scene.render_viewport(VIEW).unwrap();
    assert_eq!(scene.readback_display().unwrap().unwrap().pixels, before);
    scene
        .stage_adjustment_preview(&source, INK, Some(([-1, 0], [2, 1], &[128, 0])), blur)
        .unwrap();
    let selected = transfer(&scene);
    assert_eq!(source.get(key), selected.get(key));
    let left = TileKey { x: -1, ..key };
    assert_eq!(
        &selected.get(left).unwrap().pixels()[508..512],
        &[13, 0, 0, 13]
    );
    scene.end_adjustment_preview();
    check_mosaic_coverage(&mut scene, &source, key);
    tree.set_alpha_locked(INK, true).unwrap();
    let mut locked = build(&tree, &source);
    check_outline(&mut scene, &mut locked, &source, key, diagonal, transfer);
    let mut scene = locked;
    check_locked_adjustments(&mut scene, &source, key);
    check_filter_selection(&mut scene, key);
    let (tree, original, _) = fixture();
    let mut scene = build(&tree, &original);
    for layer in [OVER, CLIP] {
        scene
            .stage_adjustment_preview(&original, layer, None, blur)
            .unwrap();
        scene.render_viewport(VIEW).unwrap();
        let read = scene.read_adjustment_async().unwrap().resolve().unwrap();
        let accepted = original.with_replacements(read).unwrap();
        assert_ne!(accepted, original);
        let expected = build(&tree, &accepted).readback_display().unwrap().unwrap();
        assert_eq!(
            scene.readback_display().unwrap().unwrap().pixels,
            expected.pixels
        );
        scene.end_adjustment_preview();
    }
    check_batch_boundary(&mut scene);
}

fn check_mosaic_coverage(scene: &mut GpuCompositeScene, source: &TileSnapshot, key: TileKey) {
    let value = ColorAdjustment {
        filter: ImageFilter::Mosaic {
            block: 2,
            amount: 100,
        },
        ..Default::default()
    };
    for (selection, first, second) in [
        (None, [64, 0, 0, 64], [64, 0, 0, 64]),
        (
            Some(([1, 0], [1, 1], &[128][..])),
            [255, 0, 0, 255],
            [32, 0, 0, 32],
        ),
    ] {
        scene
            .stage_adjustment_preview(source, INK, selection, value)
            .unwrap();
        let result = source
            .with_replacements(scene.read_adjustment_async().unwrap().resolve().unwrap())
            .unwrap();
        let pixels = result.get(key).unwrap().pixels();
        assert_eq!(&pixels[..4], &first);
        assert_eq!(&pixels[4..8], &second);
        assert_eq!(&pixels[8..12], &[0; 4]);
        assert_eq!(
            &pixels[512..516],
            if selection.is_none() { &first } else { &[0; 4] }
        );
        scene.end_adjustment_preview();
    }
}

fn check_outline(
    scene: &mut GpuCompositeScene,
    locked: &mut GpuCompositeScene,
    source: &TileSnapshot,
    key: TileKey,
    diagonal: TileKey,
    transfer: impl Fn(&GpuCompositeScene) -> TileSnapshot,
) {
    let outline = ColorAdjustment {
        filter: ImageFilter::PixelOutline {
            width: 2,
            color: [0, 255, 0],
            amount: 100,
        },
        ..Default::default()
    };
    scene
        .stage_adjustment_preview(source, INK, None, outline)
        .unwrap();
    let bordered = transfer(scene);
    assert_eq!(
        &bordered.get(diagonal).unwrap().pixels()[TILE_BYTE_LEN - 4..],
        &[0, 255, 0, 255]
    );
    assert_eq!(&bordered.get(key).unwrap().pixels()[..4], &[255, 0, 0, 255]);
    scene.end_adjustment_preview();
    assert!(
        locked
            .stage_adjustment_preview(source, INK, None, outline)
            .is_err()
    );
}

fn check_filter_selection(scene: &mut GpuCompositeScene, key: TileKey) {
    use ImageFilter as F;
    let mut bytes = vec![0; TILE_BYTE_LEN];
    bytes[..12].copy_from_slice(&[76, 39, 11, 137, 176, 200, 93, 255, 0, 0, 255, 0]);
    let source = TileSnapshot::from_tiles([(key, bytes)]).unwrap();
    let original = source.get(key).unwrap().pixels();
    for filter in [
        F::Levels {
            black: 25,
            white: 232,
            gamma_percent: 130,
        },
        F::Balance {
            red: -36,
            green: 30,
            blue: 20,
        },
        F::Grayscale { amount: 100 },
        F::Invert { amount: 100 },
        F::GradientMap {
            shadows: [198, 76, 18],
            lights: [255, 255, 0],
            amount: 100,
        },
        F::Threshold {
            cutoff: 128,
            amount: 80,
        },
        F::Posterize {
            steps: 4,
            amount: 100,
        },
        F::Noise {
            amount: 100,
            scale: 3,
        },
        F::Mosaic {
            block: 64,
            amount: 100,
        },
        F::Sharpen {
            radius: 3,
            amount: 150,
        },
    ] {
        let value = ColorAdjustment {
            filter,
            ..Default::default()
        };
        let mut changed = None;
        for selection in [None, Some(([-1, 0], [3, 1], &[0, 255, 0][..]))] {
            scene
                .stage_adjustment_preview(&source, INK, selection, value)
                .unwrap();
            let result = source
                .with_replacements(scene.read_adjustment_async().unwrap().resolve().unwrap())
                .unwrap();
            let pixels = result.get(key).unwrap().pixels();
            assert_ne!(&pixels[..3], &original[..3], "{filter:?}");
            assert_eq!(pixels[3], original[3], "{filter:?}");
            assert_eq!(&pixels[8..], &original[8..], "{filter:?}");
            if let Some(color) = changed {
                assert_eq!(&pixels[..4], color, "{filter:?}");
                assert_eq!(&pixels[4..8], &original[4..8], "{filter:?}");
            }
            changed = Some(pixels[..4].to_vec());
            scene.end_adjustment_preview();
        }
    }
}

fn check_locked_adjustments(scene: &mut GpuCompositeScene, source: &TileSnapshot, key: TileKey) {
    for (value, expected) in [
        (
            ColorAdjustment {
                blur_radius_px: 32,
                ..Default::default()
            },
            [255, 0, 0, 255],
        ),
        (
            ColorAdjustment {
                hue_degrees: 120,
                ..Default::default()
            },
            [0, 255, 0, 255],
        ),
        (
            ColorAdjustment {
                brightness_percent: 100,
                ..Default::default()
            },
            [255; 4],
        ),
        (
            ColorAdjustment {
                contrast_percent: -100,
                ..Default::default()
            },
            [55, 55, 55, 255],
        ),
    ] {
        scene
            .stage_adjustment_preview(source, INK, None, value)
            .unwrap();
        let read = source
            .with_replacements(scene.read_adjustment_async().unwrap().resolve().unwrap())
            .unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(&read.get(key).unwrap().pixels()[..4], &expected);
        assert_eq!(&read.get(key).unwrap().pixels()[4..8], &[0, 0, 255, 0]);
    }
    assert!(
        scene
            .stage_adjustment_preview(
                source,
                INK,
                None,
                ColorAdjustment {
                    blur_radius_px: 33,
                    ..Default::default()
                }
            )
            .is_err()
    );
    assert!(scene.copy_adjustment_preview().is_err());
}

fn check_batch_boundary(scene: &mut GpuCompositeScene) {
    let at = (64 * 128 + 64) * 4;
    let source = TileSnapshot::from_tiles((0..65).map(|x| {
        let mut bytes = vec![0; TILE_BYTE_LEN];
        bytes[at..at + 4].copy_from_slice(if x == 64 {
            &[0, 0, 255, 255]
        } else {
            &[255, 0, 0, 255]
        });
        (
            TileKey {
                layer: INK,
                mip: 0,
                x,
                y: 0,
            },
            bytes,
        )
    }))
    .unwrap();
    let adjustment = ColorAdjustment {
        blur_radius_px: 2,
        ..Default::default()
    };
    scene
        .stage_adjustment_preview(&source, INK, None, adjustment)
        .unwrap();
    let tiles = scene.read_adjustment_async().unwrap().resolve().unwrap();
    assert_eq!(tiles.len(), 65);
    assert_eq!(&tiles[63].1[at..at + 4], &[41, 0, 0, 41]);
    assert_eq!(&tiles[64].1[at..at + 4], &[0, 0, 41, 41]);
}

#[test]
fn affine_preview_matches_committable_artwork_and_restores_cached_stack() {
    pollster::block_on(async {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .unwrap();
        let info = adapter.get_info();
        eprintln!("GPU affine parity: {} ({:?})", info.name, info.backend);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .unwrap();
        let (tree, before, mask) = fixture();
        let mut scene = GpuCompositeScene::new(&device, &queue, PAGE, tree.clone()).unwrap();
        for (key, tile) in before.iter() {
            scene.upload_closed_tile(key, tile.pixels()).unwrap();
        }
        let begin = |scene: &mut GpuCompositeScene, layer| {
            scene.try_begin_affine_preview(
                layer,
                mask.origin(),
                mask.dimensions(),
                mask.coverage_bytes(),
            )
        };
        assert!(!begin(&mut scene, OVER));
        assert!(begin(&mut scene, INK)); // captures cold signed originals, not an already-rendered root
        scene.render_viewport(VIEW).unwrap();
        let baseline = assert_display(&scene, &before, 0);
        let first = AffineTransform {
            offset_milli: [269_000, 79_000],
            rotation_millidegrees: 90_000,
            flip_x: true,
            ..Default::default()
        };
        let second = AffineTransform {
            offset_milli: [1_400, -875],
            scale_ppm: [1_210_000, 845_000],
            rotation_millidegrees: 31_500,
            flip_x: false,
            flip_y: true,
        };
        let third = AffineTransform {
            flip_x: true,
            ..Default::default()
        };
        let mut previous = baseline.clone();
        for (i, transform, delta) in [(1, first, 0), (2, second, 1), (3, third, 0)] {
            let cpu = transform_selection_affine(
                &before,
                &tree,
                INK,
                &mask,
                &transform,
                EditLimits::default(),
            )
            .unwrap();
            assert!(scene.update_affine_preview(&projection(i, &mask, transform)));
            let rebuilt = scene.render_viewport(VIEW).unwrap();
            assert!(rebuilt.group_tiles_rebuilt > 0);
            let display = assert_display(&scene, &cpu.paint.after, delta);
            assert_ne!(display, previous, "pose must change observed pixels");
            previous = display;
            for point in [
                [-5, 28],
                [0, 29],
                [7, 27],
                [9, 31],
                [144, 13],
                [264, 111],
                [270, 114],
            ] {
                let expected = sample_display_pixel(&cpu.paint.after, &tree, point, None).unwrap();
                for (actual, expected) in pixel(&scene, point).into_iter().zip(expected) {
                    assert!(
                        actual.abs_diff(expected) <= delta,
                        "raw pixel mismatch at {point:?}"
                    );
                }
            }
            assert_eq!(scene.render_viewport(VIEW).unwrap().group_tiles_rebuilt, 0);
        }
        assert!(
            !scene.update_affine_preview(&projection(2, &mask, first)),
            "stale generation"
        );
        let unsupported = AffineTransform {
            offset_milli: [i64::MAX, 0],
            ..Default::default()
        };
        assert!(!scene.update_affine_preview(&projection(4, &mask, unsupported)));
        assert_eq!(scene.render_viewport(VIEW).unwrap().group_tiles_rebuilt, 0);
        assert_eq!(scene.readback_display().unwrap().unwrap().pixels, previous);
        scene.end_affine_preview();
        assert!(scene.render_viewport(VIEW).unwrap().group_tiles_rebuilt > 0);
        assert_eq!(scene.readback_display().unwrap().unwrap().pixels, baseline);
    });
}

#[test]
fn dragging_selected_artwork_cannot_change_signed_pixels_or_linked_mask_on_release() {
    use nyatidraw_paint_gpu::GpuSelectionMask;
    use nyatidraw_tiles::{COVERAGE_TILE_BYTE_LEN, CoverageTileKey};
    pollster::block_on(async {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .unwrap();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .unwrap();
        let (mut tree, before, mask) = fixture();
        tree.set_mask(
            INK,
            Some(LayerMask {
                id: MaskId(8),
                enabled: true,
                default_coverage: 210,
            }),
        )
        .unwrap();
        let before = before
            .with_coverage_replacements([-1, 0, 2].map(|x| {
                let key = CoverageTileKey {
                    mask: MaskId(8),
                    mip: 0,
                    x,
                    y: 0,
                };
                let mut bytes = vec![210; COVERAGE_TILE_BYTE_LEN];
                for (i, v) in bytes.iter_mut().enumerate().step_by(3) {
                    *v = u8::try_from(i % 251).unwrap();
                }
                (key, bytes)
            }))
            .unwrap();
        let prepare = |tiles: &TileSnapshot,
                       selection: Option<&SelectionMask>,
                       offset: [i32; 2]| {
            let mut scene = GpuCompositeScene::new(&device, &queue, PAGE, tree.clone()).unwrap();
            for (key, tile) in tiles.iter() {
                scene.upload_closed_tile(key, tile.pixels()).unwrap();
            }
            scene.replace_mask_tiles(tiles).unwrap();
            if let Some(mask) = selection {
                let moved = [0, 1].map(|i| mask.origin()[i] + offset[i]);
                let stencil = GpuSelectionMask::from_coverage(
                    &device,
                    moved,
                    mask.dimensions(),
                    mask.coverage_bytes(),
                )
                .unwrap();
                scene.set_selection_overlay(Some(&stencil));
            }
            scene
        };
        let display = |scene: &mut GpuCompositeScene| {
            scene.render_viewport(VIEW).unwrap();
            scene.readback_display().unwrap().unwrap().pixels
        };
        for selection in [None, Some(&mask)] {
            let mut scene = prepare(&before, selection, [0; 2]);
            let baseline = display(&mut scene);
            scene
                .begin_artwork_move(INK, before.iter().map(|(k, _)| k))
                .unwrap();
            for offset in [[3, -2], [268, 83], [-17, 13], [0, 0], [128, -7]] {
                scene.update_artwork_move(offset).unwrap();
                let result = nyatidraw_paint_cpu::move_raster(
                    &before,
                    &tree,
                    INK,
                    selection,
                    offset,
                    EditLimits::default(),
                )
                .unwrap();
                let rendered = display(&mut scene);
                let expected = display(&mut prepare(&result.after, selection, offset));
                if let Some(at) = rendered.iter().zip(&expected).position(|(a, b)| a != b) {
                    panic!(
                        "offset={offset:?} selection={} x={} y={} actual={} expected={}",
                        selection.is_some(),
                        (at / 4) % 368,
                        (at / 4) / 368,
                        rendered[at],
                        expected[at]
                    );
                }
            }
            scene.end_artwork_move();
            assert!(
                display(&mut scene) == baseline,
                "cancel changed source pixels"
            );
        }
    });
}
