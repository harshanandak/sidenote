//! The live half of a recording: the transcript Hex writes while it records, and the notes the
//! user types during the meeting.
//!
//! Source choice: Hex keeps `transcript.rolling.ndjson` in the meeting folder while it records
//! (one `{"covered_ms": ...}` header line, then one `{source, start_ms, end_ms, text}` line per
//! spoken stretch, per source). The manifest supplies speaker names for the live transcript.
//! The notes go to `notes.md` in the same folder, the file the notes pipeline already reads as
//! "My notes" (`hex-meeting-english.ps1`, `hex-meeting-rerun-notes.py`).
use super::speakers::SpeakerNames;
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

mod since;
mod tail;
pub use since::{BAD_CURSOR, Limit, Part, Since, TOO_LARGE, cursor_is_for, read_since};
pub use tail::{Candidate, Cursor, RollingReader};

/// Where the user's own notes live, beside Hex's files. It syncs like other meeting text.
pub const NOTES_FILE: &str = "notes.md";
pub(super) static NOTES_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub const NOTES_UNAVAILABLE: &str = "Meeting notes are not set up on this PC";
pub const NOTES_FAILED: &str = "Meeting notes could not be created. Your recording is saved in Hex. Check the notes setup before trying again.";

pub fn notes_pipeline() -> PathBuf {
    #[cfg(test)]
    let home = crate::platform::home();
    #[cfg(not(test))]
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    home.join(".config/hex/scripts/hex-meeting-watch.ps1")
}

pub fn notes_problem(folder: &Path) -> Option<&'static str> {
    if folder.join("english-summary.json").is_file() {
        None
    } else if let Some(cause) = super::meeting_job::script_failure(folder) {
        Some(if cause == super::meeting_job::Cause::Other {
            NOTES_FAILED
        } else {
            cause.message()
        })
    } else if !notes_pipeline().is_file() {
        Some(NOTES_UNAVAILABLE)
    } else {
        None
    }
}
const ROLLING_FILE: &str = "transcript.rolling.ndjson";
/// A notes file larger than this is not read back into the editor or the meeting page.
const NOTES_MAX_BYTES: u64 = 1024 * 1024;
/// A rolling transcript larger than this is not read: it would be many hours of speech.
pub const ROLLING_MAX_BYTES: u64 = 24 * 1024 * 1024;

/// One stretch of speech, with the remote speaker's name when available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveLine {
    pub seconds: u64,
    /// Milliseconds within the second when the source provides them; `None` for whole-second sources.
    pub subsec_ms: Option<u16>,
    pub you: bool,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Deserialize)]
struct Raw {
    source: Option<String>,
    start_ms: Option<u64>,
    text: Option<String>,
    #[serde(default)]
    speaker: serde_json::Value,
}

fn parse_raw_line(line: &str) -> Option<LiveLine> {
    let raw: Raw = serde_json::from_str(line.trim()).ok()?;
    let text = raw.text?.split_whitespace().collect::<Vec<_>>().join(" ");
    let you = raw.source.as_deref() == Some("microphone");
    (!text.is_empty()).then_some(LiveLine {
        seconds: raw.start_ms.unwrap_or(0) / 1000,
        subsec_ms: raw.start_ms.map(|ms| (ms % 1000) as u16),
        you,
        speaker: match raw.speaker {
            serde_json::Value::String(id) if !you => Some(id),
            _ => None,
        },
        text,
    })
}

impl LiveLine {
    fn label(mut self, names: &SpeakerNames) -> Self {
        let name = self.speaker.as_deref().and_then(|id| names.lookup(id));
        self.speaker = name.map(str::to_owned);
        self
    }
}

/// The lines in a rolling file, in the order they were spoken. A header, a blank line, a line
/// that is not JSON (a write in progress) or a line without text is skipped.
pub fn parse_rolling(raw: &str) -> Vec<LiveLine> {
    parse_named_rolling(raw, &SpeakerNames::default())
}

fn parse_named_rolling(raw: &str, names: &SpeakerNames) -> Vec<LiveLine> {
    let mut lines: Vec<LiveLine> = raw
        .lines()
        .filter_map(parse_raw_line)
        .map(|line| line.label(names))
        .collect();
    // Stable, so two stretches at the same second keep the file's order.
    lines.sort_by_key(|l| l.seconds);
    lines
}

/// What a read of the live transcript found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// The file is not there yet: Hex has not written a word.
    Waiting,
    /// No change was detected in the transcript or manifest since the last read.
    Same,
    Lines(Vec<LiveLine>, Stamp),
}

type FileStamp = (u64, Option<SystemTime>);

/// Size and time of the rolling transcript, with the outcome of reading the manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    rolling: FileStamp,
    manifest: ManifestStamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifestStamp {
    Readable(Option<FileStamp>),
    Unreadable,
}

fn manifest_file_stamp(folder: &Path) -> Option<FileStamp> {
    super::file_reads::checked_metadata(&folder.join("manifest.json"))
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}

#[cfg(any(test, all(windows, feature = "desktop")))]
pub fn read_rolling_text(folder: &Path) -> io::Result<Vec<LiveLine>> {
    let raw = super::file_reads::read_live(&folder.join(ROLLING_FILE), ROLLING_MAX_BYTES)?;
    let (rows, _) = tail::parse_cached(folder, &raw);
    Ok(rows
        .into_iter()
        .map(|mut line| {
            line.speaker = None;
            line
        })
        .collect())
}

pub fn read_rolling(folder: &Path, last: Option<Stamp>) -> io::Result<Read> {
    let path = folder.join(ROLLING_FILE);
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Read::Waiting),
        Err(e) => return Err(e),
    };
    if meta.len() > ROLLING_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The live transcript file is too large to read",
        ));
    }
    let manifest_stamp = manifest_file_stamp(folder);
    let mut stamp = Stamp {
        rolling: (meta.len(), meta.modified().ok()),
        manifest: ManifestStamp::Readable(manifest_stamp),
    };
    if manifest_stamp.is_some() && last == Some(stamp) {
        return Ok(Read::Same);
    }
    let manifest = super::speakers::manifest(folder).ok();
    if manifest.is_none() {
        stamp.manifest = ManifestStamp::Unreadable;
        if last == Some(stamp) {
            return Ok(Read::Same);
        }
    }
    let raw = super::file_reads::read_live(&path, ROLLING_MAX_BYTES)?;
    let names =
        SpeakerNames::from_manifest(manifest.as_ref().unwrap_or(&serde_json::Value::Null), true);
    let (rows, _) = tail::parse_cached(folder, &raw);
    Ok(Read::Lines(
        rows.into_iter().map(|line| line.label(&names)).collect(),
        stamp,
    ))
}

