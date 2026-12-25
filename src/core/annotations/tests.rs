use super::*;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::File,
    sync::atomic::{AtomicUsize, Ordering},
};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/annotations/synthetic.scrawl")
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let folder = std::env::temp_dir().join(format!(
            "sidenote-annotations-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }
    fn bundle(&self, name: &str, json: &str) -> PathBuf {
        let folder = self.0.join(format!("{name}.scrawl"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("scrawl.json"), json).unwrap();
        folder
    }
    fn hex_bundle(&self, name: &str, json: &str) -> PathBuf {
        let folder = self.0.join(format!("{name}.hexannotation"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("annotation.json"), json).unwrap();
        folder
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn parses_fixture_and_preserves_mark_numbers_while_ordering_frames() {
    let capture = read_capture(&fixture()).unwrap();
    assert_eq!(capture.data.marks.len(), 3);
    assert_eq!(capture.word_count(), 12);
    assert_eq!(capture.app(), "Northwind Board");
    assert_eq!(
        capture
            .data
            .keyframes
            .iter()
            .map(|f| f.index)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    for (i, mark) in capture.data.marks.iter().enumerate() {
        assert_eq!(
            capture.frame_for_mark(mark).unwrap().index,
            if i < 2 { 1 } else { 2 }
        );
    }
    assert!(
        capture
            .frame_path(&capture.data.keyframes[0])
            .unwrap()
            .ends_with("frames/frame-01.png")
    );
}

#[test]
fn tolerates_missing_optional_and_unknown_fields() {
    let temp = Temp::new();
    let folder = temp.bundle(
        "minimal",
        r#"{"id":"minimal","newField":42,"marks":[{}],"keyframes":[{"index":7,"unknown":true}]}"#,
    );
    let c = read_capture(&folder).unwrap();
    assert_eq!(c.app(), "Screen capture");
    assert_eq!(c.title(), "Untitled capture");
    assert_eq!(c.word_count(), 0);
    assert!(c.words_for_mark(&c.data.marks[0]).is_empty());
    assert!(c.frame_for_mark(&c.data.marks[0]).is_none());
    assert!(c.frame_path(&c.data.keyframes[0]).is_err());
    let nulls: Scrawl = serde_json::from_str(r#"{"target":{"app":null,"windowTitle":null},"marks":[{"frame":null,"boxNorm":null,"description":null}]}"#).unwrap();
    assert!(nulls.marks[0].frame.is_none());
    let pending: Scrawl =
        serde_json::from_str(r#"{"target":null,"transcript":null,"marks":null,"keyframes":null}"#)
            .unwrap();
    assert!(pending.marks.is_empty());
    assert!(pending.transcript.words.is_empty());
}

#[test]
fn word_window_includes_overlapping_words_at_both_three_second_boundaries() {
    assert_eq!(WORD_WINDOW_SECONDS, 3.0);
    let mut c = read_capture(&fixture()).unwrap();
    let mark = Mark {
        t0: 6.0,
        t1: 7.0,
        ..Default::default()
    };
    c.data.transcript.words = [
        (2.0, 2.99, "before"),
        (2.9, 3.0, "left"),
        (6.0, 6.5, "during"),
        (9.9, 10.0, "right."),
        (10.01, 11.0, "after"),
    ]
    .into_iter()
    .map(|(t0, t1, text)| Word {
        t0,
        t1,
        text: text.into(),
    })
    .collect();
    assert_eq!(
        c.words_for_mark(&mark)
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>(),
        ["left", "during", "right."]
    );
    let early = Mark {
        t0: 0.2,
        t1: 0.3,
        ..Default::default()
    };
    assert_eq!(c.words_for_mark(&early).len(), 3);
}

#[test]
fn nearby_words_finish_a_sentence_or_segment_without_exceeding_eight_seconds() {
    let mut c = read_capture(&fixture()).unwrap();
    let words = c.words_for_mark(&c.data.marks[1]);
    assert_eq!(words.last().unwrap().text, "Friday.");
    c.data.transcript.words = vec![
        Word {
            t0: 2.0,
            t1: 3.0,
            text: "Start".into(),
        },
        Word {
            t0: 8.0,
            t1: 8.5,
            text: "middle".into(),
        },
        Word {
            t0: 12.0,
            t1: 12.5,
            text: "finish".into(),
        },
        Word {
            t0: 15.5,
            t1: 16.0,
            text: "too late.".into(),
        },
    ];
    c.data.transcript.segments = vec![Word {
        t0: 2.0,
        t1: 12.5,
        text: "Start middle finish".into(),
    }];
    let mark = Mark {
        t0: 5.0,
        t1: 6.0,
        ..Default::default()
    };
    assert_eq!(c.words_for_mark(&mark).last().unwrap().text, "finish");
    c.data.transcript.segments.clear();
    assert_eq!(c.words_for_mark(&mark).last().unwrap().text, "finish");
    assert!(
        c.words_for_mark(&mark)
            .iter()
            .all(|w| w.t1 <= mark.t1 + WORD_END_LIMIT_SECONDS)
    );
}

#[test]
fn redaction_crop_and_downscale_preserve_original_and_opaque_pixels() {
    use super::media::*;
    let original = image::RgbaImage::from_pixel(3200, 1600, image::Rgba([210, 40, 60, 77]));
    let masks = [[0.25, 0.25, 0.5, 0.5]];
    let sent = bake(&downscale(&bake(&original, &masks)), &masks);
    assert_eq!((sent.width(), sent.height()), (1568, 784));
    assert_eq!(sent.get_pixel(784, 392).0, [0, 0, 0, 255]);
    for y in 196..588 {
        for x in 392..1176 {
            assert_eq!(sent.get_pixel(x, y).0, [0, 0, 0, 255]);
        }
    }
    assert!(original.pixels().all(|p| p.0 == [210, 40, 60, 77]));
    assert_eq!(original.get_pixel(1600, 800).0, [210, 40, 60, 77]);
    assert_eq!(
        crop_rect([0.2, 0.2, 0.4, 0.4], 1000, 500),
        Some([140, 70, 520, 260])
    );
    assert_eq!(
        crop_rect([0.0, 0.0, 1.0, 1.0], 100, 50),
        Some([0, 0, 100, 50])
    );
    assert!(crop_rect([f32::NAN, 0.0, 0.5, 0.5], 100, 50).is_none());
    assert_eq!(
        downscale(&image::RgbaImage::new(20, 10)).dimensions(),
        (20, 10)
    );
}

#[test]
fn approval_bakes_every_derivative_validates_schema_and_detects_changed_images() {
    use super::{media::*, note};
    let temp = Temp::new();
    let c = read_capture(&fixture()).unwrap();
    let original = fs::read(c.frame_path(&c.data.keyframes[0]).unwrap()).unwrap();
    let reviewed = vec![
        ReviewFrame {
            index: 1,
            included: true,
            masks: vec![[0.0, 0.0, 1.0, 1.0]],
        },
        ReviewFrame {
            index: 2,
            included: false,
            masks: Vec::new(),
        },
    ];
    let approved = approve(&c, &reviewed, &temp.0).unwrap();
    approved.verify().unwrap();
    assert_eq!(approved.approval.frames.len(), 1);
    for file in approved.approval.file_hashes.keys() {
        let image = image::open(approved.folder.join(file)).unwrap().to_rgba8();
        assert!(image.pixels().all(|p| p.0 == [0, 0, 0, 255]));
    }
    assert_eq!(
        fs::read(c.frame_path(&c.data.keyframes[0]).unwrap()).unwrap(),
        original
    );
    let frame = &approved.approval.frames[0];
    let prompt = note::frame_prompt(frame);
    assert!(prompt.contains("mark_number"));
    assert!(prompt.contains("Workshop navigation"));
    assert!(prompt.contains("Never invent names or numbers"));
    let note = note::synthetic_note(&approved);
    note::validate(&note, &approved).unwrap();
    assert!(note::notebook_prompt(&approved, &[]).contains("keyframe_reason"));
    let mut bad = note.clone();
    bad["figures"][0]["callouts"][0]["mark_number"] = serde_json::json!(999);
    assert!(note::validate(&bad, &approved).is_err());
    let mut bad = note.clone();
    bad["figures"][0]["callouts"][0]["mark_number"] = serde_json::json!(1.0);
    assert!(note::validate(&bad, &approved).is_err());
    let mut bad = note.clone();
    bad["unexpected"] = serde_json::json!(true);
    assert!(note::validate(&bad, &approved).is_err());
    let mut bad = note.clone();
    bad["figures"][0]["callouts"][0]["evidence_refs"] = serde_json::json!(["unknown"]);
    assert!(note::validate(&bad, &approved).is_err());
    fs::write(approved.folder.join(&frame.original), "changed").unwrap();
    assert!(approved.verify().is_err());
}

#[test]
fn stale_job_and_cancel_cannot_publish_over_new_job() {
    let epochs = super::generation::Epoch::default();
    let old = epochs.begin();
    assert!(old.current());
    let current = epochs.begin();
    assert!(!old.current());
    assert!(old.check().is_err());
    assert!(current.current());
    current.cancel.stop();
    assert!(current.check().is_err());
    let fresh = epochs.begin();
    epochs.invalidate();
    assert!(!fresh.current());
}

#[test]
fn real_claude_synthetic_note_matches_the_current_schema_and_evidence() {
    let temp = Temp::new();
    let capture = read_capture(&fixture()).unwrap();
    let review: Vec<_> = capture
        .data
        .keyframes
        .iter()
        .enumerate()
        .map(|(i, f)| super::media::ReviewFrame {
            index: f.index,
            included: true,
            masks: if i == 0 {
                vec![super::media::SYNTHETIC_MASK]
            } else {
                Vec::new()
            },
        })
        .collect();
    let approved = super::media::approve(&capture, &review, &temp.0).unwrap();
    let value = serde_json::from_str(include_str!(
        "../../../tools/ui-fixtures/annotation-note.json"
    ))
    .unwrap();
    super::note::validate(&value, &approved).unwrap();
}

#[test]
fn image_transports_use_chosen_model_and_actual_png_bytes() {
    use super::{generation::*, media::*};
    use crate::core::notes::Helper;
    let path = fixture().join("frames/frame-01.png");
    let input = claude_message("Only these approved pixels", std::slice::from_ref(&path)).unwrap();
    let input: serde_json::Value = serde_json::from_str(&input).unwrap();
    assert_eq!(
        input["message"]["content"][2]["source"]["media_type"],
        "image/png"
    );
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(
                input["message"]["content"][2]["source"]["data"]
                    .as_str()
                    .unwrap()
            )
            .unwrap(),
        fs::read(&path).unwrap()
    );
    let options = Options {
        helper: Helper::Claude,
        model: "chosen-model".into(),
    };
    let args = command_args(&options, "low", std::slice::from_ref(&path), false);
    assert!(args.windows(2).any(|a| a == ["--model", "chosen-model"]));
    assert!(args.windows(2).any(|a| a == ["--tools", ""]));
    assert!(args.windows(2).any(|a| a == ["--effort", "low"]));
    let args = command_args(
        &Options {
            helper: Helper::Codex,
            model: "chosen-codex-model".into(),
        },
        "medium",
        &[path],
        true,
    );
    assert!(args.contains(&"--image".into()));
    assert!(args.contains(&"--output-schema".into()));
    assert_eq!(
        super::generation::stream_preview(r#"{"title":"Workshop","summary":"Paper ca"#),
        "Workshop\n\nPaper ca"
    );
    assert_eq!(LONG_EDGE, 1568);
    let mut schema: serde_json::Value = serde_json::from_str(super::note::SCHEMA).unwrap();
    schema.as_object_mut().unwrap().remove("$schema");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&super::note::cli_schema()).unwrap(),
        schema
    );
}

#[test]
fn frame_references_match_indices_or_files_without_guessing_nearest_time() {
    let c = read_capture(&fixture()).unwrap();
    for reference in [
        FrameRef::Index(2),
        FrameRef::File("frames\\frame-02.png".into()),
        FrameRef::File("frame-02.png".into()),
    ] {
        assert_eq!(
            c.frame_for_mark(&Mark {
                frame: Some(reference),
                ..Default::default()
            })
            .unwrap()
            .index,
            2
        );
    }
    assert!(
        c.frame_for_mark(&Mark {
            frame: Some(FrameRef::Index(999)),
            ..Default::default()
        })
        .is_none()
    );
}

#[test]
fn only_local_frame_pngs_can_reach_the_image_decoder() {
    let c = read_capture(&fixture()).unwrap();
    for file in [
        "../outside.png",
        "frames/../../outside.png",
        "C:/outside.png",
        "recording.mp4",
        "audio.wav",
        "frames/../scrawl.json",
        "https://example.invalid/a.png",
        "frames/frame-01.png:stream.png",
    ] {
        assert!(
            c.frame_path(&Keyframe {
                file: Some(file.into()),
                ..Default::default()
            })
            .is_err(),
            "{file}"
        );
    }
}

fn make_sparse_over_limit(video: &Path) {
    let mut f = File::create(video).unwrap();
    #[cfg(windows)]
    use std::os::windows::io::AsRawHandle;
    #[cfg(windows)]
    // SAFETY: f is an open file handle valid for FSCTL_SET_SPARSE.
    unsafe {
        let mut returned = 0;
        assert_ne!(
            windows_sys::Win32::System::IO::DeviceIoControl(
                f.as_raw_handle(),
                0x000900c4,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut()
            ),
            0
        );
    }
    f.set_len(BUNDLE_MAX_BYTES + 1).unwrap();
    use std::io::{Seek, Write};
    f.rewind().unwrap();
    f.write_all(b"private media").unwrap();
}

fn create_private_dir(path: &Path) {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).unwrap();
}

fn write_own_screen_bundle(
    own_root: &Path,
    slot_id: &str,
    stage: &str,
    leaf: &str,
    manifest_id: &str,
    with_frame: bool,
) -> PathBuf {
    if !own_root.exists() {
        if let Some(parent) = own_root.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        create_private_dir(own_root);
    }
    let slot = own_root.join(slot_id);
    if !slot.exists() {
        create_private_dir(&slot);
    }
    let parent = slot.join(stage);
    if !parent.exists() {
        create_private_dir(&parent);
    }
    let bundle = parent.join(leaf);
    create_private_dir(&bundle);
    let keyframes = if with_frame {
        fs::create_dir(bundle.join("frames")).unwrap();
        fs::copy(
            fixture().join("frames/frame-01.png"),
            bundle.join("frames/frame-01.png"),
        )
        .unwrap();
        r#"[{"index":1,"t":1000,"file":"frames/frame-01.png","reason":"mark"}]"#
    } else {
        "[]"
    };
    let manifest = format!(
        r#"{{"formatVersion":1,"annotation":{{"id":"{manifest_id}","createdAtMs":10,"durationMs":1000,"target":{{"mode":"display"}},"video":"recording.mp4","marks":[],"keyframes":{keyframes},"comments":[]}}}}"#
    );
    fs::write(bundle.join("annotation.json"), manifest).unwrap();
    make_sparse_over_limit(&bundle.join("recording.mp4"));
    bundle
}

struct OwnSlotGuard(PathBuf);
impl Drop for OwnSlotGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn oversized_bundle_is_skipped_before_manifest_or_video_is_read() {
    let temp = Temp::new();
    let folder = temp.hex_bundle("large", "invalid JSON proves the size check runs first");
    let video = folder.join("recording.mp4");
    make_sparse_over_limit(&video);
    let _locked = deny_media_read(&video);
    let error = read_capture(&folder).unwrap_err();
    assert!(error.to_string().contains("exceeds 2 GB"));
    let scan = scan(&temp.0);
    assert!(scan.captures.is_empty());
    assert_eq!(scan.errors.len(), 1);

    let manifest = r#"{"formatVersion":1,"annotation":{"id":"sn-long","createdAtMs":0,"durationMs":1000,"target":{"mode":"display"},"video":"recording.mp4","marks":[],"keyframes":[],"comments":[]}}"#;
    fs::write(folder.join("annotation.json"), manifest).unwrap();
    assert!(read_capture(&folder).is_err());
    assert_eq!(read_own_capture(&folder).unwrap().data.id, "sn-long");
}

#[test]
fn own_screen_bundle_over_limit_is_allowed_only_from_validated_store_path() {
    let temp = Temp::new();
    let own_root = temp.0.join("sidenote-screen");
    let external = temp.hex_bundle(
        "external",
        r#"{"formatVersion":1,"annotation":{"id":"sn-external","createdAtMs":1,"durationMs":1000,"target":{"mode":"display"},"video":"recording.mp4","marks":[],"keyframes":[],"comments":[]}}"#,
    );
    make_sparse_over_limit(&external.join("recording.mp4"));
    assert!(
        read_capture_for_root(&external, Some(&own_root))
            .unwrap_err()
            .to_string()
            .contains("exceeds 2 GB")
    );
    assert!(
        read_capture_for_source(&external)
            .unwrap_err()
            .to_string()
            .contains("exceeds 2 GB")
    );

    let valid = write_own_screen_bundle(
        &own_root,
        "sn-valid",
        "saved",
        "clip.hexannotation",
        "sn-valid",
        true,
    );
    assert!(
        read_capture(&valid)
            .unwrap_err()
            .to_string()
            .contains("exceeds 2 GB")
    );
    let capture = read_capture_for_root(&valid, Some(&own_root)).unwrap();
    assert_eq!(capture.data.id, "sn-valid");
    assert!(media::source_fingerprint(&capture).is_ok());

    let state = temp.0.join("state");
    fs::create_dir_all(&state).unwrap();
    let approved = media::approve(
        &capture,
        &[media::ReviewFrame {
            index: 1,
            included: true,
            masks: Vec::new(),
        }],
        &state,
    )
    .unwrap();
    let saved_note = note::synthetic_note(&approved);
    note::save(&approved.folder, &saved_note).unwrap();
    media::publish_latest(&state, &approved).unwrap();
    let (_loaded_approved, loaded_note) = notebook::load_capture_note(&state, &capture)
        .unwrap()
        .unwrap();
    assert_eq!(loaded_note, saved_note);

    let traversal = own_root
        .join("sn-valid")
        .join("saved")
        .join("..")
        .join("saved")
        .join("clip.hexannotation");
    assert!(read_capture_for_root(&traversal, Some(&own_root)).is_err());

    let wrong_id_slot = write_own_screen_bundle(
        &own_root,
        "other-slot",
        "saved",
        "clip.hexannotation",
        "other-slot",
        false,
    );
    assert!(read_capture_for_root(&wrong_id_slot, Some(&own_root)).is_err());

    let upper_id_slot = write_own_screen_bundle(
        &own_root,
        "sn-Upper",
        "saved",
        "clip.hexannotation",
        "sn-Upper",
        false,
    );
    assert!(read_capture_for_root(&upper_id_slot, Some(&own_root)).is_err());

    let empty_id_slot = write_own_screen_bundle(
        &own_root,
        "sn-",
        "saved",
        "clip.hexannotation",
        "sn-",
        false,
    );
    assert!(read_capture_for_root(&empty_id_slot, Some(&own_root)).is_err());

    let pending = write_own_screen_bundle(
        &own_root,
        "sn-pending",
        "pending",
        "clip.hexannotation",
        "sn-pending",
        false,
    );
    assert!(read_capture_for_root(&pending, Some(&own_root)).is_err());

    let wrong_leaf = write_own_screen_bundle(
        &own_root,
        "sn-leaf",
        "saved",
        "other.hexannotation",
        "sn-leaf",
        false,
    );
    assert!(read_capture_for_root(&wrong_leaf, Some(&own_root)).is_err());

    let mismatched_id = write_own_screen_bundle(
        &own_root,
        "sn-match",
        "saved",
        "clip.hexannotation",
        "sn-spoofed",
        false,
    );
    assert!(read_capture_for_root(&mismatched_id, Some(&own_root)).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let linked_bundle = own_root.join("sn-link/saved/clip.hexannotation");
        create_private_dir(&own_root.join("sn-link"));
        create_private_dir(&own_root.join("sn-link/saved"));
        std::os::unix::fs::symlink(&external, &linked_bundle).unwrap();
        assert!(read_capture_for_root(&linked_bundle, Some(&own_root)).is_err());

        let linked_video_bundle = write_own_screen_bundle(
            &own_root,
            "sn-link-video",
            "saved",
            "clip.hexannotation",
            "sn-link-video",
            false,
        );
        let outside_video = temp.0.join("outside.mp4");
        fs::rename(linked_video_bundle.join("recording.mp4"), &outside_video).unwrap();
        std::os::unix::fs::symlink(&outside_video, linked_video_bundle.join("recording.mp4"))
            .unwrap();
        assert!(read_capture_for_root(&linked_video_bundle, Some(&own_root)).is_err());

        let shared_slot = write_own_screen_bundle(
            &own_root,
            "sn-shared",
            "saved",
            "clip.hexannotation",
            "sn-shared",
            false,
        );
        fs::set_permissions(
            own_root.join("sn-shared"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(read_capture_for_root(&shared_slot, Some(&own_root)).is_err());
    }

    static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
    let slot_id = format!(
        "sn-reader-{}-{}",
        std::process::id(),
        NEXT_SLOT.fetch_add(1, Ordering::Relaxed)
    );
    let live_root = crate::platform::local_home().join("sidenote-screen");
    let _guard = OwnSlotGuard(live_root.join(&slot_id));
    let live_bundle = write_own_screen_bundle(
        &live_root,
        &slot_id,
        "saved",
        "clip.hexannotation",
        &slot_id,
        false,
    );
    assert_eq!(
        read_capture_for_source(&live_bundle).unwrap().data.id,
        slot_id
    );
    let saved_scan = scan(live_bundle.parent().unwrap());
    assert_eq!(saved_scan.captures.len(), 1);
    assert_eq!(saved_scan.captures[0].data.id, slot_id);
    assert!(saved_scan.errors.is_empty());
}

#[test]
fn scan_is_newest_first_and_does_not_open_audio_or_video() {
    let temp = Temp::new();
    temp.bundle("older", r#"{"createdAtMs":1}"#);
    let newest = temp.bundle("newest", r#"{"createdAtMs":2}"#);
    temp.bundle("bad", "not json");
    fs::write(newest.join("audio.wav"), "must not read").unwrap();
    fs::write(newest.join("recording.mp4"), "must not read").unwrap();
    let before = fs::read(newest.join("scrawl.json")).unwrap();
    let _audio = deny_media_read(&newest.join("audio.wav"));
    let _video = deny_media_read(&newest.join("recording.mp4"));
    let scan = scan(&temp.0);
    assert_eq!(scan.captures.len(), 2);
    assert_eq!(scan.captures[0].data.created_at_ms, 2);
    assert_eq!(scan.errors.len(), 1);
    assert_eq!(fs::read(newest.join("scrawl.json")).unwrap(), before);
    assert!(scan.captures[0].data.transcript.words.is_empty());
    assert!(super::scan(&temp.0.join("missing")).captures.is_empty());
}

#[test]
fn hexannotation_package_reads_marks_frames_and_millisecond_times() {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "chart-note",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "version": 1,
            "id": "chart-note",
            "createdAtMs": 1777000000123,
            "durationMs": 3200,
            "target": {"mode":"window","app":"Example","windowTitle":"Chart"},
            "transcript": {
              "source":"hex",
              "text":"Move this",
              "segments":[{"t0":400,"t1":1050,"text":"Move this"}],
              "words":[{"t0":400,"t1":650,"text":"Move"},{"t0":700,"t1":1050,"text":"this"}]
            },
            "strokes": [{"t0":600,"t1":790,"pts":[1000,2000,0]}],
            "marks": [{
              "id":"m1",
              "strokes":[0],
              "t0":600,
              "t1":790,
              "boxNorm":[0.1,0.2,0.5,0.2],
              "shape":"line",
              "description":"underline",
              "frame":"frames/frame-01.png"
            }],
            "events": [],
            "keyframes": [{
              "index":1,
              "t":790,
              "reason":"mark",
              "file":"frames/frame-01.png",
              "event":"underline",
              "markId":"m1"
            }],
            "contactSheet":"contact-sheet.png",
            "video":"recording.mp4",
            "videoOffsetMs":120,
            "destination":{"session":"example-session"}
          }
        }"#,
    );
    fs::create_dir(folder.join("frames")).unwrap();
    fs::write(
        folder.join("frames/frame-01.png"),
        include_bytes!("../../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"),
    )
    .unwrap();
    let capture = read_capture(&folder).unwrap();
    assert_eq!(capture.data.id, "chart-note");
    assert_eq!(capture.data.marks.len(), 1);
    assert_eq!(
        capture.data.marks[0].description.as_deref(),
        Some("underline")
    );
    assert!((capture.data.marks[0].t0 - 0.6).abs() < 0.000001);
    assert!((capture.data.transcript.words[1].t1 - 1.05).abs() < 0.000001);
    assert!((capture.data.keyframes[0].t - 0.79).abs() < 0.000001);
    assert_eq!(
        capture
            .frame_for_mark(&capture.data.marks[0])
            .unwrap()
            .index,
        1
    );
    assert!(
        capture
            .frame_path(&capture.data.keyframes[0])
            .unwrap()
            .ends_with("frames/frame-01.png")
    );
    let mut clean = capture.data.keyframes[0].clone();
    clean.file = Some("frames-clean/frame-01.png".into());
    fs::create_dir(folder.join("frames-clean")).unwrap();
    fs::write(
        folder.join("frames-clean/frame-01.png"),
        include_bytes!("../../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"),
    )
    .unwrap();
    assert!(
        capture
            .frame_path(&clean)
            .unwrap()
            .ends_with("frames-clean/frame-01.png")
    );
    let scan = scan(&temp.0);
    assert_eq!(scan.captures.len(), 1);
    assert!(scan.errors.is_empty());
}

#[test]
fn hexannotation_video_accepts_only_a_plain_mp4_name_and_never_hides_the_capture() {
    let temp = Temp::new();
    let read = |name: &str, field: &str| {
        let folder = temp.hex_bundle(
            name,
            &format!(r#"{{"formatVersion":1,"annotation":{{"id":"{name}"{field}}}}}"#),
        );
        read_capture(&folder).unwrap()
    };
    for (i, name) in ["recording.mp4", "video.mp4", "Clip 2.MP4"]
        .iter()
        .enumerate()
    {
        let c = read(&format!("good-{i}"), &format!(r#","video":"{name}""#));
        assert_eq!(c.video_path(), Some(c.folder.join(name)));
        assert_eq!(
            check_video(&c.video_path().unwrap()).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    assert_eq!(read("absent", "").video_path(), None);
    for (i, value) in [
        r#"null"#,
        r#"7"#,
        r#"{"file":"recording.mp4"}"#,
        r#"" ""#,
        r#""..""#,
        r#"".mp4""#,
        r#""../recording.mp4""#,
        r#""..\\recording.mp4""#,
        r#""./recording.mp4""#,
        r#""frames/recording.mp4""#,
        r#""frames\\recording.mp4""#,
        r#""recording.mp4/""#,
        r#""/recording.mp4""#,
        r#""C:/recording.mp4""#,
        r#""C:recording.mp4""#,
        r#""\\\\host\\share\\recording.mp4""#,
        r#""recording.mp4:other.mp4""#,
        r#""recording\u0000.mp4""#,
        r#""recording.exe""#,
        r#""recording""#,
    ]
    .iter()
    .enumerate()
    {
        let c = read(&format!("bad-{i}"), &format!(r#","video":{value}"#));
        assert_eq!(c.video_path(), None, "{value}");
    }
}

#[test]
fn hexannotation_video_check_reads_metadata_only_and_refuses_a_folder() {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "checked",
        r#"{"formatVersion":1,"annotation":{"video":"recording.mp4"}}"#,
    );
    let capture = read_capture(&folder).unwrap();
    let written = serde_json::to_string(&capture.data).unwrap();
    assert!(!written.contains("recording.mp4"));
    let video = capture.video_path().unwrap();
    fs::write(&video, "must not read").unwrap();
    {
        let _locked = deny_media_read(&video);
        check_video(&video).unwrap();
    }
    fs::remove_file(&video).unwrap();
    fs::create_dir(&video).unwrap();
    assert_eq!(
        check_video(&video).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[cfg(unix)]
#[test]
fn a_video_link_that_leaves_the_folder_is_refused() {
    let temp = Temp::new();
    let folder = temp.hex_bundle("linked", r#"{"formatVersion":1,"annotation":{}}"#);
    let outside = temp.0.join("outside.mp4");
    fs::write(&outside, "synthetic").unwrap();
    let video = folder.join("recording.mp4");
    std::os::unix::fs::symlink(&outside, &video).unwrap();
    assert_eq!(
        check_video(&video).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn hexannotation_without_manifest_is_skipped() {
    let temp = Temp::new();
    fs::create_dir(temp.0.join("partial.hexannotation")).unwrap();
    let scan = scan(&temp.0);
    assert!(scan.captures.is_empty());
    assert!(scan.errors.is_empty());
}

#[test]
fn hex_and_scrawl_read_optional_capture_metadata_fields() {
    let temp = Temp::new();
    let payload = r#"{
      "id": "phone-capture",
      "note": "Check the spacing on this header",
      "noScreen": "Screen Recording is off for Hex",
      "source": "iphone",
      "device": {
        "name": "Ada's iPhone",
        "model": "iPhone 16 Pro",
        "system": "iOS 18.4",
        "app": "Northwind",
        "appShortVersion": "2.4.1"
      },
      "transcript": {
        "source": "whisper",
        "text": "",
        "missing": {
          "reason": "Speech model is not installed",
          "retry": true
        }
      }
    }"#;
    let hex = temp.hex_bundle(
        "phone-hex",
        &format!(r#"{{"formatVersion":1,"annotation":{payload}}}"#),
    );
    let legacy = temp.bundle("phone-legacy", payload);
    for folder in [hex, legacy] {
        let capture = read_capture(&folder).unwrap();
        assert_eq!(
            capture.data.note.as_deref(),
            Some("Check the spacing on this header")
        );
        assert_eq!(
            capture.data.no_screen.as_deref(),
            Some("Screen Recording is off for Hex")
        );
        assert_eq!(capture.data.source.as_deref(), Some("iphone"));
        assert_eq!(capture.data.transcript.source.as_deref(), Some("whisper"));
        assert_eq!(
            capture.data.device,
            Some(DeviceInfo {
                name: Some("Ada's iPhone".into()),
                model: Some("iPhone 16 Pro".into()),
                system: Some("iOS 18.4".into()),
                app: Some("Northwind".into()),
                app_short_version: Some("2.4.1".into()),
            })
        );
        assert_eq!(
            capture.data.transcript.missing,
            Some(MissingTranscript {
                reason: Some("Speech model is not installed".into()),
                retry: Some(true),
            })
        );
        let fp1 = media::source_fingerprint(&capture).unwrap();
        let fp2 = media::source_fingerprint(&read_capture(&folder).unwrap()).unwrap();
        assert_eq!(fp1, fp2);
    }

    let retry_false = temp.hex_bundle(
        "retry-false",
        r#"{"formatVersion":1,"annotation":{"id":"rf","transcript":{"missing":{"reason":"No mic","retry":false}}}}"#,
    );
    assert_eq!(
        read_capture(&retry_false).unwrap().data.transcript.missing,
        Some(MissingTranscript {
            reason: Some("No mic".into()),
            retry: Some(false),
        })
    );

    let absent = read_capture(&fixture()).unwrap();
    assert_eq!(absent.data.note, None);
    assert_eq!(absent.data.no_screen, None);
    assert_eq!(absent.data.source, None);
    assert_eq!(absent.data.device, None);
    assert_eq!(absent.data.transcript.missing, None);
}

#[test]
fn wrong_types_nulls_and_blank_text_drop_only_the_affected_capture_field() {
    let temp = Temp::new();
    let top_wrong = temp.hex_bundle(
        "top-wrong",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "still-loads",
            "note": 42,
            "noScreen": true,
            "source": ["iphone"],
            "device": "not-an-object",
            "transcript": {
              "source": "hex",
              "text": "kept",
              "missing": 99
            }
          }
        }"#,
    );
    let c = read_capture(&top_wrong).unwrap();
    assert_eq!(c.data.id, "still-loads");
    assert_eq!(c.data.note, None);
    assert_eq!(c.data.no_screen, None);
    assert_eq!(c.data.source, None);
    assert_eq!(c.data.device, None);
    assert_eq!(c.data.transcript.source.as_deref(), Some("hex"));
    assert_eq!(c.data.transcript.text, "kept");
    assert_eq!(c.data.transcript.missing, None);
    assert!(media::source_fingerprint(&c).is_ok());

    let nested_wrong = temp.bundle(
        "nested-wrong",
        r#"{
          "id": "nested",
          "device": {
            "name": 1,
            "model": "iPhone 16",
            "system": [],
            "app": false,
            "appShortVersion": 2.0
          },
          "transcript": {
            "missing": {
              "reason": 123,
              "retry": "yes"
            }
          }
        }"#,
    );
    let c = read_capture(&nested_wrong).unwrap();
    assert_eq!(c.data.id, "nested");
    assert_eq!(
        c.data.device,
        Some(DeviceInfo {
            name: None,
            model: Some("iPhone 16".into()),
            system: None,
            app: None,
            app_short_version: None,
        })
    );
    assert_eq!(
        c.data.transcript.missing,
        Some(MissingTranscript {
            reason: None,
            retry: None,
        })
    );
    assert!(media::source_fingerprint(&c).is_ok());

    let partial_missing = temp.hex_bundle(
        "partial-missing",
        r#"{"formatVersion":1,"annotation":{"id":"pm","transcript":{"missing":{"reason":"no model","retry":1}}}}"#,
    );
    assert_eq!(
        read_capture(&partial_missing)
            .unwrap()
            .data
            .transcript
            .missing,
        Some(MissingTranscript {
            reason: Some("no model".into()),
            retry: None,
        })
    );

    let blank_and_null = temp.hex_bundle(
        "blank-null",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "blank",
            "note": "   \n\t ",
            "noScreen": "",
            "source": "  ",
            "device": {
              "name": "",
              "model": null,
              "system": "   ",
              "app": "\t",
              "appShortVersion": " "
            },
            "transcript": {
              "missing": {
                "reason": "  \n",
                "retry": null
              }
            }
          }
        }"#,
    );
    let c = read_capture(&blank_and_null).unwrap();
    assert_eq!(c.data.note, None);
    assert_eq!(c.data.no_screen, None);
    assert_eq!(c.data.source, None);
    assert_eq!(
        c.data.device,
        Some(DeviceInfo {
            name: None,
            model: None,
            system: None,
            app: None,
            app_short_version: None,
        })
    );
    assert_eq!(
        c.data.transcript.missing,
        Some(MissingTranscript {
            reason: None,
            retry: None,
        })
    );
}

#[test]
fn typed_note_is_excluded_from_capture_and_notebook_prompts() {
    let temp = Temp::new();
    let marker = "TYPED_NOTE_SECRET_MARKER_1681";
    let folder = temp.hex_bundle(
        "private-note",
        &format!(
            r#"{{
              "formatVersion": 1,
              "annotation": {{
                "id": "private-note",
                "note": "{marker}",
                "keyframes": [{{"index":1,"t":1000,"file":"frames/frame-01.png","reason":"Header"}}]
              }}
            }}"#
        ),
    );
    fs::create_dir(folder.join("frames")).unwrap();
    fs::copy(
        fixture().join("frames/frame-01.png"),
        folder.join("frames/frame-01.png"),
    )
    .unwrap();
    let capture = read_capture(&folder).unwrap();
    assert_eq!(capture.data.note.as_deref(), Some(marker));

    let approved = media::approve(
        &capture,
        &[media::ReviewFrame {
            index: 1,
            included: true,
            masks: Vec::new(),
        }],
        &temp.0,
    )
    .unwrap();
    let frame_prompt = note::frame_prompt(&approved.approval.frames[0]);
    let capture_note_prompt = note::notebook_prompt(&approved, &[]);
    let mut book = notebook::Notebook::new("Review");
    book.add(&capture);
    let notebook_prompt = notebook::prompt(
        &book,
        &[notebook::Input {
            key: media::capture_key(&capture),
            approved: approved.clone(),
            note: note::synthetic_note(&approved),
        }],
    );
    assert!(!frame_prompt.contains(marker));
    assert!(!capture_note_prompt.contains(marker));
    assert!(!notebook_prompt.contains(marker));
}

#[test]
fn hexannotation_future_format_is_skipped_with_a_clear_error() {
    let temp = Temp::new();
    temp.hex_bundle("future", r#"{"formatVersion":2}"#);
    let scan = scan(&temp.0);
    assert!(scan.captures.is_empty());
    assert_eq!(scan.errors.len(), 1);
    assert!(scan.errors[0].contains("formatVersion 2"));
    assert!(scan.errors[0].contains("future format"));
}

#[test]
fn hexannotation_duplicate_id_keeps_the_legacy_capture() {
    let legacy_root = Temp::new();
    let hex_root = Temp::new();
    let legacy = legacy_root.bundle("legacy", r#"{"id":"duplicate","createdAtMs":2}"#);
    hex_root.hex_bundle(
        "hex",
        r#"{"formatVersion":1,"annotation":{"id":"duplicate","createdAtMs":1}}"#,
    );
    let scan = scan_roots(&[hex_root.0.clone(), legacy_root.0.clone()]);
    assert_eq!(scan.captures.len(), 1);
    assert_eq!(scan.captures[0].folder, legacy);
    assert_eq!(scan.captures[0].data.created_at_ms, 2);
    assert!(scan.errors.is_empty());
}

#[test]
fn hexannotation_duplicate_keeps_legacy_saved_note_readable() {
    use super::{media, note, notebook};
    let store = Temp::new();
    let hex_root = Temp::new();
    let legacy = fixture();
    let root = legacy.parent().unwrap().to_owned();
    let initial = scan_roots(std::slice::from_ref(&root));
    let capture = initial.captures.into_iter().next().unwrap();
    let review = [media::ReviewFrame {
        index: 1,
        included: true,
        masks: Vec::new(),
    }];
    let approved = media::approve(&capture, &review, &store.0).unwrap();
    let saved = note::synthetic_note(&approved);
    note::save(&approved.folder, &saved).unwrap();
    media::publish_latest(&store.0, &approved).unwrap();
    hex_root.hex_bundle(
        "hex",
        r#"{"formatVersion":1,"annotation":{"id":"synthetic","createdAtMs":1}}"#,
    );
    let scan = scan_roots(&[hex_root.0.clone(), root]);
    assert_eq!(scan.captures.len(), 1);
    assert_eq!(scan.captures[0].folder, legacy);
    let (approved, loaded) = notebook::load_capture_note(&store.0, &scan.captures[0])
        .unwrap()
        .unwrap();
    note::validate(&loaded, &approved).unwrap();
    assert_eq!(loaded, saved);
}

fn hexannotation_to_generate() -> (Temp, Capture, media::ApprovedCapture, generation::Options) {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "source",
        r#"{"formatVersion":1,"annotation":{"id":"synthetic","keyframes":[
            {"index":1,"t":6000,"file":"frames/frame-01.png","reason":"Materials marked"}
        ]}}"#,
    );
    fs::create_dir(folder.join("frames")).unwrap();
    fs::copy(
        fixture().join("frames/frame-01.png"),
        folder.join("frames/frame-01.png"),
    )
    .unwrap();
    let capture = read_capture(&folder).unwrap();
    let approved = media::approve(
        &capture,
        &[media::ReviewFrame {
            index: 1,
            included: true,
            masks: Vec::new(),
        }],
        &temp.0,
    )
    .unwrap();
    let options = generation::Options {
        helper: crate::core::notes::Helper::Claude,
        model: "synthetic".into(),
    };
    (temp, capture, approved, options)
}

fn alter_readable_frame(folder: &Path) {
    let path = folder.join("frames/frame-01.png");
    let mut image = image::open(&path).unwrap().to_rgba8();
    let pixel = image.get_pixel_mut(0, 0);
    pixel.0[0] = pixel.0[0].wrapping_add(1);
    image.save(&path).unwrap();
}

#[test]
fn hexannotation_removed_before_send_is_rejected() {
    let (_temp, capture, approved, options) = hexannotation_to_generate();
    let ticket = generation::Epoch::default().begin().with_fake_helper(|_| {
        panic!("a missing source must start zero helpers");
    });
    fs::rename(&capture.folder, capture.folder.with_extension("trashed")).unwrap();
    let missing = media::source_fingerprint(&capture).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let error = generation::run(&capture, &approved, &options, &ticket, |_| {
        panic!("a missing source must produce no progress");
    })
    .unwrap_err();
    assert_eq!(error, missing.to_string());
    assert_eq!(note::load(&approved.folder).unwrap(), None);
}

#[test]
fn hexannotation_removed_before_save_is_rejected() {
    let (_temp, capture, approved, options) = hexannotation_to_generate();
    let saved = note::synthetic_note(&approved);
    note::save(&approved.folder, &saved).unwrap();
    let mut replacement = saved.clone();
    replacement["title"] = serde_json::json!("Replacement note");
    let source = capture.folder.clone();
    let ticket = generation::Epoch::default()
        .begin()
        .with_fake_helper(move |final_note| {
            if final_note {
                fs::rename(&source, source.with_extension("trashed")).unwrap();
                replacement.to_string()
            } else {
                r#"{"frame_id":"frame-1","summary":"Materials review","callouts":[]}"#.into()
            }
        });
    let error = generation::run(&capture, &approved, &options, &ticket, |progress| {
        assert!(!matches!(progress, generation::Progress::Final { .. }));
    })
    .unwrap_err();
    let missing = media::source_fingerprint(&capture).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    assert_eq!(error, missing.to_string());
    assert_eq!(note::load(&approved.folder).unwrap(), Some(saved));
}

#[test]
fn hexannotation_changed_before_send_is_rejected() {
    let (_temp, capture, approved, options) = hexannotation_to_generate();
    let ticket = generation::Epoch::default().begin().with_fake_helper(|_| {
        panic!("a changed source must start zero helpers");
    });
    alter_readable_frame(&capture.folder);
    let current = media::source_fingerprint(&capture).unwrap();
    assert_ne!(current, approved.approval.source_fingerprint);
    let error = generation::run(&capture, &approved, &options, &ticket, |_| {
        panic!("a changed source must produce no progress");
    })
    .unwrap_err();
    assert_eq!(error, "Capture changed after approval. Review it again.");
    assert_eq!(note::load(&approved.folder).unwrap(), None);
}

#[test]
fn hexannotation_changed_before_save_is_rejected() {
    let (_temp, capture, approved, options) = hexannotation_to_generate();
    let saved = note::synthetic_note(&approved);
    note::save(&approved.folder, &saved).unwrap();
    let mut replacement = saved.clone();
    replacement["title"] = serde_json::json!("Replacement note");
    let source = capture.folder.clone();
    let ticket = generation::Epoch::default()
        .begin()
        .with_fake_helper(move |final_note| {
            if final_note {
                alter_readable_frame(&source);
                replacement.to_string()
            } else {
                r#"{"frame_id":"frame-1","summary":"Materials review","callouts":[]}"#.into()
            }
        });
    let error = generation::run(&capture, &approved, &options, &ticket, |progress| {
        assert!(!matches!(progress, generation::Progress::Final { .. }));
    })
    .unwrap_err();
    let current = media::source_fingerprint(&capture).unwrap();
    assert_ne!(current, approved.approval.source_fingerprint);
    assert_eq!(
        error,
        "Capture changed while the note was being written. Review it again."
    );
    assert_eq!(note::load(&approved.folder).unwrap(), Some(saved));
}

#[test]
fn display_drag_at_two_sizes_bakes_exactly_the_same_source_pixels() {
    use super::media::*;
    let source = image::RgbaImage::from_pixel(800, 400, image::Rgba([90, 110, 130, 77]));
    for [w, h] in [[1000.0, 500.0], [400.0, 200.0]] {
        let b = box_from_display([w * 0.25, h * 0.25], [w * 0.75, h * 0.75], [w, h]).unwrap();
        assert_eq!(b, [0.25, 0.25, 0.5, 0.5]);
        let sent = bake(&source, &[b]);
        for (x, y, p) in sent.enumerate_pixels() {
            assert_eq!(
                *p,
                if (200..600).contains(&x) && (100..300).contains(&y) {
                    image::Rgba([0, 0, 0, 255])
                } else {
                    *source.get_pixel(x, y)
                }
            );
        }
        assert!(source.pixels().all(|p| p.0 == [90, 110, 130, 77]));
    }
}
#[test]
#[cfg_attr(
    not(windows),
    ignore = "requires immutable image pinning: Windows share-mode write exclusion"
)]
fn approval_seals_reviewed_bytes_and_send_pins_the_same_files() {
    use super::media::*;
    let temp = Temp::new();
    let c = read_capture(&fixture()).unwrap();
    let review = vec![ReviewFrame {
        index: 1,
        included: true,
        masks: vec![SYNTHETIC_MASK],
    }];
    let preview = prepare(&c, &review, &temp.0).unwrap();
    assert!(preview.verify().is_err());
    let before: Vec<_> = preview
        .approval
        .file_hashes
        .keys()
        .map(|n| (n.clone(), fs::read(preview.folder.join(n)).unwrap()))
        .collect();
    let approved = approve_preview(&c, preview, &review).unwrap();
    let pinned = approved
        .pin_images(&approved.images_for(&approved.approval.frames[0]))
        .unwrap();
    for (name, bytes) in &before {
        assert_eq!(fs::read(approved.folder.join(name)).unwrap(), *bytes);
        assert!(fs::write(approved.folder.join(name), b"changed").is_err());
    }
    drop(pinned);
    fs::write(approved.folder.join(&before[0].0), b"changed").unwrap();
    assert!(
        approved
            .pin_images(&approved.images_for(&approved.approval.frames[0]))
            .is_err()
    );
}

#[test]
fn prompts_request_plain_explanations_and_one_place_for_uncertainty() {
    let temp = Temp::new();
    let c = read_capture(&fixture()).unwrap();
    let approved = super::media::approve(
        &c,
        &[super::media::ReviewFrame {
            index: 1,
            included: true,
            masks: Vec::new(),
        }],
        &temp.0,
    )
    .unwrap();
    for prompt in [
        super::note::frame_prompt(&approved.approval.frames[0]),
        super::note::notebook_prompt(&approved, &[]),
    ] {
        assert!(prompt.contains("2 to 4"));
        assert!(prompt.contains("1 to 2"));
        assert!(prompt.contains("uncertainty field to null"));
        assert!(prompt.contains("once in open_questions"));
        assert!(prompt.contains("Never invent names or numbers"));
    }
    assert_eq!(
        super::media::downscale_to(&image::RgbaImage::new(3200, 1600), 1024).dimensions(),
        (1024, 512)
    );
    assert!(!super::generation::uses_frame_drafts(3));
    assert!(super::generation::uses_frame_drafts(4));
}

fn assert_box_approx(actual: Option<[f32; 4]>, expected: [f32; 4]) {
    let actual = actual.expect("expected a mark box");
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert!(
            (a - e).abs() < 1e-5,
            "component {i}: actual={actual:?} expected={expected:?}"
        );
    }
}

#[test]
fn hex_v1_crop_converts_corners_to_cropped_rect_by_hand() {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "cropped",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "cropped",
            "target": {"mode": "display", "frame": {"x": 0, "y": 0, "width": 1000, "height": 800, "scale": 2}},
            "autocrop": {
              "crops": [{"index": 1, "x": 200, "y": 100, "width": 500, "height": 400}]
            },
            "keyframes": [{"index": 1, "t": 1000, "file": "frames/frame-01.png"}],
            "marks": [
              {"id": "inside", "t0": 100, "t1": 200, "frame": 1, "boxNorm": [0.3, 0.225, 0.55, 0.475]},
              {"id": "partial", "t0": 300, "t1": 400, "frame": 1, "boxNorm": [0.1, 0.0, 0.45, 0.375]},
              {"id": "outside", "t0": 500, "t1": 600, "frame": 1, "boxNorm": [0.75, 0.7, 0.9, 0.9]},
              {"id": "edge", "t0": 700, "t1": 800, "frame": 1, "boxNorm": [0.0, 0.2, 0.2, 0.4]}
            ]
          }
        }"#,
    );
    let capture = read_capture(&folder).unwrap();
    assert_box_approx(capture.data.marks[0].box_norm, [0.2, 0.2, 0.5, 0.5]);
    assert_box_approx(capture.data.marks[1].box_norm, [0.0, 0.0, 0.5, 0.5]);
    assert_eq!(capture.data.marks[2].box_norm, None);
    assert_eq!(capture.data.marks[3].box_norm, None);

    let edges = temp.hex_bundle(
        "crop-edges",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "crop-edges",
            "target": {"mode": "display", "frame": {"x": 0, "y": 0, "width": 1000, "height": 1000, "scale": 1}},
            "autocrop": {
              "crops": [{"index": 1, "x": 200, "y": 200, "width": 500, "height": 500}]
            },
            "keyframes": [{"index": 1, "t": 1000, "file": "frames/frame-01.png"}],
            "marks": [
              {"id": "touch-left", "t0": 1, "t1": 2, "frame": 1, "boxNorm": [0.0, 0.3, 0.2, 0.5]},
              {"id": "touch-right", "t0": 3, "t1": 4, "frame": 1, "boxNorm": [0.7, 0.3, 0.9, 0.5]},
              {"id": "touch-top", "t0": 5, "t1": 6, "frame": 1, "boxNorm": [0.3, 0.0, 0.5, 0.2]},
              {"id": "touch-bottom", "t0": 7, "t1": 8, "frame": 1, "boxNorm": [0.3, 0.7, 0.5, 0.9]},
              {"id": "overlap-left", "t0": 9, "t1": 10, "frame": 1, "boxNorm": [0.0, 0.3, 0.25, 0.5]},
              {"id": "overlap-right", "t0": 11, "t1": 12, "frame": 1, "boxNorm": [0.65, 0.3, 0.9, 0.5]},
              {"id": "overlap-top", "t0": 13, "t1": 14, "frame": 1, "boxNorm": [0.3, 0.0, 0.5, 0.25]},
              {"id": "overlap-bottom", "t0": 15, "t1": 16, "frame": 1, "boxNorm": [0.3, 0.65, 0.5, 0.9]},
              {"id": "flat-left-edge", "t0": 17, "t1": 18, "frame": 1, "boxNorm": [0.2, 0.3, 0.2, 0.5]},
              {"id": "flat-top-edge", "t0": 19, "t1": 20, "frame": 1, "boxNorm": [0.3, 0.2, 0.5, 0.2]}
            ]
          }
        }"#,
    );
    let edge_capture = read_capture(&edges).unwrap();
    for (i, mark) in edge_capture.data.marks.iter().enumerate().take(4) {
        assert_eq!(mark.box_norm, None, "mark {i}");
    }
    assert_box_approx(edge_capture.data.marks[4].box_norm, [0.0, 0.2, 0.1, 0.4]);
    assert_box_approx(edge_capture.data.marks[5].box_norm, [0.9, 0.2, 0.1, 0.4]);
    assert_box_approx(edge_capture.data.marks[6].box_norm, [0.2, 0.0, 0.4, 0.1]);
    assert_box_approx(edge_capture.data.marks[7].box_norm, [0.2, 0.9, 0.4, 0.1]);
    assert_box_approx(edge_capture.data.marks[8].box_norm, [0.0, 0.2, 0.01, 0.4]);
    assert_box_approx(edge_capture.data.marks[9].box_norm, [0.2, 0.0, 0.4, 0.01]);
}

