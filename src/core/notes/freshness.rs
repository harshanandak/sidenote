use crate::core::{file_reads, meeting_job, meeting_router::inputs::Snapshot, store_io};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Freshness {
    #[default]
    NotKnownStale,
    Stale {
        made_from: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct NotesFreshness {
    pub english_transcript: Freshness,
    pub summary: Freshness,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    revision: String,
    digest: String,
    stamp: String,
}

impl Receipt {
    fn classify(&self, folder: &Path, loaded: &str, current: &str) -> Option<Freshness> {
        let (bytes, stamp) =
            Snapshot::read_stamped(&transcript(folder), file_reads::STORE_MAX).ok()?;
        (bytes == loaded.as_bytes()
            && stamp == self.stamp
            && current != self.revision
            && blake3::hash(&bytes).to_hex().as_str() == self.digest)
            .then(|| Freshness::Stale {
                made_from: self.revision.clone(),
            })
    }
}

fn transcript(folder: &Path) -> PathBuf {
    folder.join("english-transcript.md")
}

fn receipt_path(state: &Path, id: &str) -> PathBuf {
    state.join(format!("local/notes-receipts-v1/{id}.json"))
}

pub(super) fn record(
    state: &Path,
    folder: &Path,
    id: &str,
    bytes: &[u8],
    revision: &str,
    stamp: String,
) {
    if super::queue::valid_id(id)
        && let Ok((saved, current)) =
            Snapshot::read_stamped(&transcript(folder), file_reads::STORE_MAX)
        && saved == bytes
        && current == stamp
    {
        let receipt = Receipt {
            revision: revision.into(),
            digest: blake3::hash(bytes).to_hex().to_string(),
            stamp,
        };
        let _ = store_io::write(&receipt_path(state, id), &[Some(receipt), None]);
    }
}

pub(in crate::core) fn observe(
    state: Option<&Path>,
    folder: &Path,
    id: &str,
    english: &str,
) -> NotesFreshness {
    let english_transcript = (|| {
        let state = state.filter(|_| super::queue::valid_id(id))?;
        let receipt_file = receipt_path(state, id);
        if file_reads::refreshing() {
            let expected = format!("{id}.json");
            let present = file_reads::entries(&state.join("local/notes-receipts-v1"))
                .ok()?
                .iter()
                .any(|entry| entry.file_name().to_str() == Some(expected.as_str()));
            if !present {
                return None;
            }
        } else if !receipt_file.try_exists().ok()? {
            return None;
        }
        let claim = Snapshot::open_file(&folder.join(&meeting_job::contract().lock_file)).ok()?;
        claim.try_lock_shared().ok()?;
        let raw = Snapshot::read_file(&receipt_file, 4096).ok()?;
        let [receipt, _]: [Option<Receipt>; 2] = serde_json::from_slice(&raw).ok()?;
        let receipt = receipt?;
        blake3::Hash::from_hex(receipt.revision.strip_prefix("t1:")?).ok()?;
        let current = super::source::capture(state, folder, id).ok()?.1?;
        receipt.classify(folder, english, &current)
    })()
    .unwrap_or_default();
    NotesFreshness {
        english_transcript,
        ..NotesFreshness::default()
    }
}

#[test]
fn freshness_snapshot_mismatch_or_edited_digest_is_not_known_stale() {
    let folder = tempfile::tempdir().unwrap();
    let path = transcript(folder.path());
    let stamp = store_io::publish_artifact(&path, b"edited", false, true)
        .unwrap()
        .unwrap();
    let receipt = Receipt {
        revision: "old".into(),
        digest: blake3::hash(b"original").to_hex().to_string(),
        stamp,
    };
    assert_eq!(receipt.classify(folder.path(), "original", "new"), None);
    assert_eq!(receipt.classify(folder.path(), "edited", "new"), None);
}

#[test]
fn freshness_replaced_publication_writes_no_receipt() {
    for replace in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let path = transcript(folder);
        let stamp = store_io::publish_artifact(&path, b"same", replace, true)
            .unwrap()
            .unwrap();
        store_io::atomic_write(&path, b"same").unwrap();
        record(folder, folder, "123-1", b"same", "old", stamp);
        assert!(!receipt_path(folder, "123-1").try_exists().unwrap());
    }
}

#[cfg(windows)]
#[test]
fn freshness_accepts_publication_and_rejects_rewrite_with_restored_modified_time() {
    use crate::core::meeting_router::inputs::windows_tests::rewrite_preserving_modified;

    for replace in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let path = transcript(folder);
        if replace {
            std::fs::write(&path, b"previous").unwrap();
        }
        let stamp = store_io::publish_artifact(&path, b"same", replace, true)
            .unwrap()
            .unwrap();
        record(folder, folder, "123-1", b"same", "old", stamp);
        let [receipt, _]: [Option<Receipt>; 2] =
            store_io::read(&receipt_path(folder, "123-1")).unwrap();
        let receipt = receipt.expect("published stamp must match the final file");
        assert_eq!(
            receipt.classify(folder, "same", "new"),
            Some(Freshness::Stale {
                made_from: "old".into()
            }),
        );

        // Identical bytes keep the digest and size unchanged.
        rewrite_preserving_modified(&path, b"same");
        assert_eq!(receipt.classify(folder, "same", "new"), None);
    }
}
