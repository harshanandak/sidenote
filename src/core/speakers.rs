use regex::Regex;
use serde_json::Value;
use std::{collections::BTreeMap, io, num::NonZeroU32, path::Path, sync::LazyLock};

static SAVED_STAMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{2,}:[0-5][0-9]:[0-5][0-9](?:\.[0-9]{3})?$").unwrap());

pub(super) fn manifest(folder: &Path) -> io::Result<Value> {
    Ok(serde_json::from_slice(&super::file_reads::read(
        &folder.join("manifest.json"),
        1024 * 1024,
    )?)?)
}

#[derive(Default)]
pub(super) struct SpeakerNames(Option<BTreeMap<String, String>>);

impl SpeakerNames {
    pub fn from_manifest(manifest: &Value, rolling: bool) -> Self {
        let rows = manifest["speakers"].as_array().map(Vec::as_slice);
        if rolling {
            let recording = matches!(
                manifest["status"].as_str(),
                Some("recording" | "transcribing")
            );
            Self::table(rows, recording, false)
        } else {
            Self::from_rows(rows, manifest["status"] == "complete")
        }
    }

    /// The names in a saved meeting's table, which count only once it is complete.
    pub fn from_rows(rows: Option<&[Value]>, complete: bool) -> Self {
        Self::table(rows, complete, complete)
    }

    /// `numbered` also accepts the speakers voice separation found. They only fill IDs
    /// that no real name covers, wherever their rows stand in the table.
    fn table(rows: Option<&[Value]>, matching_phase: bool, numbered: bool) -> Self {
        Self(rows.map(|rows| {
            let mut names = BTreeMap::new();
            for row in rows.iter().filter(|_| matching_phase) {
                if let (Some(id), Some(name), Some("call_app" | "calendar" | "user")) = (
                    row["id"].as_str(),
                    row["name"].as_str(),
                    row["from"].as_str(),
                ) && hex_id(id)
                    && let Some(name) = clean_name(name)
                {
                    names.entry(id.to_owned()).or_insert(name);
                }
            }
            for row in rows.iter().filter(|_| numbered) {
                if row["from"] == "diarization"
                    && let Some(id) = row["id"].as_str()
                    && let Some(name) = numbered_name(id)
                    && row["name"].as_str() == Some(name.as_str())
                {
                    names.entry(id.to_owned()).or_insert(name);
                }
            }
            names
        }))
    }

    /// One part's names inside a meeting. Two parts may give the same number to two people,
    /// so a number label names nobody there unless it is the only part.
    pub fn from_part(manifest: &Value, rolling: bool, only: bool) -> Self {
        let mut names = Self::from_manifest(manifest, rolling);
        if let Some(table) = names.0.as_mut().filter(|_| !only) {
            table.retain(|_, name| !is_number_label(name));
        }
        names
    }

    pub fn lookup(&self, id: &str) -> Option<&str> {
        self.0.as_ref()?.get(id).map(String::as_str)
    }

    pub(super) fn same_labels(&self, other: &Self) -> bool {
        let left = self.0.as_ref().filter(|names| !names.is_empty());
        let right = other.0.as_ref().filter(|names| !names.is_empty());
        left == right
    }

    pub fn resolve<'a>(&'a self, speaker: &'a str) -> Option<&'a str> {
        let speaker = speaker.trim();
        self.lookup(speaker).or_else(|| {
            // Before Hex's table, Sidenote also accepted literal names in this field.
            (self.0.is_none() && !speaker.is_empty() && !draws_nothing(speaker) && !hex_id(speaker))
                .then_some(speaker)
        })
    }
}

pub(super) fn hex_id(speaker: &str) -> bool {
    speaker
        .strip_prefix('s')
        .and_then(|digits| digits.parse::<NonZeroU32>().ok())
        .is_some_and(|id| format!("s{id}") == speaker)
}

/// Most speakers voice separation numbers in one meeting.
const MAX_NUMBERED: u32 = 12;

/// The only name a voice-separation row may give `id`: `s3` is "Speaker 3".
fn numbered_name(id: &str) -> Option<String> {
    let number: u32 = id.strip_prefix('s').filter(|_| hex_id(id))?.parse().ok()?;
    (number <= MAX_NUMBERED).then(|| format!("Speaker {number}"))
}

