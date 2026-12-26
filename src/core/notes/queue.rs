use super::{
    Admission, Engine, Helper, JobState, Language, NotesSettings, Request,
    attempt::{self, Generation},
    external_baselines::{self, Capture},
    freshness,
    helper::{self, Failure, Run},
    joined, language, partial, prompt, schema, transcript, translation,
};
use crate::core::failure::{AtStage, Stage};
use crate::core::meeting_job::{self, Stage as JobStage};
use crate::core::meeting_router::inputs::Snapshot;
use crate::core::{self, agent_instructions::Agent, file_reads, store_io};
use crate::platform::CommandExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Job {
    #[serde(default)]
    pub stage: JobStage,
    #[serde(flatten)]
    pub state: JobState,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transient_deferrals: u32,
    pub next_try_at: Option<i64>,
    pub helper: Option<Helper>,
    pub model: String,
    pub instructions: String,
    pub updated_at: i64,
    pub message: String,
    pub request: Option<Request>,
    #[serde(default)]
    pub sorting_pending: bool,
    #[serde(default)]
    pub transcript_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing_fallbacks: Vec<core::meeting_router::fallback::RoutingFallback>,
    #[serde(default)]
    pub input_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<Generation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_attempt: Option<attempt::Identity>,
    #[serde(default)]
    pub replace_summary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_consent: Option<String>,
    #[serde(default)]
    pub translation: Option<translation::Disposition>,
}
pub const EDITS_NEED_CONFIRM: &str = "summary edits need confirmation";
pub const NOTES_CHANGED: &str = super::archive::CHANGED_MESSAGE;
pub const ARCHIVE_FAILED: &str = super::archive::FAILED_MESSAGE;
fn is_zero(value: &u32) -> bool {
    *value == 0
}
fn backend_retry_delay(attempt: u32) -> Option<i64> {
    match attempt {
        1 => Some(15 * 60_000),
        2 => Some(60 * 60_000),
        _ => None,
    }
}
fn transient_io(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ) || core::meeting_delete::busy(error)
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(5)))
}
const TRANSIENT_DEFER_MESSAGE: &str = "local notes data temporarily unavailable; deferred";
const TRANSIENT_READ_RETRY_FILE: &str = "transient-retry.json";
const TRANSIENT_READ_RETRY_LIMIT: u32 = 2;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct TransientReadRetry {
    failures: u32,
    next_at: i64,
}
fn transient_read_retry_delay(failures: u32) -> Option<i64> {
    (failures <= TRANSIENT_READ_RETRY_LIMIT)
        .then(|| backend_retry_delay(failures))
        .flatten()
}
fn transient_retry_path(root: &Path) -> PathBuf {
    jobs(root).join(TRANSIENT_READ_RETRY_FILE)
}
fn read_transient_retries(root: &Path) -> io::Result<BTreeMap<String, TransientReadRetry>> {
    #[cfg(test)]
    if let Some(kind) = RETRY_METADATA_READ_ERROR.get() {
        return Err(io::Error::from(kind));
    }
    match store_io::read_bounded(&transient_retry_path(root), file_reads::JOURNAL_MAX) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::from),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}
fn write_transient_retries_locked(
    root: &Path,
    entries: &BTreeMap<String, TransientReadRetry>,
) -> io::Result<()> {
    let path = transient_retry_path(root);
    if entries.is_empty() {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
    }
    store_io::write(&path, entries)
}
fn quarantine_unreadable_job(root: &Path, id: &str, path: &Path) -> io::Result<bool> {
    let Some(_recycle) = core::meeting_delete::claim_write(root, id)? else {
        return Ok(false);
    };
    let target = path.with_extension(format!(
        "json.{}.quarantined",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let quarantined = fs::rename(path, target).is_ok();
    let message = if quarantined {
        "unreadable job quarantined"
    } else {
        "unreadable job skipped; quarantine could not be written"
    };
    let _ = log(root, id, message);
    Ok(quarantined)
}
fn defer_transient_read(
    root: &Path,
    id: &str,
    path: &Path,
    current_time: i64,
    retries: &mut Option<BTreeMap<String, TransientReadRetry>>,
    retries_dirty: &mut bool,
) -> io::Result<bool> {
    let Some(map) = retries.as_mut() else {
        let _ = log(
            root,
            id,
            "unreadable job deferred; retry metadata unavailable",
        );
        return Ok(true);
    };
    if let Some(entry) = map.get(id)
        && entry.next_at > current_time
    {
        return Ok(true);
    }
    let failures = map
        .get(id)
        .map_or(0, |entry| entry.failures)
        .saturating_add(1);
    if let Some(delay) = transient_read_retry_delay(failures) {
        map.insert(
            id.to_owned(),
            TransientReadRetry {
                failures,
                next_at: current_time.saturating_add(delay),
            },
        );
        *retries_dirty = true;
        let _ = log(root, id, TRANSIENT_DEFER_MESSAGE);
        return Ok(true);
    }
    if quarantine_unreadable_job(root, id, path)? {
        if map.remove(id).is_some() {
            *retries_dirty = true;
        }
        return Ok(false);
    }
    Ok(true)
}
impl Job {
    fn new(request: Option<Request>, settings: &NotesSettings) -> Self {
        Self {
            stage: JobStage::Pipeline,
            state: JobState::Queued,
            attempts: 0,
            transient_deferrals: 0,
            next_try_at: None,
            helper: settings.effective_helper(),
            model: settings
                .effective_helper()
                .map(|h| {
                    if settings.model.trim().is_empty() {
                        h.default_model().into()
                    } else {
                        settings.model.clone()
                    }
                })
                .unwrap_or_default(),
            instructions: "default".into(),
            updated_at: now(),
            message: "queued".into(),
            request,
            sorting_pending: false,
            transcript_revision: None,
            routing_fallbacks: Vec::new(),
            input_revision: None,
            generation: None,
            active_attempt: None,
            replace_summary: false,
            edit_consent: None,
            translation: None,
        }
    }
    fn ready(&self, time: i64, root: &Path) -> bool {
        let transient_waiting = self.state == JobState::Queued
            && self.message == TRANSIENT_DEFER_MESSAGE
            && self.next_try_at.is_some_and(|at| at > time);
        (!transient_waiting
            && matches!(
                self.state,
                JobState::Queued | JobState::Running | JobState::InputBlocked
            )
            && (!matches!(
                self.message.as_str(),
                WAITING_FOR_TRANSCRIPT | CHECK_RECOVERY
            ) || (self.message == WAITING_FOR_TRANSCRIPT
                && !core::meeting_router::jobs::notes_enabled(root).unwrap_or(false))
                || self.next_try_at.is_none_or(|at| at <= time)))
            || matches!(self.state, JobState::BackendError {next_try_ms: Some(at), ..} if at <= time)
    }
    pub(super) fn waiting_for_transcript(&self) -> bool {
        self.state == JobState::Queued
            && matches!(
                self.message.as_str(),
                WAITING_FOR_TRANSCRIPT | CHECK_RECOVERY
            )
    }
}

pub(super) const WAITING_FOR_TRANSCRIPT: &str = "waiting for transcript revision";

pub(crate) fn verified_ended_capture(
    root: &Path,
    folder: &Path,
    saved: &core::meeting_parts::Meeting,
) -> io::Result<Option<Capture>> {
    let job = read(root, &saved.id)?;
    let revision = job.as_ref().and_then(|job| job.input_revision.as_deref());
    if !binding(folder, saved.parts.len(), revision)? {
        return Ok(None);
    }
    verify_capture(folder, saved, revision).map(Some)
}

enum Input {
    Original(Option<Box<Capture>>),
    Saved(String),
    Pinned(Box<transcript::Selection>),
}
struct ValidatedOriginal<'a> {
    folder: &'a Path,
    bytes: std::cell::RefCell<Option<std::rc::Rc<[u8]>>>,
}
impl ValidatedOriginal<'_> {
    fn bytes(&self) -> io::Result<std::rc::Rc<[u8]>> {
        if let Some(bytes) = self.bytes.borrow().as_ref() {
            return Ok(bytes.clone());
        }
        let bytes: std::rc::Rc<[u8]> = core::recording_guard::eligible_capture(self.folder)?.into();
        *self.bytes.borrow_mut() = Some(bytes.clone());
        Ok(bytes)
    }
}
#[cfg(all(test, windows))]
thread_local! {
    pub(super) static BEFORE_PIN_CHECK: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}
fn has_transcript_text(input: &str) -> bool {
    !input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .trim()
        .is_empty()
}

fn saved_redo(folder: &Path, job: &Job) -> Option<Input> {
    if job.request != Some(Request::RedoTasks) {
        return None;
    }
    let saved = text(&folder.join("english-transcript.md"), file_reads::STORE_MAX).ok()?;
    has_transcript_text(&saved).then_some(Input::Saved(saved))
}

fn binding_path(folder: &Path, parts: usize) -> PathBuf {
    folder.join(format!("sidenote-notes-binding-{parts}"))
}

#[cfg(all(test, windows))]
thread_local! {
    pub(super) static BINDING_READ_ERROR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

const RESTORE_BINDING: &str = "Restore the original notes receipt and prepared input";

fn read_binding_marker(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(test)]
    if let Some(checkpoint) = BEFORE_BINDING_MARKER_READ.take() {
        checkpoint();
    }
    #[cfg(all(test, windows))]
    if let Some(code) = BINDING_READ_ERROR.get() {
        return Err(io::Error::from_raw_os_error(code));
    }
    Snapshot::read_file(path, 128)
}

fn binding(folder: &Path, parts: usize, revision: Option<&str>) -> io::Result<bool> {
    let ended = revision.and_then(|r| r.strip_prefix("ended:"));
    let current = ended.is_some_and(|r| {
        r.split(':')
            .next()
            .and_then(|n| n.parse().ok())
            .is_none_or(|n: usize| n == parts)
    });
    let valid = ended
        .and_then(|r| r.split_once(':'))
        .is_some_and(|(_, digest)| {
            current && digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
        });
    match read_binding_marker(&binding_path(folder, parts)) {
        Ok(bytes) if valid && revision.map(str::as_bytes) == Some(bytes.as_slice()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !current => Ok(false),
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                && !core::meeting_delete::busy(&error) =>
        {
            Err(store_io::invalid(
                "Restore read access to the original notes binding",
            ))
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Err(store_io::invalid(RESTORE_BINDING)),
    }
}

pub(in crate::core) fn binding_mismatch(error: &io::Error) -> bool {
    store_io::message(error) == Some(RESTORE_BINDING)
}

#[cfg(all(test, any(windows, target_os = "linux")))]
pub(in crate::core) fn publish_binding(
    path: &Path,
    revision: &str,
    check: impl FnMut(store_io::WriteStage) -> io::Result<()>,
) -> io::Result<()> {
    store_io::publish_rename_checked(path, revision.as_bytes(), 128, check, |current| {
        if current == revision.as_bytes() {
            Ok(())
        } else {
            Err(store_io::invalid(RESTORE_BINDING))
        }
    })
}

fn automatic_aggregate(meeting: &core::meeting_parts::Meeting) -> bool {
    meeting.ended_in_hex() && meeting.requested_parts == meeting.parts.len()
}

fn current_binding(
    root: &Path,
    id: &str,
    revision: Option<&str>,
) -> io::Result<Option<(PathBuf, core::meeting_parts::Meeting)>> {
    let Some(saved) = core::meeting_parts::read(root, id)?.filter(automatic_aggregate) else {
        return Ok(None);
    };
    let folder = core::meeting_parts::inputs(root).join(id);
    Ok(binding(&folder, saved.parts.len(), revision)?.then_some((folder, saved)))
}

fn binding_refused(root: &Path, id: &str, revision: Option<&str>) -> bool {
    current_binding(root, id, revision).is_err_and(|e| e.kind() == io::ErrorKind::InvalidData)
}

pub(super) fn visible_state(
    root: &Path,
    id: &str,
    revision: Option<&str>,
    state: JobState,
    transcript_wait: bool,
) -> JobState {
    let state = if state == JobState::Running && !job_owned(root, id).unwrap_or(false) {
        JobState::Queued
    } else {
        state
    };
    // Project the refusal from the admitted files without rewriting the receipt.
    let refused = match current_binding(root, id, revision) {
        Err(error) => error.kind() == io::ErrorKind::InvalidData,
        Ok(Some((folder, saved))) if state == JobState::Queued => {
            (transcript_wait && core::recording_guard::receipt_unreadable(root, id))
                || verify_capture(&folder, &saved, revision).is_err_and(|error| {
                    !core::meeting_delete::busy(&error)
                        && matches!(
                            error.kind(),
                            io::ErrorKind::InvalidData
                                | io::ErrorKind::UnexpectedEof
                                | io::ErrorKind::PermissionDenied
                        )
                })
        }
        Ok(_) => false,
    };
    if refused {
        JobState::InputBlocked
    } else {
        state
    }
}

fn retained_capture(
    folder: &Path,
    saved: &core::meeting_parts::Meeting,
    job: &Job,
) -> io::Result<Option<Capture>> {
    if !binding(folder, saved.parts.len(), job.input_revision.as_deref())? {
        return Ok(None);
    }
    verify_capture(folder, saved, job.input_revision.as_deref()).map(Some)
}

fn verify_capture(
    folder: &Path,
    saved: &core::meeting_parts::Meeting,
    revision: Option<&str>,
) -> io::Result<Capture> {
    let capture = Capture::read(folder, saved)?;
    if revision != Some(capture.revision().as_str()) {
        return Err(store_io::invalid("Admitted recording input changed"));
    }
    Ok(capture)
}

pub const UNAVAILABLE_TRANSCRIPT: &str = "There is no usable transcript for this meeting. If its audio was kept, transcribe it again, then press Try again.";

pub const INTERRUPTED: &str =
    "The recording was interrupted, and Sidenote could not use its transcript.";
pub const SHORT: &str = "Too short for notes. Choose Keep in Short recordings to process it.";
pub const CHECK_RECOVERY: &str = "waiting for recording recovery";
pub const ABANDONED: &str = "The recording stopped before transcription finished. Restart Sidenote to finish it, then press Try again.";

fn recorder_busy(folder: &Path) -> bool {
    let path = folder.join("active.lock");
    if store_io::reject_reparse(&path).is_err() || !path.is_file() {
        return false;
    }
    fs::File::open(path)
        .is_ok_and(|file| matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
}

/// Recovery visits folders serially and only claims the folder it is processing.
/// The manifest is checked first so that probing never touches the lock of a recording that is starting.
fn recovering_another(meetings: &Path) -> bool {
    fs::read_dir(meetings).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let folder = entry.path();
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && manifest(&folder).is_ok_and(|m| m["sidenote_recovery_attempts"].is_u64())
                && recorder_busy(&folder)
        })
    })
}

const REPREPARED_INPUT: &str = "prepared input refreshed";

enum ClaimInput {
    Ready(Input),
    /// Rebuild a missing or mismatched prepared folder from its finished parts.
    Reprepare,
    Unavailable(&'static str),
    /// Checked again later, because a failed read looks the same as a missing transcript.
    Wait,
}

fn requested_job(job: &Job) -> bool {
    matches!(job.state, JobState::Queued | JobState::Running)
        && job.request.is_some()
        && !job.sorting_pending
}

fn manual_summary_job(job: &Job) -> bool {
    requested_job(job) && matches!(job.request, Some(Request::MakeNotes | Request::TryAgain))
}

/// Decides whether a multi-part job with a missing or mismatched prepared folder
/// should wait for active parts, rebuild its prepared input once, or settle.
fn multipart_missing_or_changed(
    hex: &Path,
    m: &core::meeting_parts::Meeting,
    job: &Job,
) -> Option<ClaimInput> {
    if m.phase != core::meeting_parts::Phase::Ended || m.pending_start_ms.is_some() {
        return None;
    }
    let (mut active, mut unreadable, mut usable) = (false, false, false);
    for part in &m.parts {
        let dir = hex.join(&part.id);
        if recorder_busy(&dir) {
            return Some(ClaimInput::Wait);
        }
        match manifest(&dir)
            .ok()
            .and_then(|pm| pm["status"].as_str().map(str::to_owned))
            .as_deref()
        {
            Some("complete") => usable = true,
            Some("interrupted") if m.parts.len() == 1 && !m.ended_in_hex() => usable = true,
            Some("failed" | "interrupted") => {}
            Some("starting" | "recording" | "transcribing") => active = true,
            _ => unreadable = true,
        }
    }
    let checked = matches!(job.message.as_str(), CHECK_RECOVERY | REPREPARED_INPUT);
    if active {
        return Some(if !checked || recovering_another(hex) {
            ClaimInput::Wait
        } else {
            ClaimInput::Unavailable(ABANDONED)
        });
    }
    if unreadable && !checked {
        return Some(ClaimInput::Wait);
    }
    let can_reprepare = !unreadable
        && usable
        && !m.ended_in_hex()
        && (m.requested_parts == 0 || m.requested_parts == m.parts.len())
        && job.message != REPREPARED_INPUT;
    Some(if can_reprepare {
        ClaimInput::Reprepare
    } else {
        ClaimInput::Unavailable(UNAVAILABLE_TRANSCRIPT)
    })
}

/// What a requested job says when its interrupted recording cannot be summarised yet.
/// A claimed folder may still gain its words. A busy file is checked once more, so the job always settles.
fn interrupted_without_input(folder: &Path, job: &Job, error: &io::Error) -> ClaimInput {
    if recorder_busy(folder) || (transient_io(error) && job.message != CHECK_RECOVERY) {
        ClaimInput::Wait
    } else {
        ClaimInput::Unavailable(interruption_error(error).unwrap_or(INTERRUPTED))
    }
}

fn job_input(
    root: &Path,
    meetings: &Path,
    id: &str,
    job: &Job,
    publish: bool,
) -> io::Result<Option<ClaimInput>> {
    let receipt = job.input_revision.as_deref();
    let hex = meetings;
    let source = core::meeting_parts::source(root, meetings, id);
    let meetings = source.as_path();
    let manual = manual_summary_job(job);
    let mut settles = manual;
    if let Some(m) = core::meeting_parts::read(root, id)? {
        settles = requested_job(job);
        let folder = meetings.join(id);
        // Validate the shared prepared-input parent before classifying the
        // per-meeting child, so a shared-parent failure can never become a
        // deferral for one meeting.
        let parent = folder.parent().ok_or(io::ErrorKind::InvalidInput)?;
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() && !crate::platform::linked(&meta) => {}
            Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(error) => return Err(error),
        }
        // A missing per-meeting child defers this job; any other child error
        // propagates for the whole drain.
        let folder_exists = match fs::symlink_metadata(&folder) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        let automatic_aggregate = automatic_aggregate(&m);
        if folder_exists && automatic_aggregate {
            match (retained_capture(&folder, &m, job), receipt) {
                (Ok(Some(capture)), Some(revision)) => {
                    return match capture.eligible(root, id, revision, publish) {
                        Ok(true) => Ok(Some(ClaimInput::Ready(Input::Original(Some(Box::new(
                            capture,
                        )))))),
                        Ok(false) => Ok(None),
                        Err(error)
                            if job.state == JobState::InputBlocked
                                || job.waiting_for_transcript()
                                || core::meeting_delete::busy(&error) =>
                        {
                            Ok(None)
                        }
                        Err(error) => Err(error),
                    };
                }
                (Ok(None), _) => {}
                _ => return Ok(None),
            }
        }
        let revision = folder_exists
            .then(|| core::recording_source::revision::input(&folder))
            .transpose()?;
        if revision.is_none() || m.requested_parts == 0 || job.input_revision != revision {
            if settles && !(automatic_aggregate && binding_refused(root, id, receipt)) {
                return Ok(multipart_missing_or_changed(hex, &m, job));
            }
            return Ok(None);
        }
        if job.request.is_none() && !automatic_aggregate {
            return Ok(None);
        }
    }
    if receipt.is_some_and(|revision| revision.starts_with("ended:")) {
        return Ok(None);
    }
    use core::recording_guard::Eligibility;
    let folder = meetings.join(id);
    let recording = if job.request.is_some() {
        manifest(&folder).ok()
    } else {
        None
    };
    if let Some(m) = recording.as_ref().filter(|m| m["status"] == "interrupted") {
        return Ok(Some(
            match requested_input(root, id, &folder, m, job.request) {
                Err(error) if manual => interrupted_without_input(&folder, job, &error),
                _ => ClaimInput::Ready(Input::Original(None)),
            },
        ));
    }
    let eligibility = core::recording_guard::eligibility(root, meetings, id)?;
    let input = match eligibility {
        Eligibility::Eligible => Some(Input::Original(None)),
        Eligibility::Unknown if complete(&folder) => {
            if let Some(pin) = job.transcript_revision.as_deref()
                && core::meeting_router::jobs::notes_enabled(root)?
                && let Some(selection) = transcript::pinned(root, id, pin)
            {
                Some(Input::Pinned(Box::new(selection)))
            } else {
                saved_redo(&folder, job)
            }
        }
        _ => None,
    };
    Ok(match input {
        Some(input) => Some(ClaimInput::Ready(input)),
        None if settles => {
            let recording = recording.unwrap_or_default();
            Some(match recording["status"].as_str() {
                _ if recorder_busy(&folder) => ClaimInput::Wait,
                Some("complete") if eligibility == Eligibility::Short => {
                    ClaimInput::Unavailable(SHORT)
                }
                _ if !matches!(job.message.as_str(), CHECK_RECOVERY | REPREPARED_INPUT) => {
                    ClaimInput::Wait
                }
                Some("starting" | "recording" | "transcribing") => {
                    if recovering_another(meetings) {
                        ClaimInput::Wait
                    } else {
                        ClaimInput::Unavailable(ABANDONED)
                    }
                }
                _ => ClaimInput::Unavailable(UNAVAILABLE_TRANSCRIPT),
            })
        }
        None => None,
    })
}
#[cfg(all(test, windows))]
thread_local! {
    static TEST_NOW: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, windows))]
