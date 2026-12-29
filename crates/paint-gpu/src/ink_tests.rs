use super::super::samples::sample_tree;
use crate::{
    GpuCompositeScene, GpuRoundDabPainter, HeadlessInk, LiveStrokeDisposition, LiveStrokeError,
    LiveStrokeToken,
};
use nyatidraw_api::{BrushEffect, LayerId, MaskId};
use nyatidraw_brush::BrushDab;
use nyatidraw_document::LayerMask;
use nyatidraw_input::Point;
use nyatidraw_paint_cpu::{SelectionMask, apply_rendered_mask};
use nyatidraw_tiles::{TILE_BYTE_LEN, TILE_EDGE, TileKey, TileSnapshot};
use std::collections::BTreeMap;
const EDGE: i32 = TILE_EDGE.cast_signed();
const LAYER: LayerId = LayerId(1);
type Pixel = [u8; 4];
type Tiles = BTreeMap<TileKey, Vec<u8>>;

fn paint(
    tiles: &mut Tiles,
    dabs: &[BrushDab],
    effect: BrushEffect,
    locked: bool,
    selection: Option<&SelectionMask>,
) {
    let before = TileSnapshot::from_tiles(std::mem::take(tiles)).unwrap();
    let edits = HeadlessInk::renderer()
        .unwrap()
        .render_effect(
            &before,
            &sample_tree(None).unwrap(),
            LAYER,
            dabs,
            effect,
            locked,
            selection.map(|s| (s.origin(), s.dimensions(), s.coverage_bytes())),
        )
        .unwrap();
    *tiles = before
        .with_replacements(edits)
        .unwrap()
        .iter()
        .map(|(key, tile)| (key, tile.pixels().to_vec()))
        .collect();
}

fn tile_index(x: i32, y: i32) -> usize {
    (y.rem_euclid(EDGE) * EDGE + x.rem_euclid(EDGE)).unsigned_abs() as usize
}

fn dab(x: f64) -> BrushDab {
    BrushDab {
        center: Point { x, y: 0.5 },
        radius_px: 4.0,
        opacity: 1.0,
        flow: 1.0,
        hardness: 1.0,
        surface: nyatidraw_brush::DabSurface::Smooth,
    }
}

fn pixel(tiles: &Tiles, x: i32, y: i32) -> Pixel {
    tiles
        .get(&TileKey::from_pixel(LAYER, EDGE, x, y))
        .map_or([0; 4], |tile| tile.as_chunks::<4>().0[tile_index(x, y)])
}

fn visible(scene: &mut GpuCompositeScene) -> Vec<u8> {
    let viewport = nyatidraw_input::ViewportTransform {
        revision: 0,
        window_origin_physical: Point::default(),
        physical_size: [320, 244],
        dpi_scale: 1.0,
        pan: Point { x: 32.0, y: 22.0 },
        zoom: 1.0,
        rotation_radians: 0.0,
        mirrored_horizontal: false,
    };
    scene.render_viewport(viewport).unwrap();
    scene.readback_display().unwrap().unwrap().pixels
}

fn replace_tip(
    scene: &mut GpuCompositeScene,
    painter: &mut GpuRoundDabPainter,
    token: LiveStrokeToken,
    wide: &[BrushDab],
    name: &str,
) {
    let settled = visible(scene);
    scene.preview_live_dabs(painter, token, wide).unwrap();
    let once = visible(scene);
    assert!(once != settled, "{name} preview never appeared");
    assert!(scene.copy_live_ink(token).is_err());
    assert_eq!(
        scene.finish_live_stroke(token, LiveStrokeDisposition::Commit),
        Err(LiveStrokeError::UnsettledTail)
    );
    scene.preview_live_dabs(painter, token, wide).unwrap();
    assert!(visible(scene) == once, "{name} accumulated twice");
    scene.discard_live_preview(token).unwrap();
    assert!(
        visible(scene) == settled,
        "{name} damaged the settled prefix"
    );
    scene.preview_live_dabs(painter, token, wide).unwrap();
}