#[test]
fn mark_boxes_handle_no_crop_empty_crops_missing_index_and_frames_full() {
    let temp = Temp::new();
    let cases = [
        (
            "no-autocrop",
            r#"{"id":"a","keyframes":[{"index":1,"file":"frames/frame-01.png"}],"marks":[{"frame":1,"boxNorm":[0.1,0.2,0.6,0.5]}]}"#,
        ),
        (
            "empty-crops",
            r#"{"id":"b","target":{"frame":{"width":1000,"height":800}},"autocrop":{"crops":[]},"keyframes":[{"index":1,"file":"frames/frame-01.png"}],"marks":[{"frame":1,"boxNorm":[0.1,0.2,0.6,0.5]}]}"#,
        ),
        (
            "missing-index",
            r#"{"id":"c","target":{"frame":{"width":1000,"height":800}},"autocrop":{"crops":[{"index":99,"x":200,"y":100,"width":500,"height":400}]},"keyframes":[{"index":1,"file":"frames/frame-01.png"}],"marks":[{"frame":1,"boxNorm":[0.1,0.2,0.6,0.5]}]}"#,
        ),
        (
            "frames-full",
            r#"{"id":"d","target":{"frame":{"width":1000,"height":800}},"autocrop":{"crops":[{"index":1,"x":200,"y":100,"width":500,"height":400}]},"keyframes":[{"index":1,"file":"frames-full/frame-01.png"}],"marks":[{"frame":1,"boxNorm":[0.1,0.2,0.6,0.5]}]}"#,
        ),
    ];
    for (name, body) in cases {
        let folder = temp.hex_bundle(
            name,
            &format!(r#"{{"formatVersion":1,"annotation":{body}}}"#),
        );
        let capture = read_capture(&folder).unwrap();
        assert_box_approx(capture.data.marks[0].box_norm, [0.1, 0.2, 0.5, 0.3]);
    }
}

#[test]
fn mark_boxes_handle_reversed_out_of_range_non_finite_and_zero_sizes() {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "edges",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "edges",
            "keyframes": [{"index": 1, "file": "frames/frame-01.png"}],
            "marks": [
              {"frame": 1, "boxNorm": [0.7, 0.8, 0.2, 0.3]},
              {"frame": 1, "boxNorm": [-0.2, 0.1, 0.4, 1.3]},
              {"frame": 1, "boxNorm": [1.2, 0.2, 1.5, 0.4]}
            ]
          }
        }"#,
    );
    let capture = read_capture(&folder).unwrap();
    assert_box_approx(capture.data.marks[0].box_norm, [0.2, 0.3, 0.5, 0.5]);
    assert_box_approx(capture.data.marks[1].box_norm, [0.0, 0.1, 0.4, 0.9]);
    assert_eq!(capture.data.marks[2].box_norm, None);

    let zero_target = temp.hex_bundle(
        "zero-target",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "zt",
            "target": {"frame": {"width": 0, "height": 0}},
            "autocrop": {"crops": [{"index": 1, "x": 10, "y": 10, "width": 50, "height": 50}]},
            "keyframes": [{"index": 1, "file": "frames/frame-01.png"}],
            "marks": [{"frame": 1, "boxNorm": [0.2, 0.3, 0.7, 0.7]}]
          }
        }"#,
    );
    assert_box_approx(
        read_capture(&zero_target).unwrap().data.marks[0].box_norm,
        [0.2, 0.3, 0.5, 0.4],
    );

    let zero_crop = temp.hex_bundle(
        "zero-crop",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "zc",
            "target": {"frame": {"width": 1000, "height": 800}},
            "autocrop": {"crops": [{"index": 1, "x": 10, "y": 10, "width": 0, "height": 400}]},
            "keyframes": [{"index": 1, "file": "frames/frame-01.png"}],
            "marks": [{"frame": 1, "boxNorm": [0.2, 0.3, 0.7, 0.7]}]
          }
        }"#,
    );
    assert_box_approx(
        read_capture(&zero_crop).unwrap().data.marks[0].box_norm,
        [0.2, 0.3, 0.5, 0.4],
    );
}

