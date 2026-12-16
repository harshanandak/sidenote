//! Hex-compatible meeting folders: `manifest.json`, `transcript.ndjson`, IDs, and
//! status transitions (`starting` → `recording` → `transcribing` → `complete`).
//!
//! Adapted from Hex `src/meeting.rs` (MIT); see ADR 0011.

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
    let mut turns: Vec<TranscriptEntry> = Vec::new();
    for entry in entries {
        if let Some(turn) = turns.last_mut()
            && turn.source == entry.source
            && entry.start_ms.saturating_sub(turn.end_ms) <= TRANSCRIPT_TURN_GAP_MS
        {
            if !turn.text.ends_with(char::is_whitespace) {
                turn.text.push(' ');
            }
            turn.text.push_str(entry.text.trim());
            turn.end_ms = turn.end_ms.max(entry.end_ms);
        } else {
            turns.push(entry);
        }
    }
    turns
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
    dir: PathBuf,
    write_lock: Mutex<()>,
}

impl MeetingFolder {
    /// Creates `<root>/<manifest.id>` if needed and writes the initial manifest.
    pub fn create(root: &Path, manifest: &MeetingManifest) -> io::Result<Self> {
        validate_meeting_id(&manifest.id)?;
        let dir = root.join(&manifest.id);
        fs::create_dir_all(&dir)?;
        let folder = Self {
            dir,
            write_lock: Mutex::new(()),
        };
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
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(self.dir.join(LIVE_FILE))?;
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
    /// `transcript.ndjson`.
    pub fn finalize_transcript(&self, entries: &[TranscriptEntry]) -> io::Result<()> {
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
