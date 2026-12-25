//! Hex-compatible meeting folders: `manifest.json`, `transcript.ndjson`, IDs, and
//! status transitions (`starting` → `recording` → `transcribing` → `complete`).
//!
//! Adapted from Hex `src/meeting.rs` (MIT); see ADR 0011.

use crate::protocol::MAX_VOICES;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

/// Manifest schema version written by this crate; Hex writes `1`.
pub const SCHEMA_VERSION: u8 = 1;

const TRANSCRIPT_TURN_GAP_MS: u64 = 3_000;
const LIVE_FILE: &str = "transcript.rolling.ndjson";

/// Where a meeting is in its lifecycle.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingStatus {
    /// Capture is starting.
    Starting,
    /// Audio is being captured.
    Recording,
    /// Capture stopped; the final transcript is being written.
    Transcribing,
    /// The folder is complete and ready to ingest.
    Complete,
    /// Recording stopped early; the folder may hold partial audio.
    Interrupted,
    /// Recording failed.
    Failed,
}

impl MeetingStatus {
    /// Whether the meeting is still in progress.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Recording | Self::Transcribing)
    }
}

/// The active meeting in `meetings`, if any.
pub fn active(meetings: &[MeetingManifest]) -> Option<&MeetingManifest> {
    meetings.iter().find(|meeting| meeting.status.is_active())
}

/// The active meeting, else the first (latest) one.
pub fn active_or_latest(meetings: &[MeetingManifest]) -> Option<&MeetingManifest> {
    active(meetings).or_else(|| meetings.first())
}

/// One track's summary in the manifest.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct TrackManifest {
    /// Track file name beside the manifest, such as `system.wav`.
    pub file: String,
    /// Samples per second, once known.
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// First device presentation timestamp in microseconds, when reported.
    #[serde(default)]
    pub first_pts_us: Option<i64>,
    /// Last device presentation timestamp in microseconds, when reported.
    #[serde(default)]
    pub last_pts_us: Option<i64>,
    /// First arrival on the shared capture clock, in microseconds.
    #[serde(default)]
    pub first_arrival_us: Option<u64>,
    /// Samples written to the track, including gap padding.
    pub samples: u64,
    /// Packets dropped before they reached the writer.
    pub dropped_packets: u64,
    /// Stretches where this source captured nothing while the meeting kept
    /// recording, filled with silence so the track stays on the timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<TrackGap>,
}

/// A stretch of silence padded into a track.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct TrackGap {
    /// Where the silence starts, in milliseconds of this track.
    pub start_ms: u64,
    /// How long the silence lasts, in milliseconds.
    pub duration_ms: u64,
}

/// `manifest.json`: the meeting folder's identity and per-track summaries.
///
/// Fields this crate does not model (Hex or Sidenote additions) round-trip
/// through `extra` at the top level, so a manifest written elsewhere keeps
/// them when this crate rewrites the file.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MeetingManifest {
    /// Manifest schema version.
    pub schema_version: u8,
    /// Recording ID; also the folder name under the meetings root.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Lifecycle state.
    pub status: MeetingStatus,
    /// Wall-clock start, Unix milliseconds.
    pub created_at_ms: u64,
    /// Wall-clock end, Unix milliseconds, once known.
    #[serde(default)]
    pub ended_at_ms: Option<u64>,
    /// Recorded length in milliseconds, once known.
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// System-output track summary.
    pub system: TrackManifest,
    /// Microphone track summary.
    pub microphone: TrackManifest,
    /// Failure message, when the recording failed.
    #[serde(default)]
    pub error: Option<String>,
    /// The detected call application, such as `Zoom`.
    #[serde(default)]
    pub app: Option<String>,
    /// The user's own labels, normalized by [`crate::tags::normalize`]
    /// (Hex Labs Meeting tags, hex 09cec5f51). Older recordings without
    /// the field parse with no tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Fields this crate does not model, kept verbatim at the top level.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One line of `transcript.ndjson`.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct TranscriptEntry {
    /// Which side of the call spoke.
    pub source: crate::Source,
    /// Start in milliseconds on the meeting timeline.
    pub start_ms: u64,
    /// End in milliseconds on the meeting timeline.
    pub end_ms: u64,
    /// Spoken text.
    pub text: String,
}

