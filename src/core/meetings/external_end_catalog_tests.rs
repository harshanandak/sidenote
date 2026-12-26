use super::{Meeting, scan_catalog};
use crate::core::{
    meeting_parts::{self, Phase, TerminalReason},
    recording_guard,
};
use serde_json::json;
use std::{fs, path::Path};

const FIRST: &str = "1000-1";
const SECOND: &str = "90000-1";
const FIRST_TEXT: &str = "Synthetic first part";
const SECOND_TEXT: &str = "Synthetic second part";

fn write_part(hex: &Path, id: &str, started: i64, duration: u64, text: &str) {
    let folder = hex.join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        json!({"status": "complete", "created_at_ms": started, "duration_ms": duration})
            .to_string(),
    )
    .unwrap();
    fs::write(
        folder.join("transcript.ndjson"),
        json!({"start_ms": 1250, "end_ms": 2000, "text": text, "source": "microphone"}).to_string(),
    )
    .unwrap();
}

fn begin_and_pause(state: &Path, hex: &Path) -> meeting_parts::Meeting {
    write_part(hex, FIRST, 1_000, 12_000, FIRST_TEXT);
    let mut session = meeting_parts::Meeting::begin(state, FIRST, 1_000).unwrap();
    session.refresh(hex).unwrap();
    session.pause(state).unwrap();
    session
}

fn resume_with_second_part(session: &mut meeting_parts::Meeting, state: &Path, hex: &Path) {
    write_part(hex, SECOND, 90_000, 8_000, SECOND_TEXT);
    session.resume(state, SECOND, 90_000).unwrap();
    session.refresh(hex).unwrap();
    session.save(state).unwrap();
}

fn catalog_entry(root: &Path, state: &Path, hex: &Path) -> Meeting {
    let (mut meetings, errors) = scan_catalog(state, hex, &root.join("peers"));
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(meetings.len(), 1, "expected one aggregate entry");
    let meeting = meetings.pop().unwrap();
    assert_eq!(meeting.id, FIRST);
    assert_eq!(meeting.folder, meeting_parts::inputs(state).join(FIRST));
    meeting
}

#[test]
fn catalog_refresh_after_hex_end_keeps_every_linked_transcript() {
    for prepared_first_part in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (state, hex) = (root.join("state"), root.join("hex"));
        let mut session = begin_and_pause(&state, &hex);
        if prepared_first_part {
            session.prepare_notes(&state, &hex).unwrap();
        }
        resume_with_second_part(&mut session, &state, &hex);
        for id in [FIRST, SECOND] {
            recording_guard::keep_in(&state, id).unwrap();
        }
        let before = catalog_entry(root, &state, &hex);

        let ended = meeting_parts::end_in_hex(&state, &session.id, SECOND)
            .unwrap()
            .unwrap();
        assert_eq!(ended.phase, Phase::Ended);
        assert_eq!(ended.terminal_reason, Some(TerminalReason::EndedInHex));
        assert_eq!(ended.requested_parts, usize::from(prepared_first_part));
        let after = catalog_entry(root, &state, &hex);

        assert_eq!(
            after.transcript_raw,
            format!(
                "[00:00:01.250] You (English): {FIRST_TEXT}\n[00:00:13.250] You (English): {SECOND_TEXT}\n"
            )
        );
        assert_eq!(after.transcript_raw, before.transcript_raw);
        let lines: Vec<_> = after
            .lines
            .iter()
            .map(|line| (line.seconds, line.text.as_str()))
            .collect();
        assert_eq!(lines, [(Some(1), FIRST_TEXT), (Some(13), SECOND_TEXT)]);
        assert!(!after.has_summary());
        assert!(!state.join("local/notes-jobs").try_exists().unwrap());
    }
}

#[test]
fn prepared_hex_ended_catalog_keeps_prepared_transcript_and_notes() {
    for reason in [Some(TerminalReason::EndedInHex), None] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (state, hex) = (root.join("state"), root.join("hex"));
        let mut session = begin_and_pause(&state, &hex);
        resume_with_second_part(&mut session, &state, &hex);
        if reason.is_some() {
            session = meeting_parts::end_in_hex(&state, &session.id, SECOND)
                .unwrap()
                .unwrap();
        }
        let folder = session.prepare_notes(&state, &hex).unwrap();
        let saved = meeting_parts::read(&state, &session.id).unwrap().unwrap();
        assert_eq!(saved.phase, Phase::Ended);
        assert_eq!(saved.terminal_reason, reason);
        assert_eq!(saved.requested_parts, 2);

        let translated = "[00:00:01.000] You (English, translated): Synthetic prepared text\n";
        let previous_summary = r#"{"title":"Synthetic previous summary"}"#;
        let typed_notes = "Synthetic typed notes";
        fs::write(folder.join("english-transcript.md"), translated).unwrap();
        fs::write(folder.join("previous-summary.json"), previous_summary).unwrap();
        fs::write(folder.join(crate::core::live::NOTES_FILE), typed_notes).unwrap();

        let meeting = catalog_entry(root, &state, &hex);
        assert_eq!(meeting.transcript_raw, translated);
        assert_eq!(meeting.lines.len(), 1);
        assert_eq!(meeting.lines[0].text, "Synthetic prepared text");
        assert_eq!(meeting.summary_raw, previous_summary);
        assert_eq!(meeting.notes, typed_notes);
    }
}

#[cfg(windows)]
fn scan_with_writer(name: &str) {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let local = root.path().join("meetings");
    let folder = local.join("1793960000000-1");
    fs::create_dir_all(&folder).unwrap();
    let mut manifest = serde_json::json!({"status":"complete","duration_ms":180000});
    let expected = if name == "manifest.json" {
        manifest["title_source"] = "user".into();
        manifest["title"] = "Cedar planning".into();
        "Cedar planning"
    } else {
        "Fern workshop"
    };
    fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    fs::write(
        folder.join("english-summary.json"),
        br#"{"title":"Fern workshop"}"#,
    )
    .unwrap();
    for mode in [7, 3] {
        let _writer = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(mode)
            .open(folder.join(name))
            .unwrap();
        let _scope = crate::core::file_reads::Scope::begin();
        let (meetings, errors) = scan_catalog(root.path(), &local, &root.path().join("peers"));
        assert_eq!(meetings.len(), 1, "{name} {mode}: {errors:?}");
        assert_eq!(meetings[0].id, "1793960000000-1");
        assert_eq!(meetings[0].title, expected);
    }
}

#[cfg(windows)]
#[test]
fn scan_keeps_meeting_while_manifest_is_open_for_writing() {
    scan_with_writer("manifest.json");
}

#[cfg(windows)]
#[test]
fn scan_keeps_meeting_while_summary_is_open_for_writing() {
    scan_with_writer("english-summary.json");
}
