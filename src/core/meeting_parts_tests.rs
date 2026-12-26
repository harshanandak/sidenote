use super::{NotesIntent::Automatic, *};
use crate::core::notes::{Admission, NotesSettings, external_baselines, queue};
use std::{cell::Cell, fs};
fn guard2_recording(root: &Path, hex: &Path) -> Meeting {
    let mut m = Meeting::pending(root, 100).unwrap();
    m.resume(root, "100-1", 100).unwrap();
    m.pause(root).unwrap();
    m.resume(root, "200-2", 200).unwrap();
    part(hex, "100-1", 20_000, "complete");
    part(hex, "200-2", 20_000, "complete");
    m
}
fn guard2_automatic(root: &Path, source: &Path, id: &str) -> io::Result<Option<Admission>> {
    let settings = NotesSettings {
        helper: Some(crate::core::notes::Helper::Codex),
        enabled_at_ms: Some(1),
        ..NotesSettings::default()
    };
    queue::enqueue_request(root, source, id, None, &settings, false)
        .map(|admission| (admission != Admission::Skipped).then_some(admission))
}
#[test]
fn multipart_admission_skips_short_input_until_explicitly_kept() {
    use crate::core::{notes, recording_guard};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let hex = root.join("hex");
    let mut meeting = guard2_recording(root, &hex);
    meeting.pause(root).unwrap();
    let folder = meeting.prepare_notes(root, &hex).unwrap();
    let id = &meeting.id;
    let submit = || {
        queue::enqueue_request(
            root,
            &inputs(root),
            id,
            Some(notes::Request::TryAgain),
            &NotesSettings {
                helper: Some(notes::Helper::Codex),
                enabled_at_ms: Some(1),
                ..NotesSettings::default()
            },
            false,
        )
        .unwrap()
    };
    assert_eq!(submit(), Admission::Skipped);
    assert!(notes::status_record(root, id).is_none());
    assert_eq!(
        recording_guard::receipt(root, id),
        recording_guard::Eligibility::Short
    );
    let mut settings = NotesSettings {
        engine: "off".into(),
        helper: Some(notes::Helper::Codex),
        enabled_at_ms: Some(1),
        ..NotesSettings::default()
    };
    assert!(queue::enqueue_short(root, id, &settings).is_err());
    assert!(!recording_guard::is_kept(root, id));
    settings.engine = "app".into();
    let guard = root
        .join("local/recording-guard")
        .join(format!("{id}.json"));
    let saved = guard.with_extension("saved");
    fs::rename(&guard, &saved).unwrap();
    fs::create_dir(&guard).unwrap();
    assert!(queue::enqueue_short(root, id, &settings).is_err());
    assert!(!queue::job_path(root, id).exists());
    fs::remove_dir(&guard).unwrap();
    fs::rename(saved, guard).unwrap();
    assert_eq!(submit(), Admission::Skipped);
    assert!(matches!(
        queue::enqueue_short(root, id, &settings).unwrap(),
        Admission::Queued(_)
    ));
    assert!(recording_guard::is_kept(root, id));
    assert_eq!(
        fs::read_to_string(folder.join("transcript.ndjson"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert_eq!(
        notes::status_record(root, id).unwrap().request,
        Some(notes::Request::TryAgain)
    );
}

#[test]
fn long_multipart_admission_needs_no_override() {
    use crate::core::{notes, recording_guard};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let hex = root.join("hex");
    let mut meeting = guard2_recording(root, &hex);
    for part in &meeting.parts {
        let row = serde_json::json!({"start_ms":0,"end_ms":19000,"text":"synthetic words ".repeat(10),"source":"microphone"});
        fs::write(
            hex.join(&part.id).join("transcript.ndjson"),
            row.to_string(),
        )
        .unwrap();
    }
    meeting.pause(root).unwrap();
    meeting.prepare_notes(root, &hex).unwrap();
    let admission = queue::enqueue_request(
        root,
        &inputs(root),
        &meeting.id,
        Some(notes::Request::TryAgain),
        &NotesSettings {
            helper: Some(notes::Helper::Codex),
            enabled_at_ms: Some(1),
            ..NotesSettings::default()
        },
        false,
    )
    .unwrap();
    assert!(matches!(admission, Admission::Queued(_)));
    assert!(!recording_guard::is_kept(root, &meeting.id));
}

fn named_part(hex: &Path, id: &str, name: &str, start: u64) {
    let folder = hex.join(id);
    let mut manifest = crate::core::speakers::manifest(&folder).unwrap();
    manifest["duration_ms"] = 20_500.into();
    manifest["speakers"] = serde_json::json!([{"id":"s1","name":name,"from":"call_app"}]);
    store_io::write(&folder.join("manifest.json"), &manifest).unwrap();
    let row = serde_json::json!({"source":"system","start_ms":start,"end_ms":start+100,
        "text":"Synthetic words","speaker":"s1"});
    fs::write(folder.join("transcript.ndjson"), row.to_string()).unwrap();
}

#[test]
fn prepared_speaker_ids_resolve_by_part_without_changing_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    named_part(&hex, "100-1", "Alice", 20_400);
    named_part(&hex, "200-2", "Bob", 0);
    let mut ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let folder = ended.prepare_notes(root, &hex).unwrap();
    let snapshot = prepared_capture_bytes(&folder);
    let english = fs::read(folder.join("english-transcript.md")).unwrap();
    assert!(String::from_utf8_lossy(&snapshot[2]).contains(r#""speaker":"s1""#));
    let (meetings, errors) = crate::core::scan_catalog(root, &hex, &root.join("peers"));
    assert!(errors.is_empty(), "{errors:?}");
    let meeting = meetings.iter().find(|meeting| meeting.id == id).unwrap();
    assert_eq!(meeting.lines.len(), 2);
    assert_eq!(meeting.lines[0].who, "Alice");
    assert_eq!(meeting.lines[1].who, "Bob");
    assert_eq!(
        ended.prepared_text(
            &hex,
            "[00:00:20.400] s1: First\n[00:00:20.500] s1: Second".into(),
        ),
        "[00:00:20.400] Alice: First\n[00:00:20.500] Bob: Second"
    );
    named_part(&hex, "100-1", "New Name", 20_400);
    assert_eq!(ended.prepare_notes(root, &hex).unwrap(), folder);
    assert_eq!(prepared_capture_bytes(&folder), snapshot);
    assert_eq!(
        fs::read(folder.join("english-transcript.md")).unwrap(),
        english
    );
}

#[test]
fn the_same_number_in_two_parts_names_nobody() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let hex = root.join("hex");
    let mut paused = guard2_recording(root, &hex);
    for (id, name) in [("100-1", "Mira Fennick"), ("200-2", "Asha Rao")] {
        named_part(&hex, id, name, 0);
        let path = hex.join(id).join("manifest.json");
        let mut manifest = crate::core::speakers::manifest(&hex.join(id)).unwrap();
        manifest["speakers"] = serde_json::json!([
            {"id":"s1","name":"Speaker 1","from":"diarization"},
            {"id":"s2","name":"Speaker 2","from":"diarization"},
            {"id":"s2","name":name,"from":"user"}
        ]);
        store_io::write(&path, &manifest).unwrap();
        let rows = ["s1", "s2"].map(|speaker| {
            serde_json::json!({"source":"system","start_ms":0,"end_ms":100,
                "text":"Synthetic words","speaker":speaker})
            .to_string()
        });
        fs::write(hex.join(id).join("transcript.ndjson"), rows.join("\n")).unwrap();
    }
    let who = |text: &str| -> Vec<String> {
        let lines = crate::core::parse_transcript(text);
        lines.into_iter().map(|line| line.who).collect()
    };
    let joined = ["Them", "Mira Fennick", "Them", "Asha Rao"];
    paused.pause(root).unwrap();
    assert_eq!(who(&paused.view_text(&hex).unwrap()), joined);
    for part in &mut paused.parts {
        part.duration_ms = 20_500;
    }
    let raw = [(0, "s1"), (0, "s2"), (21, "s1"), (21, "s2")]
        .map(|(second, id)| format!("[00:00:{second:02}] {id} (English): Words"))
        .join("\n");
    assert_eq!(who(&paused.prepared_text(&hex, raw)), joined);

    paused.parts.truncate(1);
    let alone = ["Speaker 1", "Mira Fennick"];
    assert_eq!(who(&paused.view_text(&hex).unwrap()), alone);
}

#[test]
fn unreadable_part_keeps_the_other_live_speaker_table() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let mut meeting = guard2_recording(root, &hex);
    named_part(&hex, "100-1", "Alice", 0);
    fs::write(hex.join("200-2/manifest.json"), "{").unwrap();
    let manifests: Vec<_> = meeting
        .refresh_manifests(&hex)
        .map(Result::unwrap_or_default)
        .collect();
    assert_eq!(
        meeting.live_lines(&hex, &manifests)[0].speaker.as_deref(),
        Some("Alice")
    );
}

#[test]
fn guard2_ended_preparation_waits_for_every_final_part() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let folder = inputs(root).join(&id);
    let attempts = Cell::new(0);
    let admit = |mode, source: &Path, id: &str| {
        assert_eq!(mode, Automatic);
        attempts.set(attempts.get() + 1);
        guard2_automatic(root, source, id)
    };
    let prepare = || {
        ended
            .admit_ended_notes(root, &hex, Automatic, admit)
            .unwrap()
    };
    for (early, late) in [("transcribing", "complete"), ("complete", "transcribing")] {
        part(&hex, "100-1", 20_000, early);
        part(&hex, "200-2", 20_000, late);
        assert!(matches!(prepare(), EndedNotes::Waiting(_)));
        assert_eq!(attempts.get(), 0);
        assert!(!folder.join("sidenote-parts.json").exists());
        assert_eq!(read(root, &id).unwrap().unwrap().requested_parts, 0);
    }
    part(&hex, "200-2", 20_000, "complete");
    let physical = hex.join("200-2/transcript.ndjson");
    let correct = fs::read(&physical).unwrap();
    let published = folder.join("transcript.ndjson");
    let before = fs::read(&published).ok();
    for (field, invalid) in [
        ("start_ms", Some(serde_json::json!("0"))),
        ("start_ms", Some(serde_json::json!(-1))),
        ("start_ms", None),
        ("speaker", Some(serde_json::json!(9))),
        ("source", Some(serde_json::Value::Null)),
        ("text", Some(serde_json::json!(9))),
        ("text", None),
    ] {
        let mut row: serde_json::Value = serde_json::from_slice(&correct).unwrap();
        if let Some(invalid) = invalid {
            row[field] = invalid;
        } else {
            row.as_object_mut().unwrap().remove(field);
        }
        fs::write(&physical, format!("{row}\n")).unwrap();
        assert!(
            matches!(prepare(), EndedNotes::Waiting(_)),
            "accepted invalid {field}"
        );
        assert_eq!(fs::read(&published).ok(), before);
        assert!(!folder.join("sidenote-parts.json").exists());
        assert_eq!(read(root, &id).unwrap().unwrap().requested_parts, 0);
    }
    assert_eq!(attempts.get(), 0);
    fs::write(physical, correct).unwrap();
    assert!(matches!(prepare(), EndedNotes::Prepared(None)));
    assert_eq!(attempts.get(), 1);
    let raw = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
    assert_eq!(raw.lines().count(), 2);
    assert!(raw.lines().last().unwrap().contains("\"start_ms\":20000.0"));
    let saved = read(root, &id).unwrap().unwrap();
    assert_eq!(saved.requested_parts, 2);
    assert!(saved.ended_in_hex());
}

#[test]
fn guard2_no_speech_rows_preserve_real_admission() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let physical = hex.join("100-1/transcript.ndjson");
    let speech = fs::read_to_string(&physical).unwrap().repeat(13);
    let silent = concat!(
        r#"{"start_ms":1,"text":"","extra":[1]}"#,
        "\n \t\n",
        r#"{"start_ms":2,"text":" \t "}"#,
        "\n",
    );
    fs::write(physical, format!("{speech}{silent}")).unwrap();
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let result = ended
        .admit_ended_notes(root, &hex, Automatic, |_, source, id| {
            guard2_automatic(root, source, id)
        })
        .unwrap();
    assert!(matches!(result, EndedNotes::Admitted(Admission::Queued(_))));
    assert_eq!(read(root, &id).unwrap().unwrap().requested_parts, 2);
    let folder = inputs(root).join(&id);
    let raw = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
    assert_eq!(raw.lines().count(), 16);
    assert!(raw.contains(r#""extra":[1]"#));
    let rendered = fs::read_to_string(folder.join("english-transcript.md")).unwrap();
    assert_eq!(rendered.lines().count(), 14);
}

#[test]
fn guard2_preparation_captures_preferred_part_baselines() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let first = hex.join("100-1/transcript.ndjson");
    let original = fs::read_to_string(&first).unwrap().repeat(13);
    fs::write(first, &original).unwrap();
    let preferred = concat!(
        " \t{ \"start_ms\": 2, \"text\": \"Synthetic preferred transcript\" }\r\n \t\r\n",
        "{\"start_ms\":3,\"text\":\"  \\t\",\"extra\":[1]}\r\n"
    )
    .as_bytes();
    store_io::atomic_write(&hex.join("200-2/hex-original/transcript.ndjson"), preferred).unwrap();
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let admit = |_, source: &Path, id: &str| guard2_automatic(root, source, id);
    let result = ended
        .admit_ended_notes(root, &hex, Automatic, admit)
        .unwrap();
    assert!(matches!(result, EndedNotes::Admitted(Admission::Queued(_))));
    let folder = inputs(root).join(&id);
    let bytes = fs::read(folder.join(input::PART_BASELINES)).unwrap();
    let mut frames = bytes.as_slice();
    for baseline in [original.as_bytes(), preferred] {
        let (len, rest) = frames.split_at(8);
        assert_eq!(
            u64::from_le_bytes(len.try_into().unwrap()),
            baseline.len() as u64
        );
        let (captured, rest) = rest.split_at(baseline.len());
        assert_eq!(captured, baseline);
        frames = rest;
    }
    assert!(frames.is_empty());
}

#[test]
fn guard2_rejects_malformed_preferred_rows_before_publication() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let folder = inputs(root).join(&id);
    let transcript = folder.join("transcript.ndjson");
    let before = fs::read(&transcript).ok();
    let preferred = hex.join("200-2/hex-original/transcript.ndjson");
    let record = path(root, &id).unwrap();
    let saved = fs::read(&record).unwrap();
    let rows: &[&[u8]] = &[
        b"{\r\n",
        br#"{"start_ms":0,"text":8}"#,
        br#"{"start_ms":0,"text":"first","text":"second"}"#,
        br#"{"start_ms":"0","text":"Synthetic"}"#,
        br#"{"start_ms":0,"text":"Synthetic","source":null}"#,
        br#"{"start_ms":0,"text":"Synthetic","speaker":8}"#,
    ];
    for row in rows.iter().copied().chain([b"\xff".as_slice()]) {
        store_io::atomic_write(&preferred, row).unwrap();
        let result = ended
            .admit_ended_notes(root, &hex, Automatic, |_, _, _| -> io::Result<Option<()>> {
                panic!("admission ran for invalid preferred input");
            })
            .unwrap();
        assert!(matches!(result, EndedNotes::Waiting(_)));
        assert!(!folder.join(input::PART_BASELINES).exists());
        assert!(!folder.join("sidenote-parts.json").exists());
        assert_eq!(fs::read(&transcript).ok(), before);
        assert_saved_bytes(&record, &saved);
    }
}

