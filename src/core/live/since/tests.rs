use super::*;
use crate::core::meeting_router::inputs::AFTER_FILE_READ;
use sidenote_recorder::folder::{MeetingFolder, TranscriptEntry};
use std::{fs, io::Write as _};

const WIDE: Limit = Limit {
    lines: 1000,
    bytes: 1 << 20,
};
const HEADER: &str = r#"{"covered_ms":{"system":1,"microphone":null}}"#;

fn row(second: u64, text: &str) -> String {
    let at = second * 1000;
    format!("{{\"source\":\"system\",\"start_ms\":{at},\"text\":\"{text}\"}}\n")
}

fn append(folder: &Path, text: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join(ROLLING_FILE))
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

/// Hex writes the whole file beside the old one and renames it.
fn replace(folder: &Path, contents: impl AsRef<[u8]>) {
    fs::create_dir_all(folder).unwrap();
    let temporary = folder.join("rolling.tmp");
    fs::write(&temporary, contents).unwrap();
    fs::rename(temporary, folder.join(ROLLING_FILE)).unwrap();
}

fn part(folder: &Path, offset_ms: u64) -> Part {
    Part {
        folder: folder.into(),
        offset_ms,
    }
}

fn read(folder: &Path, cursor: Option<&str>) -> Since {
    read_since(&[part(folder, 0)], cursor, WIDE, None).unwrap()
}

fn texts(since: &Since) -> Vec<&str> {
    since.lines.iter().map(|line| line.text.as_str()).collect()
}

fn bad(cursor: &str, folder: &Path) {
    let error = read_since(&[part(folder, 0)], Some(cursor), WIDE, None).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), BAD_CURSOR);
}

#[test]
fn a_late_line_spoken_earlier_is_delivered_once() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(&folder, &row(20, "remote"));
    let first = read(&folder, None);
    assert_eq!(texts(&first), ["remote"]);
    append(&folder, &row(5, "earlier"));
    let late = read(&folder, Some(&first.next));
    assert_eq!((texts(&late), late.reset), (vec!["earlier"], false));
    let none = read(&folder, Some(&late.next));
    assert!(none.lines.is_empty() && !none.truncated && !none.reset);
    assert_eq!(none.next, late.next);
}

#[test]
fn a_line_added_during_a_read_is_delivered_whole_and_once() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(&folder, &row(1, "first"));
    let first = read(&folder, None);
    AFTER_FILE_READ.set(Some(|path| {
        let rows = row(2, "second") + &row(3, "third")[..10];
        append(path.parent().unwrap(), &rows);
    }));
    let during = read(&folder, Some(&first.next));
    assert!(AFTER_FILE_READ.take().is_none());
    assert_eq!((texts(&during), during.reset), (vec!["second"], false));
    append(&folder, &row(3, "third")[10..]);
    let after = read(&folder, Some(&during.next));
    assert_eq!((texts(&after), after.reset), (vec!["third"], false));
}

#[test]
fn the_recorder_adds_a_line_while_a_reader_holds_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let track = serde_json::json!({"file": "synthetic.wav", "samples": 0, "dropped_packets": 0});
    let manifest = serde_json::json!({
        "schema_version": 1, "id": "100-1", "title": "Synthetic", "status": "recording",
        "created_at_ms": 100, "system": track, "microphone": track,
    });
    let manifest = serde_json::from_value(manifest).unwrap();
    let recorder = MeetingFolder::create(temp.path(), &manifest).unwrap();
    let say = |text: &str| {
        recorder.append_live(&TranscriptEntry {
            source: sidenote_recorder::Source::System,
            start_ms: 1000,
            end_ms: 2000,
            text: text.into(),
        })
    };
    say("first").unwrap();
    let held = Snapshot::open_file_live(&recorder.path().join(ROLLING_FILE)).unwrap();
    let first = read(recorder.path(), None);
    say("second").unwrap();
    let second = read(recorder.path(), Some(&first.next));
    drop(held);
    assert_eq!(texts(&first), ["first"]);
    assert_eq!((texts(&second), second.reset), (vec!["second"], false));
}

#[test]
fn small_steps_match_one_read() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    let mut cursor: Option<String> = None;
    let mut stepped = Vec::new();
    for n in 0..150_u64 {
        append(&folder, &row(n * 37 % 90, &format!("line {n}")));
        if n % 7 == 0 {
            append(&folder, "\nnot json\n");
        }
        if n % 3 == 0 {
            let since = read(&folder, cursor.as_deref());
            assert!(!since.reset);
            stepped.extend(since.lines);
            cursor = Some(since.next);
        }
    }
    stepped.extend(read(&folder, cursor.as_deref()).lines);
    assert_eq!(stepped, read(&folder, None).lines);
    assert_eq!(stepped.len(), 150);
}