pub(super) struct ClockGuard(Option<i64>);

#[cfg(all(test, windows))]
impl ClockGuard {
    pub(super) fn set(now_ms: i64) -> Self {
        Self(TEST_NOW.replace(Some(now_ms)))
    }

    pub(super) fn advance(&self, delta_ms: i64) {
        let next = TEST_NOW
            .get()
            .expect("test clock not set")
            .saturating_add(delta_ms);
        TEST_NOW.set(Some(next));
    }
}

#[cfg(all(test, windows))]
impl Drop for ClockGuard {
    fn drop(&mut self) {
        TEST_NOW.set(self.0);
    }
}

fn now() -> i64 {
    #[cfg(all(test, windows))]
    if let Some(now_ms) = TEST_NOW.get() {
        return now_ms;
    }
    chrono::Utc::now().timestamp_millis()
}
fn jobs(root: &Path) -> PathBuf {
    root.join("local/notes-jobs")
}
pub(in crate::core) fn job_path(root: &Path, id: &str) -> PathBuf {
    jobs(root).join(format!("{id}.json"))
}
pub(super) fn job_owned(root: &Path, id: &str) -> io::Result<bool> {
    let path = jobs(root).join(format!("{id}.lock"));
    if !path.try_exists()? {
        return Ok(false);
    }
    match core::meeting_delete::MeetingClaim::try_lock(&path) {
        Err(error) if core::meeting_delete::busy(&error) => Ok(true),
        result => result.map(|_| false),
    }
}
#[cfg(test)]
thread_local! {
    pub(super) static PROCESS_ERROR: std::cell::Cell<Option<io::ErrorKind>> =
        const { std::cell::Cell::new(None) };
    pub(super) static AFTER_PUBLISH_ERROR: std::cell::Cell<Option<io::ErrorKind>> =
        const { std::cell::Cell::new(None) };
    pub(super) static JOB_READ_ERROR: std::cell::Cell<Option<io::ErrorKind>> =
        const { std::cell::Cell::new(None) };
    pub(super) static RETRY_METADATA_READ_ERROR: std::cell::Cell<Option<io::ErrorKind>> =
        const { std::cell::Cell::new(None) };
}
pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}
pub(super) fn read(root: &Path, id: &str) -> io::Result<Option<Job>> {
    if !valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    match store_io::read_bounded(&job_path(root, id), file_reads::JOURNAL_MAX) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::from),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

type JobStamp = (u64, SystemTime, Option<SystemTime>);
#[derive(Default)]
struct ScheduleCache {
    root: PathBuf,
    jobs: BTreeMap<String, (JobStamp, Arc<Job>)>,
}
fn job_stamp(path: &Path) -> io::Result<JobStamp> {
    let meta = fs::symlink_metadata(path)?;
    if !file_reads::regular(&meta) {
        return Err(store_io::invalid("Unsafe notes job"));
    }
    Ok((meta.len(), meta.modified()?, meta.created().ok()))
}
// Only scheduling uses this cache; claiming work still rereads the locked job.
fn scheduled_job(root: &Path, id: &str) -> io::Result<Option<Arc<Job>>> {
    #[cfg(test)]
    if let Some(kind) = JOB_READ_ERROR.get() {
        return Err(io::Error::from(kind));
    }
    static CACHE: OnceLock<Mutex<ScheduleCache>> = OnceLock::new();
    let path = job_path(root, id);
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| {
            let mut cache = poisoned.into_inner();
            cache.jobs.clear();
            cache
        });
    if cache.root != root {
        cache.root = root.to_owned();
        cache.jobs.clear();
    }
    let before = match job_stamp(&path) {
        Ok(stamp) => stamp,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            cache.jobs.remove(id);
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    if let Some((stamp, job)) = cache.jobs.get(id)
        && *stamp == before
    {
        return Ok(Some(job.clone()));
    }
    cache.jobs.remove(id);
    let job = read(root, id)?.map(Arc::new);
    if let Some(job) = &job
        && job_stamp(&path).is_ok_and(|after| after == before)
    {
        cache.jobs.insert(id.to_owned(), (before, job.clone()));
    }
    Ok(job)
}
pub(crate) fn accepted(root: &Path, meetings: &Path, id: &str) -> io::Result<bool> {
    match read(root, id)? {
        Some(job) => matches_input(root, &meetings.join(id), id, &job),
        None => Ok(false),
    }
}

fn matches_input(root: &Path, folder: &Path, id: &str, job: &Job) -> io::Result<bool> {
    if let Some(saved) = core::meeting_parts::read(root, id)?.filter(automatic_aggregate) {
        let capture = retained_capture(folder, &saved, job);
        if !matches!(capture, Ok(None)) {
            return Ok(capture.is_ok());
        }
    }
    Ok(job.input_revision.as_ref() == Some(&core::recording_source::revision::input(folder)?))
}

pub(in crate::core) fn try_job_claim(
    root: &Path,
    id: &str,
) -> io::Result<core::meeting_delete::MeetingClaim> {
    #[cfg(test)]
    if let Some(checkpoint) = BEFORE_TRY_JOB_CLAIM.take() {
        checkpoint();
    }
    core::meeting_delete::MeetingClaim::try_lock(&jobs(root).join(format!("{id}.lock")))
}

#[cfg(all(test, windows))]
type JobClaimCheckpoint = Box<dyn FnMut(&str)>;
#[cfg(all(test, windows))]
thread_local! {
    pub(super) static BEFORE_JOB_CLAIM: std::cell::RefCell<Option<JobClaimCheckpoint>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    pub(in crate::core) static BEFORE_TRY_JOB_CLAIM: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    pub(in crate::core) static BEFORE_BINDING_MARKER_READ: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    pub(in crate::core) static AFTER_JOB_INPUT: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    pub(super) static ON_ADMISSION_LOCK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    pub(super) static AFTER_BOUND_CAPTURE: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}
fn write(root: &Path, id: &str, job: &mut Job, state: JobState, message: &str) -> io::Result<()> {
    if state != JobState::Running {
        job.active_attempt = None;
    }
    let sorting_pending = job.sorting_pending;
    let transient_deferrals = job.transient_deferrals;
    let edit_consent = job.edit_consent.clone();
    if matches!(state, JobState::Done { .. }) {
        job.sorting_pending = false;
        job.transient_deferrals = 0;
        job.edit_consent = None;
    } else if message == EDITS_NEED_CONFIRM || message == NOTES_CHANGED {
        job.edit_consent = None;
    }
    job.state = state;
    job.updated_at = now();
    job.message = message.into();
    job.next_try_at = match job.state {
        JobState::BackendError { next_try_ms, .. } => next_try_ms,
        _ => None,
    };
    store_io::write(&job_path(root, id), job).inspect_err(|_| {
        job.sorting_pending = sorting_pending;
        job.transient_deferrals = transient_deferrals;
        job.edit_consent = edit_consent;
    })?;
    let _ = log(root, id, message);
    Ok(())
}
pub(super) fn log(root: &Path, id: &str, message: &str) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if crate::service::role() != crate::service::DeviceRole::Full || crate::service::active() {
        return crate::operations::record(root, crate::operations::EventKind::NotesChanged);
    }
    let line = format!("{} notes: {id} {message}\n", now());
    crate::listener::append_log(root.join("sidenote.log"), line)
}
fn stage(root: &Path, id: &str, job: &mut Job, stage: JobStage) -> io::Result<()> {
    job.stage = stage;
    store_io::write(&job_path(root, id), job)
}
pub(super) fn manifest(folder: &Path) -> io::Result<serde_json::Value> {
    let bytes = core::meeting_router::inputs::Snapshot::read_file(
        &folder.join("manifest.json"),
        file_reads::JOURNAL_MAX,
    )?;
    serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
        .map_err(io::Error::from)
}
pub const MISSING_TEXT: &str =
    "There is no transcript to summarise yet. Transcribe this meeting again, then generate notes.";
pub const MISSING_AUDIO: &str = "No audio was saved, so notes can't be made.";
pub const INPUT_UNREADABLE: &str = "This meeting's saved words can't be read right now.";

pub fn interruption_error(error: &io::Error) -> Option<&'static str> {
    let message = store_io::message(error)?;
    [MISSING_TEXT, MISSING_AUDIO]
        .into_iter()
        .find(|m| *m == message)
}

pub fn notes_input(
    folder: &Path,
    m: &serde_json::Value,
    requested: bool,
) -> io::Result<Option<Vec<u8>>> {
    match m["status"].as_str() {
        Some("complete") => return Ok(None),
        Some("interrupted") if requested => {}
        _ => return Err(store_io::invalid("Meeting is not complete")),
    }
    let bytes = match core::meeting_router::inputs::Snapshot::read_file(
        &folder.join("transcript.ndjson"),
        file_reads::STORE_MAX,
    ) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    let mut found = false;
    for line in bytes
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(&bytes)
        .split(|b| *b == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        let row = serde_json::from_slice::<serde_json::Value>(line).ok();
        let Some(text) = row.as_ref().and_then(|v| v["text"].as_str()) else {
            found = false;
            break;
        };
        found |= !text.trim().is_empty();
    }
    if found {
        return Ok(Some(bytes));
    }
    let audio = ["system.wav", "microphone.wav"].iter().any(|name| {
        file_reads::checked_metadata(&folder.join(name))
            .is_ok_and(|meta| meta.is_file() && meta.len() > 44)
    });
    Err(store_io::invalid(if audio {
        MISSING_TEXT
    } else {
        MISSING_AUDIO
    }))
}

fn requested_input(
    root: &Path,
    id: &str,
    folder: &Path,
    m: &serde_json::Value,
    mode: Option<Request>,
) -> io::Result<Option<Vec<u8>>> {
    let requested = mode.is_some()
        && (m["status"] != "interrupted"
            || core::meeting_parts::read(root, id)?
                .is_none_or(|meeting| meeting.parts.len() == 1 && !meeting.ended_in_hex()));
    notes_input(folder, m, requested)
}

pub(crate) fn interrupted(folder: &Path) -> bool {
    manifest(folder).is_ok_and(|m| m["status"] == "interrupted")
}

fn complete(folder: &Path) -> bool {
    manifest(folder).is_ok_and(|m| m["status"] == "complete")
}

#[cfg(test)]
pub(super) fn regenerate_in(
    root: &Path,
    meetings: &Path,
    id: &str,
    settings: &NotesSettings,
) -> io::Result<()> {
    enqueue_request(root, meetings, id, Some(Request::TryAgain), settings, true).map(|_| ())
}

pub(crate) fn enqueue_in(
    root: &Path,
    meetings: &Path,
    id: &str,
    mode: Option<Request>,
    settings: &NotesSettings,
) -> io::Result<()> {
    enqueue_request(root, meetings, id, mode, settings, false).map(|_| ())
}

/// Metadata-only twin of the unchanged-job answer in `enqueue_request`.
/// A job already recorded at the folder's current input revision needs no
/// eligibility classification, which rereads the whole transcript. Any
/// failure to prove that here falls through to the full admission path.
fn unchanged_existing(root: &Path, meetings: &Path, id: &str) -> Option<Admission> {
    let source = core::meeting_parts::source(root, meetings, id);
    let folder = source.join(id);
    let revision = core::recording_source::revision::input(&folder).ok()?;
    let job = read(root, id).ok()??;
    let unchanged = job.input_revision.as_ref() == Some(&revision)
        && (!matches!(job.state, JobState::Done { .. })
            || folder.join("english-summary.json").is_file());
    if !unchanged {
        return None;
    }
    match current_binding(root, id, job.input_revision.as_deref()) {
        Ok(_) => Some(Admission::Existing(job.generation)),
        Err(_) => None,
    }
}

pub(crate) fn enqueue_request(
    root: &Path,
    meetings: &Path,
    id: &str,
    mode: Option<Request>,
    settings: &NotesSettings,
    confirmed_regeneration: bool,
) -> io::Result<Admission> {
    enqueue_with_consent(
        root,
        meetings,
        id,
        mode,
        settings,
        confirmed_regeneration,
        None,
    )
}

struct AdmissionOptions {
    confirmed_regeneration: bool,
    short_override: bool,
    edit_consent: Option<String>,
}

pub(crate) fn enqueue_with_consent(
    root: &Path,
    meetings: &Path,
    id: &str,
    mode: Option<Request>,
    settings: &NotesSettings,
    confirmed_regeneration: bool,
    edit_consent: Option<String>,
) -> io::Result<Admission> {
    enqueue_with_override(
        root,
        meetings,
        id,
        mode,
        settings,
        AdmissionOptions {
            confirmed_regeneration,
            short_override: false,
            edit_consent,
        },
    )
}

pub(super) fn pending_edit_consent(
    root: &Path,
    meetings: &Path,
    id: &str,
    mode: Request,
    settings: &NotesSettings,
) -> io::Result<Option<String>> {
    if matches!(mode, Request::SortAgain | Request::RedoTasks)
        || settings.engine() != Engine::App
        || !valid_id(id)
    {
        return Ok(None);
    }
    let source = core::meeting_parts::source(root, meetings, id);
    let folder = source.join(id);
    if !folder.join("english-summary.json").is_file() {
        return Ok(None);
    }
    let previous = read(root, id)?;
    let revision = core::recording_source::revision::input(&folder).ok();
    let multipart = core::meeting_parts::read(root, id)?.is_some();
    let changed = multipart
        && revision.as_ref().is_some_and(|rev| {
            previous
                .as_ref()
                .is_some_and(|job| job.input_revision.as_ref() != Some(rev))
                || (previous.is_none() && core::recording_source::input_changed(root, id, rev))
        });
    let would_replace = summary_is_blank(&folder)
        || multipart
        || changed
        || previous
            .as_ref()
            .is_some_and(|job| job.replace_summary && !matches!(job.state, JobState::Done { .. }));
    if !would_replace {
        return Ok(None);
    }
    core::summary_edits::Store::new(root, &folder, id).edit_revision()
}

pub(crate) fn enqueue_short(
    root: &Path,
    id: &str,
    settings: &NotesSettings,
) -> io::Result<Admission> {
    let admission = enqueue_with_override(
        root,
        &core::meeting_parts::inputs(root),
        id,
        Some(Request::TryAgain),
        settings,
        AdmissionOptions {
            confirmed_regeneration: false,
            short_override: true,
            edit_consent: None,
        },
    )?;
    if matches!(admission, Admission::Existing(_)) {
        core::recording_guard::keep_in(root, id)?;
    }
    Ok(admission)
}