/// Resolve a folder only by explicit id. A missing, unsafe or foreign id returns
/// nothing and never falls back to another folder.
pub fn find_folder_explicit(root: &Path, id: &str) -> Option<PathBuf> {
    if !crate::hex_engine::HexEngine::valid_recording_id(id) {
        return None;
    }
    let folder = root.join(id);
    folder.is_dir().then_some(folder)
}

/// Prefer Hex's recording id; without one, require a unique active manifest near its start.
pub fn find_folder(root: &Path, hint: Option<&str>, start_ms: Option<i64>) -> Option<PathBuf> {
    if let Some(id) = hint {
        return find_folder_explicit(root, id);
    }
    find_recording(root, start_ms?, FolderMatch::Feed)
}

// Allow elapsed-second rounding and status request latency in Stop's identity check.
pub const STOP_START_TOLERANCE_MS: u64 = 3_000;
// Recovery also requires audio growth, so allow another whole-second tick of jitter.
pub const RECOVERY_START_TOLERANCE_MS: u64 = STOP_START_TOLERANCE_MS + 1_000;

pub(crate) fn recording_matches(root: &Path, id: &str, start_ms: i64) -> bool {
    find_recording(root, start_ms, FolderMatch::Stop)
        .is_some_and(|folder| folder.file_name().and_then(|name| name.to_str()) == Some(id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryAudioSample {
    pub id: (u64, [u8; 16]),
    pub len: u64,
}

#[cfg(unix)]
fn audio_sample(path: &Path) -> Option<RecoveryAudioSample> {
    use std::os::unix::fs::MetadataExt;
    let meta = super::file_reads::checked_metadata(path).ok()?;
    Some(RecoveryAudioSample {
        id: (meta.dev(), u128::from(meta.ino()).to_le_bytes()),
        len: meta.len(),
    })
}

#[cfg(windows)]
fn audio_sample(path: &Path) -> Option<RecoveryAudioSample> {
    use std::os::windows::fs::OpenOptionsExt;
    super::file_reads::checked_metadata(path).ok()?;
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(7)
        .custom_flags(0x0020_0000)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !super::file_reads::regular(&meta) {
        return None;
    }
    let id = super::meeting_router::inputs::file_id(&file).ok()?;
    Some(RecoveryAudioSample {
        id,
        len: meta.len(),
    })
}

pub fn recovery_part(
    root: &Path,
    start_ms: i64,
) -> Option<(String, [Option<RecoveryAudioSample>; 2])> {
    let folder = find_recording(root, start_ms, FolderMatch::Recovery)?;
    let id = folder.file_name()?.to_str()?.to_owned();
    let audio = ["microphone.wav", "system.wav"].map(|name| audio_sample(&folder.join(name)));
    Some((id, audio))
}

enum FolderMatch {
    Feed,
    Stop,
    Recovery,
}

fn find_recording(root: &Path, start_ms: i64, mode: FolderMatch) -> Option<PathBuf> {
    // Hex supplies both clocks; 90 s allows startup/poll delay and elapsed-second rounding.
    const START_TOLERANCE_MS: u64 = 90_000;
    let checked = !matches!(mode, FolderMatch::Feed);
    let recovering = matches!(mode, FolderMatch::Recovery);
    let folder_tolerance = if recovering {
        RECOVERY_START_TOLERANCE_MS - 1
    } else {
        START_TOLERANCE_MS
    };
    let mut found = None;
    let mut nearby_folder = false;
    let mut entries = fs::read_dir(root).ok()?;
    let limit = if checked {
        super::file_reads::ENTRIES_MAX
    } else {
        usize::MAX
    };
    for entry in entries.by_ref().take(limit) {
        let Ok(entry) = entry else {
            if checked {
                return None;
            }
            continue;
        };
        let folder = entry.path();
        let name = entry.file_name();
        // Hex puts the creation timestamp in the folder name. Skip history before reading.
        if checked
            && !name.to_str().is_some_and(|name| {
                name.split_once('-').is_some_and(|(at, pid)| {
                    !at.is_empty()
                        && !pid.is_empty()
                        && at.bytes().chain(pid.bytes()).all(|b| b.is_ascii_digit())
                        && at
                            .parse::<i64>()
                            .is_ok_and(|at| at.abs_diff(start_ms) <= folder_tolerance)
                })
            })
        {
            continue;
        }
        if !super::file_reads::directory(&folder) {
            continue;
        }
        if recovering && std::mem::replace(&mut nearby_folder, true) {
            return None;
        }
        let Ok(raw) = super::file_reads::read(&folder.join("manifest.json"), 1024 * 1024) else {
            if checked {
                return None;
            }
            continue;
        };
        let Ok(manifest) = serde_json::from_slice::<super::meetings::Manifest>(&raw) else {
            if checked {
                return None;
            }
            continue;
        };
        if !matches!(manifest.status.as_deref(), Some("recording" | "starting"))
            || manifest
                .created_at_ms
                .is_none_or(|made| made.abs_diff(start_ms) > START_TOLERANCE_MS)
        {
            continue;
        }
        if checked {
            let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
            let tolerance = if recovering {
                folder_tolerance
            } else {
                STOP_START_TOLERANCE_MS
            };
            if manifest.status.as_deref() != Some("recording")
                || manifest
                    .created_at_ms
                    .is_none_or(|made| made.abs_diff(start_ms) > tolerance)
                || !value
                    .get("id")
                    .map_or(!recovering, |id| id.as_str() == name.to_str())
            {
                return None;
            }
        }
        if found.replace(folder).is_some() {
            return None;
        }
    }
    if checked && entries.next().is_some() {
        return None;
    }
    found
}

/// A byte-exact read of a meeting's notes for editing.
///
/// No whitespace or BOM normalization is applied. In particular, a UTF-8 BOM remains visible as
/// U+FEFF at the start of `text`, so saving the unedited text preserves the original bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotesSnapshot {
    text: String,
    bytes: Arc<[u8]>,
    present: bool,
}

impl NotesSnapshot {
    /// The exact valid UTF-8 text captured from `notes.md`.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether `notes.md` existed when this snapshot was captured. A missing file is distinct
    /// from a present zero-byte file, so either appearance or disappearance is stale on save.
    pub fn exists(&self) -> bool {
        self.present
    }

    fn empty() -> Self {
        Self {
            text: String::new(),
            bytes: Arc::from(&[][..]),
            present: false,
        }
    }
}

/// Why a compare-and-replace notes save did not happen.
#[derive(Debug)]
pub enum SaveNotesError {
    /// The file changed after `original` was captured. Carries the current text so the caller can
    /// keep its draft and offer a fresh merge or retry.
    Stale { current: String },
    /// The meeting was deleted or its folder is missing.
    DeletedOrNotFound,
    /// Reading the current file or publishing the replacement failed.
    Io(io::Error),
}

impl SaveNotesError {
    fn classify(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::DeletedOrNotFound
        } else {
            Self::Io(error)
        }
    }
}

impl std::fmt::Display for SaveNotesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale { .. } => f.write_str("The meeting notes changed after they were opened"),
            Self::DeletedOrNotFound => {
                f.write_str("The meeting was deleted or its folder is missing")
            }
            Self::Io(_) => f.write_str("The meeting notes could not be saved"),
        }
    }
}