#[test]
fn guard2_rejects_missing_truncated_extra_or_reordered_frames_in_a_present_sidecar() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    fs::write(hex.join("100-1/transcript.ndjson"), []).unwrap();
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let calls = Cell::new(0);
    let run = || {
        ended
            .admit_ended_notes(root, &hex, Automatic, |_, _, _| {
                calls.set(calls.get() + 1);
                Ok(None::<()>)
            })
            .unwrap()
    };
    // A zero-length payload is a valid silent part. A present zero-byte file has no frames.
    assert!(matches!(run(), EndedNotes::Prepared(None)));
    let sidecar = inputs(root).join(&id).join(input::PART_BASELINES);
    let original = fs::read(&sidecar).unwrap();
    let (silent, speech) = original.split_at(8);
    assert_eq!(silent, &[0; 8]);
    let record = path(root, &id).unwrap();
    let saved = fs::read(&record).unwrap();
    let invalid_frame = "Invalid meeting part baseline framing";
    for (bytes, message) in [
        (Vec::new(), invalid_frame),
        (silent[..7].to_vec(), invalid_frame),
        (silent.to_vec(), invalid_frame),
        (original[..original.len() - 1].to_vec(), invalid_frame),
        ([original.as_slice(), silent].concat(), invalid_frame),
        (
            [speech, silent].concat(),
            "Prepared recording input changed",
        ),
    ] {
        fs::write(&sidecar, &bytes).unwrap();
        let EndedNotes::Waiting(error) = run() else {
            panic!("accepted a malformed or replaced capture");
        };
        assert_eq!(store_io::message(&error), Some(message));
        assert_eq!(calls.get(), 1);
        assert_saved_bytes(&sidecar, &bytes);
        assert_saved_bytes(&record, &saved);
    }
}

#[test]
fn guard2_failed_baseline_capture_or_write_leaves_preparation_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let folder = inputs(root).join(&id);
    let files = [
        "manifest.json",
        "transcript.ndjson",
        "english-transcript.md",
        "sidenote-parts.json",
    ];
    let before = files.map(|name| fs::read(folder.join(name)).ok());
    let record = path(root, &id).unwrap();
    let saved = fs::read(&record).unwrap();
    let sidecar = folder.join(input::PART_BASELINES);
    for unavailable in [
        hex.join("200-2/hex-original/transcript.ndjson"),
        sidecar.clone(),
    ] {
        fs::create_dir_all(&unavailable).unwrap();
        let reject = |_, _: &Path, _: &str| -> io::Result<Option<()>> {
            panic!("admission ran without a writable baseline capture");
        };
        let result = ended
            .admit_ended_notes(root, &hex, Automatic, reject)
            .unwrap();
        assert!(matches!(result, EndedNotes::Waiting(_)));
        assert_eq!(files.map(|name| fs::read(folder.join(name)).ok()), before);
        assert_saved_bytes(&record, &saved);
        fs::remove_dir(unavailable).unwrap();
        assert!(!sidecar.exists());
    }
    let result = ended
        .admit_ended_notes(root, &hex, Automatic, |_, source, id| {
            guard2_automatic(root, source, id)
        })
        .unwrap();
    assert!(matches!(result, EndedNotes::Prepared(None)));
    assert!(sidecar.is_file());
    assert_eq!(read(root, &id).unwrap().unwrap().requested_parts, 2);
}

#[test]
fn guard2_later_prepare_failure_restores_previous_baseline() {
    for prior in [false, true] {
        for fail_commit in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let hex = root.join("hex");
            let m = guard2_recording(root, &hex);
            let mut ended = end_in_hex(root, &m.id, "200-2").unwrap().unwrap();
            let folder = inputs(root).join(&m.id);
            let sidecar = folder.join(input::PART_BASELINES);
            if prior {
                let result = ended
                    .admit_ended_notes(root, &hex, Automatic, |_, _, _| Ok(None::<()>))
                    .unwrap();
                assert!(matches!(result, EndedNotes::Prepared(None)));
                ended.resume(root, "300-3", 300).unwrap();
                part(&hex, "300-3", 20_000, "complete");
                ended = end_in_hex(root, &m.id, "300-3").unwrap().unwrap();
            }
            let previous = fs::read(&sidecar).ok();
            assert_eq!(previous.is_some(), prior);
            let record = path(root, &m.id).unwrap();
            let saved = fs::read(&record).unwrap();
            let preserved = [crate::core::live::NOTES_FILE, "english-summary.json"]
                .map(|name| folder.join(name));
            for file in &preserved {
                fs::write(file, b"Synthetic prior notes").unwrap();
            }
            if fail_commit {
                input::FAIL_PREPARE_COMMIT.set(true);
            } else {
                let transcript = folder.join("transcript.ndjson");
                if transcript.is_file() {
                    fs::remove_file(&transcript).unwrap();
                }
                fs::create_dir(transcript).unwrap();
            }
            let result = ended
                .admit_ended_notes(root, &hex, Automatic, |_, _, _| -> io::Result<Option<()>> {
                    panic!("admission ran after preparation failed");
                })
                .unwrap();
            assert!(matches!(result, EndedNotes::Waiting(_)));
            assert!(
                !input::FAIL_PREPARE_COMMIT.get(),
                "commit point was not reached"
            );
            assert_eq!(fs::read(&sidecar).ok(), previous);
            assert_saved_bytes(&record, &saved);
            for file in preserved {
                assert_saved_bytes(&file, b"Synthetic prior notes");
            }
        }
    }
}

#[test]
fn guard2_prepared_baseline_limit_includes_both_frames() {
    let limit = crate::core::live::ROLLING_MAX_BYTES as usize;
    for (legacy, excess) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let hex = root.join("hex");
        let id = guard2_recording(root, &hex).id;
        let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
        let folder = inputs(root).join(&id);
        let sidecar = folder.join(input::PART_BASELINES);
        if legacy {
            let result = ended
                .admit_ended_notes(root, &hex, Automatic, |_, _, _| Ok(None::<()>))
                .unwrap();
            assert!(matches!(result, EndedNotes::Prepared(None)));
            fs::remove_file(&sidecar).unwrap();
        }
        let preserved = [
            "manifest.json",
            "transcript.ndjson",
            "sidenote-parts.json",
            "english-transcript.md",
            crate::core::live::NOTES_FILE,
            "english-summary.json",
        ]
        .map(|name| folder.join(name));
        for file in &preserved[4..] {
            fs::write(file, b"Synthetic prior notes").unwrap();
        }
        let before = preserved.each_ref().map(|file| fs::read(file).ok());
        let record = path(root, &id).unwrap();
        let saved = fs::read(&record).unwrap();
        for (id, size) in [("100-1", limit / 2), ("200-2", limit / 2 - 16 + excess)] {
            let path = hex.join(id).join("transcript.ndjson");
            let mut bytes = fs::read(&path).unwrap();
            bytes.resize(size, b' ');
            fs::write(path, bytes).unwrap();
        }
        let calls = Cell::new(0);
        let result = ended
            .admit_ended_notes(root, &hex, Automatic, |_, _, _| {
                calls.set(calls.get() + 1);
                Ok(None::<()>)
            })
            .unwrap();
        if excess == 0 {
            assert!(matches!(result, EndedNotes::Prepared(None)));
            assert_eq!(fs::metadata(sidecar).unwrap().len(), limit as u64);
            assert_eq!(read(root, &id).unwrap().unwrap().requested_parts, 2);
            assert_eq!(calls.get(), 1);
            if legacy {
                assert_saved_bytes(&record, &saved);
                assert_eq!(preserved.map(|file| fs::read(file).ok()), before);
            }
        } else {
            let EndedNotes::Waiting(error) = result else {
                panic!("accepted an oversized framed capture");
            };
            assert_eq!(
                store_io::message(&error),
                Some("Meeting part baselines are too large")
            );
            assert!(!sidecar.exists());
            assert_saved_bytes(&record, &saved);
            assert_eq!(preserved.map(|file| fs::read(file).ok()), before);
            assert_eq!(calls.get(), 0);
        }
    }
}

