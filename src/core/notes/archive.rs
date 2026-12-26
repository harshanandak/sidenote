//! Create-only backup of derived note files before regeneration replaces them.
use crate::core::{file_reads, meeting_router::inputs::Snapshot, store_io};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

pub(super) const ARCHIVE_DIR: &str = "notes-archive";
const MANIFEST_FILE: &str = "archive.json";
pub(super) const DERIVED_FILES: [&str; 4] = [
    "english-summary.json",
    "english-summary.md",
    "tasks.json",
    "english-transcript.md",
];
pub(super) const CHANGED_MESSAGE: &str = "notes changed before replacing; nothing was replaced";
pub(super) const FAILED_MESSAGE: &str = "could not archive old notes; nothing was replaced";

pub(super) fn is_changed(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData && store_io::message(error) == Some(CHANGED_MESSAGE)
}

fn changed() -> io::Error {
    store_io::invalid(CHANGED_MESSAGE)
}

fn failed(detail: &str) -> io::Error {
    io::Error::other(store_io::UserMessage(format!("{FAILED_MESSAGE}: {detail}")))
}

fn cap_for(name: &str) -> u64 {
    if name == "english-transcript.md" {
        file_reads::STORE_MAX
    } else {
        file_reads::SUMMARY_MAX
    }
}

fn read_optional(path: &Path, cap: u64) -> io::Result<Option<Vec<u8>>> {
    match Snapshot::read_file(path, cap) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn write_or_verify(path: &Path, bytes: &[u8], cap: u64) -> io::Result<()> {
    match store_io::publish(path, bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let existing = Snapshot::read_file(path, cap)?;
            if existing == bytes {
                Ok(())
            } else {
                Err(failed("existing archive differs"))
            }
        }
        Err(error) => Err(error),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Saved {
    expected: BTreeMap<String, Option<String>>,
}

impl Saved {
    /// Checks every tracked derived file against the archived snapshot (including absence).
    pub(crate) fn verify_unchanged(&self, folder: &Path) -> io::Result<()> {
        store_io::reject_reparse(folder)?;
        for (name, expected) in &self.expected {
            let current =
                read_optional(&folder.join(name), cap_for(name))?.map(|bytes| digest(&bytes));
            if current.as_deref() != expected.as_deref() {
                return Err(changed());
            }
        }
        Ok(())
    }

    /// Checks one tracked derived file against the archived snapshot (including absence).
    pub(super) fn verify_file(&self, folder: &Path, name: &str) -> io::Result<()> {
        store_io::reject_reparse(folder)?;
        let Some(expected) = self.expected.get(name) else {
            return Ok(());
        };
        let current = read_optional(&folder.join(name), cap_for(name))?.map(|bytes| digest(&bytes));
        if current.as_deref() != expected.as_deref() {
            return Err(changed());
        }
        Ok(())
    }
}

/// Copies any existing derived files into a create-only content-addressed archive folder.
/// Returns an empty snapshot without creating `notes-archive/` when nothing exists yet.
pub(super) fn prepare(folder: &Path) -> io::Result<Saved> {
    store_io::reject_reparse(folder)?;
    let mut contents = Vec::new();
    let mut expected = BTreeMap::new();
    for name in DERIVED_FILES {
        let bytes = read_optional(&folder.join(name), cap_for(name))?;
        expected.insert(name.to_owned(), bytes.as_deref().map(digest));
        if let Some(bytes) = bytes {
            contents.push((name, bytes));
        }
    }
    if contents.is_empty() {
        return Ok(Saved { expected });
    }
    let manifest = Manifest {
        version: 1,
        files: expected.clone(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    let key = digest(&manifest_bytes);
    let dir = folder.join(ARCHIVE_DIR).join(&key);
    store_io::reject_reparse(&dir)?;
    for (name, bytes) in &contents {
        write_or_verify(&dir.join(name), bytes, cap_for(name))?;
    }
    write_or_verify(
        &dir.join(MANIFEST_FILE),
        &manifest_bytes,
        file_reads::JOURNAL_MAX,
    )?;
    Ok(Saved { expected })
}
