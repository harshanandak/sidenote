//! The exact transcript Sidenote uses, independent of routed output.
use crate::core::{
    file_reads, meeting_delete, meeting_job, meeting_parts, meeting_router::inputs::Snapshot,
    paths, recording_source::revision::file, store_io,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Deserialize, Serialize)]
struct Record {
    version: u8,
    revision: String,
    key: String,
    manifest_key: String,
    checked_at_ms: i64,
    candidate: Option<String>,
    changed: bool,
}

fn revision(bytes: &[u8]) -> String {
    format!("t1:{}", blake3::hash(bytes).to_hex())
}

fn path(state: &Path, id: &str) -> PathBuf {
    state.join(format!("local/transcript-source/{id}.json"))
}

fn load(state: &Path, id: &str) -> io::Result<Option<Record>> {
    // The sweep and routing worker validate the ID before taking the deletion claim.
    match store_io::read::<Option<Record>>(&path(state, id))? {
        Some(record) if record.version != 1 => Err(store_io::invalid("Unknown source version")),
        record => Ok(record),
    }
}

pub(crate) fn changed(state: &Path, id: &str) -> io::Result<bool> {
    Ok(load(state, id)?.is_some_and(|record| record.changed))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Track {
    System,
    Microphone,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HexRow {
    source: Track,
    start_ms: u64,
    end_ms: u64,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speaker: Option<NonZeroU32>,
}

fn hex_written(bytes: &[u8]) -> bool {
    bytes.is_empty()
        || bytes.strip_suffix(b"\n").is_some_and(|body| {
            body.split(|byte| *byte == b'\n').all(|line| {
                serde_json::from_slice::<HexRow>(line)
                    .ok()
                    .and_then(|row| serde_json::to_vec(&row).ok())
                    .is_some_and(|encoded| encoded == line)
            })
        })
}

fn publication_fingerprint(manifest: &serde_json::Value) -> bool {
    let notes = &manifest["notes"];
    notes["elapsed_ms"].as_u64() == Some(0)
        && notes["excerpt_chars"]
            .as_u64()
            .is_some_and(|count| notes["transcript_chars"].as_u64() == Some(count))
}

pub(crate) fn sweep_meeting(state: &Path, meetings: &Path, id: &str) -> io::Result<()> {
    let folder = meetings.join(id);
    store_io::reject_reparse(&folder)?;
    let Some(_writer) = meeting_delete::try_claim_write(state, id)? else {
        return Ok(());
    };
    let _notes = meeting_job::try_claim(&folder)?;
    if meeting_parts::held(state, id)? {
        return Ok(());
    }

    let manifest_path = folder.join("manifest.json");
    let transcript_path = folder.join("transcript.ndjson");
    let original_dir = folder.join("hex-original");
    let original_path = original_dir.join("transcript.ndjson");
    store_io::reject_reparse(&original_dir)?;
    let live_key = file(&transcript_path)?;
    let mut key = format!("{live_key}:{}", file(&original_path)?);
    let manifest_key = file(&manifest_path)?;
    let now = chrono::Utc::now().timestamp_millis();
    let previous = load(state, id)?;
    if previous.as_ref().is_some_and(|record| {
        record.key == key
            && record.manifest_key == manifest_key
            && record.candidate.is_none()
            && (0..DAY_MS).contains(&now.saturating_sub(record.checked_at_ms))
    }) {
        return Ok(());
    }

    let read_manifest = || Snapshot::read_file(&manifest_path, 1024 * 1024);
    let manifest_bytes = read_manifest()?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)?;
    if manifest["status"].as_str() != Some("complete") {
        return Ok(());
    }
    let transcript = Snapshot::read_file(&transcript_path, file_reads::STORE_MAX)?;
    let original = super::transcript::capture_transcript_override(&folder, file_reads::STORE_MAX)?;
    if read_manifest()? != manifest_bytes {
        return Ok(());
    }

    let live_revision = revision(&transcript);
    let mut current = match (&original, &previous) {
        (Some(bytes), _) => revision(bytes),
        (None, Some(record)) => record.revision.clone(),
        (None, None) => live_revision.clone(),
    };
    let prior_candidate = previous.as_ref().and_then(|r| r.candidate.as_ref());
    let mut candidate = None;
    if current != live_revision
        && (original.is_none() || (hex_written(&transcript) && !publication_fingerprint(&manifest)))
    {
        if prior_candidate == Some(&live_revision) {
            if original.is_some() {
                // Keep the captured live key so a concurrent Hex replacement triggers a recheck.
                store_io::atomic_write(&original_path, &transcript)?;
                key = format!("{live_key}:{}", file(&original_path)?);
            }
            current = live_revision;
        } else {
            candidate = Some(live_revision);
        }
    }
    let changed = previous.is_some_and(|record| record.changed || record.revision != current);
    let record = Record {
        version: 1,
        revision: current,
        key,
        manifest_key,
        checked_at_ms: now,
        candidate,
        changed,
    };
    store_io::write(&path(state, id), &record)
}

pub(crate) fn sweep(state: &Path, meetings: &Path) {
    if paths::read_only() || meetings == meeting_parts::inputs(state) {
        return;
    }
    let entries = match fs::read_dir(meetings) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            let kind = error.kind();
            crate::listener::log(&format!("transcript source scan io_error kind={kind:?}"));
            return;
        }
    };
    for entry in entries.flatten() {
        if let Some(id) = entry.file_name().to_str()
            && super::queue::valid_id(id)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Err(error) = sweep_meeting(state, meetings, id)
            && !meeting_delete::busy(&error)
            && error.kind() != io::ErrorKind::NotFound
        {
            let kind = error.kind();
            crate::listener::log(&format!("transcript source check io_error kind={kind:?}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const ID: &str = "123-1";
    const COMPLETE: &str = r#"{"status":"complete"}"#;
    const PUBLISHED: &str =
        r#"{"status":"complete","notes":{"elapsed_ms":0,"excerpt_chars":7,"transcript_chars":7}}"#;
    const KEPT: &str = r#"{"source":"system","start_ms":0,"end_ms":100,"text":"Keep this"}
"#;
    const LEGACY: &str = r#"{"source": "system", "start_ms": 0, "end_ms": 100, "text": "English"}
"#;
    const ORIGINAL: &str = r#"{"source":"system","start_ms":0,"end_ms":100,"text":"Keep this"}
{"source":"system","start_ms":100,"end_ms":200,"text":"Delete this"}
"#;

    struct Fixture {
        root: tempfile::TempDir,
        folder: PathBuf,
    }

    impl Fixture {
        fn new(saved: bool) -> Self {
            let root = tempfile::tempdir().unwrap();
            let folder = root.path().join("meetings").join(ID);
            fs::create_dir_all(&folder).unwrap();
            let fixture = Self { root, folder };
            fixture.write("manifest.json", COMPLETE);
            fixture.write("transcript.ndjson", ORIGINAL);
            if saved {
                fs::create_dir(fixture.folder.join("hex-original")).unwrap();
                fixture.write("hex-original/transcript.ndjson", ORIGINAL);
            }
            fixture
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.folder.join(name), text).unwrap();
        }

        fn sweep(&self) -> Record {
            sweep_meeting(self.root.path(), self.folder.parent().unwrap(), ID).unwrap();
            load(self.root.path(), ID).unwrap().unwrap()
        }

        fn saved(&self) -> String {
            fs::read_to_string(self.folder.join("hex-original/transcript.ndjson")).unwrap()
        }

        fn assert_rejected(&self) {
            assert!(self.sweep().candidate.is_none());
            assert!(!self.sweep().changed);
            assert_eq!(self.saved(), ORIGINAL);
        }
    }

    #[test]
    fn interrupted_publication_keeps_the_original() {
        for manifest in [COMPLETE, PUBLISHED] {
            let f = Fixture::new(true);
            f.write("manifest.json", manifest);
            f.write("transcript.ndjson", LEGACY);
            f.assert_rejected();
        }
    }

    #[test]
    fn hex_edit_replaces_the_original_on_the_second_sweep() {
        let f = Fixture::new(true);
        f.write("transcript.ndjson", KEPT);
        let pending = f.sweep();
        assert_eq!(pending.candidate, Some(revision(KEPT.as_bytes())));
        assert_eq!(f.saved(), ORIGINAL);
        assert!(f.sweep().changed);
        assert_eq!(f.saved(), KEPT);
        let rendered = super::super::transcript::read(&f.folder).unwrap();
        assert!(rendered.contains("Keep this"));
        assert!(!rendered.contains("Delete this"));
    }

    #[test]
    fn equal_timestamps_do_not_hide_an_edit() {
        let f = Fixture::new(true);
        let mut options = fs::OpenOptions::new();
        options.write(true);
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let set_times = || {
            let original = "hex-original/transcript.ndjson";
            for path in ["manifest.json", "transcript.ndjson", original] {
                let file = options.open(f.folder.join(path)).unwrap();
                file.set_modified(time).unwrap();
            }
        };
        set_times();
        assert!(!f.sweep().changed);
        f.write("transcript.ndjson", KEPT);
        set_times();
        assert!(f.sweep().candidate.is_some());
        assert!(f.sweep().changed);
        assert_eq!(f.saved(), KEPT);
    }

    #[test]
    fn partial_transcript_beside_a_publication_is_ignored() {
        for (bytes, manifest) in [(KEPT, PUBLISHED), ("", PUBLISHED), (&KEPT[..20], COMPLETE)] {
            let f = Fixture::new(true);
            f.write("manifest.json", manifest);
            f.write("transcript.ndjson", bytes);
            f.assert_rejected();
        }
    }

    #[test]
    fn republication_after_an_adopted_edit_keeps_the_edit() {
        let f = Fixture::new(true);
        f.write("transcript.ndjson", KEPT);
        f.sweep();
        assert!(f.sweep().changed);
        f.write("transcript.ndjson", LEGACY);
        assert!(f.sweep().candidate.is_none());
        assert_eq!(f.saved(), KEPT);
    }

    #[test]
    fn meeting_without_an_original_tracks_hex_revision() {
        let f = Fixture::new(false);
        assert_eq!(f.sweep().revision, revision(ORIGINAL.as_bytes()));
        f.write("transcript.ndjson", KEPT);
        assert!(!f.sweep().changed);
        assert_eq!(f.sweep().revision, revision(KEPT.as_bytes()));
        assert!(f.sweep().changed);
    }
}
