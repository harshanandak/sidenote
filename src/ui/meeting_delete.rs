use super::{Event, State, nav, roles, theme::Palette, widgets};
use chrono::{DateTime, Local, TimeDelta, Utc};
use rune::{El, ScrollSpec, Tx, col, row};
use sidenote::core::{
    self, Meeting,
    meeting_delete::{
        DeleteError, DeleteStage, Eligibility, Phase, Receipt, Storage, busy, is_linked_path,
    },
    meeting_parts,
};
use std::{borrow::Cow, cmp::Reverse, io, path::Path, time::Duration};

const RETENTION: TimeDelta = TimeDelta::days(30);
const UNDO_FOR: Duration = Duration::from_secs(8);
const RECYCLE_DIR: &str = "local/deleted-meetings";
const DELETING: &str = "Deleting…";
const NO_SPEECH_DISCARDED: &str = "No speech heard. Meeting moved to Deleted notes";
const NO_SPEECH_KEPT: &str = "No speech heard. The meeting was kept";
const DELETED: &str = "Meeting deleted";
const SAVED_DELETED: &str = "Meeting moved to Deleted notes";
const RESTORING: &str = "Restoring\u{2026}";
const RESTORE_UNFINISHED: &str = "This restore will finish when you reopen Sidenote.";
const RESTORE_REFUSED: &str = "Could not restore this meeting. It may have expired or be in use.";
const INCOMPLETE_LIST: &str = "Some deleted meetings could not be read.";

enum Dialog {
    Confirm {
        id: String,
        title: String,
        trigger: String,
    },
    Chat {
        id: String,
        title: String,
        trigger: String,
        /// The window's clock when it opened. See `confirm_chat_delete`.
        opened: f64,
    },
    Deleted {
        rows: Vec<(String, Receipt)>,
        incomplete: bool,
    },
}

type Position = (nav::Page, bool, nav::Filter);

pub(crate) enum RecycleResult {
    Deleted(String),
    Restored(Option<Box<Meeting>>),
    Failed {
        refresh: bool,
        message: Cow<'static, str>,
    },
}

struct Pending {
    label: &'static str,
    target: Option<String>,
    position: Option<Position>,
    /// Sidenote discarded a recording with no speech; nobody pressed Delete.
    no_speech: bool,
    result: Option<RecycleResult>,
}

fn worker_failed(deleting: bool, error: Option<&io::Error>) -> RecycleResult {
    if deleting {
        if let Some(error) = error {
            log_delete("worker_spawn", Some(error), Some(false), "");
        } else {
            log_delete("worker_panic", None, None, "");
        }
    }
    RecycleResult::Failed {
        refresh: true,
        message: "Sidenote could not finish. Reopen Sidenote to recover any unfinished changes."
            .into(),
    }
}

#[derive(Default)]
pub(super) struct DeleteUi {
    dialog: Option<Dialog>,
    error: Option<Cow<'static, str>>,
    pub(super) undo: Option<String>,
    generation: u64,
    pending: Option<Pending>,
    /// The stopped meeting to discard once its recording has settled.
    no_speech: Option<String>,
    #[cfg(test)]
    enabled_in_fixture: bool,
    /// The next worker waits here before it starts, so before it contacts Hex.
    #[cfg(test)]
    hold: Option<std::sync::mpsc::Receiver<()>>,
}

fn storage(root: &Path) -> io::Result<Storage> {
    Storage::new(&core::meetings_dir(), root)
}

impl DeleteUi {
    /// A delete dialog is waiting for an answer.
    pub(super) fn asking(&self) -> bool {
        self.dialog.is_some()
    }
}

pub(super) fn maintain(root: &Path) -> io::Result<()> {
    if !root.join(RECYCLE_DIR).try_exists()? {
        return Ok(());
    }
    let store = storage(root)?;
    let now = Utc::now().timestamp_millis();
    let hidden = core::meeting_delete::suppressed_ids(root)?;
    let mut result = Ok(());
    for id in store.transactions()? {
        let maintained = (|| {
            let receipt = store.receipt(&id)?;
            if matches!(receipt.phase, Phase::Deleting | Phase::Restoring)
                || receipt.phase == Phase::Restored && !receipt.ids.is_disjoint(&hidden)
            {
                store.recover(&id)?;
            }
            if matches!(
                receipt.phase,
                Phase::Deleted | Phase::Purging | Phase::Deleting
            ) {
                store.purge(&id, now)?;
            }
            Ok(())
        })();
        result = result.and(maintained);
    }
    result
}

fn remaining_days(receipt: &Receipt) -> u64 {
    let remaining = RETENTION.num_milliseconds()
        - Utc::now()
            .timestamp_millis()
            .saturating_sub(receipt.deleted_ms)
            .max(0);
    (remaining.max(0) as u64).div_ceil(TimeDelta::days(1).num_milliseconds() as u64)
}

fn restore_error(root: &Path, id: &str) -> &'static str {
    let unfinished = storage(root)
        .and_then(|store| store.receipt(id))
        .is_ok_and(|receipt| {
            receipt.phase == Phase::Restoring
                || receipt.phase == Phase::Restored
                    && core::meeting_delete::suppressed_ids(root)
                        .map_or(true, |hidden| !receipt.ids.is_disjoint(&hidden))
        });
    if unfinished {
        RESTORE_UNFINISHED
    } else {
        RESTORE_REFUSED
    }
}

fn reason(error: DeleteError) -> Cow<'static, str> {
    reason_for(error, None)
}