#[cfg(unix)]
#[test]
fn ended_notes_admission_acquires_record_lock_while_a_process_is_starting() {
    use std::{
        io::{Read, Write},
        os::unix::{net::UnixStream, process::CommandExt},
        process::Command,
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    let record = path(root, &id).unwrap();
    let lock =
        crate::core::meeting_delete::MeetingClaim::lock(&record.with_extension("lock")).unwrap();
    let (mut forked, child_forked) = UnixStream::pair().unwrap();
    let (mut finish, child_finish) = UnixStream::pair().unwrap();
    let starting = std::thread::spawn(move || {
        let mut command = Command::new("true");
        unsafe {
            command.pre_exec(move || {
                (&child_forked).write_all(&[1])?;
                (&child_finish).read_exact(&mut [0])
            });
        }
        command.status().unwrap()
    });
    forked.read_exact(&mut [0]).unwrap();
    drop(lock);
    let result = ended.admit_ended_notes(root, &hex, Automatic, |_, _, _| Ok(None::<()>));
    finish.write_all(&[1]).unwrap();
    assert!(starting.join().unwrap().success());
    assert!(matches!(result.unwrap(), EndedNotes::Prepared(None)));
}

fn receipt_at_revision(legacy: &[u8], revision: &str) -> Vec<u8> {
    let mut receipt: serde_json::Value = serde_json::from_slice(legacy).unwrap();
    receipt["input_revision"] = revision.into();
    serde_json::to_vec(&receipt).unwrap()
}

fn bound_receipt(legacy: &[u8], bytes: &[Vec<u8>; 4]) -> (Vec<u8>, String) {
    let mut hash = blake3::Hasher::new();
    for bytes in bytes {
        hash.update(blake3::hash(bytes).as_bytes());
    }
    let revision = format!("ended:2:{}", hash.finalize().to_hex());
    (receipt_at_revision(legacy, &revision), revision)
}

fn seed_bound_receipt(job: &Path, marker: &Path, legacy: &[u8], bytes: &[Vec<u8>; 4]) {
    let (receipt, revision) = bound_receipt(legacy, bytes);
    fs::write(job, receipt).unwrap();
    fs::write(marker, revision).unwrap();
}

fn prepared_capture_bytes(folder: &Path) -> [Vec<u8>; 4] {
    [
        "manifest.json",
        "sidenote-parts.json",
        "transcript.ndjson",
        input::PART_BASELINES,
    ]
    .map(|name| fs::read(folder.join(name)).unwrap())
}

fn legacy_preparation(root: &Path, hex: &Path) -> (Meeting, PathBuf, PathBuf) {
    let id = guard2_recording(root, hex).id;
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    crate::core::recording_guard::keep_in(root, &id).unwrap();
    let result = ended
        .admit_ended_notes(root, hex, Automatic, |_, source, id| {
            guard2_automatic(root, source, id)?;
            Err::<Option<()>, _>(io::Error::other("Synthetic admission failure"))
        })
        .unwrap();
    assert!(matches!(result, EndedNotes::Prepared(Some(_))));
    let job = root.join("local/notes-jobs").join(format!("{id}.json"));
    (ended, inputs(root).join(&id), job)
}

fn change_physical_override(hex: &Path, text: &str) {
    let path = hex.join("200-2/hex-original/transcript.ndjson");
    let row = serde_json::json!({"start_ms":0,"text":text,"source":"microphone"});
    store_io::atomic_write(&path, row.to_string().as_bytes()).unwrap();
}

fn synthetic_outputs(folder: &Path) -> [PathBuf; 2] {
    ["english-summary.json", crate::core::live::NOTES_FILE].map(|name| {
        let path = folder.join(name);
        fs::write(&path, b"Synthetic prior notes").unwrap();
        path
    })
}

fn rejected_preparation(result: io::Result<EndedNotes<()>>) -> io::Error {
    match result.unwrap() {
        EndedNotes::Waiting(error) => error,
        outcome => panic!("expected preparation to wait, got {outcome:?}"),
    }
}

fn unexpected_admission(_: NotesIntent, _: &Path, _: &str) -> io::Result<Option<()>> {
    panic!("admission was called")
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn guard2_binding_publication_preserves_an_occupant() {
    use store_io::WriteStage::{Published, Replace};
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("sidenote-notes-binding-2");
    for occupant in ["matching", "conflicting"] {
        let result = queue::publish_binding(&marker, "matching", |stage| {
            if stage == Replace {
                fs::write(&marker, occupant)?;
            }
            assert_ne!(stage, Published, "an occupied marker was replaced");
            Ok(())
        });
        if occupant == "matching" {
            result.unwrap();
        } else {
            assert!(queue::binding_mismatch(&result.unwrap_err()));
        }
        assert_saved_bytes(&marker, occupant.as_bytes());
        fs::remove_file(&marker).unwrap();
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn guard2_binding_publication_propagates_checkpoint_errors() {
    use store_io::WriteStage::{Flush, Published, Replace};
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("sidenote-notes-binding-2");
    fs::write(&marker, b"matching").unwrap();
    for fault in [Flush, Replace, Published] {
        if fault == Published {
            fs::remove_file(&marker).unwrap();
        }
        let error = queue::publish_binding(&marker, "matching", |stage| {
            if stage == fault {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_saved_bytes(&marker, b"matching");
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        fs::remove_file(&marker).unwrap();
        let parent = fs::metadata(temp.path()).unwrap();
        let identity = (parent.dev(), parent.ino());
        for _ in 0..2 {
            store_io::BINDING_PARENT_SYNC.set(Some(Box::new(move |directory| {
                let actual = directory.metadata()?;
                assert!(actual.is_dir());
                assert_eq!((actual.dev(), actual.ino()), identity);
                Err(io::Error::other("Synthetic binding sync failure"))
            })));
            let error = queue::publish_binding(&marker, "matching", |_| Ok(())).unwrap_err();
            assert_eq!(error.to_string(), "Synthetic binding sync failure");
            assert_saved_bytes(&marker, b"matching");
        }
        queue::publish_binding(&marker, "matching", |_| Ok(())).unwrap();
        fs::remove_file(&marker).unwrap();
        let mut stages = Vec::new();
        queue::publish_binding(&marker, "matching", |stage| {
            stages.push(stage);
            if stage == Published {
                assert_eq!(fs::metadata(&marker)?.nlink(), 1);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(stages, [Flush, Replace, Published]);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn guard2_binding_collision_reads_the_retained_parent() {
    use store_io::WriteStage::{Published, Replace};
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("prepared");
    let retained = temp.path().join("retained");
    let marker = parent.join("sidenote-notes-binding-2");
    let retained_marker = retained.join(marker.file_name().unwrap());
    fs::create_dir(&parent).unwrap();
    queue::publish_binding(&marker, "matching", |stage| {
        if stage == Replace {
            fs::rename(&parent, &retained)?;
            fs::write(&retained_marker, b"matching")?;
            fs::create_dir(&parent)?;
            fs::write(&marker, b"conflicting")?;
        }
        assert_ne!(stage, Published);
        Ok(())
    })
    .unwrap();
    assert_saved_bytes(&retained_marker, b"matching");
    assert_saved_bytes(&marker, b"conflicting");
}

#[test]
fn guard2_marked_receipt_damage_refuses_backfill() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let (ended, folder, job) = legacy_preparation(root, &hex);
    let legacy = fs::read(&job).unwrap();
    let marker = folder.join("sidenote-notes-binding-2");
    let bytes = prepared_capture_bytes(&folder);
    seed_bound_receipt(&job, &marker, &legacy, &bytes);
    let marker_bytes = fs::read(&marker).unwrap();
    let outputs = synthetic_outputs(&folder);
    let sidecar = folder.join(input::PART_BASELINES);
    let calls = Cell::new(0);
    let submit = || {
        ended.admit_ended_notes(root, &hex, Automatic, |_, _, id| {
            let _claim = queue::try_job_claim(root, id)?;
            calls.set(calls.get() + 1);
            Ok(None::<()>)
        })
    };
    let receipt_at = |revision: &str| receipt_at_revision(&legacy, revision);
    let damaged = [
        None,
        Some(receipt_at("ended:2")),
        Some(receipt_at(&format!("ended:1:{}", "a".repeat(64)))),
        Some(legacy),
        Some(b"{".to_vec()),
    ];
    for (index, receipt) in damaged.into_iter().enumerate() {
        match &receipt {
            None => fs::remove_file(&job).unwrap(),
            Some(bytes) => fs::write(&job, bytes).unwrap(),
        }
        fs::write(&sidecar, &bytes[3]).unwrap();
        fs::remove_file(&sidecar).unwrap();
        change_physical_override(&hex, &format!("Synthetic replacement speech {index}"));
        let error = rejected_preparation(submit());
        if receipt.as_deref() == Some(b"{") {
            assert!(error.get_ref().unwrap().is::<serde_json::Error>());
        } else {
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(
                store_io::message(&error),
                Some("Restore the original notes receipt and prepared input")
            );
        }
        assert!(!sidecar.exists());
        assert_eq!(calls.get(), 0);
        assert_eq!(fs::read(&job).ok(), receipt);
        assert_saved_bytes(&marker, &marker_bytes);
        for path in &outputs {
            assert_saved_bytes(path, b"Synthetic prior notes");
        }
    }
    fs::remove_file(job).unwrap();
    fs::remove_file(marker).unwrap();
    assert!(matches!(submit().unwrap(), EndedNotes::Prepared(None)));
    assert!(sidecar.is_file());
    assert_eq!(calls.get(), 1);
}

#[test]
fn guard2_unfinished_part_is_reported_before_a_bad_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let (ended, folder, job) = legacy_preparation(root, &hex);
    let sidecar = folder.join(input::PART_BASELINES);
    fs::write(folder.join("sidenote-notes-binding-2"), b"synthetic marker").unwrap();
    fs::remove_file(&sidecar).unwrap();
    let submit = || ended.admit_ended_notes(root, &hex, Automatic, unexpected_admission);
    fs::write(&job, b"{").unwrap();
    for directory in [false, true] {
        if directory {
            fs::remove_file(&job).unwrap();
            fs::create_dir(&job).unwrap();
        }
        part(&hex, "200-2", 20_000, "recording");
        let error = rejected_preparation(submit());
        assert_eq!(
            store_io::message(&error),
            Some("Wait for the recorder to finish the transcript")
        );
        assert!(!sidecar.exists());
        part(&hex, "200-2", 20_000, "complete");
        let actual = rejected_preparation(submit());
        assert!(!sidecar.exists());
        if directory {
            let expected = store_io::read_bounded(&job, file_reads::JOURNAL_MAX).unwrap_err();
            assert_eq!(actual.kind(), expected.kind());
            assert_eq!(actual.to_string(), expected.to_string());
        } else {
            assert!(actual.get_ref().unwrap().is::<serde_json::Error>());
        }
    }
}

#[test]
fn guard2_backfill_rechecks_binding_under_the_job_claim() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let (ended, folder, job) = legacy_preparation(root, &hex);
    let marker = folder.join("sidenote-notes-binding-2");
    let sidecar = folder.join(input::PART_BASELINES);
    let outputs = synthetic_outputs(&folder);
    let bytes = prepared_capture_bytes(&folder);
    let legacy = fs::read(&job).unwrap();
    fs::remove_file(&sidecar).unwrap();
    {
        let _claim = queue::try_job_claim(root, &ended.id).unwrap();
        let result = ended.admit_ended_notes(root, &hex, Automatic, unexpected_admission);
        assert_eq!(
            rejected_preparation(result).kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(!sidecar.exists());
        assert_saved_bytes(&job, &legacy);
        for path in &outputs {
            assert_saved_bytes(path, b"Synthetic prior notes");
        }
    }
    let result = ended.admit_ended_notes(root, &hex, Automatic, |_, _, _| Ok(None::<()>));
    assert!(matches!(result.unwrap(), EndedNotes::Prepared(None)));
    assert_saved_bytes(&sidecar, &bytes[3]);
    let (receipt, binding) = bound_receipt(&legacy, &bytes);
    for commit_at_claim in [false, true] {
        input::AFTER_LEGACY_CLASSIFICATION.set(Some(Box::new({
            let root = root.to_path_buf();
            let id = ended.id.clone();
            let job = job.clone();
            let (receipt, binding) = (receipt.clone(), binding.clone());
            move |folder, hex| {
                let claim = queue::try_job_claim(&root, &id).unwrap();
                let marker = folder.join("sidenote-notes-binding-2");
                let commit = move || {
                    let _claim = claim;
                    fs::write(job, receipt).unwrap();
                    fs::write(marker, binding).unwrap();
                };
                fs::remove_file(folder.join(input::PART_BASELINES)).unwrap();
                change_physical_override(hex, "Synthetic changed frame");
                if commit_at_claim {
                    queue::BEFORE_TRY_JOB_CLAIM.set(Some(Box::new(commit)));
                } else {
                    commit();
                }
            }
        })));
        let error = rejected_preparation(ended.admit_ended_notes(
            root,
            &hex,
            Automatic,
            unexpected_admission,
        ));
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!sidecar.exists());
        assert_saved_bytes(&job, &receipt);
        assert_saved_bytes(&marker, binding.as_bytes());
        for path in &outputs {
            assert_saved_bytes(path, b"Synthetic prior notes");
        }
        fs::write(&job, &legacy).unwrap();
        fs::remove_file(&marker).unwrap();
        fs::write(&sidecar, &bytes[3]).unwrap();
        fs::remove_file(hex.join("200-2/hex-original/transcript.ndjson")).unwrap();
    }
}

#[test]
fn guard2_preparation_verifies_bound_capture_before_legacy_backfill() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    crate::core::recording_guard::keep_in(root, &id).unwrap();
    let result = ended
        .admit_ended_notes(root, &hex, Automatic, |_, source, id| {
            guard2_automatic(root, source, id)
        })
        .unwrap();
    assert!(matches!(result, EndedNotes::Admitted(Admission::Queued(_))));
    let folder = inputs(root).join(&id);
    let files = [
        "manifest.json",
        "sidenote-parts.json",
        "transcript.ndjson",
        input::PART_BASELINES,
    ]
    .map(|name| folder.join(name));
    let snapshot = files.each_ref().map(|file| fs::read(file).unwrap());
    let sidecar = &files[3];
    let job = root.join("local/notes-jobs").join(format!("{id}.json"));
    let calls = Cell::new(0);
    let submit = || {
        read(root, &id)
            .unwrap()
            .unwrap()
            .admit_ended_notes(root, &hex, Automatic, |_, _, _| {
                calls.set(calls.get() + 1);
                Ok(None::<()>)
            })
            .unwrap()
    };

    let legacy = fs::read(&job).unwrap();
    fs::remove_file(sidecar).unwrap();
    assert!(matches!(submit(), EndedNotes::Prepared(None)));
    assert_saved_bytes(sidecar, &snapshot[3]);
    assert_saved_bytes(&job, &legacy);

    let marker = folder.join("sidenote-notes-binding-2");
    seed_bound_receipt(&job, &marker, &legacy, &snapshot);
    let bound = fs::read(&job).unwrap();
    ended
        .clone()
        .save_progress(root, false, Some(("200-2", 99_000)))
        .unwrap();
    let saved = read(root, &id).unwrap().unwrap();
    assert_eq!(saved.parts[1].duration_ms, 99_000);
    assert!(matches!(submit(), EndedNotes::Prepared(None)));
    let record = path(root, &id).unwrap();
    let record_bytes = fs::read(&record).unwrap();
    assert_eq!(
        files.each_ref().map(|file| fs::read(file).unwrap()),
        snapshot
    );

    fs::remove_file(sidecar).unwrap();
    let EndedNotes::Waiting(error) = submit() else {
        panic!("a bound capture cannot be backfilled");
    };
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(!sidecar.exists());
    fs::write(sidecar, []).unwrap();
    let EndedNotes::Waiting(error) = submit() else {
        panic!("an empty sidecar has no frames");
    };
    assert_eq!(
        store_io::message(&error),
        Some("Invalid meeting part baseline framing")
    );
    fs::OpenOptions::new()
        .write(true)
        .open(sidecar)
        .unwrap()
        .set_len(external_baselines::MAX_BYTES + 1)
        .unwrap();
    let EndedNotes::Waiting(error) = submit() else {
        panic!("an oversized bound sidecar cannot be read");
    };
    assert_eq!(error.to_string(), "UNSAFE_MEETING_INPUT");
    fs::write(sidecar, &snapshot[3]).unwrap();

    let mut edited_frame = snapshot[3].clone();
    let offset = edited_frame
        .windows(b"Synthetic".len())
        .position(|bytes| bytes == b"Synthetic")
        .unwrap();
    edited_frame[offset..offset + b"Synthetic".len()].copy_from_slice(b"Alternate");
    for (index, changed) in [
        (0, [b" ".as_slice(), &snapshot[0]].concat()),
        (1, [b" ".as_slice(), &snapshot[1]].concat()),
        (2, [b" ".as_slice(), &snapshot[2]].concat()),
        (3, edited_frame),
    ] {
        fs::write(&files[index], &changed).unwrap();
        let EndedNotes::Waiting(error) = submit() else {
            panic!("changed capture reached admission");
        };
        assert_eq!(
            store_io::message(&error),
            Some("Admitted recording input changed")
        );
        assert_saved_bytes(&files[index], &changed);
        fs::write(&files[index], &snapshot[index]).unwrap();
    }
    let mut saved_parts: Vec<Part> = serde_json::from_slice(&snapshot[1]).unwrap();
    saved_parts.reverse();
    for (index, bytes, message) in [
        (
            1,
            serde_json::to_vec(&saved_parts).unwrap(),
            "Prepared recording input changed",
        ),
        (
            2,
            br#"{"start_ms":0,"text":3}"#.to_vec(),
            "Invalid preferred transcript row",
        ),
    ] {
        let mut changed = snapshot.clone();
        changed[index] = bytes;
        fs::write(&files[index], &changed[index]).unwrap();
        seed_bound_receipt(&job, &marker, &legacy, &changed);
        let invalid_receipt = fs::read(&job).unwrap();
        let EndedNotes::Waiting(error) = submit() else {
            panic!("a matching digest cannot authorize invalid input");
        };
        assert_eq!(store_io::message(&error), Some(message));
        assert_saved_bytes(&job, &invalid_receipt);
        fs::write(&files[index], &snapshot[index]).unwrap();
    }
    assert_eq!(calls.get(), 2);
    seed_bound_receipt(&job, &marker, &legacy, &snapshot);
    for after_verification in [false, true] {
        let mut changed_manifest: serde_json::Value = serde_json::from_slice(&snapshot[0]).unwrap();
        let requested = changed_manifest["notes_requested_at_ms"].as_i64().unwrap();
        changed_manifest["notes_requested_at_ms"] = requested.checked_add(1).unwrap().into();
        let manifest_path = files[0].clone();
        external_baselines::BEFORE_PREPARED_TRANSCRIPT_READ.set(Some(Box::new(move || {
            let replace = move || store_io::write(&manifest_path, &changed_manifest).unwrap();
            if after_verification {
                external_baselines::BEFORE_PREPARED_TRANSCRIPT_READ.set(Some(Box::new(replace)));
            } else {
                replace();
            }
        })));
        let EndedNotes::Waiting(error) = submit() else {
            panic!("a replaced request timestamp reached admission");
        };
        assert_eq!(
            store_io::message(&error),
            Some("Admitted recording input changed")
        );
        assert_eq!(calls.get(), 2);
        assert_saved_bytes(&job, &bound);
        fs::write(&files[0], &snapshot[0]).unwrap();
    }

    let remove_after_verification = files[3].clone();
    external_baselines::BEFORE_PREPARED_TRANSCRIPT_READ.set(Some(Box::new(move || {
        external_baselines::BEFORE_PREPARED_TRANSCRIPT_READ.set(Some(Box::new(move || {
            fs::remove_file(remove_after_verification).unwrap();
        })));
    })));
    assert!(matches!(submit(), EndedNotes::Prepared(None)));
    assert!(!sidecar.exists());
    fs::write(sidecar, &snapshot[3]).unwrap();
    assert_eq!(calls.get(), 3);
    assert_saved_bytes(&job, &bound);
    assert_saved_bytes(&record, &record_bytes);
    assert_eq!(
        files.each_ref().map(|file| fs::read(file).unwrap()),
        snapshot
    );
}

#[test]
fn guard2_prepared_request_survives_retry_without_new_revision() {
    let launches = Cell::new(0);
    for external in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let hex = root.join("hex");
        let mut m = guard2_recording(root, &hex);
        let id = m.id.clone();
        let input = inputs(root);
        let folder = input.join(&id);
        let physical = hex.join("100-1/transcript.ndjson");
        let row = fs::read_to_string(&physical).unwrap();
        fs::write(physical, row.repeat(13)).unwrap();
        let pending = Meeting::pending(root, 99).unwrap();
        let wake = || {
            queue::start_worker_in(root, &hex, i64::MAX, || {
                let _lock = store_io::try_lock(&path(root, &id)?.with_extension("lock"))?;
                launches.set(launches.get() + 1);
                Ok(())
            })
        };
        if !external {
            m.prepare_notes(root, &hex).unwrap();
            let admission = guard2_automatic(root, &input, &id).unwrap();
            assert!(admission.is_none());
            assert!(
                !root
                    .join("local/notes-jobs")
                    .join(format!("{id}.json"))
                    .exists()
            );
            wake().unwrap();
            assert_eq!(launches.get(), 0);
            continue;
        }
        let ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
        let preserved = [crate::core::live::NOTES_FILE, "previous-summary.json"];
        for file in preserved {
            fs::write(folder.join(file), b"synthetic old bytes").unwrap();
        }
        let fail =
            |_, _: &Path, _: &str| Err::<Option<Admission>, _>(io::ErrorKind::WouldBlock.into());
        let failed = ended
            .admit_ended_notes(root, &hex, Automatic, fail)
            .unwrap();
        assert!(matches!(failed, EndedNotes::Prepared(Some(_))));
        let files = [
            "manifest.json",
            "transcript.ndjson",
            "sidenote-parts.json",
            "english-transcript.md",
            input::PART_BASELINES,
        ];
        let snapshot = files.map(|file| fs::read(folder.join(file)).unwrap());
        let admit = |_, source: &Path, id: &str| guard2_automatic(root, source, id);
        let submit = || {
            let reopened = read(root, &id).unwrap().unwrap();
            reopened
                .admit_ended_notes(root, &hex, Automatic, admit)
                .unwrap()
        };
        let record = path(root, &id).unwrap();
        let saved_record = fs::read(&record).unwrap();
        let row_path = root.join("local/notes-jobs").join(format!("{id}.json"));
        let manifest = folder.join("manifest.json");
        let saved_parts = folder.join("sidenote-parts.json");
        fs::write(&manifest, b"{").unwrap();
        fs::remove_file(&saved_parts).unwrap();
        let EndedNotes::Waiting(error) = submit() else {
            panic!("expected the saved manifest parse failure");
        };
        assert!(error.get_ref().unwrap().is::<serde_json::Error>());
        fs::write(manifest, &snapshot[0]).unwrap();
        fs::write(saved_parts, &snapshot[2]).unwrap();

        let sidecar = folder.join(input::PART_BASELINES);
        fs::File::create(&sidecar)
            .unwrap()
            .set_len(external_baselines::MAX_BYTES + 1)
            .unwrap();
        let aggregate = folder.join("transcript.ndjson");
        let changed_aggregate = aggregate.clone();
        // Bypassing the shared reader would leave only the sidecar error.
        external_baselines::BEFORE_PREPARED_TRANSCRIPT_READ.set(Some(Box::new(move || {
            fs::write(changed_aggregate, br#"{"start_ms":0,"text":"changed"}"#).unwrap();
        })));
        let EndedNotes::Waiting(error) = submit() else {
            panic!("expected the prepared aggregate mismatch before reading the sidecar");
        };
        assert_eq!(
            store_io::message(&error),
            Some("Prepared recording input changed")
        );
        fs::write(aggregate, &snapshot[1]).unwrap();
        let EndedNotes::Waiting(error) = submit() else {
            panic!("expected the oversized sidecar to be refused");
        };
        assert_eq!(error.to_string(), "UNSAFE_MEETING_INPUT");
        fs::remove_file(&sidecar).unwrap();

        let revision = crate::core::recording_source::revision::input(&folder).unwrap();
        input::FAIL_BACKFILL_AFTER_PUBLISH.set(true);
        let EndedNotes::Waiting(error) = submit() else {
            panic!("expected a post-publication backfill failure");
        };
        assert_eq!(error.to_string(), "Synthetic backfill publication failure");
        assert!(!input::FAIL_BACKFILL_AFTER_PUBLISH.get());
        assert!(!sidecar.exists());
        assert!(!row_path.exists());
        assert_saved_bytes(&record, &saved_record);
        for (file, bytes) in files[..4].iter().zip(&snapshot) {
            assert_saved_bytes(&folder.join(file), bytes);
        }
        let override_path = folder.join("hex-original/transcript.ndjson");
        store_io::atomic_write(&override_path, row.as_bytes()).unwrap();
        assert!(matches!(submit(), EndedNotes::Waiting(_)));
        fs::remove_file(&override_path).unwrap();
        let EndedNotes::Admitted(Admission::Queued(generation)) = submit() else {
            panic!("expected one durable admission after the failure");
        };
        wake().unwrap();
        assert_eq!(launches.get(), 1);
        let row = fs::read(&row_path).unwrap();
        let EndedNotes::Admitted(retry) = submit() else {
            panic!("expected the same durable admission after reopening");
        };
        assert_eq!(retry, Admission::Existing(Some(generation)));
        assert_saved_bytes(&row_path, &row);
        let after = crate::core::recording_source::revision::input(&folder).unwrap();
        assert_eq!(after, revision);
        assert_eq!(
            files.map(|file| fs::read(folder.join(file)).unwrap()),
            snapshot
        );
        for file in preserved {
            assert_saved_bytes(&folder.join(file), b"synthetic old bytes");
        }
        let pending = read(root, &pending.id).unwrap().unwrap();
        assert_eq!(pending.pending_start_ms, Some(99));
    }
}

#[test]
fn guard2_reread_refuses_resume_or_deleted_owner() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let mut m = guard2_recording(root, &hex);
    let reject = |_: NotesIntent, _: &Path, _: &str| -> io::Result<Option<()>> {
        panic!("admission ran for a refused meeting");
    };
    m.pause(root).unwrap();
    let paused = m.admit_ended_notes(root, &hex, Automatic, reject).unwrap();
    assert!(matches!(paused, EndedNotes::Refused));
    m.resume(root, "300-3", 300).unwrap();
    part(&hex, "300-3", 20_000, "complete");
    let ended = end_in_hex(root, &m.id, "300-3").unwrap().unwrap();
    let record = path(root, &m.id).unwrap();
    let before = fs::read(&record).unwrap();
    let lock = store_io::lock(&record.with_extension("lock")).unwrap();
    let busy = ended
        .admit_ended_notes(root, &hex, Automatic, reject)
        .unwrap_err();
    assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
    assert_saved_bytes(&record, &before);
    drop(lock);
    let state = root.to_owned();
    let id = m.id.clone();
    input::BEFORE_PREPARE_LOCK.set(Some(Box::new(move || {
        m.resume(&state, "400-4", 400).unwrap();
    })));
    let result = ended
        .admit_ended_notes(root, &hex, Automatic, reject)
        .unwrap();
    assert!(matches!(result, EndedNotes::Refused));
    let resumed = read(root, &id).unwrap().unwrap();
    assert_eq!(resumed.phase, Phase::Recording);
    assert_eq!(resumed.parts.last().unwrap().id, "400-4");
    assert_eq!(resumed.requested_parts, 0);
    assert!(!inputs(root).join(&id).join("sidenote-parts.json").exists());
}

fn part(hex: &Path, id: &str, duration: u64, status: &str) {
    store_io::write(&hex.join(id).join("manifest.json"), &serde_json::json!({"status":status,
        "created_at_ms":id.split('-').next().unwrap().parse::<i64>().unwrap(),"duration_ms":duration})).unwrap();
    store_io::atomic_write(&hex.join(id).join("transcript.ndjson"),b"{\"start_ms\":0,\"end_ms\":1000,\"text\":\"Synthetic transcript\",\"source\":\"microphone\"}\n").unwrap();
}

#[test]
fn retirement_only_clears_its_saved_attempt_and_retains_saved_parts() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut saved = Meeting::pending(root, 100).unwrap();
    saved.resume(root, "100-1", 100).unwrap();
    saved.pause(root).unwrap();
    saved.pending_start_ms = Some(300);
    saved.save(root).unwrap();

    retire_start(root, &saved.id, 200, None).unwrap();
    let stored = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_ms, Some(300));

    let retired = retire_start(root, &saved.id, 300, None).unwrap().unwrap();
    assert_eq!(retired.pending_start_ms, None);
    assert!(!saved.confirm_pending(root, "300-1", 300).unwrap());
    assert_eq!(read(root, &saved.id).unwrap().unwrap().parts.len(), 1);

    saved.pending_start_ms = Some(400);
    saved.save(root).unwrap();
    assert!(saved.confirm_pending(root, "400-1", 400).unwrap());
    let stored = retire_start(root, &saved.id, 400, Some(Draft::Empty))
        .unwrap()
        .unwrap();
    assert_eq!(stored.phase, Phase::Recording);
    assert_eq!(stored.parts.len(), 2);
    assert_eq!(stored.parts[1].id, "400-1");
    assert!(inputs(root).join(&saved.id).is_dir());
}

#[test]
fn stale_progress_keeps_the_saved_start_marker_and_phase() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut saved = Meeting::begin(root, "100-1", 100).unwrap();
    saved.requested_parts = 1;
    saved.pending_start_ms = Some(200);
    saved.save(root).unwrap();
    let mut stale = saved.clone();

    saved.pending_start_ms = Some(300);
    saved.pause(root).unwrap();
    stale
        .save_progress(root, true, Some(("100-1", 90)))
        .unwrap();
    let current = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(current.pending_start_ms, Some(300));
    assert_eq!(current.phase, Phase::Paused);
    assert_eq!(current.notes_parts, 1);
    assert_eq!(current.parts[0].duration_ms, 90);

    retire_start(root, &saved.id, 300, None).unwrap();
    stale
        .save_progress(root, true, Some(("100-1", 120)))
        .unwrap();
    let current = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(current.pending_start_ms, None);
    assert_eq!(current.phase, Phase::Paused);
    assert_eq!(current.notes_parts, 1);
    assert_eq!(current.parts[0].duration_ms, 120);
}

#[test]
fn restart_paused_and_crashed_part_stay_joined() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "100-1", 12000, "recording");
    let mut m = Meeting::begin(root.path(), "100-1", 100).unwrap();
    m.refresh(&hex).unwrap();
    m.pause(root.path()).unwrap();
    let m = read(root.path(), "100-1")
        .unwrap()
        .unwrap()
        .restore(root.path(), &hex)
        .unwrap();
    assert_eq!(m.phase, Phase::Paused);
    assert_eq!(m.elapsed_ms(), 12000);
    let mut m = m;
    m.resume(root.path(), "200-2", 200).unwrap();
    part(&hex, "200-2", 30000, "complete");
    let m = read(root.path(), "100-1")
        .unwrap()
        .unwrap()
        .restore(root.path(), &hex)
        .unwrap();
    assert_eq!(m.phase, Phase::Paused);
    assert_eq!(m.parts.len(), 2);
    assert_eq!(m.elapsed_ms(), 42000);
}
#[test]
fn recovery_rechecks_manifest_after_waiting_on_the_live_note() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    let id = "100000-1";
    let mut meeting = Meeting::begin(root, id, 100_000).unwrap();
    meeting.pause(root).unwrap();
    let manifest = hex.join(id).join("manifest.json");
    let write = |status| {
        store_io::write(
            &manifest,
            &serde_json::json!({"id": id, "status": status, "created_at_ms": 100_000}),
        )
        .unwrap();
    };
    write("recording");
    let _scope = file_reads::Scope::begin();
    assert!(super::super::live::recovery_part(&hex, 100_000).is_some());
    write("complete");
    assert!(!meeting.recover_recording(root, &hex, id).unwrap());
    assert_eq!(meeting.phase, Phase::Paused);
    assert_eq!(read(root, id).unwrap().unwrap().phase, Phase::Paused);
}

fn check_idless_resume(estimate: Option<i64>, expected: bool) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    part(&hex, "100-1", 1000, "complete");
    let mut meeting = Meeting::begin(root, "100-1", 100).unwrap();
    meeting.pause(root).unwrap();
    meeting.pending_start_ms = Some(2000);
    meeting.save(root).unwrap();
    store_io::write(
        &hex.join("3000-2/manifest.json"),
        &serde_json::json!({"id":"3000-2","created_at_ms":3000,"status":"recording"}),
    )
    .unwrap();

    let mut restored = read(root, &meeting.id).unwrap().unwrap();
    let adopted = restored
        .adopt_part_with_start(root, &hex, None, true, estimate)
        .unwrap();
    assert_eq!(adopted, expected, "start estimate {estimate:?}");
    let saved = read(root, &meeting.id).unwrap().unwrap();
    if expected {
        assert_eq!(saved.parts[1].id, "3000-2");
        assert_eq!(saved.pending_start_ms, None);
    } else {
        assert_eq!(saved.parts, meeting.parts);
        assert_eq!(saved.pending_start_ms, Some(2000));
        assert!(owner(root, "3000-2").unwrap().is_none());
        assert!(matches!(
            restored.recover_pending_start(root, &hex).unwrap(),
            PendingStartRecovery::Waiting
        ));
    }
}