#[test]
fn non_finite_mark_box_is_dropped() {
    assert_eq!(convert_mark_box([f32::NAN, 0.0, 0.5, 0.5], None), None);
    assert_eq!(convert_mark_box([0.0, f32::INFINITY, 0.5, 0.5], None), None);
    assert_eq!(
        convert_mark_box([0.0, 0.0, f32::NEG_INFINITY, 0.5], None),
        None
    );
}

#[test]
fn flat_underline_gets_visible_minimum_size_inside_frame() {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "flat",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "flat",
            "target": {"frame": {"width": 1000, "height": 800}},
            "autocrop": {"crops": [{"index": 2, "x": 200, "y": 100, "width": 500, "height": 400}]},
            "keyframes": [
              {"index": 1, "file": "frames/frame-01.png"},
              {"index": 2, "file": "frames/frame-02.png"}
            ],
            "marks": [
              {"frame": 1, "boxNorm": [0.1, 0.2, 0.5, 0.2]},
              {"frame": 1, "boxNorm": [0.1, 0.0, 0.5, 0.0]},
              {"frame": 1, "boxNorm": [0.1, 1.0, 0.5, 1.0]},
              {"frame": 1, "boxNorm": [0.5, 0.2, 0.5, 0.6]},
              {"frame": 2, "boxNorm": [0.3, 0.375, 0.55, 0.375]}
            ]
          }
        }"#,
    );
    let capture = read_capture(&folder).unwrap();
    let expected = [
        [0.1, 0.195, 0.4, 0.01],
        [0.1, 0.0, 0.4, 0.01],
        [0.1, 0.99, 0.4, 0.01],
        [0.495, 0.2, 0.01, 0.4],
        [0.2, 0.495, 0.5, 0.01],
    ];
    for (mark, exp) in capture.data.marks.iter().zip(expected) {
        assert_box_approx(mark.box_norm, exp);
        assert!(media::normalized_box(mark.box_norm.unwrap()).is_some());
    }
}

