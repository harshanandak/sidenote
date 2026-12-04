use crate::core::{
    file_reads,
    meeting_router::{self as router, Transcript, fallback::RoutingFallback, inputs::Snapshot},
    speakers::{SpeakerNames, resolve_saved_transcript},
    store_io,
};
use serde::Deserialize;
use std::{collections::BTreeMap, io, path::Path};

#[derive(Deserialize)]
struct Row {
    start_ms: f64,
    text: String,
    #[serde(default)]
    source: String,
    speaker: Option<String>,
}

pub(crate) fn valid_external_row(line: &str) -> bool {
    line.trim_start().starts_with('{')
        && serde_json::from_str::<Row>(line)
            .is_ok_and(|row| row.start_ms.is_finite() && row.start_ms >= 0.0)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    Compatibility,
    HexBaseline,
    ReleasedRevision,
}
#[derive(Debug)]
pub(super) struct Selection {
    pub revision: String,
    pub transcript: Option<crate::core::meeting_router::Transcript>,
    pub reasons: Vec<crate::core::meeting_router::fallback::RoutingFallback>,
    /// How the passes went for this transcript. None when it is not known (an older joined reading).
    pub language: Option<super::Language>,
    pub(super) rendered: String,
    /// The start of each rendered line, up to the language, so English can replace the text.
    heads: Vec<String>,
}
impl Selection {
    pub fn segment_key(&self, ordinal: usize) -> String {
        format!("{}:{ordinal}", self.revision)
    }
    pub fn source(&self) -> Source {
        match &self.transcript {
            None => Source::Compatibility,
            Some(transcript) if transcript.input_checksum == "compatibility" => Source::HexBaseline,
            Some(_) => Source::ReleasedRevision,
        }
    }
    pub fn render(&self) -> String {
        self.rendered.clone()
    }
    /// One line per segment; translated segments carry the English text instead of the original.
    pub fn render_english(&self, english: &BTreeMap<usize, String>) -> String {
        let lines = self.rendered.lines().zip(&self.heads);
        let line = |(i, (line, head)): (usize, (&str, &String))| match english.get(&i) {
            Some(text) => format!("{head}, translated): {}\n", words(text)),
            None => format!("{line}\n"),
        };
        lines.enumerate().map(line).collect()
    }
}
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
pub(super) fn render(raw: &str) -> String {
    render_with_names(raw, &SpeakerNames::default())
}

pub(super) fn render_with_names(raw: &str, names: &SpeakerNames) -> String {
    let mut rows: Vec<Row> = raw
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|r: &Row| r.start_ms.is_finite() && r.start_ms >= 0.0 && !r.text.trim().is_empty())
        .collect();
    rows.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
    let mut out = String::new();
    for row in rows {
        let ms = row.start_ms.min(u64::MAX as f64) as u64;
        let speaker = row
            .speaker
            .as_deref()
            .and_then(|speaker| names.resolve(speaker))
            .unwrap_or(if row.source == "microphone" {
                "You"
            } else {
                "Them"
            });
        // The existing transcript reader uses a single token for a speaker label.
        let speaker = speaker.split_whitespace().collect::<Vec<_>>().join("_");
        let text = row.text.split_whitespace().collect::<Vec<_>>().join(" ");
        out.push_str(&format!(
            "[{:02}:{:02}:{:02}.{:03}] {speaker} (English): {text}\n",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        ));
    }
    out
}