#[test]
fn idless_resume_rejects_stale_recording_inside_pending_window() {
    check_idless_resume(Some(60_000), false);
}

#[test]
fn idless_resume_waits_without_a_start_estimate() {
    check_idless_resume(None, false);
}

#[test]
fn idless_resume_accepts_the_inclusive_window_boundary() {
    check_idless_resume(Some(28_000), true);
}

#[test]
fn restart_joins_resume_completed_before_status_arrived() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "100-1", 12000, "complete");
    let mut m = Meeting::begin(root.path(), "100-1", 100).unwrap();
    m.pause(root.path()).unwrap();
    m.pending_start_ms = Some(200);
    m.save(root.path()).unwrap();
    part(&hex, "200-2", 30000, "complete");
    let m = read(root.path(), "100-1")
        .unwrap()
        .unwrap()
        .restore(root.path(), &hex)
        .unwrap();
    assert_eq!(m.parts.len(), 2);
    assert_eq!(m.phase, Phase::Paused);
    assert_eq!(m.elapsed_ms(), 42000);
}

#[test]
fn restore_does_not_revive_a_pending_marker_consumed_by_the_listener() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let hex = root.join("hex");
    part(&hex, "100-1", 1000, "complete");
    let mut candidate = Meeting::begin(root, "100-1", 100).unwrap();
    candidate.phase = Phase::Paused;
    candidate.pending_start_ms = Some(200);
    candidate.save(root).unwrap();
    let candidate = read(root, &candidate.id).unwrap().unwrap();
    part(&hex, "200-2", 2000, "complete");
    assert!(held_in(root, &hex, "200-2").unwrap());

    let restored = candidate.restore_view(root, &hex).unwrap();
    let mut saved = read(root, &restored.id).unwrap().unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(restored.parts, saved.parts);
    assert_eq!(saved.parts[1].id, "200-2");
    part(&hex, "210-3", 1000, "recording");
    let attached = saved.adopt_part(root, &hex, Some("210-3"), true).unwrap();
    assert!(!attached);
    assert!(owner(root, "210-3").unwrap().is_none());
}

#[test]
fn completion_waits_when_another_part_is_inside_the_resume_window() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let pending = Meeting::pending(state, 200).unwrap();
    part(&hex, "200-2", 1000, "complete");
    part(&hex, "210-3", 1000, "recording");
    let blocked = held_in(state, &hex, "200-2").unwrap_err();
    assert_eq!(blocked.kind(), io::ErrorKind::WouldBlock);
    assert!(owner(state, "200-2").unwrap().is_none());
    assert_eq!(
        read(state, &pending.id).unwrap().unwrap().pending_start_ms,
        Some(200)
    );
}

#[test]
fn two_completed_parts_in_one_window_settle_as_separate_meetings() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let mut resumed = Meeting::begin(state, "100-1", 100).unwrap();
    resumed.pause(state).unwrap();
    resumed.pending_start_ms = Some(200);
    resumed.save(state).unwrap();
    part(&hex, "200-2", 1000, "complete");
    part(&hex, "210-3", 1000, "complete");

    assert!(!held_in(state, &hex, "200-2").unwrap());
    assert_eq!(
        read(state, &resumed.id).unwrap().unwrap().pending_start_ms,
        None
    );
    assert!(owner(state, "200-2").unwrap().is_none());
    assert!(!held_in(state, &hex, "210-3").unwrap());
    assert!(owner(state, "210-3").unwrap().is_none());
}

#[test]
fn ambiguous_initial_start_releases_both_recordings_and_discards_empty_view() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let pending = Meeting::pending(state, 200).unwrap();
    let ids = ["200-2", "210-3"];
    for id in ids {
        part(&hex, id, 1000, "complete");
    }
    for id in ids {
        assert!(!held_in(state, &hex, id).unwrap());
        assert!(owner(state, id).unwrap().is_none());
        assert!(hex.join(id).join("manifest.json").is_file());
        assert!(hex.join(id).join("transcript.ndjson").is_file());
    }
    assert!(read(state, &pending.id).unwrap().is_none());
    assert!(!inputs(state).join(&pending.id).exists());
}

#[test]
fn empty_initial_start_with_two_completed_recordings_and_an_active_one_keeps_waiting() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let pending = Meeting::pending(state, 200).unwrap();
    part(&hex, "200-2", 1000, "complete");
    part(&hex, "210-3", 1000, "complete");

    part(&hex, "220-4", 1000, "recording");
    assert_eq!(
        held_in(state, &hex, "200-2").unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        held_in(state, &hex, "210-3").unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        read(state, &pending.id).unwrap().unwrap().pending_start_ms,
        Some(200)
    );
}

#[test]
fn competing_manifest_in_the_window_blocks_adoption_until_it_leaves() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let mut pending = Meeting::pending(state, 100).unwrap();
    part(&hex, "100-1", 1000, "recording");
    part(&hex, "110-2", 1000, "recording");

    assert!(
        !pending
            .adopt_part(state, &hex, Some("100-1"), true)
            .unwrap()
    );
    let reason = pending
        .adoption_rejection_reason(state, &hex, Some("100-1"), true)
        .expect("a competing manifest is a named rejection, not a bare false");
    assert!(
        reason.contains("Could not identify the resumed recording"),
        "{reason}"
    );
    assert_eq!(
        read(state, &pending.id).unwrap().unwrap().pending_start_ms,
        Some(100)
    );
    assert!(owner(state, "100-1").unwrap().is_none());

    fs::remove_dir_all(hex.join("110-2")).unwrap();
    assert!(
        pending
            .adoption_rejection_reason(state, &hex, Some("100-1"), true)
            .is_none()
    );
    assert!(
        pending
            .adopt_part(state, &hex, Some("100-1"), true)
            .unwrap()
    );
    assert_eq!(pending.pending_start_ms, None);
    assert_eq!(pending.parts.last().unwrap().id, "100-1");
}

#[test]
fn adoption_skips_manifest_owned_by_another_meeting() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    part(&hex, "100-1", 1000, "complete");
    let mut a = Meeting::begin(state, "100-1", 100).unwrap();
    a.pause(state).unwrap();
    a.pending_start_ms = Some(200);
    a.save(state).unwrap();

    part(&hex, "210-2", 1000, "complete");
    let b = Meeting::begin(state, "210-2", 210).unwrap();
    part(&hex, "220-3", 1000, "complete");

    assert!(
        a.adoption_rejection_reason(state, &hex, None, false)
            .is_none()
    );
    assert!(a.adopt_part(state, &hex, None, false).unwrap());
    let saved_a = read(state, &a.id).unwrap().unwrap();
    assert_eq!(saved_a.pending_start_ms, None);
    assert_eq!(saved_a.parts.last().unwrap().id, "220-3");
    assert_eq!(owner(state, "220-3").unwrap().unwrap().id, a.id);

    let saved_b = read(state, &b.id).unwrap().unwrap();
    assert_eq!(saved_b.parts.len(), 1);
    assert_eq!(saved_b.parts[0].id, "210-2");
    assert_eq!(owner(state, "210-2").unwrap().unwrap().id, b.id);
}