#[test]
fn ai_note_cutout_covers_marked_area_for_cropped_hex_capture() {
    let temp = Temp::new();
    let folder = temp.hex_bundle(
        "cutout",
        r#"{
          "formatVersion": 1,
          "annotation": {
            "id": "cutout",
            "target": {"mode": "display", "frame": {"x": 0, "y": 0, "width": 1000, "height": 800, "scale": 1}},
            "autocrop": {"crops": [{"index": 1, "x": 200, "y": 100, "width": 500, "height": 400}]},
            "keyframes": [{"index": 1, "t": 1000, "file": "frames/frame-01.png"}],
            "marks": [{"id": "m1", "t0": 100, "t1": 200, "frame": 1, "boxNorm": [0.3, 0.225, 0.55, 0.475]}]
          }
        }"#,
    );
    fs::create_dir(folder.join("frames")).unwrap();
    let mut img = image::RgbaImage::from_pixel(500, 400, image::Rgba([255, 255, 255, 255]));
    for y in 80..280 {
        for x in 100..350 {
            img.put_pixel(x, y, image::Rgba([220, 40, 40, 255]));
        }
    }
    img.save(folder.join("frames/frame-01.png")).unwrap();
    let capture = read_capture(&folder).unwrap();
    let approved = media::approve(
        &capture,
        &[media::ReviewFrame {
            index: 1,
            included: true,
            masks: Vec::new(),
        }],
        &temp.0,
    )
    .unwrap();
    let crop_name = approved.approval.frames[0].crops.get(&1).unwrap();
    let crop = image::open(approved.folder.join(crop_name))
        .unwrap()
        .to_rgba8();
    let (crop_w, crop_h) = crop.dimensions();
    assert_eq!(crop_w, 326);
    assert!(
        matches!(crop_h, 260 | 261),
        "expected height 260 or 261 (50..310 plus at most one row of f32 rounding), got {crop_h}"
    );
    assert_eq!(crop.get_pixel(0, 0).0, [255, 255, 255, 255]);
    let marked_pixels = crop.pixels().filter(|p| p.0 == [220, 40, 40, 255]).count();
    assert_eq!(marked_pixels, 250 * 200);
}