#[test]
fn cut_answers_continue_without_loss() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    for n in 0..100 {
        append(&folder, &row(n, &format!("line {n}")));
    }
    let parts = [part(&folder, 0)];
    let whole = read(&folder, None);
    for limit in [Limit { lines: 7, ..WIDE }, Limit { bytes: 45, ..WIDE }] {
        let mut cursor: Option<String> = None;
        let mut lines = Vec::new();
        loop {
            let since = read_since(&parts, cursor.as_deref(), limit, None).unwrap();
            assert!(!since.reset && !since.lines.is_empty());
            lines.extend(since.lines);
            cursor = Some(since.next);
            if !since.truncated {
                break;
            }
        }
        assert_eq!(lines, whole.lines);
    }
}

#[test]
fn a_line_over_the_limit_is_shortened_and_passed() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(&folder, &row(1, &"\u{e9}".repeat(500)));
    append(&folder, &row(2, "after"));
    let parts = [part(&folder, 0)];
    let limit = Limit { bytes: 100, ..WIDE };
    let first = read_since(&parts, None, limit, None).unwrap();
    assert_eq!((first.lines.len(), first.truncated), (1, true));
    assert!(first.lines[0].text.ends_with('…'));
    assert!(json_len(&first.lines[0].text) <= limit.bytes);
    let rest = read_since(&parts, Some(&first.next), limit, None).unwrap();
    assert_eq!((texts(&rest), rest.truncated), (vec!["after"], false));
}

#[test]
fn a_half_written_line_waits_for_its_newline() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(&folder, &row(1, "first"));
    append(&folder, row(2, "second").trim_end());
    let first = read(&folder, None);
    assert_eq!(texts(&first), ["first"]);
    append(&folder, "\n");
    let second = read(&folder, Some(&first.next));
    assert_eq!((texts(&second), second.reset), (vec!["second"], false));
}

#[test]
fn a_changed_header_is_not_a_reset() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    replace(&folder, format!("{HEADER}\n{}", row(1, "first")));
    let first = read(&folder, None);
    assert_eq!(texts(&first), ["first"]);
    for header in [
        r#"{"covered_ms":{"system":123456,"microphone":99}}"#,
        r#"{"covered_ms":123456}"#,
    ] {
        replace(&folder, format!("{header}\n{}", row(1, "first")));
        let same = read(&folder, Some(&first.next));
        assert!(same.lines.is_empty() && !same.reset);
    }
    let rows = row(1, "first") + &row(2, "second");
    replace(&folder, format!("{HEADER}\n{rows}"));
    let second = read(&folder, Some(&first.next));
    assert_eq!((texts(&second), second.reset), (vec!["second"], false));
}

#[test]
fn hex_can_put_a_line_between_delivered_ones() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    let parts = [part(&folder, 0)];
    let mut rows: Vec<_> = (0..60)
        .map(|n| row(n * 10, &format!("remote {n}")))
        .collect();
    let write = |rows: &[String]| replace(&folder, format!("{HEADER}\n{}", rows.concat()));
    write(&rows);
    let first = read(&folder, None);
    rows.insert(50, row(495, "you"));
    rows.insert(56, row(545, "you again"));
    write(&rows);
    let one = Limit { lines: 1, ..WIDE };
    let cut = read_since(&parts, Some(&first.next), one, None).unwrap();
    assert_eq!(texts(&cut), ["you"]);
    assert!(cut.truncated && !cut.reset);
    rows.push(row(600, "last"));
    write(&rows);
    let rest = read(&folder, Some(&cut.next));
    assert_eq!(texts(&rest), ["you again", "last"]);
    assert!(!rest.reset);
    assert!(read(&folder, Some(&rest.next)).lines.is_empty());

    rows.insert(2, row(15, "far back"));
    write(&rows);
    let reset = read(&folder, Some(&rest.next));
    assert_eq!((reset.lines.len(), reset.reset), (rows.len(), true));
}

#[test]
fn a_repeated_line_is_new_each_time() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(&folder, &row(1, "yes"));
    let first = read(&folder, None);
    append(&folder, &row(1, "yes"));
    let second = read(&folder, Some(&first.next));
    assert_eq!((texts(&second), second.reset), (vec!["yes"], false));
}

#[test]
fn replaced_truncated_rewritten_or_missing_files_reset() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    let rows = |text: &str| {
        (0..40)
            .map(|n| row(n, &format!("{text} {n}")))
            .collect::<String>()
    };
    replace(&folder, rows("old"));
    let cursor = read(&folder, None).next;
    let last_changed = rows("old").replacen("old 39", "new 39", 1);
    let first_changed = rows("old").replacen("old 0", "new 0", 1);
    for contents in [rows("new"), row(0, "old 0"), last_changed, first_changed] {
        replace(&folder, &contents);
        let since = read(&folder, Some(&cursor));
        assert!(since.reset);
        assert_eq!(since.lines, read(&folder, None).lines);
    }
    fs::remove_file(folder.join(ROLLING_FILE)).unwrap();
    let gone = read(&folder, Some(&cursor));
    assert!(gone.reset && gone.lines.is_empty());
    append(&folder, &row(1, "again"));
    let again = read(&folder, Some(&gone.next));
    assert_eq!((texts(&again), again.reset), (vec!["again"], false));
}