#[test]
fn changing_the_visible_tip_cannot_double_paint_erase_or_leak_across_the_page_boundary() {
    let gpu = HeadlessInk::renderer().unwrap();
    let image: Vec<_> = (0..241 * 197)
        .flat_map(|n| {
            if n % 241 < 120 {
                [0, 74, 32, 144]
            } else {
                [80, 16, 10, 86]
            }
        })
        .collect();
    let tip = |x, y, radius_px| BrushDab {
        center: Point { x, y },
        radius_px,
        opacity: 0.37,
        ..dab(x)
    };
    for (name, effect) in [
        ("paint", None),
        ("erase", None),
        ("alpha", None),
        ("mask", None),
        ("smudge", Some(BrushEffect::Smudge)),
        ("blur", Some(BrushEffect::Blur)),
        (
            "blend",
            Some(BrushEffect::Blend(
                nyatidraw_api::LayerBlendMode::Multiply,
                [45, 22, 10, 160],
            )),
        ),
    ] {
        let mask = (name == "mask").then_some(LayerMask {
            id: MaskId(2),
            enabled: true,
            default_coverage: 255,
        });
        let mut scene = GpuCompositeScene::new(
            &gpu.device,
            &gpu.queue,
            [241, 197],
            sample_tree(mask).unwrap(),
        )
        .unwrap();
        scene.upload_layer_rgba8(LAYER, &image).unwrap();
        let original = visible(&mut scene);
        let color = [0.8, 0.1, 0.5, 0.9];
        let mut painter = match name {
            "erase" => GpuRoundDabPainter::new_eraser(&gpu.device, &gpu.queue),
            "alpha" => GpuRoundDabPainter::new_alpha_locked(&gpu.device, &gpu.queue, color),
            _ => GpuRoundDabPainter::new(&gpu.device, &gpu.queue, color),
        };
        let mut reference = None;
        for replace in [false, true] {
            let token = scene.begin_live_stroke(LAYER).unwrap();
            if let Some(mask) = mask {
                scene
                    .set_mask_brush(token, mask, [0, 0, 0, 255], false, None)
                    .unwrap();
            }
            if let Some(effect) = effect {
                scene.set_brush_effect(token, effect, false).unwrap();
            }
            let prefix = [tip(106.5, 90.5, 42.0), tip(140.5, 90.5, 42.0)];
            let end = [tip(128.5, 96.5, 37.0), tip(124.5, 101.5, 29.0)];
            scene.apply_live_dabs(&mut painter, token, &prefix).unwrap();
            if replace {
                let wide = [tip(123.5, 105.5, 256.0)];
                replace_tip(&mut scene, &mut painter, token, &wide, name);
            }
            scene.apply_live_dabs(&mut painter, token, &end).unwrap();
            let pixels = scene.read_ink_async(token).unwrap().resolve().unwrap();
            let result = (pixels, visible(&mut scene));
            if let Some(expected) = &reference {
                assert!(
                    expected == &result,
                    "{name} preview changed final pixels or tile keys"
                );
            } else {
                reference = Some(result);
            }
            scene
                .preview_live_dabs(&mut painter, token, &[tip(-1.5, 96.0, 88.0)])
                .unwrap();
            scene
                .finish_live_stroke(token, LiveStrokeDisposition::Cancel)
                .unwrap();
            assert!(
                visible(&mut scene) == original,
                "{name} cancel left a trace"
            );
        }
    }
}

fn seed(x: i32, value: Pixel) -> (TileKey, Vec<u8>) {
    let mut bytes = vec![0; TILE_BYTE_LEN];
    bytes.as_chunks_mut::<4>().0[tile_index(x, 0)] = value;
    (TileKey::from_pixel(LAYER, EDGE, x, 0), bytes)
}

#[test]
fn wet_smudge_advects_once_per_dab_independent_of_signed_seams_and_batches() {
    let red = [90, 0, 0, 90];
    for seam in [0, EDGE] {
        let x = f64::from(seam);
        let dabs = [dab(x - 0.5), dab(x + 0.5), dab(x + 1.5)];
        let mut replay = Tiles::from([seed(seam - 1, red)]);
        let mut live = replay.clone();
        for pair in dabs.windows(2) {
            paint(&mut live, pair, BrushEffect::Smudge, false, None);
        }
        paint(&mut replay, &dabs, BrushEffect::Smudge, false, None);
        assert_eq!(live, replay);
        assert_eq!(pixel(&live, seam + 1, 0), red);
        assert_eq!(pixel(&live, seam + 2, 0), [0; 4], "scan-order feedback");
        assert_eq!(pixel(&live, seam, 0), [0; 4]);
    }
}