/// A new recording ID in Hex's format: `"{created_at_ms}-{pid}"`.
pub fn new_recording_id(created_at_ms: u64) -> crate::RecordingId {
    let raw = format!("{created_at_ms}-{}", std::process::id());
    match crate::RecordingId::new(raw) {
        Some(id) => id,
        None => match crate::RecordingId::new(created_at_ms.to_string()) {
            Some(id) => id,
            None => match crate::RecordingId::new("0") {
                Some(id) => id,
                None => unreachable!("0 is always a valid recording id"),
            },
        },
    }
}

/// Merges neighbouring same-source entries whose gap is at most 3 seconds,
/// so long pauses stay separate turns.
pub fn coalesce_transcript(
    entries: impl IntoIterator<Item = TranscriptEntry>,
) -> Vec<TranscriptEntry> {
    let rows = join_turns(entries.into_iter().map(|entry| (entry, None)));
    rows.into_iter().map(|(entry, _)| entry).collect()
}

/// Joins neighbours of one source and one voice whose gap is short enough.
fn join_turns(
    entries: impl IntoIterator<Item = (TranscriptEntry, Option<usize>)>,
) -> Vec<(TranscriptEntry, Option<usize>)> {
    let mut turns: Vec<(TranscriptEntry, Option<usize>)> = Vec::new();
    for (entry, voice) in entries {
        if let Some((turn, turn_voice)) = turns.last_mut()
            && turn.source == entry.source
            && *turn_voice == voice
            && entry.start_ms.saturating_sub(turn.end_ms) <= TRANSCRIPT_TURN_GAP_MS
        {
            if !turn.text.ends_with(char::is_whitespace) {
                turn.text.push(' ');
            }
            turn.text.push_str(entry.text.trim());
            turn.end_ms = turn.end_ms.max(entry.end_ms);
        } else {
            turns.push((entry, voice));
        }
    }
    turns
}

/// One line of the final `transcript.ndjson`: an entry, and which numbered voice
/// spoke it when that is known. Without one it is written exactly as the entry is.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FinalRow {
    /// What was said.
    #[serde(flatten)]
    pub entry: TranscriptEntry,
    /// The ID of its row in the manifest's `speakers`, such as `s1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
}

/// One row of the manifest's `speakers` for a voice known only by its number.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NumberedSpeaker {
    /// The ID the transcript rows carry, `s1` to `s12`.
    pub id: String,
    /// `Speaker 1` for `s1`: the only name readers accept for it.
    pub name: String,
    /// Where the row came from: always `diarization`.
    pub from: &'static str,
}

/// The final transcript with its remote voices numbered.
#[derive(Clone, Debug, PartialEq)]
pub struct NumberedTranscript {
    /// The lines for [`MeetingFolder::finalize_transcript`].
    pub rows: Vec<FinalRow>,
    /// The manifest's `speakers`. When empty, leave that field out: an empty table
    /// changes how readers take the names in older transcripts.
    pub speakers: Vec<NumberedSpeaker>,
}

/// Joins entries into turns as [`coalesce_transcript`] does, but never across two
/// voices, and numbers the voices from 1 in the order they are first heard.
///
/// `voices` has the voice of each entry, in the same order. A microphone entry, one
/// without a voice, and any voice after the first [`MAX_VOICES`] get no number.
pub fn number_transcript(
    entries: impl IntoIterator<Item = TranscriptEntry>,
    voices: &[Option<usize>],
) -> NumberedTranscript {
    let voices = voices.iter().copied().chain(std::iter::repeat(None));
    let mut heard: Vec<usize> = Vec::new();
    let numbered = entries.into_iter().zip(voices).map(|(entry, voice)| {
        let voice = voice.filter(|_| entry.source == crate::Source::System);
        let number = voice.and_then(|voice| {
            let known = heard.iter().position(|other| *other == voice);
            known.or_else(|| {
                (heard.len() < MAX_VOICES).then(|| {
                    heard.push(voice);
                    heard.len() - 1
                })
            })
        });
        (entry, number.map(|index| index + 1))
    });
    let rows = join_turns(numbered)
        .into_iter()
        .map(|(entry, number)| FinalRow {
            entry,
            speaker: number.map(|number| format!("s{number}")),
        })
        .collect();
    let speakers = (1..=heard.len())
        .map(|number| NumberedSpeaker {
            id: format!("s{number}"),
            name: format!("Speaker {number}"),
            from: "diarization",
        })
        .collect();
    NumberedTranscript { rows, speakers }
}

