use super::*;
use crate::core::notes::external_baselines;
use std::fs;

fn write_part(hex: &Path, id: &str, status: &str, error: Option<&str>, duration: u64) {
    let mut manifest = serde_json::json!({"status":status,"duration_ms":duration});
    if let Some(error) = error {
        manifest["error"] = error.into();
    }
    store_io::write(&hex.join(id).join("manifest.json"), &manifest).unwrap();
    let row = r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic words","source":"microphone"}"#;
    fs::write(hex.join(id).join("transcript.ndjson"), format!("{row}\n")).unwrap();
}

fn paused_two_parts(root: &Path) -> Meeting {
    let mut m = Meeting::begin(root, "100-1", 100).unwrap();
    m.pause(root).unwrap();
    m.resume(root, "200-2", 200).unwrap();
    m.pause(root).unwrap();
    m
}

fn blocked(error: &io::Error) -> &NotesBlocked {
    NotesBlocked::of(error).expect("a typed refusal")
}

#[test]
fn a_failed_part_is_left_out_and_later_parts_keep_their_offsets() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, hex) = (tmp.path(), tmp.path().join("hex"));
    write_part(
        &hex,
        "100-1",
        "failed",
        Some("no meeting audio was captured"),
        5_000,
    );
    write_part(&hex, "200-2", "complete", None, 7_000);
    let mut m = paused_two_parts(root);
    let before = fs::read(hex.join("100-1/manifest.json")).unwrap();
    assert!(
        m.prepare_notes(root, &hex).is_err(),
        "automatic stays strict"
    );

    let prepared = m.prepare_notes_leaving_out(root, &hex, true).unwrap();
    assert_eq!(
        prepared.left_out,
        [LeftOut {
            id: "100-1".into(),
            reason: Some("no meeting audio was captured".into())
        }]
    );
    let text = fs::read_to_string(prepared.folder.join("transcript.ndjson")).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(text.contains(r#""start_ms":5000.0"#), "{text}");
    assert_eq!(m.parts.len(), 2);
    assert_eq!(read(root, &m.id).unwrap().unwrap().parts.len(), 2);
    assert_eq!(fs::read(hex.join("100-1/manifest.json")).unwrap(), before);
    assert!(hex.join("100-1/transcript.ndjson").is_file());
}

#[test]
fn an_interrupted_part_without_a_saved_reason_is_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, hex) = (tmp.path(), tmp.path().join("hex"));
    write_part(&hex, "100-1", "complete", None, 5_000);
    write_part(&hex, "200-2", "interrupted", None, 0);
    let mut m = paused_two_parts(root);
    let prepared = m.prepare_notes_leaving_out(root, &hex, true).unwrap();
    assert_eq!(
        prepared.left_out,
        [LeftOut {
            id: "200-2".into(),
            reason: None
        }]
    );
}

#[test]
fn notes_are_refused_with_the_saved_reason_when_every_part_is_final_and_unusable() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, hex) = (tmp.path(), tmp.path().join("hex"));
    write_part(
        &hex,
        "100-1",
        "failed",
        Some("no meeting audio was captured"),
        0,
    );
    write_part(&hex, "200-2", "interrupted", None, 0);
    let mut m = paused_two_parts(root);
    let error = m.prepare_notes_leaving_out(root, &hex, true).unwrap_err();
    let NotesBlocked::Unusable(parts) = blocked(&error) else {
        panic!("expected a refusal with reasons, got {error}");
    };
    assert_eq!(
        parts[0].reason.as_deref(),
        Some("no meeting audio was captured")
    );
    assert_eq!(parts.len(), 2);
    assert!(!inputs(root).join("100-1/transcript.ndjson").exists());
}

#[test]
fn a_part_still_being_recorded_keeps_the_wait_even_when_another_part_failed() {
    for status in ["starting", "recording", "transcribing"] {
        let tmp = tempfile::tempdir().unwrap();
        let (root, hex) = (tmp.path(), tmp.path().join("hex"));
        write_part(&hex, "100-1", "failed", Some("synthetic"), 0);
        write_part(&hex, "200-2", status, None, 0);
        let mut m = paused_two_parts(root);
        let error = m.prepare_notes_leaving_out(root, &hex, true).unwrap_err();
        assert!(matches!(blocked(&error), NotesBlocked::Waiting), "{status}");
    }
}

#[test]
fn a_meeting_ended_in_hex_keeps_one_baseline_per_part_and_names_the_left_out_part() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, hex) = (tmp.path(), tmp.path().join("hex"));
    write_part(&hex, "100-1", "failed", Some("synthetic"), 5_000);
    write_part(&hex, "200-2", "complete", None, 7_000);
    let mut m = paused_two_parts(root);
    m.resume(root, "300-3", 300).unwrap();
    write_part(&hex, "300-3", "complete", None, 1_000);
    let mut ended = end_in_hex(root, &m.id, "300-3").unwrap().unwrap();
    let prepared = ended.prepare_notes_leaving_out(root, &hex, true).unwrap();
    assert_eq!(ended.requested_parts, ended.parts.len());
    let bytes = fs::read(prepared.folder.join(external_baselines::FILE)).unwrap();
    let frames = external_baselines::frames(&bytes, 3).unwrap();
    assert_eq!(frames[0], "");
    assert!(frames[1].contains("Synthetic words"));
    let capture = external_baselines::Capture::read(&prepared.folder, &ended).unwrap();
    assert_eq!(capture.left_out, ["100-1"]);
    assert!(prepared.folder.join("manifest.json").is_file());
    let manifest: serde_json::Value =
        store_io::read(&prepared.folder.join("manifest.json")).unwrap();
    assert_eq!(manifest["left_out_parts"], serde_json::json!(["100-1"]));
}