#[test]
fn cancel_before_publish_leaves_saved_note_unchanged() {
    use std::sync::{Arc, Barrier};
    let (_temp, capture, approved, options) = hexannotation_to_generate();
    let saved = note::synthetic_note(&approved);
    note::save(&approved.folder, &saved).unwrap();
    let mut replacement = saved.clone();
    replacement["title"] = serde_json::json!("Replacement note");
    let epoch = generation::Epoch::default();
    let ready = Arc::new(Barrier::new(2));
    let proceed = Arc::new(Barrier::new(2));
    let worker_ready = ready.clone();
    let worker_proceed = proceed.clone();
    let ticket = epoch.begin().with_fake_helper(move |final_note| {
        if final_note {
            worker_ready.wait();
            worker_proceed.wait();
            replacement.to_string()
        } else {
            r#"{"frame_id":"frame-1","summary":"Materials review","callouts":[]}"#.into()
        }
    });
    let worker_ticket = ticket.clone();
    let worker_approved = approved.clone();
    let handle = std::thread::spawn(move || {
        generation::run(
            &capture,
            &worker_approved,
            &options,
            &worker_ticket,
            |progress| {
                assert!(!matches!(progress, generation::Progress::Final { .. }));
            },
        )
        .err()
        .unwrap_or_default()
    });
    ready.wait();
    ticket.cancel.stop();
    epoch.invalidate();
    proceed.wait();
    let error = handle.join().unwrap();
    assert!(error.contains("Stopped"), "unexpected result: {error}");
    assert!(!ticket.current());
    assert_eq!(note::load(&approved.folder).unwrap(), Some(saved));
}

