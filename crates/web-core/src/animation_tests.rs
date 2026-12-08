use crate::WebDocument;
use nyatidraw_api::{
    AnimationCommand as A, CanvasSpec, EditCommand, FrameId, LayerCommand, LayerId, TrackId,
};
use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey, TileObject, TileSnapshot};

#[test]
fn fhd_sparse_animation_accepts_the_seventh_frame() {
    let canvas = CanvasSpec {
        width_px: 1920,
        height_px: 1080,
        pixels_per_inch: 96,
    };
    let mut source = WebDocument::new_with_white_background(canvas).unwrap();
    let mut drawing_layers = Vec::new();
    for name in ["drawing-a", "drawing-b"] {
        source.add_layer(name).unwrap();
        drawing_layers.push(source.active_layer());
    }
    let mut objects = source
        .snapshot()
        .iter()
        .map(|(key, tile)| (key, tile.clone()))
        .collect::<Vec<_>>();
    for (layer_index, layer) in drawing_layers.into_iter().enumerate() {
        for tile_index in 0..6 {
            let mut pixels = vec![0; TILE_BYTE_LEN];
            pixels[layer_index * 4..layer_index * 4 + 4].copy_from_slice(&[
                40 + u8::try_from(tile_index).unwrap(),
                90,
                180,
                255,
            ]);
            objects.push((
                TileKey {
                    layer,
                    mip: 0,
                    x: tile_index,
                    y: i32::try_from(layer_index).unwrap(),
                },
                TileObject::new(pixels).unwrap(),
            ));
        }
    }
    let tiles = TileSnapshot::from_objects(objects).unwrap();
    assert_eq!(tiles.total_len(), 147);
    let mut document = WebDocument::from_animation_snapshot(
        canvas,
        tiles,
        source.layers().clone(),
        source.active_layer(),
        None,
        None,
    )
    .unwrap();
    document.apply_animation_command(A::Enable).unwrap();
    let first = document.active_frame().unwrap();
    for _ in 2..=7 {
        document
            .apply_animation_command(A::Duplicate(first))
            .unwrap();
    }
    assert_eq!(document.animation_timeline().unwrap().frames().len(), 7);
    assert!(document.snapshot().total_len() > 1024);
}

#[test]
fn editing_playback_and_onion_never_mutate_another_cel_or_export_virtual_pixels() {
    let mut document = WebDocument::import_rgba8(2, 2, &[255; 16]).unwrap();
    let original_layer = document.active_layer();
    let original_tiles = document.snapshot().clone();
    document.apply_animation_command(A::Enable).unwrap();
    let first = document.active_frame().unwrap();
    document
        .apply_animation_command(A::Duplicate(first))
        .unwrap();
    let second = document.active_frame().unwrap();
    assert_ne!(document.active_layer(), original_layer);
    document.apply_edit(EditCommand::ClearActiveLayer).unwrap();
    assert_eq!(document.snapshot(), &original_tiles);
    assert_eq!(document.sample_rgba8(0, 0).unwrap(), [0; 4]);
    document
        .apply_layer_command(LayerCommand::AddRaster)
        .unwrap();
    let added = document.active_layer();
    document.delete_layer(added).unwrap();
    assert_eq!(document.snapshot(), &original_tiles);
    let history = document.undo_len();
    document.apply_animation_command(A::Select(first)).unwrap();
    assert_eq!(document.undo_len(), history);
    assert_eq!(document.active_layer(), original_layer);
    let exported = document.export_rgba8().unwrap();
    let tree = document.layers().clone();
    document.set_playback_frame(Some(second)).unwrap();
    assert_eq!(document.active_frame(), Some(first));
    assert_eq!(document.active_layer(), original_layer);
    assert_eq!(document.export_rgba8().unwrap(), exported);
    document.set_playback_frame(None).unwrap();
    document.apply_animation_command(A::Select(second)).unwrap();
    let clean = document.export_rgba8().unwrap();
    assert_eq!(clean, vec![0; 16]);
    let display = nyatidraw_editor::animation_display::build_frame_display(
        document.layers(),
        document.snapshot(),
        document.animation_timeline(),
        Some(second),
        document.canvas(),
        true,
        128 * 1024 * 1024,
    )
    .unwrap();
    document.set_animation_display(Some(display));
    let presented = |document: &WebDocument| {
        nyatidraw_paint_cpu::flatten_layer_tree_rgba8(
            document.display_snapshot(),
            document.display_layers(),
            document.canvas(),
        )
        .unwrap()
        .pixels
    };
    assert_eq!(presented(&document), [64, 16, 16, 64].repeat(4));
    assert_eq!(document.sample_rgba8(0, 0).unwrap(), [0; 4]);
    assert_eq!(document.layers(), &tree);
    assert_eq!(document.snapshot(), &original_tiles);
    assert_eq!(document.export_rgba8().unwrap(), clean);
    assert_eq!(document.undo_len(), history);
    assert!(document.encode_portable().is_err());
    document.set_playback_frame(Some(first)).unwrap();
    assert_eq!(presented(&document), vec![255; 16]);
    assert_eq!(document.export_rgba8().unwrap(), clean);
    document.set_playback_frame(None).unwrap();
    assert_eq!(presented(&document), clean);
}