fn reason_for(error: DeleteError, cause: Option<&'static str>) -> Cow<'static, str> {
    match error {
        DeleteError::Refused(Eligibility::Recording) => {
            "A recording is in progress. Stop that recording first, then try again."
        }
        DeleteError::Refused(Eligibility::StatusUnknown) => {
            "The recorder's state could not be read. Check that the recorder is running, then try again."
        }
        DeleteError::Refused(Eligibility::Paused) => "End this paused meeting before deleting it.",
        DeleteError::Refused(Eligibility::Processing) => match cause {
            Some("status_processing" | "manifest_processing") => {
                "This meeting's transcript is still finishing. Try again when it finishes."
            }
            Some("notes_stopping_timeout") => {
                "Notes for this meeting are still stopping. Try again in a moment."
            }
            Some("job_active") => {
                "Background work for this meeting is still running. Try again in a moment."
            }
            Some("final_pending") => {
                "This meeting's notes are still finishing. Try again in a moment."
            }
            Some("notes_lock_unavailable") => {
                "Another notes save is in progress. Try again in a moment."
            }
            Some("settle_pending") => {
                "Task updates for this meeting are still finishing. Try again in a moment."
            }
            _ => "This meeting is still processing. Try again when it finishes.",
        },
        DeleteError::RefusedBusy(failure)
            if cause == Some("notes_stopping_timeout")
                || matches!(failure.stage, DeleteStage::JobState) =>
        {
            "Notes for this meeting are still stopping. Try again in a moment."
        }
        DeleteError::RefusedBusy(_) => {
            "This meeting is still processing. Try again when it finishes."
        }
        DeleteError::Refused(Eligibility::UnsavedNotes) => {
            "Save your notes before deleting this meeting."
        }
        DeleteError::Refused(Eligibility::Peer) => "Delete this meeting on the recording device.",
        DeleteError::Refused(Eligibility::Ready) => "Ready meeting refused. Internal error.",
        DeleteError::Partial { .. } => {
            "Sidenote could not finish deleting this meeting. Reopen Sidenote to recover it."
        }
        DeleteError::Failed(failure) => match failure.source.kind() {
            _ if busy(&failure.source) => "A meeting file is in use. Wait for it to close, then try again.",
            _ if is_linked_path(&failure.source) => {
                "A folder or file this meeting uses is a link to another place, so Sidenote did not delete it. Nothing was removed."
            }
            io::ErrorKind::NotFound => "A required meeting file is missing. Refresh Notes and try again.",
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof => {
                "Sidenote could not verify this meeting's files. Nothing was deleted."
            }
            io::ErrorKind::PermissionDenied => {
                "Sidenote could not access the meeting's files. Check folder permissions and try again."
            }
            io::ErrorKind::CrossesDevices => {
                "The meeting's local files are on different drives and cannot be recycled safely."
            }
            kind => {
                let (stage, step) = failure.stage.details();
                let code = failure.source.raw_os_error().map_or_else(
                    || format!("{kind:?}"),
                    |code| code.to_string(),
                );
                return format!("Sidenote could not {step}. (code: {stage}/{code})").into();
            }
        },
    }.into()
}

fn finish_recycle_attempt(
    result: Result<String, DeleteError>,
    cause: Option<&'static str>,
) -> RecycleResult {
    match result {
        Ok(id) => RecycleResult::Deleted(id),
        Err(error) => {
            if cause.is_none() {
                log_delete_failure(&error);
            }
            RecycleResult::Failed {
                refresh: matches!(error, DeleteError::Partial { .. }),
                message: reason_for(error, cause),
            }
        }
    }
}

fn log_delete_failure(error: &DeleteError) {
    let (failure, partial, details) = match error {
        DeleteError::Refused(_) => return, // The eligibility check already logged its cause.
        DeleteError::RefusedBusy(failure) => {
            let scope = match failure.stage {
                DeleteStage::RecycleLock | DeleteStage::ScriptLock | DeleteStage::Settle => {
                    "global"
                }
                _ => "target",
            };
            let details =
                format!(" origin=core eligibility=processing cause=lock_held target_scope={scope}");
            (failure, false, details)
        }
        DeleteError::Failed(failure) => (failure, false, String::new()),
        DeleteError::Partial { failure, .. } => (failure, true, String::new()),
    };
    log_delete(
        failure.stage.details().0,
        Some(&failure.source),
        Some(partial),
        &details,
    );
}

fn log_delete(stage: &str, error: Option<&io::Error>, partial: Option<bool>, details: &str) {
    let partial = partial.map_or("unknown", |value| if value { "true" } else { "false" });
    let kind = error.map_or_else(|| "none".into(), |e| format!("{:?}", e.kind()));
    let os = error
        .and_then(io::Error::raw_os_error)
        .map_or_else(|| "none".into(), |code| code.to_string());
    sidenote::listener::log(&format!(
        "meeting_delete failed stage={stage} kind={kind} os={os} partial={partial}{details}"
    ));
}

impl State {
    pub(super) fn delete_available(&self) -> bool {
        #[cfg(test)]
        if self.delete_ui.enabled_in_fixture {
            return true;
        }
        self.config.features.enabled(core::Feature::Delete)
    }

    /// Lets tests outside this module see the gated Deleted meetings entry.
    #[cfg(test)]
    pub(super) fn enable_delete_for_tests(&mut self) {
        self.delete_ui.enabled_in_fixture = true;
    }

    fn close_delete_dialog(&mut self) {
        if self.delete_ui.pending.is_none() {
            self.leave_delete_view();
        }
    }

    fn ask_to_delete(&mut self, id: &str, trigger: &str) {
        self.more_menu = None;
        if self.delete_ui.pending.is_some() {
            return;
        }
        self.delete_ui.error = None;
        if let Some(m) = self.delete_target(id) {
            self.delete_ui.dialog = Some(Dialog::Confirm {
                id: id.into(),
                title: m.title.clone(),
                trigger: trigger.into(),
            });
        }
    }

    pub(super) fn ask_to_delete_chat(&mut self, id: &str, title: &str, trigger: &str, tx: &mut Tx) {
        if self.delete_ui.pending.is_some() {
            return;
        }
        self.delete_ui.error = None;
        self.delete_ui.dialog = Some(Dialog::Chat {
            id: id.into(),
            title: title.into(),
            trigger: trigger.into(),
            opened: tx.clock(),
        });
    }

    /// In a small window this button can open right under the pointer, so the second half of a
    /// double-click on Delete is ignored.
    fn confirm_chat_delete(&mut self, tx: &mut Tx) {
        let Some(Dialog::Chat { id, opened, .. }) = &self.delete_ui.dialog else {
            return;
        };
        if tx.press_clicks() > 0 && tx.clock() - opened < tx.double_click_interval() {
            return;
        }
        let id = id.clone();
        self.leave_delete_view();
        self.delete_chat(&id);
    }

    fn delete_target(&self, id: &str) -> Option<Cow<'_, Meeting>> {
        let cached = self.meetings.iter().find(|m| m.id == id);
        if cached.is_some() || self.paused_delete_id() != Some(id) {
            return cached.map(Cow::Borrowed);
        }
        let folder = core::meeting_parts::inputs(&self.store.root).join(id);
        Meeting::load_pending(&folder).ok().map(Cow::Owned)
    }

    pub(super) fn deleting_meeting(&self) -> Option<&str> {
        self.delete_ui.pending.as_ref()?.target.as_deref()
    }

    fn delete_refusal(&self, meeting: &Meeting) -> Option<Cow<'static, str>> {
        use super::live::Phase as LivePhase;
        if let Some(eligibility) = self.live_delete_refusal(meeting) {
            let phase = self.live.as_ref().map(|live| live.phase);
            let (cause, scope) = match eligibility {
                Eligibility::Recording if phase == Some(LivePhase::Starting) => {
                    let scope = self
                        .live
                        .as_ref()
                        .and_then(|live| live.session.as_ref())
                        .map_or("unknown", |session| {
                            if session.id == meeting.id
                                || session.parts.iter().any(|p| p.id == meeting.id)
                            {
                                "target"
                            } else {
                                "other"
                            }
                        });
                    ("pending_start", scope)
                }
                Eligibility::Recording if phase == Some(LivePhase::Paused) => {
                    let cause = if self.pending_recording_start() {
                        "pending_start"
                    } else {
                        "recorder_busy"
                    };
                    (cause, "target")
                }
                Eligibility::Recording => ("recording", "target"),
                Eligibility::StatusUnknown => ("status_unknown", "unknown"),
                Eligibility::Paused => ("paused_session", "target"),
                Eligibility::Processing => ("live_or_transcript_processing", "target"),
                Eligibility::UnsavedNotes => ("unsaved_notes", "target"),
                Eligibility::Peer => ("remote_meeting", "peer"),
                Eligibility::Ready => ("unexpected_refusal", "unknown"),
            };
            core::log_delete_refusal(eligibility, cause, scope, "ui");
            Some(reason(DeleteError::Refused(eligibility)))
        } else if self.edit_busy {
            core::log_delete_refusal(Eligibility::UnsavedNotes, "edit_busy", "global", "ui");
            Some("Wait for your changes to save, then try again.".into())
        } else {
            None
        }
    }

    fn confirm_delete(&mut self) {
        if self.delete_ui.pending.is_some() {
            return;
        }
        let Some(Dialog::Confirm { id, title, .. }) = &self.delete_ui.dialog else {
            return;
        };
        let Some(meeting) = self.delete_target(id).filter(|m| m.title == *title) else {
            self.delete_ui.error =
                Some("This meeting changed. Close this dialog and try again.".into());
            return;
        };
        self.delete_ui.error = self.start_delete(meeting.into_owned()).err();
    }

    fn delete_saved(&mut self, id: &str, trigger: &str, tx: &mut Tx) {
        self.more_menu = None;
        if !self.delete_available() || self.delete_ui.pending.is_some() {
            return;
        }
        let Some(meeting) = self.current().filter(|m| m.id == id) else {
            return;
        };
        if self.saved_delete_needs_confirmation(meeting)
            || self.live_delete_refusal(meeting) == Some(Eligibility::Paused)
        {
            self.ask_to_delete(id, trigger);
            return;
        }
        let meeting = meeting.clone();
        let (message, live_region) = match self.start_delete(meeting) {
            Ok(()) => (DELETING.into(), rune::LiveRegion::Polite),
            Err(message) => (message.into_owned(), rune::LiveRegion::Assertive),
        };
        tx.announce(message.as_str(), live_region);
        self.notice = Some(message);
    }

    fn saved_delete_needs_confirmation(&self, meeting: &Meeting) -> bool {
        if meeting.device.is_some() {
            return false;
        }
        // The recording controls also offer Resume for ended sessions with saved parts.
        let resumable = |session: &meeting_parts::Meeting| {
            session.phase != meeting_parts::Phase::Ended
                || !session.parts.is_empty()
                || session.pending_start_ms.is_some()
        };
        if self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|session| {
                resumable(session)
                    && (session.id == meeting.id
                        || session.parts.iter().any(|p| p.id == meeting.id))
            })
        {
            return true;
        }
        match meeting_parts::read(&self.store.root, &meeting.id) {
            Ok(Some(session)) => resumable(&session),
            Ok(None) => meeting.folder == meeting_parts::inputs(&self.store.root).join(&meeting.id),
            Err(_) => true,
        }
    }

    /// Queues the stopped recording for discard when it holds only silence.
    /// False keeps it, and Stop goes on to write notes as usual.
    pub(super) fn request_no_speech_discard(&mut self, recording: u64) -> bool {
        let eligible = self.hex.recorder_discard_no_speech
            && self.delete_available()
            && self.live_notes.text.trim().is_empty();
        let id = self
            .live
            .as_ref()
            .filter(|live| eligible && live.recording_id == recording)
            .and_then(|live| live.session.as_ref())
            .filter(|session| session.parts.len() == 1)
            .map(|session| session.id.clone());
        let queued = id.is_some();
        self.delete_ui.no_speech = id;
        queued
    }

    /// Moves a queued recording with no speech to Deleted notes once Stop has
    /// fully settled, with the usual Undo. Notes typed meanwhile keep it.
    pub(super) fn discard_no_speech(&mut self, tx: &mut Tx) -> bool {
        let Some(id) = self.delete_ui.no_speech.as_deref() else {
            return false;
        };
        if !self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|session| session.id == id && session.parts.len() == 1)
        {
            self.delete_ui.no_speech = None;
            return false;
        }
        if self.hex_stop_pending()
            || self.hex_record_busy()
            || self.hex_has_finishing(id)
            || self.paused_delete_id() != Some(id)
            || self.delete_ui.pending.is_some()
            || self.delete_ui.dialog.is_some()
            || self.edit_busy
        {
            return false;
        }
        let meeting = self.delete_target(id).map(Cow::into_owned);
        self.delete_ui.no_speech = None;
        let started = self.live_notes.text.trim().is_empty()
            && meeting.is_some_and(|meeting| self.start_delete(meeting).is_ok());
        if let Some(pending) = self.delete_ui.pending.as_mut().filter(|_| started) {
            pending.no_speech = true;
        } else {
            self.show_toast(NO_SPEECH_KEPT, tx);
        }
        true
    }

    fn start_delete(&mut self, meeting: Meeting) -> Result<(), Cow<'static, str>> {
        if let Some(refusal) = self.delete_refusal(&meeting) {
            return Err(refusal);
        }
        if !self.flush_paused_notes_for_delete(&meeting.id) {
            core::log_delete_refusal(
                Eligibility::UnsavedNotes,
                "paused_notes_flush",
                "target",
                "ui",
            );
            return Err(
                "Could not save your latest notes. Try again to save them before deleting.".into(),
            );
        }
        let root = self.store.root.clone();
        let target = Some(meeting.id.clone());
        self.start_recycle(target, move || {
            let (result, cause) = match std::fs::create_dir_all(root)
                .map_err(|source| DeleteStage::Setup.error(source).into())
            {
                Ok(()) => core::recycle_meeting_diagnosed(&meeting, false),
                Err(error) => (Err(error), None),
            };
            finish_recycle_attempt(result, cause)
        });
        Ok(())
    }

    fn recycle_position(&self) -> Position {
        (self.page(), self.on_live(), self.filter.clone())
    }

    pub(super) fn leave_delete_view(&mut self) {
        self.delete_ui.dialog = None;
        self.delete_ui.error = None;
        if self.notice.as_deref() == Some(DELETING) {
            self.notice = None;
        }
        if let Some(pending) = &mut self.delete_ui.pending {
            pending.position = None;
        }
    }

    fn start_recycle(
        &mut self,
        target: Option<String>,
        work: impl FnOnce() -> RecycleResult + Send + std::panic::UnwindSafe + 'static,
    ) {
        let deleting = target.is_some();
        self.delete_ui.generation = self.delete_ui.generation.wrapping_add(1);
        let generation = self.delete_ui.generation;
        self.delete_ui.error = None;
        self.delete_ui.pending = Some(Pending {
            label: if deleting { DELETING } else { RESTORING },
            target,
            position: Some(self.recycle_position()),
            no_speech: false,
            result: None,
        });
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        #[cfg(test)]
        let hold = self.delete_ui.hold.take();
        if let Err(error) = std::thread::Builder::new()
            .name("meeting-recycle".into())
            .spawn(move || {
                #[cfg(test)]
                if let Some(hold) = hold {
                    let _ = hold.recv();
                }
                let result = std::panic::catch_unwind(work)
                    .unwrap_or_else(|_| worker_failed(deleting, None));
                let _ = events.send(Event::MeetingRecycle { generation, result });
                if let Some(waker) = waker {
                    waker();
                }
            })
        {
            self.recycle_finished(generation, worker_failed(deleting, Some(&error)));
        }
    }

    pub(super) fn recycle_finished(&mut self, generation: u64, result: RecycleResult) {
        if generation == self.delete_ui.generation
            && let Some(pending) = &mut self.delete_ui.pending
            && pending.result.is_none()
        {
            pending.result = Some(result);
        }
    }

    pub(super) fn apply_recycle_result(&mut self, tx: &mut Tx) -> bool {
        let Some(pending) = self
            .delete_ui
            .pending
            .as_mut()
            .filter(|p| p.result.is_some())
        else {
            return false;
        };
        let result = pending.result.take().unwrap();
        let position = pending.position.take();
        let no_speech = pending.no_speech;
        let pending_target = pending.target.take();
        self.delete_ui.pending = None;
        let current = position.as_ref() == Some(&self.recycle_position())
            || matches!((&result, &self.delete_ui.dialog),
                (RecycleResult::Failed { .. }, Some(Dialog::Confirm { id, .. }))
                    if pending_target.as_ref() == Some(id));
        let saved_page = pending_target.is_some() && self.delete_ui.dialog.is_none();
        if !current {
            self.leave_delete_view();
        }
        match result {
            RecycleResult::Deleted(id) => {
                let ids = storage(&self.store.root)
                    .and_then(|store| store.receipt(&id))
                    .map(|receipt| receipt.ids)
                    .unwrap_or_else(|_| pending_target.into_iter().collect());
                self.clear_deleted_live(&ids);
                self.leave_delete_view();
                self.remove_deleted_from_catalog(current);
                if no_speech {
                    self.show_toast_for(NO_SPEECH_DISCARDED, UNDO_FOR, tx);
                    self.delete_ui.undo = Some(id);
                } else if current {
                    let message = if saved_page {
                        tx.focus("delete-undo", true);
                        SAVED_DELETED
                    } else {
                        DELETED
                    };
                    self.show_toast_for(message, UNDO_FOR, tx);
                    self.delete_ui.undo = Some(id);
                } else if self.delete_ui.undo.take().is_some() {
                    self.toast.take_if(|(text, _)| {
                        matches!(text.as_str(), DELETED | SAVED_DELETED | NO_SPEECH_DISCARDED)
                    });
                }
            }
            RecycleResult::Restored(meeting) => {
                self.leave_delete_view();
                let restored = meeting.map(|meeting| {
                    let id = meeting.id.clone();
                    if !self.meetings.iter().any(|m| m.id == id) {
                        self.meetings.push(*meeting);
                        self.meetings.sort_by_key(|m| Reverse(m.started));
                    }
                    id
                });
                self.update_after_recycle();
                if current {
                    if let Some(id) = restored {
                        self.select(&id, tx);
                    }
                    self.show_toast("Meeting restored", tx);
                }
            }
            RecycleResult::Failed { refresh, message } => {
                if refresh {
                    self.remove_deleted_from_catalog(current);
                }
                if no_speech {
                    self.show_toast(message, tx);
                } else if current && saved_page {
                    tx.announce(message.as_ref(), rune::LiveRegion::Assertive);
                    if self.current().is_some() {
                        self.notice = Some(message.into_owned());
                    } else {
                        self.show_toast(message, tx);
                    }
                } else if current {
                    if self.delete_ui.dialog.is_none() {
                        self.open_deleted();
                    }
                    self.delete_ui.error = Some(message);
                }
            }
        }
        true
    }

    fn remove_deleted_from_catalog(&mut self, current: bool) {
        let hidden = core::meeting_delete::suppressed_ids(&self.store.root);
        // An unreadable suppression catalog fails closed, matching refresh admission.
        self.meetings
            .retain(|m| hidden.as_ref().is_ok_and(|ids| !ids.contains(&m.id)));
        let keep = |t: &core::TaskItem| {
            t.manual
                || hidden
                    .as_ref()
                    .is_ok_and(|ids| !ids.contains(&t.meeting_id))
        };
        self.tasks.all.retain(keep);
        self.tasks.items.retain(keep);
        self.tasks.items_changed();
        for id in hidden.iter().flatten() {
            self.drop_unsaved_answer(id);
        }
        if self.selected.is_some() && self.current().is_none() {
            if current {
                self.reset_navigation();
            } else {
                self.selected = None;
                self.saved = Default::default();
            }
        }
        self.update_after_recycle();
    }

    fn update_after_recycle(&mut self) {
        let visibility = *core::meeting_delete::read_visibility();
        self.cancel_stale_asks(visibility);
        self.chats.cancel_visibility_stale_run(visibility);
        self.rebuild_nav();
        self.refresh_list();
        self.rebuild_tasks();
        if self.finder.is_some() {
            self.finder_changed();
        }
        self.request_refresh();
    }

    pub(super) fn open_deleted(&mut self) {
        if self.delete_ui.pending.is_some() {
            return;
        }
        let root = &self.store.root;
        let result = (|| -> io::Result<_> {
            if !root.join(RECYCLE_DIR).try_exists()? {
                return Ok((Vec::new(), false));
            }
            let store = storage(root)?;
            let mut rows = Vec::new();
            let mut incomplete = false;
            for id in store.transactions()? {
                match store.receipt(&id) {
                    Ok(receipt) if receipt.phase == Phase::Deleted => rows.push((id, receipt)),
                    Ok(_) => (),
                    Err(_) => incomplete = true,
                }
            }
            rows.sort_by_key(|(_, receipt)| Reverse(receipt.deleted_ms));
            Ok((rows, incomplete))
        })();
        self.delete_ui.error = result
            .as_ref()
            .err()
            .map(|_| "Could not read deleted meetings.".into());
        let (rows, incomplete) = result.unwrap_or_default();
        self.delete_ui.dialog = Some(Dialog::Deleted { rows, incomplete });
    }

    fn restore_deleted(&mut self, id: &str) {
        if self.delete_ui.pending.is_some() {
            return;
        }
        let id = id.to_owned();
        let root = self.store.root.clone();
        self.start_recycle(None, move || {
            let result = (|| {
                let store = storage(&root)?;
                let receipt = store.receipt(&id)?;
                if remaining_days(&receipt) == 0 {
                    return Err(io::Error::other("Restore period ended"));
                }
                store.restore(&id)?;
                let (meetings, _) =
                    core::scan_catalog(&root, &core::meetings_dir(), &core::peers_dir());
                Ok(meetings
                    .into_iter()
                    .find(|m| receipt.ids.contains(&m.id))
                    .map(Box::new))
            })();
            match result {
                Ok(meeting) => RecycleResult::Restored(meeting),
                Err(_) => RecycleResult::Failed {
                    refresh: false,
                    message: restore_error(&root, &id).into(),
                },
            }
        });
    }
}