pub(super) fn read(folder: &Path) -> io::Result<String> {
    Ok(render_with_names(
        &String::from_utf8_lossy(&captured(folder)?),
        &SpeakerNames::read(folder),
    ))
}
pub(crate) fn capture_transcript_override(folder: &Path, cap: u64) -> io::Result<Option<Vec<u8>>> {
    let original = folder.join("hex-original/transcript.ndjson");
    match Snapshot::read_file(&original, cap) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
pub(super) fn captured(folder: &Path) -> io::Result<Vec<u8>> {
    if let Some(original) = capture_transcript_override(folder, file_reads::STORE_MAX)? {
        return Ok(original);
    }
    let bytes = match Snapshot::read_file(&folder.join("transcript.ndjson"), file_reads::STORE_MAX)
    {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok(bytes)
}
#[cfg(test)]
pub(super) fn chosen(
    root: &Path,
    id: &str,
    folder: &Path,
    chosen: Option<&str>,
    ended_ms: i64,
    now_ms: i64,
) -> io::Result<Option<Selection>> {
    chosen_sized(root, id, folder, chosen, ended_ms, &|| now_ms, None)
}
/// `duration_ms` is the meeting's length, so a long one starts from English at once.
pub(super) fn chosen_sized(
    root: &Path,
    id: &str,
    folder: &Path,
    chosen: Option<&str>,
    ended_ms: i64,
    now: &dyn Fn() -> i64,
    duration_ms: Option<f64>,
) -> io::Result<Option<Selection>> {
    if crate::core::meeting_parts::read(root, id)?.is_some() {
        return super::joined::chosen(
            root,
            &crate::core::meetings_dir(),
            id,
            folder,
            chosen,
            ended_ms,
            now(),
        )
        .map(|reading| reading.map(joined_selection));
    }
    chosen_part_sized(
        root,
        id,
        || captured(folder),
        chosen,
        ended_ms,
        now,
        duration_ms,
    )
}
pub(super) fn joined_selection((revision, rendered, reasons, language): Reading) -> Selection {
    Selection {
        revision,
        transcript: None,
        reasons,
        language,
        rendered,
        heads: Vec::new(),
    }
}
type Reading = (
    String,
    String,
    Vec<RoutingFallback>,
    Option<super::Language>,
);

pub(super) fn pinned(root: &Path, id: &str, pin: &str) -> Option<Selection> {
    let selection = if crate::core::meeting_parts::read(root, id).ok()?.is_some() {
        joined_selection(super::joined::pinned(root, id, pin).ok()??)
    } else {
        let dir = root.join("local/transcripts").join(id);
        let (revision, data) = router::revision::load(&dir, Some(pin)).ok()??;
        let reasons = router::fallback::read(&data).ok()?;
        routed_selection(|| Ok(Some((revision, data.transcript, reasons)))).ok()??
    };
    (!selection.rendered.trim().is_empty()).then_some(selection)
}

pub(super) fn chosen_part(
    root: &Path,
    id: &str,
    folder: &Path,
    chosen: Option<&str>,
    ended_ms: i64,
    now_ms: i64,
) -> io::Result<Option<Selection>> {
    chosen_part_sized(
        root,
        id,
        || captured(folder),
        chosen,
        ended_ms,
        &|| now_ms,
        None,
    )
}
pub(super) fn chosen_part_sized<B: AsRef<[u8]>>(
    root: &Path,
    id: &str,
    capture: impl FnOnce() -> io::Result<B>,
    chosen: Option<&str>,
    ended_ms: i64,
    now: &dyn Fn() -> i64,
    duration_ms: Option<f64>,
) -> io::Result<Option<Selection>> {
    use router::Chunk;
    // With Labs off, retain the compatibility reader and its existing-file behavior.
    if !router::jobs::notes_enabled(root)? {
        return Ok(None);
    }
    // Healthy pins never need originals; failed pins can request Hex at the deadline.
    let baseline = || -> io::Result<Vec<Chunk>> {
        Ok(String::from_utf8_lossy(capture()?.as_ref())
            .lines()
            .enumerate()
            .filter_map(|(i, line)| {
                let r: Row = serde_json::from_str(line).ok()?;
                let start = r.start_ms / 1000.0;
                let row: serde_json::Value = serde_json::from_str(line).ok()?;
                let end = row["end_ms"]
                    .as_f64()
                    .map(|v| v / 1000.0)
                    .filter(|v| v.is_finite() && *v > start)
                    .unwrap_or(start + 0.1);
                (start.is_finite()
                    && end.is_finite()
                    && start >= 0.0
                    && end > start
                    && !r.text.trim().is_empty())
                .then_some(Chunk {
                    id: format!("english-{i}"),
                    start,
                    end,
                    track: if r.source.is_empty() {
                        "system".into()
                    } else {
                        r.source
                    },
                    speaker: r.speaker,
                    turn: None,
                    audio_start: None,
                    words: router::capture_words(&row, start, end, &r.text),
                    english: r.text,
                })
            })
            .collect())
    };
    routed_selection(|| {
        router::jobs::notes_input_sized(root, id, chosen, baseline, ended_ms, now, duration_ms)
    })
}
type Routed = (String, Transcript, Vec<RoutingFallback>);

fn routed_selection(
    read: impl FnOnce() -> io::Result<Option<Routed>>,
) -> io::Result<Option<Selection>> {
    let names = SpeakerNames::default();
    read()?
        .map(|(id, t, reasons)| {
            let (mut text, mut heads) = (String::new(), Vec::new());
            for s in &t.segments {
                let lang = match s.lang.as_str() {
                    "en" => "English",
                    "hi" => "Hindi",
                    "te" => "Telugu",
                    other => other,
                };
                let speaker = s
                    .sources
                    .first()
                    .and_then(|o| o.chunk.speaker.as_deref())
                    .and_then(|speaker| names.resolve(speaker))
                    .unwrap_or(if s.track == "microphone" {
                        "You"
                    } else {
                        "Them"
                    });
                let ms = (s.start * 1000.0).round() as u64;
                let head = format!(
                    "[{:02}:{:02}:{:02}.{:03}] {} ({lang}",
                    ms / 3_600_000,
                    ms / 60_000 % 60,
                    ms / 1000 % 60,
                    ms % 1000,
                    speaker.split_whitespace().collect::<Vec<_>>().join("_"),
                );
                text.push_str(&format!("{head}): {}\n", words(&s.text_original)));
                heads.push(head);
            }
            let language = super::language::of(
                t.input_checksum == "compatibility",
                t.degraded(),
                &reasons,
                t.segments.iter().map(|s| s.lang.as_str()),
            );
            Ok(Selection {
                revision: id,
                transcript: Some(t),
                reasons,
                language: Some(language),
                rendered: text,
                heads,
            })
        })
        .transpose()
}
pub(super) fn write(folder: &Path) -> io::Result<String> {
    let path = folder.join("english-transcript.md");
    let existing = || -> io::Result<String> {
        String::from_utf8(Snapshot::read_file(&path, file_reads::STORE_MAX)?)
            .map(|raw| resolve_saved_transcript(folder, raw))
            .map_err(|_| store_io::invalid("Invalid text encoding"))
    };
    match existing() {
        Ok(text) => return Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let text = read(folder)?;
    match store_io::publish(&path, text.as_bytes()) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return existing(),
        Err(e) => return Err(e),
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sorts_labels_skips_invalid_and_round_trips() {
        let raw = r#"{"start_ms":2300,"source":"system","text":"Second"}
garbage

{"start_ms":1000,"source":"microphone","text":"First"}
{"start_ms":3000,"speaker":"Guest","text":"Third"}
{"start_ms":0,"text":"   "}
{"start_ms":-3,"text":"bad"}"#;
        let rendered = render(raw);
        let lines = crate::core::parse_transcript(&rendered);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines.iter().map(|l| l.who.as_str()).collect::<Vec<_>>(),
            ["You", "Them", "Guest"]
        );
        assert!(rendered.starts_with("[00:00:01.000]"));
        assert_eq!(lines[1].text, "Second");
    }

    #[test]
    fn hex_speaker_ids_resolve_to_names_or_neutral_labels() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        std::fs::write(
            folder.join("transcript.ndjson"),
            r#"{"start_ms":1000,"source":"system","speaker":"s2","text":"Named fixture"}
{"start_ms":2000,"source":"system","speaker":"s3","text":"Unnamed fixture"}
{"start_ms":3000,"source":"microphone","text":"Local fixture"}"#,
        )
        .unwrap();
        assert_eq!(
            crate::core::parse_transcript(&read(folder).unwrap())[0].who,
            "Them"
        );
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"speakers":[{"id":"s2","name":"Mira Fennick","from":"call_app"}]}"#,
        )
        .unwrap();
        std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
        let rendered = write(folder).unwrap();
        let lines = crate::core::parse_transcript(&rendered);
        assert_eq!(
            lines
                .iter()
                .map(|line| line.who.as_str())
                .collect::<Vec<_>>(),
            ["Mira Fennick", "Them", "You"]
        );
        assert!(!rendered.contains(" s2 ") && !rendered.contains(" s3 "));
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:01.000] s2 (English): Named fixture\n[00:00:02.000] s3 (English): Unnamed fixture\n",
        )
        .unwrap();
        let saved = write(folder).unwrap();
        assert!(saved.contains(" Mira_Fennick (English):"));
        assert!(saved.contains(" Them (English):"));
        let meeting = crate::core::Meeting::load(folder).unwrap();
        assert_eq!(meeting.lines[0].who, "Mira Fennick");
        assert_eq!(meeting.lines[1].who, "Them");
    }

    #[test]
    fn saved_multiword_speaker_displays_with_spaces_at_its_citation() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        std::fs::write(
            folder.join("transcript.ndjson"),
            r#"{"start_ms":1000,"source":"microphone","text":"First line"}
{"start_ms":3200,"speaker":"Mira Fennick","text":"Check the sample."}"#,
        )
        .unwrap();
        std::fs::write(folder.join("english-summary.json"), "{}").unwrap();

        let written = write(folder).unwrap();
        assert!(written.contains("[00:00:03.200] Mira_Fennick (English): Check the sample."));

        let meeting = crate::core::Meeting::load(folder).unwrap();
        let cited = meeting.target("00:03.200").unwrap();
        assert_eq!(cited, 1);
        assert_eq!(meeting.lines[cited].who, "Mira Fennick");
        assert_eq!(meeting.lines[cited].text, "Check the sample.");
    }

    #[test]
    fn blank_is_empty() {
        assert!(render("\n{}\ninvalid").is_empty());
    }
    #[test]
    fn flag_off_keeps_legacy_end_shapes_and_existing_file_preference() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("meeting");
        std::fs::create_dir_all(&folder).unwrap();
        let raw = r#"{"start_ms":1000,"end_ms":"2000","text":"String end","source":"system"}
{"start_ms":2000,"end_ms":{"old":true},"text":"Object end","source":"microphone"}
{"start_ms":3000,"end_ms":null,"text":"Null end","speaker":"Guest"}
{"start_ms":4000,"text":"Missing end"}
{"start_ms":5000,"end_ms":-1,"text":"Negative end"}"#;
        let expected = "[00:00:01.000] Them (English): String end\n[00:00:02.000] You (English): Object end\n[00:00:03.000] Guest (English): Null end\n[00:00:04.000] Them (English): Missing end\n[00:00:05.000] Them (English): Negative end\n";
        std::fs::write(folder.join("transcript.ndjson"), raw).unwrap();
        assert!(
            chosen(
                root.path(),
                "123-4",
                &folder,
                Some("invalid stale pin"),
                0,
                0
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(write(&folder).unwrap(), expected);
        std::fs::write(folder.join("english-transcript.md"), "Saved legacy text").unwrap();
        std::fs::write(root.path().join("config.json"), b"invalid config").unwrap();
        assert!(
            chosen(root.path(), "123-4", &folder, None, 0, 0)
                .unwrap()
                .is_none()
        );
        assert_eq!(write(&folder).unwrap(), "Saved legacy text");
    }
}