fn enqueue_with_override(
    root: &Path,
    meetings: &Path,
    id: &str,
    mode: Option<Request>,
    settings: &NotesSettings,
    options: AdmissionOptions,
) -> io::Result<Admission> {
    let AdmissionOptions {
        confirmed_regeneration,
        short_override,
        edit_consent,
    } = options;
    let Some(_recycle) = core::meeting_delete::claim_write(root, id)? else {
        return Ok(Admission::Skipped);
    };
    if meetings != core::meeting_parts::inputs(root)
        && core::meeting_parts::held_in(root, meetings, id)?
    {
        return Ok(Admission::Skipped);
    }
    if !valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    if settings.engine() != Engine::App {
        if mode.is_some() {
            return Err(store_io::invalid(
                "Turn on built-in Meeting summary in Settings first",
            ));
        }
        return Ok(Admission::Skipped);
    }
    if mode.is_none()
        && let Some(admission) = unchanged_existing(root, meetings, id)
    {
        return Ok(admission);
    }
    if mode.is_none()
        && core::recording_guard::eligibility(root, meetings, id)?
            != core::recording_guard::Eligibility::Eligible
    {
        return Ok(Admission::Skipped);
    }
    if !short_override
        && matches!(mode, Some(Request::MakeNotes | Request::TryAgain))
        && meetings == core::meeting_parts::inputs(root)
        && core::meeting_parts::read(root, id)?.is_some_and(|m| m.parts.len() > 1)
        && core::recording_guard::eligibility(root, meetings, id)?
            == core::recording_guard::Eligibility::Short
    {
        return Ok(Admission::Skipped);
    }
    let _update_activity = crate::updates::activity(crate::updates::ActivityKind::NotesEnqueue)?;
    let source = core::meeting_parts::source(root, meetings, id);
    let meetings = source.as_path();
    let current = || core::recording_source::revision::input(&meetings.join(id));
    let unchanged = |job: &Job, revision: &String| {
        job.input_revision.as_ref() == Some(revision)
            && (!matches!(job.state, JobState::Done { .. })
                || meetings.join(id).join("english-summary.json").is_file())
    };
    // A running job holds the job lock for its whole run. An existing job that needs no
    // change answers without taking that lock, so enqueue never waits on or fails at it.
    let allows_automatic = || {
        core::meeting_parts::read(root, id).map(|meeting| {
            meeting
                .as_ref()
                .is_none_or(|m| m.parts.len() == 1 || automatic_aggregate(m))
        })
    };
    let keep = |job: &Job, revision: &String, automatic: bool, bound: bool| {
        if mode.is_none() {
            return unchanged(job, revision).then(|| Admission::Existing(job.generation.clone()));
        }
        if !matches!(job.state, JobState::Running | JobState::Queued) {
            return None;
        }
        if !bound && job.input_revision.as_ref() != Some(revision) {
            return Some(Admission::Skipped);
        }
        (job.state == JobState::Running || job.request.is_some() || automatic)
            .then(|| Admission::Existing(job.generation.clone()))
    };
    let revision = current()?;
    let previous = read(root, id)?;
    let check = |job: Option<&Job>| {
        current_binding(root, id, job.and_then(|j| j.input_revision.as_deref()))
            .map(|binding| binding.is_some())
    };
    let optimistic = match check(previous.as_ref()) {
        Ok(bound) => Some(bound),
        Err(error) if binding_mismatch(&error) => None,
        Err(error) => return Err(error),
    };
    if let Some(bound) = optimistic
        && let Some(job) = previous
        && let Some(admission) = keep(&job, &revision, allows_automatic()?, bound)
    {
        return Ok(admission);
    }
    let _lock = core::meeting_delete::MeetingClaim::lock(&jobs(root).join(format!("{id}.lock")))?;
    #[cfg(test)]
    if let Some(checkpoint) = ON_ADMISSION_LOCK.take() {
        checkpoint();
    }
    let revision = current()?;
    let previous = read(root, id)?;
    let bound = check(previous.as_ref())?;
    let automatic = allows_automatic()?;
    if mode.is_none() && !automatic {
        return Ok(Admission::Skipped);
    }
    if let Some(job) = previous.as_ref()
        && let Some(admission) = keep(job, &revision, automatic, bound)
    {
        return Ok(admission);
    }
    if core::retranscribe::swap_pending(&meetings.join(id)) {
        return match mode {
            None => Ok(Admission::Skipped),
            Some(_) => Err(store_io::invalid(core::retranscribe::RESTORE_FIRST)),
        };
    }
    if bound {
        return Err(store_io::invalid(
            "This notes request is already bound to its prepared input",
        ));
    }
    let recovery = mode == Some(Request::UseCodex);
    let mode = if recovery {
        let job = previous
            .as_ref()
            .filter(|job| {
                matches!(job.state, JobState::HelperLimit { .. })
                    && job.helper == Some(Helper::Claude)
            })
            .ok_or_else(|| store_io::invalid("This meeting does not need Codex recovery"))?;
        if settings.effective_helper() != Some(Helper::Codex) || settings.enabled_at_ms.is_none() {
            return Err(store_io::invalid(
                "Choose Codex for summaries before retrying",
            ));
        }
        Some(job.request.unwrap_or(Request::TryAgain))
    } else {
        mode
    };
    let folder = meetings.join(id);
    store_io::reject_reparse(&folder)?;
    let m = manifest(&folder)?;
    requested_input(root, id, &folder, &m, mode)?;
    let sorting = matches!(mode, Some(Request::SortAgain | Request::RedoTasks));
    let changed = (mode.is_none() || core::meeting_parts::read(root, id)?.is_some())
        && (previous
            .as_ref()
            .is_some_and(|job| job.input_revision.as_ref() != Some(&revision))
            || (previous.is_none() && core::recording_source::input_changed(root, id, &revision)));
    let edit_consent = if sorting { None } else { edit_consent };
    let replace_summary = confirmed_regeneration
        || edit_consent.is_some()
        || (mode.is_some() && !sorting && summary_is_blank(&folder))
        || (core::meeting_parts::read(root, id)?.is_some() && mode.is_some())
        || changed
        || previous
            .as_ref()
            .is_some_and(|job| job.replace_summary && !matches!(job.state, JobState::Done { .. }));
    if meeting_job::preserve_summary(&folder, sorting || replace_summary) {
        let preserved = preserved(&folder, settings, revision, previous);
        store_io::write(&job_path(root, id), &preserved)?;
        return Ok(Admission::Existing(preserved.generation));
    }
    if !sorting && replace_summary && folder.join("english-summary.json").is_file() {
        let consent = mode.and(edit_consent.as_deref());
        if let Err(error) =
            core::summary_edits::Store::new(root, &folder, id).check_replace_consent(consent)
        {
            if core::summary_edits::needs_replace_consent(&error) {
                let mut waiting = Job::new(None, settings);
                if !changed {
                    waiting.translation = previous.as_ref().and_then(|job| job.translation.clone());
                }
                waiting.input_revision = Some(revision);
                waiting.replace_summary = true;
                waiting.generation = previous.and_then(|job| job.generation);
                waiting.state = JobState::NeedsClick;
                waiting.message = EDITS_NEED_CONFIRM.into();
                store_io::write(&job_path(root, id), &waiting)?;
                return Ok(Admission::Existing(waiting.generation));
            }
            return Err(error);
        }
    }
    if sorting && !folder.join("english-summary.json").is_file() {
        return Err(store_io::invalid("Make notes before sorting tasks"));
    }
    let mut next = Job::new(mode, settings);
    next.input_revision = Some(revision);
    next.replace_summary = replace_summary;
    next.edit_consent = mode.and(edit_consent);
    if !changed {
        next.translation = previous.as_ref().and_then(|job| job.translation.clone());
    }
    if !changed && core::meeting_router::jobs::notes_enabled(root)? {
        next.transcript_revision = previous
            .as_ref()
            .and_then(|j| j.transcript_revision.clone());
        next.routing_fallbacks = previous
            .as_ref()
            .map(|j| j.routing_fallbacks.clone())
            .unwrap_or_default();
    }
    if !recovery && let Some(prior) = previous.as_ref().filter(|job| job.helper.is_some()) {
        next.helper = prior.helper;
        next.model.clone_from(&prior.model);
    }
    let generation = Generation::new()?;
    next.generation = Some(generation.clone());
    store_io::write(&job_path(root, id), &next)?;
    if short_override && let Err(error) = core::recording_guard::keep_in(root, id) {
        if read(root, id)?.is_some_and(|job| job.generation.as_ref() == Some(&generation)) {
            match previous.as_ref() {
                Some(prior) => store_io::write(&job_path(root, id), prior)?,
                None => fs::remove_file(job_path(root, id))?,
            }
        }
        return Err(error);
    }
    Ok(Admission::Queued(generation))
}

/// A finished job for notes that stay as they are.
fn preserved(
    folder: &Path,
    settings: &NotesSettings,
    revision: String,
    previous: Option<Job>,
) -> Job {
    let mut job = Job::new(None, settings);
    job.input_revision = Some(revision);
    job.generation = previous.and_then(|job| job.generation);
    job.state = JobState::Done {
        fallback: false,
        tasks_failed: !folder.join("tasks.json").is_file(),
    };
    job
}

/// Puts back the job a transcript swap took away, for the transcript now in `folder`. Notes made
/// from a transcript that was `replaced` on purpose count as made from the new one, which ends a
/// retry. The caller holds the job claim for the whole swap.
pub(in crate::core) fn put_back(
    root: &Path,
    folder: &Path,
    id: &str,
    job: Option<&str>,
    replaced: bool,
) -> io::Result<()> {
    let job = job.map(serde_json::from_str::<Job>).transpose()?;
    let revision = core::recording_source::revision::input(folder)?;
    let has_notes = folder.join("english-summary.json").is_file() && !summary_is_blank(folder);
    let job = match job {
        Some(mut job) if !replaced => {
            job.input_revision = Some(revision);
            job
        }
        job if has_notes => preserved(folder, &NotesSettings::default(), revision, job),
        Some(job) => job,
        None => return Ok(()),
    };
    store_io::write(&job_path(root, id), &job)
}

/// A readable summary file with no notes or tasks, such as one that holds only a title.
/// An unreadable file is not blank, so it stays preserved.
fn summary_is_blank(folder: &Path) -> bool {
    text(
        &folder.join("english-summary.json"),
        file_reads::SUMMARY_MAX,
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<core::Summary>(&raw).ok())
    .is_some_and(|summary| !summary.has_sections() && summary.todo.is_empty())
}