pub(super) fn end_row(s: &State, id: &str, p: Palette) -> Option<El> {
    let target = s.delete_target(id)?;
    if target.device.is_some() {
        return None;
    }
    let session = meeting_parts::read(&s.store.root, id).ok()?;
    let detached = s.live_delete_refusal(&target) == Some(Eligibility::Paused);
    if !detached
        && !session.as_ref().is_some_and(|m| {
            m.phase == meeting_parts::Phase::Paused && m.pending_start_ms.is_none()
        })
    {
        return None;
    }
    let target_id = id.to_owned();
    Some(
        widgets::menu_row("End meeting", p, None, None, None)
            .key("end-meeting")
            .on_press(move |s: &mut State| {
                s.more_menu = None;
                let id = &target_id;
                let Some(target) = s.delete_target(id) else {
                    return;
                };
                let refusal = s.live_delete_refusal(&target);
                let orphan = detached && refusal == Some(Eligibility::Paused);
                if s.delete_ui.pending.is_some()
                    || (refusal.is_some() && !orphan)
                    || s.hex_record_busy()
                    || s.pending_recording_start()
                    || s.native_recording_active()
                    || s.hex_recording()
                    || !s.flush_paused_notes_for_delete(id)
                {
                    s.notice =
                        Some("Wait for recording and saving to finish, then try again.".into());
                    return;
                }
                let ended = match &session {
                    Some(m) if m.phase == meeting_parts::Phase::Paused => {
                        match storage(&s.store.root)
                            .and_then(|store| store.end_paused(id, &m.parts))
                        {
                            Ok(ended) => Some(ended),
                            Err(_) => {
                                s.notice = Some(
                                    "Could not end this meeting. Refresh Notes and try again."
                                        .into(),
                                );
                                return;
                            }
                        }
                    }
                    None if orphan => None,
                    _ => return,
                };
                if orphan {
                    s.live = None;
                    s.live_open = false;
                    s.live_notes = Default::default();
                } else if let Some(live) = s.live.as_mut()
                    && live.session.as_ref().is_some_and(|m| &m.id == id)
                {
                    live.session = ended;
                }
                s.request_refresh();
                s.notice = Some("Meeting ended. Audio and notes are kept.".into());
            }),
    )
}