impl std::error::Error for SaveNotesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

fn check_notes_target(folder: &Path) -> io::Result<()> {
    let state = super::state_dir();
    if folder.parent().is_some_and(|parent| {
        parent == super::meetings_dir() || parent == super::meeting_parts::inputs(&state)
    }) && super::meeting_delete::suppressed_ids(&state)?.contains(
        folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .as_ref(),
    ) {
        return Err(io::ErrorKind::NotFound.into());
    }
    if !folder.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The meeting folder is not there yet",
        ));
    }
    Ok(())
}

fn invalid_notes_text() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Meeting notes are not valid UTF-8",
    )
}

/// Read notes for an editing session without losing bytes or hiding failures.
///
/// A missing `notes.md` in an existing meeting folder is an empty snapshot. A missing or deleted
/// meeting, invalid UTF-8, an unsafe file, or a file over `NOTES_MAX_BYTES` is an error.
pub fn read_notes_for_edit(folder: &Path) -> io::Result<NotesSnapshot> {
    check_notes_target(folder)?;
    let bytes = match super::file_reads::read(&folder.join(NOTES_FILE), NOTES_MAX_BYTES) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(NotesSnapshot::empty());
        }
        result => result?,
    };
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| invalid_notes_text())?;
    Ok(NotesSnapshot {
        text,
        bytes,
        present: true,
    })
}

/// Replace notes only when the file still contains the bytes captured by `original`.
///
/// The comparison and replacement happen under `NOTES_WRITE_LOCK`. Empty `new_text` is valid and
/// clears the notes. If the file changed, no write is attempted and the stale error carries the
/// current text; the caller keeps its own draft separately.
pub fn save_notes_if_unchanged(
    folder: &Path,
    original: &NotesSnapshot,
    new_text: &str,
) -> Result<(), SaveNotesError> {
    if new_text.len() as u64 > NOTES_MAX_BYTES {
        return Err(SaveNotesError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Meeting notes are too large to save",
        )));
    }
    let _write = NOTES_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    check_notes_target(folder).map_err(SaveNotesError::classify)?;
    let (present, bytes) =
        match super::file_reads::read_fresh(&folder.join(NOTES_FILE), NOTES_MAX_BYTES) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if folder.is_dir() {
                    (false, Arc::from(&[][..]))
                } else {
                    return Err(SaveNotesError::DeletedOrNotFound);
                }
            }
            result => (true, result.map_err(SaveNotesError::classify)?),
        };
    if present != original.present || bytes != original.bytes {
        let current = String::from_utf8(bytes.to_vec())
            .map_err(|_| SaveNotesError::Io(invalid_notes_text()))?;
        return Err(SaveNotesError::Stale { current });
    }
    super::store_io::atomic_replace(&folder.join(NOTES_FILE), new_text.as_bytes())
        .map_err(SaveNotesError::classify)
}

/// The notes in a meeting folder, or empty when there are none or the file cannot be read.
pub fn read_notes(folder: &Path) -> String {
    read_notes_for_adoption(folder).unwrap_or_default()
}

pub fn read_notes_for_adoption(folder: &Path) -> io::Result<String> {
    let bytes = match super::file_reads::read(&folder.join(NOTES_FILE), NOTES_MAX_BYTES) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        result => result?,
    };
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
    Ok(text.trim().to_string())
}

/// Writes the notes with a flushed temporary file and a replacing rename, so the pipeline never
/// reads half a file. The temporary file (`notes.<pid>.tmp`) is on the sync ignore list.
pub fn write_notes(folder: &Path, text: &str) -> io::Result<()> {
    let _write = NOTES_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    check_notes_target(folder)?;
    super::store_io::atomic_write(&folder.join(NOTES_FILE), text.as_bytes())
}

/// Keep a recovery copy when Hex has not created the meeting folder or a save fails.
pub fn preserve_notes(
    folder: Option<PathBuf>,
    text: &str,
    recovery: &Path,
) -> Result<Option<PathBuf>, String> {
    if let Some(folder) = folder {
        match write_notes(&folder, text) {
            Ok(()) => {
                let _ = fs::remove_file(recovery);
                return Ok(Some(folder));
            }
            Err(error) => log_save_failure("meeting_folder", error.kind()),
        }
    }
    let backup = recovery
        .parent()
        .ok_or_else(|| io::Error::other("Missing recovery folder"))
        .and_then(fs::create_dir_all)
        .and_then(|()| super::store_io::atomic_write(recovery, text.as_bytes()));
    backup.map(|()| None).map_err(|error| {
        log_save_failure("recovery_copy", error.kind());
        "Could not save your notes or a recovery copy. Keep this text before closing Sidenote."
            .into()
    })
}

