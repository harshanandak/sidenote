use super::*;
use sidenote::{
    core::{
        self,
        meeting_completion::{self, NotesIntent, Record, Stop, Wait},
    },
    hex_engine::{Capabilities, Feature, Support},
};

const WAIT: Duration = Duration::from_secs(30);
/// How often a stopped recording that is not complete yet is looked at again.
pub(in crate::ui::hex) const FINISHING_RECHECK: Duration = Duration::from_secs(2);
/// Longest pause between checks of a stopped recording that is not complete yet.
pub(in crate::ui::hex) const FINISHING_RECHECK_MAX: Duration = Duration::from_secs(60);
/// Active-watch floor: covers handshake (30 s), model load (120 s), transcribe
/// floor (60 s), detect floor (30 s), speaker pass (42 s), and save waits (1.5 s)
/// with more than 2x headroom.
const FINISHING_LIMIT_FLOOR: Duration = Duration::from_secs(600);
/// Active-watch seconds added per second of recorded part audio, matching the
/// recorder's per-chunk transcribe budget (`asr_client.rs`, 6 s/s).
const FINISHING_SECS_PER_AUDIO_SEC: u64 = 6;
/// Upper bound on manifest duration used for the watch limit, so a corrupt
/// duration cannot keep polling alive indefinitely.
const FINISHING_MAX_AUDIO_SECS: u64 = 24 * 60 * 60;
pub(in crate::ui) const FINISHING: &str = "Finishing the transcript\u{2026}";
pub(in crate::ui) const FINISHING_FAILED: &str =
    "The recorder stopped before the transcript finished.";
const RECEIPT_ERROR: &str = "Could not save the Hex stop receipt.";
pub(in crate::ui) const UNCONFIRMED: &str = "The recording may still be finishing in Hex.";
pub(in crate::ui) const STOP_WAIT_MESSAGE: &str = "Sidenote couldn't confirm the recording stopped. It will check again when the recorder is back.";
pub(in crate::ui) const STOP_WAIT_ACTION: &str = "Stop waiting";

pub(super) struct Completion {
    pub(super) recording: u64,
    pub(super) started: Instant,
    command_finished: Option<Instant>,
    rechecking: bool,
    pub(super) deadline: Option<Instant>,
    receipt: Option<Receipt>,
    scoped: bool,
}

fn scoped_stop_supported(caps: Option<&Capabilities>) -> bool {
    caps.and_then(|caps| caps.get(&Feature::RecorderScopedStop)) == Some(&Support::Supported)
}