#[test]
fn adoption_blocks_when_two_unowned_parts_share_the_window() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    part(&hex, "100-1", 1000, "complete");
    let mut a = Meeting::begin(state, "100-1", 100).unwrap();
    a.pause(state).unwrap();
    a.pending_start_ms = Some(200);
    a.save(state).unwrap();

    part(&hex, "210-2", 1000, "complete");
    part(&hex, "220-3", 1000, "complete");

    assert!(!a.adopt_part(state, &hex, None, false).unwrap());
    let reason = a
        .adoption_rejection_reason(state, &hex, None, false)
        .expect("two unowned manifests must still block adoption");
    assert!(
        reason.contains("Could not identify the resumed recording"),
        "{reason}"
    );
    assert_eq!(
        read(state, &a.id).unwrap().unwrap().pending_start_ms,
        Some(200)
    );
    assert!(owner(state, "210-2").unwrap().is_none());
    assert!(owner(state, "220-3").unwrap().is_none());
}

#[test]
fn recovery_reports_unmatched_when_all_window_parts_are_owned_by_others() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    part(&hex, "100-1", 1000, "complete");
    let mut a = Meeting::begin(state, "100-1", 100).unwrap();
    a.pause(state).unwrap();
    a.pending_start_ms = Some(200);
    a.save(state).unwrap();

    part(&hex, "210-2", 1000, "complete");
    part(&hex, "220-3", 1000, "complete");
    let b = Meeting::begin(state, "210-2", 210).unwrap();
    let c = Meeting::begin(state, "220-3", 220).unwrap();

    assert!(matches!(
        a.recover_pending_start(state, &hex).unwrap(),
        PendingStartRecovery::Unmatched
    ));
    let saved_a = read(state, &a.id).unwrap().unwrap();
    assert_eq!(saved_a.pending_start_ms, Some(200));
    assert_eq!(saved_a.parts.len(), 1);
    assert_eq!(owner(state, "210-2").unwrap().unwrap().id, b.id);
    assert_eq!(owner(state, "220-3").unwrap().unwrap().id, c.id);

    let retired = retire_start(state, &a.id, 200, None).unwrap().unwrap();
    assert_eq!(retired.pending_start_ms, None);
    assert_eq!(retired.parts.len(), 1);
    assert_eq!(owner(state, "210-2").unwrap().unwrap().id, b.id);
    assert_eq!(owner(state, "220-3").unwrap().unwrap().id, c.id);
}

#[test]
fn listener_claim_wins_against_a_stale_external_adoption() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let pending = Meeting::pending(state, 200).unwrap();
    part(&hex, "200-2", 1000, "complete");
    let scope = file_reads::Scope::begin();
    assert!(list(state).unwrap()[0].parts.is_empty());
    assert!(held_in(state, &hex, "200-2").unwrap());
    assert_eq!(Meeting::begin(state, "200-2", 200).unwrap().id, pending.id);
    drop(scope);
    let meetings = list(state).unwrap();
    assert_eq!(meetings.len(), 1);
    assert_eq!(meetings[0].parts[0].id, "200-2");
    let mut other = Meeting::pending(state, 201).unwrap();
    assert!(!other.confirm_pending(state, "200-2", 200).unwrap());
    assert_eq!(
        other.resume(state, "200-2", 200).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(read(state, &other.id).unwrap().unwrap().parts.is_empty());
}

#[test]
fn undo_holds_the_recycle_claim_before_owner_lookup() {
    use crate::core::meeting_delete::{Eligibility, MoveEvent, Storage, busy};

    let root = tempfile::tempdir().unwrap();
    let state = &root.path().join("state");
    let hex = root.path().join("hex");
    part(&hex, "200-2", 1_000, "complete");
    let mut original = Meeting::pending(state, 100).unwrap();
    original.resume(state, "200-2", 200).unwrap();
    original.pause(state).unwrap();
    let mut competing = Meeting::pending(state, 200).unwrap();
    let store = Storage::new(&hex, state).unwrap();
    let undo = store
        .delete(
            &original.id,
            String::new(),
            300,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
    assert!(owner(state, "200-2").unwrap().is_none());
    store
        .restore_checked(&undo, |event| {
            if matches!(event, MoveEvent::Receipt) {
                // A scan before the recycle claim would hit this unreadable record.
                let unreadable = path(state, "300-3").unwrap();
                std::fs::write(&unreadable, b"invalid").unwrap();
                let attempt = competing.confirm_pending(state, "200-2", 200);
                std::fs::remove_file(unreadable).unwrap();
                assert!(attempt.as_ref().is_err_and(busy));
            }
            Ok(())
        })
        .unwrap();
    assert!(!competing.confirm_pending(state, "200-2", 200).unwrap());
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, original.id);
}

#[test]
fn listener_requires_a_matching_manifest_id_when_present() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    let pending = Meeting::pending(state, 200).unwrap();
    part(&hex, "200-2", 1_000, "complete");
    let manifest = hex.join("200-2/manifest.json");
    for id in [serde_json::json!("300-3"), serde_json::json!(3003)] {
        store_io::write(
            &manifest,
            &serde_json::json!({"id": id, "status": "complete", "created_at_ms": 200}),
        )
        .unwrap();
        assert_eq!(
            held_in(state, &hex, "200-2").unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            read(state, &pending.id).unwrap().unwrap().pending_start_ms,
            Some(200)
        );
    }
    part(&hex, "200-2", 1_000, "complete");
    assert!(held_in(state, &hex, "200-2").unwrap());
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, pending.id);
}

#[test]
fn duplicate_legacy_owners_withhold_only_their_part_from_completion() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let hex = state.join("hex");
    Meeting::begin(state, "200-2", 200).unwrap();
    let mut duplicate = Meeting::pending(state, 200).unwrap();
    duplicate.resume_part("200-2", 200);
    duplicate.save(state).unwrap();
    assert!(held_in(state, &hex, "200-2").unwrap());
    assert!(!held_in(state, &hex, "300-3").unwrap());
    assert_eq!(
        Meeting::begin(state, "200-2", 200).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn part_lock_does_not_use_a_record_directory_entry() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let mut legacy = Meeting {
        id: "200-2".into(),
        ..Default::default()
    };
    legacy.resume_part("200-2", 200);
    legacy.save(state).unwrap();
    let record = path(state, "200-2").unwrap();
    for index in 0..file_reads::ENTRIES_MAX - 2 {
        std::fs::File::create(record.with_file_name(format!("fixture-{index}.lock"))).unwrap();
    }
    assert_eq!(Meeting::begin(state, "200-2", 200).unwrap().id, legacy.id);
    assert_eq!(
        std::fs::read_dir(record.parent().unwrap()).unwrap().count(),
        file_reads::ENTRIES_MAX
    );
}

#[test]
fn owner_scan_ignores_a_record_named_without_a_valid_meeting_id() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let record = path(state, "200-2").unwrap();
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(
        record.with_file_name("backup.json"),
        br#"{"id":"backup","parts":[{"id":"200-2","started_ms":200,"duration_ms":0}]}"#,
    )
    .unwrap();
    assert!(owner(state, "200-2").unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn owner_scan_skips_a_linked_record_next_to_an_unrelated_one() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let meeting = Meeting::begin(state, "200-2", 200).unwrap();
    symlink(path(state, "200-2").unwrap(), path(state, "300-3").unwrap()).unwrap();
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, meeting.id);
}

#[test]
fn begin_at_the_entry_limit_preserves_existing_owners_without_writing() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let mut legacy = Meeting {
        id: "200-2".into(),
        ..Default::default()
    };
    legacy.resume_part("200-2", 200);
    legacy.save(state).unwrap();
    let record = path(state, "200-2").unwrap();
    for index in 0..file_reads::ENTRIES_MAX - 2 {
        fs::File::create(record.with_file_name(format!("fixture-{index}.lock"))).unwrap();
    }
    let directory = record.parent().unwrap();
    assert_eq!(
        fs::read_dir(directory).unwrap().count(),
        file_reads::ENTRIES_MAX
    );
    assert_eq!(Meeting::begin(state, "200-2", 200).unwrap().id, legacy.id);
    assert_eq!(
        Meeting::begin(state, "300-3", 300).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(!path(state, "300-3").unwrap().exists());
    assert!(
        !path(state, "300-3")
            .unwrap()
            .with_extension("lock")
            .exists()
    );
    assert_eq!(
        fs::read_dir(directory).unwrap().count(),
        file_reads::ENTRIES_MAX
    );
}

#[test]
fn owner_scan_still_errors_for_a_corrupt_record_with_a_valid_id() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let record = path(state, "300-3").unwrap();
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(record, b"invalid").unwrap();
    assert!(owner(state, "200-2").is_err());
}

#[test]
fn begin_retries_a_missing_view_without_creating_a_new_owner() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let manifest = inputs(state).join("200-2/manifest.json");
    std::fs::create_dir_all(&manifest).unwrap();
    Meeting::begin(state, "200-2", 200).unwrap_err();
    assert!(held(state, "200-2").unwrap());
    std::fs::remove_dir(&manifest).unwrap();
    assert_eq!(Meeting::begin(state, "200-2", 200).unwrap().id, "200-2");
    assert_eq!(list(state).unwrap().len(), 1);
    assert!(manifest.is_file());
    let published = br#"{"status":"complete","duration_ms":45000}"#;
    std::fs::write(&manifest, published).unwrap();
    assert_eq!(Meeting::begin(state, "200-2", 500).unwrap().id, "200-2");
    assert_saved_bytes(&manifest, published);
}
#[test]
fn notes_wait_for_all_parts_and_resume_marks_previous_notes_stale() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "100-1", 12000, "complete");
    part(&hex, "200-2", 30000, "transcribing");
    let mut m = Meeting::begin(root.path(), "100-1", 100).unwrap();
    m.pause(root.path()).unwrap();
    m.resume(root.path(), "200-2", 200).unwrap();
    m.pause(root.path()).unwrap();
    assert!(m.prepare_notes(root.path(), &hex).is_err());
    assert!(!inputs(root.path()).join("100-1/transcript.ndjson").exists());
    part(&hex, "200-2", 30000, "complete");
    m.prepare_notes(root.path(), &hex).unwrap();
    m.notes_parts = m.requested_parts;
    m.resume(root.path(), "300-3", 300).unwrap();
    assert!(m.stale());
    let manifests: Vec<_> = m
        .refresh_manifests(&hex)
        .map(Result::unwrap_or_default)
        .collect();
    assert_eq!(
        m.live_lines(&hex, &manifests)
            .iter()
            .filter(|l| l.text == "Recording resumed")
            .count(),
        2
    );
}

#[test]
fn pending_start_holds_completion_before_first_status() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    let pending = Meeting::pending(root.path(), 100).unwrap();
    part(&hex, "105-1", 30000, "complete");
    assert!(held_in(root.path(), &hex, "105-1").unwrap());
    let joined = read(root.path(), &pending.id).unwrap().unwrap();
    assert_eq!(joined.parts.len(), 1);
    assert_eq!(joined.parts[0].id, "105-1");
    assert_eq!(joined.notes_parts, 0);
    assert!(
        !inputs(root.path())
            .join(&pending.id)
            .join("transcript.ndjson")
            .exists()
    );
}

#[test]
fn duration_accepts_hex_numeric_milliseconds_without_wall_clock_gaps() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "100-1", 12000, "complete");
    store_io::write(
        &hex.join("100-1/manifest.json"),
        &serde_json::json!({"status":"complete","duration_ms":12000.0}),
    )
    .unwrap();
    let mut m = Meeting::begin(root.path(), "100-1", 100).unwrap();
    m.refresh(&hex).unwrap();
    m.pause(root.path()).unwrap();
    assert_eq!(m.elapsed_ms(), 12000);
}

#[test]
fn script_update_retains_the_previous_notes_until_replacement() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "100-1", 42000, "complete");
    let mut m = Meeting::begin(root.path(), "100-1", 100).unwrap();
    let folder = m.prepare_notes(root.path(), &hex).unwrap();
    store_io::write(
        &folder.join("english-summary.json"),
        &serde_json::json!({"title":"Previous notes"}),
    )
    .unwrap();
    prepare_script_update(root.path(), "100-1").unwrap();
    assert!(!folder.join("english-summary.json").exists());
    assert_eq!(
        super::super::Meeting::load_pending(&folder).unwrap().title,
        "Previous notes"
    );
}

#[test]
fn failed_first_start_drops_the_pending_record_but_keeps_a_meeting_with_parts() {
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    let pending = Meeting::pending(root.path(), 100).unwrap();
    assert!(inputs(root.path()).join(&pending.id).exists());
    assert!(discard_pending(root.path(), &pending.id, Draft::Empty).unwrap());
    assert!(read(root.path(), &pending.id).unwrap().is_none());
    assert!(!inputs(root.path()).join(&pending.id).exists());
    discard_pending(root.path(), &pending.id, Draft::Empty).unwrap();
    part(&hex, "200-2", 5000, "complete");
    Meeting::begin(root.path(), "200-2", 200).unwrap();
    discard_pending(root.path(), "200-2", Draft::Empty).unwrap();
    assert_eq!(read(root.path(), "200-2").unwrap().unwrap().parts.len(), 1);
}

#[test]
fn retiring_a_zero_part_start_keeps_unrecognized_inputs() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    for (since, name) in [(100, ".notes.md.fixture.tmp"), (200, "attachment.txt")] {
        let pending = Meeting::pending(root, since).unwrap();
        let folder = inputs(root).join(&pending.id);
        let manifest = folder.join("manifest.json");
        let original_view = std::fs::read(&manifest).unwrap();
        if since == 100 {
            std::fs::remove_file(&manifest).unwrap();
        }
        let content = folder.join(name);
        std::fs::write(&content, b"Synthetic draft content").unwrap();

        assert!(
            retire_start(root, &pending.id, since, Some(Draft::Empty))
                .unwrap()
                .is_none()
        );
        let saved = read(root, &pending.id).unwrap().unwrap();
        assert_eq!(saved.pending_start_ms, None);
        assert_eq!(saved.phase, Phase::Ended);
        assert_eq!(std::fs::read(&content).unwrap(), b"Synthetic draft content");
        if since == 200 {
            assert_eq!(std::fs::read(&manifest).unwrap(), original_view);
        }
    }
}

#[test]
fn pending_creation_view_failure_leaves_no_adoptable_record() {
    // Obstruction pattern follows
    // meeting_job::checkpoint::tests::failed_start_write_reaches_the_writer_without_calling_the_adapter:
    // a directory at the exact file path makes store_io::write fail.
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "200-2", 5000, "complete");
    Meeting::begin(root.path(), "200-2", 200).unwrap();
    let started = 100;
    let id = format!("{started}-{}", std::process::id());
    let view = inputs(root.path()).join(&id).join("manifest.json");
    std::fs::create_dir_all(&view).unwrap();
    Meeting::pending(root.path(), started).unwrap_err();
    assert!(read(root.path(), &id).unwrap().is_none());
    let ids: Vec<String> = list(root.path())
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert!(!ids.contains(&id));
    assert!(ids.contains(&"200-2".to_string()));
    part(&hex, "105-1", 5000, "complete");
    assert!(owner(root.path(), "105-1").unwrap().is_none());
    assert!(!held_in(root.path(), &hex, "105-1").unwrap());
    for m in list(root.path()).unwrap() {
        let restored = m.restore(root.path(), &hex).unwrap();
        assert!(restored.parts.iter().all(|p| p.id != "105-1"));
    }
    assert!(read(root.path(), "200-2").unwrap().is_some());
}