#[test]
fn fractional_smudge_preserves_pigment_across_four_tile_corners() {
    let mut tiles = Tiles::from([seed(-1, [80, 0, 0, 80])]);
    let mut end = dab(0.0);
    end.center.y = 0.0;
    paint(
        &mut tiles,
        &[dab(-0.5), end],
        BrushEffect::Smudge,
        false,
        None,
    );
    for (x, y) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
        assert_eq!(pixel(&tiles, x, y), [20, 0, 0, 20]);
    }
}

#[test]
fn wet_blur_reads_across_the_seam_without_bleeding_writes_outside_soft_selection() {
    let mut tiles = Tiles::from([seed(-1, [90, 0, 0, 90])]);
    let mask = SelectionMask::from_coverage_at([0, 0], [1, 1], &[128]).unwrap();
    paint(
        &mut tiles,
        &[dab(0.5)],
        BrushEffect::Blur,
        false,
        Some(&mask),
    );
    assert_eq!(pixel(&tiles, -1, 0), [90, 0, 0, 90]);
    assert_eq!(pixel(&tiles, 0, 0), [5, 0, 0, 5]);
    assert_eq!(pixel(&tiles, 0, 1), [0; 4]);
}

#[test]
fn wet_blur_does_not_blacken_isolated_alpha_locked_mixtures() {
    let original = [128, 72, 39, 255];
    let mut tiles = Tiles::from([seed(0, original)]);
    let tip = BrushDab {
        radius_px: 84.0,
        ..dab(0.5)
    };
    paint(&mut tiles, &[tip], BrushEffect::Blur, true, None);
    assert_eq!(pixel(&tiles, 0, 0), original);
}

#[test]
fn wet_alpha_lock_cannot_expand_or_erode_translucent_edges() {
    for mode in [BrushEffect::Smudge, BrushEffect::Blur] {
        let mut tiles = Tiles::from([seed(-1, [90, 0, 0, 90]), seed(0, [0, 0, 60, 60])]);
        paint(&mut tiles, &[dab(-0.5), dab(0.5)], mode, true, None);
        assert!(pixel(&tiles, 0, 0)[0] > 0);
        assert_eq!(pixel(&tiles, -1, 0)[3], 90);
        assert_eq!(pixel(&tiles, 0, 0)[3], 60);
        assert_eq!(pixel(&tiles, 1, 0), [0; 4]);
        assert!(tiles.values().all(|tile| {
            tile.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3].iter().all(|&channel| channel <= p[3]))
        }));
    }
}
#[test]
fn displayed_mask_gray_preserves_coverage_opacity_and_original_pixels() {
    let source = TileSnapshot::from_tiles([(
        nyatidraw_tiles::TileKey::from_pixel(nyatidraw_api::LayerId(1), 128, 0, 0),
        vec![255; nyatidraw_tiles::TILE_BYTE_LEN],
    )])
    .unwrap();
    for default_coverage in [0, 255] {
        let mask = LayerMask {
            id: MaskId(2),
            enabled: true,
            default_coverage,
        };
        for gray in [0, 128, 255] {
            for alpha in [0, 64, 128, 255] {
                for opacity in [0.5_f32, 1.0] {
                    let color = nyatidraw_tiles::color::srgb8_to_linear_premultiplied([
                        gray, gray, gray, alpha,
                    ]);
                    let dab = BrushDab {
                        center: nyatidraw_input::Point { x: 1.5, y: 1.5 },
                        radius_px: 1.0,
                        opacity,
                        flow: 1.0,
                        hardness: 1.0,
                        surface: nyatidraw_brush::DabSurface::Smooth,
                    };
                    let render = |dab, erase| {
                        let tiles = HeadlessInk::renderer()
                            .unwrap()
                            .render_mask(
                                &source,
                                &sample_tree(Some(mask)).unwrap(),
                                LAYER,
                                &[dab],
                                color,
                                erase,
                                None,
                            )
                            .unwrap();
                        apply_rendered_mask(&source, LAYER, mask, None, tiles).unwrap()
                    };
                    let after = render(dab, false);
                    let strength = f64::from(alpha) / 255.0 * f64::from(opacity);
                    let expected = (f64::from(gray) * strength
                        + f64::from(default_coverage) * (1.0 - strength))
                        .round();
                    let actual = after.coverage_at(mask.id, default_coverage, [1, 1]);
                    assert!(
                        (f64::from(actual) - expected).abs() <= 1.0,
                        "gray={gray} alpha={alpha} opacity={opacity} default={default_coverage}: {actual} vs {expected}"
                    );
                    assert_eq!(
                        after.iter().collect::<Vec<_>>(),
                        source.iter().collect::<Vec<_>>()
                    );
                    let revealed = render(BrushDab { opacity: 1., ..dab }, true);
                    assert_eq!(revealed.coverage_at(mask.id, default_coverage, [1, 1]), 255);
                }
            }
        }
    }
}