#[test]
fn publish_before_cancel_keeps_new_note_and_does_not_deadlock() {
    use std::sync::{Arc, Barrier};
    let (_temp, capture, approved, options) = hexannotation_to_generate();
    let saved = note::synthetic_note(&approved);
    note::save(&approved.folder, &saved).unwrap();
    let mut replacement = saved.clone();
    replacement["title"] = serde_json::json!("Replacement note");
    let expected = replacement.clone();
    let epoch = generation::Epoch::default();
    let published = Arc::new(Barrier::new(2));
    let worker_published = published.clone();
    let worker_epoch = epoch.clone();
    let ticket = epoch.begin().with_fake_helper(move |final_note| {
        if final_note {
            replacement.to_string()
        } else {
            r#"{"frame_id":"frame-1","summary":"Materials review","callouts":[]}"#.into()
        }
    });
    let worker_ticket = ticket.clone();
    let worker_approved = approved.clone();
    let handle = std::thread::spawn(move || {
        generation::run(
            &capture,
            &worker_approved,
            &options,
            &worker_ticket,
            |progress| {
                if matches!(progress, generation::Progress::Final { .. }) {
                    worker_epoch.invalidate();
                    worker_published.wait();
                }
            },
        )
    });
    published.wait();
    ticket.cancel.stop();
    epoch.invalidate();
    let value = handle.join().unwrap().unwrap();
    assert_eq!(value, expected);
    assert_eq!(note::load(&approved.folder).unwrap(), Some(expected));
}