#[test]
fn pending_creation_duplicate_id_does_not_overwrite_existing_record() {
    let root = tempfile::tempdir().unwrap();
    let first = Meeting::pending(root.path(), 100).unwrap();
    let error = Meeting::pending(root.path(), 100).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    let saved = read(root.path(), &first.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, Some(100));
    assert!(saved.parts.is_empty());
    Meeting::begin(root.path(), "200-2", 200).unwrap();
    assert!(read(root.path(), "200-2").unwrap().is_some());
    assert!(read(root.path(), &first.id).unwrap().is_some());
}

#[test]
fn pending_creation_orphan_view_has_no_pending_authority() {
    let root = tempfile::tempdir().unwrap();
    let started = 100;
    let id = format!("{started}-{}", std::process::id());
    let folder = inputs(root.path()).join(&id);
    store_io::write(
        &folder.join("manifest.json"),
        &serde_json::json!({"schema_version":1,"status":"complete","created_at_ms":started,"duration_ms":0}),
    )
    .unwrap();
    assert!(read(root.path(), &id).unwrap().is_none());
    let m = Meeting::pending(root.path(), started).unwrap();
    assert_eq!(m.id, id);
    assert_eq!(
        read(root.path(), &id).unwrap().unwrap().pending_start_ms,
        Some(started)
    );
}

#[test]
fn pending_creation_failed_record_publish_leaves_no_adoptable_record() {
    // Fault pattern follows speech_sessions::tests::interrupt: a thread-local
    // fault with a path predicate, injected at the store_io boundary. The
    // armed publish links the record and then fails, modelling a
    // parent-directory sync failure after platform::publish_file.
    let root = tempfile::tempdir().unwrap();
    let hex = root.path().join("hex");
    part(&hex, "200-2", 5000, "complete");
    Meeting::begin(root.path(), "200-2", 200).unwrap();
    let started = 100;
    let id = format!("{started}-{}", std::process::id());
    store_io::publish_fault::arm();
    let error = Meeting::pending(root.path(), started).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert!(
        inputs(root.path())
            .join(&id)
            .join("manifest.json")
            .is_file()
    );
    assert!(read(root.path(), &id).unwrap().is_none());
    let ids: Vec<String> = list(root.path())
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert!(!ids.contains(&id));
    part(&hex, "105-1", 5000, "complete");
    assert!(owner(root.path(), "105-1").unwrap().is_none());
    assert!(!held_in(root.path(), &hex, "105-1").unwrap());
    for m in list(root.path()).unwrap() {
        let restored = m.restore(root.path(), &hex).unwrap();
        assert!(restored.parts.iter().all(|p| p.id != "105-1"));
    }
    assert!(read(root.path(), "200-2").unwrap().is_some());
}

#[test]
fn empty_restore_cleanup_rereads_and_retains_the_record_lock() {
    let root = tempfile::tempdir().unwrap();
    let mut empty = Meeting::pending(root.path(), 100).unwrap();
    empty.pending_start_ms = None;
    empty.pause(root.path()).unwrap();
    let record = root
        .path()
        .join(format!("local/meeting-parts/{}.json", empty.id));
    let lock = record.with_extension("lock");
    let held = store_io::lock(&lock).unwrap();
    let (hook, waiting) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *RESTORE_EMPTY_LOCK_HOOK.lock().unwrap() = Some(RestoreEmptyLockHook {
        waiting: hook,
        release: release_rx,
    });
    let state = root.path().to_owned();
    let id = empty.id.clone();
    let worker = std::thread::spawn(move || restore_empty(&state, &id));
    waiting.recv().unwrap();
    let mut published = read(root.path(), &empty.id).unwrap().unwrap();
    let part = Part {
        id: "200-2".into(),
        started_ms: 200,
        duration_ms: 1,
    };
    published.parts.push(part);
    store_io::write(&record, &published).unwrap();
    drop(held);
    release_tx.send(()).unwrap();
    let fresh = worker.join().unwrap().unwrap().unwrap();
    assert_eq!(fresh.parts.len(), 1);
    assert_eq!(fresh.parts[0].id, "200-2");
    assert!(read(root.path(), &empty.id).unwrap().is_some());
    assert!(inputs(root.path()).join(&empty.id).is_dir() && lock.is_file());
    *RESTORE_EMPTY_LOCK_HOOK.lock().unwrap() = None;
}

fn compact_record(root: &Path, id: &str) -> Vec<u8> {
    let saved = read(root, id).unwrap().unwrap();
    let bytes = serde_json::to_vec(&saved).unwrap();
    store_io::atomic_write(&path(root, id).unwrap(), &bytes).unwrap();
    bytes
}

fn assert_saved_bytes(path: &Path, expected: &[u8]) {
    let bytes = file_reads::read(path, file_reads::SUMMARY_MAX).unwrap();
    assert_eq!(bytes.as_ref(), expected);
}

fn assert_end_refused(root: &Path, id: &str, expected_part: &str) {
    let bytes = compact_record(root, id);
    assert!(end_in_hex(root, id, expected_part).unwrap().is_none());
    assert_saved_bytes(&path(root, id).unwrap(), &bytes);
}

#[test]
fn legacy_record_without_terminal_reason_loads() {
    let root = tempfile::tempdir().unwrap();
    let record = path(root.path(), "100-1").unwrap();
    store_io::write(
        &record,
        &serde_json::json!({"id": "100-1", "phase": "Ended"}),
    )
    .unwrap();
    let saved = read(root.path(), "100-1").unwrap().unwrap();
    assert_eq!(saved.phase, Phase::Ended);
    assert_eq!(saved.terminal_reason, None);
}

#[test]
fn ended_in_hex_preserves_the_saved_record_and_typed_notes() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let hex = root.join("hex");
    part(&hex, "100-1", 12_000, "complete");
    part(&hex, "200-2", 30_000, "complete");
    let mut recording = Meeting::begin(root, "100-1", 100).unwrap();
    recording.resume(root, "200-2", 200).unwrap();
    recording.refresh(&hex).unwrap();
    recording.notes_parts = 1;
    recording.requested_parts = 2;
    recording.save(root).unwrap();
    let notes = inputs(root)
        .join(&recording.id)
        .join(super::super::live::NOTES_FILE);
    let typed = "  Typed café notes\r\n".as_bytes();
    store_io::atomic_write(&notes, typed).unwrap();

    let mut expected = serde_json::to_value(&recording).unwrap();
    expected["phase"] = serde_json::json!("Ended");
    expected["terminal_reason"] = serde_json::json!("ended_in_hex");
    let ended = end_in_hex(root, &recording.id, "200-2").unwrap().unwrap();
    assert_eq!(serde_json::to_value(&ended).unwrap(), expected);

    let record = path(root, &recording.id).unwrap();
    let compact = compact_record(root, &recording.id);
    let repeated = end_in_hex(root, &recording.id, "200-2").unwrap().unwrap();
    assert_eq!(serde_json::to_value(repeated).unwrap(), expected);
    assert_saved_bytes(&record, &compact);

    let reopened = read(root, &recording.id)
        .unwrap()
        .unwrap()
        .restore(root, &hex)
        .unwrap();
    assert_eq!(serde_json::to_value(reopened).unwrap(), expected);
    assert_saved_bytes(&notes, typed);
}

#[test]
fn ended_in_hex_refuses_a_pending_start_changed_part_or_deleted_record() {
    use crate::core::meeting_delete::{Eligibility, Storage};

    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let hex = root.path().join("hex");
    part(&hex, "100-1", 12_000, "complete");
    part(&hex, "200-2", 30_000, "complete");
    let mut meeting = Meeting::begin(&state, "100-1", 100).unwrap();
    let id = meeting.id.clone();
    meeting.pending_start_ms = Some(200);
    meeting.save(&state).unwrap();
    assert_end_refused(&state, &id, "100-1");
    let saved = read(&state, &id).unwrap().unwrap();
    assert_eq!(saved.phase, Phase::Recording);
    assert_eq!(saved.pending_start_ms, Some(200));
    assert_eq!(saved.terminal_reason, None);

    assert!(meeting.confirm_pending(&state, "200-2", 200).unwrap());
    assert_end_refused(&state, &id, "100-1");
    let saved = read(&state, &id).unwrap().unwrap();
    assert_eq!(saved.phase, Phase::Recording);
    assert_eq!(saved.parts.last().unwrap().id, "200-2");
    assert_eq!(saved.terminal_reason, None);

    meeting.pause(&state).unwrap();
    assert_end_refused(&state, &id, "200-2");
    let store = Storage::new(&hex, &state).unwrap();
    store
        .delete(
            &id,
            String::new(),
            300,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
    assert!(end_in_hex(&state, &id, "200-2").unwrap().is_none());
    assert!(read(&state, &id).unwrap().is_none());
    assert!(!path(&state, &id).unwrap().exists());
}

#[test]
fn ended_in_hex_rereads_parts_after_claiming() {
    use std::{sync::mpsc, thread, time::Duration};

    for expected_part in ["100-1", "200-2"] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let recording = Meeting::begin(root, "100-1", 100).unwrap();
        let id = recording.id.as_str();
        thread::scope(|scope| {
            let (ready, claimed) = mpsc::channel();
            let (proceed, released) = mpsc::channel();
            let ending = scope.spawn(move || {
                BEFORE_END_RECORD_LOCK.set(Some(Box::new(move || {
                    ready.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(2)).unwrap();
                })));
                end_in_hex(root, id, expected_part)
            });
            claimed.recv_timeout(Duration::from_secs(2)).unwrap();
            let mut resumed = recording.clone();
            resumed.resume(root, "200-2", 200).unwrap();
            let bytes = compact_record(root, id);
            proceed.send(()).unwrap();
            assert!(ending.join().unwrap().unwrap().is_none());
            assert_saved_bytes(&path(root, id).unwrap(), &bytes);
        });
    }
}

#[test]
fn stale_pending_confirmation_refuses_an_ended_part() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut pending = Meeting::pending(root, 100).unwrap();
    let mut stale = pending.clone();
    let mut repeated = pending.clone();
    assert!(pending.confirm_pending(root, "100-1", 100).unwrap());
    assert!(repeated.confirm_pending(root, "100-1", 100).unwrap());
    assert_eq!(repeated.phase, Phase::Recording);

    end_in_hex(root, &pending.id, "100-1").unwrap().unwrap();
    let bytes = compact_record(root, &pending.id);
    assert!(!stale.confirm_pending(root, "100-1", 100).unwrap());
    assert_eq!(stale.pending_start_ms, Some(100));
    assert_saved_bytes(&path(root, &pending.id).unwrap(), &bytes);
}

#[test]
fn ended_in_hex_survives_stale_saves_and_is_cleared_by_resume() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut stale = Meeting::begin(root, "100-1", 100).unwrap();
    let record = path(root, &stale.id).unwrap();
    let bytes = compact_record(root, &stale.id);
    let locked = store_io::lock(&record.with_extension("lock")).unwrap();
    let error = end_in_hex(root, &stale.id, "100-1").unwrap_err();
    assert!(super::super::meeting_delete::busy(&error));
    assert_eq!(
        read(root, &stale.id).unwrap().unwrap().phase,
        Phase::Recording
    );
    assert_saved_bytes(&record, &bytes);
    drop(locked);

    let mut ended = end_in_hex(root, &stale.id, "100-1").unwrap().unwrap();
    ended.pending_start_ms = Some(200);
    ended.save(root).unwrap();
    stale.save(root).unwrap();
    stale
        .save_progress(root, false, Some(("100-1", 90)))
        .unwrap();
    let saved = read(root, &stale.id).unwrap().unwrap();
    assert_eq!(saved.phase, Phase::Ended);
    assert_eq!(saved.terminal_reason, Some(TerminalReason::EndedInHex));
    assert_eq!(saved.pending_start_ms, Some(200));
    assert_eq!(saved.parts[0].duration_ms, 90);
    assert_end_refused(root, &stale.id, "100-1");

    let bytes = compact_record(root, &stale.id);
    assert!(!ended.confirm_pending(root, "100-1", 100).unwrap());
    assert_saved_bytes(&record, &bytes);
    assert!(ended.confirm_pending(root, "200-2", 200).unwrap());
    let saved = read(root, &stale.id).unwrap().unwrap();
    assert_eq!(saved.phase, Phase::Recording);
    assert_eq!(saved.terminal_reason, None);
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.parts.last().unwrap().id, "200-2");
}

#[test]
fn direct_resume_clears_terminal_state_only_after_the_save_succeeds() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let id = "100-1";
    Meeting::begin(root, id, 100).unwrap();
    let mut ended = end_in_hex(root, id, id).unwrap().unwrap();
    let record = path(root, id).unwrap();
    let bytes = compact_record(root, id);
    let locked = store_io::lock(&record.with_extension("lock")).unwrap();
    let error = ended.resume(root, "200-2", 200).unwrap_err();
    assert!(super::super::meeting_delete::busy(&error));
    assert_eq!(serde_json::to_vec(&ended).unwrap(), bytes);
    assert_saved_bytes(&record, &bytes);
    drop(locked);

    ended.resume(root, "200-2", 200).unwrap();
    let saved = read(root, id).unwrap().unwrap();
    for resumed in [ended, saved] {
        assert_eq!(resumed.phase, Phase::Recording);
        assert_eq!(resumed.terminal_reason, None);
        assert_eq!(resumed.pending_start_ms, None);
        assert_eq!(resumed.parts.len(), 2);
        assert_eq!(resumed.parts[0].id, id);
        assert_eq!(resumed.parts[1].id, "200-2");
    }
}

#[test]
fn restoring_ended_meeting_with_a_failed_resume_refreshes_duration_and_view() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let hex = root.join("hex");
    let id = "100-1";
    part(&hex, id, 12_000, "complete");
    Meeting::begin(root, id, 100).unwrap();
    let mut ended = end_in_hex(root, id, id).unwrap().unwrap();
    ended.pending_start_ms = Some(200);
    ended.save(root).unwrap();

    let before = read(root, id).unwrap().unwrap();
    assert_eq!(before.pending_start_ms, Some(200));
    assert_eq!(before.elapsed_ms(), 0);
    let restored = before.restore(root, &hex).unwrap();
    let saved = read(root, id).unwrap().unwrap();
    for meeting in [&restored, &saved] {
        assert_eq!(meeting.phase, Phase::Ended);
        assert_eq!(meeting.terminal_reason, Some(TerminalReason::EndedInHex));
        assert_eq!(meeting.pending_start_ms, None);
        assert_eq!(meeting.elapsed_ms(), 12_000);
    }
    assert_saved_bytes(
        &inputs(root).join(id).join("manifest.json"),
        &serde_json::to_vec_pretty(&restored.view_manifest()).unwrap(),
    );
}

#[test]
fn restoring_ended_meeting_keeps_a_resume_with_a_live_candidate() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let hex = root.join("hex");
    let id = "100-1";
    part(&hex, id, 12_000, "complete");
    Meeting::begin(root, id, 100).unwrap();
    let mut ended = end_in_hex(root, id, id).unwrap().unwrap();
    ended.pending_start_ms = Some(200);
    ended.save(root).unwrap();
    part(&hex, "200-2", 500, "recording");

    let mut restored = ended.restore(root, &hex).unwrap();
    let saved = read(root, id).unwrap().unwrap();
    assert_eq!(restored.pending_start_ms, Some(200));
    assert_eq!(saved.pending_start_ms, Some(200));
    assert_eq!(restored.phase, Phase::Ended);
    assert!(
        restored
            .adopt_part(root, &hex, Some("200-2"), true)
            .unwrap()
    );
    assert_eq!(restored.phase, Phase::Recording);
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.parts.last().unwrap().id, "200-2");
}