/// Atomically replaces `to` with `from`. On Windows, Defender, the search
/// indexer or a sync client can briefly hold either file and fail the rename
/// with access denied (5) or a sharing violation (32), so those are retried.
///
/// Adapted from Hex `src/durable.rs` (MIT, #3281).
fn rename_atomic(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    for backoff_ms in [5, 10, 15, 20, 30, 40, 50] {
        match fs::rename(from, to) {
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => {
                std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

#[cfg(all(test, windows))]
thread_local! {
    static WHILE_LIVE_BLOCKED: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Opens the live transcript to add a line. On Windows another program can briefly
/// hold it and fail the open with a sharing (32) or lock (33) violation, so those
/// are retried, sleeping 170 ms in total at most. Nothing is written before it opens.
fn open_live(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).append(true);
    #[cfg(windows)]
    for backoff_ms in [5, 10, 15, 20, 30, 40, 50] {
        match options.open(path) {
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                #[cfg(test)]
                if let Some(hook) = WHILE_LIVE_BLOCKED.take() {
                    hook();
                }
                std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
            }
            result => return result,
        }
    }
    options.open(path)
}

fn sync_directory(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

fn invalid_data(error: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// Rejects an id that is not exactly one normal path component, so a
/// manifest id can never escape the meetings root when joined onto it.
fn validate_meeting_id(id: &str) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid meeting id: {id:?}"),
        )
    };
    if id.is_empty() || id.contains('/') || id.contains('\\') {
        return Err(invalid());
    }
    let path = Path::new(id);
    if path.is_absolute() {
        return Err(invalid());
    }
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) if name == id => Ok(()),
        _ => Err(invalid()),
    }
}

/// A meeting folder on disk: `<root>/<id>/` holding the manifest, the live
/// transcript, the final transcript, and the track WAVs.
pub struct MeetingFolder {
    _active: Option<File>,
    dir: PathBuf,
    write_lock: Mutex<()>,
}

impl MeetingFolder {
    /// Creates `<root>/<manifest.id>` if needed and writes the initial manifest.
    pub fn create(root: &Path, manifest: &MeetingManifest) -> io::Result<Self> {
        Self::create_inner(root, manifest, None)
    }

    pub(crate) fn start(
        root: &Path,
        manifest: &MeetingManifest,
        log: fn(&str),
    ) -> io::Result<Self> {
        Self::create_inner(root, manifest, Some(log))
    }

