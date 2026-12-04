use crate::core::{file_reads, meeting_job, meeting_router::inputs::Snapshot, store_io};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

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
    fn classify(&self, bytes: &[u8], stamp: &str, current: &str) -> Freshness {
        let digest = blake3::hash(bytes).to_hex();
        if self.stamp == stamp && self.revision != current && digest.as_str() == self.digest {
            Freshness::Stale {
                made_from: self.revision.clone(),
            }
        } else {
            Freshness::NotKnownStale
        }
    }

    fn valid(&self) -> bool {
        let source = self.revision.strip_prefix("t1:").unwrap_or_default();
        blake3::Hash::from_hex(&self.digest).is_ok() && blake3::Hash::from_hex(source).is_ok()
    }
}

fn receipts_path(state: &Path, id: &str) -> PathBuf {
    state.join(format!("local/notes-receipts-v1/{id}.json"))
}

type Receipts = [Option<Receipt>; 2];

fn read(state: &Path, id: &str) -> Option<Receipts> {
    if !super::queue::valid_id(id) {
        return None;
    }
    let raw = Snapshot::read_file(&receipts_path(state, id), 4096).ok()?;
    let receipts: Receipts = serde_json::from_slice(&raw).ok()?;
    receipts
        .iter()
        .flatten()
        .all(Receipt::valid)
        .then_some(receipts)
}

#[derive(Clone, Copy)]
pub(in crate::core) enum Artifact {
    EnglishTranscript = 0,
    Summary = 1,
}

impl Artifact {
    fn path(self, folder: &Path) -> PathBuf {
        folder.join(match self {
            Self::EnglishTranscript => "english-transcript.md",
            Self::Summary => "english-summary.json",
        })
    }

    // The stamp disambiguates identical bytes published again even if the receipt write failed.
    pub(in crate::core) fn record(
        self,
        state: &Path,
        folder: &Path,
        id: &str,
        bytes: &[u8],
        revision: &str,
    ) {
        if !super::queue::valid_id(id) {
            return;
        }
        let _ = (|| -> io::Result<()> {
            let path = self.path(folder);
            let stamp = Snapshot::file_stamp(&path)?;
            if Snapshot::read_file(&path, file_reads::STORE_MAX)? != bytes
                || Snapshot::file_stamp(&path)? != stamp
            {
                return Ok(());
            }
            let receipt = Receipt {
                revision: revision.into(),
                digest: blake3::hash(bytes).to_hex().to_string(),
                stamp,
            };
            let mut receipts = read(state, id).unwrap_or_default();
            receipts[self as usize] = Some(receipt);
            store_io::write(&receipts_path(state, id), &receipts)
        })();
    }
}

pub(in crate::core) fn observe(
    state: Option<&Path>,
    folder: &Path,
    id: &str,
    english: &str,
    summary: &str,
) -> NotesFreshness {
    (|| {
        let state = state?;
        let receipts = read(state, id)?;
        let _claim = match Snapshot::open_file(&folder.join(&meeting_job::contract().lock_file)) {
            Ok(file) => {
                file.try_lock_shared().ok()?;
                Some(file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        let current = super::source::capture(state, folder, id).ok()?.1?;
        let classify = |kind: Artifact, bytes: &str| {
            receipts[kind as usize]
                .as_ref()
                .and_then(|r| {
                    let stamp = Snapshot::file_stamp(&kind.path(folder)).ok()?;
                    Some(r.classify(bytes.as_bytes(), &stamp, &current))
                })
                .unwrap_or_default()
        };
        Some(NotesFreshness {
            english_transcript: classify(Artifact::EnglishTranscript, english),
            summary: classify(Artifact::Summary, summary),
        })
    })()
    .unwrap_or_default()
}

#[test]
fn freshness_edited_bytes_fail_the_digest_check() {
    let receipt = Receipt {
        revision: "old".into(),
        digest: blake3::hash(b"original").to_hex().to_string(),
        stamp: "same".into(),
    };
    assert_eq!(
        receipt.classify(b"edited", "same", "new"),
        Freshness::NotKnownStale
    );
}