/// Whether `name` is only a number given to a voice, such as "Speaker 1" or `Speaker_1`.
/// It means nothing outside its own meeting, so it is never a person.
pub(super) fn is_number_label(name: &str) -> bool {
    let mut words = name
        .split(|c: char| c.is_whitespace() || c == '_')
        .filter(|word| !word.is_empty());
    matches!(
        (words.next(), words.next(), words.next()),
        (Some(label), Some(number), None)
            if label.eq_ignore_ascii_case("speaker") && number.chars().all(char::is_numeric)
    )
}

pub(super) fn clean_name(raw: &str) -> Option<String> {
    let visible: String = raw
        .chars()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some(' ')
            } else if c.is_control()
                || matches!(c, '*' | '\x60' | '[' | ']' | '<' | '>' | '\\'
            | '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
            {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    let spaced = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = spaced.chars().take(64).collect();
    let name = name.trim_end();
    (!name.is_empty()
        && !draws_nothing(name)
        && !["You", "Them", "Speaker", "Notes"]
            .iter()
            .any(|label| name.eq_ignore_ascii_case(label)))
    .then(|| name.to_owned())
}

/// Whether `text` draws nothing on the line: only spaces, control
/// characters, invisible formatting characters, the joiners emoji sequences
/// need, and variation selectors. A name like that is no name, and a
/// heading showing it would render as bare `**` (Hex #3699).
fn draws_nothing(text: &str) -> bool {
    text.chars().all(|character| {
        character.is_whitespace()
            || character.is_control()
            || matches!(
                character,
                '\u{061C}'
                    | '\u{200B}'
                    | '\u{200C}'
                    | '\u{200D}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FE00}'..='\u{FE0F}'
                    | '\u{FEFF}'
                    | '\u{E0000}'..='\u{E007F}'
            )
    })
}

impl SpeakerNames {
    pub fn render_saved(&self, raw: String) -> String {
        render_saved(raw, |_, id| self.lookup(id))
    }
}

const ESCAPED_LABEL: &str = "~sn1~";

pub(super) fn needs_escape(name: &str) -> bool {
    name.contains('_') || name.trim_start().starts_with(ESCAPED_LABEL)
}

/// Only marked tokens use escapes. Older transcripts put literal backslashes
/// immediately before the underscore that represents a space.
pub(super) fn timed_label(name: &str) -> String {
    let escaped = needs_escape(name);
    let mut label = String::with_capacity(name.len());
    for word in name.split_whitespace() {
        if !label.is_empty() {
            label.push('_');
        } else if escaped {
            label.push_str(ESCAPED_LABEL);
        }
        for c in word.chars() {
            if escaped && matches!(c, '_' | '\\') {
                label.push('\\');
            }
            label.push(c);
        }
    }
    label
}

pub(super) fn read_timed_label(label: &str) -> String {
    let Some(label) = label
        .strip_prefix(ESCAPED_LABEL)
        .filter(|body| body.starts_with(ESCAPED_LABEL) || body.contains(r"\_"))
    else {
        return label.replace('_', " ");
    };
    let mut name = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        name.push(match c {
            '\\' => chars.next_if(|c| matches!(c, '_' | '\\')).unwrap_or('\\'),
            '_' => ' ',
            _ => c,
        });
    }
    name
}

pub(super) fn render_saved<'a>(
    raw: String,
    lookup: impl Fn(&str, &str) -> Option<&'a str>,
) -> String {
    if !raw.contains("] s") {
        return raw;
    }
    let mut rendered = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some((time, rest)) = trimmed
            .strip_prefix('[')
            .and_then(|line| line.split_once("] "))
            && SAVED_STAMP.is_match(time)
            && let Some((id, suffix)) = rest.find([' ', ':']).map(|end| rest.split_at(end))
            && hex_id(id)
            && (suffix.starts_with(" (") || suffix.starts_with(':'))
        {
            let name = lookup(time, id).unwrap_or("Them");
            let label = timed_label(name);
            let indent = &line[..line.len() - trimmed.len()];
            rendered.push_str(&format!("{indent}[{time}] {label}{suffix}"));
        } else {
            rendered.push_str(line);
        }
    }
    rendered
}