#[test]
fn timeline_history_and_resource_rejection_preserve_atomic_artwork() {
    let mut document = WebDocument::default();
    document.apply_animation_command(A::Enable).unwrap();
    let frame = document.active_frame().unwrap();
    let original = document.animation_timeline().unwrap().clone();
    let root = document.snapshot().root();
    let history = document.undo_len();
    assert!(
        document
            .apply_animation_command_checked(A::Duplicate(frame), |_, _| Err("budget".into()))
            .is_err()
    );
    assert_eq!(document.animation_timeline(), Some(&original));
    assert_eq!(document.undo_len(), history);
    document
        .apply_animation_command(A::SetDuration {
            frame,
            duration_ms: 234,
        })
        .unwrap();
    assert_eq!(document.snapshot().root(), root);
    assert_eq!(
        document.animation_timeline().unwrap().frames()[0].duration_ms,
        234
    );
    document.undo().unwrap();
    assert_eq!(document.animation_timeline(), Some(&original));
    document.redo().unwrap();
    assert_eq!(
        document.animation_timeline().unwrap().frames()[0].duration_ms,
        234
    );
    document
        .apply_animation_command(A::InsertBlank { after: frame })
        .unwrap();
    document.undo().unwrap();
    assert_eq!(document.active_frame(), Some(frame));
    assert!(
        document
            .render_layers()
            .raster(document.active_layer())
            .is_some()
    );
}

#[test]
fn sparse_track_rows_keep_their_stack_order_after_deleting_an_exposure() {
    let mut doc = WebDocument::default();
    let bottom = doc.active_layer();
    doc.add_layer("Top").unwrap();
    let top = doc.active_layer();
    doc.apply_animation_command(A::Enable).unwrap();
    let first = doc.active_frame().unwrap();
    let timeline = doc.animation_timeline().unwrap();
    let top = timeline.track_of_layer(top).unwrap();
    let bottom = timeline.track_of_layer(bottom).unwrap();
    doc.apply_animation_command(A::InsertBlank { after: first })
        .unwrap();
    let second = doc.active_frame().unwrap();
    for frame in [second, first] {
        doc.apply_animation_command(A::DeleteExposure { track: top, frame })
            .unwrap();
        for time in [first, second] {
            doc.apply_animation_command(A::Select(time)).unwrap();
            let projection = nyatidraw_editor::animation::animation_projection(
                doc.animation_timeline(),
                doc.layers(),
                doc.active_layer(),
                Some(time),
                false,
                true,
                false,
            );
            assert_eq!(
                projection
                    .tracks
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                [top, bottom]
            );
            assert_eq!(
                projection.tracks[0].frames,
                [if frame == first { second } else { first }]
            );
        }
        doc.undo().unwrap();
    }
}