#[test]
fn live_roots_come_from_listed_bundles_and_feed_the_unchanged_reader() {
    let temp = Temp::new();
    let live = temp.bundle("live", r#"{"id":"live","createdAtMs":2}"#);
    fs::write(live.join("audio.wav"), "must not read").unwrap();
    fs::write(live.join("recording.mp4"), "must not read").unwrap();
    let _audio = deny_media_read(&live.join("audio.wav"));
    let _video = deny_media_read(&live.join("recording.mp4"));
    let hex = Temp::new();
    let packed = hex.hex_bundle(
        "packed",
        r#"{"formatVersion":1,"annotation":{"id":"packed"}}"#,
    );
    let listed = [
        live.clone(),
        live,
        packed,
        PathBuf::from("relative.scrawl"),
        temp.0.join("notes.txt"),
    ];
    let roots = roots_of(&listed);
    assert_eq!(roots, [temp.0.clone(), hex.0.clone()]);
    let scan = scan_roots(&roots);
    assert_eq!(scan.captures.len(), 2);
    assert!(scan.errors.is_empty());
    assert!(
        scan.captures
            .iter()
            .all(|c| c.data.transcript.words.is_empty())
    );
}

#[test]
fn listed_bundles_outside_a_plain_local_path_add_no_root() {
    let temp = Temp::new();
    let mut listed = vec![temp.0.join("..").join("up.scrawl")];
    if cfg!(windows) {
        listed.push(PathBuf::from(r"\\?\C:\captures\a.scrawl"));
        listed.push(PathBuf::from(r"\\host\share\b.scrawl"));
    }
    assert!(roots_of(&listed).is_empty());
}

#[test]
fn hex_listing_one_copy_of_a_duplicate_id_does_not_hide_the_legacy_root() {
    let legacy_root = Temp::new();
    let hex_root = Temp::new();
    let legacy = legacy_root.bundle("x", r#"{"id":"duplicate","createdAtMs":2}"#);
    let packed = hex_root.hex_bundle(
        "x",
        r#"{"formatVersion":1,"annotation":{"id":"duplicate","createdAtMs":1}}"#,
    );
    let live = roots_of(&[packed]);
    assert_eq!(live, std::slice::from_ref(&hex_root.0));
    let roots = merge_roots(vec![legacy_root.0.clone()], live);
    assert_eq!(roots, [legacy_root.0.clone(), hex_root.0.clone()]);
    let scan = scan_roots(&roots);
    assert_eq!(scan.captures.len(), 1);
    assert_eq!(scan.captures[0].folder, legacy);
}

#[test]
fn guessed_roots_keep_their_spelling_and_order_when_hex_reports_them_too() {
    let guessed = PathBuf::from("guessed").join("hex/annotations");
    let spelled = PathBuf::from("guessed").join("hex").join("annotations");
    let extra = PathBuf::from("extra");
    let roots = merge_roots(vec![guessed.clone()], vec![spelled, extra.clone()]);
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0].to_string_lossy(), guessed.to_string_lossy());
    assert_eq!(roots[1], extra);
    let unusable = vec![PathBuf::from("a.scrawl")];
    for listed in [None, Some(Vec::new()), Some(unusable)] {
        assert_eq!(discovered_roots(listed), annotation_roots());
    }
}

fn deny_media_read(path: &Path) -> Option<File> {
    #[cfg(windows)]
    {
        Some(
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap(),
        )
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o0)).unwrap();
        assert!(File::open(path).is_err(), "fixture must forbid media reads");
        None
    }
}
