use crate::TileRenderer;
use nyatidraw_stroke::{
    MaterializationError, MaterializedStroke, StrokeCommit, StrokeMaterializer,
};
use nyatidraw_tiles::{TileKey, TileSnapshot};

impl TileRenderer {
    /// Paints a sealed stroke without reserving every changed tile in the live atlas.
    ///
    /// # Errors
    /// Returns failures from brush evaluation, GPU painting or mapping.
    pub fn render_sealed(
        &self,
        commit: &StrokeCommit,
        before: &TileSnapshot,
    ) -> Result<Vec<(TileKey, Vec<u8>)>, MaterializationError> {
        if commit.before_root != before.root() {
            return Err(MaterializationError::BeforeRootMismatch {
                expected: commit.before_root,
                actual: before.root(),
            });
        }
        let mut dabs = Vec::new();
        nyatidraw_brush::replay_round_stroke(
            &commit.brush,
            &commit.recorded,
            commit.samples(),
            &mut dabs,
        )
        .map_err(MaterializationError::BrushReplay)?;
        let [r, g, b, a] = commit.color.0.map(f32::from);
        let color = if a > 0. {
            [r / a, g / a, b / a, a / 255.]
        } else {
            [0.; 4]
        };
        self.paint(
            before,
            commit.layer,
            &dabs,
            color,
            commit.samples()[0].eraser,
            commit.alpha_locked(),
            commit
                .selection()
                .map(|m| (m.origin(), m.dimensions(), m.coverage_bytes())),
        )
        .map_err(MaterializationError::Render)
    }
}

/// Standalone renderer for CLI fixtures and recovery probes. The interactive editor
/// always supplies its live device and queue.
pub struct HeadlessInk;

