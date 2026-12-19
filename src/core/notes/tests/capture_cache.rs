use super::*;
use crate::core::meeting_parts::{self, Meeting};
use std::time::Instant;

fn write_meeting_fixture(root: &Path, id: &str, transcript_lines: usize) -> PathBuf {
    let folder = root.join("meetings").join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        serde_json::json!({
            "status": "complete",
            "title": "Delivery planning",
            "created_at_ms": 1793946600000_i64,
            "ended_at_ms": chrono::Utc::now().timestamp_millis(),
            "duration_ms": 300000
        })
        .to_string(),
    )
    .unwrap();
    let mut transcript = String::with_capacity(transcript_lines * 160);
    for index in 0..transcript_lines {
        transcript.push_str(
            &serde_json::json!({
                "start_ms": (index as u64 + 1) * 1000,
                "end_ms": (index as u64 + 2) * 1000,
                "source": "microphone",
                "text": format!("Synthetic transcript line {index} discussing release checkpoints and capture verification latency.")
            })
            .to_string(),
        );
        transcript.push('\n');
    }
    fs::write(folder.join("transcript.ndjson"), transcript).unwrap();
    fs::write(
        folder.join("quick-title.json"),
        r#"{"title":"Delivery planning"}"#,
    )
    .unwrap();
    folder
}

fn bound_capture(
    root: &Path,
    id: &str,
    transcript_lines: usize,
    settings: &NotesSettings,
) -> (PathBuf, Meeting) {
    let source = write_meeting_fixture(root, id, transcript_lines);
    Meeting::begin(root, id, 1793946600000).unwrap();
    let mut ended = meeting_parts::end_in_hex(root, id, id).unwrap().unwrap();
    let folder = ended.prepare_notes(root, source.parent().unwrap()).unwrap();
    queue::bind_fixture(root, &folder, &ended, settings).unwrap();
    (folder, ended)
}

#[test]
fn status_projection_caches_capture_verification_across_refreshes() {
    let (temp, _, settings) = routing_setup();
    let root = &temp.0;
    let id = "1793946600101-123";
    let (_folder, _ended) = bound_capture(root, id, 8, &settings);

    external_baselines::reset_capture_reads();
    let first = status_records(root, [id]);
    assert_eq!(first[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 1);

    for _ in 0..5 {
        assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
        assert_eq!(status_record(root, id).unwrap().state, JobState::Queued);
        assert!(queue::active(root, id).unwrap());
    }
    assert_eq!(external_baselines::capture_reads(), 1);
}

#[test]
fn capture_cache_invalidates_on_damage_repair_override_and_deletion() {
    let (temp, _, settings) = routing_setup();
    let root = &temp.0;
    let id = "1793946600102-123";
    let (folder, _ended) = bound_capture(root, id, 6, &settings);
    let transcript_path = folder.join("transcript.ndjson");
    let original = fs::read(&transcript_path).unwrap();

    external_baselines::reset_capture_reads();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 1);

    fs::write(
        &transcript_path,
        br#"{"start_ms":1,"text":"Different valid synthetic speech"}"#,
    )
    .unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::InputBlocked);
    assert_eq!(external_baselines::capture_reads(), 2);

    assert_eq!(status_records(root, [id])[id].state, JobState::InputBlocked);
    assert_eq!(external_baselines::capture_reads(), 2);

    fs::write(&transcript_path, &original).unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 3);

    let override_dir = folder.join("hex-original");
    fs::create_dir_all(&override_dir).unwrap();
    let override_file = override_dir.join("transcript.ndjson");
    fs::write(&override_file, b"").unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::InputBlocked);
    assert_eq!(external_baselines::capture_reads(), 4);

    fs::remove_file(&override_file).unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 5);

    fs::remove_file(folder.join(external_baselines::FILE)).unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 6);
}

#[test]
fn capture_cache_respects_saved_parts_and_receipt_revision_changes() {
    let (temp, _, settings) = routing_setup();
    let root = &temp.0;
    let id = "1793946600103-123";
    let (_folder, mut ended) = bound_capture(root, id, 4, &settings);

    external_baselines::reset_capture_reads();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 1);

    ended.parts[0].started_ms += 1;
    let parts_record = root.join("local/meeting-parts").join(format!("{id}.json"));
    store_io::write(&parts_record, &ended).unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::InputBlocked);
    assert_eq!(external_baselines::capture_reads(), 2);

    ended.parts[0].started_ms -= 1;
    store_io::write(&parts_record, &ended).unwrap();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 3);
}

#[test]
fn verified_ended_capture_always_reads_fresh_capture() {
    let (temp, _, settings) = routing_setup();
    let root = &temp.0;
    let id = "1793946600104-123";
    let (folder, ended) = bound_capture(root, id, 4, &settings);

    external_baselines::reset_capture_reads();
    assert_eq!(status_records(root, [id])[id].state, JobState::Queued);
    assert_eq!(external_baselines::capture_reads(), 1);

    assert!(
        queue::verified_ended_capture(root, &folder, &ended)
            .unwrap()
            .is_some()
    );
    assert_eq!(external_baselines::capture_reads(), 2);
}

#[test]
fn scale_large_queued_bound_jobs_avoid_repeated_capture_reads() {
    let (temp, _, settings) = routing_setup();
    let root = &temp.0;
    let ids = [
        "1793946600201-123",
        "1793946600202-123",
        "1793946600203-123",
        "1793946600204-123",
    ];
    for id in ids {
        bound_capture(root, id, 1500, &settings);
    }

    external_baselines::reset_capture_reads();
    let cold_start = Instant::now();
    let cold = status_records(root, ids);
    let cold_elapsed = cold_start.elapsed();
    assert_eq!(cold.len(), ids.len());
    for id in ids {
        assert_eq!(cold[id].state, JobState::Queued);
    }
    assert_eq!(external_baselines::capture_reads(), ids.len());

    let warm_start = Instant::now();
    for _ in 0..20 {
        let warm = status_records(root, ids);
        assert_eq!(warm.len(), ids.len());
        for id in ids {
            assert_eq!(warm[id].state, JobState::Queued);
        }
    }
    let warm_elapsed = warm_start.elapsed();
    assert_eq!(external_baselines::capture_reads(), ids.len());
    eprintln!(
        "notes_capture_cache_scale: cold_1x={cold_elapsed:?}, warm_20x={warm_elapsed:?}, capture_reads={}",
        external_baselines::capture_reads()
    );
}