#[test]
fn layer_track_edits_preserve_other_pixels_across_reorder_delete_and_history() {
    let mut doc = WebDocument::import_rgba8(1, 1, &[32, 96, 160, 255]).unwrap();
    let ink = doc.active_layer();
    doc.apply_layer_command(LayerCommand::DuplicateRaster(ink))
        .unwrap();
    let paper = doc.active_layer();
    doc.rename_layer(ink, "same").unwrap();
    doc.rename_layer(paper, "same").unwrap();
    doc.set_active_layer(ink).unwrap();
    doc.apply_animation_command(A::Enable).unwrap();
    let first = doc.active_frame().unwrap();
    let track = doc
        .animation_timeline()
        .unwrap()
        .track_of_layer(ink)
        .unwrap();
    let backing = doc
        .animation_timeline()
        .unwrap()
        .track_of_layer(paper)
        .unwrap();
    assert_ne!(track, backing);

    doc.apply_animation_command(A::Duplicate(first)).unwrap();
    let second = doc.active_frame().unwrap();
    let ink2 = doc.active_layer();
    let second_cel = *doc
        .animation_timeline()
        .unwrap()
        .cel_for_frame(second)
        .unwrap();
    let paper2 = doc
        .animation_timeline()
        .unwrap()
        .layer_for_track(second_cel.id, backing)
        .unwrap();
    assert_ne!(ink2, paper2);
    doc.rename_layer(ink2, "renamed").unwrap();
    doc.apply_layer_command(LayerCommand::Reorder {
        node: nyatidraw_api::LayerTreeNodeId::Raster(ink2),
        new_parent: second_cel.root_group,
        index: 1,
    })
    .unwrap();
    doc.apply_animation_command(A::Select(first)).unwrap();
    assert_eq!(doc.active_layer(), ink);
    doc.apply_animation_command(A::SelectExposure {
        track,
        frame: second,
    })
    .unwrap();
    assert_eq!(doc.active_layer(), ink2);
    let projection = nyatidraw_editor::animation::animation_projection(
        doc.animation_timeline(),
        doc.layers(),
        ink2,
        Some(second),
        false,
        true,
        false,
    );
    assert_eq!(projection.active_track, Some(track));
    assert_eq!(projection.tracks[0].id, backing);
    assert_eq!(projection.tracks[1].id, track);
    assert_eq!(projection.tracks[1].name, "renamed");
    assert_eq!(projection.tracks[1].frames, [first, second]);

    doc.apply_animation_command(A::InsertBlank { after: second })
        .unwrap();
    let third = doc.active_frame().unwrap();
    let blank = doc.active_layer();
    let timeline = doc.animation_timeline().unwrap();
    let paper3 = timeline
        .layer_for_track(timeline.cel_for_frame(third).unwrap().id, backing)
        .unwrap();
    let key = |layer| TileKey {
        layer,
        mip: 0,
        x: 0,
        y: 0,
    };
    assert_eq!(timeline.track_of_layer(blank), Some(track));
    assert!(doc.snapshot().get(key(blank)).is_none());
    for layer in [ink, ink2, paper2, paper3] {
        assert!(std::ptr::eq(
            doc.snapshot().get(key(layer)).unwrap().pixels().as_ptr(),
            doc.snapshot().get(key(paper)).unwrap().pixels().as_ptr(),
        ));
    }
    assert_exposure_delete_and_history(&mut doc, second, track, backing, ink, ink2, paper2);
}