impl HeadlessInk {
    /// # Errors
    /// Returns an adapter or device initialization failure for headless diagnostics.
    pub fn renderer() -> Result<&'static TileRenderer, String> {
        static DEVICE: std::sync::OnceLock<Result<TileRenderer, String>> =
            std::sync::OnceLock::new();
        DEVICE
            .get_or_init(|| {
                let instance = wgpu::Instance::default();
                let adapter = pollster::block_on(
                    instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
                )
                .map_err(|e| e.to_string())?;
                let (device, queue) =
                    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                        .map_err(|e| e.to_string())?;
                Ok(TileRenderer::new(&device, &queue))
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl StrokeMaterializer for HeadlessInk {
    fn materialize(
        &self,
        commit: &StrokeCommit,
        before: &TileSnapshot,
    ) -> Result<MaterializedStroke, MaterializationError> {
        let renderer = Self::renderer().map_err(MaterializationError::Render)?;
        let tiles = renderer.render_sealed(commit, before)?;
        MaterializedStroke::from_gpu(commit, before, tiles)
    }
}

#[cfg(test)]
mod tests {
    use nyatidraw_brush::{
        BrushEvaluator, BrushPreset, BrushPresetId, ROUND_BRUSH_ENGINE_VERSION,
        RoundBrushEvaluator, begin_round_stroke,
    };
    use nyatidraw_input::{PenButtons, Point};

    use super::*;
    use nyatidraw_api::{LayerId, SnapshotId};
    use nyatidraw_brush::BrushSnapshot;
    use nyatidraw_input::{PointerPhase, StylusSample};
    use nyatidraw_stroke::{StrokeColor, StrokeCommitError, StrokeSelection};
    use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey};
    use std::{collections::BTreeSet, sync::Arc};

    fn sample(sequence: u64, phase: PointerPhase, x: f64, y: f64, pressure: f32) -> StylusSample {
        StylusSample {
            sequence,
            timestamp_ns: sequence * 1_000,
            device_id: 3,
            phase,
            position_document: Point { x, y },
            pressure,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 7,
        }
    }

    fn sealed_commit(before: &TileSnapshot) -> StrokeCommit {
        let preset = BrushPreset {
            material: nyatidraw_brush::BrushMaterial::PLAIN,
            id: BrushPresetId(11),
            schema_version: nyatidraw_brush::ROUND_BRUSH_PRESET_SCHEMA_VERSION,
            engine_version: ROUND_BRUSH_ENGINE_VERSION,
            size_px: 20.0,
            opacity: 0.8,
            flow: 0.5,
            spacing_ratio: 0.25,
            size_pressure: true,
            opacity_pressure: false,
            size_min_ratio: 0.2,
            opacity_min_ratio: 0.1,
            hardness: 0.35,
        };
        let samples = vec![
            sample(1, PointerPhase::Begin, -4.0, 10.0, 0.4),
            sample(2, PointerPhase::Move, 20.0, 20.0, 0.7),
            sample(3, PointerPhase::End, 140.0, 40.0, 1.0),
        ];
        let mut evaluator = RoundBrushEvaluator::new(99);
        let mut dabs = Vec::new();
        let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut dabs);
        evaluator.push(&mut token, &samples[1..], &mut dabs);
        let recorded = evaluator.end(token, &mut dabs);
        StrokeCommit::seal(
            SnapshotId(1),
            LayerId(8),
            before,
            BrushSnapshot { preset },
            recorded,
            StrokeColor::new([24, 12, 6, 32]).expect("premultiplied"),
            samples,
        )
        .expect("valid fixture")
    }

    #[test]
    fn deterministic_materialization_prevents_closed_stroke_pixel_drift() {
        let before = TileSnapshot::empty();
        let commit = sealed_commit(&before);
        let left = HeadlessInk.materialize(&commit, &before).expect("GPU ink");
        let right = HeadlessInk.materialize(&commit, &before).expect("GPU ink");

        assert_eq!(
            left.after, right.after,
            "same seal must produce exact bytes"
        );
        assert_eq!(
            left.after.root(),
            right.after.root(),
            "same seal must produce the same immutable root"
        );
        assert_ne!(left.changed_tiles, []);
        let reopened = MaterializedStroke::from_snapshot(&commit, &before, right.after).unwrap();
        assert_eq!(reopened, left);
        assert!(matches!(
            MaterializedStroke::from_gpu(&commit, &before, Vec::new()),
            Err(MaterializationError::AffectedTilesChanged)
        ));
    }

    #[test]
    fn alpha_locked_replay_preserves_exact_alpha_and_legacy_identity() {
        // Product risk: a locked stroke changes silhouettes, replays differently
        // after layer settings change, or silently shares an unlocked hash.
        let tiles = [(8, -1), (8, 0), (8, 1), (9, 0)].map(|(layer, x)| {
            let pixels = (0..TILE_BYTE_LEN / 4)
                .flat_map(|index| {
                    let alpha = [0, 1, 128, 255][index % 4];
                    [0, alpha / 2, 0, alpha]
                })
                .collect::<Vec<_>>();
            (
                TileKey {
                    layer: LayerId(layer),
                    mip: 0,
                    x,
                    y: 0,
                },
                pixels,
            )
        });
        let before = TileSnapshot::from_tiles(tiles).unwrap();
        let template = sealed_commit(&before);
        for origin in [None, Some([0, 0]), Some([-8, 0])] {
            let selection = origin.map(|origin| {
                Arc::new(
                    StrokeSelection::from_packed_bits_at(
                        origin,
                        [144, 64],
                        &vec![255; 144 * 64 / 8],
                    )
                    .unwrap(),
                )
            });
            let seal = |alpha_locked, eraser| {
                let mut samples = template.samples().to_vec();
                for sample in &mut samples {
                    sample.eraser = eraser;
                }
                StrokeCommit::seal_with_options(
                    template.parent_snapshot,
                    template.layer,
                    &before,
                    template.brush,
                    template.recorded.clone(),
                    template.color,
                    samples,
                    selection.clone(),
                    alpha_locked,
                )
            };
            let unlocked = seal(false, false).unwrap();
            let legacy = StrokeCommit::seal_with_selection(
                template.parent_snapshot,
                template.layer,
                &before,
                template.brush,
                template.recorded.clone(),
                template.color,
                template.samples().to_vec(),
                selection.clone(),
            )
            .unwrap();
            assert_eq!(unlocked.id, legacy.id);
            let locked = seal(true, false).unwrap();
            assert_ne!(locked.id, unlocked.id);
            assert_eq!(seal(true, true), Err(StrokeCommitError::AlphaLockedEraser));
            let first = HeadlessInk.materialize(&locked, &before).unwrap();
            let second = HeadlessInk.materialize(&locked, &before).unwrap();
            assert_eq!(first, second);
            assert!(
                !first.changed_tiles.is_empty(),
                "fixture must actually recolor existing artwork"
            );
            for (key, original) in before.iter() {
                let actual = first.after.get(key).unwrap();
                let (origin_x, origin_y) = key.pixel_origin();
                let original = original.pixels().as_chunks::<4>().0;
                let actual = actual.pixels().as_chunks::<4>().0;
                for (index, (before, after)) in original.iter().zip(actual).enumerate() {
                    assert_eq!(
                        before[3], after[3],
                        "alpha byte must remain exact across all dabs"
                    );
                    assert!(after[..3].iter().all(|channel| *channel <= after[3]));
                    let x = i32::try_from(origin_x + i64::try_from(index % 128).unwrap()).unwrap();
                    let y = i32::try_from(origin_y + i64::try_from(index / 128).unwrap()).unwrap();
                    if key.layer != template.layer
                        || selection
                            .as_ref()
                            .is_some_and(|mask| !mask.contains_signed(x, y))
                    {
                        assert_eq!(
                            before, after,
                            "unselected and other-layer pixels must not change"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn selected_brush_and_eraser_preserve_unselected_signed_and_padding_pixels() {
        let key = |layer, x| TileKey {
            layer: LayerId(layer),
            mip: 0,
            x,
            y: 0,
        };
        let before = TileSnapshot::from_tiles(
            [key(8, -1), key(8, 0), key(8, 1), key(9, 0)]
                .map(|key| (key, [80, 60, 40, 160].repeat(TILE_BYTE_LEN / 4))),
        )
        .unwrap();
        let template = sealed_commit(&before);
        for eraser in [false, true] {
            for (selection_origin, empty) in [([0, 0], false), ([-8, -4], false), ([-8, -4], true)]
            {
                let mut packed = vec![0; (129_usize * 64).div_ceil(8)];
                if !empty {
                    for y in 0..64 {
                        for x in [0, 1, 2, 3, 128] {
                            let index = y * 129 + x;
                            packed[index / 8] |= 1 << (index % 8);
                        }
                    }
                }
                let selection = Arc::new(
                    StrokeSelection::from_packed_bits_at(selection_origin, [129, 64], &packed)
                        .unwrap(),
                );
                let mut samples = template.samples().to_vec();
                for sample in &mut samples {
                    sample.eraser = eraser;
                }
                let unrestricted = StrokeCommit::seal(
                    template.parent_snapshot,
                    template.layer,
                    &before,
                    template.brush,
                    template.recorded.clone(),
                    template.color,
                    samples.clone(),
                )
                .unwrap();
                let selected = StrokeCommit::seal_with_selection(
                    template.parent_snapshot,
                    template.layer,
                    &before,
                    template.brush,
                    template.recorded.clone(),
                    template.color,
                    samples,
                    Some(selection),
                )
                .unwrap();
                assert_ne!(
                    selected.id, unrestricted.id,
                    "coverage is part of replay identity"
                );
                let all = HeadlessInk.materialize(&unrestricted, &before).unwrap();
                let clipped = HeadlessInk.materialize(&selected, &before).unwrap();
                for (key, tile) in before.iter() {
                    let actual = clipped.after.get(key).unwrap();
                    let unrestricted = all.after.get(key).unwrap();
                    let (origin_x, origin_y) = key.pixel_origin();
                    for y in 0..128_usize {
                        for x in 0..128_usize {
                            let document_x = origin_x + i64::try_from(x).unwrap();
                            let document_y = origin_y + i64::try_from(y).unwrap();
                            let selection_x = document_x - i64::from(selection_origin[0]);
                            let selection_y = document_y - i64::from(selection_origin[1]);
                            let selected = !empty
                                && key.layer == LayerId(8)
                                && (0..64).contains(&selection_y)
                                && ((0..4).contains(&selection_x) || selection_x == 128);
                            let offset = (y * 128 + x) * 4;
                            let expected = if selected { unrestricted } else { tile };
                            assert_eq!(
                                &actual.pixels()[offset..offset + 4],
                                &expected.pixels()[offset..offset + 4],
                                "eraser={eraser} empty={empty} key={key:?} x={x} y={y}"
                            );
                        }
                    }
                }
                if empty {
                    assert_eq!(clipped.after, before);
                    assert_eq!(clipped.changed_tiles, []);
                } else {
                    assert_ne!(
                        clipped.after.root(),
                        before.root(),
                        "selected area was actually painted"
                    );
                }
            }
        }
    }

    #[test]
    fn soft_selection_replay_has_monotonic_coverage_and_preserves_zero_and_locked_alpha() {
        let before = TileSnapshot::from_tiles([-1, 0, 1].map(|x| {
            (
                TileKey {
                    layer: LayerId(8),
                    mip: 0,
                    x,
                    y: 0,
                },
                [80, 60, 40, 160].repeat(TILE_BYTE_LEN / 4),
            )
        }))
        .unwrap();
        let template = sealed_commit(&before);
        for (eraser, alpha_locked) in [(false, false), (true, false), (false, true)] {
            let mut previous: Option<TileSnapshot> = None;
            let mut identities = BTreeSet::new();
            for coverage in [0, 64, 128, 255] {
                let selection = Arc::new(
                    StrokeSelection::from_coverage_at(
                        [-16, -16],
                        [192, 80],
                        &vec![coverage; 192 * 80],
                    )
                    .unwrap(),
                );
                let mut samples = template.samples().to_vec();
                for sample in &mut samples {
                    sample.eraser = eraser;
                }
                let commit = StrokeCommit::seal_with_options(
                    template.parent_snapshot,
                    template.layer,
                    &before,
                    template.brush,
                    template.recorded.clone(),
                    template.color,
                    samples,
                    Some(selection),
                    alpha_locked,
                )
                .unwrap();
                assert!(identities.insert(commit.id.0));
                let output = HeadlessInk.materialize(&commit, &before).unwrap();
                assert_eq!(output, HeadlessInk.materialize(&commit, &before).unwrap());
                if coverage == 0 {
                    assert_eq!(output.after, before);
                }
                for (key, original) in before.iter() {
                    let after = output.after.get(key).unwrap();
                    for (index, pixel) in after.pixels().as_chunks::<4>().0.iter().enumerate() {
                        assert!(pixel[..3].iter().all(|&value| value <= pixel[3]));
                        if alpha_locked {
                            assert_eq!(pixel[3], original.pixels()[index * 4 + 3]);
                        }
                        if let Some(previous) = &previous {
                            let old_alpha = previous.get(key).unwrap().pixels()[index * 4 + 3];
                            if eraser {
                                assert!(pixel[3] <= old_alpha);
                            } else {
                                assert!(pixel[3] >= old_alpha);
                            }
                        }
                    }
                }
                previous = Some(output.after);
            }
        }
    }
}