fn log_save_failure(route: &str, kind: io::ErrorKind) {
    crate::listener::log(&format!(
        "live notes save failed route={route} kind={kind:?}"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::meeting_router::inputs::AFTER_FILE_READ;

    const NOW_MS: i64 = 1_800_000_120_000;
    const START_MS: i64 = NOW_MS - 120_000;

    fn folder_fixture(name: &str) -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("live-folder-{name}-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    struct ScopedPaths(Option<crate::core::TestScopedPaths>);

    impl ScopedPaths {
        fn begin(root: &Path) -> Self {
            let meetings = root.join("meetings");
            fs::create_dir_all(&meetings).unwrap();
            Self(crate::core::set_test_scoped_paths((
                Some(root.join("state")),
                Some(meetings),
                Some(root.join("peers")),
            )))
        }
    }

    impl Drop for ScopedPaths {
        fn drop(&mut self) {
            crate::core::restore_test_scoped_paths(self.0.take());
        }
    }

    fn manifest(root: &Path, id: &str, status: &str, created_at_ms: i64) -> PathBuf {
        let folder = root.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({"id": id, "status": status, "created_at_ms": created_at_ms})
                .to_string(),
        )
        .unwrap();
        folder
    }

    fn folder_from_no_id_status(root: &Path) -> Option<PathBuf> {
        let status: serde_json::Value = serde_json::json!({
            "protocol": crate::hex_engine::PROTOCOL,
            "meeting": {"state": "recording", "title": null, "elapsed_seconds": 120}
        });
        let meeting = &status["meeting"];
        let start_ms = NOW_MS - meeting["elapsed_seconds"].as_i64().unwrap() * 1000;
        find_folder(root, meeting["id"].as_str(), Some(start_ms))
    }

    #[test]
    fn no_id_status_finds_current_recording() {
        let root = folder_fixture("current");
        let current = manifest(&root, "1800000000000-45464", "recording", START_MS);
        assert_eq!(folder_from_no_id_status(&root), Some(current));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recording_match_ignores_broken_folders_outside_the_start_window() {
        let root = folder_fixture("broken-history");
        let id = "1800000000000-1";
        manifest(&root, id, "recording", START_MS);
        fs::create_dir(root.join("1799996400000-2")).unwrap();
        let matches_with_old_folder = recording_matches(&root, id, START_MS);
        fs::create_dir(root.join("1800000000001-3")).unwrap();
        assert!(!recording_matches(&root, id, START_MS));
        fs::remove_dir_all(root).unwrap();
        assert!(matches_with_old_folder);
    }

    #[test]
    fn no_id_status_ignores_previous_unfinished_recording() {
        let root = folder_fixture("unfinished");
        let previous = manifest(
            &root,
            "1799996400000-45464",
            "recording",
            START_MS - 3_600_000,
        );
        write_notes(&previous, "previous notes").unwrap();
        assert_eq!(folder_from_no_id_status(&root), None);
        let current = manifest(&root, "1800000000000-45464", "recording", START_MS);
        assert_eq!(folder_from_no_id_status(&root), Some(current));
        assert_eq!(read_notes(&previous), "previous notes");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_id_status_ignores_completed_recording() {
        let root = folder_fixture("completed");
        manifest(&root, "1800000000000-45464", "complete", START_MS);
        assert_eq!(folder_from_no_id_status(&root), None);
        let current = manifest(&root, "1800000000001-45464", "recording", START_MS + 1);
        assert_eq!(folder_from_no_id_status(&root), Some(current));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_id_status_rejects_two_candidates() {
        let root = folder_fixture("ambiguous");
        manifest(&root, "1800000000000-1", "recording", START_MS);
        manifest(&root, "1800000000001-2", "starting", START_MS + 1);
        assert_eq!(folder_from_no_id_status(&root), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recording_id_wins_over_start_time_candidates() {
        let root = folder_fixture("id");
        let current = manifest(&root, "1800000000000-1", "recording", START_MS);
        manifest(&root, "1800000000001-2", "recording", START_MS + 1);
        assert_eq!(
            find_folder(&root, Some("1800000000000-1"), Some(START_MS)),
            Some(current)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_id_resolves_between_two_simultaneous_folders() {
        let root = folder_fixture("explicit-two");
        let first = manifest(&root, "1800000000000-1", "recording", START_MS);
        let second = manifest(&root, "1800000000001-2", "recording", START_MS + 1);
        assert_eq!(
            find_folder(&root, Some("1800000000000-1"), Some(START_MS)),
            Some(first.clone())
        );
        assert_eq!(
            find_folder(&root, Some("1800000000001-2"), Some(START_MS)),
            Some(second.clone())
        );
        assert_eq!(find_folder_explicit(&root, "1800000000000-1"), Some(first));
        assert_eq!(find_folder_explicit(&root, "1800000000001-2"), Some(second));
        // Time inference alone stays ambiguous with two live candidates.
        assert_eq!(folder_from_no_id_status(&root), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_missing_unsafe_and_foreign_ids_never_fall_back() {
        let root = folder_fixture("explicit-refuse");
        manifest(&root, "1800000000000-1", "recording", START_MS);
        let long = "9".repeat(101);
        let ids = [
            "1800000000001-9".to_owned(),
            "../1800000000000-1".to_owned(),
            "a/b".to_owned(),
            String::new(),
            "-".to_owned(),
            long,
        ];
        for id in &ids {
            assert_eq!(
                find_folder(&root, Some(id), Some(START_MS)),
                None,
                "id {id:?}"
            );
            assert_eq!(find_folder_explicit(&root, id), None, "id {id:?}");
        }
        // The unique recording is still reachable by legacy time matching.
        assert!(folder_from_no_id_status(&root).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_id_status_accepts_starting_within_the_tolerance_only() {
        let root = folder_fixture("tolerance");
        for offset in [-90_001, -90_000, 90_000, 90_001] {
            let current = manifest(&root, "1800000000000-1", "starting", START_MS + offset);
            let expected = (offset.abs() <= 90_000).then(|| current.clone());
            assert_eq!(folder_from_no_id_status(&root), expected, "offset {offset}");
            fs::remove_dir_all(current).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_id_status_requires_a_valid_manifest_and_creation_time() {
        let root = folder_fixture("invalid");
        let folder = root.join("1800000000000-1");
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(folder_from_no_id_status(&root), None);
        for raw in [
            "{",
            r#"{"status":"recording"}"#,
            r#"{"created_at_ms":1800000000000}"#,
            r#"{"status":"recording","created_at_ms":"1800000000000"}"#,
        ] {
            fs::write(folder.join("manifest.json"), raw).unwrap();
            assert_eq!(folder_from_no_id_status(&root), None);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn folder_lookup_requires_start_time_and_never_falls_back_from_an_explicit_id() {
        let root = folder_fixture("no-guess");
        manifest(&root, "1800000000000-1", "recording", START_MS);
        assert_eq!(find_folder(&root, None, None), None);
        for hint in ["", "../1800000000000-1", "1800000000001-1"] {
            assert_eq!(find_folder(&root, Some(hint), Some(START_MS)), None);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_pipeline_failure_is_visible_until_a_summary_arrives() {
        let folder = std::env::temp_dir().join(format!("notes-status-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("notes-failed"), b"failed").unwrap();
        assert_eq!(notes_problem(&folder), Some(NOTES_FAILED));
        for (category, words) in [
            ("HELPER_AUTH", "sign in"),
            ("HELPER_LIMIT", "usage limit"),
            ("timeout", "too long"),
        ] {
            fs::write(folder.join("pipeline-failed.txt"), format!("try 2026-11-14T12:00:00: pipeline-failure stage=notes category={category} kind=claude exit_code=1 deadline_seconds=600 elapsed_seconds=1.000\n")).unwrap();
            let message = notes_problem(&folder).unwrap();
            assert!(message.contains(words));
            assert!(!message.contains(category));
        }
        fs::write(folder.join("english-summary.json"), b"{}").unwrap();
        assert_eq!(notes_problem(&folder), None);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn missing_meeting_keeps_a_recovery_copy_until_the_save_succeeds() {
        let root = std::env::temp_dir().join(format!("notes-recovery-{}", std::process::id()));
        let recovery = root.join("recovery/notes.md");
        assert!(
            preserve_notes(None, "unsaved text", &recovery)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_to_string(&recovery).unwrap(), "unsaved text");
        let folder = root.join("meeting");
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(
            preserve_notes(Some(folder.clone()), "latest text", &recovery).unwrap(),
            Some(folder.clone())
        );
        assert_eq!(read_notes(&folder), "latest text");
        assert!(!recovery.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn both_save_failures_keep_the_draft_retryable() {
        let root = std::env::temp_dir().join(format!("notes-close-failure-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let blocked = root.join("not-a-directory");
        fs::write(&blocked, "block recovery").unwrap();
        let recovery = blocked.join("draft.md");
        let meeting = root.join("missing-meeting");
        let draft = "editable draft";
        assert!(preserve_notes(Some(meeting.clone()), draft, &recovery).is_err());
        fs::create_dir_all(&meeting).unwrap();
        assert_eq!(
            preserve_notes(Some(meeting.clone()), draft, &recovery).unwrap(),
            Some(meeting.clone())
        );
        assert_eq!(read_notes(&meeting), draft);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rolling_lines_come_out_in_spoken_order() {
        let raw = concat!(
            "{\"covered_ms\":{\"system\":9000,\"microphone\":9000}}\n",
            "{\"source\":\"system\",\"start_ms\":5200,\"end_ms\":6000,\"text\":\"Second  line\"}\n",
            "{\"source\":\"microphone\",\"start_ms\":1000,\"end_ms\":2000,\"text\":\"First line\"}\n",
            "{\"source\":\"system\",\"start_ms\":7000,\"end_ms\":7500,\"text\":\"   \"}\n",
            "{\"source\":\"system\",\"start_ms\":8000,"
        );
        let lines = parse_rolling(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            (lines[0].seconds, lines[0].subsec_ms, lines[0].you),
            (1, Some(0), true)
        );
        assert_eq!(lines[0].text, "First line");
        assert_eq!(
            (lines[1].seconds, lines[1].subsec_ms, lines[1].you),
            (5, Some(200), false)
        );
        assert_eq!(lines[1].text, "Second line");
        let untimed = parse_rolling("{\"source\":\"system\",\"text\":\"Untimed\"}\n");
        assert_eq!(untimed.len(), 1);
        assert_eq!((untimed[0].seconds, untimed[0].subsec_ms), (0, None));
    }

    const NAMED_ROLLING: &str = r#"{"source":"system","speaker":"s2","text":"Synthetic words"}
{"source":"system","speaker":"s3","text":"Unmatched"}
{"source":"microphone","speaker":"s2","text":"Local"}"#;

    const RECORDING_NAMES: &str =
        r#"{"status":"recording","speakers":[{"id":"s2","name":"Alice","from":"call_app"}]}"#;

    #[test]
    fn rolling_labels_retry_failed_reads_and_never_use_final_table() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::write(folder.join(ROLLING_FILE), NAMED_ROLLING).unwrap();
        let mut last = None;
        for (step, (manifest, expected)) in [
            (None, None),
            (Some("{"), None),
            (None, None),
            (Some(RECORDING_NAMES), Some("Alice")),
            (
                Some(
                    r#"{"status":"transcribing","speakers":[{"id":"s2","name":"Alice","from":"call_app"}]}"#,
                ),
                Some("Alice"),
            ),
            (
                Some(
                    r#"{"status":"complete","speakers":[{"id":"s2","name":"Bob","from":"call_app"}]}"#,
                ),
                None,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            // New rolling content each step: an unchanged file with no usable names is `Same`.
            let rolling = format!("{NAMED_ROLLING}{}", "\n".repeat(step));
            fs::write(folder.join(ROLLING_FILE), rolling).unwrap();
            if let Some(manifest) = manifest {
                fs::write(folder.join("manifest.json"), manifest).unwrap();
            }
            let Read::Lines(lines, stamp) = read_rolling(folder, last).unwrap() else {
                panic!("expected rolling lines");
            };
            assert_eq!(lines[0].speaker.as_deref(), expected);
            assert_eq!(lines[1].speaker, None);
            assert!(lines[2].you && lines[2].speaker.is_none());
            last = Some(stamp);
            if expected.is_some() {
                assert_eq!(read_rolling(folder, last).unwrap(), Read::Same);
            }
        }
    }

    #[test]
    fn unchanged_rolling_does_not_refresh_while_manifest_is_unreadable() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let manifest = folder.join("manifest.json");
        fs::write(folder.join(ROLLING_FILE), NAMED_ROLLING).unwrap();
        fs::write(&manifest, b"{").unwrap();
        let Read::Lines(_, stamp) = read_rolling(folder, None).unwrap() else {
            panic!("expected initial rolling lines");
        };
        for _ in 0..2 {
            let reads = super::super::file_reads::Scope::begin();
            assert_eq!(read_rolling(folder, Some(stamp)).unwrap(), Read::Same);
            assert_eq!(reads.stats().bytes, 1);
        }
        fs::write(&manifest, RECORDING_NAMES).unwrap();
        let Read::Lines(lines, _) = read_rolling(folder, Some(stamp)).unwrap() else {
            panic!("expected a refresh after the manifest recovered");
        };
        assert_eq!(lines[0].speaker.as_deref(), Some("Alice"));
    }

    fn rolling_row(second: u64, text: &str) -> String {
        let at = second * 1000;
        format!("{{\"source\":\"system\",\"start_ms\":{at},\"end_ms\":{at},\"text\":\"{text}\"}}\n")
    }

    fn add(path: &Path, bytes: impl AsRef<[u8]>) {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(bytes.as_ref()).unwrap();
    }

    fn read_lines(folder: &Path, last: Option<Stamp>) -> (Vec<String>, Stamp) {
        let Read::Lines(lines, stamp) = read_rolling(folder, last).unwrap() else {
            panic!("expected rolling lines");
        };
        (lines.into_iter().map(|line| line.text).collect(), stamp)
    }

    #[test]
    fn read_rolling_lets_a_line_be_added_while_the_file_is_open() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::write(folder.join(ROLLING_FILE), rolling_row(1, "first")).unwrap();
        AFTER_FILE_READ.set(Some(|path| add(path, rolling_row(2, "second"))));
        let (during, stamp) = read_lines(folder, None);
        assert!(AFTER_FILE_READ.take().is_none());
        assert_eq!(during, ["first"]);
        let (after, stamp) = read_lines(folder, Some(stamp));
        assert_eq!(after, ["first", "second"]);
        assert_eq!(read_rolling(folder, Some(stamp)).unwrap(), Read::Same);
        AFTER_FILE_READ.set(Some(|path| add(path, rolling_row(3, "third"))));
        assert_eq!(read_rolling_text(folder).unwrap().len(), 2);
        assert!(AFTER_FILE_READ.take().is_none());
        assert_eq!(read_rolling_text(folder).unwrap().len(), 3);
    }

    #[test]
    fn read_rolling_keeps_whole_lines_when_one_is_added_mid_read() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let path = folder.join(ROLLING_FILE);
        fs::write(&path, rolling_row(1, "first")).unwrap();
        AFTER_FILE_READ.set(Some(|path| {
            add(
                path,
                rolling_row(2, "second") + &rolling_row(3, "third")[..20],
            );
        }));
        let (during, stamp) = read_lines(folder, None);
        assert!(AFTER_FILE_READ.take().is_none());
        assert_eq!(during, ["first"]);
        let (torn, stamp) = read_lines(folder, Some(stamp));
        assert_eq!(torn, ["first", "second"]);
        add(&path, &rolling_row(3, "third")[20..]);
        let (after, _) = read_lines(folder, Some(stamp));
        assert_eq!(after, ["first", "second", "third"]);
    }

    #[test]
    fn read_rolling_returns_whole_lines_when_the_file_grows_on_every_try() {
        fn grow(path: &Path) {
            let row = rolling_row(2, "more");
            add(path, row[20..].to_owned() + &row[..20]);
            AFTER_FILE_READ.set(Some(grow));
        }
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let torn = rolling_row(1, "first") + &rolling_row(2, "more")[..20];
        fs::write(folder.join(ROLLING_FILE), torn).unwrap();
        AFTER_FILE_READ.set(Some(grow));
        let reads = [(); 3].map(|()| read_lines(folder, None).0);
        AFTER_FILE_READ.set(None);
        assert_eq!(reads[0], ["first"]);
        assert_eq!(reads[1], ["first", "more"]);
        assert_eq!(reads[2], ["first", "more", "more"]);
    }

    #[test]
    fn read_rolling_still_refuses_a_file_that_shrinks() {
        fn shrink(path: &Path) {
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_len(file.metadata().unwrap().len() - 1).unwrap();
            AFTER_FILE_READ.set(Some(shrink));
        }
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let path = folder.join(ROLLING_FILE);
        let rows = rolling_row(1, "first") + &rolling_row(2, "second");
        fs::write(&path, &rows).unwrap();
        AFTER_FILE_READ.set(Some(shrink));
        let error = read_rolling(folder, None).unwrap_err();
        AFTER_FILE_READ.set(None);
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::metadata(&path).unwrap().len(), rows.len() as u64 - 5);
        assert_eq!(read_lines(folder, None).0, ["first"]);
    }

    #[test]
    fn read_rolling_reads_again_when_the_file_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::write(folder.join(ROLLING_FILE), rolling_row(1, "old")).unwrap();
        AFTER_FILE_READ.set(Some(|path| {
            fs::rename(path, path.with_extension("old")).unwrap();
            fs::write(path, rolling_row(1, "newer")).unwrap();
        }));
        assert_eq!(read_lines(folder, None).0, ["newer"]);
        assert!(AFTER_FILE_READ.take().is_none());
    }

    #[test]
    fn a_meeting_in_parts_reads_its_live_text_while_a_line_is_added() {
        use crate::core::meeting_parts::{Meeting, Part, Phase};
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("100-1");
        fs::create_dir(&folder).unwrap();
        let path = folder.join(ROLLING_FILE);
        fs::write(&path, rolling_row(1, "first")).unwrap();
        let meeting = Meeting {
            id: "100-1".into(),
            parts: vec![Part {
                id: "100-1".into(),
                started_ms: 100,
                duration_ms: 0,
            }],
            phase: Phase::Recording,
            ..Default::default()
        };
        let texts = || -> Vec<String> {
            let text = meeting.view_text(temp.path()).unwrap();
            let lines = crate::core::parse_transcript(&text);
            lines.into_iter().map(|line| line.text).collect()
        };
        AFTER_FILE_READ.set(Some(|path| {
            let row = rolling_row(3, "\u{e9}t\u{e9}");
            let cut = row.find('\u{e9}').unwrap() + 1;
            add(path, rolling_row(2, "second"));
            add(path, &row.as_bytes()[..cut]);
        }));
        assert_eq!(texts(), ["first"]);
        assert!(AFTER_FILE_READ.take().is_none());
        assert_eq!(texts(), ["first", "second"]);
        let row = rolling_row(3, "\u{e9}t\u{e9}");
        add(&path, &row.as_bytes()[row.find('\u{e9}').unwrap() + 1..]);
        assert_eq!(texts(), ["first", "second", "\u{e9}t\u{e9}"]);
    }

    #[test]
    fn card_reads_rolling_text_without_speaker_resolution() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::write(folder.join(ROLLING_FILE), NAMED_ROLLING).unwrap();
        fs::write(folder.join("manifest.json"), RECORDING_NAMES).unwrap();
        let reads = crate::core::file_reads::Scope::begin();
        let lines = read_rolling_text(folder).unwrap();
        assert_eq!(reads.stats().reads, 1);
        assert_eq!(lines[0].text, "Synthetic words");
        assert!(lines[0].speaker.is_none());
    }

    #[test]
    fn rolling_keeps_a_row_with_a_non_string_speaker() {
        let lines = parse_rolling(r#"{"source":"system","speaker":42,"text":"Still here"}"#);
        assert_eq!(lines[0].text, "Still here");
        assert!(lines[0].speaker.is_none());
    }

    #[test]
    fn absent_notes_open_empty_and_missing_folders_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("meeting");
        assert_eq!(
            read_notes_for_edit(&folder).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        fs::create_dir(&folder).unwrap();
        let snapshot = read_notes_for_edit(&folder).unwrap();
        assert_eq!(snapshot.text(), "");
        assert!(snapshot.bytes.is_empty());
        save_notes_if_unchanged(&folder, &snapshot, "first note\n").unwrap();
        assert_eq!(fs::read(folder.join(NOTES_FILE)).unwrap(), b"first note\n");
    }

    #[test]
    fn empty_file_presence_is_part_of_stale_comparison() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let notes = folder.join(NOTES_FILE);
        fs::write(&notes, b"").unwrap();
        let present = read_notes_for_edit(folder).unwrap();
        assert!(present.exists());
        fs::remove_file(&notes).unwrap();
        assert!(matches!(
            save_notes_if_unchanged(folder, &present, "draft"),
            Err(SaveNotesError::Stale { .. })
        ));
        let missing = read_notes_for_edit(folder).unwrap();
        assert!(!missing.exists());
        fs::write(&notes, b"").unwrap();
        assert!(matches!(
            save_notes_if_unchanged(folder, &missing, "draft"),
            Err(SaveNotesError::Stale { .. })
        ));
    }

    #[test]
    fn captured_notes_round_trip_byte_exact() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let captured = "  first point\n\nsecond point  \n";
        write_notes(folder, captured).unwrap();
        let snapshot = read_notes_for_edit(folder).unwrap();
        assert_eq!(snapshot.text(), captured);
        save_notes_if_unchanged(folder, &snapshot, snapshot.text()).unwrap();
        assert_eq!(
            fs::read(folder.join(NOTES_FILE)).unwrap(),
            captured.as_bytes()
        );
    }

    #[test]
    fn imported_notes_keep_a_bom_byte_exact() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let imported = b"\xEF\xBB\xBF  imported note\r\n\r\n";
        fs::write(folder.join(NOTES_FILE), imported).unwrap();
        let snapshot = read_notes_for_edit(folder).unwrap();
        assert_eq!(snapshot.text(), "\u{feff}  imported note\r\n\r\n");
        save_notes_if_unchanged(folder, &snapshot, snapshot.text()).unwrap();
        assert_eq!(fs::read(folder.join(NOTES_FILE)).unwrap(), imported);
    }

    #[test]
    fn clearing_notes_is_allowed() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        write_notes(folder, "temporary note\n").unwrap();
        let snapshot = read_notes_for_edit(folder).unwrap();
        save_notes_if_unchanged(folder, &snapshot, "").unwrap();
        assert_eq!(fs::read(folder.join(NOTES_FILE)).unwrap(), b"");
    }

    #[test]
    fn stale_notes_keep_the_draft_and_report_current_text() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        write_notes(folder, "opened text\n").unwrap();
        let snapshot = read_notes_for_edit(folder).unwrap();
        write_notes(folder, "current text\n").unwrap();
        let error = save_notes_if_unchanged(folder, &snapshot, "draft text\n").unwrap_err();
        match error {
            SaveNotesError::Stale { current } => assert_eq!(current, "current text\n"),
            other => panic!("expected stale notes, got {other:?}"),
        }
        assert_eq!(
            fs::read(folder.join(NOTES_FILE)).unwrap(),
            b"current text\n"
        );
    }

    #[test]
    fn scoped_cached_bytes_do_not_hide_an_intervening_edit() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        write_notes(folder, "opened text\n").unwrap();
        let _scope = crate::core::file_reads::Scope::begin();
        let snapshot = read_notes_for_edit(folder).unwrap();
        fs::write(folder.join(NOTES_FILE), "current text\n").unwrap();
        let error = save_notes_if_unchanged(folder, &snapshot, "draft text\n").unwrap_err();
        match error {
            SaveNotesError::Stale { current } => assert_eq!(current, "current text\n"),
            other => panic!("expected stale notes, got {other:?}"),
        }
        assert_eq!(
            fs::read(folder.join(NOTES_FILE)).unwrap(),
            b"current text\n"
        );
    }

    #[test]
    fn deleted_meetings_refuse_read_and_save() {
        let temp = tempfile::tempdir().unwrap();
        let _scoped = ScopedPaths::begin(temp.path());
        let id = "1800000000000-1";
        let folder = crate::core::meetings_dir().join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(NOTES_FILE), "kept note").unwrap();
        let snapshot = read_notes_for_edit(&folder).unwrap();
        let suppression = crate::core::state_dir().join("local/deleted-meeting-ids.json");
        fs::create_dir_all(suppression.parent().unwrap()).unwrap();
        fs::write(suppression, format!("{{\"{id}\":\"transaction\"}}")).unwrap();
        assert_eq!(
            read_notes_for_edit(&folder).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(matches!(
            save_notes_if_unchanged(&folder, &snapshot, "draft"),
            Err(SaveNotesError::DeletedOrNotFound)
        ));
    }

    #[test]
    fn a_removed_folder_is_refused_instead_of_recreated() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("meeting");
        fs::create_dir(&folder).unwrap();
        let snapshot = read_notes_for_edit(&folder).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert!(matches!(
            save_notes_if_unchanged(&folder, &snapshot, "draft"),
            Err(SaveNotesError::DeletedOrNotFound)
        ));
        assert!(!folder.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_is_io_and_preserves_the_current_file() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("meeting");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(NOTES_FILE), "current\n").unwrap();
        let snapshot = read_notes_for_edit(&folder).unwrap();
        let original = fs::metadata(&folder).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_mode(0o500);
        fs::set_permissions(&folder, readonly).unwrap();
        let result = save_notes_if_unchanged(&folder, &snapshot, "draft\n");
        fs::set_permissions(&folder, original).unwrap();
        assert!(
            matches!(result, Err(SaveNotesError::Io(_))),
            "expected write io error, got {result:?}"
        );
        assert_eq!(fs::read(folder.join(NOTES_FILE)).unwrap(), b"current\n");
    }

    #[test]
    fn oversized_notes_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::write(
            folder.join(NOTES_FILE),
            vec![b'a'; NOTES_MAX_BYTES as usize + 1],
        )
        .unwrap();
        assert_eq!(
            read_notes_for_edit(folder).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn oversized_replacements_are_refused_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        write_notes(folder, "current\n").unwrap();
        let snapshot = read_notes_for_edit(folder).unwrap();
        let oversized = "a".repeat(NOTES_MAX_BYTES as usize + 1);
        let result = save_notes_if_unchanged(folder, &snapshot, &oversized);
        match &result {
            Err(SaveNotesError::Io(error)) => {
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            }
            other => panic!("expected invalid-input error, got {other:?}"),
        }
        assert_eq!(fs::read(folder.join(NOTES_FILE)).unwrap(), b"current\n");
    }

    #[test]
    fn invalid_utf8_notes_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        fs::write(folder.join(NOTES_FILE), [0xff, b'a']).unwrap();
        assert_eq!(
            read_notes_for_edit(folder).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn notes_round_trip_and_replace() {
        let dir = std::env::temp_dir().join(format!("live-notes-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(read_notes(&dir), "");
        write_notes(&dir, "- first point\n- second point\n").unwrap();
        assert_eq!(read_notes(&dir), "- first point\n- second point");
        write_notes(&dir, "changed").unwrap();
        assert_eq!(read_notes(&dir), "changed");
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_folder_is_an_error_not_a_new_folder() {
        let dir = std::env::temp_dir().join("live-notes-test-missing-folder");
        assert!(write_notes(&dir, "x").is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn startup_close_never_overwrites_the_previous_unfinished_meeting() {
        let root = std::env::temp_dir().join(format!("live-startup-close-{}", std::process::id()));
        let previous = root.join("1800000000000-1");
        fs::create_dir_all(&previous).unwrap();
        write_notes(&previous, "meeting A notes").unwrap();
        let recovery = root.join("recovery/1800000060000.md");
        for hint in [None, Some("1800000060000-1"), Some("../1800000000000-1")] {
            let folder = find_folder(&root, hint, None);
            assert_eq!(folder, None);
            assert!(
                preserve_notes(folder, "meeting B draft", &recovery)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(read_notes(&previous), "meeting A notes");
            assert_eq!(fs::read_to_string(&recovery).unwrap(), "meeting B draft");
        }
        let current = root.join("1800000060000-1");
        fs::create_dir_all(&current).unwrap();
        let folder = find_folder(&root, Some("1800000060000-1"), None);
        assert_eq!(
            preserve_notes(folder, "meeting B draft", &recovery).unwrap(),
            Some(current.clone())
        );
        assert_eq!(read_notes(&previous), "meeting A notes");
        assert_eq!(read_notes(&current), "meeting B draft");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn recovery_part_reads_identity_and_length_with_exclusive_writer_open() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;

        let temp = tempfile::tempdir().unwrap();
        let start_ms: i64 = 1_765_262_401_000;
        let id = format!("{start_ms}-1");
        let folder = temp.path().join(&id);
        fs::create_dir_all(&folder).unwrap();
        let manifest = serde_json::json!({
            "id": id,
            "status": "recording",
            "created_at_ms": start_ms,
        });
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();

        let mic = folder.join("microphone.wav");
        let mut writer = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .share_mode(0)
            .open(&mic)
            .unwrap();
        writer.write_all(&[0; 48]).unwrap();
        writer.flush().unwrap();

        let (found_id, audio) = recovery_part(temp.path(), start_ms).unwrap();
        assert_eq!(found_id, id);
        let sample = audio[0].expect("microphone.wav sample should be readable with access 0");
        assert_eq!(sample.len, 48);
        assert_eq!(audio[1], None);
    }
}
