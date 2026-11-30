use super::*;
use sidenote::core::{
    self,
    meeting_completion::{self, NotesIntent, Stop, Wait},
};

const WAIT: Duration = Duration::from_secs(30);
const FINISHING: &str = "Recording stopped. Hex is still transcribing.";
pub(in crate::ui) const UNCONFIRMED: &str = "The recording may still be finishing in Hex.";

pub(super) struct Completion {
    recording: u64,
    pub(super) started: Instant,
    command_finished: Option<Instant>,
    rechecking: bool,
    pub(super) deadline: Option<Instant>,
    receipt: Option<Receipt>,
}

enum Receipt {
    Pending { stop: Stop, deadline_unix_ms: i64 },
    Saved(Stop),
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
    });
}

pub(in crate::ui) fn terminal(state: &EngineState) -> bool {
    state.recording.is_none()
        && matches!(
            state.meeting_state.as_str(),
            "idle" | "stopped" | "complete" | "finished"
        )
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

    pub(super) fn hex_begin_stop(&mut self, recording: u64, now: Instant) {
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
        });
    }

    pub(super) fn hex_bind_stop_input(&mut self, part_id: &str, pressed: i64) {
        let Some(meeting) = self.live.as_ref().and_then(|live| live.session.as_ref()) else {
            return;
        };
        if meeting.parts.last().is_none_or(|part| part.id != part_id) {
            return;
        }
        let previous = meeting_completion::reopen(&core::state_dir(), &meeting.id, part_id)
            .ok()
            .flatten();
        let previous_generation = previous.map_or(0, |saved| saved.stop.generation);
        let Some(generation) = previous_generation.checked_add(1) else {
            return;
        };
        let receipt = Receipt::Pending {
            stop: Stop {
                aggregate_id: meeting.id.clone(),
                part_id: part_id.into(),
                generation: generation.max(pressed.max(0) as u64),
            },
            deadline_unix_ms: pressed.saturating_add(WAIT.as_millis() as i64),
        };
        if let Some(stop) = &mut self.hex.stop {
            stop.receipt = Some(receipt);
        }
    }

    pub(super) fn hex_acknowledge_stop(
        &mut self,
        notes_requested: bool,
        confirmed_id: Option<&str>,
    ) {
        let Some(stop) = &mut self.hex.stop else {
            return;
        };
        let Some(Receipt::Pending {
            stop: identity,
            deadline_unix_ms,
        }) = stop.receipt.take()
        else {
            return;
        };
        if confirmed_id != Some(identity.part_id.as_str()) {
            return;
        }
        let notes = if notes_requested {
            NotesIntent::Generate
        } else {
            NotesIntent::Pause
        };
        match meeting_completion::record_stop(&core::state_dir(), identity, notes, deadline_unix_ms)
        {
            Ok(Some(saved))
                if saved.notes == notes && saved.deadline_unix_ms == deadline_unix_ms =>
            {
                stop.receipt = Some(Receipt::Saved(saved.stop));
                if stop.deadline.is_none() {
                    self.hex_save_stop_wait(Wait::TimedOut);
                }
            }
            _ => {
                self.hex.error = Some("Could not save the Hex stop receipt.");
            }
        }
    }

    fn hex_save_stop_wait(&mut self, wait: Wait) {
        if let Some(Receipt::Saved(stop)) = self
            .hex
            .stop
            .as_ref()
            .and_then(|stop| stop.receipt.as_ref())
            && meeting_completion::set_wait(&core::state_dir(), stop, wait).is_err()
        {
            self.hex.error = Some("Could not save the Hex stop receipt.");
        }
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
                if matches!(code.as_str(), "recording-changed" | "not-recording" | "busy"));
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
        } else if refused || !checked {
            self.hex.stop = None;
            self.live_sync();
            if checked && !applied {
                self.hex.error = None;
            }
        } else {
            self.hex_check_stop();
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
        if self.hex.record_busy || !self.hex_stop_unconfirmed() {
            return;
        }
        let stop = self.hex.stop.as_mut().unwrap();
        stop.deadline = Some(Instant::now() + WAIT);
        stop.rechecking = true;
        self.hex_check_stop();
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
                Ok(state) => (direct || stop.deadline.is_none()) && terminal(state),
                Err(HexError::HexNotRunning) => {
                    (direct || stop.deadline.is_none() || stop.rechecking)
                        && stop
                            .command_finished
                            .is_some_and(|finished| sent >= finished)
                }
                Err(_) => false,
            })
        .then_some(stop.recording)
    }

    pub(super) fn hex_complete_stop(&mut self, recording: u64) {
        self.hex.error = None;
        // This marks the foreground wait, independent of final input readiness.
        self.hex_save_stop_wait(Wait::Completed);
        self.hex.stop = None;
        if self.live.as_ref().map(|l| l.recording_id) == Some(recording) {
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
}
