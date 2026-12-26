use crate::core::{
    file_reads,
    meeting_router::{self as router, Transcript, fallback::RoutingFallback, inputs::Snapshot},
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
    pub(super) part_spans: super::joined::PartSpans,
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
            .filter(|s| row.source != "microphone" && !s.trim().is_empty())
            .unwrap_or_else(|| {
                if row.source == "microphone" {
                    "You"
                } else {
                    "Them"
                }
                .into()
            });
        // The existing transcript reader uses a single token for a speaker label.
        let speaker = crate::core::speakers::timed_label(&speaker);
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
    Ok(render(&String::from_utf8_lossy(&captured(folder)?)))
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
#[cfg(test)]
pub(super) fn chosen_sized(
    root: &Path,
    id: &str,
    folder: &Path,
    chosen: Option<&str>,
    ended_ms: i64,
    now: &dyn Fn() -> i64,
    duration_ms: Option<f64>,
) -> io::Result<Option<Selection>> {
    chosen_sized_with(
        root,
        id,
        folder,
        || captured(folder),
        chosen,
        (ended_ms, duration_ms),
        now,
    )
}
pub(super) fn chosen_sized_with<B: AsRef<[u8]>>(
    root: &Path,
    id: &str,
    folder: &Path,
    capture: impl FnOnce() -> io::Result<B>,
    chosen: Option<&str>,
    (ended_ms, duration_ms): (i64, Option<f64>),
    now: &dyn Fn() -> i64,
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
    chosen_part_sized(root, id, capture, chosen, ended_ms, now, duration_ms)
}
pub(super) fn joined_selection(
    (revision, rendered, reasons, language, part_spans): super::joined::Stored,
) -> Selection {
    Selection {
        revision,
        transcript: None,
        reasons,
        language,
        rendered,
        heads: Vec::new(),
        part_spans,
    }
}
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

// Sample-owned readings can carry timing in their sources and speaker IDs only in the baseline.
fn baseline_speaker<'a>(
    baseline: &'a [router::Chunk],
    segment: &router::Segment,
) -> Option<&'a str> {
    let mut speakers = baseline
        .iter()
        .filter(|b| b.track == segment.track && b.start < segment.end && segment.start < b.end)
        .map(|b| b.speaker.as_deref());
    let speaker = speakers.next()??;
    speakers
        .all(|name| name == Some(speaker))
        .then_some(speaker)
}

fn routed_selection(
    read: impl FnOnce() -> io::Result<Option<Routed>>,
) -> io::Result<Option<Selection>> {
    read()?
        .map(|(id, t, reasons)| {
            let (mut text, mut heads) = (String::new(), Vec::new());
            let has_speakers = t.baseline.iter().any(|chunk| chunk.speaker.is_some());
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
                    .or_else(|| {
                        (has_speakers && s.track != "microphone")
                            .then(|| baseline_speaker(&t.baseline, s))
                            .flatten()
                    })
                    .filter(|_| s.track != "microphone")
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
                    crate::core::speakers::timed_label(speaker),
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
                part_spans: Vec::new(),
            })
        })
        .transpose()
}
#[cfg(test)]
fn write(folder: &Path) -> io::Result<String> {
    write_with(folder, false, || read(folder)).map(|(text, _)| text)
}

