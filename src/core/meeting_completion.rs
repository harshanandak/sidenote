//! Local receipts for acknowledged stops, kept with each aggregate's inputs.
use super::{
    file_reads, meeting_delete, meeting_parts, meeting_router::inputs::Snapshot, store_io,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, io, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub aggregate_id: String,
    pub part_id: String,
    /// Must increase for a new Stop on the same part, including across restarts.
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotesIntent {
    Pause,
    Generate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wait {
    Waiting,
    NeedsRecheck,
    TimedOut,
    Cancelled,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub stop: Stop,
    pub notes: NotesIntent,
    /// Original deadline for display after recovery. Active waits use a monotonic clock.
    pub deadline_unix_ms: i64,
    pub wait: Wait,
    /// True while an accepted Stop's requested summary still needs to be queued.
    #[serde(default, skip_serializing_if = "is_false")]
    pub summary_pending: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Store an acknowledged Stop. A duplicate returns the saved receipt. A stale
/// generation or unavailable aggregate/part returns `None`.
pub fn record_stop(
    root: &Path,
    stop: Stop,
    notes: NotesIntent,
    deadline_unix_ms: i64,
) -> io::Result<Option<Record>> {
    record_stop_checked(root, stop, notes, deadline_unix_ms, |_| Ok(()))
}

fn record_stop_checked(
    root: &Path,
    stop: Stop,
    notes: NotesIntent,
    deadline_unix_ms: i64,
    check: impl FnMut(store_io::WriteStage) -> io::Result<()>,
) -> io::Result<Option<Record>> {
    with_receipt(root, &stop.aggregate_id, &stop.part_id, |path| {
        let _lock = store_io::lock(&path.with_extension("lock"))?;
        if let Some(saved) = load(path, &stop.aggregate_id, &stop.part_id)?
            && saved.stop.generation >= stop.generation
        {
            return Ok((saved.stop == stop).then_some(saved));
        }
        let record = Record {
            stop: stop.clone(),
            notes,
            deadline_unix_ms,
            wait: Wait::Waiting,
            summary_pending: notes == NotesIntent::Generate,
        };
        store_io::atomic_write_checked(path, &serde_json::to_vec_pretty(&record)?, check)?;
        Ok(Some(record))
    })
}

/// An unresolved wait restored from disk needs an explicit recheck. A clock
/// change or duplicate Stop cannot give that receipt a new wait budget.
pub fn reopen(root: &Path, aggregate_id: &str, part_id: &str) -> io::Result<Option<Record>> {
    with_receipt(root, aggregate_id, part_id, |path| {
        let mut record = load(path, aggregate_id, part_id)?;
        if let Some(record) = &mut record
            && record.wait == Wait::Waiting
        {
            record.wait = Wait::NeedsRecheck;
        }
        Ok(record)
    })
}

/// Advance only this Stop's foreground wait. Background input readiness and
/// the original notes intent are independent of the foreground wait outcome.
pub fn set_wait(root: &Path, stop: &Stop, wait: Wait) -> io::Result<Option<Record>> {
    with_receipt(root, &stop.aggregate_id, &stop.part_id, |path| {
        let _lock = store_io::lock(&path.with_extension("lock"))?;
        let Some(mut record) =
            load(path, &stop.aggregate_id, &stop.part_id)?.filter(|record| &record.stop == stop)
        else {
            return Ok(None);
        };
        if matches!(
            (record.wait, wait),
            (
                Wait::Waiting,
                Wait::TimedOut | Wait::Cancelled | Wait::Completed
            ) | (Wait::TimedOut, Wait::Cancelled)
        ) {
            record.wait = wait;
            if wait == Wait::Cancelled {
                record.summary_pending = false;
            }
            store_io::write(path, &record)?;
        }
        Ok(Some(record))
    })
}

/// Clear a Stop's pending summary request after it is queued, cancelled, or no longer needed.
pub fn clear_summary(root: &Path, stop: &Stop) -> io::Result<Option<Record>> {
    with_receipt(root, &stop.aggregate_id, &stop.part_id, |path| {
        let _lock = store_io::lock(&path.with_extension("lock"))?;
        let Some(mut record) =
            load(path, &stop.aggregate_id, &stop.part_id)?.filter(|record| &record.stop == stop)
        else {
            return Ok(None);
        };
        if record.summary_pending {
            record.summary_pending = false;
            store_io::write(path, &record)?;
        }
        Ok(Some(record))
    })
}

/// Reopen Stops whose accepted summary request has not been settled yet.
pub fn pending_summaries(root: &Path) -> io::Result<Vec<Record>> {
    let mut pending = Vec::new();
    for meeting in meeting_parts::list_undamaged(root)?.0 {
        if meeting.ended_in_hex() || meeting.pending_start_ms.is_some() {
            continue;
        }
        let Some(last) = meeting.parts.last() else {
            continue;
        };
        match reopen(root, &meeting.id, &last.id) {
            Ok(Some(record))
                if record.summary_pending
                    && record.notes == NotesIntent::Generate
                    && record.wait != Wait::Cancelled =>
            {
                pending.push(record);
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidData
                        | io::ErrorKind::UnexpectedEof
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(pending)
}

fn with_receipt(
    root: &Path,
    aggregate_id: &str,
    part_id: &str,
    operation: impl FnOnce(&Path) -> io::Result<Option<Record>>,
) -> io::Result<Option<Record>> {
    let mut claims = Vec::new();
    for id in BTreeSet::from([aggregate_id, part_id]) {
        let Some(claim) = meeting_delete::claim_write(root, id)? else {
            return Ok(None);
        };
        claims.push(claim);
    }
    if !meeting_parts::read(root, aggregate_id)?
        .is_some_and(|meeting| meeting.parts.iter().any(|part| part.id == part_id))
    {
        return Ok(None);
    }
    // Recycle moves the whole input directory while holding these same claims exclusively.
    let folder = meeting_parts::inputs(root).join(aggregate_id);
    file_reads::checked_metadata(&folder.join("manifest.json"))?;
    operation(&folder.join(format!("completion-{part_id}.json")))
}

fn load(path: &Path, aggregate_id: &str, part_id: &str) -> io::Result<Option<Record>> {
    // A writer must compare generations against disk, even during a cached refresh.
    let bytes = match store_io::retry_sharing_violation(|| Snapshot::read_file(path, 4096)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let record: Record = serde_json::from_slice(&bytes)?;
    if record.stop.aggregate_id != aggregate_id || record.stop.part_id != part_id {
        return Err(store_io::invalid(
            "Completion receipt has a different Stop identity",
        ));
    }
    Ok(Some(record))
}

#[cfg(test)]
mod tests;