fn assert_exposure_delete_and_history(
    doc: &mut WebDocument,
    second: FrameId,
    track: TrackId,
    backing: TrackId,
    ink: LayerId,
    ink2: LayerId,
    paper2: LayerId,
) {
    let key = |layer| TileKey {
        layer,
        mip: 0,
        x: 0,
        y: 0,
    };
    let timeline = doc.animation_timeline().unwrap();
    let second_cel = *timeline.cel_for_frame(second).unwrap();
    let before = doc.snapshot().clone();
    let frames = timeline.frames().to_vec();
    doc.apply_animation_command(A::DeleteExposure {
        track,
        frame: second,
    })
    .unwrap();
    assert_eq!(doc.active_layer(), paper2);
    assert!(doc.snapshot().get(key(ink2)).is_none());
    assert_eq!(doc.snapshot().get(key(ink)), before.get(key(ink)));
    assert_eq!(doc.snapshot().get(key(paper2)), before.get(key(paper2)));
    assert_eq!(doc.animation_timeline().unwrap().frames(), frames);
    assert!(
        doc.apply_animation_command(A::DeleteExposure {
            track: backing,
            frame: second
        })
        .is_err()
    );
    doc.undo().unwrap();
    assert_eq!(doc.snapshot(), &before);
    assert_eq!(
        doc.animation_timeline()
            .unwrap()
            .layer_for_track(second_cel.id, track),
        Some(ink2)
    );
    doc.redo().unwrap();
    assert!(
        doc.animation_timeline()
            .unwrap()
            .layer_for_track(second_cel.id, track)
            .is_none()
    );
    doc.apply_animation_command(A::SelectExposure {
        track,
        frame: second,
    })
    .unwrap();
    assert_eq!(doc.active_frame(), Some(second));
    assert_eq!(
        doc.animation_timeline()
            .unwrap()
            .track_of_layer(doc.active_layer()),
        Some(track)
    );
    assert!(doc.snapshot().get(key(doc.active_layer())).is_none());
    assert_eq!(doc.snapshot().get(key(paper2)), before.get(key(paper2)));
}

#[test]
fn missing_legacy_track_detaches_only_the_clicked_time_from_a_shared_cel() {
    use nyatidraw_document::{AnimationFrame, AnimationTimeline, FrameId};

    let mut source = WebDocument::import_rgba8(1, 1, &[255; 4]).unwrap();
    source.apply_animation_command(A::Enable).unwrap();
    let first = source.active_frame().unwrap();
    let first_layer = source.active_layer();
    source.apply_animation_command(A::Duplicate(first)).unwrap();
    let second = source.active_frame().unwrap();
    let timeline = source.animation_timeline().unwrap();
    let second_cel = timeline.cel_for_frame(second).unwrap().id;
    let third = FrameId(999);
    let mut frames = timeline.frames().to_vec();
    frames.push(AnimationFrame {
        id: third,
        cel: second_cel,
        duration_ms: 100,
    });
    let legacy = AnimationTimeline::new(frames, timeline.cels().to_vec(), source.layers()).unwrap();
    let track = legacy.track_of_layer(first_layer).unwrap();
    assert_eq!(legacy.layer_for_track(second_cel, track), None);
    let mut doc = WebDocument::from_animation_snapshot(
        source.canvas(),
        source.snapshot().clone(),
        source.layers().clone(),
        first_layer,
        Some(legacy),
        Some(first),
    )
    .unwrap();
    doc.apply_animation_command(A::SelectExposure {
        track,
        frame: second,
    })
    .unwrap();
    let timeline = doc.animation_timeline().unwrap();
    assert_ne!(timeline.cel_for_frame(second).unwrap().id, second_cel);
    assert_eq!(timeline.cel_for_frame(third).unwrap().id, second_cel);
    assert_eq!(timeline.layer_for_track(second_cel, track), None);
    assert_eq!(timeline.track_of_layer(doc.active_layer()), Some(track));
    assert!(
        doc.snapshot()
            .iter()
            .all(|(key, _)| key.layer != doc.active_layer())
    );
    doc.apply_animation_command(A::Select(third)).unwrap();
    assert_eq!(doc.export_rgba8().unwrap(), source.export_rgba8().unwrap());
}
