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

pub(crate) fn path(state: &Path, id: &str) -> PathBuf {
    state.join(format!("local/transcript-source/{id}.json"))
}

pub(super) fn capture(
    state: &Path,
    folder: &Path,
    id: &str,
) -> io::Result<(Vec<u8>, Option<String>)> {
    capture_with(state, folder, id, || super::transcript::captured(folder))
}

pub(super) fn capture_with<B: AsRef<[u8]>>(
    state: &Path,
    folder: &Path,
    id: &str,
    read: impl FnOnce() -> io::Result<B>,
) -> io::Result<(B, Option<String>)> {
    let keys = || -> io::Result<_> {
        let live = file(&folder.join("transcript.ndjson"))?;
        let original = file(&folder.join("hex-original/transcript.ndjson"))?;
        Ok((
            format!("{live}:{original}"),
            file(&folder.join("manifest.json"))?,
        ))
    };
    let before = keys();
    let bytes = read()?;
    let accepted = (|| {
        let (key, manifest_key) = before.ok()?;
        let raw = Snapshot::read_file(&path(state, id), 4096).ok()?;
        let record: Record = serde_json::from_slice(&raw).ok()?;
        (record.version == 1
            && record.candidate.is_none()
            && record.key == key
            && record.manifest_key == manifest_key
            && record.revision == revision(bytes.as_ref())
            && keys().ok()? == (key, manifest_key))
            .then_some(record.revision)
    })();
    Ok((bytes, accepted))
}

fn load(state: &Path, id: &str) -> io::Result<Option<Record>> {
    // The sweep and routing worker validate the ID before taking the deletion claim.
    match store_io::read::<Option<Record>>(&path(state, id))? {
        Some(record) if record.version != 1 => Err(store_io::invalid("Unknown source version")),
        record => Ok(record),
    }
}

pub(crate) fn routing_state(state: &Path, id: &str) -> io::Result<(bool, bool)> {
    Ok(load(state, id)?.map_or((false, false), |record| {
        (record.changed, record.candidate.is_some())
    }))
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
    speaker: Option<String>,
}

fn valid_speaker(saved: &str) -> bool {
    saved.strip_prefix('s').is_some_and(|number| {
        number
            .parse::<NonZeroU32>()
            .is_ok_and(|id| id.to_string() == number)
    })
}

fn hex_written(bytes: &[u8]) -> bool {
    bytes.is_empty()
        || bytes.strip_suffix(b"\n").is_some_and(|body| {
            body.split(|byte| *byte == b'\n').all(|line| {
                serde_json::from_slice::<HexRow>(line)
                    .ok()
                    .filter(|row| row.speaker.as_deref().is_none_or(valid_speaker))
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

#[cfg(test)]
pub(crate) fn sweep_meeting(state: &Path, meetings: &Path, id: &str) -> io::Result<()> {
    sweep_with(state, meetings, id, || Ok(()))
}

#[cfg(test)]
fn sweep_with(
    state: &Path,
    meetings: &Path,
    id: &str,
    before_replace: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    sweep_with_held(state, meetings, id, None, before_replace)
}

/// `held_ids` is the corpus scan computed once by [`sweep`]; a part claimed
/// mid-sweep is the caller's race, as it was between the per-folder check
/// and the claim each folder takes here.
fn sweep_with_held(
    state: &Path,
    meetings: &Path,
    id: &str,
    held_ids: Option<&std::collections::BTreeSet<String>>,
    before_replace: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let folder = meetings.join(id);
    store_io::reject_reparse(&folder)?;
    // Routing holds the shared claim from admission through publication.
    let Some(_writer) = meeting_delete::try_claim_source_edit(state, id)? else {
        return Ok(());
    };
    let _notes = meeting_job::try_claim(&folder)?;
    let held = match held_ids {
        Some(ids) => ids.contains(id),
        None => meeting_parts::held(state, id)?,
    };
    if held {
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

    let valid = || hex_written(&transcript);
    if original.is_none() && previous.is_none() && !valid() {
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
        && valid()
        && (original.is_none() || !publication_fingerprint(&manifest))
    {
        if prior_candidate == Some(&live_revision) {
            if original.is_some() {
                // Keep the captured live key so a concurrent Hex replacement triggers a recheck.
                before_replace()?;
                store_io::atomic_replace(&original_path, &transcript)?;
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
    let held_ids = meeting_parts::held_ids(state).ok();
    for entry in entries.flatten() {
        if let Some(id) = entry.file_name().to_str()
            && super::queue::valid_id(id)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Err(error) = sweep_with_held(state, meetings, id, held_ids.as_ref(), || Ok(()))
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

    const ID: &str = "123-1";
    const COMPLETE: &str = r#"{"status":"complete"}"#;
    const KEPT: &str = r#"{"source":"system","start_ms":0,"end_ms":100,"text":"Keep this"}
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
    }

    #[test]
    fn meeting_without_an_original_tracks_hex_revision() {
        let f = Fixture::new(false);
        f.write("transcript.ndjson", &KEPT[..20]);
        sweep_meeting(f.root.path(), f.folder.parent().unwrap(), ID).unwrap();
        assert!(load(f.root.path(), ID).unwrap().is_none());
        f.write("transcript.ndjson", ORIGINAL);
        assert_eq!(f.sweep().revision, revision(ORIGINAL.as_bytes()));
        f.write("transcript.ndjson", &KEPT[..20]);
        assert!(f.sweep().candidate.is_none());
        assert!(!f.sweep().changed);
        f.write("transcript.ndjson", KEPT);
        assert!(!f.sweep().changed);
        assert_eq!(f.sweep().revision, revision(KEPT.as_bytes()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn adoption_does_not_recreate_a_trashed_meeting() {
        let f = Fixture::new(true);
        f.write("transcript.ndjson", KEPT);
        assert!(f.sweep().candidate.is_some());
        let trashed = f.root.path().join("trashed");
        let result = sweep_with(f.root.path(), f.folder.parent().unwrap(), ID, || {
            fs::rename(&f.folder, &trashed)
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!f.folder.exists());
        assert!(!load(f.root.path(), ID).unwrap().unwrap().changed);
    }
}

#[cfg(tenwh_r2)]
pub fn seed_r2(state: &Path, folder: &Path, id: &str) {
    let live = folder.join("transcript.ndjson");
    let rev = revision(&fs::read(&live).unwrap());
    let rec = Record {
        version: 1,
        revision: rev.clone(),
        key: format!(
            "{}:{}",
            file(&live).unwrap(),
            file(&folder.join("hex-original/transcript.ndjson")).unwrap()
        ),
        manifest_key: file(&folder.join("manifest.json")).unwrap(),
        checked_at_ms: 1700000000000,
        candidate: None,
        changed: false,
    };
    let target = path(state, id);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, serde_json::to_vec(&rec).unwrap()).unwrap();
    fs::write(folder.join(&meeting_job::contract().lock_file), b"").unwrap();
    let (bytes, stamp) =
        Snapshot::read_stamped(&folder.join("english-transcript.md"), file_reads::STORE_MAX)
            .unwrap();
    super::freshness::record(state, folder, id, &bytes, &rev, stamp);
    assert!(
        state
            .join(format!("local/notes-receipts-v1/{id}.json"))
            .is_file()
    );
}
