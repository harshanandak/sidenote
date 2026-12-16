//! Copies finished meetings from a Hex meetings folder into Sidenote's own store.
//! The Hex folder is only ever read, and Hex itself is never contacted or started.
use crate::core::{
    file_reads, live, meeting_delete,
    meeting_router::inputs::{MeetingScan, Snapshot},
    recording_source::{CompletedMeeting, valid_id},
    store_io,
};
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "manifest.json";
/// Everything readable in a meeting. Its audio stays with Hex.
const FILES: [&str; 10] = [
    MANIFEST,
    "transcript.ndjson",
    "transcript.md",
    "hex-original/transcript.ndjson",
    "english-transcript.md",
    "english-summary.json",
    "english-summary.md",
    "tasks.json",
    "quick-title.json",
    live::NOTES_FILE,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    New,
    AlreadyImported,
    /// Deleted in Sidenote, so importing again must not bring it back.
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Hex's own id, kept as the Sidenote id so a repeated import finds it.
    pub id: String,
    pub title: String,
    pub created_ms: Option<i64>,
    pub action: Action,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// Finished meetings, oldest first.
    pub entries: Vec<Entry>,
    /// Meetings still recording, or that Hex never completed.
    pub unfinished: usize,
    pub unreadable: usize,
}

impl Preview {
    pub fn count(&self, action: Action) -> usize {
        self.entries.iter().filter(|e| e.action == action).count()
    }

    /// The first and last creation times, in Unix milliseconds.
    pub fn date_range(&self) -> Option<(i64, i64)> {
        let dates = || self.entries.iter().filter_map(|e| e.created_ms);
        dates().min().zip(dates().max())
    }
}

#[derive(Debug)]
pub struct Report {
    /// The state before this import.
    pub preview: Preview,
    pub imported: Vec<String>,
    /// Meetings left out because of an error. A later import tries them again.
    pub failed: Vec<(String, io::Error)>,
}

#[derive(Deserialize)]
struct Manifest {
    title: Option<String>,
    status: String,
    created_at_ms: Option<i64>,
}

/// Hex's meetings folder on this computer, if there is one.
pub fn detect() -> Option<PathBuf> {
    first_meetings(sidenote_recorder::hex_models::hex_models_dirs())
}

/// Hex keeps its meetings beside its models, so both follow the same folder rules.
fn first_meetings(models: Vec<PathBuf>) -> Option<PathBuf> {
    models
        .into_iter()
        .map(|models| models.with_file_name("meetings"))
        .find(|meetings| meetings.is_absolute() && meetings.is_dir())
}

/// Lists what an import would do, without writing anything. `source` is a meetings
/// folder, or the Hex folder that contains one.
pub fn preview(source: &Path, meetings: &Path, state: &Path) -> io::Result<Preview> {
    scan(&resolve(source, meetings, state)?, meetings, state)
}

/// Copies the new meetings. Meetings already in `meetings` are never changed.
pub fn import(source: &Path, meetings: &Path, state: &Path) -> io::Result<Report> {
    let root = resolve(source, meetings, state)?;
    let meetings = std::path::absolute(meetings)?;
    let _lock = store_io::lock(&state.join("local/hex-import.lock"))?;
    let mut report = Report {
        preview: scan(&root, &meetings, state)?,
        imported: Vec::new(),
        failed: Vec::new(),
    };
    let new = report.preview.count(Action::New);
    if new == 0 {
        return Ok(report);
    }
    fs::create_dir_all(&meetings)?;
    if fs::read_dir(&meetings)?.count() + new > file_reads::ENTRIES_MAX {
        return Err(store_io::invalid("Too many meetings to import"));
    }
    for entry in &report.preview.entries {
        if entry.action != Action::New {
            continue;
        }
        match copy_meeting(&root, &meetings, state, &entry.id) {
            Ok(true) => report.imported.push(entry.id.clone()),
            Ok(false) => {}
            Err(error) => report.failed.push((entry.id.clone(), error)),
        }
    }
    Ok(report)
}

/// The real Hex meetings folder, refused when Sidenote would write below it. Sidenote's
/// default store is that same folder, which is fine: every meeting is already there.
fn resolve(source: &Path, meetings: &Path, state: &Path) -> io::Result<PathBuf> {
    let nested = source.join("meetings");
    let root = fs::canonicalize(if nested.is_dir() { &nested } else { source })?;
    for (path, may_be_root) in [(meetings, true), (state, false)] {
        let path = std::path::absolute(path)?;
        let existing = path
            .ancestors()
            .find_map(|p| Some((p, fs::canonicalize(p).ok()?)));
        if existing.is_some_and(|(p, real)| {
            real.starts_with(&root) && !(may_be_root && p == path && real == root)
        }) {
            return Err(store_io::invalid(
                "Sidenote's folder is inside the Hex folder",
            ));
        }
    }
    Ok(root)
}

fn scan(root: &Path, meetings: &Path, state: &Path) -> io::Result<Preview> {
    let deleted = meeting_delete::suppressed_ids(state)?;
    let mut preview = Preview::default();
    for name in MeetingScan::open(root)?.names {
        let Some(id) = name.to_str().filter(|id| valid_id(id)) else {
            continue;
        };
        let manifest = match read_manifest(&root.join(id)) {
            Ok(manifest) if manifest.status == "complete" => manifest,
            Ok(_) => {
                preview.unfinished += 1;
                continue;
            }
            Err(_) => {
                preview.unreadable += 1;
                continue;
            }
        };
        preview.entries.push(Entry {
            id: id.to_owned(),
            title: manifest.title.unwrap_or_default(),
            created_ms: manifest
                .created_at_ms
                .or_else(|| id.split('-').next()?.parse().ok()),
            action: if deleted.contains(id) {
                Action::Deleted
            } else if occupied(&meetings.join(id))? {
                Action::AlreadyImported
            } else {
                Action::New
            },
        });
    }
    preview
        .entries
        .sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
    Ok(preview)
}

/// Builds the meeting one level down in the store, where meeting scans do not look, then
/// renames it into place. Staging inside the store keeps the rename on one filesystem.
/// Returns false when the meeting was deleted or added since the scan.
fn copy_meeting(root: &Path, meetings: &Path, state: &Path, id: &str) -> io::Result<bool> {
    let Some(_claim) = meeting_delete::claim_write(state, id)? else {
        return Ok(false);
    };
    let staging = tempfile::Builder::new()
        .prefix(".hex-import-")
        .tempdir_in(meetings)?;
    let staged = staging.path().join(id);
    for name in FILES {
        match Snapshot::read_file(&root.join(id).join(name), file_reads::SUMMARY_MAX) {
            Ok(bytes) => store_io::atomic_write(&staged.join(name), &bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound && name != MANIFEST => {}
            Err(error) => return Err(error),
        }
    }
    CompletedMeeting::capture(staging.path(), id).map_err(|_| {
        store_io::invalid("The meeting is incomplete or has no readable transcript")
    })?;
    let target = meetings.join(id);
    if occupied(&target)? {
        return Ok(false);
    }
    store_io::retry_sharing_violation(|| fs::rename(&staged, &target))?;
    Ok(true)
}

fn read_manifest(folder: &Path) -> io::Result<Manifest> {
    let raw = Snapshot::read_file(&folder.join(MANIFEST), 1024 * 1024)?;
    Ok(serde_json::from_slice(
        raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw),
    )?)
}

fn occupied(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