    /// Takes the recording lock without waiting.
    pub fn claim(dir: PathBuf) -> io::Result<Self> {
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("active.lock"))?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            dir,
            _active: Some(file),
            write_lock: Mutex::new(()),
        })
    }

    fn create_inner(
        root: &Path,
        manifest: &MeetingManifest,
        log: Option<fn(&str)>,
    ) -> io::Result<Self> {
        validate_meeting_id(&manifest.id)?;
        let dir = root.join(&manifest.id);
        fs::create_dir_all(&dir)?;
        let folder = log
            .and_then(|log| {
                Self::claim(dir.clone())
                    .map_err(|_| log("built-in recorder: active.lock unavailable"))
                    .ok()
            })
            .unwrap_or_else(|| Self {
                dir,
                _active: None,
                write_lock: Mutex::new(()),
            });
        folder.write_manifest(manifest)?;
        Ok(folder)
    }

    /// Serializes manifest and transcript writes, which share fixed temp
    /// names and a read-then-append shape; a poisoned lock is recovered
    /// because the guard carries no data whose invariant a panic could break.
    fn lock_writes(&self) -> MutexGuard<'_, ()> {
        match self.write_lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The meeting folder directory.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Rewrites `manifest.json` atomically: temp file, sync, rename.
    pub fn write_manifest(&self, manifest: &MeetingManifest) -> io::Result<()> {
        let _guard = self.lock_writes();
        let temporary = self.dir.join("manifest.json.tmp");
        let final_path = self.dir.join("manifest.json");
        let mut file = BufWriter::new(File::create(&temporary)?);
        serde_json::to_writer_pretty(&mut file, manifest).map_err(invalid_data)?;
        file.write_all(b"\n")?;
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        rename_atomic(&temporary, &final_path)?;
        sync_directory(&self.dir)
    }

    /// Appends one entry to the live transcript beside the manifest.
    ///
    /// The file is `transcript.rolling.ndjson`, the name Sidenote's live
    /// transcript reader already reads while a meeting records.
    pub fn append_live(&self, entry: &TranscriptEntry) -> io::Result<()> {
        let _guard = self.lock_writes();
        let mut file = open_live(&self.dir.join(LIVE_FILE))?;
        let len = file.metadata()?.len();
        if len > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0_u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
            }
            file.seek(SeekFrom::End(0))?;
        }
        serde_json::to_writer(&mut file, entry).map_err(invalid_data)?;
        file.write_all(b"\n")?;
        file.flush()
    }

    /// Writes the final transcript atomically: temp file, sync, rename to
    /// `transcript.ndjson`. A line is a [`TranscriptEntry`] or a [`FinalRow`].
    pub fn finalize_transcript(&self, entries: &[impl Serialize]) -> io::Result<()> {
        let _guard = self.lock_writes();
        let temporary = self.dir.join("transcript.ndjson.tmp");
        let final_path = self.dir.join("transcript.ndjson");
        let mut file = BufWriter::new(File::create(&temporary)?);
        for entry in entries {
            serde_json::to_writer(&mut file, entry).map_err(invalid_data)?;
            file.write_all(b"\n")?;
        }
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        rename_atomic(&temporary, &final_path)?;
        sync_directory(&self.dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;

    #[cfg(windows)]
    #[test]
    fn append_live_waits_for_a_locked_file_and_writes_the_line_once() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let folder = MeetingFolder::create(
            root.path(),
            &manifest("1700000000000-7".into(), MeetingStatus::Recording),
        )
        .unwrap();
        let path = folder.path().join(LIVE_FILE);
        let say = |text| folder.append_live(&entry(Source::System, 0, 1_000, text));
        let texts = || -> Vec<String> {
            let text = fs::read_to_string(&path).unwrap();
            let rows = text.lines().map(serde_json::from_str::<TranscriptEntry>);
            rows.map(|row| row.unwrap().text).collect()
        };
        let hold = || {
            let mut options = OpenOptions::new();
            options.read(true).share_mode(0).open(&path).unwrap()
        };
        say("One.").unwrap();

        let held = hold();
        WHILE_LIVE_BLOCKED.set(Some(Box::new(move || drop(held))));
        say("Two.").unwrap();
        assert!(WHILE_LIVE_BLOCKED.take().is_none(), "never blocked");
        assert_eq!(texts(), ["One.", "Two."]);

        let held = hold();
        assert_eq!(say("Lost.").unwrap_err().raw_os_error(), Some(32));
        drop(held);
        say("Three.").unwrap();
        assert_eq!(texts(), ["One.", "Two.", "Three."]);
    }

    #[cfg(windows)]
    #[test]
    fn a_rename_waits_out_a_scanner_holding_the_target() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let (from, to) = (root.path().join("new"), root.path().join("old"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&to)
            .unwrap();
        assert!(fs::rename(&from, &to).is_err());
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            drop(held);
        });
        rename_atomic(&from, &to).unwrap();
        release.join().unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
    }

    fn track(file: &str) -> TrackManifest {
        TrackManifest {
            file: file.into(),
            ..TrackManifest::default()
        }
    }

    fn manifest(id: String, status: MeetingStatus) -> MeetingManifest {
        MeetingManifest {
            schema_version: SCHEMA_VERSION,
            id,
            title: "Synthetic meeting".into(),
            status,
            created_at_ms: 1_700_000_000_000,
            ended_at_ms: None,
            duration_ms: None,
            system: track("system.wav"),
            microphone: track("microphone.wav"),
            error: None,
            app: None,
            tags: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }

    fn entry(source: Source, start_ms: u64, end_ms: u64, text: &str) -> TranscriptEntry {
        TranscriptEntry {
            source,
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    #[test]
    fn manifest_json_round_trips_and_keeps_unmodelled_fields() {
        let mut original = manifest("1700000000000-7".into(), MeetingStatus::Recording);
        original
            .extra
            .insert("speakers".into(), serde_json::json!({"s1": "Ada"}));
        original
            .extra
            .insert("notes_requested_at_ms".into(), serde_json::json!(42));

        let text = serde_json::to_string_pretty(&original).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["speakers"]["s1"], "Ada");
        assert_eq!(value["notes_requested_at_ms"], 42);
        assert!(value.get("extra").is_none());

        let decoded: MeetingManifest = serde_json::from_str(&text).unwrap();
        assert_eq!(decoded, original);

        let plain = manifest("1700000000000-7".into(), MeetingStatus::Complete);
        let plain_text = serde_json::to_string(&plain).unwrap();
        assert_eq!(
            serde_json::from_str::<MeetingManifest>(&plain_text).unwrap(),
            plain
        );
    }

    #[test]
    fn hex_written_manifest_fields_survive_decode() {
        let text = r#"{"schema_version":1,"id":"1700000000000-7","title":"Hex meeting","status":"complete","created_at_ms":1700000000000,"ended_at_ms":1700000060000,"duration_ms":60000,"system":{"file":"system.wav","sample_rate":16000,"first_pts_us":null,"last_pts_us":null,"first_arrival_us":100,"samples":960000,"dropped_packets":0},"microphone":{"file":"microphone.wav","sample_rate":16000,"first_pts_us":null,"last_pts_us":null,"first_arrival_us":100,"samples":960000,"dropped_packets":2,"gaps":[{"start_ms":200,"duration_ms":4900}]},"live_transcription_error":null,"error":null,"app":"Zoom","echo_suppressed_utterances":3}"#;
        let decoded: MeetingManifest = serde_json::from_str(text).unwrap();
        assert_eq!(decoded.status, MeetingStatus::Complete);
        assert_eq!(decoded.app.as_deref(), Some("Zoom"));
        assert_eq!(decoded.microphone.dropped_packets, 2);
        assert_eq!(decoded.microphone.gaps.len(), 1);
        assert_eq!(decoded.extra["echo_suppressed_utterances"], 3);
        assert!(decoded.extra.contains_key("live_transcription_error"));
        assert_eq!(
            decoded.extra["live_transcription_error"],
            serde_json::Value::Null
        );

        let rewritten = serde_json::to_string(&decoded).unwrap();
        let value: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(value["echo_suppressed_utterances"], 3);
        assert_eq!(value["app"], "Zoom");
    }

    /// Meeting tags (hex 09cec5f51): a recording written before tags
    /// existed still parses (serde default), and a tagged one keeps them.
    #[test]
    fn an_old_recording_without_tags_still_parses() {
        let old = r#"{"schema_version":1,"id":"1700000000000-7","title":"Old meeting","status":"complete","created_at_ms":1700000000000,"system":{"file":"system.wav","sample_rate":16000,"samples":960000,"dropped_packets":0},"microphone":{"file":"microphone.wav","sample_rate":16000,"samples":960000,"dropped_packets":0}}"#;
        let decoded: MeetingManifest = serde_json::from_str(old).unwrap();
        assert!(decoded.tags.is_empty());
        assert!(!decoded.extra.contains_key("tags"));
        let rewritten = serde_json::to_string(&decoded).unwrap();
        let value: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        assert!(value.get("tags").is_none());

        let tagged = r#"{"schema_version":1,"id":"1700000000000-7","title":"Old meeting","status":"complete","created_at_ms":1700000000000,"tags":["Acme","Kickoff"],"system":{"file":"system.wav","sample_rate":16000,"samples":960000,"dropped_packets":0},"microphone":{"file":"microphone.wav","sample_rate":16000,"samples":960000,"dropped_packets":0}}"#;
        let decoded: MeetingManifest = serde_json::from_str(tagged).unwrap();
        assert_eq!(decoded.tags, ["Acme", "Kickoff"]);
        assert!(!decoded.extra.contains_key("tags"));
    }

    #[test]
    fn new_recording_ids_are_valid() {
        let id = new_recording_id(1_700_000_000_000);
        assert!(id.as_str().starts_with("1700000000000-"));
        assert!(crate::RecordingId::new(id.as_str()).is_some());
    }

    #[test]
    fn transcript_entries_coalesce_into_source_turns_without_hiding_long_pauses() {
        let turns = coalesce_transcript([
            entry(Source::Microphone, 0, 1_000, "First."),
            entry(Source::Microphone, 1_400, 2_000, "Second."),
            entry(Source::System, 2_000, 3_000, "Reply."),
            entry(Source::System, 7_000, 8_000, "Later."),
        ]);
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].text, "First. Second.");
        assert_eq!(turns[1].text, "Reply.");
        assert_eq!(turns[2].text, "Later.");
    }

    /// The start, words and speaker of each row.
    fn numbered(
        entries: &[TranscriptEntry],
        voices: &[Option<usize>],
    ) -> Vec<(u64, String, Option<String>)> {
        number_transcript(entries.iter().cloned(), voices)
            .rows
            .into_iter()
            .map(|row| (row.entry.start_ms, row.entry.text, row.speaker))
            .collect()
    }

    fn row(start_ms: u64, text: &str, speaker: Option<&str>) -> (u64, String, Option<String>) {
        (start_ms, text.into(), speaker.map(str::to_owned))
    }

    #[test]
    fn a_new_voice_or_an_unsure_entry_starts_a_row_within_the_join_gap() {
        let entries = [
            entry(Source::System, 0, 900, "One."),
            entry(Source::System, 1_000, 1_900, "Two."),
            entry(Source::System, 2_000, 2_900, "Three."),
            entry(Source::System, 3_000, 3_900, "Four."),
            entry(Source::System, 4_000, 4_900, "Five."),
            entry(Source::System, 8_000, 8_900, "Six."),
        ];
        assert_eq!(
            numbered(
                &entries,
                &[Some(4), Some(4), Some(2), None, Some(2), Some(2)]
            ),
            [
                row(0, "One. Two.", Some("s1")),
                row(2_000, "Three.", Some("s2")),
                row(3_000, "Four.", None),
                row(4_000, "Five.", Some("s2")),
                row(8_000, "Six.", Some("s2")),
            ]
        );
        let whole = number_transcript(entries.clone(), &[Some(1); 6]).rows;
        assert_eq!((whole[0].entry.start_ms, whole[0].entry.end_ms), (0, 4_900));
    }

    #[test]
    fn entries_that_start_together_keep_their_order_and_the_microphone_no_number() {
        let entries = [
            entry(Source::System, 1_000, 1_900, "One."),
            entry(Source::System, 1_000, 1_800, "Two."),
            entry(Source::Microphone, 1_000, 1_700, "Three."),
            entry(Source::System, 1_000, 1_600, "Four."),
        ];
        assert_eq!(
            numbered(&entries, &[Some(1), Some(0), Some(0), Some(1)]),
            [
                row(1_000, "One.", Some("s1")),
                row(1_000, "Two.", Some("s2")),
                row(1_000, "Three.", None),
                row(1_000, "Four.", Some("s1")),
            ]
        );
    }

    #[test]
    fn numbering_never_changes_the_words_or_their_order() {
        let entries: Vec<_> = (0..200_u64)
            .map(|n| {
                let source = if n % 5 == 0 {
                    Source::Microphone
                } else {
                    Source::System
                };
                let start_ms = n * 700 + (n % 7) * 900;
                entry(source, start_ms, start_ms + 600, &format!("word{n}"))
            })
            .collect();
        let voices: Vec<_> = (0..200_usize)
            .map(|n| (n % 3 != 0).then_some(n / 4 % 5))
            .collect();
        let words = |texts: Vec<String>| texts.join(" ");
        let before = words(entries.iter().map(|entry| entry.text.clone()).collect());
        for voices in [&voices[..], &voices[..50], &[]] {
            let rows = numbered(&entries, voices);
            assert_eq!(words(rows.into_iter().map(|row| row.1).collect()), before);
        }
    }

    #[test]
    fn a_transcript_without_numbers_keeps_its_exact_bytes() {
        let root = tempfile::tempdir().unwrap();
        let folder = MeetingFolder::create(
            root.path(),
            &manifest("1700000000000-7".into(), MeetingStatus::Complete),
        )
        .unwrap();
        let written = || fs::read_to_string(folder.path().join("transcript.ndjson")).unwrap();
        let entries = [
            entry(Source::System, 0, 900, "One \"quoted\" \u{e9}."),
            entry(Source::System, 1_000, 1_900, " Two."),
            entry(Source::Microphone, 2_000, u64::MAX, "Three."),
        ];
        folder
            .finalize_transcript(&coalesce_transcript(entries.clone()))
            .unwrap();
        let today = written();
        for voices in [&[None; 0][..], &[None; 3], &[None, None, Some(0)]] {
            let plain = number_transcript(entries.clone(), voices);
            assert!(plain.speakers.is_empty());
            folder.finalize_transcript(&plain.rows).unwrap();
            assert_eq!(written(), today);
        }

        let voiced = number_transcript(entries, &[Some(3), Some(3), None]);
        folder.finalize_transcript(&voiced.rows).unwrap();
        assert_eq!(
            written(),
            concat!(
                r#"{"source":"system","start_ms":0,"end_ms":1900,"text":"One \"quoted\" é. Two.","speaker":"s1"}"#,
                "\n",
                r#"{"source":"microphone","start_ms":2000,"end_ms":18446744073709551615,"text":"Three."}"#,
                "\n",
            )
        );
    }

    /// Readers take a row only as `sN`, 1 to 12, named `Speaker N`, from
    /// `diarization`; see `src/core/speakers.rs` in the app.
    #[test]
    fn every_number_has_the_one_speaker_row_readers_accept() {
        let entries = (0..15_u64).map(|n| entry(Source::System, n * 1_000, n * 1_000 + 900, "x"));
        let voices: Vec<_> = (0..15).rev().map(Some).collect();
        let NumberedTranscript { rows, speakers } = number_transcript(entries, &voices);
        let expected: Vec<_> = (1..=12)
            .map(|n| {
                serde_json::json!({
                    "id": format!("s{n}"),
                    "name": format!("Speaker {n}"),
                    "from": "diarization",
                })
            })
            .collect();
        assert_eq!(serde_json::json!(speakers), serde_json::json!(expected));
        let used: Vec<_> = rows.into_iter().filter_map(|row| row.speaker).collect();
        let ids: Vec<_> = speakers.into_iter().map(|speaker| speaker.id).collect();
        assert_eq!(used, ids);
    }

    #[test]
    fn create_rejects_ids_that_escape_the_root() {
        let root = tempfile::tempdir().unwrap();
        let absolute = root.path().join("outside").to_string_lossy().into_owned();
        for id in ["../outside", &absolute, "", "..", ".", "a/b", "a\\b"] {
            let rejected = manifest(id.to_owned(), MeetingStatus::Recording);
            let error = MeetingFolder::create(root.path(), &rejected).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{id:?}");
        }
        assert!(!root.path().join("outside").exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn append_live_recovers_from_a_torn_final_line() {
        let root = tempfile::tempdir().unwrap();
        let folder = MeetingFolder::create(
            root.path(),
            &manifest("1700000000000-7".into(), MeetingStatus::Recording),
        )
        .unwrap();
        fs::write(folder.path().join(LIVE_FILE), b"{\"text\":\"torn\"").unwrap();
        folder
            .append_live(&entry(Source::System, 0, 1_000, "Hello."))
            .unwrap();
        let text = fs::read_to_string(folder.path().join(LIVE_FILE)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "{\"text\":\"torn\"");
        let value: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(value["text"], "Hello.");
    }

    #[test]
    fn concurrent_manifest_and_live_writes_stay_whole() {
        let root = tempfile::tempdir().unwrap();
        let folder = MeetingFolder::create(
            root.path(),
            &manifest("1700000000000-7".into(), MeetingStatus::Recording),
        )
        .unwrap();
        let rounds = 25_usize;
        std::thread::scope(|scope| {
            for worker in 0..2_usize {
                let folder = &folder;
                scope.spawn(move || {
                    for round in 0..rounds {
                        let mut current =
                            manifest("1700000000000-7".into(), MeetingStatus::Recording);
                        current.title = format!("Worker {worker} round {round}");
                        folder.write_manifest(&current).unwrap();
                        folder
                            .append_live(&entry(
                                Source::System,
                                (round * 10) as u64,
                                (round * 10 + 5) as u64,
                                &format!("worker{worker}-{round}"),
                            ))
                            .unwrap();
                    }
                });
            }
        });
        let decoded: MeetingManifest =
            serde_json::from_str(&fs::read_to_string(folder.path().join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(decoded.id, "1700000000000-7");
        assert_eq!(decoded.status, MeetingStatus::Recording);
        let live = fs::read_to_string(folder.path().join(LIVE_FILE)).unwrap();
        let lines: Vec<&str> = live.lines().collect();
        assert_eq!(lines.len(), rounds * 2);
        let mut seen = std::collections::BTreeSet::new();
        for line in lines {
            let value: TranscriptEntry = serde_json::from_str(line).unwrap();
            assert!(
                seen.insert(value.text.clone()),
                "duplicate or torn line: {line}"
            );
        }
        assert_eq!(seen.len(), rounds * 2);
    }

    #[test]
    fn written_folder_passes_ingest_rules() {
        let root = tempfile::tempdir().unwrap();
        let mut complete = manifest(
            new_recording_id(1_700_000_000_000).as_str().into(),
            MeetingStatus::Complete,
        );
        complete.ended_at_ms = Some(1_700_000_060_000);
        complete.duration_ms = Some(60_000);
        let folder = MeetingFolder::create(root.path(), &complete).unwrap();
        assert_eq!(folder.path(), root.path().join(&complete.id).as_path());

        for file in ["system.wav", "microphone.wav"] {
            let track_manifest =
                crate::track::TrackWriter::create(&folder.path().join(file), 16_000)
                    .unwrap()
                    .finish()
                    .unwrap();
            assert_eq!(track_manifest.file, file);
            assert_eq!(track_manifest.sample_rate, Some(16_000));
        }

        let entries = [
            entry(Source::System, 0, 1_000, "Hello from them."),
            entry(Source::Microphone, 1_500, 2_500, "Hello back."),
        ];
        folder.append_live(&entries[0]).unwrap();
        folder.finalize_transcript(&entries).unwrap();
        folder.write_manifest(&complete).unwrap();

        assert!(crate::RecordingId::new(&complete.id).is_some());
        let manifest_text = fs::read_to_string(folder.path().join("manifest.json")).unwrap();
        let manifest_value: serde_json::Value = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest_value["status"], "complete");
        assert_eq!(manifest_value["schema_version"], 1);
        assert_eq!(manifest_value["system"]["file"], "system.wav");
        assert_eq!(manifest_value["microphone"]["file"], "microphone.wav");

        let transcript_text = fs::read_to_string(folder.path().join("transcript.ndjson")).unwrap();
        for line in transcript_text
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            let line_value: serde_json::Value = serde_json::from_str(line).unwrap();
            assert!(line_value["text"].as_str().is_some());
        }
        assert_eq!(transcript_text.lines().count(), 2);

        let live_text = fs::read_to_string(folder.path().join(LIVE_FILE)).unwrap();
        assert_eq!(live_text.lines().count(), 1);
        let live_value: serde_json::Value = serde_json::from_str(live_text.trim()).unwrap();
        assert_eq!(live_value["text"], "Hello from them.");
    }
}
