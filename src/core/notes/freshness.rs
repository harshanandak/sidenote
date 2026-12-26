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
    fn classify(&self, path: &Path, loaded: Option<&str>, current: &str) -> Option<Freshness> {
        if current == self.revision {
            return None;
        }
        let cap = if loaded.is_some() {
            file_reads::STORE_MAX
        } else {
            file_reads::SUMMARY_MAX
        };
        let (bytes, stamp) = Snapshot::read_stamped(path, cap).ok()?;
        (loaded.is_none_or(|text| bytes == text.as_bytes())
            && stamp == self.stamp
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

fn receipts(path: &Path) -> Option<[Option<Receipt>; 2]> {
    serde_json::from_slice(&Snapshot::read_file(path, 4096).ok()?).ok()
}

fn save(state: &Path, id: &str, slot: usize, receipt: Receipt) {
    if super::queue::valid_id(id) {
        let path = receipt_path(state, id);
        let mut slots = match path.try_exists() {
            Ok(false) => [None, None],
            Ok(true) => match receipts(&path) {
                Some(slots) => slots,
                None => return,
            },
            Err(_) => return,
        };
        slots[slot] = Some(receipt);
        let _ = store_io::write(&path, &slots);
    }
}

pub(super) fn record_summary(
    state: &Path,
    id: &str,
    revision: &str,
    publication: crate::core::settle::Publication,
) {
    save(
        state,
        id,
        1,
        Receipt {
            revision: revision.into(),
            digest: publication.digest.to_hex().to_string(),
            stamp: publication.stamp,
        },
    );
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
        save(state, id, 0, receipt);
    }
}

pub(in crate::core) fn observe(
    state: Option<&Path>,
    folder: &Path,
    id: &str,
    english: &str,
) -> NotesFreshness {
    (|| {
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
        let [transcript_receipt, summary_receipt] = receipts(&receipt_file)?;
        let current = super::source::capture(state, folder, id).ok()?.1?;
        let classify = |receipt: Option<Receipt>, path: PathBuf, loaded: Option<&str>| {
            receipt
                .and_then(|receipt| {
                    blake3::Hash::from_hex(receipt.revision.strip_prefix("t1:")?).ok()?;
                    receipt.classify(&path, loaded, &current)
                })
                .unwrap_or_default()
        };
        Some(NotesFreshness {
            english_transcript: classify(transcript_receipt, transcript(folder), Some(english)),
            summary: classify(summary_receipt, folder.join("english-summary.json"), None),
        })
    })()
    .unwrap_or_default()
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
    assert_eq!(receipt.classify(&path, Some("original"), "new"), None);
    assert_eq!(receipt.classify(&path, Some("edited"), "new"), None);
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
            receipt.classify(&path, Some("same"), "new"),
            Some(Freshness::Stale {
                made_from: "old".into()
            }),
        );

        // Identical bytes keep the digest and size unchanged.
        rewrite_preserving_modified(&path, b"same");
        assert_eq!(receipt.classify(&path, Some("same"), "new"), None);
    }
}