pub(super) fn write_with(
    folder: &Path,
    replace: bool,
    fresh: impl FnOnce() -> io::Result<String>,
) -> io::Result<(String, Option<String>)> {
    let path = folder.join("english-transcript.md");
    let existing = || -> io::Result<String> {
        String::from_utf8(Snapshot::read_file(&path, file_reads::STORE_MAX)?)
            .map_err(|_| store_io::invalid("Invalid text encoding"))
    };
    if !replace {
        match existing() {
            Ok(text) => return Ok((text, None)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let text = fresh()?;
    match store_io::publish_artifact(&path, text.as_bytes(), replace, true) {
        Ok(stamp) => Ok((text, stamp)),
        Err(e) if !replace && e.kind() == io::ErrorKind::AlreadyExists => {
            existing().map(|text| (text, None))
        }
        Err(e) => Err(e),
    }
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
    fn compatibility_export_preserves_ids_on_disk_and_uses_current_names() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
        std::fs::write(
            folder.join("transcript.ndjson"),
            r#"{"start_ms":1000,"source":"system","speaker":"s2","text":"Known fixture"}
{"start_ms":2000,"source":"system","speaker":"s3","text":"Unmatched fixture"}
{"start_ms":3000,"source":"microphone","speaker":"s2","text":"Local fixture"}"#,
        )
        .unwrap();
        let set_name = |name| {
            let manifest = serde_json::json!({
                "status":"complete","speakers":[{"id":"s2","name":name,"from":"call_app"}]
            });
            std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        };
        set_name("Mira Fennick");
        let raw = write(folder).unwrap();
        assert!(raw.contains(" s2 (English):") && raw.contains(" s3 (English):"));
        let meeting = crate::core::Meeting::load(folder).unwrap();
        assert_eq!(meeting.lines[0].who, "Mira Fennick");
        let config = br#"{"version":1,"features":{"indic_engine":true},"labs":{"after_stop_language_routing":true},"pipeline":{"profile":"experimental"}}"#;
        std::fs::write(folder.join("config.json"), config).unwrap();
        let routed = chosen(folder, "123-4", folder, None, 0, 1 << 60)
            .unwrap()
            .unwrap();
        let prompt = crate::core::speakers::resolve_saved_transcript(folder, routed.render());
        assert!(prompt.contains("[00:00:03.000] You (English): Local fixture"));
        set_name("Mira Stone");
        let meeting = crate::core::Meeting::load(folder).unwrap();
        assert_eq!(meeting.lines[0].who, "Mira Stone");
        assert_eq!(meeting.lines[1].who, "Them");
        assert_eq!(meeting.lines[2].who, "You");
        set_name("jo_smith Jr");
        let mut reloaded = crate::core::Meeting::load(folder).unwrap();
        assert_eq!(reloaded.lines[0].who, "jo_smith Jr");
        let check_search = |meeting: &crate::core::Meeting, name: &str, missing: &str| {
            use crate::core::{SearchIndex, SearchIndexVersion, SearchSource};
            let index = SearchIndex::from_meetings(
                std::sync::Arc::new(vec![meeting.clone()]),
                SearchIndexVersion {
                    catalog_epoch: 1,
                    mutation_generation: 1,
                    visibility_generation: 1,
                },
            );
            let query = name.split_whitespace().next().unwrap();
            for hit in [meeting.search_hit(query), index.query(query).next()] {
                let hit = hit.unwrap();
                assert_eq!(hit.source, SearchSource::Transcript);
                assert_eq!(hit.snippet.text, name);
            }
            assert!(!meeting.search.contains(missing));
            assert!(meeting.search_hit(missing).is_none());
            assert!(index.query(missing).next().is_none());
        };
        check_search(&reloaded, "jo_smith Jr", "lee_west");
        reloaded.replace_linked_transcript(format!(
            "[00:00:01] {} (English): New fixture",
            crate::core::speakers::timed_label("lee_west")
        ));
        check_search(&reloaded, "lee_west", "jo_smith");
        assert!(!reloaded.search.contains("known fixture"));
        assert_eq!(
            std::fs::read_to_string(folder.join("english-transcript.md")).unwrap(),
            raw
        );
    }

    #[test]
    fn numbered_speakers_reach_the_transcript_search_and_the_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
        std::fs::write(
            folder.join("transcript.ndjson"),
            r#"{"start_ms":1000,"source":"system","speaker":"s1","text":"First fixture"}
{"start_ms":2000,"source":"system","speaker":"s2","text":"Second fixture"}
{"start_ms":3000,"source":"system","text":"Unsure fixture"}
{"start_ms":4000,"source":"microphone","text":"Local fixture"}"#,
        )
        .unwrap();
        let set_status = |status: &str| {
            let manifest = serde_json::json!({"status": status, "speakers": [
                {"id": "s1", "name": "Speaker 1", "from": "diarization"},
                {"id": "s2", "name": "Speaker 2", "from": "diarization"}
            ]});
            std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        };
        let shown = || {
            let meeting = crate::core::Meeting::load(folder).unwrap();
            let who: Vec<_> = meeting.lines.iter().map(|line| line.who.clone()).collect();
            (meeting, who)
        };
        set_status("complete");
        let raw = write(folder).unwrap();
        assert!(raw.contains(" s1 (English):") && !raw.contains("Speaker"));

        let (meeting, who) = shown();
        assert_eq!(who, ["Speaker 1", "Speaker 2", "Them", "You"]);
        let hit = meeting.search_hit("speaker 1").unwrap();
        assert_eq!(hit.snippet.text, "Speaker 1");
        let prompt = crate::core::speakers::resolve_saved_transcript(folder, raw.clone());
        assert!(prompt.contains("] Speaker_1 (English): First fixture"));
        assert!(prompt.contains("] Them (English): Unsure fixture"));

        let labels = folder.join("speaker-labels.json");
        std::fs::write(&labels, r#"{"schema":1,"names":{"s1":"Mira Fennick"}}"#).unwrap();
        assert_eq!(shown().1, ["Mira Fennick", "Speaker 2", "Them", "You"]);
        let prompt = crate::core::speakers::resolve_saved_transcript(folder, raw);
        assert!(prompt.contains("] Mira_Fennick (English): First fixture"));

        std::fs::remove_file(labels).unwrap();
        set_status("transcribing");
        assert_eq!(shown().1, ["Them", "Them", "Them", "You"]);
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