#[test]
fn unrestorable_meeting_is_remembered_without_touching_its_data() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let hex = root.join("hex");
    part(&hex, "100-1", 12_000, "complete");
    part(&hex, "200-2", 30_000, "complete");
    let bad = Meeting::begin(root, "100-1", 200).unwrap();
    let good = Meeting::begin(root, "200-2", 100).unwrap();
    let bad_parts = read(root, &bad.id).unwrap().unwrap().parts.len();
    std::fs::write(hex.join("100-1/manifest.json"), b"{").unwrap();
    assert!(
        read(root, &bad.id)
            .unwrap()
            .unwrap()
            .restore_view(root, &hex)
            .is_err()
    );
    assert!(
        read(root, &good.id)
            .unwrap()
            .unwrap()
            .restore_view(root, &hex)
            .is_ok()
    );
    assert!(mark_restore_skipped(root, &bad.id).unwrap());
    assert!(!mark_restore_skipped(root, &bad.id).unwrap());
    assert!(mark_restore_skipped(root, "../escape").is_err());
    let skipped = restore_skips(root);
    assert!(skipped.contains(&bad.id));
    assert!(!skipped.contains(&good.id));
    let saved_bad = read(root, &bad.id).unwrap().unwrap();
    assert_eq!(saved_bad.parts.len(), bad_parts);
    assert!(
        std::fs::metadata(hex.join("100-1/manifest.json"))
            .unwrap()
            .is_file()
    );
    assert!(
        std::fs::metadata(root.join(format!("local/meeting-parts/{}.json", bad.id)))
            .unwrap()
            .is_file()
    );
}

#[test]
fn confirmed_start_id_persists_with_the_pending_start_and_clears_with_it() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut saved = Meeting::pending(root, 100).unwrap();
    saved.resume(root, "100-1", 100).unwrap();
    saved.pause(root).unwrap();
    // Only a pending Start can carry a confirmed id.
    assert!(!saved.remember_confirmed_start(root, "300-1").unwrap());
    saved.pending_start_ms = Some(300);
    saved.save(root).unwrap();
    assert!(!saved.remember_confirmed_start(root, "../300").unwrap());
    assert!(saved.remember_confirmed_start(root, "300-1").unwrap());
    let stored = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_id.as_deref(), Some("300-1"));

    // Records written before the field existed still load.
    let mut old = serde_json::to_value(&stored).unwrap();
    old.as_object_mut().unwrap().remove("pending_start_id");
    let old: Meeting = serde_json::from_value(old).unwrap();
    assert_eq!(old.pending_start_id, None);
    assert_eq!(old.pending_start_ms, Some(300));

    let retired = retire_start(root, &saved.id, 300, None).unwrap().unwrap();
    assert_eq!(retired.pending_start_id, None);
    let stored = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_id, None);

    saved = stored;
    saved.pending_start_ms = Some(400);
    saved.save(root).unwrap();
    assert!(saved.remember_confirmed_start(root, "400-1").unwrap());
    saved.resume(root, "400-1", 400).unwrap();
    let stored = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_ms, None);
    assert_eq!(stored.pending_start_id, None);

    // Resuming a meeting that ended in Hex keeps the id confirmed for that attempt.
    let mut ended = end_in_hex(root, &saved.id, "400-1").unwrap().unwrap();
    ended.pending_start_ms = Some(500);
    ended.save(root).unwrap();
    assert!(ended.remember_confirmed_start(root, "500-1").unwrap());
    let stored = read(root, &saved.id).unwrap().unwrap();
    assert_eq!(stored.terminal_reason, Some(TerminalReason::EndedInHex));
    assert_eq!(stored.pending_start_ms, Some(500));
    assert_eq!(stored.pending_start_id.as_deref(), Some("500-1"));
}

#[test]
fn held_ids_and_pending_share_one_scan() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let ended = Meeting {
        id: "200-1".into(),
        parts: vec![Part {
            id: "200-2".into(),
            started_ms: 200,
            duration_ms: 0,
        }],
        phase: Phase::Ended,
        terminal_reason: Some(TerminalReason::EndedInHex),
        notes_parts: 1,
        pending_start_ms: None,
        pending_start_id: None,
        pending_start_pid: None,
        pending_start_saver: None,
        requested_parts: 1,
    };
    ended.save(root).unwrap();
    let pending = Meeting {
        id: "300-1".into(),
        parts: vec![],
        phase: Phase::Paused,
        terminal_reason: None,
        notes_parts: 0,
        pending_start_ms: Some(300),
        pending_start_id: None,
        pending_start_pid: None,
        pending_start_saver: None,
        requested_parts: 0,
    };
    pending.save(root).unwrap();
    let (held, pending) = held_ids_and_pending(root).unwrap();
    assert!(held.contains("200-2"));
    assert!(pending);
    assert_eq!(held_ids(root).unwrap(), held);
    assert_eq!(any_pending(root).unwrap(), pending);
}

#[test]
fn empty_cleared_start_with_original_date_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();

    for (offset, write_empty_notes, via_restore) in
        [(100, false, false), (200, true, false), (300, false, true)]
    {
        let pending = Meeting::pending(root, offset).unwrap();
        let folder = inputs(root).join(&pending.id);
        let original = std::fs::read(folder.join("manifest.json")).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
        assert_eq!(manifest["created_at_ms"], offset);

        let cleared = retire_start(root, &pending.id, offset, None)
            .unwrap()
            .expect("record kept with pending start cleared");
        assert_eq!(cleared.pending_start_ms, None);
        assert_eq!(cleared.phase, Phase::Paused);
        if write_empty_notes {
            crate::core::live::write_notes(&folder, "").unwrap();
        }

        let outcome = if via_restore {
            restore_empty(root, &pending.id).unwrap()
        } else {
            discard_empty(root, &pending.id, Draft::Empty).unwrap()
        };
        assert!(outcome.is_none());
        assert!(read(root, &pending.id).unwrap().is_none());
        assert!(!folder.exists());
    }
}

#[test]
fn empty_cleared_start_keeps_typed_note_and_unknown_file_with_date() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();

    let typed = Meeting::pending(root, 400).unwrap();
    let typed_folder = inputs(root).join(&typed.id);
    let typed_manifest = std::fs::read(typed_folder.join("manifest.json")).unwrap();
    retire_start(root, &typed.id, 400, None).unwrap().unwrap();
    crate::core::live::write_notes(&typed_folder, "a").unwrap();
    assert!(
        discard_empty(root, &typed.id, Draft::Primary)
            .unwrap()
            .is_none()
    );
    assert_eq!(read(root, &typed.id).unwrap().unwrap().phase, Phase::Ended);
    assert_eq!(
        std::fs::read_to_string(typed_folder.join(crate::core::live::NOTES_FILE)).unwrap(),
        "a"
    );
    assert_eq!(
        std::fs::read(typed_folder.join("manifest.json")).unwrap(),
        typed_manifest
    );

    let unknown = Meeting::pending(root, 500).unwrap();
    let unknown_folder = inputs(root).join(&unknown.id);
    let unknown_manifest = std::fs::read(unknown_folder.join("manifest.json")).unwrap();
    retire_start(root, &unknown.id, 500, None).unwrap().unwrap();
    std::fs::write(unknown_folder.join("attachment.txt"), b"x").unwrap();
    assert!(
        discard_empty(root, &unknown.id, Draft::Empty)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        read(root, &unknown.id).unwrap().unwrap().phase,
        Phase::Ended
    );
    assert_eq!(
        std::fs::read(unknown_folder.join("attachment.txt")).unwrap(),
        b"x"
    );
    assert_eq!(
        std::fs::read(unknown_folder.join("manifest.json")).unwrap(),
        unknown_manifest
    );
}

#[test]
fn recovery_reports_unmatched_when_window_part_is_owned_by_another_meeting() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    part(&hex, "100-1", 1_000, "complete");
    let mut a = Meeting::begin(state, "100-1", 100).unwrap();
    a.pause(state).unwrap();
    a.pending_start_ms = Some(200);
    a.save(state).unwrap();

    part(&hex, "200-2", 1_000, "complete");
    let b = Meeting::begin(state, "200-2", 200).unwrap();

    assert!(matches!(
        a.recover_pending_start(state, &hex).unwrap(),
        PendingStartRecovery::Unmatched
    ));
    let still_pending = read(state, &a.id).unwrap().unwrap();
    assert_eq!(still_pending.pending_start_ms, Some(200));
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, b.id);

    let retired = retire_start(state, &a.id, 200, None).unwrap().unwrap();
    let saved_a = read(state, &a.id).unwrap().unwrap();
    for meeting in [&retired, &saved_a] {
        assert_eq!(meeting.pending_start_ms, None);
        assert_eq!(meeting.phase, Phase::Paused);
        assert_eq!(meeting.parts.len(), 1);
        assert_eq!(meeting.parts[0].id, "100-1");
    }
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, b.id);
    assert_eq!(read(state, &b.id).unwrap().unwrap().parts.len(), 1);
}

#[test]
fn recovery_stays_waiting_when_owned_part_shares_window_with_bad_folder() {
    for corrupt in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let hex = state.join("hex");
        part(&hex, "100-1", 1_000, "complete");
        let mut a = Meeting::begin(state, "100-1", 100).unwrap();
        a.pause(state).unwrap();
        a.pending_start_ms = Some(200);
        a.save(state).unwrap();

        part(&hex, "200-2", 1_000, "complete");
        let b = Meeting::begin(state, "200-2", 200).unwrap();
        part(&hex, "210-3", 1_000, "complete");
        if corrupt {
            fs::write(hex.join("210-3/manifest.json"), b"{").unwrap();
        } else {
            store_io::write(
                &hex.join("210-3/manifest.json"),
                &serde_json::json!({
                    "id": "999-9",
                    "status": "complete",
                    "created_at_ms": 210,
                    "duration_ms": 1_000
                }),
            )
            .unwrap();
        }

        assert!(matches!(
            a.recover_pending_start(state, &hex).unwrap(),
            PendingStartRecovery::Waiting
        ));
        assert_eq!(
            read(state, &a.id).unwrap().unwrap().pending_start_ms,
            Some(200)
        );
        assert_eq!(owner(state, "200-2").unwrap().unwrap().id, b.id);
        assert!(owner(state, "210-3").unwrap().is_none());
    }
}

#[test]
fn recovery_reports_unmatched_for_empty_pending_start_when_window_part_is_owned() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let mut pending = Meeting::pending(state, 200).unwrap();
    part(&hex, "200-2", 1_000, "complete");
    let b = Meeting::begin(state, "200-2", 200).unwrap();

    assert!(matches!(
        pending.recover_pending_start(state, &hex).unwrap(),
        PendingStartRecovery::Unmatched
    ));
    assert!(
        retire_start(state, &pending.id, 200, Some(Draft::Empty))
            .unwrap()
            .is_none()
    );
    assert!(read(state, &pending.id).unwrap().is_none());
    assert!(!inputs(state).join(&pending.id).exists());
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, b.id);
    assert_eq!(read(state, &b.id).unwrap().unwrap().parts.len(), 1);
}

#[test]
fn window_scan_skips_suppressed_hex_folder() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    part(&hex, "100-1", 1_000, "complete");
    let mut a = Meeting::begin(state, "100-1", 100).unwrap();
    a.pause(state).unwrap();
    a.pending_start_ms = Some(200);
    a.save(state).unwrap();

    part(&hex, "200-2", 1_000, "complete");
    fs::write(hex.join("200-2/manifest.json"), b"{").unwrap();
    store_io::write(
        &state.join("local/deleted-meeting-ids.json"),
        &serde_json::json!({"200-2": "txn-200-2"}),
    )
    .unwrap();
    part(&hex, "210-3", 1_000, "complete");

    let restored = read(state, &a.id)
        .unwrap()
        .unwrap()
        .restore(state, &hex)
        .unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.parts.last().unwrap().id, "210-3");
    assert!(owner(state, "200-2").unwrap().is_none());
}

#[test]
fn restore_refuses_folder_with_mismatched_manifest_id() {
    for bad_id in [serde_json::json!("300-3"), serde_json::json!(3003)] {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let hex = state.join("hex");
        part(&hex, "100-1", 1_000, "complete");
        let mut a = Meeting::begin(state, "100-1", 100).unwrap();
        a.pause(state).unwrap();
        a.pending_start_ms = Some(200);
        a.save(state).unwrap();

        part(&hex, "200-2", 1_000, "complete");
        store_io::write(
            &hex.join("200-2/manifest.json"),
            &serde_json::json!({
                "id": bad_id,
                "status": "complete",
                "created_at_ms": 200,
                "duration_ms": 1_000
            }),
        )
        .unwrap();

        let restored = read(state, &a.id)
            .unwrap()
            .unwrap()
            .restore(state, &hex)
            .unwrap();
        assert_eq!(restored.parts.len(), 1);
        assert_eq!(restored.parts[0].id, "100-1");
        assert_eq!(restored.pending_start_ms, Some(200));
        assert!(owner(state, "200-2").unwrap().is_none());
    }
}

#[test]
fn part_owner_lock_blocks_competing_ownership_writer() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let lock = state.join("local/meeting-part-owners/200-2.lock");
    let held = store_io::lock(&lock).unwrap();

    let begin_err = Meeting::begin(state, "200-2", 200).unwrap_err();
    assert!(super::super::meeting_delete::busy(&begin_err));
    assert!(owner(state, "200-2").unwrap().is_none());

    let mut pending = Meeting::pending(state, 200).unwrap();
    let confirm_err = pending.confirm_pending(state, "200-2", 200).unwrap_err();
    assert!(super::super::meeting_delete::busy(&confirm_err));
    assert!(read(state, &pending.id).unwrap().unwrap().parts.is_empty());

    drop(held);
    let begun = Meeting::begin(state, "200-2", 200).unwrap();
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, begun.id);
}

#[test]
fn manifest_with_explicit_matching_id_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let pending = Meeting::pending(state, 200).unwrap();
    part(&hex, "200-2", 1_000, "complete");
    store_io::write(
        &hex.join("200-2/manifest.json"),
        &serde_json::json!({
            "id": "200-2",
            "status": "complete",
            "created_at_ms": 200,
            "duration_ms": 1_000
        }),
    )
    .unwrap();
    assert!(held_in(state, &hex, "200-2").unwrap());
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, pending.id);

    let mut resumed = read(state, &pending.id).unwrap().unwrap();
    resumed.pause(state).unwrap();
    resumed.pending_start_ms = Some(300);
    resumed.save(state).unwrap();
    part(&hex, "300-3", 1_000, "complete");
    store_io::write(
        &hex.join("300-3/manifest.json"),
        &serde_json::json!({
            "id": "300-3",
            "status": "complete",
            "created_at_ms": 300,
            "duration_ms": 1_000
        }),
    )
    .unwrap();
    let restored = resumed.restore(state, &hex).unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.parts.last().unwrap().id, "300-3");
}

#[test]
fn confirm_pending_ignores_cached_pending_start_after_retirement() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let pending = Meeting::pending(state, 100).unwrap();
    let mut stale = pending.clone();

    let scope = file_reads::Scope::begin();
    assert_eq!(
        read(state, &pending.id).unwrap().unwrap().pending_start_ms,
        Some(100)
    );
    retire_start(state, &pending.id, 100, None).unwrap();
    assert!(!stale.confirm_pending(state, "100-1", 100).unwrap());
    drop(scope);

    let saved = read(state, &pending.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert!(saved.parts.is_empty());
}

#[test]
fn held_in_sees_competing_publication_between_owner_scans() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    part(&hex, "200-2", 1_000, "complete");
    let hook_state = state.to_owned();
    BETWEEN_HELD_IN_SCANS.set(Some(Box::new(move || {
        Meeting::begin(&hook_state, "200-2", 200).unwrap();
    })));
    assert!(held_in(state, &hex, "200-2").unwrap());
    assert!(BETWEEN_HELD_IN_SCANS.take().is_none());
    assert_eq!(owner(state, "200-2").unwrap().unwrap().id, "200-2");
}