enum Receipt {
    Pending(ReceiptWrite),
    Acknowledged(ReceiptWrite),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FinishingWatch {
    watched: Duration,
    last_tick: Option<Instant>,
    next_check: Option<Instant>,
    stopped: bool,
    timed_out: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReceiptWrite {
    pub(super) record: Record,
    started: Instant,
    resolve_generation: bool,
    watch: FinishingWatch,
    restored: bool,
}

fn saved_generation(root: &std::path::Path, aggregate: &str, part: &str) -> std::io::Result<u64> {
    Ok(meeting_completion::reopen(root, aggregate, part)?.map_or(0, |saved| saved.stop.generation))
}

fn save_receipt(write: &mut ReceiptWrite) -> bool {
    let root = core::state_dir();
    let record = &mut write.record;
    if write.resolve_generation {
        let Ok(previous) = saved_generation(&root, &record.stop.aggregate_id, &record.stop.part_id)
        else {
            return false;
        };
        let Some(next) = previous.checked_add(1) else {
            return false;
        };
        record.stop.generation = record.stop.generation.max(next);
        write.resolve_generation = false;
    }
    let Ok(saved) = meeting_completion::record_stop(
        &root,
        record.stop.clone(),
        record.notes,
        record.deadline_unix_ms,
    ) else {
        return false;
    };
    // Deleted or superseded receipts must not claim another Stop's wait.
    saved.is_none_or(|saved| {
        saved.notes != record.notes
            || saved.deadline_unix_ms != record.deadline_unix_ms
            || record.wait == Wait::Waiting
            || meeting_completion::set_wait(&root, &record.stop, record.wait).is_ok()
    })
}

pub(in crate::ui) fn scene(s: &mut State, timed_out: bool) {
    super::super::live::scene_making(s, "transcribing");
    let now = Instant::now();
    s.hex.stop = Some(Completion {
        recording: 0,
        started: now,
        command_finished: None,
        rechecking: false,
        deadline: (!timed_out).then_some(now + WAIT),
        receipt: None,
        scoped: scoped_stop_supported(s.hex.caps.as_ref()),
    });
}

pub(in crate::ui) fn scene_finishing(s: &mut State, id: &str) {
    let now = Instant::now();
    s.hex.finishing_stops.push(ReceiptWrite {
        record: Record {
            stop: Stop {
                aggregate_id: id.into(),
                part_id: id.into(),
                generation: 1,
            },
            notes: NotesIntent::Pause,
            deadline_unix_ms: 0,
            wait: Wait::Completed,
            summary_pending: false,
        },
        started: now,
        resolve_generation: false,
        watch: FinishingWatch::default(),
        restored: false,
    });
    if let Some(Ok(status)) = &mut s.hex.status {
        status.recording = None;
        status.meeting_state = "transcribing".into();
    } else {
        s.hex.status = Some(Ok(EngineState {
            labs: Default::default(),
            running: true,
            version: "test".into(),
            protocol: sidenote::hex_engine::PROTOCOL,
            recording: None,
            meeting_state: "transcribing".into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: ModelState {
                id: None,
                name: None,
                language: None,
                installed: None,
                preparing: None,
                downloaded_bytes: None,
            },
        }));
    }
    s.hex.error = Some(FINISHING);
}

pub(in crate::ui) fn terminal(state: &EngineState) -> bool {
    state.recording.is_none()
        && matches!(
            state.meeting_state.as_str(),
            "idle" | "stopped" | "complete" | "finished"
        )
}

pub(super) fn transcribing(state: &EngineState) -> bool {
    state.recording.is_none() && state.meeting_state == "transcribing"
}

impl State {
    pub(in crate::ui) fn hex_stop_pending(&self) -> bool {
        self.hex.stop.is_some()
    }

    pub(in crate::ui) fn hex_stop_unconfirmed(&self) -> bool {
        self.hex
            .stop
            .as_ref()
            .is_some_and(|stop| stop.deadline.is_none())
    }

    pub(super) fn hex_begin_stop(&mut self, recording: u64, now: Instant, has_expected_id: bool) {
        if let Some(live) = &self.live {
            live.pause_feed();
        }
        self.hex.stop = Some(Completion {
            recording,
            started: now,
            command_finished: None,
            rechecking: false,
            deadline: Some(now + WAIT),
            receipt: None,
            scoped: has_expected_id && scoped_stop_supported(self.hex.caps.as_ref()),
        });
    }

    pub(super) fn hex_bind_stop_input(&mut self, part_id: &str, pressed: i64, generate: bool) {
        let meeting = self
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .filter(|meeting| meeting.parts.last().is_some_and(|part| part.id == part_id))
            .cloned()
            .or_else(|| {
                core::meeting_parts::owner(&core::state_dir(), part_id)
                    .ok()
                    .flatten()
                    .filter(|meeting| meeting.parts.last().is_some_and(|part| part.id == part_id))
            });
        let Some(meeting) = meeting else {
            return;
        };
        let previous = saved_generation(&core::state_dir(), &meeting.id, part_id);
        let mut resolve_generation = previous.is_err();
        let mut generation = previous.unwrap_or_default();
        for write in self.hex.pending_stop_receipts.iter().filter(|write| {
            write.record.stop.aggregate_id == meeting.id && write.record.stop.part_id == part_id
        }) {
            // An older retry can publish between binding and this command's acknowledgement.
            resolve_generation |= write.resolve_generation;
            generation = generation.max(write.record.stop.generation);
        }
        let Some(generation) = generation.checked_add(1) else {
            return;
        };
        let record = Record {
            stop: Stop {
                aggregate_id: meeting.id.clone(),
                part_id: part_id.into(),
                generation: generation.max(pressed.max(0) as u64),
            },
            notes: if generate {
                NotesIntent::Generate
            } else {
                NotesIntent::Pause
            },
            deadline_unix_ms: pressed.saturating_add(WAIT.as_millis() as i64),
            wait: Wait::Waiting,
            summary_pending: generate,
        };
        if let Some(stop) = &mut self.hex.stop {
            stop.receipt = Some(Receipt::Pending(ReceiptWrite {
                record,
                started: stop.started,
                resolve_generation,
                watch: FinishingWatch::default(),
                restored: false,
            }));
        }
    }

    /// Persist a newly accepted built-in Stop receipt before its worker thread finishes.
    pub(super) fn hex_persist_pending_stop(&mut self) {
        let Some(Receipt::Pending(write)) = self
            .hex
            .stop
            .as_mut()
            .and_then(|stop| stop.receipt.as_mut())
        else {
            return;
        };
        if !save_receipt(write) {
            self.hex.pending_stop_receipts.push(write.clone());
        }
    }

    /// Turns the unacknowledged Stop into a plain pause, so its saved receipt
    /// never asks for notes.
    pub(super) fn hex_cancel_stop_notes(&mut self) {
        let Some(Receipt::Pending(write)) = self
            .hex
            .stop
            .as_mut()
            .and_then(|stop| stop.receipt.as_mut())
        else {
            return;
        };
        let root = core::state_dir();
        if write.record.summary_pending {
            let _ = meeting_completion::clear_summary(&root, &write.record.stop);
            write.resolve_generation = true;
        }
        write.record.notes = NotesIntent::Pause;
        write.record.summary_pending = false;
        let started = write.started;
        self.hex
            .pending_stop_receipts
            .retain(|pending| pending.started != started);
    }

    pub(super) fn hex_acknowledge_stop(&mut self, confirmed_id: Option<&str>) {
        let Some(stop) = &mut self.hex.stop else {
            return;
        };
        let Some(Receipt::Pending(write)) = stop.receipt.take() else {
            return;
        };
        let confirmed = stop.scoped || confirmed_id == Some(write.record.stop.part_id.as_str());
        if !confirmed {
            return;
        }
        self.hex.finishing_stops.push(write.clone());
        self.hex.finishing_check = Some(Instant::now());
        stop.receipt = Some(Receipt::Acknowledged(write));
        let wait = if stop.deadline.is_none() {
            Wait::TimedOut
        } else {
            Wait::Waiting
        };
        self.hex_save_stop_wait(wait);
    }

    fn hex_save_stop_wait(&mut self, wait: Wait) {
        let Some(Receipt::Acknowledged(write)) = self
            .hex
            .stop
            .as_mut()
            .and_then(|stop| stop.receipt.as_mut())
        else {
            return;
        };
        if write.record.wait == Wait::Waiting {
            write.record.wait = wait;
        }
        let stop = &write.record.stop;
        self.hex.pending_stop_receipts.retain(|pending| {
            pending.record.stop.aggregate_id != stop.aggregate_id
                || pending.record.stop.part_id != stop.part_id
                || pending.started > write.started
        });
        if !save_receipt(write) {
            self.hex.pending_stop_receipts.push(write.clone());
        }
        sync_finishing(&mut self.hex.finishing_stops, write);
    }

    pub(super) fn hex_retry_stop_receipts(&mut self) {
        let mut active = self
            .hex
            .stop
            .as_mut()
            .and_then(|stop| stop.receipt.as_mut());
        let finishing = &mut self.hex.finishing_stops;
        self.hex.pending_stop_receipts.retain_mut(|write| {
            let saved = save_receipt(write);
            if let Some(Receipt::Pending(current) | Receipt::Acknowledged(current)) =
                active.as_deref_mut()
                && current.started == write.started
            {
                *current = write.clone();
            }
            sync_finishing(finishing, write);
            !saved
        });
    }

    /// Reload accepted Stops whose summary request survived a restart.
    pub(in crate::ui) fn hex_restore_finishing_stops(&mut self) {
        let records = meeting_completion::pending_summaries(&core::state_dir());
        self.hex.stops_restore_failed = records.is_err();
        let Ok(records) = records else {
            return;
        };
        let now = Instant::now();
        let mut added = false;
        for record in records {
            if self
                .hex
                .finishing_stops
                .iter()
                .any(|existing| existing.record.stop == record.stop)
            {
                continue;
            }
            self.hex.finishing_stops.push(ReceiptWrite {
                record,
                started: now,
                resolve_generation: false,
                watch: FinishingWatch::default(),
                restored: true,
            });
            added = true;
        }
        if added && self.hex.finishing_check.is_none() {
            self.hex.finishing_check = Some(now);
        }
    }

    pub(in crate::ui) fn hex_finish_stops(&mut self) {
        self.hex_retry_stop_receipts();
        for write in std::mem::take(&mut self.hex.finishing_stops) {
            if self
                .hex
                .pending_stop_receipts
                .iter()
                .any(|pending| pending.started == write.started)
                || !self.parts_finish_stored_stop(&write.record, write.restored)
            {
                self.hex.finishing_stops.push(write);
            }
        }
        if self.hex.finishing_stops.is_empty() {
            self.hex.finishing_check = None;
        }
    }

    pub(in crate::ui) fn hex_has_finishing(&self, id: &str) -> bool {
        self.hex
            .finishing_stops
            .iter()
            .any(|write| write.record.stop.aggregate_id == id)
    }

    pub(in crate::ui) fn hex_finishing_transcript(&self, id: &str) -> bool {
        self.hex_has_finishing(id)
            && !self.hex_finishing_failed(id)
            && (self.hex.error == Some(FINISHING)
                || self.hex.state().is_some_and(transcribing)
                || self
                    .hex
                    .notes_error
                    .as_ref()
                    .is_some_and(|(meeting, error)| {
                        meeting == id && *error == crate::ui::live::PART_FINISHING_WAIT
                    }))
    }

    pub(in crate::ui) fn hex_finishing_failed(&self, id: &str) -> bool {
        self.hex
            .finishing_stops
            .iter()
            .any(|write| write.record.stop.aggregate_id == id && write.watch.timed_out)
            || ((self.hex_has_finishing(id)
                || self
                    .hex
                    .notes_error
                    .as_ref()
                    .is_some_and(|(meeting, error)| {
                        meeting == id && *error == crate::ui::live::PART_FINISHING_WAIT
                    }))
                && self.hex.connection.stopped())
    }

    #[cfg(test)]
    pub(in crate::ui) fn hex_set_recorder_status_for_tests(
        &mut self,
        result: Result<EngineState, HexError>,
    ) {
        let previous = self.hex.status.clone();
        self.hex
            .connection
            .apply(&previous, &result, Instant::now());
        self.hex.status = Some(result);
    }

    #[cfg(test)]
    pub(in crate::ui) fn hex_expire_connection_for_tests(&mut self) {
        self.hex.connection.expire_for_tests();
    }

    pub(super) fn hex_receipt_error(&self) -> Option<&'static str> {
        (!self.hex.pending_stop_receipts.is_empty()
            && self.hex.error.is_none_or(|error| error == FINISHING))
        .then_some(RECEIPT_ERROR)
    }

    pub(super) fn hex_stop_command_finished(
        &mut self,
        recording: u64,
        started: Instant,
        finished: Instant,
    ) -> bool {
        let Some(stop) = &mut self.hex.stop else {
            return false;
        };
        if (stop.recording, stop.started) != (recording, started) || stop.command_finished.is_some()
        {
            return false;
        }
        stop.command_finished = Some(finished);
        true
    }

    pub(super) fn hex_stop_failed(
        &mut self,
        recording: u64,
        error: &HexError,
        checked: bool,
        applied: bool,
    ) {
        if let Some(live) = &mut self.live {
            super::super::response_time::failed(live.take_notes_timing(recording));
            live.generate_after_pause = false;
        }
        let refused = matches!(error, HexError::Unsupported(_))
            || matches!(error, HexError::Failed { code: Some(code), .. }
            if matches!(
                code.as_str(),
                "recording-changed" | "not-recording" | "busy" | "meeting-mismatch" | "stop-not-sent"
            ));
        let wait_for_scoped = self
            .hex
            .stop
            .as_ref()
            .is_some_and(|stop| stop.recording == recording && stop.scoped);
        let status = self.hex.status.as_ref().and_then(|r| r.as_ref().ok());
        if status.is_some_and(terminal)
            && self.hex.stop.as_ref().is_some_and(|stop| {
                stop.recording == recording
                    && self
                        .hex
                        .last_status_request
                        .is_some_and(|sent| sent >= stop.started)
            })
        {
            self.hex_complete_stop(recording);
            self.hex.error = Some("The recording already ended in Hex.");
        } else if matches!(status, Some(s) if s.meeting_state == "transcribing") {
            self.hex.error = Some(FINISHING);
            self.hex_check_stop();
        } else if refused || (!checked && !wait_for_scoped) {
            self.clear_abandoned_pending_stop();
            self.live_sync();
            if checked && !applied {
                self.hex.error = None;
            }
        } else {
            self.hex_check_stop();
        }
    }

    pub(super) fn clear_abandoned_pending_stop(&mut self) {
        if let Some(stop) = self.hex.stop.take()
            && let Some(Receipt::Pending(mut write)) = stop.receipt
            && write.record.summary_pending
        {
            self.hex
                .pending_stop_receipts
                .retain(|pending| pending.started != write.started);
            if meeting_completion::clear_summary(&core::state_dir(), &write.record.stop).is_err() {
                write.record.notes = NotesIntent::Pause;
                write.record.summary_pending = false;
                write.resolve_generation = true;
                self.hex.pending_stop_receipts.push(write);
            }
        }
    }

    pub(super) fn hex_check_stop(&mut self) {
        if let Some(deadline) = self.hex.stop.as_ref().and_then(|stop| stop.deadline) {
            // The watcher can deliver a sample taken before Stop replied.
            self.hex_spawn(move |engine| {
                Msg::StopStatus(deadline, sample_status(|| engine.status()))
            });
        }
    }

    pub(in crate::ui) fn hex_recheck_stop(&mut self) {
        self.hex_retry_stop_receipts();
        if self.hex.record_busy || !self.hex_stop_unconfirmed() {
            return;
        }
        let stop = self.hex.stop.as_mut().unwrap();
        stop.deadline = Some(Instant::now() + WAIT);
        stop.rechecking = true;
        self.hex_check_stop();
    }

    /// A scoped Stop may wait forever while the recorder stays down with its Stop
    /// receipt unacknowledged. After the recheck deadline expires the user gets a
    /// way out that ends the wait without claiming the recording stopped.
    pub(in crate::ui) fn hex_stop_wait_abandonable(&self) -> bool {
        self.hex.stop.as_ref().is_some_and(|stop| {
            stop.scoped
                && stop.rechecking
                && stop.deadline.is_none()
                && !matches!(stop.receipt, Some(Receipt::Acknowledged(_)))
        }) && matches!(self.hex.status, Some(Err(HexError::HexNotRunning)))
    }

    /// Ends the wait above: clears the foreground stop so recording can start
    /// again, and never marks the meeting stopped or ended. The unacknowledged
    /// write is dropped: only acknowledged stops are retried or finished.
    pub(in crate::ui) fn hex_abandon_stop_wait(&mut self) {
        if !self.hex_stop_wait_abandonable() {
            return;
        }
        self.clear_abandoned_pending_stop();
        self.live_sync();
    }

    pub(super) fn hex_stop_status(&mut self, deadline: Instant, sample: StatusSample) {
        if self.hex.stop.as_ref().and_then(|stop| stop.deadline) != Some(deadline) {
            return;
        }
        if !self.hex_accept_status(&sample) {
            return;
        }
        let (sent, status) = sample;
        if let Some(recording) = self.hex_observed_stop(sent, &status, true) {
            self.hex.stop.as_mut().unwrap().deadline = None;
            self.hex_status_at(status, sent);
            self.hex_complete_stop(recording);
        } else if let Ok(status) = status {
            let transcribing = status.meeting_state == "transcribing";
            self.hex_status_at(Ok(status), sent);
            if transcribing {
                self.hex.error = Some(FINISHING);
            }
        }
    }

    pub(super) fn hex_observed_stop(
        &self,
        sent: Instant,
        status: &Result<EngineState, HexError>,
        direct: bool,
    ) -> Option<u64> {
        let stop = self.hex.stop.as_ref()?;
        (!self.hex.record_busy
            && sent >= stop.started
            && match status {
                Ok(state) if transcribing(state) => {
                    matches!(stop.receipt, Some(Receipt::Acknowledged(_)))
                        && stop
                            .command_finished
                            .is_some_and(|finished| sent >= finished)
                        && !self
                            .hex
                            .pending_stop_receipts
                            .iter()
                            .any(|write| write.started == stop.started)
                }
                Ok(state) => (direct || stop.deadline.is_none()) && terminal(state),
                Err(HexError::HexNotRunning) => {
                    (direct || stop.deadline.is_none() || stop.rechecking)
                        && (!stop.scoped || matches!(stop.receipt, Some(Receipt::Acknowledged(_))))
                        && stop
                            .command_finished
                            .is_some_and(|finished| sent >= finished)
                }
                Err(_) => false,
            })
        .then_some(stop.recording)
    }

    pub(super) fn hex_complete_stop(&mut self, recording: u64) {
        let finalized = self.hex.stop.as_ref().is_some_and(|stop| {
            matches!(stop.receipt, Some(Receipt::Acknowledged(_)))
                && !self
                    .hex
                    .finishing_stops
                    .iter()
                    .any(|write| write.started == stop.started)
        });
        self.hex.error = self
            .hex
            .status
            .as_ref()
            .is_some_and(|status| status.as_ref().is_ok_and(transcribing))
            .then_some(FINISHING);
        // This marks the foreground wait, independent of final input readiness.
        self.hex_save_stop_wait(Wait::Completed);
        self.hex.stop = None;
        if !finalized && self.live.as_ref().map(|l| l.recording_id) == Some(recording) {
            self.live_stopped();
            self.live_sync();
        } else {
            self.request_refresh();
        }
    }

    pub(super) fn hex_stop_tick(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let Some(stop) = &mut self.hex.stop else {
            return false;
        };
        if let Some(deadline) = stop.deadline.filter(|&deadline| now < deadline) {
            tx.wake_after(deadline - now);
            return false;
        }
        let expired = stop.deadline.take().is_some();
        if expired {
            self.hex_save_stop_wait(Wait::TimedOut);
        }
        expired
    }

    /// Starts the notes of a recording that completes after its Stop, whichever page is open.
    /// Nothing announces that completion, and the folder scan rests while the window is hidden,
    /// so this wakes the app, but only until every stopped recording is complete, failed or gone.
    /// It reads the state before it tries the notes, so a recording that completes in between
    /// is looked at once more.
    pub(in crate::ui::hex) fn hex_finishing_tick(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let stopping = self
            .hex
            .stop
            .as_ref()
            .is_some_and(|stop| stop.deadline.is_some());
        let Some(due) = self.hex.finishing_check.filter(|_| !stopping) else {
            return false;
        };
        if now < due {
            tx.wake_after(due - now);
            return false;
        }
        let stops = self.hex.finishing_stops.len();
        let root = core::state_dir();
        let mut changed = false;
        for write in &mut self.hex.finishing_stops {
            if write.watch.stopped || write.watch.next_check.is_some_and(|at| now < at) {
                continue;
            }
            match part_state(&write.record.stop.part_id) {
                PartState::Unfinished(manifest_duration_ms) => {
                    let duration_ms = manifest_duration_ms.or_else(|| {
                        core::meeting_parts::read(&root, &write.record.stop.aggregate_id)
                            .ok()
                            .flatten()
                            .and_then(|meeting| {
                                meeting
                                    .parts
                                    .iter()
                                    .find(|part| part.id == write.record.stop.part_id)
                                    .map(|part| part.duration_ms)
                            })
                    });
                    let delta = write
                        .watch
                        .last_tick
                        .map_or(Duration::ZERO, |prev| now.saturating_duration_since(prev))
                        .min(FINISHING_RECHECK_MAX);
                    write.watch.watched = write.watch.watched.saturating_add(delta);
                    write.watch.last_tick = Some(now);
                    if write.watch.watched >= finishing_limit(duration_ms) {
                        write.watch.stopped = true;
                        write.watch.timed_out = true;
                        write.watch.next_check = None;
                        changed = true;
                    } else {
                        let interval = finishing_interval(write.watch.watched);
                        write.watch.next_check = Some(now + interval);
                    }
                }
                PartState::Final | PartState::Missing => {
                    write.watch.stopped = true;
                    write.watch.next_check = None;
                }
            }
        }
        self.hex_finish_stops();
        let next = self
            .hex
            .finishing_stops
            .iter()
            .filter(|write| !write.watch.stopped)
            .filter_map(|write| write.watch.next_check)
            .min();
        self.hex.finishing_check = next;
        if let Some(next) = next {
            tx.wake_after(next.saturating_duration_since(now));
        } else if changed {
            self.hex.error.take_if(|error| *error == FINISHING);
        }
        changed || self.hex.finishing_stops.len() != stops
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartState {
    Unfinished(Option<u64>),
    Final,
    Missing,
}

/// How long to wait before the next check after `watched` active time.
/// Stays at 2 s for the first 10 s so ordinary recordings feel immediate.
pub(super) fn finishing_interval(watched: Duration) -> Duration {
    let secs = watched.as_secs();
    if secs < 10 {
        FINISHING_RECHECK
    } else if secs < 60 {
        Duration::from_secs(5)
    } else if secs < 5 * 60 {
        Duration::from_secs(15)
    } else if secs < 15 * 60 {
        Duration::from_secs(30)
    } else {
        FINISHING_RECHECK_MAX
    }
}

/// Generous active-watch limit derived from the recorder's own budgets.
pub(super) fn finishing_limit(duration_ms: Option<u64>) -> Duration {
    let audio_secs = duration_ms
        .unwrap_or(0)
        .div_ceil(1_000)
        .min(FINISHING_MAX_AUDIO_SECS);
    FINISHING_LIMIT_FLOOR.saturating_add(Duration::from_secs(
        audio_secs.saturating_mul(FINISHING_SECS_PER_AUDIO_SEC),
    ))
}

/// Whether the recorder still has to complete this recording, plus its saved
/// duration when present. A manifest that cannot be read just now counts as
/// unfinished, because the recorder may be replacing it.
fn part_state(id: &str) -> PartState {
    let manifest = core::meetings_dir().join(id).join("manifest.json");
    match core::file_reads::read(&manifest, 1024 * 1024) {
        Ok(raw) => serde_json::from_slice::<core::Manifest>(&raw).map_or(PartState::Final, |m| {
            if matches!(
                m.status.as_deref(),
                Some("starting" | "recording" | "transcribing")
            ) {
                let duration_ms = m
                    .duration_ms
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .map(|d| d.min(u64::MAX as f64) as u64);
                PartState::Unfinished(duration_ms)
            } else {
                PartState::Final
            }
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => PartState::Missing,
        Err(_) => PartState::Unfinished(None),
    }
}

fn sync_finishing(finishing: &mut [ReceiptWrite], write: &ReceiptWrite) {
    let started = write.started;
    if let Some(current) = finishing.iter_mut().find(|item| item.started == started) {
        current.record = write.record.clone();
        current.resolve_generation = write.resolve_generation;
    }
}
