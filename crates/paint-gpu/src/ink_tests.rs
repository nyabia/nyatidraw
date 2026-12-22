use super::super::samples::sample_tree;
use crate::HeadlessInk;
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
        grain: None,
    }
}

fn pixel(tiles: &Tiles, x: i32, y: i32) -> Pixel {
    tiles
        .get(&TileKey::from_pixel(LAYER, EDGE, x, y))
        .map_or([0; 4], |tile| tile.as_chunks::<4>().0[tile_index(x, y)])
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
                        grain: None,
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
fn pencil_grain_and_fractional_coverage_do_not_shift_across_tile_edges() {
    let gpu = HeadlessInk::renderer().unwrap();
    let mut painter = crate::GpuRoundDabPainter::new(&gpu.device, &gpu.queue, [0., 0., 0., 1.]);
    for grain in [
        None,
        Some(nyatidraw_brush::PencilGrain {
            deposit: 188,
            origin: [0, 0],
            undercoat: false,
            continuous: true,
        }),
    ] {
        let tip = BrushDab {
            center: Point {
                x: 128.125,
                y: 52.625,
            },
            radius_px: 33.875,
            hardness: 0.625,
            grain,
            ..dab(0.)
        };
        let whole = painter.create_working_tile(256, 128);
        painter.apply(&whole, &[tip]);
        let pixels = whole
            .readback_rgba8(&gpu.device, &gpu.queue)
            .unwrap()
            .pixels;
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