#[test]
fn gpu_brush_coverage_and_eraser_keep_premultiplied_pixel_contract() {
    let renderer = HeadlessInk::renderer().unwrap();
    let key = TileKey::from_pixel(LAYER, EDGE, 0, 0);
    let before =
        TileSnapshot::from_tiles([(key, [128, 64, 32, 128].repeat(TILE_BYTE_LEN / 4))]).unwrap();
    let tip = BrushDab {
        opacity: 0.5,
        radius_px: 1.,
        ..dab(0.5)
    };
    for (start, flow, erase, locked, expected) in [
        (&TileSnapshot::default(), 0.5, false, false, [32, 16, 8, 32]),
        (&before, 1., true, false, [64, 32, 16, 64]),
        (&before, 1., false, true, [128, 64, 32, 128]),
    ] {
        let mut tiles = renderer
            .paint(
                start,
                LAYER,
                &[BrushDab { flow, ..tip }],
                [1., 0.5, 0.25, 128. / 255.],
                erase,
                locked,
                None,
            )
            .unwrap();
        let pixel = &tiles.iter_mut().find(|(k, _)| *k == key).unwrap().1[..4];
        assert_eq!(pixel, expected);
    }
}

#[test]
fn mixing_transfers_the_underlying_pigment_across_a_signed_seam_and_respects_pressure() {
    let mut source = dab(-0.5);
    source.opacity = 0.01;
    source.radius_px = 0.75;
    for (pickup, expected) in [(0, 0), (50, 128), (100, 255)] {
        let mut dest = dab(2.5);
        dest.surface = nyatidraw_brush::DabSurface::Material(nyatidraw_brush::Imprint {
            shape: nyatidraw_api::TipShape::Round,
            stamp: nyatidraw_api::Stamp::HEART,
            grain: nyatidraw_api::Grain::Smooth,
            angle: 0,
            aspect: 100,
            variant: 0,
            depth: 0,
            scale: 1,
            pickup,
            origin: [0; 2],
        });
        let mut raster = Tiles::from([seed(-1, [255, 0, 0, 255])]);
        paint(
            &mut raster,
            &[source, dest],
            BrushEffect::Blend(nyatidraw_api::LayerBlendMode::Normal, [0, 0, 255, 255]),
            false,
            None,
        );
        let [red, green, blue, alpha] = pixel(&raster, 2, 0);
        assert_eq!((green, alpha), (0, 255));
        assert!(
            red.abs_diff(expected) <= 4,
            "pickup {pickup} produced {red}"
        );
        assert!(red.abs_diff(255 - blue) <= 1);
    }
}

#[test]
fn pencil_and_pattern_coverage_do_not_shift_across_tile_edges() {
    use nyatidraw_api::{Grain, Stamp, TipShape};
    use nyatidraw_brush::{DabSurface, Imprint};
    let gpu = HeadlessInk::renderer().unwrap();
    let mut painter = crate::GpuRoundDabPainter::new(&gpu.device, &gpu.queue, [0., 0., 0., 1.]);
    let mut surfaces = vec![
        DabSurface::Smooth,
        DabSurface::Graphite(nyatidraw_brush::PencilGrain {
            deposit: 188,
            origin: [0, 0],
            undercoat: false,
            continuous: true,
        }),
    ];
    for &shape in TipShape::ALL {
        surfaces.push(DabSurface::Material(Imprint {
            shape,
            stamp: Stamp::HEART,
            grain: Grain::Canvas,
            angle: 6109,
            aspect: 72,
            variant: 127,
            depth: 75,
            scale: 3,
            pickup: 0,
            origin: [0; 2],
        }));
    }
    for surface in surfaces {
        let tip = BrushDab {
            center: Point {
                x: 128.125,
                y: 52.625,
            },
            radius_px: 33.875,
            hardness: 0.625,
            surface,
            ..dab(0.)
        };
        let whole = painter.create_working_tile(256, 128);
        painter.apply(&whole, &[tip]);
        let pixels = whole
            .readback_rgba8(&gpu.device, &gpu.queue)
            .unwrap()
            .pixels;
        assert!(
            pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0),
            "{surface:?}"
        );
        for x in [0, 128] {
            let part = painter.create_working_tile(128, 128);
            painter.apply(&part, &[tip.to_local(x, 0)]);
            let tile = part.readback_rgba8(&gpu.device, &gpu.queue).unwrap().pixels;
            let first = usize::try_from(x).unwrap() * 4;
            for (row, split) in pixels
                .as_chunks::<{ 256 * 4 }>()
                .0
                .iter()
                .zip(tile.as_chunks::<{ 128 * 4 }>().0)
            {
                assert_eq!(&row[first..][..128 * 4], split);
            }
        }
    }
}

