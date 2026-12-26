//! Sidenote owns the meeting; Hex owns each recording part.
use super::{file_reads, store_io};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Recording,
    #[default]
    Paused,
    Ended,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalReason {
    EndedInHex,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub id: String,
    pub started_ms: i64,
    pub duration_ms: u64,
}
/// The process that first saved a pending start. It applies only to that start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingStartSaver {
    pub start_ms: i64,
    pub pid: u32,
}
impl PendingStartSaver {
    fn current(start_ms: i64) -> Self {
        Self {
            start_ms,
            pid: std::process::id(),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meeting {
    pub id: String,
    pub parts: Vec<Part>,
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_reason: Option<TerminalReason>,
    pub notes_parts: usize,
    pub pending_start_ms: Option<i64>,
    #[serde(default)]
    pub pending_start_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_start_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_start_saver: Option<PendingStartSaver>,
    pub requested_parts: usize,
}
fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}
fn path(root: &Path, id: &str) -> io::Result<PathBuf> {
    if !valid(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    Ok(root.join("local/meeting-parts").join(format!("{id}.json")))
}
pub fn read(root: &Path, id: &str) -> io::Result<Option<Meeting>> {
    let path = path(root, id)?;
    read_record(id, file_reads::read(&path, file_reads::SUMMARY_MAX))
}
#[derive(Default)]
pub struct PhaseCache {
    entry: Option<(PathBuf, PhaseStamp, Option<Phase>)>,
}

type PhaseStamp = (u64, std::time::SystemTime, Option<std::time::SystemTime>);

fn phase_stamp(path: &Path) -> io::Result<PhaseStamp> {
    let meta = file_reads::checked_metadata(path)?;
    Ok((meta.len(), meta.modified()?, meta.created().ok()))
}

impl PhaseCache {
    /// Legacy records default to Paused on load, but only an explicit pause belongs in the header.
    pub fn get(&mut self, root: &Path, id: &str) -> Option<Phase> {
        let path = path(root, id).ok()?;
        let stamp = phase_stamp(&path);
        if let (Some((cached, before, phase)), Ok(now)) = (&self.entry, &stamp)
            && cached == &path
            && before == now
        {
            return *phase;
        }
        self.entry = None;
        if stamp
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return None;
        }
        let bytes = file_reads::read(&path, file_reads::SUMMARY_MAX).ok()?;
        let meeting = read_record(id, Ok(&bytes[..])).ok()??;
        let phase = if meeting.phase == Phase::Paused {
            #[derive(Deserialize)]
            struct RawPhase {
                phase: Option<Phase>,
            }
            serde_json::from_slice::<RawPhase>(&bytes).ok()?.phase
        } else {
            Some(meeting.phase)
        };
        if let Ok(before) = stamp
            && phase_stamp(&path).ok() == Some(before)
        {
            self.entry = Some((path, before, phase));
        }
        phase
    }
}

#[test]
fn phase_cache_tracks_record_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = path(root, "7").unwrap();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut cache = PhaseCache::default();
    let draw = |cache: &mut PhaseCache, id: &str, expected, reads| {
        let scope = file_reads::Scope::begin();
        assert_eq!(cache.get(root, id), expected);
        assert_eq!(scope.stats().reads, reads);
    };
    std::fs::write(&file, r#"{"id":"7","phase":"Paused"}"#).unwrap();
    draw(&mut cache, "7", Some(Phase::Paused), 1);
    draw(&mut cache, "7", Some(Phase::Paused), 0);
    std::fs::write(&file, r#"{"id":"7"}"#).unwrap();
    draw(&mut cache, "7", None, 1);
    draw(&mut cache, "7", None, 0);
    std::fs::write(path(root, "8").unwrap(), r#"{"id":"8","phase":"Ended"}"#).unwrap();
    draw(&mut cache, "8", Some(Phase::Ended), 1);
    std::fs::remove_file(&file).unwrap();
    draw(&mut cache, "7", None, 0);
}

fn read_locked(record: &Path, id: &str) -> io::Result<Option<Meeting>> {
    use super::meeting_router::inputs::Snapshot;
    read_record(id, Snapshot::read_file(record, file_reads::SUMMARY_MAX))
}
fn record_busy(error: io::Error) -> io::Error {
    if super::meeting_delete::busy(&error) {
        io::ErrorKind::WouldBlock.into()
    } else {
        error
    }
}
fn read_record(id: &str, raw: io::Result<impl AsRef<[u8]>>) -> io::Result<Option<Meeting>> {
    match raw {
        Ok(raw) => {
            let m: Meeting = serde_json::from_slice(raw.as_ref())?;
            if m.id != id || m.parts.iter().any(|p| !valid(&p.id)) {
                return Err(store_io::invalid("Invalid meeting parts"));
            }
            Ok(Some(m))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
thread_local! {
    static BEFORE_END_RECORD_LOCK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    static BETWEEN_HELD_IN_SCANS: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Return the saved terminal record, or None if the observation no longer applies.
pub fn end_in_hex(root: &Path, id: &str, expected_part: &str) -> io::Result<Option<Meeting>> {
    let Some(before_claim) = read(root, id)? else {
        return Ok(None);
    };
    let _claims = match before_claim.claim(root) {
        Ok(claims) => claims,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let record = path(root, id)?;
    #[cfg(test)]
    if let Some(hook) = BEFORE_END_RECORD_LOCK.take() {
        hook();
    }
    let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
    let Some(mut saved) = read(root, id)? else {
        return Ok(None);
    };
    // A part attached before the record lock would be outside our claims.
    if saved.pending_start_ms.is_some()
        || saved
            .parts
            .last()
            .is_none_or(|part| part.id != expected_part)
        || saved
            .parts
            .iter()
            .map(|part| &part.id)
            .ne(before_claim.parts.iter().map(|part| &part.id))
    {
        return Ok(None);
    }
    if saved.phase == Phase::Ended && saved.terminal_reason == Some(TerminalReason::EndedInHex) {
        return Ok(Some(saved));
    }
    if saved.phase != Phase::Recording {
        return Ok(None);
    }
    saved.phase = Phase::Ended;
    saved.terminal_reason = Some(TerminalReason::EndedInHex);
    store_io::write(&record, &saved)?;
    read(root, id)
}

/// Pause a prepared summary's meeting only while the saved recording still belongs to it.
/// WouldBlock means another admission holds the job claim and the decision must be retried.
pub fn pause_failed_submission(
    root: &Path,
    id: &str,
    requested_parts: usize,
) -> io::Result<Option<Meeting>> {
    let Some(meeting) = read(root, id)? else {
        return Ok(None);
    };
    let _claim = meeting.claim(root)?;
    let path = path(root, id)?;
    let _lock = super::meeting_delete::MeetingClaim::lock(&path.with_extension("lock"))
        .map_err(record_busy)?;
    let Some(mut saved) = read_locked(&path, id)? else {
        return Ok(None);
    };
    if saved.phase != Phase::Ended
        || saved.terminal_reason.is_some()
        || saved.pending_start_ms.is_some()
        || saved.requested_parts != requested_parts
        || saved.parts.len() != requested_parts
    {
        return Ok(None);
    }
    let _job = super::notes::queue::try_job_claim(root, id).map_err(record_busy)?;
    match super::notes::queue::accepted(root, &inputs(root), id) {
        Ok(true) => return Ok(None),
        Ok(false) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    saved.phase = Phase::Paused;
    store_io::write(&path, &saved)?;
    Ok(Some(saved))
}

pub fn list(root: &Path) -> io::Result<Vec<Meeting>> {
    list_with(root, Err)
}

/// [`list`] without the records whose own content is damaged, and whether there were any.
/// A folder or file that cannot be read now is still an error, so callers can try again.
/// Never use it to decide that a recording is unowned or safe to delete.
pub fn list_undamaged(root: &Path) -> io::Result<(Vec<Meeting>, bool)> {
    let mut damaged = false;
    let meetings = list_with(root, |error| {
        if !matches!(
            error.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
        ) {
            return Err(error);
        }
        damaged = true;
        Ok(())
    })?;
    Ok((meetings, damaged))
}

fn list_with(
    root: &Path,
    mut unreadable: impl FnMut(io::Error) -> io::Result<()>,
) -> io::Result<Vec<Meeting>> {
    let directory = root.join("local/meeting-parts");
    let entries = match file_reads::dir_iter(&directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut result = Vec::new();
    for entry in entries.take(file_reads::ENTRIES_MAX) {
        let p = entry?.path();
        if p.extension().is_some_and(|e| e == "json") {
            let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            match read(root, id) {
                Ok(Some(m)) => result.push(m),
                Ok(None) => {}
                Err(error) => unreadable(error)?,
            }
        }
    }
    Ok(result)
}

fn restore_skips_path(root: &Path) -> PathBuf {
    root.join("local/meeting-parts-restore-skips.json")
}

/// Meeting ids whose paused view could not be restored. A missing or
/// unreadable file means nothing is skipped yet.
pub fn restore_skips(root: &Path) -> std::collections::BTreeSet<String> {
    let stored: std::collections::BTreeSet<String> =
        store_io::read(&restore_skips_path(root)).unwrap_or_default();
    stored.into_iter().filter(|id| valid(id)).collect()
}

/// Remember an unrestorable meeting so later launches skip it.
/// Never touches the meeting's own record or inputs.
pub fn mark_restore_skipped(root: &Path, id: &str) -> io::Result<bool> {
    if !valid(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    let path = restore_skips_path(root);
    let _lock = super::meeting_delete::MeetingClaim::lock(&path.with_extension("lock"))?;
    let mut skipped = restore_skips(root);
    if !skipped.insert(id.to_owned()) {
        return Ok(false);
    }
    store_io::write(&path, &skipped)?;
    Ok(true)
}
pub fn owner(root: &Path, part: &str) -> io::Result<Option<Meeting>> {
    scan_owner(root, part, true)
}

struct OwnerScan {
    owner: Option<Meeting>,
    can_create: bool,
}

fn scan_owner(root: &Path, part: &str, require_unique: bool) -> io::Result<Option<Meeting>> {
    scan_owner_details(root, part, require_unique).map(|scan| scan.owner)
}

fn scan_owner_details(root: &Path, part: &str, require_unique: bool) -> io::Result<OwnerScan> {
    let directory = root.join("local/meeting-parts");
    if !file_reads::directory(&directory) {
        return if directory.try_exists()? {
            Err(store_io::invalid("Unsafe meeting parts folder"))
        } else {
            Ok(OwnerScan {
                owner: None,
                can_create: true,
            })
        };
    }
    // Ownership is read directly from disk, even inside a catalog refresh scope.
    let mut entries = std::fs::read_dir(&directory)?;
    let mut owner = None;
    let mut count = 0;
    for entry in entries.by_ref().take(file_reads::ENTRIES_MAX) {
        count += 1;
        let path = entry?.path();
        if !path.extension().is_some_and(|e| e == "json") {
            continue;
        }
        let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if !valid(id) {
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if file_reads::regular(&meta) => {}
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        if let Some(meeting) = read_locked(&path, id)?
            && meeting.parts.iter().any(|p| p.id == part)
        {
            if !require_unique {
                return Ok(OwnerScan {
                    owner: Some(meeting),
                    can_create: false,
                });
            }
            if owner.replace(meeting).is_some() {
                return Err(store_io::invalid("Recording part has multiple owners"));
            }
        }
    }
    if entries.next().is_some() {
        return Err(store_io::invalid(
            "Meeting parts folder entry limit exceeded",
        ));
    }
    let can_create = count + 2 <= file_reads::ENTRIES_MAX;
    Ok(OwnerScan { owner, can_create })
}

fn with_part_owner_scan<T>(
    root: &Path,
    part: &str,
    write: impl FnOnce(OwnerScan) -> io::Result<T>,
) -> io::Result<T> {
    path(root, part)?;
    let lock = root
        .join("local/meeting-part-owners")
        .join(format!("{part}.lock"));
    let _part = super::meeting_delete::MeetingClaim::lock(&lock).map_err(record_busy)?;
    // Undo takes the exclusive recycle claim for each part before restoring its record.
    let _recycle =
        super::meeting_delete::claim_write(root, part)?.ok_or(io::ErrorKind::NotFound)?;
    write(scan_owner_details(root, part, true)?)
}

fn with_part_owner<T>(
    root: &Path,
    part: &str,
    write: impl FnOnce(Option<Meeting>) -> io::Result<T>,
) -> io::Result<T> {
    with_part_owner_scan(root, part, |scan| write(scan.owner))
}
pub enum Draft {
    Empty,
    Primary,
    Recovery,
}

pub enum PendingStartRecovery {
    Adopted,
    Unmatched,
    Waiting,
}

/// Returns true when the pending record was removed or finished.
pub fn discard_pending(root: &Path, id: &str, draft: Draft) -> io::Result<bool> {
    let _write = super::live::NOTES_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let record = path(root, id)?;
    let _claim = super::meeting_delete::claim_write(root, id)?.ok_or(io::ErrorKind::NotFound)?;
    let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
    let Some(m) = read(root, id)? else {
        return Ok(false);
    };
    if !m.parts.is_empty() {
        return Ok(false);
    }
    discard_empty_record(root, &record, m, draft)?;
    Ok(true)
}

/// Retire only the saved attempt being retired by the UI. Return the current
/// meeting when it has parts or the expected marker has already changed.
pub fn retire_start(
    root: &Path,
    id: &str,
    pending_ms: i64,
    draft: Option<Draft>,
) -> io::Result<Option<Meeting>> {
    // A save to an empty meeting must finish before checking for its draft.
    let _write = draft.as_ref().map(|_| {
        super::live::NOTES_WRITE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    });
    let record = path(root, id)?;
    let Some(_claim) = super::meeting_delete::claim_write(root, id)? else {
        return Ok(None);
    };
    let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
    let Some(mut m) = read(root, id)? else {
        return Ok(None);
    };
    if m.pending_start_ms != Some(pending_ms) {
        return Ok(Some(m));
    }
    if let Some(draft) = draft
        && m.parts.is_empty()
    {
        discard_empty_record(root, &record, m, draft)?;
        return Ok(None);
    }
    m.pending_start_ms = None;
    m.pending_start_id = None;
    m.pending_start_pid = None;
    m.pending_start_saver = None;
    store_io::write(&record, &m)?;
    Ok(Some(m))
}

fn discard_empty_record(
    root: &Path,
    record: &Path,
    mut m: Meeting,
    draft: Draft,
) -> io::Result<()> {
    let folder = inputs(root).join(&m.id);
    if matches!(draft, Draft::Primary)
        && !std::fs::metadata(folder.join(super::live::NOTES_FILE))?.is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The primary notes file is missing",
        ));
    }
    if remove_empty_inputs(&folder, &m).unwrap_or(false) {
        return std::fs::remove_file(record);
    }
    if m.pending_start_ms.take().is_some()
        | m.pending_start_id.take().is_some()
        | m.pending_start_pid.take().is_some()
        || m.phase != Phase::Ended
    {
        m.phase = Phase::Ended;
        m.pending_start_saver = None;
        store_io::write(record, &m)?;
    }
    Ok(())
}

fn generated_empty_manifest(path: &Path, meeting: &Meeting) -> io::Result<bool> {
    if !file_reads::regular(&std::fs::symlink_metadata(path)?) {
        return Ok(false);
    }
    let raw = file_reads::read(path, file_reads::SUMMARY_MAX)?;
    Ok(
        serde_json::from_slice::<serde_json::Value>(raw.as_ref()).is_ok_and(|value| {
            value == meeting.empty_view_manifest() || value == meeting.view_manifest()
        }),
    )
}

#[cfg(test)]
struct RestoreEmptyLockHook {
    waiting: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

#[cfg(test)]
static RESTORE_EMPTY_LOCK_HOOK: std::sync::Mutex<Option<RestoreEmptyLockHook>> =
    std::sync::Mutex::new(None);

/// Discard an unstarted meeting with no pending start when closing its page.
/// Return the current meeting when it has parts or a pending start.
pub fn discard_empty(root: &Path, id: &str, draft: Draft) -> io::Result<Option<Meeting>> {
    let _write = super::live::NOTES_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let record = path(root, id)?;
    let Some(_claim) = super::meeting_delete::claim_write(root, id)? else {
        return Ok(None);
    };
    let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
    let Some(m) = read(root, id)? else {
        return Ok(None);
    };
    if m.phase == Phase::Ended {
        return Ok(None);
    }
    if !m.parts.is_empty() || m.pending_start_ms.is_some() {
        return Ok(Some(m));
    }
    discard_empty_record(root, &record, m, draft)?;
    Ok(None)
}

/// Restore-time cleanup for one empty record. The returned meeting is a fresh non-empty record.
pub fn restore_empty(root: &Path, id: &str) -> io::Result<Option<Meeting>> {
    let _write = super::live::NOTES_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let record = path(root, id)?;
    let _claim = super::meeting_delete::claim_write(root, id)?.ok_or(io::ErrorKind::NotFound)?;
    #[cfg(test)]
    let release = RESTORE_EMPTY_LOCK_HOOK.lock().unwrap().take().map(|hook| {
        let _ = hook.waiting.send(());
        hook.release
    });
    #[cfg(test)]
    if let Some(release) = release {
        let _ = release.recv();
    }
    let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
    let Some(mut m) = read(root, id)? else {
        return Ok(None);
    };
    if m.phase == Phase::Ended {
        return Ok(None);
    }
    if !m.is_empty() {
        return Ok(Some(m));
    }
    if remove_empty_inputs(&inputs(root).join(id), &m)? {
        std::fs::remove_file(&record)?;
    } else {
        m.phase = Phase::Ended;
        store_io::write(&record, &m)?;
    }
    Ok(None)
}

/// Only a generated view can be removed from an otherwise empty inputs directory.
fn remove_empty_inputs(folder: &Path, meeting: &Meeting) -> io::Result<bool> {
    match std::fs::symlink_metadata(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
        Ok(meta) if !meta.is_dir() || crate::platform::linked(&meta) => return Ok(false),
        Ok(_) => {}
    }
    let mut manifest = None;
    let mut empty_notes = None;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = entry.path();
        if name == "manifest.json" && manifest.is_none() {
            if !generated_empty_manifest(&path, meeting)? {
                return Ok(false);
            }
            manifest = Some(path);
        } else if name == super::live::NOTES_FILE && empty_notes.is_none() {
            let meta = std::fs::symlink_metadata(&path)?;
            if !file_reads::regular(&meta) || meta.len() != 0 {
                return Ok(false);
            }
            empty_notes = Some(path);
        } else {
            return Ok(false);
        }
    }
    if let Some(path) = &manifest {
        std::fs::remove_file(path)?;
    }
    if let Some(path) = &empty_notes
        && let Err(error) = std::fs::remove_file(path)
    {
        if let Some(manifest) = manifest {
            let _ = store_io::publish(
                &manifest,
                &serde_json::to_vec_pretty(&meeting.empty_view_manifest())?,
            );
        }
        return Err(error);
    }
    if let Err(error) = std::fs::remove_dir(folder) {
        if error.kind() == io::ErrorKind::NotFound {
            return Ok(true);
        }
        if let Some(manifest) = manifest {
            // Another file or a lock can stop removal. Restore only our view, without replacing anything.
            let _ = store_io::publish(
                &manifest,
                &serde_json::to_vec_pretty(&meeting.empty_view_manifest())?,
            );
        }
        if let Some(notes) = empty_notes {
            let _ = store_io::publish(&notes, &[]);
        }
        return Err(error);
    }
    Ok(true)
}

pub fn inputs(root: &Path) -> PathBuf {
    root.join("local/meeting-inputs")
}
pub fn source(root: &Path, hex: &Path, id: &str) -> PathBuf {
    if read(root, id).ok().flatten().is_some() {
        inputs(root)
    } else {
        hex.to_owned()
    }
}
impl Meeting {
    pub fn ended_in_hex(&self) -> bool {
        self.phase == Phase::Ended
            && self.terminal_reason == Some(TerminalReason::EndedInHex)
            && self.pending_start_ms.is_none()
            && !self.parts.is_empty()
    }
    /// Whether the parts' own transcripts are shown because no joined one covers them yet.
    pub(crate) fn shows_linked_text(&self) -> bool {
        self.phase != Phase::Ended
            || (self.terminal_reason == Some(TerminalReason::EndedInHex)
                && self.requested_parts < self.parts.len())
    }
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
            && self.notes_parts == 0
            && self.requested_parts == 0
            && self.pending_start_ms.is_none()
            && self.pending_start_id.is_none()
            && self.pending_start_pid.is_none()
    }

    pub fn start_ms(&self) -> Option<i64> {
        self.parts
            .first()
            .map(|part| part.started_ms)
            .or(self.pending_start_ms)
            .or_else(|| {
                self.id
                    .split('-')
                    .next()
                    .and_then(|started| started.parse().ok())
            })
    }

    fn claim(&self, root: &Path) -> io::Result<Vec<super::meeting_delete::MeetingClaim>> {
        let ids: std::collections::BTreeSet<_> = std::iter::once(self.id.as_str())
            .chain(self.parts.iter().map(|part| part.id.as_str()))
            .collect();
        ids.into_iter()
            .map(|id| {
                super::meeting_delete::claim_write(root, id)?
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            })
            .collect()
    }

    pub fn write_view(&self, root: &Path) -> io::Result<()> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        if read_locked(&record, &self.id)?.is_some_and(|saved| saved.requested_parts > 0) {
            return Ok(());
        }
        self.write_view_claimed(root)
    }

    fn repair_missing_view(&self, root: &Path) -> io::Result<Self> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        let saved = read_locked(&record, &self.id)?.ok_or(io::ErrorKind::NotFound)?;
        let view = inputs(root).join(&saved.id).join("manifest.json");
        match std::fs::symlink_metadata(view) {
            Ok(meta) if file_reads::regular(&meta) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => saved.write_view_claimed(root)?,
            Err(e) => return Err(e),
            Ok(_) => return Err(store_io::invalid("Unsafe meeting view")),
        }
        Ok(saved)
    }

    fn view_manifest(&self) -> serde_json::Value {
        serde_json::json!({"schema_version":1,
        "status":"complete","created_at_ms":self.parts.first().map(|p|p.started_ms).or(self.pending_start_ms),"duration_ms":self.elapsed_ms()})
    }

    fn empty_view_manifest(&self) -> serde_json::Value {
        serde_json::json!({"schema_version":1,
        "status":"complete","created_at_ms":self.start_ms(),"duration_ms":self.elapsed_ms()})
    }

    fn write_view_claimed(&self, root: &Path) -> io::Result<()> {
        if self.requested_parts > 0 {
            return Ok(());
        }
        let folder = inputs(root).join(&self.id);
        store_io::write(&folder.join("manifest.json"), &self.view_manifest())
    }
    pub fn save(&self, root: &Path) -> io::Result<()> {
        self.save_with_claim(root, None).map(|_| ())
    }

    fn save_with_claim(&self, root: &Path, resumed: Option<&str>) -> io::Result<Self> {
        let _claim = self.claim(root)?;
        #[cfg(test)]
        super::meetings::paused_delete_tests::at(
            super::meetings::paused_delete_tests::Point::ResumeClaimed,
        );
        self.save_record(root, resumed)
    }

    fn save_record(&self, root: &Path, resumed: Option<&str>) -> io::Result<Self> {
        let path = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&path.with_extension("lock"))?;
        self.save_record_locked(&path, resumed)
    }
    fn save_record_locked(&self, path: &Path, resumed: Option<&str>) -> io::Result<Self> {
        let mut next = self.clone();
        let mut same_start = None;
        if let Some(saved) = read_locked(path, &self.id)? {
            let new_recording = resumed.is_some_and(|id| saved.parts.iter().all(|p| p.id != id));
            if !new_recording && (saved.terminal_reason.is_some() || next.terminal_reason.is_some())
            {
                next.phase = saved.phase;
                // A fresh copy of the ended record can stage Resume. Keep a pending
                // attempt until confirm_pending or retire_start resolves it.
                if saved.pending_start_ms.is_some()
                    || next.terminal_reason != saved.terminal_reason
                    || next.parts.last().map(|part| &part.id)
                        != saved.parts.last().map(|part| &part.id)
                {
                    // The same attempt keeps an id confirmed since it was saved.
                    if next.pending_start_ms != saved.pending_start_ms
                        || next.pending_start_id.is_none()
                    {
                        next.pending_start_id = saved.pending_start_id.clone();
                    }
                    if next.pending_start_ms != saved.pending_start_ms
                        || next.pending_start_pid.is_none()
                    {
                        next.pending_start_pid = saved.pending_start_pid;
                    }
                    next.pending_start_ms = saved.pending_start_ms;
                }
                next.terminal_reason = saved.terminal_reason;
            }
            if next.pending_start_ms.is_none() {
                next.pending_start_pid = None;
            } else if next.pending_start_ms == saved.pending_start_ms {
                if next.pending_start_pid.is_none() {
                    next.pending_start_pid = saved.pending_start_pid;
                }
            } else if saved.pending_start_ms.is_some()
                && next.pending_start_pid == saved.pending_start_pid
            {
                next.pending_start_pid = None;
            }
            same_start = (next.pending_start_ms == saved.pending_start_ms)
                .then_some(saved.pending_start_saver);
            let mut parts = saved.parts;
            for part in &next.parts {
                if let Some(old) = parts.iter_mut().find(|p| p.id == part.id) {
                    *old = part.clone();
                } else {
                    parts.push(part.clone());
                }
            }
            next.parts = parts;
            next.notes_parts = next.notes_parts.max(saved.notes_parts);
            next.requested_parts = next.requested_parts.max(saved.requested_parts);
        }
        next.pending_start_saver = match (next.pending_start_ms, same_start) {
            (None, _) => None,
            (Some(_), Some(saver)) => saver,
            (Some(start_ms), None) => Some(
                next.pending_start_saver
                    .filter(|saver| saver.start_ms == start_ms)
                    .unwrap_or_else(|| PendingStartSaver::current(start_ms)),
            ),
        };
        store_io::write(path, &next)?;
        Ok(next)
    }

    /// Progress observations must keep the phase and pending attempt saved by the recorder.
    pub fn save_progress(
        &mut self,
        root: &Path,
        notes_ready: bool,
        duration: Option<(&str, u64)>,
    ) -> io::Result<()> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        let mut saved = read(root, &self.id)?.ok_or(io::ErrorKind::NotFound)?;
        let same_request = saved.requested_parts == self.requested_parts;
        let mut changed = false;
        if notes_ready && same_request && saved.notes_parts < saved.requested_parts {
            saved.notes_parts = saved.requested_parts;
            changed = true;
        }
        if let Some((id, elapsed)) = duration
            && let Some(part) = saved.parts.iter_mut().find(|part| part.id == id)
            && elapsed > part.duration_ms
        {
            part.duration_ms = elapsed;
            changed = true;
        }
        if changed {
            store_io::write(&record, &saved)?;
        }
        if same_request {
            self.notes_parts = self.notes_parts.max(saved.notes_parts);
        }
        Ok(())
    }

    pub fn pending(root: &Path, started_ms: i64) -> io::Result<Self> {
        let id = format!("{started_ms}-{}", std::process::id());
        let m = Self {
            id,
            pending_start_ms: Some(started_ms),
            pending_start_saver: Some(PendingStartSaver::current(started_ms)),
            ..Default::default()
        };
        // Publish the view before the record so a failed view write leaves no
        // restorable pending record. Hold the claim and record lock across both
        // writes; the record uses create-only publication.
        let _claim = m.claim(root)?;
        let record = path(root, &m.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        if read(root, &m.id)?.is_some() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        m.write_view_claimed(root)?;
        let bytes = serde_json::to_vec_pretty(&m)?;
        if let Err(publish_error) = store_io::publish(&record, &bytes) {
            // The destination link may have succeeded before a later sync
            // failed, leaving this call's record behind. The pre-write check
            // above proved no record existed under this lock, so a record
            // present now is this call's: remove it on a best-effort basis.
            // An AlreadyExists failure names someone else's record and must
            // never be deleted. Cleanup failures must not replace the
            // original publication error.
            if publish_error.kind() != io::ErrorKind::AlreadyExists
                && matches!(read(root, &m.id).ok().flatten(), Some(saved) if saved.id == m.id && saved.pending_start_ms == Some(started_ms))
            {
                let _ = std::fs::remove_file(&record);
            }
            return Err(publish_error);
        }
        Ok(m)
    }
    pub fn begin(root: &Path, id: &str, started_ms: i64) -> io::Result<Self> {
        Self::begin_with_window(root, id, started_ms, None)?.ok_or(io::ErrorKind::NotFound.into())
    }

    fn begin_with_window(
        root: &Path,
        id: &str,
        started_ms: i64,
        external_start: Option<i64>,
    ) -> io::Result<Option<Self>> {
        let meeting = with_part_owner_scan(root, id, |scan| {
            if scan.owner.is_some() {
                return Ok(scan.owner);
            }
            if !scan.can_create {
                return Err(store_io::invalid(
                    "Meeting parts folder entry limit exceeded",
                ));
            }
            if let Some(at) = external_start
                && pending_at(root, at, id)?.next().is_some()
            {
                return Ok(None);
            }
            if read_locked(&path(root, id)?, id)?.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let m = Self {
                id: id.into(),
                parts: vec![Part {
                    id: id.into(),
                    started_ms,
                    duration_ms: 0,
                }],
                phase: Phase::Recording,
                terminal_reason: None,
                notes_parts: 0,
                pending_start_ms: None,
                pending_start_id: None,
                pending_start_pid: None,
                pending_start_saver: None,
                requested_parts: 0,
            };
            m.save(root)?;
            Ok(Some(m))
        })?;
        meeting
            .map(|meeting| meeting.repair_missing_view(root))
            .transpose()
    }
    pub fn resume(&mut self, root: &Path, id: &str, started_ms: i64) -> io::Result<()> {
        with_part_owner(root, id, |owner| {
            if owner.is_some_and(|m| m.id != self.id) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let mut next = self.clone();
            next.resume_part(id, started_ms);
            *self = next.save_with_claim(root, Some(id))?;
            Ok(())
        })
    }
    /// A status or listener notification cannot attach a part to a retired attempt.
    pub fn confirm_pending(&mut self, root: &Path, id: &str, started_ms: i64) -> io::Result<bool> {
        with_part_owner(root, id, |owner| {
            if owner.is_some_and(|m| m.id != self.id) {
                return Ok(false);
            }
            self.confirm_pending_owned(root, id, started_ms)
        })
    }

    fn confirm_pending_owned(
        &mut self,
        root: &Path,
        id: &str,
        started_ms: i64,
    ) -> io::Result<bool> {
        let Some(expected) = self.pending_start_ms else {
            return Ok(false);
        };
        let mut next = self.clone();
        next.resume_part(id, started_ms);
        let _claim = next.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        let Some(mut saved) = read_locked(&record, &self.id)? else {
            return Ok(false);
        };
        let attached = saved.parts.iter().any(|part| part.id == id);
        if saved.terminal_reason.is_some() && attached {
            return Ok(false);
        }
        if saved.pending_start_ms != Some(expected) {
            if attached {
                *self = saved;
            }
            return Ok(attached);
        }
        saved.resume_part(id, started_ms);
        store_io::write(&record, &saved)?;
        *self = saved;
        Ok(true)
    }
    fn resume_part(&mut self, id: &str, started_ms: i64) {
        if !self.parts.iter().any(|p| p.id == id) {
            self.parts.push(Part {
                id: id.into(),
                started_ms,
                duration_ms: 0,
            });
            self.terminal_reason = None;
        }
        self.phase = Phase::Recording;
        self.pending_start_ms = None;
        self.pending_start_id = None;
        self.pending_start_pid = None;
        self.pending_start_saver = None;
    }
    /// Record the process that sent the Start for this exact pending attempt.
    /// Leaves other saved fields untouched and never overwrites a different start.
    pub fn record_pending_start_pid(
        &mut self,
        root: &Path,
        pending_ms: i64,
        pid: u32,
    ) -> io::Result<bool> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        let Some(mut saved) = read_locked(&record, &self.id)? else {
            return Ok(false);
        };
        if saved.pending_start_ms != Some(pending_ms) {
            return Ok(false);
        }
        if saved.pending_start_pid == Some(pid) {
            self.pending_start_pid = Some(pid);
            return Ok(true);
        }
        saved.pending_start_pid = Some(pid);
        store_io::write(&record, &saved)?;
        self.pending_start_pid = Some(pid);
        Ok(true)
    }
    /// Whether `id` can belong to this meeting's pending Start.
    /// A record without a saved pid keeps the legacy time-only behavior.
    /// Until a Start is sent, the process that saved it decides, once that process is gone.
    fn pending_start_accepts(&self, id: &str) -> bool {
        let saver = self
            .pending_start_saver
            .filter(|saver| Some(saver.start_ms) == self.pending_start_ms)
            .map(|saver| saver.pid)
            .filter(|pid| *pid != std::process::id());
        let Some(pid) = self.pending_start_pid.or(saver) else {
            return true;
        };
        if self.pending_start_id.as_deref() == Some(id) {
            return true;
        }
        id.rsplit_once('-')
            .and_then(|(_, suffix)| suffix.parse::<u32>().ok())
            == Some(pid)
    }
    /// Remembers the id a confirmed Start reply names so a later status poll
    /// can adopt the part once its manifest lands. Persists with the pending
    /// Start; cleared when the pending attempt resolves.
    pub fn remember_confirmed_start(&mut self, root: &Path, id: &str) -> io::Result<bool> {
        let Some(_) = self.pending_start_ms else {
            return Ok(false);
        };
        if !valid(id) {
            return Ok(false);
        }
        if self.pending_start_id.as_deref() == Some(id) {
            return Ok(true);
        }
        self.pending_start_id = Some(id.to_owned());
        self.save(root)?;
        Ok(true)
    }
    pub fn pause(&mut self, root: &Path) -> io::Result<()> {
        self.phase = Phase::Paused;
        self.save(root)?;
        self.write_view(root)
    }
    pub fn notes_ready(&self, root: &Path) -> io::Result<bool> {
        let folder = inputs(root).join(&self.id);
        if !folder.join("english-summary.json").is_file() {
            return Ok(false);
        }
        if matches!(
            super::Config::load_in(root)?
                .notes
                .unwrap_or_default()
                .engine(),
            super::notes::Engine::Scripts(_)
        ) {
            let summary =
                super::file_reads::checked_metadata(&folder.join("english-summary.json"))?
                    .modified()?;
            let manifest =
                super::file_reads::checked_metadata(&folder.join("manifest.json"))?.modified()?;
            let transcript =
                super::file_reads::checked_metadata(&folder.join("transcript.ndjson"))?
                    .modified()?;
            return Ok(summary >= manifest && summary >= transcript);
        }
        super::notes::queue::input_finished(root, &folder, &self.id)
    }
    /// Whether a saved summary or job already covers every part, not only those before a resume.
    pub fn notes_settled(&self, root: &Path, hex: &Path) -> io::Result<bool> {
        let folder = inputs(root);
        if self.requested_parts == 0 && self.parts.len() == 1 {
            return Ok(
                super::meeting_job::preserve_summary(&folder.join(&self.id), false)
                    || super::meeting_job::preserve_summary(&hex.join(&self.id), false)
                    || super::notes::queue::has_job(root, &self.id)?,
            );
        }
        if self.requested_parts != self.parts.len() {
            return Ok(false);
        }
        match super::notes::queue::accepted(root, &folder, &self.id) {
            Ok(true) => Ok(true),
            Ok(false) => self.notes_ready(root),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
    pub fn stale(&self) -> bool {
        self.notes_parts > 0 && self.parts.len() > self.notes_parts
    }
    pub fn elapsed_ms(&self) -> u64 {
        self.parts
            .iter()
            .fold(0u64, |total, p| total.saturating_add(p.duration_ms))
    }
    pub fn refresh(&mut self, hex: &Path) -> io::Result<()> {
        self.refresh_manifests(hex)
            .try_for_each(|manifest| manifest.map(drop))
    }
    pub fn refresh_manifests<'a>(
        &'a mut self,
        hex: &'a Path,
    ) -> impl Iterator<Item = io::Result<serde_json::Value>> + 'a {
        self.parts.iter_mut().map(move |part| {
            let m = super::speakers::manifest(&hex.join(&part.id))?;
            if let Some(duration) = super::meetings::interrupted_audio_ms(&m) {
                part.duration_ms = duration;
            } else if let Some(duration) = m["duration_ms"]
                .as_f64()
                .filter(|d| d.is_finite() && *d >= 0.0)
            {
                let duration = duration.min(u64::MAX as f64) as u64;
                if m["status"] == "complete" || duration > part.duration_ms {
                    part.duration_ms = duration;
                }
            }
            Ok(m)
        })
    }
    /// A wire ID narrows authority only after checking every candidate in the window.
    pub fn adopt_part(
        &mut self,
        root: &Path,
        hex: &Path,
        wire: Option<&str>,
        active: bool,
    ) -> io::Result<bool> {
        self.adopt_part_with_start(root, hex, wire, active, None)
    }

    /// Only the recorder can supply the start estimate for an ID-less active part.
    pub fn adopt_part_with_start(
        &mut self,
        root: &Path,
        hex: &Path,
        wire: Option<&str>,
        active: bool,
        estimated_start_ms: Option<i64>,
    ) -> io::Result<bool> {
        let Some(since) = self.pending_start_ms else {
            return Ok(false);
        };
        let Ok(Some(candidate)) = adoption_candidate(root, hex, since, self) else {
            return Ok(false);
        };
        if active && wire.is_none() {
            let at = candidate.1;
            if !estimated_start_ms.is_some_and(|start| in_window(start.min(at), start.max(at))) {
                return Ok(false);
            }
        }
        self.adopt_candidate(root, wire, active, candidate)
    }

    /// Why `adopt_part` would decline right now, without adopting.
    ///
    /// `adopt_part` collapses every rejection to `Ok(false)`; this read-only
    /// snapshot names the cause so tests can report it instead of guessing.
    /// It mirrors the candidate scan and ownership guards; a concurrent
    /// writer can still change the answer.
    #[doc(hidden)]
    pub fn adoption_rejection_reason(
        &self,
        root: &Path,
        hex: &Path,
        wire: Option<&str>,
        active: bool,
    ) -> Option<String> {
        let Some(since) = self.pending_start_ms else {
            return Some("no pending start".to_owned());
        };
        let (id, at, manifest) = match adoption_candidate(root, hex, since, self) {
            Err(error) => {
                return Some(format!("adoption scan rejected the manifests: {error}"));
            }
            Ok(None) => {
                return Some("no recording manifest in the pending-start window".to_owned());
            }
            Ok(Some(candidate)) => candidate,
        };
        if let Some(wire) = wire
            && wire != id
        {
            return Some(format!(
                "wire recording {wire} does not match candidate {id}"
            ));
        }
        if !active && manifest["status"] != "complete" {
            return Some(format!(
                "candidate {id} is {}, not complete",
                manifest["status"]
            ));
        }
        if active && wire.is_none() {
            return Some("ID-less active adoption needs a recording start estimate".to_owned());
        }
        match owner(root, &id) {
            Ok(Some(other)) if other.id != self.id => {
                return Some(format!(
                    "part {id} is already owned by meeting {}",
                    other.id
                ));
            }
            Ok(_) => {}
            Err(error) => return Some(format!("owner lookup for part {id} failed: {error}")),
        }
        match pending_at(root, at, &id) {
            Ok(contenders) => {
                if let Some(other) = contenders.into_iter().find(|m| m.id != self.id) {
                    return Some(format!(
                        "pending meeting {} competes for part {id}",
                        other.id
                    ));
                }
            }
            Err(error) => {
                return Some(format!(
                    "pending-meeting scan for part {id} failed: {error}"
                ));
            }
        }
        None
    }

    fn adopt_candidate(
        &mut self,
        root: &Path,
        wire: Option<&str>,
        active: bool,
        (id, at, manifest): (String, i64, serde_json::Value),
    ) -> io::Result<bool> {
        if wire.is_some_and(|wire| wire != id)
            || (!active && manifest["status"] != "complete")
            || (active
                && wire.is_none()
                && (manifest["status"] != "recording"
                    || manifest["id"].as_str() != Some(id.as_str())))
        {
            return Ok(false);
        }
        with_part_owner(root, &id, |owner| {
            if owner.is_some_and(|m| m.id != self.id)
                || pending_at(root, at, &id)?.any(|m| m.id != self.id)
            {
                return Ok(false);
            }
            self.confirm_pending_owned(root, &id, at)
        })
    }

    pub fn can_recover_recording(&self, part: &str) -> bool {
        self.phase != Phase::Ended
            && self.pending_start_ms.is_none()
            && self.terminal_reason.is_none()
            && self.parts.last().is_some_and(|last| last.id == part)
    }

    pub fn recover_recording(&mut self, root: &Path, hex: &Path, part: &str) -> io::Result<bool> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        let mut saved = read_locked(&record, &self.id)?.ok_or(io::ErrorKind::NotFound)?;
        if !saved.can_recover_recording(part) {
            return Ok(false);
        }
        // The UI may have waited on a notes save since it last saw the recording.
        let manifest = hex.join(part).join("manifest.json");
        let raw = super::meeting_router::inputs::Snapshot::read_file(&manifest, 1024 * 1024)?;
        let manifest: serde_json::Value = serde_json::from_slice(&raw)?;
        if manifest["status"] != "recording" || manifest["id"].as_str() != Some(part) {
            return Ok(false);
        }
        saved.phase = Phase::Recording;
        store_io::write(&record, &saved)?;
        *self = saved;
        Ok(true)
    }

    pub fn begin_from_hex(root: &Path, hex: &Path, id: &str, at: i64) -> io::Result<Option<Self>> {
        path(root, id)?;
        let manifest = file_reads::read(&hex.join(id).join("manifest.json"), 1024 * 1024)?;
        let v: serde_json::Value = serde_json::from_slice(&manifest)?;
        Self::begin_with_window(
            root,
            id,
            at,
            Some(v["created_at_ms"].as_i64().unwrap_or(at)),
        )
    }

    /// Recovery never sends a recorder command or starts notes.
    pub fn restore(mut self, root: &Path, hex: &Path) -> io::Result<Self> {
        if self.parts.is_empty()
            && self.pending_start_ms.is_none()
            && inputs(root)
                .join(&self.id)
                .join(super::live::NOTES_FILE)
                .is_file()
        {
            return Ok(self);
        }
        if matches!(
            self.recover_pending_start(root, hex)?,
            PendingStartRecovery::Unmatched
        ) && self.terminal_reason.is_some()
            && let Some(since) = self.pending_start_ms
        {
            self = retire_start(root, &self.id, since, None)?.ok_or(io::ErrorKind::NotFound)?;
        }
        self.restore_view(root, hex)
    }

    fn pending_start_owned_by_other(&self, root: &Path, hex: &Path, since: i64) -> bool {
        let Ok(found) = window_manifests(root, hex, since, self) else {
            return false;
        };
        if found.is_empty() {
            return false;
        }
        let Ok(held) = held_ids(root) else {
            return false;
        };
        found.iter().all(|(id, _, _)| held.contains(id))
            && found
                .iter()
                .all(|(id, _, _)| owner(root, id).is_ok_and(|m| m.is_some_and(|m| m.id != self.id)))
    }

    /// Only a complete scan with no candidate can report an unmatched attempt.
    pub fn recover_pending_start(
        &mut self,
        root: &Path,
        hex: &Path,
    ) -> io::Result<PendingStartRecovery> {
        let Some(since) = self.pending_start_ms else {
            return Ok(PendingStartRecovery::Waiting);
        };
        Ok(match adoption_candidate(root, hex, since, self) {
            Ok(Some(candidate)) => {
                if self.adopt_candidate(root, None, false, candidate)? {
                    PendingStartRecovery::Adopted
                } else if self.pending_start_owned_by_other(root, hex, since) {
                    PendingStartRecovery::Unmatched
                } else {
                    PendingStartRecovery::Waiting
                }
            }
            Ok(None) => PendingStartRecovery::Unmatched,
            Err(_) => {
                if self.pending_start_owned_by_other(root, hex, since) {
                    PendingStartRecovery::Unmatched
                } else {
                    PendingStartRecovery::Waiting
                }
            }
        })
    }

    pub fn restore_view(mut self, root: &Path, hex: &Path) -> io::Result<Self> {
        let _claim = self.claim(root)?;
        let record = path(root, &self.id)?;
        let _lock = super::meeting_delete::MeetingClaim::lock(&record.with_extension("lock"))?;
        self = read_locked(&record, &self.id)?.ok_or(io::ErrorKind::NotFound)?;
        self.refresh(hex)?;
        if self.phase == Phase::Recording {
            self.phase = Phase::Paused;
        }
        store_io::write(&record, &self)?;
        self.write_view_claimed(root)?;
        Ok(self)
    }
}
/// Physical parts never enter automatic notes, title, tasks, routing or Memory work.
pub fn held(root: &Path, id: &str) -> io::Result<bool> {
    Ok(scan_owner(root, id, false)?.is_some())
}

/// Every part id held by any logical meeting, from one scan. Batch form of
/// [`held`] for corpus scans; a part claimed mid-scan is the caller's race, as
/// it was between the per-folder check and enqueue.
pub fn held_ids(root: &Path) -> io::Result<std::collections::BTreeSet<String>> {
    let directory = root.join("local/meeting-parts");
    if !file_reads::directory(&directory) {
        return if directory.try_exists()? {
            Err(store_io::invalid("Unsafe meeting parts folder"))
        } else {
            Ok(std::collections::BTreeSet::new())
        };
    }
    let mut entries = std::fs::read_dir(&directory)?;
    let mut held = std::collections::BTreeSet::new();
    for entry in entries.by_ref().take(file_reads::ENTRIES_MAX) {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json") {
            let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if let Some(meeting) = read_locked(&path, id)? {
                held.extend(meeting.parts.into_iter().map(|part| part.id));
            }
        }
    }
    if entries.next().is_some() {
        return Err(store_io::invalid(
            "Meeting parts folder entry limit exceeded",
        ));
    }
    Ok(held)
}

/// Held part ids plus the pending flag from the same single scan, so corpus
/// passes need not read every parts record twice.
pub fn held_ids_and_pending(root: &Path) -> io::Result<(std::collections::BTreeSet<String>, bool)> {
    let directory = root.join("local/meeting-parts");
    if !file_reads::directory(&directory) {
        return if directory.try_exists()? {
            Err(store_io::invalid("Unsafe meeting parts folder"))
        } else {
            Ok((std::collections::BTreeSet::new(), false))
        };
    }
    let mut entries = std::fs::read_dir(&directory)?;
    let mut held = std::collections::BTreeSet::new();
    let mut pending = false;
    for entry in entries.by_ref().take(file_reads::ENTRIES_MAX) {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json") {
            let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if let Some(meeting) = read_locked(&path, id)? {
                pending |= meeting.pending_start_ms.is_some();
                held.extend(meeting.parts.into_iter().map(|part| part.id));
            }
        }
    }
    if entries.next().is_some() {
        return Err(store_io::invalid(
            "Meeting parts folder entry limit exceeded",
        ));
    }
    Ok((held, pending))
}

/// Whether any logical meeting awaits a part claim. One scan; the batch form
/// of the pending half of [`held_in`].
pub fn any_pending(root: &Path) -> io::Result<bool> {
    Ok(list(root)?
        .iter()
        .any(|meeting| meeting.pending_start_ms.is_some()))
}

#[path = "meeting_parts_input.rs"]
mod input;
pub use input::{EndedNotes, LeftOut, NotesBlocked, NotesIntent, PreparedNotes};

#[cfg(test)]
#[path = "meeting_parts_left_out_tests.rs"]
mod left_out_tests;
#[cfg(test)]
#[path = "meeting_parts_tests.rs"]
mod tests;

fn manifest_matches_part(manifest: &serde_json::Value, id: &str) -> bool {
    manifest
        .get("id")
        .is_none_or(|value| value.as_str() == Some(id))
}

fn in_window(since: i64, at: i64) -> bool {
    (since..=since.saturating_add(25_000)).contains(&at)
}

fn pending_at(
    root: &Path,
    at: i64,
    recording_id: &str,
) -> io::Result<impl Iterator<Item = Meeting>> {
    let recording_id = recording_id.to_owned();
    Ok(list(root)?.into_iter().filter(move |m| {
        m.pending_start_ms.is_some_and(|since| in_window(since, at))
            && m.pending_start_accepts(&recording_id)
    }))
}

pub fn unclaimed_for_recovery(root: &Path, hex: &Path, id: &str) -> io::Result<bool> {
    // A completion can claim the part after the initial owner lookup.
    with_part_owner(root, id, |owner| {
        if owner.is_some() {
            return Ok(false);
        }
        let manifest = super::speakers::manifest(&hex.join(id))?;
        let at = manifest["created_at_ms"]
            .as_i64()
            .ok_or_else(|| store_io::invalid("Recording manifest has no start time"))?;
        Ok(pending_at(root, at, id)?.next().is_none())
    })
}

/// Every unowned recording manifest inside the Resume window.
fn window_manifests(
    root: &Path,
    hex: &Path,
    since: i64,
    meeting: &Meeting,
) -> io::Result<Vec<(String, i64, serde_json::Value)>> {
    let suppressed = super::meeting_delete::suppressed_ids(root)?;
    let mut entries = file_reads::dir_iter(hex)?;
    let mut found = Vec::new();
    for entry in entries.by_ref().take(file_reads::ENTRIES_MAX) {
        let entry = entry?;
        if !file_reads::directory(&entry.path()) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if !valid(&id)
            || suppressed.contains(&id)
            || meeting.parts.iter().any(|p| p.id == id)
            || !meeting.pending_start_accepts(&id)
        {
            continue;
        }
        let raw = file_reads::read(&entry.path().join("manifest.json"), 1024 * 1024)?;
        let manifest: serde_json::Value = serde_json::from_slice(&raw)?;
        let at = manifest["created_at_ms"]
            .as_i64()
            .ok_or_else(|| store_io::invalid("Recording manifest has no start time"))?;
        if in_window(since, at) {
            if !manifest_matches_part(&manifest, &id) {
                return Err(store_io::invalid(
                    "Could not identify the resumed recording",
                ));
            }
            found.push((id, at, manifest));
        }
    }
    if entries.next().is_some() {
        return Err(store_io::invalid("Could not scan all recording manifests"));
    }
    Ok(found)
}

fn adoption_candidate(
    root: &Path,
    hex: &Path,
    since: i64,
    meeting: &Meeting,
) -> io::Result<Option<(String, i64, serde_json::Value)>> {
    let mut found = window_manifests(root, hex, since, meeting)?;
    match found.len() {
        0 => Ok(None),
        1 => Ok(found.pop()),
        _ => {
            let held = held_ids(root)?;
            found.retain(|(id, _, _)| !held.contains(id));
            if found.len() == 1 {
                Ok(found.pop())
            } else {
                Err(store_io::invalid(
                    "Could not identify the resumed recording",
                ))
            }
        }
    }
}

/// A completed pair cannot identify the attempted part. Keep waiting for
/// active or unreadable candidates, and preserve any draft on an empty Start.
fn retire_completed_pair(meeting: &Meeting, root: &Path, hex: &Path) -> io::Result<bool> {
    let Some(since) = meeting.pending_start_ms else {
        return Ok(false);
    };
    let Ok(found) = window_manifests(root, hex, since, meeting) else {
        return Ok(false);
    };
    if found.len() < 2 || found.iter().any(|(_, _, m)| m["status"] != "complete") {
        return Ok(false);
    }
    let draft = meeting.parts.is_empty().then_some(Draft::Empty);
    Ok(retire_start(root, &meeting.id, since, draft)?.is_none_or(|m| m.pending_start_ms.is_none()))
}

/// A finished notification can beat the UI's first status reply after Start.
pub fn held_in(root: &Path, hex: &Path, id: &str) -> io::Result<bool> {
    path(root, id)?;
    if held(root, id)? {
        return Ok(true);
    }
    if !list(root)?.iter().any(|m| m.pending_start_ms.is_some()) {
        #[cfg(test)]
        if let Some(hook) = BETWEEN_HELD_IN_SCANS.take() {
            hook();
        }
        return held(root, id);
    }
    let raw = file_reads::read(&hex.join(id).join("manifest.json"), 1024 * 1024)?;
    let manifest: serde_json::Value = serde_json::from_slice(&raw)?;
    if let Some(at) = manifest["created_at_ms"].as_i64() {
        let mut contenders = pending_at(root, at, id)?;
        if let Some(mut meeting) = contenders.next() {
            if contenders.next().is_none() {
                if meeting.adopt_part(root, hex, Some(id), false)? {
                    return Ok(true);
                }
                if retire_completed_pair(&meeting, root, hex)? {
                    return held(root, id);
                }
            }
            return Err(io::ErrorKind::WouldBlock.into());
        }
    }
    held(root, id)
}

/// Preserve the old notes while the script writes the replacement for a joined input.
pub fn prepare_script_update(root: &Path, id: &str) -> io::Result<()> {
    let _claim = super::meeting_delete::claim_write(root, id)?.ok_or(io::ErrorKind::NotFound)?;
    let folder = inputs(root).join(id);
    let summary = folder.join("english-summary.json");
    if summary.is_file() {
        store_io::atomic_write(
            &folder.join("previous-summary.json"),
            &file_reads::read(&summary, file_reads::SUMMARY_MAX)?,
        )?;
        std::fs::remove_file(summary)?;
    }
    Ok(())
}