/// The saved transcript as the user reads it: recorded names, then the ones they gave.
pub(super) fn resolve_saved_transcript(folder: &Path, raw: String) -> String {
    let rec = super::speaker_labels::recorded(folder, raw.clone());
    super::speaker_labels::Labels::load(folder).render_with_raw(&raw, rec)
}

pub(super) fn resolve_recorded(folder: &Path, raw: String) -> String {
    resolve_part(folder, raw, true)
}

/// One part's saved text with its recorded names; `only` as in [`SpeakerNames::from_part`].
pub(super) fn resolve_part(folder: &Path, raw: String, only: bool) -> String {
    if !raw.contains("] s") {
        return raw;
    }
    SpeakerNames::from_part(&manifest(folder).unwrap_or_default(), false, only).render_saved(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn first_valid_speaker_row_wins() {
        let names = SpeakerNames::from_manifest(
            &json!({"status":"complete","speakers":[
                {"id":"s1","name":"Wrong origin","from":"other"},
                {"id":"s1","name":"You","from":"call_app"},
                {"id":"s1","name":"[Mira]  Fennick","from":"call_app"},
                {"id":"s1","name":"Later duplicate","from":"user"},
                {"id":"s01","name":"Invalid ID","from":"user"}
            ]}),
            false,
        );
        assert_eq!(names.lookup("s1"), Some("Mira Fennick"));
        assert_eq!(names.lookup("s01"), None);
    }

    fn numbered(id: &str, name: &str) -> Value {
        json!({"id": id, "name": name, "from": "diarization"})
    }

    fn table(status: &str, rows: &[Value]) -> Value {
        json!({"status": status, "speakers": rows})
    }

    #[test]
    fn numbered_speakers_need_a_canonical_id_and_its_own_number() {
        let all: Vec<_> = (0..=13)
            .map(|n| numbered(&format!("s{n}"), &format!("Speaker {n}")))
            .collect();
        let names = SpeakerNames::from_manifest(&table("complete", &all), false);
        for n in 1..=12 {
            assert_eq!(
                names.lookup(&format!("s{n}")),
                Some(format!("Speaker {n}").as_str())
            );
        }
        assert_eq!(names.lookup("s0"), None);
        assert_eq!(names.lookup("s13"), None);

        for (id, name) in [
            ("s1", "Speaker 2"),
            ("s1", "speaker 1"),
            ("s1", "Speaker  1"),
            ("s1", " Speaker 1"),
            ("s1", "Speaker 01"),
            ("s1", "Mira"),
            ("s01", "Speaker 1"),
            ("s01", "Speaker 01"),
            ("s+1", "Speaker 1"),
            ("S1", "Speaker 1"),
            ("1", "Speaker 1"),
        ] {
            let names =
                SpeakerNames::from_manifest(&table("complete", &[numbered(id, name)]), false);
            assert_eq!(names.lookup(id), None, "{id} {name}");
            assert_eq!(
                names.render_saved("[00:00:01] s1 (English): Hello".into()),
                "[00:00:01] Them (English): Hello",
                "{id} {name}"
            );
        }
    }

    #[test]
    fn a_repeated_numbered_speaker_reads_once_and_never_replaces_a_name() {
        let good = numbered("s1", "Speaker 1");
        let wrong = numbered("s1", "Speaker 2");
        for rows in [
            [good.clone(), good.clone()],
            [good.clone(), wrong.clone()],
            [wrong, good.clone()],
        ] {
            let names = SpeakerNames::from_manifest(&table("complete", &rows), false);
            assert_eq!(names.lookup("s1"), Some("Speaker 1"));
        }
        for from in ["call_app", "calendar", "user"] {
            let named = json!({"id": "s1", "name": "Mira", "from": from});
            for rows in [[good.clone(), named.clone()], [named, good.clone()]] {
                let names = SpeakerNames::from_manifest(&table("complete", &rows), false);
                assert_eq!(names.lookup("s1"), Some("Mira"), "{from}");
            }
        }
    }

    #[test]
    fn number_labels_are_told_apart_from_names() {
        for label in [
            "Speaker 1",
            "Speaker_1",
            "speaker 12",
            "SPEAKER_07",
            "  Speaker   3 ",
            "Speaker__4",
            "Speaker _ 5_",
            "Speaker 4096",
        ] {
            assert!(is_number_label(label), "{label:?}");
        }
        for name in [
            "",
            "Speaker",
            "Speaker_",
            "1",
            "Speaker Johnson",
            "Speaker_Johnson",
            "Sam Speaker",
            "Sam Speaker 1",
            "Speaker 1 Johnson",
            "Speaker 1a",
            "Speaker A",
            "Mira Fennick",
        ] {
            assert!(!is_number_label(name), "{name:?}");
        }
    }

    #[test]
    fn numbered_speakers_wait_for_a_complete_meeting() {
        let rows = [
            numbered("s1", "Speaker 1"),
            json!({"id": "s2", "name": "Mira", "from": "call_app"}),
        ];
        for status in ["recording", "transcribing", "failed", "interrupted"] {
            for rolling in [true, false] {
                let names = SpeakerNames::from_manifest(&table(status, &rows), rolling);
                assert_eq!(names.lookup("s1"), None, "{status} {rolling}");
                let live = rolling && matches!(status, "recording" | "transcribing");
                assert_eq!(
                    names.lookup("s2"),
                    live.then_some("Mira"),
                    "{status} {rolling}"
                );
            }
        }
        let complete = table("complete", &rows);
        let rolling = SpeakerNames::from_manifest(&complete, true);
        assert_eq!(rolling.lookup("s1"), None);
        let saved = SpeakerNames::from_manifest(&complete, false);
        assert_eq!(saved.lookup("s1"), Some("Speaker 1"));
        let incomplete = SpeakerNames::from_rows(Some(&rows), false);
        assert_eq!(incomplete.lookup("s1"), None);
    }

    #[test]
    fn a_missing_table_leaves_ids_as_them_and_old_transcripts_unchanged() {
        let missing = SpeakerNames::from_manifest(&json!({"status": "complete"}), false);
        assert_eq!(
            missing.render_saved("[00:00:01] s1 (English): Hello".into()),
            "[00:00:01] Them (English): Hello"
        );
        let present = table("complete", &[numbered("s1", "Speaker 1")]);
        let present = SpeakerNames::from_manifest(&present, false);
        let old = "[00:00:01] You (English): Hi\n[00:00:02] Them (English): Hello\n[00:00:03] Mira_Fennick (English): Bye\n";
        for names in [missing, present] {
            assert_eq!(names.render_saved(old.into()), old);
        }
    }

    #[test]
    fn numbered_speakers_are_not_evidence_of_a_person() {
        use crate::core::recognition::{
            ParticipantSignalSource, SignalContext, sources::HexManifestSignalSource,
        };
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("100-1");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
        let mut row = numbered("s1", "Speaker 1");
        row["email"] = "mira@example.com".into();
        let manifest = table("complete", &[row]).to_string();
        std::fs::write(folder.join("manifest.json"), manifest).unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:01.000] s1 (English): Hello\n",
        )
        .unwrap();
        let meeting = crate::core::Meeting::load(&folder).unwrap();
        assert_eq!(meeting.lines[0].who, "Speaker 1");
        let graph = crate::core::graph::GraphSnapshot::default();
        let orgs = crate::core::orgs::OrgsSnapshot::default();
        let (affiliations, domains) = (Default::default(), BTreeMap::new());
        let context = SignalContext {
            graph: &graph,
            affiliations: &affiliations,
            org_domains: &domains,
            orgs: &orgs,
        };
        let signals = HexManifestSignalSource.extract(&meeting, &context);
        assert!(signals.is_empty(), "{signals:?}");
    }

    #[test]
    fn a_speaker_name_that_draws_nothing_is_no_name() {
        for shown in ["\u{200D}", "\u{200C}", "\u{FE0F}", "\u{200D}\u{FE0F}"] {
            assert_eq!(clean_name(shown), None, "{shown:?}");
            assert!(draws_nothing(shown), "{shown:?}");
        }
        let names = SpeakerNames::from_manifest(
            &json!({"status":"complete","speakers":[
                {"id":"s1","name":"\u{200D}\u{FE0F}","from":"call_app"}
            ]}),
            false,
        );
        assert_eq!(names.lookup("s1"), None);
        assert_eq!(
            names.render_saved("[00:49:00] s1: That's not a thing anymore.\n".into()),
            "[00:49:00] Them: That's not a thing anymore.\n"
        );
        assert_eq!(clean_name("Mira"), Some("Mira".into()));
    }

    #[test]
    fn timed_labels_distinguish_legacy_spaces_from_literal_underscores() {
        assert_eq!(read_timed_label("Mira_Fennick"), "Mira Fennick");
        assert_eq!(read_timed_label(r"Team\_Red"), r"Team\ Red");
        assert_eq!(read_timed_label(r"Team\\_Red"), r"Team\\ Red");
        assert_eq!(read_timed_label("~sn1~Jo_Smith"), "~sn1~Jo Smith");
        assert_ne!(timed_label("Team_Red"), r"Team\_Red");
        for name in [
            "jo_smith",
            "Jo__Smith Jr_",
            r"Team\_Red",
            r"Team\ Red",
            "李_梅 Chen",
            "~sn1~Jo",
        ] {
            assert_eq!(read_timed_label(&timed_label(name)), name);
        }
    }

    #[test]
    fn rolling_and_saved_labels_agree_on_literal_underscores() {
        for status in ["recording", "transcribing", "complete"] {
            let names = SpeakerNames::from_manifest(
                &json!({"status":status,"speakers":[{"id":"s1","name":"jo_smith","from":"user"}]}),
                status != "complete",
            );
            assert_eq!(names.resolve("s1"), Some("jo_smith"));
            let text = names.render_saved("[00:00:01] s1 (English): Hello".into());
            assert_eq!(crate::core::parse_transcript(&text)[0].who, "jo_smith");
        }
    }

    #[test]
    fn saved_speaker_labels_keep_indentation() {
        let names = SpeakerNames::from_manifest(
            &json!({"status":"complete","speakers":[{"id":"s1","name":"Alice","from":"call_app"}]}),
            false,
        );
        assert_eq!(
            names.render_saved("  [00:00:01] s1 (English): Hello\n".into()),
            "  [00:00:01] Alice (English): Hello\n"
        );
        assert_eq!(
            names.render_saved("  [00:00:01] s1: Hello (again)\n[00:00:02] s2: Bye".into()),
            "  [00:00:01] Alice: Hello (again)\n[00:00:02] Them: Bye"
        );
        assert_eq!(
            names.render_saved("  [example] s1: retry\n[00:00:01.234] s1: Hello".into()),
            "  [example] s1: retry\n[00:00:01.234] Alice: Hello"
        );
    }

    #[test]
    fn saved_lines_resolve_known_and_unknown_speaker_ids_without_changing_baseline() {
        use crate::core::{
            meeting_router::{english_fallback, jobs},
            meetings::parse_transcript,
            notes::render_joined_transcript,
        };

        let source = r#"{"source":"system","start_ms":0,"end_ms":800,"text":"First","speaker":"s1"}
{"source":"system","start_ms":800,"end_ms":1000,"text":"Second","speaker":"s2"}"#;
        let baseline = jobs::read_baseline(source.as_bytes()).unwrap();
        let routed = english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
        let names = SpeakerNames::from_manifest(
            &json!({"status":"complete","speakers":[
                {"id":"s1","name":"Mira Fennick","from":"call_app"}
            ]}),
            false,
        );
        let raw = render_joined_transcript(source);
        let unnamed = SpeakerNames::default().render_saved(raw.clone());
        assert_eq!(parse_transcript(&unnamed)[0].who, "Them");
        let lines = parse_transcript(&names.render_saved(raw));
        assert_eq!(
            [lines[0].who.as_str(), lines[1].who.as_str()],
            ["Mira Fennick", "Them"]
        );
        assert_eq!(routed.baseline[0].speaker.as_deref(), Some("s1"));
    }
}