pub(super) fn menu_row(id: &str, trigger: &str, p: Palette) -> El {
    let (id, trigger) = (id.to_owned(), trigger.to_owned());
    let p = Palette { ink: p.danger, ..p };
    widgets::menu_row("Delete meeting", p, None, None, None)
        .key("delete-meeting")
        .on_press(move |s: &mut State| s.ask_to_delete(&id, &trigger))
}

pub(super) fn saved_menu_row(s: &State, id: &str, trigger: &str, p: Palette) -> El {
    let detail = if s.delete_available() {
        s.delete_ui.pending.as_ref().map(|pending| pending.label)
    } else {
        Some("Deleting meetings is unavailable on this device")
    };
    let p = Palette { ink: p.danger, ..p };
    let row = widgets::menu_row("Delete meeting", p, detail, None, None).key("delete-meeting");
    if detail.is_some() {
        row.disabled(true).focusable(false).layer_opacity(0.5)
    } else {
        let (id, trigger) = (id.to_owned(), trigger.to_owned());
        row.on_press(move |s: &mut State, tx: &mut rune::Tx| s.delete_saved(&id, &trigger, tx))
    }
}

pub(super) fn undo_button(s: &State, id: &str, p: Palette) -> El {
    let id = id.to_owned();
    let pending = s.delete_ui.pending.as_ref().map(|p| p.label);
    widgets::action(
        if pending == Some(RESTORING) {
            RESTORING
        } else {
            "Undo"
        },
        p,
    )
    .key("delete-undo")
    .disabled(pending.is_some())
    .on_press(move |s: &mut State| s.restore_deleted(&id))
}

fn confirm_body(
    content: El,
    title: &str,
    lines: [&str; 2],
    confirm: El,
    busy: bool,
    p: Palette,
) -> El {
    let [effect, kept] = lines;
    content
        .child(roles::SECTION.wrap(format!("Delete {title}?"), p.ink))
        .child(roles::READ.wrap(effect, p.body))
        .child(roles::SMALL.wrap(kept, p.soft))
        .child(
            row()
                .gap(8.0)
                .justify_end()
                .child(
                    widgets::quiet_button("Cancel", "delete-cancel", p)
                        .disabled(busy)
                        .on_press(State::close_delete_dialog),
                )
                .child(confirm),
        )
}

pub(super) fn overlay(s: &State, p: Palette, layer: &mut Vec<El>) {
    let Some(dialog) = &s.delete_ui.dialog else {
        return;
    };
    let close = State::close_delete_dialog;
    let pending = s.delete_ui.pending.as_ref().map(|p| p.label);
    let content = col().gap(12.0);
    let (label, trigger, content) = match dialog {
        Dialog::Confirm { title, trigger, .. } => (
            "Delete meeting",
            trigger.as_str(),
            confirm_body(
                content,
                title,
                [
                    "This meeting will leave Notes, search, tasks and Ask on this device. You can restore it for 30 days from Deleted notes. Folder sync may affect copies on other devices.",
                    "Original recordings, exports, earlier Ask answers, daily-check history and accepted memory are kept.",
                ],
                widgets::row_button(
                    pending.unwrap_or("Delete meeting"),
                    "delete-confirm",
                    widgets::ButtonRole::Destructive,
                    p,
                )
                .disabled(pending.is_some())
                .on_press(State::confirm_delete),
                pending.is_some(),
                p,
            ),
        ),
        Dialog::Chat { title, trigger, .. } => (
            "Delete chat",
            trigger.as_str(),
            confirm_body(
                content,
                title,
                [
                    "This chat will leave Chats, and you can't restore it. Folder sync may affect copies on other devices.",
                    "Your notes, recordings and tasks are kept.",
                ],
                widgets::row_button(
                    "Delete chat",
                    "delete-confirm",
                    widgets::ButtonRole::Destructive,
                    p,
                )
                .on_press(State::confirm_chat_delete),
                false,
                p,
            ),
        ),
        Dialog::Deleted { rows, incomplete } => (
            "Deleted notes",
            // The title More button outlives the menu, so focus returns there on close
            // (old: the removed quiet button's key).
            "meetings-title-more",
            content
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(roles::SECTION.wrap("Deleted notes", p.ink).grow(1.0))
                        .child(
                            widgets::quiet_button("Close", "deleted-close", p)
                                .disabled(pending.is_some())
                                .on_press(close),
                        ),
                )
                .children(pending.map(|label| roles::SMALL.wrap(label, p.soft).role("status")))
                .children(
                    (rows.is_empty() && !incomplete && s.delete_ui.error.is_none())
                        .then(|| roles::SMALL.wrap("No deleted notes.", p.soft)),
                )
                .child(
                    col()
                        .gap(8.0)
                        .max_h(420.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .children(rows.iter().map(|(id, receipt)| {
                            let date = DateTime::from_timestamp_millis(receipt.deleted_ms)
                                .map(|date| {
                                    date.with_timezone(&Local).format("%-d %b %Y").to_string()
                                })
                                .unwrap_or_default();
                            let days = remaining_days(receipt);
                            let id = id.clone();
                            row()
                                .gap(12.0)
                                .items_center()
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .child(roles::TITLE.wrap(&receipt.title, p.ink))
                                        .child(roles::META.wrap(
                                            format!(
                                                "Deleted {date} | {days} {} left",
                                                if days == 1 { "day" } else { "days" }
                                            ),
                                            p.soft,
                                        )),
                                )
                                .child(
                                    widgets::quiet_button("Restore", &format!("restore-{id}"), p)
                                        .disabled(days == 0 || pending.is_some())
                                        .on_press(move |s: &mut State| s.restore_deleted(&id)),
                                )
                        })),
                )
                .children(
                    incomplete.then(|| roles::SMALL.wrap(INCOMPLETE_LIST, p.warn).role("status")),
                ),
        ),
    };
    layer.push(rune_kit::scrim("meeting-delete-scrim", close).fill(p.scrim));
    layer.push(
        col()
            .key("meeting-delete-overlay")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .px(16.0)
            .items_center()
            .justify_center()
            .child(
                content
                    .key("meeting-delete-dialog")
                    .role("dialog")
                    .label(label)
                    .focus_group()
                    .focus_return(trigger)
                    .modal(true, close)
                    .w_full()
                    .max_w(480.0)
                    .padding(16.0)
                    .radius(12.0)
                    .fill(p.raised)
                    .border(1.0, p.line)
                    .shadow(12.0, 40.0, p.shadow)
                    .children(s.delete_ui.error.as_deref().map(|error| {
                        roles::SMALL
                            .wrap(error, p.danger)
                            .key("meeting-delete-error")
                            .role("alert")
                    })),
            ),
    );
}

#[cfg(test)]
mod paused_tests;

#[cfg(test)]
mod immediate_tests;