#[test]
fn pending_start_pid_blocks_foreign_active_part_with_estimated_start() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let pid = 4242;
    let mut meeting = Meeting::pending(state, 100).unwrap();
    meeting.resume(state, "100-4242", 100).unwrap();
    meeting.pause(state).unwrap();
    meeting.pending_start_ms = Some(200);
    meeting.save(state).unwrap();
    assert!(meeting.record_pending_start_pid(state, 200, pid).unwrap());

    part(&hex, "250-9999", 1_000, "recording");
    store_io::write(
        &hex.join("250-9999/manifest.json"),
        &serde_json::json!({
            "id": "250-9999",
            "status": "recording",
            "created_at_ms": 250,
            "duration_ms": 1_000
        }),
    )
    .unwrap();
    assert!(
        !meeting
            .adopt_part_with_start(state, &hex, None, true, Some(250))
            .unwrap()
    );
    let saved = read(state, &meeting.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, Some(200));
    assert_eq!(saved.pending_start_pid, Some(pid));
    assert_eq!(saved.parts.len(), 1);
}

#[test]
fn pending_start_pid_blocks_foreign_complete_part_and_frees_it() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let pid = 4242;
    let mut meeting = Meeting::pending(state, 100).unwrap();
    meeting.resume(state, "100-4242", 100).unwrap();
    meeting.pause(state).unwrap();
    meeting.pending_start_ms = Some(200);
    meeting.save(state).unwrap();
    assert!(meeting.record_pending_start_pid(state, 200, pid).unwrap());

    part(&hex, "100-4242", 1_000, "complete");
    part(&hex, "250-9999", 1_000, "complete");
    let restored = meeting.clone().restore(state, &hex).unwrap();
    assert_eq!(restored.pending_start_ms, Some(200));
    assert_eq!(restored.parts.len(), 1);

    let mut recovering = read(state, &meeting.id).unwrap().unwrap();
    assert!(matches!(
        recovering.recover_pending_start(state, &hex).unwrap(),
        PendingStartRecovery::Unmatched
    ));
    assert!(!held_in(state, &hex, "250-9999").unwrap());
    assert!(unclaimed_for_recovery(state, &hex, "250-9999").unwrap());
}

#[test]
fn pending_start_pid_adopts_own_recording_after_reload_active_and_complete() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let pid = 4242;

    let mut active_meeting = Meeting::pending(state, 100).unwrap();
    active_meeting.pending_start_ms = Some(200);
    active_meeting.save(state).unwrap();
    assert!(
        active_meeting
            .record_pending_start_pid(state, 200, pid)
            .unwrap()
    );
    let mut reloaded_active = read(state, &active_meeting.id).unwrap().unwrap();
    part(&hex, "250-4242", 1_000, "recording");
    store_io::write(
        &hex.join("250-4242/manifest.json"),
        &serde_json::json!({
            "id": "250-4242",
            "status": "recording",
            "created_at_ms": 250,
            "duration_ms": 1_000
        }),
    )
    .unwrap();
    assert!(
        reloaded_active
            .adopt_part_with_start(state, &hex, None, true, Some(250))
            .unwrap()
    );
    let saved_active = read(state, &active_meeting.id).unwrap().unwrap();
    assert_eq!(saved_active.pending_start_ms, None);
    assert_eq!(saved_active.pending_start_pid, None);
    assert_eq!(saved_active.parts[0].id, "250-4242");

    let mut complete_meeting = Meeting::pending(state, 1_000).unwrap();
    complete_meeting.pending_start_ms = Some(2_000);
    complete_meeting.save(state).unwrap();
    assert!(
        complete_meeting
            .record_pending_start_pid(state, 2_000, pid)
            .unwrap()
    );
    let reloaded_complete = read(state, &complete_meeting.id).unwrap().unwrap();
    part(&hex, "2050-4242", 1_000, "complete");
    let restored = reloaded_complete.restore(state, &hex).unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.pending_start_pid, None);
    assert_eq!(restored.parts[0].id, "2050-4242");
}

#[test]
fn pending_start_pid_picks_own_recording_beside_foreign_one() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let pid = 4242;
    let mut meeting = Meeting::pending(state, 100).unwrap();
    meeting.pending_start_ms = Some(200);
    meeting.save(state).unwrap();
    assert!(meeting.record_pending_start_pid(state, 200, pid).unwrap());

    part(&hex, "220-9999", 1_000, "complete");
    part(&hex, "240-4242", 1_000, "complete");
    let restored = meeting.restore(state, &hex).unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.pending_start_pid, None);
    assert_eq!(restored.parts.len(), 1);
    assert_eq!(restored.parts[0].id, "240-4242");
}

#[test]
fn pending_start_pid_skips_unreadable_foreign_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let pid = 4242;
    let mut meeting = Meeting::pending(state, 100).unwrap();
    meeting.pending_start_ms = Some(200);
    meeting.save(state).unwrap();
    assert!(meeting.record_pending_start_pid(state, 200, pid).unwrap());

    let foreign = hex.join("220-9999");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("manifest.json"), b"{not valid json").unwrap();
    part(&hex, "240-4242", 1_000, "complete");

    let restored = meeting.restore(state, &hex).unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.parts.len(), 1);
    assert_eq!(restored.parts[0].id, "240-4242");
}

#[test]
fn pending_start_without_pid_keeps_legacy_matching_and_omits_field() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let meeting = Meeting::pending(state, 200).unwrap();
    let raw = std::fs::read_to_string(path(state, &meeting.id).unwrap()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(json.get("pending_start_pid").is_none());
    assert_eq!(meeting.pending_start_pid, None);

    part(&hex, "250-9999", 1_000, "complete");
    let restored = meeting.restore(state, &hex).unwrap();
    assert_eq!(restored.pending_start_ms, None);
    assert_eq!(restored.parts[0].id, "250-9999");
}

#[test]
fn save_preserves_clears_and_isolates_pending_start_pid() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let mut saved = Meeting::pending(state, 100).unwrap();
    saved.resume(state, "100-1", 100).unwrap();
    let mut ended = end_in_hex(state, &saved.id, "100-1").unwrap().unwrap();
    ended.pending_start_ms = Some(300);
    ended.save(state).unwrap();

    let stale_without_pid = read(state, &ended.id).unwrap().unwrap();
    assert!(ended.record_pending_start_pid(state, 300, 4242).unwrap());
    stale_without_pid.save(state).unwrap();
    let stored = read(state, &ended.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_pid, Some(4242));

    let mut cleared = stored.clone();
    let retired = retire_start(state, &ended.id, 300, None).unwrap().unwrap();
    assert_eq!(retired.pending_start_pid, None);
    cleared.pending_start_ms = None;
    assert_eq!(cleared.pending_start_pid, Some(4242));
    cleared.save(state).unwrap();
    let stored = read(state, &ended.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_ms, None);
    assert_eq!(stored.pending_start_pid, None);

    let mut paused = Meeting::pending(state, 500).unwrap();
    paused.resume(state, "500-1", 500).unwrap();
    paused.pause(state).unwrap();
    paused.pending_start_ms = Some(600);
    paused.save(state).unwrap();
    assert!(paused.record_pending_start_pid(state, 600, 4242).unwrap());
    let mut next_resume = read(state, &paused.id).unwrap().unwrap();
    next_resume.pending_start_ms = Some(700);
    next_resume.save(state).unwrap();
    let stored = read(state, &paused.id).unwrap().unwrap();
    assert_eq!(stored.pending_start_ms, Some(700));
    assert_eq!(stored.pending_start_pid, None);
}

/// Rewrites the record as if process 4242 saved the pending start and exited before sending it.
fn saved_by_exited_process(state: &Path, id: &str) -> Meeting {
    let mut saved = read(state, id).unwrap().unwrap();
    assert_eq!(saved.pending_start_pid, None);
    let saver = saved.pending_start_saver.as_mut().unwrap();
    assert_eq!(Some(saver.start_ms), saved.pending_start_ms);
    assert_eq!(saver.pid, std::process::id());
    saver.pid = 4242;
    store_io::write(&path(state, id).unwrap(), &saved).unwrap();
    read(state, id).unwrap().unwrap()
}

fn unsent_starts(state: &Path) -> [String; 2] {
    let first = Meeting::pending(state, 200).unwrap();
    let mut resumed = Meeting::begin(state, "100-4242", 100).unwrap();
    resumed.pause(state).unwrap();
    resumed.pending_start_ms = Some(50_000);
    resumed.save(state).unwrap();
    [first.id, resumed.id]
}

#[test]
fn exit_before_the_start_is_sent_refuses_a_foreign_recording() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    for (id, foreign) in unsent_starts(state).iter().zip(["250-9999", "50050-9999"]) {
        let mut restarted = saved_by_exited_process(state, id);
        let parts = restarted.parts.clone();
        part(&hex, foreign, 1_000, "complete");
        assert!(!held_in(state, &hex, foreign).unwrap());
        assert!(unclaimed_for_recovery(state, &hex, foreign).unwrap());
        assert!(matches!(
            restarted.recover_pending_start(state, &hex).unwrap(),
            PendingStartRecovery::Unmatched
        ));
        assert_eq!(read(state, id).unwrap().unwrap().parts, parts);
        assert!(owner(state, foreign).unwrap().is_none());
    }
}

#[test]
fn exit_before_the_start_pid_is_saved_still_attaches_our_recording() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    for (id, own) in unsent_starts(state).iter().zip(["250-4242", "50050-4242"]) {
        let mut restarted = saved_by_exited_process(state, id);
        part(&hex, own, 1_000, "complete");
        assert!(matches!(
            restarted.recover_pending_start(state, &hex).unwrap(),
            PendingStartRecovery::Adopted
        ));
        let saved = read(state, id).unwrap().unwrap();
        assert_eq!(saved.parts.last().unwrap().id, own);
        assert_eq!(saved.pending_start_ms, None);
        assert_eq!(saved.pending_start_saver, None);
    }
}

#[test]
fn a_start_sent_again_by_a_new_process_replaces_the_saved_process() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let id = Meeting::pending(state, 200).unwrap().id;
    let mut restarted = saved_by_exited_process(state, &id);
    assert!(restarted.record_pending_start_pid(state, 200, 777).unwrap());
    part(&hex, "240-4242", 1_000, "complete");
    part(&hex, "250-777", 1_000, "complete");
    let restored = restarted.restore(state, &hex).unwrap();
    assert_eq!(restored.parts.len(), 1);
    assert_eq!(restored.parts[0].id, "250-777");
}

#[test]
fn old_pending_start_without_any_process_keeps_time_matching() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let id = Meeting::pending(state, 200).unwrap().id;
    let record = path(state, &id).unwrap();
    let mut old: serde_json::Value = store_io::read(&record).unwrap();
    let removed = old.as_object_mut().unwrap().remove("pending_start_saver");
    assert!(removed.is_some());
    store_io::write(&record, &old).unwrap();

    read(state, &id).unwrap().unwrap().save(state).unwrap();
    let old = read(state, &id).unwrap().unwrap();
    assert_eq!(old.pending_start_saver, None);
    part(&hex, "250-9999", 1_000, "complete");
    let restored = old.restore(state, &hex).unwrap();
    assert_eq!(restored.parts[0].id, "250-9999");
}

#[test]
fn stale_save_does_not_move_the_saved_process() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let recording = Meeting::begin(state, "100-1", 100).unwrap();
    let mut ended = end_in_hex(state, "100-1", "100-1").unwrap().unwrap();
    ended.pending_start_ms = Some(200);
    ended.save(state).unwrap();
    let old_start = saved_by_exited_process(state, "100-1");
    ended.save(state).unwrap();
    let kept = read(state, "100-1").unwrap().unwrap();
    assert_eq!(kept.pending_start_saver, old_start.pending_start_saver);

    retire_start(state, "100-1", 200, None).unwrap();
    let mut newer = read(state, "100-1").unwrap().unwrap();
    assert_eq!(newer.pending_start_saver, None);
    newer.pending_start_ms = Some(300);
    newer.save(state).unwrap();
    old_start.save(state).unwrap();
    recording.save(state).unwrap();
    let saved = read(state, "100-1").unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, Some(300));
    assert_eq!(
        saved.pending_start_saver,
        Some(PendingStartSaver::current(300))
    );
}

#[test]
fn a_start_never_borrows_the_process_of_another_start() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let hex = state.join("hex");
    let id = Meeting::pending(state, 200).unwrap().id;
    let mut meeting = saved_by_exited_process(state, &id);
    meeting.pending_start_ms = Some(50_000);
    meeting.save(state).unwrap();
    assert_eq!(
        read(state, &id).unwrap().unwrap().pending_start_saver,
        Some(PendingStartSaver::current(50_000))
    );
    let own = format!("50050-{}", std::process::id());
    part(&hex, &own, 1_000, "complete");
    assert!(meeting.adopt_part(state, &hex, Some(&own), false).unwrap());
}

#[test]
fn only_the_undamaged_list_skips_a_damaged_record() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, "100-1", 100).unwrap();
    assert!(!list_undamaged(root).unwrap().1);
    let record = path(root, "200-2").unwrap();
    for content in [
        "",
        "{",
        "[]",
        r#"{"id":"300-3","parts":[],"phase":"Paused"}"#,
    ] {
        fs::write(&record, content).unwrap();
        assert!(list(root).is_err(), "{content}");
        let (meetings, damaged) = list_undamaged(root).unwrap();
        assert!(damaged, "{content}");
        assert_eq!(meetings.len(), 1);
        assert_eq!(meetings[0].id, "100-1");
        assert_eq!(fs::read_to_string(&record).unwrap(), content);
    }
}

#[cfg(windows)]
#[test]
fn a_record_another_program_holds_open_is_not_skipped() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, "100-1", 100).unwrap();
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path(root, "100-1").unwrap())
        .unwrap();
    assert!(list_undamaged(root).is_err());
}

#[test]
fn a_damaged_record_leaves_other_joined_meetings_in_the_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let hex = root.join("hex");
    let id = guard2_recording(root, &hex).id;
    named_part(&hex, "100-1", "Alice", 20_400);
    named_part(&hex, "200-2", "Bob", 0);
    let mut ended = end_in_hex(root, &id, "200-2").unwrap().unwrap();
    ended.prepare_notes(root, &hex).unwrap();
    fs::write(path(root, "300-3").unwrap(), "{").unwrap();

    let (meetings, errors) = crate::core::scan_catalog(root, &hex, &root.join("peers"));
    let ids: Vec<_> = meetings.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, [id.as_str()]);
    assert_eq!(errors, ["Could not read meeting parts"]);
}

#[test]
fn restore_empty_removes_a_record_with_an_empty_inputs_folder() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut empty = Meeting::pending(root, 100).unwrap();
    empty.pending_start_ms = None;
    empty.pause(root).unwrap();
    let folder = inputs(root).join(&empty.id);
    fs::remove_file(folder.join("manifest.json")).unwrap();
    assert!(folder.is_dir());
    assert!(fs::read_dir(&folder).unwrap().next().is_none());

    assert!(restore_empty(root, &empty.id).unwrap().is_none());
    assert!(read(root, &empty.id).unwrap().is_none());
    assert!(!folder.exists());
}

#[test]
fn start_ms_prefers_pending_start_and_handles_invalid_old_and_large_ids() {
    let pending = Meeting {
        id: "1765262400000-1".into(),
        pending_start_ms: Some(1_765_262_460_000),
        ..Default::default()
    };
    assert_eq!(pending.start_ms(), Some(1_765_262_460_000));

    let invalid = Meeting {
        id: "invalid-1".into(),
        ..Default::default()
    };
    assert_eq!(invalid.start_ms(), None);

    let overflow = Meeting {
        id: "99999999999999999999-1".into(),
        ..Default::default()
    };
    assert_eq!(overflow.start_ms(), None);

    let negative = Meeting {
        id: "-1000-1".into(),
        ..Default::default()
    };
    assert_eq!(negative.start_ms(), None);

    let out_of_range = Meeting {
        id: format!("{}-1", i64::MAX),
        ..Default::default()
    };
    assert_eq!(out_of_range.start_ms(), Some(i64::MAX));

    let very_old = Meeting {
        id: "100-1".into(),
        ..Default::default()
    };
    assert_eq!(very_old.start_ms(), Some(100));
}
