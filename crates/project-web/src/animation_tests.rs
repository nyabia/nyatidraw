use crate::{RecoveryWriter, WebProject};
use nyatidraw_api::{AnimationCommand as A, EditCommand};
use nyatidraw_project::encode_animation_timeline;
use nyatidraw_web_core::WebDocument;

#[test]
fn animation_worker_metadata_only_save_survives_fresh_process_without_losing_inactive_cels() {
    const REOPEN: &str = "NYATIDRAW_WEB_ANIMATION_REOPEN";
    if let Some(path) = std::env::var_os(REOPEN) {
        let path = std::path::PathBuf::from(path);
        let bytes = std::fs::read(&path).unwrap();
        let mut web = WebProject::decode_ntdr(&bytes).unwrap();
        assert_eq!(
            web.snapshot().root().hash.0.as_slice(),
            std::fs::read(path.with_extension("root")).unwrap()
        );
        assert_eq!(
            encode_animation_timeline(web.animation_timeline()).unwrap(),
            std::fs::read(path.with_extension("timeline")).unwrap()
        );
        let timeline = web.animation_timeline().unwrap().clone();
        assert_eq!(timeline.exposures().len(), 2);
        assert_eq!(timeline.exposures()[0].track, timeline.exposures()[1].track);
        assert_eq!(timeline.frames()[1].duration_ms, 237);
        web.apply_animation_command(A::Select(timeline.frames()[0].id))
            .unwrap();
        assert_eq!(web.export_rgba8().unwrap(), vec![255; 16]);
        web.apply_animation_command(A::Select(timeline.frames()[1].id))
            .unwrap();
        assert_eq!(web.export_rgba8().unwrap(), vec![0; 16]);
        return;
    }
    let mut web = WebProject::from_document(WebDocument::import_rgba8(2, 2, &[255; 16]).unwrap());
    web.apply_animation_command(A::Enable).unwrap();
    let first = web.active_frame().unwrap();
    web.apply_animation_command(A::Duplicate(first)).unwrap();
    let second = web.active_frame().unwrap();
    web.apply_edit(EditCommand::ClearActiveLayer).unwrap();
    let mut writer = RecoveryWriter::default();
    let initial = web.prepare_recovery(1, 1, None).unwrap();
    let initial_bytes = writer.stage(&initial.bytes).unwrap();
    writer.accept().unwrap();
    let root = web.snapshot().root();
    web.apply_animation_command(A::SetDuration {
        frame: second,
        duration_ms: 237,
    })
    .unwrap();
    let delta = web
        .prepare_recovery(1, 2, Some(&initial.checkpoint))
        .unwrap();
    let bytes = writer.stage(&delta.bytes).unwrap();
    assert_eq!(web.snapshot().root(), root);
    assert_ne!(bytes, initial_bytes);
    writer.accept().unwrap();
    let expected = encode_animation_timeline(web.animation_timeline()).unwrap();
    let path = std::env::temp_dir().join(format!(
        "nyatidraw-web-animation-{}-{}.ntdr",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&path, &bytes).unwrap();
    std::fs::write(path.with_extension("root"), root.hash.0).unwrap();
    std::fs::write(path.with_extension("timeline"), expected).unwrap();
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "animation_tests::animation_worker_metadata_only_save_survives_fresh_process_without_losing_inactive_cels"])
        .env(REOPEN, &path).status().unwrap().success());
    for file in [
        path.with_extension("root"),
        path.with_extension("timeline"),
        path,
    ] {
        std::fs::remove_file(file).unwrap();
    }
    let next = web.prepare_recovery(1, 3, Some(&delta.checkpoint)).unwrap();
    for magic in [b"NYWORK05", b"NYWORK07"] {
        let mut downgraded = next.bytes.clone();
        downgraded[..8].copy_from_slice(magic);
        assert!(writer.stage(&downgraded).is_err());
    }
    let correct = web.prepare_recovery(1, 3, Some(&delta.checkpoint)).unwrap();
    assert!(writer.stage(&correct.bytes).is_ok());
}

#[test]
fn animated_download_and_recovery_save_the_selected_link_not_playback() {
    use nyatidraw_api::FrameId;
    use nyatidraw_document::{AnimationFrame, AnimationTimeline};

    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let mut document = WebDocument::import_rgba8(2, 2, &red.repeat(4)).unwrap();
    document.apply_animation_command(A::Enable).unwrap();
    let first = document.active_frame().unwrap();
    document
        .apply_animation_command(A::Duplicate(first))
        .unwrap();
    document.apply_edit(EditCommand::SelectAll).unwrap();
    document
        .apply_edit(EditCommand::FillSelection { color: blue })
        .unwrap();
    let timeline = document.animation_timeline().unwrap();
    let [first_frame, second_frame] = timeline.frames() else {
        panic!("expected two distinct cels");
    };
    let linked = FrameId(500);
    let timeline = AnimationTimeline::new(
        vec![
            AnimationFrame {
                duration_ms: 173,
                ..*first_frame
            },
            AnimationFrame {
                duration_ms: 231,
                ..*second_frame
            },
            AnimationFrame {
                id: linked,
                duration_ms: 517,
                ..*second_frame
            },
        ],
        timeline.cels().to_vec(),
        document.layers(),
    )
    .unwrap();
    let mut web = WebProject::from_document(
        WebDocument::from_animation_snapshot(
            document.canvas(),
            document.snapshot().clone(),
            document.layers().clone(),
            document.active_layer(),
            Some(timeline.clone()),
            Some(linked),
        )
        .unwrap(),
    );
    assert_eq!(web.export_rgba8().unwrap(), blue.repeat(4));
    web.set_playback_frame(Some(first)).unwrap();
    assert_eq!(web.export_rgba8().unwrap(), blue.repeat(4));

    let mut writer = RecoveryWriter::default();
    let packet = web.prepare_recovery(1, 1, None).unwrap();
    let recovery = writer.stage(&packet.bytes).unwrap();
    writer.accept().unwrap();
    let download = web.encode_ntdr().unwrap();
    assert_eq!(web.display_frame(), Some(first));
    for bytes in [&download, &recovery] {
        let mut reopened = WebProject::decode_ntdr(bytes).unwrap();
        assert_eq!(reopened.animation_timeline(), Some(&timeline));
        assert_eq!(reopened.snapshot().root(), document.snapshot().root());
        assert_eq!(reopened.active_frame(), Some(linked));
        assert_eq!(reopened.export_rgba8().unwrap(), blue.repeat(4));
        reopened.apply_animation_command(A::Select(first)).unwrap();
        assert_eq!(reopened.export_rgba8().unwrap(), red.repeat(4));
    }

    let database = crate::MemoryProjectDb::open(&download, crate::MAX_NTDR_BYTES).unwrap();
    database.db().persist_active_frame(None).unwrap();
    let legacy = WebProject::decode_ntdr(&database.into_bytes().unwrap()).unwrap();
    assert_eq!(legacy.active_frame(), Some(timeline.frames()[1].id));
    assert_eq!(legacy.export_rgba8().unwrap(), blue.repeat(4));
}