fn failure(root: &Path, id: &str, job: &mut Job, error: Failure) -> io::Result<()> {
    let (state, message) = match error {
        Failure::Busy => return Err(io::ErrorKind::WouldBlock.into()),
        Failure::LinuxUnavailable => (
            JobState::HelperUnavailableOnLinux,
            "HELPER_UNAVAILABLE_LINUX",
        ),
        Failure::Consent => (JobState::NoHelper, "notes permission changed"),
        Failure::InputBlocked => (JobState::InputBlocked, "recording guard could not be read"),
        Failure::Missing => (JobState::HelperMissing, "agent missing"),
        Failure::Limit { exit } => (JobState::HelperLimit { exit }, "HELPER_LIMIT"),
        Failure::Auth { exit } => (JobState::HelperAuth { exit }, "HELPER_AUTH"),
        Failure::TimedOut => (JobState::TimedOut, "agent timed out"),
        Failure::BadOutput => (JobState::BadOutput, "invalid agent output"),
        Failure::Backend { exit } => {
            let delay = backend_retry_delay(job.attempts);
            (
                JobState::BackendError {
                    next_try_ms: delay.map(|d| now() + d),
                    exit,
                },
                "agent backend error",
            )
        }
    };
    write(root, id, job, state, message)
}
fn text(path: &Path, cap: u64) -> io::Result<String> {
    match core::meeting_router::inputs::Snapshot::read_file(path, cap) {
        Ok(bytes) => {
            String::from_utf8(bytes).map_err(|_| store_io::invalid("Invalid text encoding"))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}
pub(super) fn teams(root: &Path) -> io::Result<Vec<schema::Team>> {
    let path = root.join("teams.json");
    match store_io::read_bounded(&path, file_reads::JOURNAL_MAX) {
        Ok(bytes) => {
            let v: serde_json::Value = serde_json::from_slice(&bytes)?;
            serde_json::from_value(v.get("teams").cloned().unwrap_or(v)).map_err(io::Error::from)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}
fn projects(root: &Path) -> io::Result<Vec<String>> {
    Ok(core::TaskStore::new(root.to_owned())
        .load_projects()?
        .projects)
}
fn consent(settings: &NotesSettings, manual: bool, end: Option<i64>) -> Option<JobState> {
    if settings.engine() != Engine::App
        || settings.effective_helper().is_none()
        || settings.enabled_at_ms.is_none()
    {
        return Some(JobState::NoHelper);
    }
    if !manual
        && (!settings.auto
            || end
                .zip(settings.enabled_at_ms)
                .is_none_or(|(end, enabled)| end <= enabled))
    {
        return Some(JobState::NeedsClick);
    }
    None
}

fn unavailable_transcript(root: &Path, id: &str, job: &mut Job, reason: &str) -> io::Result<()> {
    write(
        root,
        id,
        job,
        JobState::BackendError {
            next_try_ms: None,
            exit: None,
        },
        reason,
    )
}

fn defer_recovery(root: &Path, id: &str, job: &mut Job) -> io::Result<()> {
    job.state = JobState::Queued;
    job.active_attempt = None;
    job.message = CHECK_RECOVERY.into();
    job.updated_at = now();
    job.next_try_at = Some(job.updated_at.saturating_add(30_000));
    store_io::write(&job_path(root, id), job)
}

fn reprepare_multipart(
    root: &Path,
    hex: &Path,
    id: &str,
    expected: Option<&Generation>,
) -> io::Result<bool> {
    let Some(mut meeting) = core::meeting_parts::read(root, id)? else {
        return Ok(false);
    };
    let same = |job: &Job| {
        job.generation.as_ref() == expected && requested_job(job) && job.message != REPREPARED_INPUT
    };
    let result = meeting.reprepare_for_queued_job(
        root,
        hex,
        || Ok(read(root, id)?.is_some_and(|job| same(&job))),
        |folder| {
            let revision = core::recording_source::revision::input(folder)?;
            let Some(mut job) = read(root, id)? else {
                return Ok(());
            };
            if !same(&job) {
                return Ok(());
            }
            job.state = JobState::Queued;
            job.active_attempt = None;
            job.input_revision = Some(revision);
            job.message = REPREPARED_INPUT.into();
            job.updated_at = now();
            job.next_try_at = None;
            job.transcript_revision = None;
            job.routing_fallbacks.clear();
            job.translation = None;
            store_io::write(&job_path(root, id), &job)
        },
    );
    let Err(error) = result else {
        return result;
    };
    if error.kind() == io::ErrorKind::WouldBlock || core::meeting_delete::busy(&error) {
        return Ok(false);
    }
    let Some(_recycle) = core::meeting_delete::claim_write(root, id)? else {
        return Ok(true);
    };
    let _job_lock = match try_job_claim(root, id) {
        Ok(claim) => claim,
        Err(e) if core::meeting_delete::busy(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    let Some(mut job) = read(root, id)? else {
        return Ok(true);
    };
    if !same(&job) {
        return Ok(false);
    }
    let wait = matches!(
        core::meeting_parts::NotesBlocked::of(&error),
        Some(core::meeting_parts::NotesBlocked::Waiting)
    ) || ((transient_io(&error) || error.kind() == io::ErrorKind::NotFound)
        && job.message != CHECK_RECOVERY);
    if wait {
        defer_recovery(root, id, &mut job)?;
        return Ok(false);
    }
    if let Some(reason) = interruption_error(&error) {
        unavailable_transcript(root, id, &mut job, reason)?;
        return Ok(true);
    }
    if core::meeting_parts::read(root, id)?.is_some_and(|saved| {
        saved.phase != core::meeting_parts::Phase::Ended || saved.pending_start_ms.is_some()
    }) {
        return Ok(false);
    }
    unavailable_transcript(root, id, &mut job, UNAVAILABLE_TRANSCRIPT)?;
    Ok(true)
}

fn process(
    root: &Path,
    hex: &Path,
    id: &str,
    job: &mut Job,
    settings: &NotesSettings,
    run: &mut impl Run,
    input: Input,
) -> io::Result<()> {
    #[cfg(test)]
    if let Some(kind) = PROCESS_ERROR.take() {
        return Err(io::Error::from(kind));
    }
    let captured = match input {
        Input::Original(ref capture) => capture.as_deref(),
        _ => None,
    };
    let resume_sorting = captured.is_some() && job.sorting_pending;
    let extract_redo = job.request == Some(Request::RedoTasks) && !resume_sorting;
    let bound_retry = captured.is_some()
        && !resume_sorting
        && matches!(job.request, Some(Request::TryAgain | Request::RedoTasks));
    let keep_saved_input = resume_sorting || bound_retry;
    if !keep_saved_input
        && !matches!(input, Input::Pinned(_))
        && (matches!(input, Input::Saved(_)) || !core::meeting_router::jobs::notes_enabled(root)?)
    {
        job.transcript_revision = None;
        job.routing_fallbacks.clear();
    }
    let folder = core::meeting_parts::source(root, hex, id).join(id);
    let original = matches!(&input, Input::Original(None)).then(|| ValidatedOriginal {
        folder: &folder,
        bytes: std::cell::RefCell::new(None),
    });
    store_io::reject_reparse(&folder)?;
    // Both engines hold this OS lock until publication finishes; a crash releases it immediately.
    let _claim = match meeting_job::claim(&folder) {
        Ok(claim) => claim,
        Err(e)
            if matches!(e.raw_os_error(), Some(32 | 33))
                || e.kind() == io::ErrorKind::WouldBlock =>
        {
            let _ = log(root, id, "notes deferred engine busy");
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Err(e) => return Err(e),
    };
    if bound_retry && !folder.join("english-summary.json").try_exists()? {
        return write(
            root,
            id,
            job,
            JobState::InputBlocked,
            "saved notes are missing",
        );
    }
    let _ = log(root, id, &format!("notes engine=app meeting={id}"));
    let m = match captured {
        Some(input) => serde_json::from_slice(&input.manifest)?,
        None => manifest(&folder)?,
    };
    let Ok(interrupted) = requested_input(root, id, &folder, &m, job.request) else {
        return write(
            root,
            id,
            job,
            JobState::NeedsClick,
            "meeting is not complete",
        );
    };
    let use_final = interrupted.is_some();
    if let (Some(bytes), Some(original)) = (interrupted, &original) {
        *original.bytes.borrow_mut() = Some(bytes.into());
    }
    let sort_only =
        job.sorting_pending || matches!(job.request, Some(Request::SortAgain | Request::RedoTasks));
    if captured.is_none() {
        job.input_revision = core::recording_source::revision::input(&folder).ok();
    }
    if meeting_job::preserve_summary(&folder, sort_only || job.replace_summary) {
        return write(
            root,
            id,
            job,
            JobState::Done {
                fallback: false,
                tasks_failed: !folder.join("tasks.json").exists(),
            },
            "existing notes preserved",
        );
    }
    let started = m["created_at_ms"]
        .as_i64()
        .or_else(|| id.split('-').next()?.parse().ok());
    let duration = core::interrupted_audio_ms(&m)
        .map(|ms| ms as f64)
        .or_else(|| m["duration_ms"].as_f64())
        .filter(|d| d.is_finite() && *d >= 0.0);
    let end = m["ended_at_ms"].as_i64().or_else(|| {
        started
            .zip(duration)
            .map(|(s, d)| s.saturating_add(d as i64))
    });
    if let Some(state) = consent(
        settings,
        job.request.is_some() || core::recording_guard::is_kept(root, id),
        end,
    ) {
        return write(
            root,
            id,
            job,
            state,
            "notes need setup or an explicit click",
        );
    }
    if !sort_only
        && job.replace_summary
        && folder.join("english-summary.json").is_file()
        && let Err(error) = core::summary_edits::Store::new(root, &folder, id)
            .check_replace_consent(job.edit_consent.as_deref())
    {
        if core::summary_edits::needs_replace_consent(&error) {
            return write(root, id, job, JobState::NeedsClick, EDITS_NEED_CONFIRM);
        }
        return Err(error);
    }
    // Global changes can revoke consent, but never select a different agent for this job.
    let Some(helper) = job.helper.filter(|h| h.offered()) else {
        return failure(root, id, job, Failure::Consent);
    };
    if settings.effective_helper() != Some(helper) {
        return failure(root, id, job, Failure::Consent);
    }
    let mut pinned = settings.clone();
    pinned.helper = Some(helper);
    pinned.model = job.model.clone();
    let settings = &pinned;
    if let Some((input, revision)) = captured.zip(job.input_revision.as_deref())
        && let Err(error) = (prompt::Source::Captured {
            input,
            id,
            revision,
        })
        .check(root)
    {
        return failure(root, id, job, error);
    }
    let archived = if !sort_only && job.replace_summary {
        match super::archive::prepare(&folder) {
            Ok(saved) => Some(saved),
            Err(_) => {
                return write(
                    root,
                    id,
                    job,
                    JobState::BackendError {
                        next_try_ms: None,
                        exit: None,
                    },
                    ARCHIVE_FAILED,
                );
            }
        }
    } else {
        None
    };
    let attempt = attempt::Attempt::start(root, id, job)?;
    let _cancel_guard = attempt.as_ref().map(attempt::Attempt::enter);
    job.active_attempt = attempt.as_ref().map(|attempt| attempt.identity().clone());
    stage(root, id, job, JobStage::Prepare)?;
    let saved_export = || -> io::Result<Option<String>> {
        let saved = text(&folder.join("english-transcript.md"), file_reads::STORE_MAX)?;
        Ok(has_transcript_text(&saved).then_some(saved))
    };
    let mut deferred_transcript: Option<(String, bool)> = None;
    let (routed, saved) = match input {
        _ if resume_sorting => (None, None),
        Input::Original(Some(ref capture)) if bound_retry => {
            // RedoTasks uses its saved export. TryAgain prefers the accepted immutable reading.
            let redo = if extract_redo { saved_export()? } else { None };
            let pin = job.transcript_revision.as_deref();
            if redo.is_some() {
                (None, redo)
            } else if let Some(reading) = pin
                .map(|pin| joined::pinned(root, id, pin))
                .transpose()?
                .flatten()
            {
                (Some(transcript::joined_selection(reading)), None)
            } else if let Some(saved) = if extract_redo { None } else { saved_export()? } {
                (None, Some(saved))
            } else if pin.is_none() {
                (None, Some(transcript::render(capture.transcript()?)))
            } else {
                return write(
                    root,
                    id,
                    job,
                    JobState::InputBlocked,
                    "saved notes transcript and pinned reading unavailable",
                );
            }
        }
        Input::Original(Some(ref capture)) => {
            let frames = external_baselines::frames(&capture.baselines, capture.parts.len())?;
            let retained = joined::Retained {
                requested_ms: m["notes_requested_at_ms"]
                    .as_i64()
                    .unwrap_or(job.updated_at),
                parts: &capture.parts,
                frames: &frames,
                transcript: capture.transcript()?,
                left_out: &capture.left_out,
            };
            let reading = if job.replace_summary {
                joined::chosen_deferred(
                    root,
                    hex,
                    id,
                    &folder,
                    job.transcript_revision.as_deref(),
                    (end.unwrap_or(job.updated_at), now()),
                    Some(&retained),
                )?
            } else {
                joined::chosen_with(
                    root,
                    hex,
                    id,
                    &folder,
                    job.transcript_revision.as_deref(),
                    (end.unwrap_or(job.updated_at), now()),
                    Some(&retained),
                )?
            };
            if job.replace_summary {
                deferred_transcript = reading.as_ref().map(|r| (r.1.clone(), false));
            }
            (reading.map(transcript::joined_selection), None)
        }
        Input::Original(None) if use_final => (None, None),
        Input::Original(None) => {
            let original = original.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
            (
                transcript::chosen_sized_with(
                    root,
                    id,
                    &folder,
                    || original.bytes(),
                    job.transcript_revision.as_deref(),
                    (
                        end.unwrap_or(job.updated_at),
                        duration
                            .or_else(|| end.zip(started).map(|(e, s)| e.saturating_sub(s) as f64)),
                    ),
                    &now,
                )?,
                None,
            )
        }
        Input::Saved(saved) => (None, Some(saved)),
        Input::Pinned(selection) => {
            if selection.transcript.is_none() {
                if job.replace_summary {
                    deferred_transcript = Some((selection.rendered.clone(), false));
                } else {
                    let export = folder.join("english-transcript.md");
                    store_io::atomic_write(&export, selection.rendered.as_bytes())?;
                }
            }
            (Some(*selection), None)
        }
    };
    if !keep_saved_input && let Some(selection) = &routed {
        job.transcript_revision = Some(selection.revision.clone());
        job.routing_fallbacks = selection.reasons.clone();
    }
    if !sort_only && !keep_saved_input {
        let previous = job.translation.as_ref().filter(|state| {
            state.snapshot.as_ref().is_some_and(|snapshot| {
                routed
                    .as_ref()
                    .is_some_and(|selection| selection.revision == snapshot.revision)
            })
        });
        job.translation = Some(translation::prepare(
            root,
            routed.as_ref(),
            previous,
            end.unwrap_or(job.updated_at),
        )?);
    }
    store_io::write(&job_path(root, id), job)?;
    let mut english = None;
    if !sort_only
        && !keep_saved_input
        && let Some(state) = job.translation.as_mut()
    {
        let before_translation = state.clone();
        english = translation::invoke(routed.as_ref(), state, run);
        if is_cancelled(root, attempt.as_ref()) {
            job.translation = Some(before_translation);
            let _ = attempt_cancelled(root, id, job, attempt.as_ref())?;
            return Ok(());
        }
        store_io::write(&job_path(root, id), job)?;
    }
    // Status only: how the passes went for the transcript this summary is written from.
    let passes = routed.as_ref().map_or(
        (!bound_retry).then_some(Language::EnglishOnly),
        |selection| selection.language,
    );
    let passes_revision = routed.as_ref().map(|selection| selection.revision.clone());
    let mut source_revision = None;
    let read_original = || match original.as_ref() {
        Some(original) => original.bytes(),
        None => transcript::captured(&folder).map(Into::into),
    };
    let mut baseline = || match captured {
        Some(input) => Ok(transcript::render(input.transcript()?)),
        None if folder.parent() == Some(hex) => {
            let (bytes, revision) = super::source::capture_with(root, &folder, id, read_original)?;
            source_revision = revision;
            Ok(transcript::render(&String::from_utf8_lossy(&bytes)))
        }
        None => Ok(transcript::render(&String::from_utf8_lossy(
            &read_original()?,
        ))),
    };
    let raw = if resume_sorting {
        String::new()
    } else if let Some(selection) = routed.as_ref() {
        // Translation is all or nothing: a failure leaves the original text in place.
        english.map_or_else(|| selection.render(), |e| selection.render_english(&e))
    } else if let Some(saved) = saved {
        saved
    } else if job.request == Some(Request::RedoTasks) {
        let existing = text(&folder.join("english-transcript.md"), file_reads::STORE_MAX)?;
        if has_transcript_text(&existing) {
            existing
        } else {
            baseline()?
        }
    } else if job.replace_summary {
        let raw = baseline()?;
        deferred_transcript = Some((raw.clone(), true));
        raw
    } else {
        let (raw, stamp) = transcript::write_with(&folder, captured.is_some(), baseline)?;
        if let (Some(stamp), Some(revision)) = (stamp, source_revision.as_deref()) {
            freshness::record(root, &folder, id, raw.as_bytes(), revision, stamp);
        } else {
            source_revision = None;
        }
        raw
    };
    let mut transcript = super::resolve_for_prompt(root, hex, id, &folder, routed.as_ref(), raw);
    if !resume_sorting && !has_transcript_text(&transcript) {
        return write(root, id, job, JobState::Empty, "empty transcript");
    }
    let minutes = duration
        .map(|d| (d / 60_000.0).ceil() as u64)
        .unwrap_or_else(|| {
            core::parse_transcript(&transcript)
                .iter()
                .filter_map(|l| l.seconds)
                .max()
                .unwrap_or(0)
                / 60
        });
    if transcript.chars().count() > prompt::TRANSCRIPT_CAP {
        if job.request == Some(Request::FirstPart) {
            transcript = transcript
                .lines()
                .filter(|line| {
                    core::parse_transcript(line)
                        .first()
                        .and_then(|l| l.seconds)
                        .is_some_and(|s| s < 4 * 60 * 60)
                })
                .collect::<Vec<_>>()
                .join("\n")
                .chars()
                .take(prompt::TRANSCRIPT_CAP)
                .collect();
        } else {
            return write(
                root,
                id,
                job,
                JobState::TooLong { minutes },
                "transcript exceeds size limit",
            );
        }
    }
    let (typed, glossary) = if resume_sorting {
        (String::new(), Vec::new())
    } else {
        (
            text(&folder.join("notes.md"), file_reads::JOURNAL_MAX)?,
            run.glossary(),
        )
    };
    if !prompt::bounded_inputs(&typed, &glossary) {
        return write(
            root,
            id,
            job,
            JobState::ContextTooLong {
                typed_notes: typed.chars().count() > prompt::TYPED_CAP,
                glossary: glossary.iter().map(|s| s.chars().count()).sum::<usize>()
                    > prompt::GLOSSARY_CAP,
            },
            "meeting context exceeds size limit",
        );
    }
    let helper = settings
        .effective_helper()
        .ok_or_else(|| store_io::invalid("No agent selected"))?;
    if !run.installed(helper) {
        return failure(root, id, job, Failure::Missing);
    }
    let model = if settings.model.trim().is_empty() {
        helper.default_model()
    } else {
        &settings.model
    };
    job.model = model.into();
    job.attempts = job.attempts.saturating_add(1);
    write(root, id, job, JobState::Running, "running")?;
    let teams = teams(root)?;
    let projects = projects(root)?;
    let date = started
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.with_timezone(&chrono::Local).date_naive())
        .ok_or_else(|| store_io::invalid("Missing meeting date"))?;
    let capture_revision = captured.map(Capture::revision);
    let prompt_source = captured.zip(capture_revision.as_deref()).map_or(
        prompt::Source::File(&folder, id),
        |(input, revision)| prompt::Source::Captured {
            input,
            id,
            revision,
        },
    );
    if extract_redo {
        // The automatic Tasks switch does not apply to an explicit redo.
        return redo_tasks(
            job,
            run,
            attempt.as_ref(),
            Redo {
                root,
                folder: &folder,
                id,
                prompt_source,
                settings,
                transcript: &transcript,
                typed: &typed,
                date,
                teams: &teams,
                projects: &projects,
            },
        );
    }
    let edits = core::summary_edits::Store::new(root, &folder, id);
    let (summary, fallback) = if sort_only {
        let mut summary = edits.generated()?;
        let replacement = job.sorting_pending && job.replace_summary;
        if !replacement && job.request != Some(Request::RedoTasks) {
            edits.overlay(&mut summary)?;
        }
        (
            existing_summary(summary)?,
            (resume_sorting || replacement) && job.instructions == "default-fallback",
        )
    } else {
        let _title = if folder.join("quick-title.json").exists() {
            None
        } else {
            if captured.is_some()
                && let Err(error) = prompt_source.check(root)
            {
                return failure(root, id, job, error);
            }
            stage(root, id, job, JobStage::Title)?;
            let title_model = if helper == Helper::Claude {
                "claude-haiku-5-5"
            } else {
                model
            };
            let path = folder.join("quick-title.json");
            let (root, id) = (root.to_owned(), id.to_owned());
            let quick = prompt::quick(&root, &transcript);
            Some(run.title(helper, title_model, quick, move |reply| {
                match reply.ok().and_then(|s| prompt::clean_quick(&s)) {
                    Some(title) => {
                        let title = serde_json::json!({"title":title}).to_string();
                        let _ = store_io::publish(&path, title.as_bytes());
                    }
                    None => {
                        let _ = log(&root, &id, "quick title failed");
                    }
                }
            }))
        };
        let title = core::read_quick_title(&folder)
            .or_else(|| m["title"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "not provided".into());
        let mut material = prompt::material(
            prompt::Details {
                title: &title,
                started_ms: started.unwrap_or(0),
                minutes,
                your_name: &settings.your_name,
            },
            &typed,
            &transcript,
            &teams,
            &glossary,
        );
        let mut saved_stamp = None;
        if job.replace_summary {
            match edits.generated() {
                Ok(previous) => {
                    prompt::append_corrections(&mut material, &edits.corrections(&previous)?)?;
                    if bound_retry && passes.is_none() {
                        saved_stamp = previous.get("made_by").cloned();
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let partial = job
            .active_attempt
            .clone()
            .map(|attempt| partial::Partial::new(root, id, attempt));
        let call = prompt::Call {
            source: Some(prompt_source),
            base_override: crate::core::UiPrefs::load(root)
                .meeting_summary_templates
                .get(id)
                .filter(|choice| choice.as_str() == "standard")
                .map(|_| {
                    (
                        crate::core::agent_instructions::default_base(Agent::Notes).into(),
                        false,
                    )
                }),
            root,
            helper,
            model,
            timeout: helper::NOTES_TIMEOUT,
            partial: partial.as_ref(),
        };
        stage(root, id, job, JobStage::Notes)?;
        let answer = match call.ladder(run, Agent::Notes, &material, |raw| {
            schema::parse(raw, id, date, &transcript, &teams)
        }) {
            Ok(answer) => answer,
            Err(error) => {
                if attempt_cancelled(root, id, job, attempt.as_ref())? {
                    return Ok(());
                }
                return failure(root, id, job, error);
            }
        };
        job.instructions = if answer.fallback {
            "default-fallback"
        } else if answer.custom {
            "custom"
        } else {
            "default"
        }
        .into();
        let mut summary = answer.value;
        let mut made_by = prompt::provenance(helper, model, answer.custom, answer.fallback);
        if let Some(passes) = passes {
            language::stamp(&mut made_by, passes, passes_revision.as_deref());
        } else if let Some(stamp) = saved_stamp {
            language::inherit_stamp(&mut made_by, &stamp);
        }
        summary.made_by = Some(made_by);
        let bytes = serde_json::to_vec_pretty(&summary)?;
        // Publication also preserves a summary written before this engine acquired the lock.
        let settle = core::settle::Store::new(
            root.to_owned(),
            folder
                .parent()
                .ok_or_else(|| store_io::invalid("Missing meetings folder"))?
                .to_owned(),
        );
        if attempt_cancelled(root, id, job, attempt.as_ref())? {
            return Ok(());
        }
        stage(root, id, job, JobStage::Publish)?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        let publish = if job.replace_summary {
            settle.publish_replaced_summary(
                id,
                &value,
                job.edit_consent.as_deref(),
                archived.as_ref(),
            )
        } else {
            settle.publish_summary_stamped(id, &value, true)
        };
        match publish {
            Ok(publication) => {
                if let Some((text, record_freshness)) = deferred_transcript {
                    let path = folder.join("english-transcript.md");
                    if let Some(stamp) =
                        store_io::publish_artifact(&path, text.as_bytes(), true, record_freshness)?
                        && record_freshness
                        && let Some(revision) = source_revision.as_deref()
                    {
                        freshness::record(root, &folder, id, text.as_bytes(), revision, stamp);
                    }
                }
                if let (Some(publication), Some(revision)) =
                    (publication, source_revision.as_deref())
                {
                    freshness::record_summary(root, id, revision, publication);
                }
                job.sorting_pending = job.replace_summary || captured.is_some();
                if captured.is_some() {
                    stage(root, id, job, JobStage::Tasks)?;
                }
            }
            Err(e) if core::summary_edits::needs_replace_consent(&e) => {
                return write(root, id, job, JobState::NeedsClick, EDITS_NEED_CONFIRM);
            }
            Err(e) if super::archive::is_changed(&e) => {
                return write(root, id, job, JobState::NeedsClick, NOTES_CHANGED);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return write(
                    root,
                    id,
                    job,
                    JobState::Done {
                        fallback: false,
                        tasks_failed: true,
                    },
                    "existing notes preserved",
                );
            }
            Err(e) => return Err(e),
        }
        #[cfg(test)]
        core::meetings::paused_delete_tests::at(
            core::meetings::paused_delete_tests::Point::NotesPublished,
        );
        #[cfg(test)]
        if let Some(kind) = AFTER_PUBLISH_ERROR.take() {
            return Err(io::Error::from(kind));
        }
        (summary, answer.fallback)
    };
    let tasks_enabled = match core::Config::load_in(root) {
        Ok(config) => config.engine_settings.steps.tasks,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(e),
        Err(_) => {
            return write(
                root,
                id,
                job,
                JobState::Done {
                    fallback,
                    tasks_failed: true,
                },
                "task settings could not be read",
            );
        }
    };
    if !tasks_enabled && job.request != Some(Request::RedoTasks) {
        return write(
            root,
            id,
            job,
            JobState::Done {
                fallback,
                tasks_failed: false,
            },
            "done",
        );
    }
    // Preserve the exact summary on a sorting retry; only tasks.json is replaced.
    let material = prompt::task_material(&summary, &projects)?;
    let call = prompt::Call {
        base_override: None,
        source: Some(prompt_source),
        root,
        helper,
        model,
        timeout: helper::TASKS_TIMEOUT,
        partial: None,
    };
    stage(root, id, job, JobStage::Tasks)?;
    let answer = call.ladder(run, Agent::Tasks, &material, |raw| {
        schema::sorting(raw, &summary, &projects, &settings.your_name)
    });
    if is_cancelled(root, attempt.as_ref()) {
        return finish_sorting_stopped(root, id, job, fallback);
    }
    let tasks_failed = match answer {
        Err(Failure::Busy) => return Err(io::ErrorKind::WouldBlock.into()),
        Err(Failure::InputBlocked) => return failure(root, id, job, Failure::InputBlocked),
        Ok(answer) => {
            if answer.fallback {
                let _ = log(root, id, "tasks used default fallback");
            }
            if archived
                .as_ref()
                .is_some_and(|saved| saved.verify_file(&folder, "tasks.json").is_err())
            {
                let _ = log(root, id, NOTES_CHANGED);
                true
            } else {
                core::settle::Store::new(root.to_owned(), folder.parent().unwrap().to_owned())
                    .publish_projects(id, &summary.title, &serde_json::to_value(&answer.value)?)
                    .is_err()
            }
        }
        Err(_) => {
            let _ = log(root, id, "task sorting failed");
            true
        }
    };
    write(
        root,
        id,
        job,
        JobState::Done {
            fallback,
            tasks_failed,
        },
        if tasks_failed {
            "done; task sorting failed"
        } else {
            "done"
        },
    )
}

/// All I/O is rooted explicitly, so tests never need the real app directories.
#[cfg(test)]
pub(super) fn drain(
    root: &Path,
    meetings: &Path,
    run: &mut impl Run,
    load: impl Fn() -> io::Result<NotesSettings>,
) -> io::Result<()> {
    let _worker = match store_io::lock(&jobs(root).join("worker.lock")) {
        Ok(lock) => lock,
        Err(e)
            if (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
                || (cfg!(unix) && e.kind() == io::ErrorKind::WouldBlock) =>
        {
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    drain_locked(root, meetings, run, load)
}

#[cfg(test)]
pub(crate) fn drain_fake_summary(
    root: &Path,
    meetings: &Path,
    settings: &NotesSettings,
) -> io::Result<()> {
    struct Fake;
    impl Run for Fake {
        fn installed(&self, _: Helper) -> bool {
            true
        }

        fn run(
            &mut self,
            _: Helper,
            _: &str,
            _: String,
            timeout: std::time::Duration,
        ) -> Result<String, Failure> {
            let reply = match timeout {
                helper::TITLE_TIMEOUT => "Synthetic title",
                helper::NOTES_TIMEOUT => {
                    r#"{"title":"Synthetic summary","context":[],"topics":[],"todo":[],"to_settle":[]}"#
                }
                helper::TASKS_TIMEOUT => r#"{"meeting_project":null,"tasks":[],"todo":[]}"#,
                _ => panic!("unexpected helper stage"),
            };
            Ok(reply.into())
        }
    }
    drain(root, meetings, &mut Fake, || Ok(settings.clone()))
}

pub(super) fn drain_locked(
    root: &Path,
    meetings: &Path,
    run: &mut impl Run,
    load: impl Fn() -> io::Result<NotesSettings>,
) -> io::Result<()> {
    let _ = partial::sweep(root);
    let mut deferred = HashSet::new();
    loop {
        if crate::service::stopping() {
            return Ok(());
        }
        let Some(settings) = store_io::defer_busy(load())? else {
            return Ok(());
        };
        if settings.engine() != Engine::App {
            return Ok(());
        }
        let mut ready = Vec::new();
        let mut missing = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut retries_dirty = false;
        let suppressed = core::meeting_delete::suppressed_ids(root)?;
        store_io::reject_reparse(&jobs(root))?;
        let mut retries = match read_transient_retries(root) {
            Ok(map) => Some(map),
            Err(error) => {
                let _ = log(
                    root,
                    "transient-retry",
                    &format!("metadata read failed: {error}"),
                );
                None
            }
        };
        let current_time = now();
        for entry in fs::read_dir(jobs(root))? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_none_or(|s| s != "json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            seen_ids.insert(id.to_owned());
            if suppressed.contains(id) || deferred.contains(id) {
                continue;
            }
            match scheduled_job(root, id) {
                Ok(Some(job)) => {
                    if let Some(map) = retries.as_mut()
                        && map.remove(id).is_some()
                    {
                        retries_dirty = true;
                    }
                    if job.ready(current_time, root) {
                        match job_input(root, meetings, id, &job, false) {
                            Ok(Some(_)) => ready.push(id.to_owned()),
                            Ok(None) => {
                                if job.state == JobState::InputBlocked {
                                    deferred.insert(id.to_owned());
                                }
                            }
                            Err(_) if core::recording_guard::receipt_damaged(root, id) => {
                                deferred.insert(id.to_owned());
                            }
                            Err(error) => return Err(error),
                        }
                    } else if job.state == JobState::HelperMissing
                        && !binding_refused(root, id, job.input_revision.as_deref())
                    {
                        missing.push(id.to_owned());
                    }
                }
                Ok(None) => {
                    if let Some(map) = retries.as_mut()
                        && map.remove(id).is_some()
                    {
                        retries_dirty = true;
                    }
                }
                Err(error) if transient_io(&error) => {
                    if defer_transient_read(
                        root,
                        id,
                        &path,
                        current_time,
                        &mut retries,
                        &mut retries_dirty,
                    )? {
                        deferred.insert(id.to_owned());
                    }
                }
                Err(_) => {
                    if quarantine_unreadable_job(root, id, &path)?
                        && let Some(map) = retries.as_mut()
                        && map.remove(id).is_some()
                    {
                        retries_dirty = true;
                    }
                }
            }
        }
        if let Some(map) = retries.as_mut() {
            let before = map.len();
            map.retain(|id, _| valid_id(id) && !suppressed.contains(id) && seen_ids.contains(id));
            if map.len() != before {
                retries_dirty = true;
            }
            if retries_dirty {
                write_transient_retries_locked(root, map)?;
            }
        }
        if !missing.is_empty()
            && !ready.is_empty()
            && settings
                .effective_helper()
                .is_some_and(|h| run.installed(h))
        {
            for id in missing {
                let Some(_recycle) = core::meeting_delete::claim_write(root, &id)? else {
                    continue;
                };
                let _job_lock = match try_job_claim(root, &id) {
                    Ok(claim) => claim,
                    Err(error) if core::meeting_delete::busy(&error) => {
                        deferred.insert(id);
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let Some(mut job) = read(root, &id)? else {
                    continue;
                };
                if job.state != JobState::HelperMissing
                    || current_binding(root, &id, job.input_revision.as_deref()).is_err()
                {
                    continue;
                }
                write(
                    root,
                    &id,
                    &mut job,
                    JobState::Queued,
                    "rechecking agent for new meeting",
                )?;
                ready.push(id);
            }
        }
        ready.sort_by_key(|id| {
            (
                id.split('-')
                    .next()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0),
                id.clone(),
            )
        });
        let Some(id) = ready.into_iter().next() else {
            return Ok(());
        };
        #[cfg(all(test, windows))]
        BEFORE_JOB_CLAIM.with_borrow_mut(|checkpoint| {
            if let Some(checkpoint) = checkpoint {
                checkpoint(&id);
            }
        });
        let _recycle = match core::meeting_delete::claim_write(root, &id) {
            Ok(Some(claim)) => claim,
            Ok(None) => continue,
            Err(error) if core::meeting_delete::busy(&error) => {
                deferred.insert(id);
                continue;
            }
            Err(error) => return Err(error),
        };
        let _job_lock =
            core::meeting_delete::MeetingClaim::lock(&jobs(root).join(format!("{id}.lock")))?;
        let Some(mut job) = read(root, &id)? else {
            continue;
        };
        if !job.ready(now(), root) {
            continue;
        }
        // Keep the input read under the claims so processing cannot fall back to the capture.
        let mut input = match job_input(root, meetings, &id, &job, true) {
            Ok(Some(ClaimInput::Ready(input))) => input,
            Ok(Some(ClaimInput::Reprepare)) => {
                let generation = job.generation.clone();
                drop(_job_lock);
                drop(_recycle);
                if !reprepare_multipart(root, meetings, &id, generation.as_ref())? {
                    deferred.insert(id);
                }
                continue;
            }
            Ok(Some(ClaimInput::Wait)) => {
                defer_recovery(root, &id, &mut job)?;
                deferred.insert(id);
                continue;
            }
            Ok(Some(ClaimInput::Unavailable(reason))) => {
                unavailable_transcript(root, &id, &mut job, reason)?;
                continue;
            }
            Ok(None) => {
                deferred.insert(id);
                continue;
            }
            Err(_) if core::recording_guard::receipt_damaged(root, &id) => {
                deferred.insert(id);
                continue;
            }
            Err(error) => return Err(error),
        };
        #[cfg(test)]
        if let Some(checkpoint) = AFTER_JOB_INPUT.take() {
            checkpoint();
        }
        #[cfg(test)]
        if matches!(input, Input::Original(Some(_)))
            && let Some(checkpoint) = AFTER_BOUND_CAPTURE.take()
        {
            checkpoint();
        }
        #[cfg(all(test, windows))]
        if let Some(hook) = BEFORE_PIN_CHECK.take() {
            assert!(matches!(input, Input::Pinned(_)));
            hook(root);
        }
        if matches!(input, Input::Pinned(_)) && !core::meeting_router::jobs::notes_enabled(root)? {
            let source = core::meeting_parts::source(root, meetings, &id);
            let Some(saved) = saved_redo(&source.join(&id), &job) else {
                deferred.insert(id);
                continue;
            };
            input = saved;
        }
        job.active_attempt = None;
        let mut before = job.clone();
        let result = process(root, meetings, &id, &mut job, &settings, run, input);
        if matches!(&result, Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
            let routing_pending = result
                .as_ref()
                .is_err_and(|e| store_io::message(e) == Some("routing_pending"));
            if routing_pending {
                let time = now();
                before.state = JobState::Queued;
                before.next_try_at = Some(
                    before
                        .next_try_at
                        .filter(|&due| due > time)
                        .unwrap_or(time.saturating_add(1000)),
                );
                before.message = WAITING_FOR_TRANSCRIPT.into();
                store_io::write(&job_path(root, &id), &before)?;
                deferred.insert(id);
                continue;
            }
            before.transcript_revision = job.transcript_revision;
            before.routing_fallbacks = job.routing_fallbacks;
            before.translation = job.translation;
            before.sorting_pending |= job.sorting_pending
                || (!before.replace_summary
                    && before.request != Some(Request::RedoTasks)
                    && meetings.join(&id).join("english-summary.json").is_file());
            if job.sorting_pending {
                before.instructions = job.instructions;
            }
            store_io::write(&job_path(root, &id), &before)?;
            return Ok(());
        }
        if let Err(error) = result {
            if transient_io(&error) {
                let deferrals = job.transient_deferrals.saturating_add(1);
                if let Some(delay) = backend_retry_delay(deferrals) {
                    let time = now();
                    job.transient_deferrals = deferrals;
                    job.active_attempt = None;
                    job.sorting_pending |= !job.replace_summary
                        && job.request != Some(Request::RedoTasks)
                        && meetings.join(&id).join("english-summary.json").is_file();
                    job.state = JobState::Queued;
                    job.updated_at = time;
                    job.message = TRANSIENT_DEFER_MESSAGE.into();
                    job.next_try_at = Some(time.saturating_add(delay));
                    store_io::write(&job_path(root, &id), &job)?;
                    let _ = log(root, &id, TRANSIENT_DEFER_MESSAGE);
                    deferred.insert(id);
                    continue;
                }
            }
            // Filesystem and parse errors are intentionally reduced to a fixed message.
            write(
                root,
                &id,
                &mut job,
                JobState::BackendError {
                    next_try_ms: None,
                    exit: None,
                },
                "local notes data could not be read or written",
            )?;
        }
        if job.state == JobState::InputBlocked {
            deferred.insert(id);
        }
    }
}

pub fn enqueue(id: &str) -> io::Result<()> {
    let Some(settings) = store_io::defer_busy(super::settings())? else {
        return Ok(());
    };
    enqueue_in(
        &core::state_dir(),
        &core::meeting_parts::source(&core::state_dir(), &core::meetings_dir(), id),
        id,
        None,
        &settings,
    )
}
pub fn catch_up(mut activity: Option<&mut crate::updates::ActivityGuard>) -> io::Result<()> {
    let _stage = core::idle_pass::Span::begin("notes_catch_up");
    if let Some(activity) = activity.as_mut() {
        activity.notes_catch_up();
    }
    let stage = |stage: &str| {
        if let Some(activity) = activity.as_ref() {
            activity.stage(stage);
        }
    };
    stage("settings read");
    let Some(settings) = store_io::defer_busy(super::settings()).at(Stage::NotesSettingsRead)?
    else {
        return Ok(());
    };
    if settings.engine() != Engine::App {
        return Ok(());
    }
    stage("meeting scan");
    #[cfg(windows)]
    let delivered =
        core::recording_source::delivered(&core::state_dir().join("local/recording-source.json"))
            .unwrap_or_default();
    #[cfg(windows)]
    store_io::reject_reparse(&core::meetings_dir())?;
    #[cfg(windows)]
    let root_meta = fs::metadata(core::meetings_dir())?;
    let mut failure = None;
    let mut staged_enqueue = false;
    for entry in fs::read_dir(core::meetings_dir()).at(Stage::CatchUpMeetings)? {
        let entry = entry.at(Stage::CatchUpMeetings)?;
        let id = entry.file_name().to_string_lossy().into_owned();
        #[cfg(windows)]
        let directory_meta = entry.metadata().ok();
        #[cfg(windows)]
        if valid_id(&id)
            && directory_meta.as_ref().is_some_and(|meta| {
                core::recording_source::revision::input_with_metadata(
                    &entry.path(),
                    &root_meta,
                    meta,
                )
                .is_ok_and(|revision| delivered.get(&id) == Some(&revision))
            })
            && ((directory_meta
                .as_ref()
                .is_some_and(|meta| meta.is_dir() && !crate::platform::linked(meta))
                && meeting_job::preserve_summary(&entry.path(), false))
                || core::recording_guard::receipt(&core::state_dir(), &id)
                    == core::recording_guard::Eligibility::Short)
        {
            continue;
        }
        if valid_id(&id) {
            if !staged_enqueue {
                stage("enqueue");
                staged_enqueue = true;
            }
            let queued = enqueue_in(
                &core::state_dir(),
                &core::meetings_dir(),
                &id,
                None,
                &settings,
            )
            .at(Stage::CatchUpEnqueue);
            if let Err(error) = queued {
                failure.get_or_insert(error);
            }
        }
    }
    start_worker_with(stage)?;
    failure.map_or(Ok(()), Err)
}
/// Runs notes catch-up only for the specified dirty meeting IDs without scanning the corpus.
pub(crate) fn catch_up_ids(
    ids: &std::collections::BTreeSet<String>,
    mut activity: Option<&mut crate::updates::ActivityGuard>,
) -> io::Result<()> {
    let _stage = core::idle_pass::Span::begin("notes_catch_up");
    if let Some(activity) = activity.as_mut() {
        activity.notes_catch_up();
    }
    let stage = |stage: &str| {
        if let Some(activity) = activity.as_ref() {
            activity.stage(stage);
        }
    };
    if ids.is_empty() {
        return Ok(());
    }
    stage("settings read");
    let Some(settings) = store_io::defer_busy(super::settings()).at(Stage::NotesSettingsRead)?
    else {
        return Ok(());
    };
    if settings.engine() != Engine::App {
        return Ok(());
    }
    stage("meeting scan");
    let root = core::state_dir();
    let meetings = core::meetings_dir();
    #[cfg(windows)]
    let delivered = core::recording_source::delivered(&root.join("local/recording-source.json"))
        .unwrap_or_default();
    #[cfg(windows)]
    let root_meta = if meetings.exists() {
        store_io::reject_reparse(&meetings)?;
        Some(fs::metadata(&meetings)?)
    } else {
        None
    };
    let mut failure = None;
    let mut staged_enqueue = false;
    for id in ids {
        if !valid_id(id) {
            continue;
        }
        let source = core::meeting_parts::source(&root, &meetings, id);
        let folder = source.join(id);
        let Ok(directory_meta) = fs::symlink_metadata(&folder) else {
            continue;
        };
        #[cfg(windows)]
        if source == meetings
            && root_meta.as_ref().is_some_and(|meta| {
                core::recording_source::revision::input_with_metadata(
                    &folder,
                    meta,
                    &directory_meta,
                )
                .is_ok_and(|revision| delivered.get(id) == Some(&revision))
            })
            && ((directory_meta.is_dir()
                && !crate::platform::linked(&directory_meta)
                && meeting_job::preserve_summary(&folder, false))
                || core::recording_guard::receipt(&root, id)
                    == core::recording_guard::Eligibility::Short)
        {
            continue;
        }
        #[cfg(not(windows))]
        let _ = directory_meta;
        if !staged_enqueue {
            stage("enqueue");
            staged_enqueue = true;
        }
        let queued = enqueue_in(&root, &source, id, None, &settings).at(Stage::CatchUpEnqueue);
        if let Err(error) = queued {
            failure.get_or_insert(error);
        }
    }
    start_worker_with(stage)?;
    failure.map_or(Ok(()), Err)
}
/// Earliest retry timestamp in epoch milliseconds among pending notes jobs. A
/// retry that is already due counts as due at `time`, so it is never lost.
pub(crate) fn next_retry_at(root: &Path, time: i64) -> Option<i64> {
    if store_io::reject_reparse(&jobs(root)).is_err() {
        return None;
    }
    let suppressed = core::meeting_delete::suppressed_ids(root).ok()?;
    let entries = fs::read_dir(jobs(root)).ok()?;
    let mut read_retries: Option<Option<BTreeMap<String, TransientReadRetry>>> = None;
    let mut earliest: Option<i64> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !valid_id(id) || suppressed.contains(id) {
            continue;
        }
        let due = match scheduled_job(root, id) {
            Ok(Some(job)) => match job.state {
                JobState::BackendError {
                    next_try_ms: Some(at),
                    ..
                } => Some(at.max(time)),
                JobState::Queued | JobState::Running | JobState::InputBlocked
                    if matches!(
                        job.message.as_str(),
                        WAITING_FOR_TRANSCRIPT | CHECK_RECOVERY
                    ) =>
                {
                    job.next_try_at.map(|at| at.max(time))
                }
                JobState::Queued if job.transient_deferrals > 0 => {
                    job.next_try_at.map(|at| at.max(time))
                }
                _ => None,
            },
            Err(error) if transient_io(&error) => read_retries
                .get_or_insert_with(|| read_transient_retries(root).ok())
                .as_ref()
                .and_then(|map| map.get(id))
                .map(|entry| entry.next_at.max(time)),
            _ => None,
        };
        if let Some(at) = due {
            earliest = Some(earliest.map_or(at, |prev| prev.min(at)));
        }
    }
    earliest
}
pub fn start_worker() -> io::Result<()> {
    start_worker_with(|_| {})
}

fn start_worker_with(stage: impl Fn(&str)) -> io::Result<()> {
    let _stage = core::idle_pass::Span::begin("notes_queue");
    stage("settings read");
    let Some(settings) = store_io::defer_busy(super::settings()).at(Stage::NotesSettingsRead)?
    else {
        return Ok(());
    };
    if settings.engine() != Engine::App {
        return Ok(());
    }
    let root = core::state_dir();
    let meetings = core::meetings_dir();
    stage("readiness scan");
    start_worker_in(&root, &meetings, now(), || {
        stage("worker launch");
        launch_worker()
    })
}

pub(in crate::core) fn start_worker_in(
    root: &Path,
    meetings: &Path,
    time: i64,
    launch: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    store_io::reject_reparse(&jobs(root))?;
    let suppressed = core::meeting_delete::suppressed_ids(root)?;
    let mut read_retries: Option<Option<BTreeMap<String, TransientReadRetry>>> = None;
    if !fs::read_dir(jobs(root)).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let path = e.path();
            if path.extension().is_none_or(|s| s != "json") {
                return false;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                return false;
            };
            if !valid_id(id) || suppressed.contains(id) {
                return false;
            }
            match scheduled_job(root, id) {
                Ok(Some(job)) => {
                    job.ready(time, root)
                        && job_input(root, meetings, id, &job, false)
                            .is_ok_and(|input| input.is_some())
                }
                Err(error) if transient_io(&error) => match read_retries
                    .get_or_insert_with(|| read_transient_retries(root).ok())
                    .as_ref()
                    .and_then(|map| map.get(id))
                {
                    Some(entry) => entry.next_at <= time,
                    None => true,
                },
                Err(_) => true,
                Ok(None) => false,
            }
        })
    }) {
        return Ok(());
    }
    launch()
}

fn launch_worker() -> io::Result<()> {
    #[cfg(all(test, windows))]
    if core::runner_process::fixture_active() {
        // The fixture enters run_pending itself so it can observe the worker's checkpoints.
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if crate::service::active() {
        return crate::service::workers::start("notes", || {
            let _ = run_pending();
        });
    }
    let child = crate::platform::worker_command(std::env::current_exe().at(Stage::NotesExePath)?)?
        .arg("--notes-pending")
        .arg("--data-dir")
        .arg(core::state_dir())
        .arg("--meetings-dir")
        .arg(core::meetings_dir())
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .at(Stage::NotesWorkerSpawn)?;
    crate::service::own_child(child)
}
pub fn worker_running(root: &Path) -> bool {
    core::meeting_delete::lock_busy(&jobs(root).join("worker.lock")).unwrap_or(false)
}

pub fn run_pending() -> io::Result<()> {
    let root = core::state_dir();
    let meetings = core::meetings_dir();
    let _worker = match store_io::lock(&jobs(&root).join("worker.lock")) {
        Ok(lock) => lock,
        Err(e)
            if (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
                || (cfg!(unix) && e.kind() == io::ErrorKind::WouldBlock) =>
        {
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let activity = match crate::updates::activity(crate::updates::ActivityKind::NotesWorker) {
        Ok(activity) => activity,
        Err(error) if core::meeting_delete::busy(&error) => return Ok(()),
        Err(error) => return Err(error),
    };
    if let Some(activity) = &activity {
        activity.stage("recovery");
    }
    core::settle::Store::default().recover()?;
    if let Some(activity) = &activity {
        activity.stage("");
    }
    drain_locked(
        &root,
        &meetings,
        &mut helper::Cli {
            root: Some(root.clone()),
            activity: activity.as_ref(),
        },
        super::settings,
    )
}

fn existing_summary(mut value: serde_json::Value) -> io::Result<schema::Summary> {
    for todo in value["todo"].as_array_mut().into_iter().flatten() {
        if todo.get("title").is_none() {
            todo["title"] = todo["task"].clone();
        }
    }
    // Older notes omitted empty sections.
    for key in ["context", "topics", "todo", "to_settle"] {
        if value.get(key).is_none() {
            value[key] = serde_json::json!([]);
        }
    }
    serde_json::from_value(value).map_err(io::Error::from)
}
struct Redo<'a> {
    root: &'a Path,
    folder: &'a Path,
    id: &'a str,
    prompt_source: prompt::Source<'a>,
    settings: &'a NotesSettings,
    transcript: &'a str,
    typed: &'a str,
    date: chrono::NaiveDate,
    teams: &'a [schema::Team],
    projects: &'a [String],
}
fn finish_sorting_stopped(root: &Path, id: &str, job: &mut Job, fallback: bool) -> io::Result<()> {
    partial::discard(root, id);
    job.active_attempt = None;
    let _ = log(root, id, "task sorting stopped");
    write(
        root,
        id,
        job,
        JobState::Done {
            fallback,
            tasks_failed: true,
        },
        "done; task sorting stopped",
    )
}

fn redo_tasks(
    job: &mut Job,
    run: &mut impl Run,
    attempt: Option<&attempt::Attempt>,
    redo: Redo<'_>,
) -> io::Result<()> {
    let Redo {
        root,
        folder,
        id,
        prompt_source,
        settings,
        transcript,
        typed,
        date,
        teams,
        projects,
    } = redo;
    let path = folder.join("english-summary.json");
    let raw = text(&path, file_reads::SUMMARY_MAX)?;
    let mut source: serde_json::Value = serde_json::from_str(&raw)?;
    let old: core::Summary = serde_json::from_value(source.clone())?;
    let archived = match super::archive::prepare(folder) {
        Ok(saved) => saved,
        Err(_) => {
            return write(
                root,
                id,
                job,
                JobState::BackendError {
                    next_try_ms: None,
                    exit: None,
                },
                ARCHIVE_FAILED,
            );
        }
    };
    let mut view = source.clone();
    core::summary_edits::Store::new(root, folder, id).overlay(&mut view)?;
    let material = format!(
        "Extract the tasks from this meeting. Only redo the tasks.\nTeams: {}\nTranscript:\n{}\nExisting notes:\n{}\nUser notes:\n{}",
        serde_json::to_string(teams)?,
        transcript,
        view,
        typed
    );
    let helper = settings
        .effective_helper()
        .ok_or_else(|| store_io::invalid("No agent selected"))?;
    let model = if settings.model.trim().is_empty() {
        helper.default_model()
    } else {
        &settings.model
    };
    let call = prompt::Call {
        base_override: None,
        root,
        helper,
        model,
        timeout: helper::TASKS_TIMEOUT,
        partial: None,
        source: Some(prompt_source),
    };
    stage(root, id, job, JobStage::Tasks)?;
    let answer = match call.ladder_output(run,Agent::Tasks,&material,|raw| {
        let tasks: serde_json::Value = schema::object(raw)?;
        let todo = tasks.get("todo").filter(|v| v.is_array()).ok_or("missing tasks list")?;
        let value = serde_json::json!({"title":"Tasks", "context":[], "topics":[], "to_settle":[], "todo":todo});
        schema::parse(&value.to_string(),id,date,transcript,teams)
    },Some(include_str!("tasks_redo_tail.txt"))) {
        Ok(answer) => {
            if attempt_cancelled(root, id, job, attempt)? {
                return Ok(());
            }
            answer
        }
        Err(e) => {
            if attempt_cancelled(root, id, job, attempt)? {
                return Ok(());
            }
            return failure(root, id, job, e);
        }
    };
    source["todo"] = serde_json::to_value(&answer.value.todo)?;
    // Do not overwrite notes that changed while the helper was running.
    if archived.verify_unchanged(folder).is_err() {
        return write(root, id, job, JobState::NeedsClick, NOTES_CHANGED);
    }
    if text(&path, file_reads::SUMMARY_MAX)? != raw {
        return Err(store_io::invalid("Notes changed while tasks were running"));
    }
    let new: core::Summary = serde_json::from_value(source.clone())?;
    core::TaskStore::new(root.to_owned()).preserve_redo(id, &old.todo, &new.todo)?;
    match core::settle::Store::new(root.to_owned(), folder.parent().unwrap().to_owned())
        .publish_summary_archived(id, &source, Some(&archived))
    {
        Ok(_) => {}
        Err(e) if super::archive::is_changed(&e) => {
            return write(root, id, job, JobState::NeedsClick, NOTES_CHANGED);
        }
        Err(e) => return Err(e),
    }
    if matches!(prompt_source, prompt::Source::Captured { .. }) {
        job.sorting_pending = true;
        job.instructions = match (answer.fallback, answer.custom) {
            (true, _) => "default-fallback",
            (_, true) => "custom",
            _ => "default",
        }
        .into();
        stage(root, id, job, JobStage::Tasks)?;
    }
    let sorted = call.ladder(
        run,
        Agent::Tasks,
        &prompt::task_material(&answer.value, projects)?,
        |raw| schema::sorting(raw, &answer.value, projects, &settings.your_name),
    );
    if is_cancelled(root, attempt) {
        return finish_sorting_stopped(root, id, job, answer.fallback);
    }
    let tasks_failed = match sorted {
        Err(Failure::Busy) => return Err(io::ErrorKind::WouldBlock.into()),
        Err(Failure::InputBlocked) => return failure(root, id, job, Failure::InputBlocked),
        Ok(sorted) => {
            if archived.verify_file(folder, "tasks.json").is_err() {
                let _ = log(root, id, NOTES_CHANGED);
                true
            } else {
                core::settle::Store::new(root.to_owned(), folder.parent().unwrap().to_owned())
                    .publish_projects(
                        id,
                        &answer.value.title,
                        &serde_json::to_value(&sorted.value)?,
                    )
                    .is_err()
            }
        }
        Err(_) => true,
    };
    write(
        root,
        id,
        job,
        JobState::Done {
            fallback: answer.fallback,
            tasks_failed,
        },
        "tasks redone",
    )
}

/// Publication must belong to this joined input, rather than the previous notes job.
pub fn input_finished(root: &Path, folder: &Path, id: &str) -> io::Result<bool> {
    match read(root, id)? {
        Some(job) if matches!(job.state, JobState::Done { .. }) => {
            matches_input(root, folder, id, &job)
        }
        _ => Ok(false),
    }
}

fn is_cancelled(root: &Path, attempt: Option<&attempt::Attempt>) -> bool {
    match attempt {
        Some(attempt) => attempt.identity().cancelled(root).unwrap_or(true),
        None => false,
    }
}

fn attempt_cancelled(
    root: &Path,
    id: &str,
    job: &mut Job,
    attempt: Option<&attempt::Attempt>,
) -> io::Result<bool> {
    if !is_cancelled(root, attempt) {
        return Ok(false);
    }
    partial::discard(root, id);
    job.active_attempt = None;
    write(
        root,
        id,
        job,
        JobState::BackendError {
            next_try_ms: None,
            exit: None,
        },
        "cancelled for delete",
    )?;
    Ok(true)
}

pub(crate) fn recycle_busy(
    root: &Path,
    id: &str,
) -> Result<bool, core::meeting_delete::DeleteError> {
    use core::meeting_delete::{DeleteStage::JobState, check_recycle_busy};
    // Keep read failures visible. A readable row's state does not establish ownership.
    check_recycle_busy(
        read(root, id).map(|_| false),
        &jobs(root).join(format!("{id}.lock")),
        JobState,
    )
}

pub fn active(root: &Path, id: &str) -> io::Result<bool> {
    Ok(read(root, id)?.is_some_and(|job| {
        let transcript_wait = job.waiting_for_transcript();
        matches!(
            visible_state(
                root,
                id,
                job.input_revision.as_deref(),
                job.state,
                transcript_wait
            ),
            JobState::Queued | JobState::Running
        )
    }))
}

pub(crate) fn has_job(root: &Path, id: &str) -> io::Result<bool> {
    if !valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    job_path(root, id).try_exists()
}

#[cfg(test)]
pub(crate) fn test_active_attempt(root: &Path, id: &str) -> io::Result<attempt::Identity> {
    let settings = NotesSettings::default();
    let mut job = Job::new(None, &settings);
    job.state = JobState::Running;
    let attempt = attempt::Attempt::start(root, id, &job)?
        .ok_or_else(|| io::Error::other("could not start test attempt"))?;
    let identity = attempt.identity().clone();
    std::mem::forget(attempt);
    job.active_attempt = Some(identity.clone());
    store_io::write(&job_path(root, id), &job)?;
    Ok(identity)
}

#[cfg(all(test, windows))]
pub(super) fn bind_fixture(
    root: &Path,
    folder: &Path,
    saved: &core::meeting_parts::Meeting,
    settings: &NotesSettings,
) -> io::Result<Generation> {
    let revision = Capture::read(folder, saved)?.revision();
    let generation = Generation::new()?;
    let mut job = Job::new(None, settings);
    job.generation = Some(generation.clone());
    publish_binding(&binding_path(folder, saved.parts.len()), &revision, |_| {
        Ok(())
    })?;
    job.input_revision = Some(revision);
    store_io::write(&job_path(root, &saved.id), &job)?;
    Ok(generation)
}

#[cfg(test)]
mod damaged_guard_tests {
    use super::*;
    const IDS: [&str; 3] = ["100-1", "200-1", "300-1"];

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, NotesSettings) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("state");
        let meetings = temp.path().join("meetings");
        let settings = NotesSettings {
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        };
        store_io::write(
            &root.join("config.json"),
            &serde_json::json!({ "notes": settings }),
        )
        .unwrap();
        for id in IDS {
            let folder = meetings.join(id);
            fs::create_dir_all(&folder).unwrap();
            let manifest = serde_json::json!({"status":"complete","title":"Synthetic",
                "created_at_ms":1_793_946_600_000_i64,"duration_ms":300_000});
            fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
            let row = serde_json::json!({"start_ms":1000,"end_ms":2000,"source":"microphone",
                "text":"synthetic ".repeat(25)});
            fs::write(folder.join("transcript.ndjson"), row.to_string()).unwrap();
            enqueue_in(&root, &meetings, id, None, &settings).unwrap();
            assert_eq!(
                read(&root, id).unwrap().unwrap().state,
                JobState::Queued,
                "{id}"
            );
        }
        (temp, root, meetings, settings)
    }
    fn make_due(root: &Path, id: &str) {
        let mut job = read(root, id).unwrap().unwrap();
        if job.request.is_none() {
            job.request = Some(Request::MakeNotes);
        }
        job.next_try_at = Some(0);
        store_io::write(&job_path(root, id), &job).unwrap();
    }

    #[test]
    fn transcription_and_recovery_resume_once() {
        for recovery in [false, true] {
            let (_temp, root, meetings, settings) = fixture();
            let id = IDS[0];
            let folder = meetings.join(id);
            let path = folder.join("manifest.json");
            let finished = fs::read(&path).unwrap();
            let mut active = manifest(&folder).unwrap();
            active["status"] = "transcribing".into();
            if recovery {
                active["sidenote_recovery_attempts"] = 1.into();
            }
            fs::write(&path, active.to_string()).unwrap();
            let claimed = if recovery {
                let earlier = meetings.join(IDS[1]);
                fs::write(earlier.join("manifest.json"), active.to_string()).unwrap();
                earlier
            } else {
                folder.clone()
            };
            let lock = fs::File::create(claimed.join("active.lock")).unwrap();
            lock.try_lock().unwrap();
            make_due(&root, id);
            let drain = || drain_fake_summary(&root, &meetings, &settings).unwrap();
            drain();
            make_due(&root, id);
            drain();
            let job = read(&root, id).unwrap().unwrap();
            assert!(job.waiting_for_transcript());
            assert_eq!(job.attempts, 0);
            fs::write(path, finished).unwrap();
            drop(lock);
            make_due(&root, id);
            drain();
            drain();
            let job = read(&root, id).unwrap().unwrap();
            assert!(matches!(job.state, JobState::Done { .. }));
            assert_eq!(job.attempts, 1);
        }
    }

    #[test]
    fn abandoned_recording_resolves_after_recheck() {
        let (_temp, root, meetings, settings) = fixture();
        let id = IDS[0];
        fs::write(
            meetings.join(id).join("manifest.json"),
            r#"{"status":"recording"}"#,
        )
        .unwrap();
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert!(read(&root, id).unwrap().unwrap().waiting_for_transcript());
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let job = read(&root, id).unwrap().unwrap();
        assert_eq!(job.message, ABANDONED);
        assert_eq!(job.attempts, 0);
    }

    #[test]
    fn queued_routing_does_not_hold_a_recording_without_a_transcript() {
        let (_temp, root, meetings, settings) = fixture();
        let [id, others @ ..] = IDS;
        for other in others {
            fs::remove_file(job_path(&root, other)).unwrap();
        }
        let config = serde_json::json!({"version":1,"notes":settings,
            "features":{"indic_engine":true},"labs":{"after_stop_language_routing":true},
            "pipeline":{"profile":"experimental"}});
        store_io::write(&root.join("config.json"), &config).unwrap();
        fs::remove_file(meetings.join(id).join("transcript.ndjson")).unwrap();
        let request = root.join(format!("local/router-queue/{id}.json"));
        store_io::write(&request, &serde_json::json!({"id":id,"generation":1})).unwrap();
        assert!(core::meeting_router::jobs::notes_enabled(&root).unwrap());
        assert!(core::meeting_router::jobs::waiting(&root, id));
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert!(read(&root, id).unwrap().unwrap().waiting_for_transcript());
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let job = read(&root, id).unwrap().unwrap();
        assert_eq!(job.message, UNAVAILABLE_TRANSCRIPT);
        assert_eq!(job.attempts, 0);
        assert!(core::meeting_router::jobs::waiting(&root, id));
    }

    #[test]
    fn transcript_unreadable_once_still_makes_notes() {
        let (_temp, root, meetings, settings) = fixture();
        let id = IDS[0];
        let transcript = meetings.join(id).join("transcript.ndjson");
        let words = fs::read(&transcript).unwrap();
        fs::remove_file(&transcript).unwrap();
        fs::create_dir(&transcript).unwrap();
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let job = read(&root, id).unwrap().unwrap();
        assert!(job.waiting_for_transcript());
        assert_eq!(job.attempts, 0);
        fs::remove_dir(&transcript).unwrap();
        fs::write(&transcript, words).unwrap();
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let job = read(&root, id).unwrap().unwrap();
        assert!(matches!(job.state, JobState::Done { .. }));
        assert_eq!(job.attempts, 1);
    }

    #[test]
    fn interrupted_text_makes_notes_while_missing_text_and_short_have_specific_reasons() {
        let (_temp, root, meetings, settings) = fixture();
        let [saved, empty, short] = IDS;
        for id in IDS {
            make_due(&root, id);
        }
        for id in [saved, empty] {
            fs::write(
                meetings.join(id).join("manifest.json"),
                r#"{"status":"interrupted"}"#,
            )
            .unwrap();
        }
        fs::write(meetings.join(empty).join("transcript.ndjson"), b"").unwrap();
        fs::write(
            meetings.join(short).join("transcript.ndjson"),
            r#"{"text":"brief"}"#,
        )
        .unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let finished = read(&root, saved).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.attempts, 1);
        let details = super::super::status_records(&root, IDS);
        for (id, reason) in [(empty, MISSING_AUDIO), (short, SHORT)] {
            assert!(details[id].transcript_unavailable());
            assert_eq!(details[id].recording_reason(), Some(reason));
            assert_eq!(read(&root, id).unwrap().unwrap().attempts, 0);
        }
    }

    #[test]
    fn interrupted_recording_with_audio_makes_notes_once_it_has_words() {
        let (_temp, root, meetings, settings) = fixture();
        let [ready, silent, _] = IDS;
        let words = fs::read(meetings.join(silent).join("transcript.ndjson")).unwrap();
        for id in [ready, silent] {
            let folder = meetings.join(id);
            fs::write(
                folder.join("manifest.json"),
                r#"{"status":"interrupted","duration_ms":300000,"system":{"samples":320000,"sample_rate":16000}}"#,
            )
            .unwrap();
            fs::write(folder.join("system.wav"), [0u8; 64]).unwrap();
            make_due(&root, id);
        }
        let transcript = meetings.join(silent).join("transcript.ndjson");
        fs::write(&transcript, b"").unwrap();
        let drain = || drain_fake_summary(&root, &meetings, &settings).unwrap();
        drain();
        let finished = read(&root, ready).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.attempts, 1);
        assert!(meetings.join(ready).join("english-summary.json").is_file());
        assert!(interrupted(&meetings.join(ready)));

        let settled = fs::read(job_path(&root, silent)).unwrap();
        let details = super::super::status_records(&root, [silent]);
        let detail = &details[silent];
        assert!(detail.transcript_unavailable());
        assert_eq!(detail.recording_reason(), Some(MISSING_TEXT));
        drain();
        assert_eq!(fs::read(job_path(&root, silent)).unwrap(), settled);

        fs::write(&transcript, words).unwrap();
        assert!(matches!(
            enqueue_request(
                &root,
                &meetings,
                silent,
                Some(detail.retry_request()),
                &settings,
                false
            )
            .unwrap(),
            Admission::Queued(_)
        ));
        drain();
        let retried = read(&root, silent).unwrap().unwrap();
        assert!(matches!(retried.state, JobState::Done { .. }));
        assert_eq!(retried.attempts, 1);
    }

    #[test]
    fn interrupted_recording_without_words_waits_while_its_folder_is_claimed() {
        let (_temp, root, meetings, settings) = fixture();
        let id = IDS[0];
        let folder = meetings.join(id);
        fs::write(folder.join("manifest.json"), r#"{"status":"interrupted"}"#).unwrap();
        fs::write(folder.join("transcript.ndjson"), b"").unwrap();
        let lock = fs::File::create(folder.join("active.lock")).unwrap();
        lock.try_lock().unwrap();
        for _ in 0..2 {
            make_due(&root, id);
            drain_fake_summary(&root, &meetings, &settings).unwrap();
            assert!(read(&root, id).unwrap().unwrap().waiting_for_transcript());
        }
        drop(lock);
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let job = read(&root, id).unwrap().unwrap();
        assert_eq!(job.message, MISSING_AUDIO);
        assert_eq!(job.attempts, 0);
    }

    #[test]
    fn restart_rechecks_manual_jobs_once_and_leaves_clicks_alone() {
        let (_temp, root, meetings, settings) = fixture();
        let [ready, missing, click] = IDS;
        for id in IDS {
            let mut job = read(&root, id).unwrap().unwrap();
            assert_eq!(job.attempts, 0);
            job.request = Some(Request::MakeNotes);
            if id == click {
                job.state = JobState::NeedsClick;
            }
            store_io::write(&job_path(&root, id), &job).unwrap();
        }
        let untouched = fs::read(job_path(&root, click)).unwrap();
        let transcript = meetings.join(missing).join("transcript.ndjson");
        fs::write(&transcript, b"").unwrap();
        let start = || {
            start_worker_in(&root, &meetings, now(), || {
                drain_fake_summary(&root, &meetings, &settings)
            })
        };
        let worker = store_io::lock(&jobs(&root).join("worker.lock")).unwrap();
        start().unwrap();
        assert_eq!(read(&root, ready).unwrap().unwrap().attempts, 0);
        drop(worker);
        start().unwrap();
        start().unwrap();
        let finished = read(&root, ready).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.attempts, 1);
        assert_eq!(fs::read(job_path(&root, click)).unwrap(), untouched);
        let detail = super::super::status_records(&root, [missing]);
        assert!(detail[missing].transcript_unavailable());
        assert_eq!(read(&root, missing).unwrap().unwrap().attempts, 0);
        assert!(matches!(
            enqueue_request(
                &root,
                &meetings,
                missing,
                Some(detail[missing].retry_request()),
                &settings,
                false
            )
            .unwrap(),
            Admission::Queued(_)
        ));
        assert_eq!(
            read(&root, missing).unwrap().unwrap().state,
            JobState::Queued
        );
        start().unwrap();
        assert!(super::super::status_records(&root, [missing])[missing].transcript_unavailable());
    }

    #[test]
    fn running_receipt_requires_a_live_claim() {
        let (_temp, root, _, _) = fixture();
        let id = IDS[0];
        let mut job = read(&root, id).unwrap().unwrap();
        write(&root, id, &mut job, JobState::Running, "running").unwrap();
        let visible = || super::super::status_records(&root, [id])[id].state.clone();
        assert_eq!(visible(), JobState::Queued);
        let claim = try_job_claim(&root, id).unwrap();
        assert_eq!(visible(), JobState::Running);
        drop(claim);
        assert_eq!(visible(), JobState::Queued);
    }

    fn multipart_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, NotesSettings, PathBuf) {
        multipart_fixture_for(Request::TryAgain, 25)
    }

    fn multipart_fixture_for(
        request: Request,
        words: usize,
    ) -> (tempfile::TempDir, PathBuf, PathBuf, NotesSettings, PathBuf) {
        let (temp, root, meetings, settings) = fixture();
        for id in IDS {
            let _ = fs::remove_file(job_path(&root, id));
            let _ = fs::remove_file(guard(&root, id));
        }
        let row = serde_json::json!({"start_ms":1000,"end_ms":2000,"source":"microphone",
            "text":"synthetic ".repeat(words)});
        fs::write(
            meetings.join(IDS[0]).join("transcript.ndjson"),
            row.to_string(),
        )
        .unwrap();
        let mut session =
            core::meeting_parts::Meeting::begin(&root, IDS[0], 1_793_946_600_000).unwrap();
        session.pause(&root).unwrap();
        session.resume(&root, IDS[1], 1_793_947_200_000).unwrap();
        session.pause(&root).unwrap();
        let folder = session.prepare_notes(&root, &meetings).unwrap();
        let inputs = core::meeting_parts::inputs(&root);
        enqueue_in(&root, &inputs, IDS[0], Some(request), &settings).unwrap();
        (temp, root, meetings, settings, folder)
    }

    /// The transcript is over the size limit, so only a first-part request can finish.
    fn first_part_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, NotesSettings, PathBuf) {
        multipart_fixture_for(Request::FirstPart, prompt::TRANSCRIPT_CAP / 10 + 1)
    }

    fn assert_first_part_finished(root: &Path, id: &str) {
        let finished = read(root, id).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.request, Some(Request::FirstPart));
        assert_eq!(finished.attempts, 1);
    }

    #[test]
    fn multipart_first_part_reprepares_a_missing_folder_and_a_changed_input() {
        let id = IDS[0];
        for missing in [true, false] {
            let (_temp, root, meetings, settings, folder) = first_part_fixture();
            if missing {
                fs::remove_dir_all(&folder).unwrap();
            } else {
                fs::write(folder.join("transcript.ndjson"), b"{\"text\":\"edited\"}\n").unwrap();
            }
            drain_fake_summary(&root, &meetings, &settings).unwrap();
            assert_first_part_finished(&root, id);
            assert!(folder.join("english-summary.json").is_file());
        }
    }

    #[test]
    fn multipart_first_part_settles_when_its_parts_cannot_be_used() {
        let id = IDS[0];
        let (_temp, root, meetings, settings, folder) = first_part_fixture();
        fs::remove_dir_all(&folder).unwrap();
        fs::remove_dir_all(meetings.join(IDS[1])).unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert!(read(&root, id).unwrap().unwrap().waiting_for_transcript());
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let detail = super::super::status_records(&root, [id]);
        assert_eq!(detail[id].recording_reason(), Some(UNAVAILABLE_TRANSCRIPT));
        assert!(detail[id].transcript_unavailable());
        assert_eq!(detail[id].retry_request(), Request::FirstPart);

        let (_temp, root, meetings, settings, folder) = first_part_fixture();
        fs::remove_dir_all(&folder).unwrap();
        for part in [IDS[0], IDS[1]] {
            let row = r#"{"start_ms":1000,"end_ms":2000,"source":"microphone","text":"Hi"}"#;
            fs::write(meetings.join(part).join("transcript.ndjson"), row).unwrap();
        }
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let detail = super::super::status_records(&root, [id]);
        assert_eq!(detail[id].recording_reason(), Some(SHORT));
        assert!(detail[id].transcript_unavailable());
        assert_eq!(detail[id].retry_request(), Request::FirstPart);
        assert_eq!(read(&root, id).unwrap().unwrap().attempts, 0);
    }

    #[test]
    fn multipart_first_part_waits_while_a_part_is_transcribing() {
        let id = IDS[0];
        let (_temp, root, meetings, settings, folder) = first_part_fixture();
        let second = meetings.join(IDS[1]);
        let manifest_path = second.join("manifest.json");
        let complete_manifest = fs::read(&manifest_path).unwrap();
        let mut saving = manifest(&second).unwrap();
        saving["status"] = "transcribing".into();
        fs::write(&manifest_path, saving.to_string()).unwrap();
        let lock = fs::File::create(second.join("active.lock")).unwrap();
        lock.try_lock().unwrap();
        fs::remove_dir_all(&folder).unwrap();
        for _ in 0..2 {
            make_due(&root, id);
            drain_fake_summary(&root, &meetings, &settings).unwrap();
            let waiting = read(&root, id).unwrap().unwrap();
            assert!(waiting.waiting_for_transcript());
            assert_eq!(waiting.attempts, 0);
            assert!(!folder.exists());
        }
        fs::write(&manifest_path, complete_manifest).unwrap();
        drop(lock);
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert_first_part_finished(&root, id);
    }

    #[test]
    fn multipart_task_requests_reprepare_and_keep_the_notes() {
        let id = IDS[0];
        for request in [Request::SortAgain, Request::RedoTasks] {
            for missing in [false, true] {
                let (_temp, root, meetings, settings, folder) = multipart_fixture();
                drain_fake_summary(&root, &meetings, &settings).unwrap();
                let inputs = core::meeting_parts::inputs(&root);
                let summary = folder.join("english-summary.json");
                let notes = fs::read_to_string(&summary)
                    .unwrap()
                    .replace("Synthetic summary", "Northwind plan");
                fs::write(&summary, notes).unwrap();
                fs::write(folder.join("notes.md"), "Typed by hand").unwrap();
                enqueue_in(&root, &inputs, id, Some(request), &settings).unwrap();
                if missing {
                    fs::remove_dir_all(&folder).unwrap();
                } else {
                    fs::write(folder.join("transcript.ndjson"), b"{\"text\":\"edited\"}\n")
                        .unwrap();
                }
                drain_fake_summary(&root, &meetings, &settings).unwrap();
                let job = read(&root, id).unwrap().unwrap();
                assert_eq!(job.request, Some(request));
                if missing {
                    assert!(matches!(
                        job.state,
                        JobState::BackendError {
                            next_try_ms: None,
                            ..
                        }
                    ));
                    let error =
                        enqueue_in(&root, &inputs, id, Some(request), &settings).unwrap_err();
                    assert_eq!(
                        store_io::message(&error),
                        Some("Make notes before sorting tasks")
                    );
                } else {
                    assert!(matches!(job.state, JobState::Done { .. }), "{request:?}");
                    let kept = fs::read_to_string(&summary).unwrap();
                    assert!(kept.contains("Northwind plan"));
                    assert_eq!(
                        fs::read_to_string(folder.join("notes.md")).unwrap(),
                        "Typed by hand"
                    );
                }
            }
        }
    }

    #[test]
    fn multipart_missing_prepared_folder_reprepares_and_runs_or_settles() {
        let (_temp, root, meetings, settings, folder) = multipart_fixture();
        let id = IDS[0];
        fs::remove_dir_all(&folder).unwrap();
        let mut launched = false;
        start_worker_in(&root, &meetings, now(), || {
            launched = true;
            Ok(())
        })
        .unwrap();
        assert!(launched);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let finished = read(&root, id).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.attempts, 1);
        assert!(folder.join("english-summary.json").is_file());

        let (_temp, root, meetings, settings, folder) = multipart_fixture();
        fs::remove_dir_all(&folder).unwrap();
        fs::remove_dir_all(meetings.join(IDS[1])).unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert!(read(&root, id).unwrap().unwrap().waiting_for_transcript());
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let detail = super::super::status_records(&root, [id]);
        assert!(detail[id].transcript_unavailable());
        assert_eq!(detail[id].recording_reason(), Some(UNAVAILABLE_TRANSCRIPT));
        assert_eq!(detail[id].retry_request(), Request::TryAgain);
        assert_eq!(read(&root, id).unwrap().unwrap().attempts, 0);
        assert!(meetings.join(id).join("transcript.ndjson").is_file());
    }

    #[test]
    fn multipart_changed_input_reprepares_regenerates_and_bounds_retries() {
        let (_temp, root, meetings, settings, folder) = multipart_fixture();
        let id = IDS[0];
        fs::write(folder.join("transcript.ndjson"), b"{\"text\":\"edited\"}\n").unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let finished = read(&root, id).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.attempts, 1);

        let inputs = core::meeting_parts::inputs(&root);
        regenerate_in(&root, &inputs, id, &settings).unwrap();
        fs::write(folder.join("transcript.ndjson"), b"{\"text\":\"stale\"}\n").unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let regenerated = read(&root, id).unwrap().unwrap();
        assert!(matches!(regenerated.state, JobState::Done { .. }));
        assert_eq!(
            regenerated.attempts, 1,
            "an asked-for replacement still runs"
        );

        let (_temp, root, meetings, settings, folder) = multipart_fixture();
        let mut job = read(&root, id).unwrap().unwrap();
        job.message = REPREPARED_INPUT.into();
        store_io::write(&job_path(&root, id), &job).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert!(!folder.exists());
        let settled = fs::read(job_path(&root, id)).unwrap();
        let detail = super::super::status_records(&root, [id]);
        assert!(detail[id].transcript_unavailable());
        assert_eq!(detail[id].recording_reason(), Some(UNAVAILABLE_TRANSCRIPT));
        assert_eq!(read(&root, id).unwrap().unwrap().attempts, 0);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert_eq!(fs::read(job_path(&root, id)).unwrap(), settled);
    }

    #[test]
    fn multipart_saving_part_keeps_waiting_then_runs_and_abandoned_part_settles() {
        let (_temp, root, meetings, settings, folder) = multipart_fixture();
        let id = IDS[0];
        let second = meetings.join(IDS[1]);
        let manifest_path = second.join("manifest.json");
        let complete_manifest = fs::read(&manifest_path).unwrap();
        let mut saving = manifest(&second).unwrap();
        saving["status"] = "transcribing".into();
        fs::write(&manifest_path, saving.to_string()).unwrap();
        let lock = fs::File::create(second.join("active.lock")).unwrap();
        lock.try_lock().unwrap();
        fs::remove_dir_all(&folder).unwrap();
        for _ in 0..2 {
            make_due(&root, id);
            drain_fake_summary(&root, &meetings, &settings).unwrap();
            let waiting = read(&root, id).unwrap().unwrap();
            assert!(waiting.waiting_for_transcript());
            assert_eq!(waiting.attempts, 0);
            assert!(!folder.exists());
        }
        fs::write(&manifest_path, complete_manifest).unwrap();
        drop(lock);
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let finished = read(&root, id).unwrap().unwrap();
        assert!(matches!(finished.state, JobState::Done { .. }));
        assert_eq!(finished.attempts, 1);

        let (_temp, root, meetings, settings, folder) = multipart_fixture();
        fs::write(
            meetings.join(IDS[1]).join("manifest.json"),
            r#"{"status":"recording"}"#,
        )
        .unwrap();
        fs::remove_dir_all(&folder).unwrap();
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert!(read(&root, id).unwrap().unwrap().waiting_for_transcript());
        make_due(&root, id);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        let detail = super::super::status_records(&root, [id]);
        assert!(detail[id].transcript_unavailable());
        assert_eq!(detail[id].recording_reason(), Some(ABANDONED));
        assert_eq!(read(&root, id).unwrap().unwrap().attempts, 0);
    }

    fn guard(root: &Path, id: &str) -> PathBuf {
        root.join(format!("local/recording-guard/{id}.json"))
    }
    fn assert_only_middle_waits(root: &Path, meetings: &Path, job: &[u8]) {
        for id in [IDS[0], IDS[2]] {
            let state = read(root, id).unwrap().unwrap().state;
            assert!(matches!(state, JobState::Done { .. }), "{id}: {state:?}");
            assert!(meetings.join(id).join("english-summary.json").is_file());
        }
        assert_eq!(fs::read(job_path(root, IDS[1])).unwrap(), job);
        assert_eq!(fs::read(guard(root, IDS[1])).unwrap(), b"{broken");
        assert!(!meetings.join(IDS[1]).join("english-summary.json").exists());
    }

    #[test]
    fn drain_defers_only_the_job_with_a_damaged_guard() {
        let (_temp, root, meetings, settings) = fixture();
        fs::write(guard(&root, IDS[1]), b"{broken").unwrap();
        let job = fs::read(job_path(&root, IDS[1])).unwrap();
        let mut launched = false;
        start_worker_in(&root, &meetings, i64::MAX, || {
            launched = true;
            Ok(())
        })
        .unwrap();
        assert!(launched);
        drain_fake_summary(&root, &meetings, &settings).unwrap();
        assert_only_middle_waits(&root, &meetings, &job);
        start_worker_in(&root, &meetings, i64::MAX, || {
            panic!("a damaged guard alone launched a worker")
        })
        .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn drain_defers_a_guard_damaged_after_the_scan() {
        let (_temp, root, meetings, settings) = fixture();
        let job = fs::read(job_path(&root, IDS[1])).unwrap();
        let damaged = guard(&root, IDS[1]);
        BEFORE_JOB_CLAIM.set(Some(Box::new(move |id| {
            if id == IDS[1] {
                fs::write(&damaged, b"{broken").unwrap();
            }
        })));
        let result = drain_fake_summary(&root, &meetings, &settings);
        drop(BEFORE_JOB_CLAIM.take());
        result.unwrap();
        assert_only_middle_waits(&root, &meetings, &job);
    }

    #[test]
    fn store_wide_failures_still_stop_the_drain() {
        let (_temp, root, meetings, settings) = fixture();
        let suppression = root.join("local/deleted-meeting-ids.json");
        fs::write(&suppression, b"{broken").unwrap();
        assert!(drain_fake_summary(&root, &meetings, &settings).is_err());
        fs::remove_file(suppression).unwrap();
        for id in IDS {
            let path = guard(&root, id);
            fs::remove_file(&path).unwrap();
            let lock = path.with_extension("lock");
            let _ = fs::remove_file(&lock);
            fs::create_dir(lock).unwrap();
        }
        assert!(drain_fake_summary(&root, &meetings, &settings).is_err());
        for id in IDS {
            assert_eq!(read(&root, id).unwrap().unwrap().state, JobState::Queued);
        }
    }
}

#[cfg(test)]
mod delete_cancel_tests {
    use super::*;
    use std::sync::mpsc;

    struct BlockingRunner {
        started: mpsc::Sender<()>,
        saw_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Run for BlockingRunner {
        fn installed(&self, _: Helper) -> bool {
            true
        }
        fn run(
            &mut self,
            _: Helper,
            _: &str,
            prompt: String,
            _: std::time::Duration,
        ) -> Result<String, Failure> {
            if prompt.contains("<transcript>") {
                return Ok("Quick title".into());
            }
            let _ = self.started.send(());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !attempt::cancel_requested() {
                if std::time::Instant::now() >= deadline {
                    return Ok(r#"{"title":"Late"}"#.into());
                }
                std::thread::yield_now();
            }
            self.saw_cancel
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Err(Failure::Backend { exit: None })
        }
    }

    #[test]
    fn delete_cancels_running_notes_job_through_queue_drain_and_undo_is_retryable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let meetings = dir.path().join("meetings");
        let id = "100-1";
        let folder = meetings.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "status": "complete",
                "title": "Delivery planning",
                "created_at_ms": 1_793_946_600_000_i64,
                "duration_ms": 300_000
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({
                "start_ms": 1000,
                "end_ms": 2000,
                "source": "microphone",
                "text": format!("hello world {}", vec!["synthetic"; 25].join(" "))
            })
            .to_string(),
        )
        .unwrap();
        let settings = NotesSettings {
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        };
        store_io::write(
            &root.join("config.json"),
            &serde_json::json!({ "notes": settings }),
        )
        .unwrap();
        enqueue_in(&root, &meetings, id, Some(Request::MakeNotes), &settings).unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let saw_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_cancel_c = saw_cancel.clone();
        let (drain_tx, drain_rx) = mpsc::channel();
        let (root_c, meetings_c, settings_c) = (root.clone(), meetings.clone(), settings.clone());
        let worker = std::thread::spawn(move || {
            let mut runner = BlockingRunner {
                started: started_tx,
                saw_cancel: saw_cancel_c,
            };
            let res = drain(&root_c, &meetings_c, &mut runner, || Ok(settings_c.clone()));
            let _ = drain_tx.send(res);
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let notes_lock = std::sync::Mutex::new(());
        let mut refusal = None;
        let txn = core::recycle_meeting_in_for_test(
            &root,
            &meetings,
            (id, "Active".into()),
            false,
            &notes_lock,
            || Some(serde_json::json!({"protocol":6,"meeting_state":"idle"})),
            &mut refusal,
        )
        .expect("delete should cancel active drain and succeed");
        let drain_res = drain_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        worker.join().unwrap();
        assert!(drain_res.is_ok());
        assert!(saw_cancel.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(refusal, None);
        assert!(!folder.join("english-summary.json").exists());
        core::meeting_delete::Storage::new(&meetings, &root)
            .unwrap()
            .restore(&txn)
            .unwrap();
        assert!(!folder.join("english-summary.json").exists());
        let restored = read(&root, id).unwrap().unwrap();
        assert!(matches!(
            restored.state,
            JobState::BackendError {
                next_try_ms: None,
                exit: None
            }
        ));
        assert!(restored.active_attempt.is_none());
        enqueue_in(&root, &meetings, id, Some(Request::MakeNotes), &settings).unwrap();
        let retried = read(&root, id).unwrap().unwrap();
        assert_eq!(retried.state, JobState::Queued);
    }

    #[test]
    fn unreadable_cancel_signal_fails_closed_and_does_not_publish() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let id = "100-1";
        fs::create_dir_all(jobs(&root)).unwrap();
        let settings = NotesSettings::default();
        let mut job = Job::new(Some(Request::MakeNotes), &settings);
        let attempt = attempt::Attempt::start(&root, id, &job).unwrap().unwrap();
        attempt.identity().corrupt_signal_for_test(&root).unwrap();
        {
            let _guard = attempt.enter();
            assert!(attempt::cancel_requested());
        }
        assert!(attempt_cancelled(&root, id, &mut job, Some(&attempt)).unwrap());
        assert!(matches!(
            job.state,
            JobState::BackendError {
                next_try_ms: None,
                exit: None
            }
        ));
        assert!(job.active_attempt.is_none());
    }

    #[test]
    fn normal_running_job_is_not_cancelled_in_fresh_or_existing_controls_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let id = "100-1";
        fs::create_dir_all(jobs(&root)).unwrap();
        let settings = NotesSettings::default();
        let job = Job::new(Some(Request::MakeNotes), &settings);
        let attempt = attempt::Attempt::start(&root, id, &job).unwrap().unwrap();
        assert!(!attempt.identity().cancelled(&root).unwrap());
        {
            let _guard = attempt.enter();
            assert!(!attempt::cancel_requested());
        }
        fs::create_dir_all(root.join("local/notes-controls")).unwrap();
        assert!(!attempt.identity().cancelled(&root).unwrap());
        {
            let _guard = attempt.enter();
            assert!(!attempt::cancel_requested());
        }
    }

    #[test]
    fn cancel_after_publication_keeps_summary_and_marks_tasks_failed() {
        struct CancelOnTasks {
            root: PathBuf,
            id: String,
            saw_tasks_prompt: std::sync::Arc<std::sync::atomic::AtomicBool>,
            cancelled_ok: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl Run for CancelOnTasks {
            fn installed(&self, _: Helper) -> bool {
                true
            }
            fn run(
                &mut self,
                _: Helper,
                _: &str,
                prompt: String,
                _: std::time::Duration,
            ) -> Result<String, Failure> {
                if prompt.contains("<transcript>") {
                    return Ok("Quick title".into());
                }
                if prompt.contains("## Known projects") {
                    self.saw_tasks_prompt
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    let active = attempt::active(&self.root, &self.id).unwrap().unwrap();
                    let ok = attempt::request_cancel(&self.root, &active).unwrap();
                    self.cancelled_ok
                        .store(ok, std::sync::atomic::Ordering::SeqCst);
                    return Ok(
                        r#"{"meeting_project":null,"tasks":[{"i":0,"project":"Delivery","new":true}]}"#
                            .into(),
                    );
                }
                Ok(serde_json::json!({
                    "title": "Plan the delivery",
                    "context": [],
                    "topics": [],
                    "todo": [{"ref": "t1", "title": "Send the report", "description": "Share final figures.", "owner": "You", "at": ["00:00:01"]}],
                    "to_settle": []
                })
                .to_string())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let meetings = dir.path().join("meetings");
        let id = "100-1";
        let folder = meetings.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "status": "complete",
                "title": "Published",
                "created_at_ms": 1_793_946_600_000_i64,
                "duration_ms": 300_000
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({
                "start_ms": 1000,
                "end_ms": 2000,
                "source": "microphone",
                "text": format!("hello world {}", vec!["synthetic"; 25].join(" "))
            })
            .to_string(),
        )
        .unwrap();
        let settings = NotesSettings {
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        };
        let mut config_json = serde_json::to_value(core::Config::default()).unwrap();
        config_json["notes"] = serde_json::to_value(&settings).unwrap();
        store_io::write(&root.join("config.json"), &config_json).unwrap();
        enqueue_in(&root, &meetings, id, Some(Request::MakeNotes), &settings).unwrap();
        let saw_tasks_prompt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled_ok = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut runner = CancelOnTasks {
            root: root.clone(),
            id: id.into(),
            saw_tasks_prompt: saw_tasks_prompt.clone(),
            cancelled_ok: cancelled_ok.clone(),
        };
        drain(&root, &meetings, &mut runner, || Ok(settings.clone())).unwrap();
        let saved = read(&root, id).unwrap().unwrap();
        assert!(
            saw_tasks_prompt.load(std::sync::atomic::Ordering::SeqCst),
            "tasks prompt never arrived; saved.message={:?}",
            saved.message
        );
        assert!(
            cancelled_ok.load(std::sync::atomic::Ordering::SeqCst),
            "request_cancel returned false; saved.message={:?}",
            saved.message
        );
        assert!(folder.join("english-summary.json").is_file());
        assert!(!folder.join("tasks.json").exists());
        assert!(matches!(
            saved.state,
            JobState::Done {
                tasks_failed: true,
                ..
            }
        ));
        assert_eq!(saved.message, "done; task sorting stopped");
        assert!(saved.active_attempt.is_none());
    }

    #[test]
    fn title_worker_thread_sees_cancel_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let id = "100-1";
        fs::create_dir_all(jobs(&root)).unwrap();
        let settings = NotesSettings::default();
        let mut job = Job::new(Some(Request::MakeNotes), &settings);
        let attempt = attempt::Attempt::start(&root, id, &job).unwrap().unwrap();
        job.active_attempt = Some(attempt.identity().clone());
        store_io::write(&job_path(&root, id), &job).unwrap();
        let _job_lock =
            core::meeting_delete::MeetingClaim::lock(&jobs(&root).join(format!("{id}.lock")))
                .unwrap();
        let _guard = attempt.enter();
        let (started_tx, started_rx) = mpsc::channel();
        let saw_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_cancel_w = saw_cancel.clone();
        let handle = attempt::spawn_with_cancel(move || {
            let _ = started_tx.send(());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !attempt::cancel_requested() {
                if std::time::Instant::now() >= deadline {
                    return;
                }
                std::thread::yield_now();
            }
            saw_cancel_w.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        assert!(attempt::request_cancel(&root, attempt.identity()).unwrap());
        handle.join().unwrap();
        assert!(saw_cancel.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn redo_tasks_cancel_during_extract_preserves_old_summary_and_tasks() {
        struct CancelOnRedoExtract {
            root: PathBuf,
            id: String,
            reached: std::sync::Arc<std::sync::atomic::AtomicBool>,
            cancelled_ok: std::sync::Arc<std::sync::atomic::AtomicBool>,
            guard_saw_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl Run for CancelOnRedoExtract {
            fn installed(&self, _: Helper) -> bool {
                true
            }
            fn run(
                &mut self,
                _: Helper,
                _: &str,
                prompt: String,
                _: std::time::Duration,
            ) -> Result<String, Failure> {
                if prompt.contains("Only redo the tasks") {
                    self.reached
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    let active = attempt::active(&self.root, &self.id).unwrap().unwrap();
                    let ok = attempt::request_cancel(&self.root, &active).unwrap();
                    self.cancelled_ok
                        .store(ok, std::sync::atomic::Ordering::SeqCst);
                    if ok {
                        self.guard_saw_cancel.store(
                            attempt::cancel_requested(),
                            std::sync::atomic::Ordering::SeqCst,
                        );
                    }
                    return Ok(r#"{"todo":[{"ref":"t2","title":"New task","description":"New.","owner":"You","at":["00:00:01"]}]}"#.into());
                }
                panic!("unexpected prompt: {prompt}");
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let meetings = dir.path().join("meetings");
        let id = "100-1";
        let folder = meetings.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "status": "complete",
                "title": "Redo meeting",
                "created_at_ms": 1_793_946_600_000_i64,
                "duration_ms": 300_000
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({
                "start_ms": 1000,
                "end_ms": 2000,
                "source": "microphone",
                "text": format!("hello world {}", vec!["synthetic"; 25].join(" "))
            })
            .to_string(),
        )
        .unwrap();
        let old_summary = serde_json::json!({
            "title": "Old notes",
            "context": [],
            "topics": [],
            "todo": [{"ref": "t1", "title": "Old task", "description": "Old.", "owner": "You", "at": ["00:00:01"]}],
            "to_settle": []
        })
        .to_string();
        let old_tasks = r#"{"meeting_project":null,"tasks":[{"i":0,"project":"Old"}]}"#;
        fs::write(folder.join("english-summary.json"), &old_summary).unwrap();
        fs::write(folder.join("tasks.json"), old_tasks).unwrap();
        let settings = NotesSettings {
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        };
        let mut config_json = serde_json::to_value(core::Config::default()).unwrap();
        config_json["notes"] = serde_json::to_value(&settings).unwrap();
        store_io::write(&root.join("config.json"), &config_json).unwrap();
        enqueue_in(&root, &meetings, id, Some(Request::RedoTasks), &settings).unwrap();
        let reached = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled_ok = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard_saw_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut runner = CancelOnRedoExtract {
            root: root.clone(),
            id: id.into(),
            reached: reached.clone(),
            cancelled_ok: cancelled_ok.clone(),
            guard_saw_cancel: guard_saw_cancel.clone(),
        };
        drain(&root, &meetings, &mut runner, || Ok(settings.clone())).unwrap();
        assert!(reached.load(std::sync::atomic::Ordering::SeqCst));
        assert!(cancelled_ok.load(std::sync::atomic::Ordering::SeqCst));
        assert!(guard_saw_cancel.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            fs::read_to_string(folder.join("english-summary.json")).unwrap(),
            old_summary
        );
        assert_eq!(
            fs::read_to_string(folder.join("tasks.json")).unwrap(),
            old_tasks
        );
        let saved = read(&root, id).unwrap().unwrap();
        assert!(matches!(
            saved.state,
            JobState::BackendError {
                next_try_ms: None,
                exit: None
            }
        ));
        assert!(saved.active_attempt.is_none());
    }

    #[test]
    fn redo_tasks_cancel_during_sorting_keeps_new_tasks_and_marks_tasks_failed() {
        struct CancelOnRedoSort {
            root: PathBuf,
            id: String,
            saw_sort: std::sync::Arc<std::sync::atomic::AtomicBool>,
            cancelled_ok: std::sync::Arc<std::sync::atomic::AtomicBool>,
            guard_saw_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl Run for CancelOnRedoSort {
            fn installed(&self, _: Helper) -> bool {
                true
            }
            fn run(
                &mut self,
                _: Helper,
                _: &str,
                prompt: String,
                _: std::time::Duration,
            ) -> Result<String, Failure> {
                if prompt.contains("Only redo the tasks") {
                    return Ok(r#"{"todo":[{"ref":"t2","title":"New task","description":"New.","owner":"You","at":["00:00:01"]}]}"#.into());
                }
                if prompt.contains("## Known projects") {
                    self.saw_sort
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    let active = attempt::active(&self.root, &self.id).unwrap().unwrap();
                    let ok = attempt::request_cancel(&self.root, &active).unwrap();
                    self.cancelled_ok
                        .store(ok, std::sync::atomic::Ordering::SeqCst);
                    if ok {
                        self.guard_saw_cancel.store(
                            attempt::cancel_requested(),
                            std::sync::atomic::Ordering::SeqCst,
                        );
                    }
                    return Ok(
                        r#"{"meeting_project":null,"tasks":[{"i":0,"project":"New","new":true}]}"#
                            .into(),
                    );
                }
                panic!("unexpected prompt: {prompt}");
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("state");
        let meetings = dir.path().join("meetings");
        let id = "100-1";
        let folder = meetings.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "status": "complete",
                "title": "Redo meeting",
                "created_at_ms": 1_793_946_600_000_i64,
                "duration_ms": 300_000
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({
                "start_ms": 1000,
                "end_ms": 2000,
                "source": "microphone",
                "text": format!("hello world {}", vec!["synthetic"; 25].join(" "))
            })
            .to_string(),
        )
        .unwrap();
        let old_summary = serde_json::json!({
            "title": "Old notes",
            "context": [],
            "topics": [],
            "todo": [{"ref": "t1", "title": "Old task", "description": "Old.", "owner": "You", "at": ["00:00:01"]}],
            "to_settle": []
        })
        .to_string();
        let old_projects = r#"{"meeting_project":null,"tasks":[{"i":0,"project":"Old"}]}"#;
        fs::write(folder.join("english-summary.json"), &old_summary).unwrap();
        fs::write(folder.join("tasks.json"), old_projects).unwrap();
        let settings = NotesSettings {
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..Default::default()
        };
        let mut config_json = serde_json::to_value(core::Config::default()).unwrap();
        config_json["notes"] = serde_json::to_value(&settings).unwrap();
        store_io::write(&root.join("config.json"), &config_json).unwrap();
        enqueue_in(&root, &meetings, id, Some(Request::RedoTasks), &settings).unwrap();
        let saw_sort = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled_ok = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard_saw_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut runner = CancelOnRedoSort {
            root: root.clone(),
            id: id.into(),
            saw_sort: saw_sort.clone(),
            cancelled_ok: cancelled_ok.clone(),
            guard_saw_cancel: guard_saw_cancel.clone(),
        };
        drain(&root, &meetings, &mut runner, || Ok(settings.clone())).unwrap();
        assert!(saw_sort.load(std::sync::atomic::Ordering::SeqCst));
        assert!(cancelled_ok.load(std::sync::atomic::Ordering::SeqCst));
        assert!(guard_saw_cancel.load(std::sync::atomic::Ordering::SeqCst));
        let updated = fs::read_to_string(folder.join("english-summary.json")).unwrap();
        assert!(updated.contains("New task"));
        assert_eq!(
            fs::read_to_string(folder.join("tasks.json")).unwrap(),
            old_projects
        );
        let saved = read(&root, id).unwrap().unwrap();
        assert!(matches!(
            saved.state,
            JobState::Done {
                tasks_failed: true,
                ..
            }
        ));
        assert_eq!(saved.message, "done; task sorting stopped");
        assert!(saved.active_attempt.is_none());
    }
}