#[test]
fn changing_blend_on_transparent_pixels_keeps_the_paper_grain_and_round_core_across_tiles() {
    use nyatidraw_api::LayerBlendMode;
    use nyatidraw_brush::{DabSurface, PencilGrain};
    let gpu = HeadlessInk::renderer().unwrap();
    let mut painter = GpuRoundDabPainter::new(&gpu.device, &gpu.queue, [0., 0., 0., 1.]);
    let graphite = |continuous| {
        DabSurface::Graphite(PencilGrain {
            deposit: 188,
            origin: [0; 2],
            undercoat: true,
            continuous,
        })
    };
    for surface in [DabSurface::Smooth, graphite(true), graphite(false)] {
        let tip = BrushDab {
            radius_px: 32.,
            hardness: 0.5,
            surface,
            ..dab(0.5)
        };
        let whole = painter.create_working_tile(96, 96);
        painter.apply(&whole, &[tip.to_local(-48, -48)]);
        let pixels = whole
            .readback_rgba8(&gpu.device, &gpu.queue)
            .unwrap()
            .pixels;
        let mut blended = Tiles::new();
        paint(
            &mut blended,
            &[tip],
            BrushEffect::Blend(LayerBlendMode::Multiply, [0, 0, 0, 255]),
            false,
            None,
        );
        for y in -33..=33 {
            for x in -33..=33 {
                let index = usize::try_from((y + 48) * 96 + x + 48).unwrap();
                let alpha = pixel(&blended, x, y)[3];
                assert!(
                    alpha.abs_diff(pixels[index * 4 + 3]) <= 1,
                    "{surface:?} at {x}, {y}"
                );
            }
        }
        if matches!(surface, DabSurface::Smooth) {
            let alpha = |x| pixel(&blended, x, 0)[3];
            assert_eq!(alpha(15), 255);
            assert!((126..=129).contains(&alpha(24)));
            assert_eq!(alpha(33), 0);
            assert!((0..33).all(|x| alpha(x) >= alpha(x + 1)));
        }
    }
}

#[test]
fn periodic_ink_cannot_shift_at_signed_origins_or_when_blending() {
    use nyatidraw_api::{Grain, LayerBlendMode, Stamp, TipShape};
    use nyatidraw_brush::{DabSurface, Imprint};
    let gpu = HeadlessInk::renderer().unwrap();
    let mut painter = GpuRoundDabPainter::new(&gpu.device, &gpu.queue, [0., 0., 0., 1.]);
    for (grain, pitch) in [(Grain::Hatch, 30), (Grain::Dots, 25)] {
        let tip = BrushDab {
            radius_px: 65.,
            surface: DabSurface::Material(Imprint {
                shape: TipShape::Round,
                stamp: Stamp::HEART,
                grain,
                angle: 0,
                aspect: 100,
                variant: 0,
                depth: 100,
                scale: 5,
                pickup: 0,
                origin: [0; 2],
            }),
            ..dab(0.)
        };
        let tile = painter.create_working_tile(TILE_EDGE, TILE_EDGE);
        painter.apply(&tile, &[tip.to_local(-128, -128)]);
        let negative = tile.readback_rgba8(&gpu.device, &gpu.queue).unwrap().pixels;
        let mut blended = Tiles::new();
        paint(
            &mut blended,
            &[tip],
            BrushEffect::Blend(LayerBlendMode::Multiply, [0, 0, 0, 255]),
            false,
            None,
        );
        let mut span = [255, 0];
        for y in 0..pitch {
            for x in 0..pitch {
                let alpha = pixel(&blended, x, y)[3];
                span = [span[0].min(alpha), span[1].max(alpha)];
                assert_eq!(pixel(&blended, x - pitch, y)[3], alpha);
                assert_eq!(pixel(&blended, x, y - pitch)[3], alpha);
                assert_eq!(negative[tile_index(x - pitch, y - pitch) * 4 + 3], alpha);
            }
        }
        assert_eq!(span, [0, 255]);
    }
}