#[cfg(all(test, feature = "tear-model"))]
mod tear_model_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Event, live, refresh, theme, view};
    use rune::{Env, Runtime, text::TextSystem};
    use serde_json::json;
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::{Ipv4Addr, TcpListener},
        process::Command,
        thread::{self, JoinHandle},
        time::Instant,
    };

    const TITLE: &str = "Synthetic workshop";
    const FLAG: &str = "SIDENOTE_DELETE_UI_CASE";

    pub(super) fn in_parent(name: &str) -> bool {
        if std::env::var(FLAG).ok().as_deref() == Some(name) {
            return false;
        }
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(FLAG, name)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name}:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        true
    }

    pub(super) fn write(path: &Path, value: serde_json::Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    }

    pub(super) fn fixture() -> (String, Runtime<State>) {
        crate::test_paths::isolate();
        fs::create_dir_all(core::state_dir()).unwrap();
        let now = Utc::now().timestamp_millis();
        let id = write_meeting(now, TITLE);
        (id, runtime(State::new()))
    }

    pub(super) fn write_meeting(now: i64, title: &str) -> String {
        let id = format!("{now}-1");
        let folder = core::meetings_dir().join(&id);
        write(
            &folder.join("manifest.json"),
            json!({
                "id": id, "status": "complete", "created_at_ms": now, "duration_ms": 600_000
            }),
        );
        write(
            &folder.join("english-summary.json"),
            json!({
                "title": title, "todo": [{"task": "Publish the agenda", "owner": "You"}]
            }),
        );
        fs::write(folder.join("notes.md"), "A synthetic note").unwrap();
        id
    }

    pub(super) fn runtime(mut state: State) -> Runtime<State> {
        state.go_meetings();
        state.delete_ui.enabled_in_fixture = true;
        wait_tasks(&mut state);
        let mut rt = Runtime::with_text(
            state,
            view,
            (1334.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn wait_tasks(state: &mut State) {
        while state.areas.refresh_pending {
            let event = state.events_rx.recv().unwrap();
            state.apply_event(event);
        }
    }

    pub(super) fn next_recycle_event(state: &mut State) -> Event {
        loop {
            let event = state.events_rx.recv().unwrap();
            if matches!(event, Event::MeetingRecycle { .. }) {
                return event;
            }
            state.apply_event(event);
        }
    }

    fn poll_recycle_event(rt: &mut Runtime<State>, event: Event) {
        assert!(rt.state.events_tx.send(event).is_ok());
        rt.poll = Some(crate::ui::poll);
        rt.settle_all();
        rt.frame(0.0);
        rt.poll = None;
    }

    pub(super) fn apply_recycle_event(rt: &mut Runtime<State>, event: Event) {
        poll_recycle_event(rt, event);
        assert!(
            rt.state.delete_ui.pending.is_none(),
            "the app poll must apply a completed recycle operation"
        );
    }

    pub(super) fn wait_recycle(rt: &mut Runtime<State>) {
        if rt.state.delete_ui.pending.is_some() {
            let event = next_recycle_event(&mut rt.state);
            apply_recycle_event(rt, event);
        }
    }

    pub(super) fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    pub(super) fn settle(rt: &mut Runtime<State>) {
        rt.settle_all();
        rt.frame(0.0);
        for _ in 0..200 {
            if !rt.elements().iter().any(|e| e.exiting) {
                break;
            }
            rt.frame(0.05);
        }
        rt.settle_all();
        rt.frame(0.0);
    }

    /// Opens the deleted list through the title More menu (old: the removed quiet
    /// Deleted meetings button). The fixture enables deletion, so the gated row shows.
    pub(super) fn open_deleted_from_title(rt: &mut Runtime<State>) {
        tap(rt, "meetings-title-more");
        tap(rt, "meetings-open-deleted");
    }

    fn confirm_from(rt: &mut Runtime<State>, id: &str, scope: &str) {
        tap(rt, &format!("more-{scope}-{id}-button"));
        tap(rt, "delete-meeting");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Delete Synthetic workshop?"))
        );
    }

    // One status reply per confirm, on an OS-assigned port under this test process's roots.
    pub(super) fn hex_status(status: &str, id: &str) -> JoinHandle<()> {
        let body = json!({"status": "status", "version": sidenote::hex_engine::PROTOCOL,
            "meeting": {"state": status, "id": id}});
        hex_replies([("status", body)])
    }

    /// Keeps the next delete pending until the sender fires. No Hex request is open
    /// meanwhile, so the test may take any time without hitting the status timeout.
    pub(super) fn hold_recycle(rt: &mut Runtime<State>) -> std::sync::mpsc::Sender<()> {
        let (release, hold) = std::sync::mpsc::channel();
        rt.state.delete_ui.hold = Some(hold);
        release
    }

    pub(super) fn hex_replies(
        replies: impl IntoIterator<Item = (&'static str, serde_json::Value)> + Send + 'static,
    ) -> JoinHandle<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        write(
            &core::meetings_dir()
                .parent()
                .unwrap()
                .join("local-api.json"),
            json!({
                "port": listener.local_addr().unwrap().port(), "token": "fixture"
            }),
        );
        let reply = move |command: &str, body: serde_json::Value| {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(750)))
                .unwrap();
            let mut request = BufReader::new(&mut stream);
            let mut len = 0;
            loop {
                let mut line = String::new();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    len = value.trim().parse().unwrap();
                }
            }
            let mut body_bytes = vec![0; len];
            request.read_exact(&mut body_bytes).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body_bytes).unwrap()["command"],
                command
            );
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        };
        thread::spawn(move || {
            for (command, body) in replies {
                reply(command, body);
            }
        })
    }

    /// A junction needs no privilege, unlike a Windows symlink, and is the case std misses.
    #[cfg(windows)]
    fn link_folder(link: &Path, target: &Path) {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "could not create the test junction");
    }

    #[cfg(unix)]
    fn link_folder(link: &Path, target: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[test]
    fn linked_meeting_folder_reports_link_message_and_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        let target = root.path().join("target");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&meetings).unwrap();
        fs::create_dir_all(&target).unwrap();
        let id = "100-1";
        let target_manifest = target.join("manifest.json");
        fs::write(&target_manifest, b"{}").unwrap();
        let link = meetings.join(id);
        link_folder(&link, &target);

        let store = Storage::new(&meetings, &state).unwrap();
        let error = store
            .delete(id, TITLE.into(), 0, |_| Ok(Eligibility::Ready), |_| Ok(()))
            .unwrap_err();
        assert!(
            matches!(&error, DeleteError::Failed(failure) if is_linked_path(&failure.source)),
            "expected typed linked-path failure, got {error:?}"
        );
        let message = reason(error);
        assert_eq!(
            message,
            "A folder or file this meeting uses is a link to another place, so Sidenote did not delete it. Nothing was removed."
        );
        assert!(
            !message.contains(&root.path().to_string_lossy().into_owned()),
            "visible message must not leak private paths: {message}"
        );
        assert!(fs::symlink_metadata(&link).is_ok(), "link was removed");
        assert!(target.is_dir(), "target folder was removed");
        assert!(target_manifest.is_file(), "target manifest was removed");
        assert!(store.transactions().unwrap().is_empty());

        let meetings_target = root.path().join("meetings-target");
        let meetings_link = root.path().join("meetings-link");
        fs::create_dir_all(meetings_target.join(id)).unwrap();
        let meetings_target_manifest = meetings_target.join(id).join("manifest.json");
        fs::write(&meetings_target_manifest, b"{}").unwrap();
        link_folder(&meetings_link, &meetings_target);
        let setup_error = Storage::new(&meetings_link, &state)
            .err()
            .expect("linked meetings folder must be refused");
        assert!(
            is_linked_path(&setup_error),
            "expected typed linked-path failure for meetings folder, got {setup_error:?}"
        );
        assert_eq!(
            reason(DeleteError::Failed(DeleteStage::Setup.error(setup_error))),
            "A folder or file this meeting uses is a link to another place, so Sidenote did not delete it. Nothing was removed."
        );
        assert!(
            fs::symlink_metadata(&meetings_link).is_ok(),
            "meetings link was removed"
        );
        assert!(
            meetings_target_manifest.is_file(),
            "meetings target manifest was removed"
        );

        let denied = DeleteError::Failed(
            DeleteStage::PhysicalManifest.error(io::ErrorKind::PermissionDenied.into()),
        );
        assert_eq!(
            reason(denied),
            "Sidenote could not access the meeting's files. Check folder permissions and try again."
        );
    }

    #[test]
    fn delete_reasons_cover_every_refusal_and_failure_class() {
        use Eligibility::*;
        use io::ErrorKind::{PermissionDenied as Denied, *};
        let stage = DeleteStage::HexFingerprint;
        let mut errors = Vec::from(
            [
                Ready,
                Recording,
                StatusUnknown,
                Paused,
                Processing,
                UnsavedNotes,
                Peer,
            ]
            .map(DeleteError::Refused),
        );
        errors.push(stage.error(io::Error::from_raw_os_error(32)).into());
        let kinds = [NotFound, InvalidData, Denied, CrossesDevices, Other];
        errors.extend(kinds.map(|kind| DeleteError::Failed(stage.error(kind.into()))));
        errors.push(DeleteError::Partial {
            transaction: "synthetic".into(),
            failure: stage.error(Other.into()),
        });
        let actual: Vec<_> = errors.into_iter().map(reason).collect();
        let expected = [
            "Ready meeting refused. Internal error.",
            "A recording is in progress. Stop that recording first, then try again.",
            "The recorder's state could not be read. Check that the recorder is running, then try again.",
            "End this paused meeting before deleting it.",
            "This meeting is still processing. Try again when it finishes.",
            "Save your notes before deleting this meeting.",
            "Delete this meeting on the recording device.",
            "A meeting file is in use. Wait for it to close, then try again.",
            "A required meeting file is missing. Refresh Notes and try again.",
            "Sidenote could not verify this meeting's files. Nothing was deleted.",
            "Sidenote could not access the meeting's files. Check folder permissions and try again.",
            "The meeting's local files are on different drives and cannot be recycled safely.",
            "Sidenote could not read the meeting's recording files. (code: hex_fingerprint/Other)",
            "Sidenote could not finish deleting this meeting. Reopen Sidenote to recover it.",
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn failed_delete_logs_one_content_free_diagnostic() {
        if in_parent("failed_delete_logs_one_content_free_diagnostic") {
            return;
        }
        let (id, mut rt) = fixture();
        confirm_from(&mut rt, &id, "row");
        fs::remove_file(core::meetings_dir().join(&id).join("manifest.json")).unwrap();
        let hex = hex_status("idle", &id);
        tap(&mut rt, "delete-confirm");
        wait_recycle(&mut rt);
        hex.join().unwrap();

        let log = fs::read_to_string(core::log_path()).unwrap();
        let diagnostic =
            "meeting_delete failed stage=physical_manifest kind=NotFound os=2 partial=false";
        let lines: Vec<_> = log
            .lines()
            .filter(|line| line.contains("meeting_delete failed "))
            .collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].ends_with(diagnostic) && !lines[0].contains(TITLE));
    }

    #[test]
    fn failed_workers_log_only_delete_diagnostics() {
        if in_parent("failed_workers_log_only_delete_diagnostics") {
            return;
        }
        let (_, mut rt) = fixture();
        let sharing = io::Error::from_raw_os_error(32);
        let contention = format!(
            "stage=writer_claims kind={:?} os=32 partial=false origin=core eligibility=processing cause=lock_held target_scope=target",
            sharing.kind()
        );
        let refusal = DeleteError::RefusedBusy(DeleteStage::WriterClaims.error(sharing));
        log_delete_failure(&refusal);
        assert_eq!(
            reason(refusal),
            "This meeting is still processing. Try again when it finishes."
        );

        let launch = io::Error::from_raw_os_error(2);
        worker_failed(true, Some(&launch));
        worker_failed(false, Some(&launch));
        for target in [Some(rt.state.meetings[0].id.clone()), None] {
            rt.state.start_recycle(target, || panic!("{TITLE}"));
            wait_recycle(&mut rt);
        }

        let log = fs::read_to_string(core::log_path()).unwrap();
        let diagnostics: Vec<_> = log
            .lines()
            .filter_map(|line| {
                let (_, diagnostic) = line.split_once("meeting_delete failed ")?;
                assert!(!line.contains(TITLE));
                Some(diagnostic)
            })
            .collect();
        assert_eq!(
            diagnostics,
            [
                contention.as_str(),
                "stage=worker_spawn kind=NotFound os=2 partial=false",
                "stage=worker_panic kind=none os=none partial=unknown",
            ]
        );
    }

    pub(super) fn hex_hash(id: &str) -> blake3::Hash {
        let inventory = storage(&core::state_dir()).unwrap().inventory(id).unwrap();
        blake3::hash(&serde_json::to_vec(&inventory.hex_inputs).unwrap())
    }

    #[test]
    fn row_cancel_does_not_write_and_delete_undo_rebuilds_the_catalog() {
        if in_parent("row_cancel_does_not_write_and_delete_undo_rebuilds_the_catalog") {
            return;
        }
        let (id, mut rt) = fixture();
        let hash = hex_hash(&id);
        rt.update(|s, tx| s.select(&id, tx));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.current().unwrap().id, id);
        rt.update(|s, _| {
            s.go_meetings();
            s.search = rune::TextEdit::new(TITLE);
            s.refresh_list();
        });
        rt.settle_all();
        rt.frame(0.0);
        confirm_from(&mut rt, &id, "row");
        tap(&mut rt, "delete-cancel");
        assert!(
            storage(&rt.state.store.root)
                .unwrap()
                .transactions()
                .unwrap()
                .is_empty()
        );
        assert!(!rt.state.store.root.join("local/deleted-meetings").exists());
        assert_eq!(hex_hash(&id), hash);
        assert_eq!(rt.state.row_count(), 1);
        assert!(rt.state.tasks.all.iter().any(|t| t.meeting_id == id));

        confirm_from(&mut rt, &id, "row");
        let hex = hex_status("idle", &id);
        tap(&mut rt, "delete-confirm");
        wait_recycle(&mut rt);
        assert!(rt.find("delete-undo").is_some());
        hex.join().unwrap();
        assert!(rt.state.meetings.is_empty());
        assert!(core::search(&rt.state.meetings, TITLE).is_empty());
        assert_eq!(rt.state.row_count(), 0);
        assert!(rt.state.tasks.all.iter().all(|t| t.meeting_id != id));
        assert_eq!(hex_hash(&id), hash);

        tap(&mut rt, "delete-undo");

        wait_recycle(&mut rt);
        assert_eq!(rt.state.current().unwrap().id, id);
        wait_tasks(&mut rt.state);
        assert!(rt.state.tasks.all.iter().any(|t| t.meeting_id == id));
        assert_eq!(hex_hash(&id), hash);
    }

    #[test]
    fn reload_shows_the_deleted_meeting_and_the_restore_button_reopens_it() {
        if in_parent("reload_shows_the_deleted_meeting_and_the_restore_button_reopens_it") {
            return;
        }
        let (id, mut rt) = fixture();
        let hash = hex_hash(&id);
        confirm_from(&mut rt, &id, "row");
        let hex = hex_status("idle", &id);
        tap(&mut rt, "delete-confirm");
        wait_recycle(&mut rt);
        let transaction = rt.state.delete_ui.undo.clone().unwrap();
        hex.join().unwrap();
        drop(rt);

        let mut rt = runtime(State::new());
        assert!(rt.state.meetings.is_empty());
        open_deleted_from_title(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(TITLE))
        );
        tap(&mut rt, &format!("restore-{transaction}"));
        wait_recycle(&mut rt);
        assert_eq!(rt.state.current().unwrap().id, id);
        assert_eq!(hex_hash(&id), hash);
    }

    #[test]
    fn confirm_rechecks_busy_meetings_and_preserves_the_notes_editor() {
        if in_parent("confirm_rechecks_busy_meetings_and_preserves_the_notes_editor") {
            return;
        }
        let (id, mut rt) = fixture();
        confirm_from(&mut rt, &id, "row");
        for (phase, saving, text, expected) in [
            (
                live::Phase::Starting,
                live::Saving::Quiet,
                "Draft",
                Eligibility::Recording,
            ),
            (
                live::Phase::Recording,
                live::Saving::Quiet,
                "",
                Eligibility::Recording,
            ),
            (
                live::Phase::Paused,
                live::Saving::Quiet,
                "",
                Eligibility::Paused,
            ),
            (
                live::Phase::Making,
                live::Saving::Quiet,
                "Draft",
                Eligibility::UnsavedNotes,
            ),
            (
                live::Phase::Making,
                live::Saving::Pending,
                "",
                Eligibility::UnsavedNotes,
            ),
            (
                live::Phase::Making,
                live::Saving::Failed("Test".into()),
                "Draft",
                Eligibility::UnsavedNotes,
            ),
        ] {
            let mut live = live::Live::scene(phase, None).scene_pending(&id);
            live.saving = saving;
            rt.state.live = Some(live);
            rt.state.live_notes = rune::TextEdit::new(text);
            tap(&mut rt, "delete-confirm");
            wait_recycle(&mut rt);
            assert_eq!(
                rt.state.delete_ui.error,
                Some(reason(DeleteError::Refused(expected)))
            );
            assert_eq!(rt.state.live_notes.text, text);
            assert!(rt.state.live.is_some());
        }
        rt.state.live = None;
        for status in ["recording", "finishing"] {
            let hex = hex_status(status, &id);
            tap(&mut rt, "delete-confirm");
            wait_recycle(&mut rt);
            assert!(rt.find("meeting-delete-error").is_some());
            hex.join().unwrap();
        }
        rt.state.meetings[0].device = Some("Synthetic peer".into());
        tap(&mut rt, "delete-confirm");
        wait_recycle(&mut rt);
        assert_eq!(
            rt.state.delete_ui.error,
            Some(reason(DeleteError::Refused(Eligibility::Peer)))
        );
        assert_eq!(rt.state.live_notes.text, "Draft");
        assert_refusal_log(
            &id,
            &[
                ("ui", "recording", "pending_start", "unknown"),
                ("ui", "recording", "recording", "target"),
                ("ui", "paused", "paused_session", "target"),
                ("ui", "unsaved_notes", "unsaved_notes", "target"),
                ("ui", "unsaved_notes", "unsaved_notes", "target"),
                ("ui", "unsaved_notes", "unsaved_notes", "target"),
                ("core", "recording", "recording", "target"),
                ("core", "processing", "status_processing", "target"),
                ("ui", "peer", "remote_meeting", "peer"),
            ],
        );
        assert!(
            storage(&rt.state.store.root)
                .unwrap()
                .transactions()
                .unwrap()
                .is_empty()
        );
        rt.state.meetings[0].device = None;
        let queued = rt
            .state
            .store
            .root
            .join(format!("local/router-queue/{id}.json"));
        write(&queued, json!({"id": id, "generation": 1}));
        let notes_job = rt
            .state
            .store
            .root
            .join(format!("local/notes-jobs/{id}.json"));
        write(
            &notes_job,
            json!({
                "state": "running", "attempts": 0, "model": "", "instructions": "",
                "updated_at": Utc::now().timestamp_millis(), "message": ""
            }),
        );
        let hex = hex_status("paused", &id);
        tap(&mut rt, "delete-confirm");
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert!(rt.state.delete_ui.undo.is_some());
        assert!(!queued.exists());
        assert!(!notes_job.exists());
        tap(&mut rt, "delete-undo");
        wait_recycle(&mut rt);
        assert!(queued.is_file());
        assert!(notes_job.is_file());
    }

    pub(super) fn assert_refusal_log(id: &str, expected: &[(&str, &str, &str, &str)]) {
        let log = fs::read_to_string(core::log_path()).unwrap();
        let lines: Vec<_> = log
            .lines()
            .filter_map(|line| {
                let (_, diagnostic) = line.split_once("meeting_delete failed ")?;
                assert!(!diagnostic.contains(id) && !diagnostic.contains(TITLE));
                assert!(!diagnostic.contains("Draft") && !diagnostic.contains("Synthetic peer"));
                assert!(!diagnostic.contains('/') && !diagnostic.contains('\\'));
                Some(diagnostic)
            })
            .collect();
        let expected: Vec<_> = expected.iter().map(|(origin, eligibility, cause, scope)| {
            format!("stage=eligibility kind=none os=none partial=false origin={origin} eligibility={eligibility} cause={cause} target_scope={scope}")
        }).collect();
        assert_eq!(lines, expected);
    }

    #[test]
    fn reason_for_distinguishes_processing_causes_and_timeout_logs_once() {
        if in_parent("reason_for_distinguishes_processing_causes_and_timeout_logs_once") {
            return;
        }
        let (_id, _rt) = fixture();
        assert_eq!(
            reason_for(
                DeleteError::Refused(Eligibility::Processing),
                Some("status_processing")
            ),
            "This meeting's transcript is still finishing. Try again when it finishes."
        );
        assert_eq!(
            reason_for(
                DeleteError::Refused(Eligibility::Processing),
                Some("notes_lock_unavailable")
            ),
            "Another notes save is in progress. Try again in a moment."
        );
        assert_eq!(
            reason_for(
                DeleteError::Refused(Eligibility::Processing),
                Some("settle_pending")
            ),
            "Task updates for this meeting are still finishing. Try again in a moment."
        );
        assert_eq!(
            reason_for(
                DeleteError::Refused(Eligibility::Processing),
                Some("job_active")
            ),
            "Background work for this meeting is still running. Try again in a moment."
        );
        assert_eq!(
            reason_for(
                DeleteError::RefusedBusy(
                    DeleteStage::WriterClaims.error(io::Error::from_raw_os_error(32)),
                ),
                Some("notes_stopping_timeout")
            ),
            "Notes for this meeting are still stopping. Try again in a moment."
        );
        core::log_delete_refusal(
            Eligibility::Processing,
            "notes_stopping_timeout",
            "target",
            "core",
        );
        let result = finish_recycle_attempt(
            Err(DeleteError::RefusedBusy(
                DeleteStage::WriterClaims.error(io::Error::from_raw_os_error(32)),
            )),
            Some("notes_stopping_timeout"),
        );
        assert!(matches!(
            result,
            RecycleResult::Failed { refresh: false, .. }
        ));
        let logged = fs::read_to_string(core::log_path()).unwrap();
        let count = logged
            .lines()
            .filter(|l| l.contains("meeting_delete failed "))
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn confirm_logs_unknown_status_unrelated_start_and_pending_inputs() {
        if in_parent("confirm_logs_unknown_status_unrelated_start_and_pending_inputs") {
            return;
        }
        let (id, mut rt) = fixture();
        confirm_from(&mut rt, &id, "row");
        rt.state.edit_busy = true;
        rt.update(|s, _| s.confirm_delete());
        rt.state.edit_busy = false;
        let mut replies = Vec::new();
        for (version, status, owner) in [
            (5, "idle", Some(id.as_str())),
            (6, "unknown", None),
            (6, "recording", None),
        ] {
            let reply = json!({"status":"status", "version":version,
                "meeting":{"state":status,"id":owner}});
            replies.push(hex_replies([("status", reply)]));
            rt.update(|s, _| s.confirm_delete());
            wait_recycle(&mut rt);
        }
        let path = core::meetings_dir().join(&id).join("final.pending");
        fs::write(&path, "").unwrap();
        replies.push(hex_status("idle", &id));
        rt.update(|s, _| s.confirm_delete());
        wait_recycle(&mut rt);
        fs::remove_file(&path).unwrap();
        let root = core::state_dir();
        let mut session = core::meeting_parts::Meeting::begin(&root, &id, 100).unwrap();
        replies.push(hex_status("idle", &id));
        rt.update(|s, _| s.confirm_delete());
        wait_recycle(&mut rt);
        session.pending_start_ms = Some(101);
        session.save(&root).unwrap();
        replies.push(hex_status("idle", &id));
        rt.update(|s, _| s.confirm_delete());
        wait_recycle(&mut rt);
        session.pending_start_ms = None;
        session.pause(&root).unwrap();
        let mut meeting = rt.state.delete_target(&id).unwrap().into_owned();
        assert!(matches!(
            core::recycle_meeting(&meeting, true),
            Err(DeleteError::Refused(Eligibility::UnsavedNotes))
        ));
        meeting.device = Some("Synthetic peer".into());
        assert!(matches!(
            core::recycle_meeting(&meeting, false),
            Err(DeleteError::Refused(Eligibility::Peer))
        ));
        assert_refusal_log(
            &id,
            &[
                ("ui", "unsaved_notes", "edit_busy", "global"),
                ("core", "recording", "protocol_mismatch", "unknown"),
                ("core", "recording", "status_unknown", "unknown"),
                ("core", "recording", "recording", "unknown"),
                ("core", "processing", "final_pending", "target"),
                ("core", "recording", "saved_recording", "target"),
                ("core", "recording", "pending_start", "target"),
                ("core", "unsaved_notes", "unsaved_notes", "target"),
                ("core", "peer", "remote_meeting", "peer"),
            ],
        );
        for reply in replies {
            reply.join().unwrap();
        }
        assert!(rt.state.delete_ui.undo.is_none());
    }

    #[test]
    fn pending_confirm_runs_once_and_undo_targets_the_latest_delete() {
        if in_parent("pending_confirm_runs_once_and_undo_targets_the_latest_delete") {
            return;
        }
        let (first, rt) = fixture();
        let second = write_meeting(Utc::now().timestamp_millis() - 1000, "Second workshop");
        drop(rt);
        let mut rt = runtime(State::new());
        rt.update(|s, tx| s.select(&first, tx));
        rt.settle_all();
        rt.frame(0.0);
        let trigger = format!("more-meeting-{first}-button");
        rt.update(|s, _| s.ask_to_delete(&first, &trigger));
        assert!(matches!(
            rt.state.delete_ui.dialog,
            Some(Dialog::Confirm { .. })
        ));

        let release = hold_recycle(&mut rt);
        let hex = hex_status("idle", &first);
        rt.update(|s, _| s.confirm_delete());
        let generation = rt.state.delete_ui.generation;
        assert!(rt.state.delete_ui.pending.is_some());
        rt.update(|s, _| s.confirm_delete());
        assert_eq!(rt.state.delete_ui.generation, generation);
        assert!(
            storage(&rt.state.store.root)
                .unwrap()
                .transactions()
                .unwrap()
                .is_empty()
        );
        release.send(()).unwrap();
        let completed = next_recycle_event(&mut rt.state);
        hex.join().unwrap();
        let Event::MeetingRecycle {
            generation: first_generation,
            result: RecycleResult::Deleted(first_transaction),
        } = &completed
        else {
            panic!("first worker did not report a deletion");
        };
        assert_eq!(*first_generation, generation);
        let first_transaction = first_transaction.clone();

        let options = rt.state.refresh_options();
        rt.state.apply_event(Event::Refreshed(refresh::Result {
            generation: core::mutation_generation(),
            options,
            data: Some(Box::new(refresh::Data::read(options))),
        }));
        assert!(
            rt.state.selected.is_none(),
            "refresh dropped the deleted selection"
        );
        apply_recycle_event(&mut rt, completed);

        assert!(rt.find("delete-undo").is_some());
        assert_eq!(
            rt.state.delete_ui.undo.as_deref(),
            Some(first_transaction.as_str())
        );

        tap(&mut rt, &format!("more-row-{second}-button"));
        tap(&mut rt, "delete-meeting");
        let release = hold_recycle(&mut rt);
        let hex = hex_status("idle", &second);
        rt.update(|s, _| s.confirm_delete());
        let newer_generation = rt.state.delete_ui.generation;
        assert_ne!(newer_generation, generation);

        poll_recycle_event(
            &mut rt,
            Event::MeetingRecycle {
                generation,
                result: RecycleResult::Deleted(first_transaction.clone()),
            },
        );
        let pending = rt
            .state
            .delete_ui
            .pending
            .as_ref()
            .expect("the old result must leave the newer operation pending");
        assert!(pending.result.is_none());
        assert_eq!(rt.state.delete_ui.generation, newer_generation);
        assert_eq!(
            rt.state.delete_ui.undo.as_deref(),
            Some(first_transaction.as_str())
        );
        assert!(rt.state.meetings.iter().any(|meeting| meeting.id == second));

        release.send(()).unwrap();
        let completed = next_recycle_event(&mut rt.state);
        hex.join().unwrap();
        let Event::MeetingRecycle {
            generation: second_generation,
            result: RecycleResult::Deleted(second_transaction),
        } = &completed
        else {
            panic!("second worker did not report a deletion");
        };
        assert_eq!(*second_generation, newer_generation);
        let second_transaction = second_transaction.clone();
        apply_recycle_event(&mut rt, completed);
        assert!(rt.state.meetings.is_empty());
        assert_eq!(
            storage(&rt.state.store.root)
                .unwrap()
                .transactions()
                .unwrap()
                .len(),
            2
        );
        assert_ne!(second_transaction, first_transaction);
        assert_eq!(
            rt.state.delete_ui.undo.as_deref(),
            Some(second_transaction.as_str())
        );
        tap(&mut rt, "delete-undo");
        wait_recycle(&mut rt);
        assert_eq!(rt.state.current().unwrap().id, second);
        assert!(
            core::meeting_delete::suppressed_ids(&rt.state.store.root)
                .unwrap()
                .contains(&first)
        );

        let store = storage(&rt.state.store.root).unwrap();
        assert_eq!(
            store.receipt(&first_transaction).unwrap().phase,
            Phase::Deleted
        );
        assert_eq!(
            store.receipt(&second_transaction).unwrap().phase,
            Phase::Restored
        );
        tap(&mut rt, "nav-meetings");
        assert!(rt.state.selected.is_none());
        open_deleted_from_title(&mut rt);
        let Some(Dialog::Deleted { rows, .. }) = &rt.state.delete_ui.dialog else {
            panic!("the title menu must open the deleted list");
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, first_transaction);
        tap(&mut rt, &format!("restore-{first_transaction}"));
        wait_recycle(&mut rt);
        assert_eq!(rt.state.current().unwrap().id, first);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Meeting restored"))
        );
        assert_eq!(rt.state.meetings.len(), 2);
    }

    #[test]
    fn late_delete_result_updates_catalog_without_taking_over_navigation() {
        if in_parent("late_delete_result_updates_catalog_without_taking_over_navigation") {
            return;
        }
        let (id, rt) = fixture();
        let other = write_meeting(Utc::now().timestamp_millis() - 1000, "Other workshop");
        drop(rt);
        let mut rt = runtime(State::new());
        confirm_from(&mut rt, &id, "row");
        let hex = hex_status("idle", &id);
        rt.update(|s, _| s.confirm_delete());
        assert!(rt.state.delete_ui.pending.is_some());
        rt.update(|s, tx| s.select(&other, tx));
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert_eq!(rt.state.current().unwrap().id, other);
        assert!(rt.state.delete_ui.dialog.is_none());
        assert!(rt.state.delete_ui.undo.is_none());
        assert_eq!(rt.state.meetings.len(), 1);
        assert!(
            core::meeting_delete::suppressed_ids(&rt.state.store.root)
                .unwrap()
                .contains(&id)
        );
    }

    #[test]
    fn a_late_refresh_is_ignored_and_an_unrelated_live_draft_survives() {
        if in_parent("a_late_refresh_is_ignored_and_an_unrelated_live_draft_survives") {
            return;
        }
        let (id, mut rt) = fixture();
        confirm_from(&mut rt, &id, "row");
        let options = rt.state.refresh_options();
        let generation = core::mutation_generation();
        let mut data = refresh::Data::read(options);
        data.errors.push("Stale refresh was applied".into());
        rt.state.live =
            Some(live::Live::scene(live::Phase::Recording, None).scene_pending("123-2"));
        rt.state.live_open = true;
        rt.state.live_notes = rune::TextEdit::new("Unrelated live notes");
        let hex = hex_status("recording", "123-2");
        tap(&mut rt, "delete-confirm");
        wait_recycle(&mut rt);
        assert!(rt.find("delete-undo").is_some());
        hex.join().unwrap();
        rt.state.apply_event(Event::Refreshed(refresh::Result {
            generation,
            options,
            data: Some(Box::new(data)),
        }));
        assert!(rt.state.meetings.is_empty());
        assert!(
            !rt.state
                .scan_errors
                .iter()
                .any(|e| e == "Stale refresh was applied")
        );
        assert!(rt.state.on_live());
        assert_eq!(rt.state.live_notes.text, "Unrelated live notes");
    }

    fn seed_deleted(store: &Storage, id: &str, title: &str) -> String {
        store
            .delete(
                id,
                title.into(),
                Utc::now().timestamp_millis(),
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap()
    }

    fn has_text(rt: &Runtime<State>, text: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(text))
    }

    #[test]
    fn open_finder_tracks_delete_and_restore_completions() {
        if in_parent("open_finder_tracks_delete_and_restore_completions") {
            return;
        }
        let (id, mut rt) = fixture();
        confirm_from(&mut rt, &id, "row");
        let hex = hex_status("idle", &id);
        tap(&mut rt, "delete-confirm");
        rt.update(|s, _| s.open_finder());
        rt.settle_all();
        rt.frame(0.0);
        assert!(has_text(&rt, "Recent meetings"));
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert!(rt.state.finder.is_some());
        assert!(!has_text(&rt, "Recent meetings"));

        let transaction = rt.state.delete_ui.undo.clone().unwrap();
        rt.update(|s, _| s.restore_deleted(&transaction));
        wait_recycle(&mut rt);
        assert!(rt.state.finder.is_some());
        assert!(has_text(&rt, "Recent meetings"));
    }

    #[test]
    fn unreadable_receipt_keeps_readable_deleted_rows() {
        if in_parent("unreadable_receipt_keeps_readable_deleted_rows") {
            return;
        }
        let (id, mut rt) = fixture();
        let now = Utc::now().timestamp_millis();
        let second = write_meeting(now - 1000, "Second workshop");
        let third = write_meeting(now - 2000, "Third workshop");
        let root = &rt.state.store.root;
        let store = storage(root).unwrap();
        let first = seed_deleted(&store, &id, TITLE);
        let second = seed_deleted(&store, &second, "Second workshop");
        let bad = seed_deleted(&store, &third, "Third workshop");
        fs::write(root.join(RECYCLE_DIR).join(&bad).join("receipt.json"), "{").unwrap();

        open_deleted_from_title(&mut rt);
        assert!(has_text(&rt, INCOMPLETE_LIST));
        assert!(rt.find(&format!("restore-{first}")).is_some());
        assert!(rt.find(&format!("restore-{second}")).is_some());
        assert!(rt.find(&format!("restore-{bad}")).is_none());
    }

    #[test]
    fn restore_error_explains_when_reopening_finishes_the_restore() {
        use sidenote::core::meeting_delete::{MoveEvent, writer_claim};

        if in_parent("restore_error_explains_when_reopening_finishes_the_restore") {
            return;
        }
        let (id, mut rt) = fixture();
        let root = rt.state.store.root.clone();
        let store = storage(&root).unwrap();
        let transaction = seed_deleted(&store, &id, TITLE);
        open_deleted_from_title(&mut rt);
        let restore = format!("restore-{transaction}");
        for (phase, message, interruption) in [
            (Phase::Deleted, RESTORE_REFUSED, None),
            (
                Phase::Restoring,
                RESTORE_UNFINISHED,
                Some(MoveEvent::Receipt),
            ),
            (
                Phase::Restored,
                RESTORE_UNFINISHED,
                Some(MoveEvent::Finished(Phase::Restored)),
            ),
        ] {
            if let Some(interruption) = interruption {
                assert!(
                    store
                        .restore_checked(&transaction, |event| {
                            if event == interruption {
                                return Err(io::Error::other("Interrupted restore"));
                            }
                            Ok(())
                        })
                        .is_err()
                );
            }
            assert_eq!(store.receipt(&transaction).unwrap().phase, phase);
            let claim = writer_claim(&root, &id).unwrap();
            tap(&mut rt, &restore);
            wait_recycle(&mut rt);
            assert!(has_text(&rt, message));
            drop(claim);
        }
    }

    #[test]
    fn startup_recovery_warning_survives_a_clean_refresh_until_dismissed() {
        if in_parent("startup_recovery_warning_survives_a_clean_refresh_until_dismissed") {
            return;
        }
        let (_, rt) = fixture();
        let bad = rt
            .state
            .store
            .root
            .join(RECYCLE_DIR)
            .join("0".repeat(32))
            .join("receipt.json");
        write(&bad, json!({}));
        drop(rt);
        let mut rt = runtime(State::new_with_delete_maintenance(true));
        let warning = "Some deleted meetings could not be recovered or cleared.";
        assert!(has_text(&rt, warning));

        let options = rt.state.refresh_options();
        let data = refresh::Data::read(options);
        assert!(data.errors.is_empty());
        poll_recycle_event(
            &mut rt,
            Event::Refreshed(refresh::Result {
                generation: core::mutation_generation(),
                options,
                data: Some(Box::new(data)),
            }),
        );
        assert!(has_text(&rt, warning));
        tap(&mut rt, "delete-recovery-dismiss");
        assert!(!has_text(&rt, warning));
    }

    #[test]
    fn pending_settle_toast_waits_for_delete_undo_to_expire() {
        if in_parent("pending_settle_toast_waits_for_delete_undo_to_expire") {
            return;
        }
        let (id, mut rt) = fixture();
        confirm_from(&mut rt, &id, "row");
        let hex = hex_status("idle", &id);
        tap(&mut rt, "delete-confirm");
        rt.state.memory.settle_pending_toast =
            Some(("Memory settled".into(), "fixture".into(), false));
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert!(rt.find("delete-undo").is_some());
        assert!(rt.state.memory.settle_pending_toast.is_some());

        rt.state.toast.as_mut().unwrap().1 = Instant::now();
        rt.poll = Some(crate::ui::poll);
        rt.frame(0.0);
        assert!(rt.state.memory.settle_pending_toast.is_none());
        assert!(has_text(&rt, "Memory settled"));
        assert!(rt.find("settle-toast-action").is_some());

        rt.state.memory.bulk_pending_toast = Some(("Accepted 2.".into(), true));
        rt.frame(0.0);
        assert!(rt.state.memory.bulk_pending_toast.is_some());
        rt.state.toast.as_mut().unwrap().1 = Instant::now();
        rt.frame(0.0);
        assert!(has_text(&rt, "Accepted 2."));
        assert!(rt.find("memory-bulk-toast-undo").is_some());
    }
}