#[test]
fn a_cursor_from_another_meeting_resets_even_before_the_first_word() {
    let temp = tempfile::tempdir().unwrap();
    let (one, two) = (temp.path().join("100-1"), temp.path().join("200-2"));
    fs::create_dir_all(&one).unwrap();
    append(&two, &row(1, "first"));
    let waiting = read(&one, None);
    assert!(waiting.lines.is_empty() && !waiting.reset && !waiting.truncated);
    let other = read(&two, Some(&waiting.next));
    assert_eq!((texts(&other), other.reset), (vec!["first"], true));
    append(&one, &row(1, "first"));
    let started = read(&one, Some(&waiting.next));
    assert_eq!((texts(&started), started.reset), (vec!["first"], false));
}

#[test]
fn broken_cursors_give_a_clear_error() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(&folder, &(row(1, "first") + &row(2, "second")));
    let cursor = read(&folder, None).next;
    let long = "A".repeat(100_000);
    for text in ["", " ", "nope", "é", "2026|x:y", &long] {
        bad(text, &folder);
    }
    for end in 0..cursor.len() {
        bad(&cursor[..end], &folder);
    }
    for at in 0..cursor.len() {
        let mut changed = cursor.clone().into_bytes();
        changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
        bad(&String::from_utf8(changed).unwrap(), &folder);
    }
    for offset in [1, 9_999, u32::MAX as usize] {
        let forged = Position {
            tag: tag(&folder_key(&folder)),
            offset,
            digest: [0; 12],
            recent: vec![[0; 6]; RECENT],
        };
        assert!(read(&folder, Some(&forged.encode())).reset);
    }
}

#[test]
fn a_cursor_is_short_and_holds_no_text_name_or_path() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    for n in 0..200 {
        append(&folder, &row(n, &format!("Synthetic {n}")));
    }
    let cursor = read(&folder, None).next;
    assert!(cursor.len() <= 228);
    let bytes = URL_SAFE_NO_PAD.decode(&cursor).unwrap();
    let plain = String::from_utf8_lossy(&bytes);
    assert!(!plain.contains("Synthetic") && !plain.contains("100-1"));
}

#[test]
fn last_seconds_picks_the_start_and_never_skips_after_it() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    for (second, text) in [(10, "a"), (100, "b"), (50, "late"), (130, "c")] {
        append(&folder, &row(second, text));
    }
    let parts = [part(&folder, 0)];
    let recent = read_since(&parts, None, WIDE, Some(30)).unwrap();
    assert_eq!(texts(&recent), ["b", "late", "c"]);
    assert!(!recent.reset);
    append(&folder, &(row(1, "very late") + &row(500, "d")));
    let next = read_since(&parts, Some(&recent.next), WIDE, Some(1)).unwrap();
    assert_eq!(texts(&next), ["very late", "d"]);
    assert!(!next.reset);
}

#[test]
fn parts_follow_each_other_without_a_gap() {
    let temp = tempfile::tempdir().unwrap();
    let (one, two) = (temp.path().join("100-1"), temp.path().join("200-2"));
    append(&one, &row(1, "one"));
    let first = read(&one, None);
    append(&one, &row(2, "before the pause"));
    fs::create_dir_all(&two).unwrap();
    let parts = [part(&one, 0), part(&two, 60_000)];
    let tail = read_since(&parts, Some(&first.next), WIDE, None).unwrap();
    assert_eq!(texts(&tail), ["before the pause"]);
    assert!(tail.truncated && !tail.reset);
    let resuming = read_since(&parts, Some(&tail.next), WIDE, None).unwrap();
    assert!(resuming.lines.is_empty() && !resuming.truncated && !resuming.reset);
    append(&two, &row(3, "after the pause"));
    for cursor in [&tail.next, &resuming.next] {
        let resumed = read_since(&parts, Some(cursor), WIDE, None).unwrap();
        assert_eq!(texts(&resumed), ["after the pause"]);
        assert!(!resumed.truncated && !resumed.reset);
        assert_eq!(resumed.lines[0].seconds, 63);
    }
    let newest = read_since(&parts, None, WIDE, Some(600)).unwrap();
    assert_eq!(texts(&newest), ["after the pause"]);
}

#[test]
fn a_file_over_the_limit_is_a_clear_error() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    fs::create_dir_all(&folder).unwrap();
    let file = fs::File::create(folder.join(ROLLING_FILE)).unwrap();
    file.set_len(ROLLING_MAX_BYTES + 1).unwrap();
    drop(file);
    let error = read_since(&[part(&folder, 0)], None, WIDE, None).unwrap_err();
    assert_eq!(error.to_string(), TOO_LARGE);
}

#[test]
fn a_new_speaker_name_does_not_repeat_lines() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    append(
        &folder,
        "{\"source\":\"system\",\"speaker\":\"s2\",\"text\":\"Hello\"}\n",
    );
    let name = |name: &str| {
        let manifest = serde_json::json!({
            "status": "recording", "speakers": [{"id": "s2", "name": name, "from": "call_app"}],
        });
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    };
    name("Alice");
    let first = read(&folder, None);
    assert_eq!(first.lines[0].speaker.as_deref(), Some("Alice"));
    name("Bobby");
    let renamed = read(&folder, Some(&first.next));
    assert!(renamed.lines.is_empty() && !renamed.reset);
}
