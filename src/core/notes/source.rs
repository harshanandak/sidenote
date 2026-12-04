//! The exact transcript Sidenote uses, independent of routed output.
use crate::core::{
    file_reads, meeting_delete, meeting_job, meeting_parts, meeting_router::inputs::Snapshot,
    paths, recording_source::revision::file, store_io,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const ENGLISH_TRANSCRIPT: &str = "english-transcript.md";
const SUMMARY: &str = "english-summary.json";
const SUMMARY_MARKDOWN: &str = "english-summary.md";

#[derive(Default, Deserialize, Serialize)]
struct Record {
    version: u8,
    revision: String,
    key: String,
    manifest_key: String,
    checked_at_ms: i64,
    candidate: Option<String>,
    changed: bool,
    #[serde(default)]
    artifacts: BTreeMap<String, Vec<Artifact>>,
}

#[derive(Deserialize, Serialize)]
struct Artifact {
    key: String,
    digest: String,
    revision: String,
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

fn digest(bytes: &[u8]) -> String {
    format!("b3:{}", blake3::hash(bytes).to_hex())
}

fn remember(entries: &mut Vec<Artifact>, entry: Artifact) {
    entries.retain(|known| known.digest != entry.digest);
    for known in entries.iter_mut().filter(|known| known.key == entry.key) {
        known.key.clear();
    }
    entries.insert(0, entry);
    entries.truncate(2);
}

/// Called under the notes claim, before publishing the artifact bytes.
pub(crate) fn record(
    state: &Path,
    id: &str,
    name: &str,
    bytes: &[u8],
    revision: &str,
) -> io::Result<()> {
    if !super::queue::valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    let mut record = load(state, id)?.unwrap_or_else(|| Record {
        version: 1,
        revision: revision.to_owned(),
        ..Record::default()
    });
    remember(
        record.artifacts.entry(name.to_owned()).or_default(),
        Artifact {
            key: String::new(),
            digest: digest(bytes),
            revision: revision.to_owned(),
        },
    );
    store_io::write(&path(state, id), &record)
}

fn artifacts(
    state: &Path,
    folder: &Path,
    id: &str,
) -> impl Iterator<Item = (&'static str, PathBuf)> {
    [
        ENGLISH_TRANSCRIPT,
        SUMMARY,
        SUMMARY_MARKDOWN,
        "quick-title.json",
        "tasks.json",
    ]
    .into_iter()
    .map(move |name| (name, folder.join(name)))
    .chain([
        (
            "transcript.segments.v1.json",
            state.join(format!(
                "local/transcripts/{id}/transcript.segments.v1.json"
            )),
        ),
        (
            "draft-summary.json",
            state.join(format!("local/draft-summaries/{id}.json")),
        ),
    ])
}

fn remove_artifact(path: &Path, expected: Option<&str>) -> io::Result<()> {
    let remove = || {
        store_io::reject_reparse(path)?;
        #[cfg(target_os = "linux")]
        let parent = store_io::checked_parent_existing(path)?;
        #[cfg(target_os = "linux")]
        let path = &parent
            .path
            .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        if let Some(key) = expected
            && file(path)? != key
        {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        fs::remove_file(path)
    };
    match remove() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn sweep_artifacts(
    state: &Path,
    folder: &Path,
    id: &str,
    source: &mut Record,
    prior: &str,
    transcript: Option<&[u8]>,
    rehash: bool,
) -> io::Result<bool> {
    let mut changed = false;
    for (name, path) in artifacts(state, folder, id) {
        if !path.try_exists()? {
            continue;
        }
        let key = file(&path)?;
        let entries = source.artifacts.entry(name.to_owned()).or_default();
        if !rehash
            && entries
                .iter()
                .any(|entry| entry.key == key && entry.revision == source.revision)
        {
            continue;
        }
        let bytes = Snapshot::read_file(&path, file_reads::STORE_MAX)?;
        let observed = digest(&bytes);
        let used = entries.iter().find(|entry| entry.digest == observed);
        let used_revision = used.map_or(prior, |entry| entry.revision.as_str());
        if file(&path)? != key {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if used_revision == source.revision {
            let revision = used_revision.to_owned();
            remember(
                entries,
                Artifact {
                    key,
                    digest: observed,
                    revision,
                },
            );
        } else if name == ENGLISH_TRANSCRIPT {
            let captured;
            let transcript = if let Some(bytes) = transcript {
                bytes
            } else {
                captured = super::transcript::captured(folder)?;
                &captured
            };
            if revision(transcript) != source.revision {
                continue;
            }
            let rendered = super::transcript::render(&String::from_utf8_lossy(transcript));
            let bytes = rendered.as_bytes();
            record(state, id, name, bytes, &source.revision)?;
            store_io::atomic_write(&path, bytes)?;
            remember(
                entries,
                Artifact {
                    key: file(&path)?,
                    digest: digest(bytes),
                    revision: source.revision.clone(),
                },
            );
        } else {
            if name == SUMMARY {
                remove_artifact(&folder.join(SUMMARY_MARKDOWN), None)?;
            }
            remove_artifact(&path, Some(&key))?;
            entries.retain(|entry| entry.digest != observed);
            if name == SUMMARY {
                source.artifacts.remove(SUMMARY_MARKDOWN);
            }
        }
        changed = true;
    }
    source.artifacts.retain(|_, entries| !entries.is_empty());
    Ok(changed)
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
    let mut previous = load(state, id)?;
    let rehash = previous
        .as_ref()
        .is_some_and(|record| !(0..DAY_MS).contains(&now.saturating_sub(record.checked_at_ms)));
    if let Some(record) = previous.as_mut().filter(|record| {
        record.key == key
            && record.manifest_key == manifest_key
            && record.candidate.is_none()
            && !rehash
    }) {
        let prior = record.revision.clone();
        if sweep_artifacts(state, &folder, id, record, &prior, None, false)? {
            store_io::write(&path(state, id), record)?;
        }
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
    let mut source_bytes = original.as_deref().unwrap_or(&transcript);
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
            source_bytes = &transcript;
        } else {
            candidate = Some(live_revision);
        }
    }
    let prior = previous
        .as_ref()
        .map_or(current.clone(), |record| record.revision.clone());
    let changed = previous
        .as_ref()
        .is_some_and(|record| record.changed || record.revision != current);
    let mut record = Record {
        version: 1,
        revision: current,
        key,
        manifest_key,
        checked_at_ms: now,
        candidate,
        changed,
        artifacts: previous.map(|record| record.artifacts).unwrap_or_default(),
    };
    sweep_artifacts(
        state,
        &folder,
        id,
        &mut record,
        &prior,
        Some(source_bytes),
        rehash,
    )?;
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
    fn hex_written_requires_canonical_speaker_ids() {
        let row = |speaker| {
            format!(
                "{{\"source\":\"system\",\"start_ms\":0,\"end_ms\":100,\"text\":\"Keep this\",\"speaker\":{speaker}}}\n"
            )
        };
        assert!(hex_written(row(r#""s2""#).as_bytes()));
        for speaker in ["2", r#""s0""#, r#""s02""#, r#""s+2""#, r#""s4294967296""#] {
            assert!(!hex_written(row(speaker).as_bytes()));
        }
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

    #[test]
    fn adopted_edit_removes_stale_notes_and_rewrites_the_transcript() {
        let f = Fixture::new(true);
        for (_, path) in artifacts(f.root.path(), &f.folder, ID) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "Delete this").unwrap();
        }
        let edited = KEPT.replace("\"Keep this\"}", "\"Keep this\",\"speaker\":\"s2\"}");
        f.write("transcript.ndjson", &edited);
        assert!(f.sweep().candidate.is_some());
        let record = f.sweep();
        assert!(record.changed);
        for (name, path) in artifacts(f.root.path(), &f.folder, ID) {
            if name == ENGLISH_TRANSCRIPT {
                let rendered = fs::read_to_string(path).unwrap();
                assert!(rendered.contains("s2 (English): Keep this"));
                assert!(!rendered.contains("Delete this"));
                assert_eq!(
                    record.artifacts[name][0].digest,
                    digest(rendered.as_bytes())
                );
                assert_eq!(record.artifacts[name][0].revision, record.revision);
            } else {
                assert!(!path.exists(), "{name}");
                assert!(!record.artifacts.contains_key(name), "{name}");
            }
        }
    }

    #[test]
    fn hex_change_without_an_original_removes_old_notes() {
        let f = Fixture::new(false);
        f.write(SUMMARY, "Delete this");
        f.sweep();
        f.write("transcript.ndjson", KEPT);
        assert!(f.sweep().candidate.is_some());
        assert!(f.folder.join(SUMMARY).exists());
        assert!(f.sweep().changed);
        assert!(!f.folder.join(SUMMARY).exists());
    }

    #[test]
    fn files_from_before_this_change_are_adopted_on_first_sweep() {
        for has_slice_one_record in [false, true] {
            let f = Fixture::new(false);
            if has_slice_one_record {
                let mut old = serde_json::to_value(f.sweep()).unwrap();
                old.as_object_mut().unwrap().remove("artifacts");
                store_io::write(&path(f.root.path(), ID), &old).unwrap();
            }
            f.write(SUMMARY, "Existing notes");
            let record = f.sweep();
            let known = &record.artifacts[SUMMARY][0];
            assert_eq!(known.digest, digest(b"Existing notes"));
            assert_eq!(known.revision, revision(ORIGINAL.as_bytes()));
            assert_eq!(known.key, file(&f.folder.join(SUMMARY)).unwrap());
            assert_eq!(fs::read(f.folder.join(SUMMARY)).unwrap(), b"Existing notes");
        }
    }

    #[test]
    fn file_written_before_a_detected_change_is_stale() {
        let f = Fixture::new(false);
        let prior = f.sweep().revision;
        f.write(SUMMARY, "Unrecorded notes from the old input");
        record(f.root.path(), ID, "tasks.json", b"Replayed tasks", &prior).unwrap();
        f.write("transcript.ndjson", KEPT);
        f.sweep();
        assert!(f.sweep().changed);
        assert!(!f.folder.join(SUMMARY).exists());
        f.write("tasks.json", "Replayed tasks");
        f.sweep();
        assert!(!f.folder.join("tasks.json").exists());
    }

    #[test]
    fn current_files_are_left_alone() {
        let f = Fixture::new(false);
        let current = f.sweep().revision;
        record(f.root.path(), ID, SUMMARY, b"Current notes", &current).unwrap();
        f.write(SUMMARY, "Current notes");
        let path = f.folder.join(SUMMARY);
        let key = file(&path).unwrap();
        for _ in 0..2 {
            assert_eq!(f.sweep().artifacts[SUMMARY][0].key, key);
            assert_eq!(file(&path).unwrap(), key);
            assert_eq!(fs::read(&path).unwrap(), b"Current notes");
        }
    }

    #[test]
    fn busy_meeting_is_left_for_the_next_sweep() {
        let f = Fixture::new(false);
        let state = f.root.path();
        f.write(SUMMARY, "Delete this");
        f.sweep();
        f.write("transcript.ndjson", KEPT);
        assert!(f.sweep().candidate.is_some());
        let claim = meeting_job::claim(&f.folder).unwrap();
        sweep(state, f.folder.parent().unwrap());
        assert!(!load(state, ID).unwrap().unwrap().changed);
        assert!(f.folder.join(SUMMARY).is_file());
        drop(claim);
        assert!(f.sweep().changed);
        assert!(!f.folder.join(SUMMARY).exists());
    }

    #[test]
    fn sweep_excludes_peer_and_joined_inputs() {
        let f = Fixture::new(false);
        let state = f.root.path();
        let peers = state.join("peers/device");
        let joined = meeting_parts::inputs(state);
        for (root, id) in [(&peers, "123-2"), (&joined, "123-3")] {
            let folder = root.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("manifest.json"), COMPLETE).unwrap();
            fs::write(folder.join("transcript.ndjson"), ORIGINAL).unwrap();
            fs::write(folder.join(SUMMARY), "External notes").unwrap();
        }
        sweep(state, f.folder.parent().unwrap());
        assert!(load(state, ID).unwrap().is_some());
        sweep(state, &joined);
        for (root, id) in [(&peers, "123-2"), (&joined, "123-3")] {
            assert!(load(state, id).unwrap().is_none());
            let folder = root.join(id);
            assert_eq!(fs::read(folder.join(SUMMARY)).unwrap(), b"External notes");
            assert_eq!(fs::read_dir(folder).unwrap().count(), 3);
        }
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
    fn change_that_does_not_hold_for_two_sweeps_is_not_adopted() {
        let f = Fixture::new(true);
        f.write("transcript.ndjson", KEPT);
        assert!(f.sweep().candidate.is_some());
        f.write("transcript.ndjson", ORIGINAL);
        let record = f.sweep();
        assert!(record.candidate.is_none());
        assert!(!record.changed);
        assert_eq!(f.saved(), ORIGINAL);
    }
}
