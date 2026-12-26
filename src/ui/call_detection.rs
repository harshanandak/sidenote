//! Looks for calls while the desktop window is open and the user has turned
//! offers on: owns the one scanner, tells it what the recorder is doing, and
//! keeps the one prompt to draw. Nothing here is drawn, logged or saved, and
//! no recording starts or stops without the user's answer.

use super::{State, hex};
use rune::{Tx, Waker};
use sidenote_recorder::RecordingId;
use sidenote_recorder::detection::{Accepted, CallId, CallScanner, EndId, OfferId};
use sidenote_recorder::watcher::LiveStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// How long an offer stays once it is on screen.
const OFFER_LASTS: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PromptState {
    /// Waiting for an answer.
    Open,
    /// The answer is being carried out.
    Pending,
    /// The answer could not be carried out. It is not tried again.
    Failed,
}

/// The one prompt to draw. An answer with an older ID does nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NubPrompt {
    /// Record this app's call?
    Offer {
        id: OfferId,
        call: CallId,
        app: &'static str,
        state: PromptState,
    },
    /// Is this app's recorded call over?
    CallOver {
        id: EndId,
        call: CallId,
        app: &'static str,
        state: PromptState,
    },
}

impl NubPrompt {
    fn with(mut self, new: PromptState) -> Self {
        let (Self::Offer { state, .. } | Self::CallOver { state, .. }) = &mut self;
        *state = new;
        self
    }

    fn is(self, wanted: PromptState) -> bool {
        self == self.with(wanted)
    }
}

#[derive(Default)]
pub(super) struct CallDetection {
    pub(super) scanner: Option<CallScanner>,
    /// Set once the last scanner has ended, which a stuck scan delays.
    pub(super) closed: Option<Arc<AtomicBool>>,
    pub(super) prompt: Option<NubPrompt>,
    /// The recording the scanner was last told about.
    pub(super) recording: Option<RecordingId>,
    /// An accepted offer and the sequence number of the start made for it.
    starting: Option<(u64, Accepted)>,
    /// The offer on screen, and since when.
    shown: Option<(OfferId, Instant)>,
    /// The offer Hex was asked about, and whether it may be shown.
    hex_checked: Option<(OfferId, bool)>,
    /// An offer started a recording in this window. From then on no status read
    /// opens the Hex page by itself.
    pub(super) started_one: bool,
}

impl CallDetection {
    /// Starts the scanner unless there is one, or the last has not ended yet.
    fn turn_on(
        &mut self,
        waker: Option<&Waker>,
        start: impl FnOnce() -> Option<(CallScanner, Receiver<()>)>,
    ) {
        let last = self.closed.as_ref();
        if self.scanner.is_some() || last.is_some_and(|closed| !closed.load(Ordering::Acquire)) {
            return;
        }
        let Some((scanner, wakes)) = start() else {
            return;
        };
        self.scanner = Some(scanner);
        if let Some(wake) = waker.cloned() {
            let forwarder = thread::Builder::new()
                .name("call-prompts".into())
                .spawn(move || {
                    while wakes.recv().is_ok() {
                        wake();
                    }
                });
            if forwarder.is_err() {
                self.turn_off(waker);
            }
        }
    }

    /// Drops the scanner and every prompt. A recording goes on. Dismissed calls
    /// are forgotten, so turning offers on again may ask about one once more.
    fn turn_off(&mut self, waker: Option<&Waker>) {
        self.starting = None;
        self.shown = None;
        self.hex_checked = None;
        self.prompt = None;
        self.recording = None;
        if let Some(scanner) = self.scanner.take() {
            self.closed = Some(close(scanner, waker.cloned()));
        }
    }

    /// The start with this sequence number began `id`.
    pub(super) fn start_confirmed(&mut self, sequence: u64, id: &str) {
        let Some((_, accepted)) = self.starting.take_if(|(own, _)| *own == sequence) else {
            return;
        };
        if let Some(recording) = RecordingId::new(id) {
            accepted.started(recording.clone());
            self.recording = Some(recording);
            self.prompt = None;
        } else {
            self.start_failed();
        }
    }

    fn start_failed(&mut self) {
        self.starting = None;
        self.prompt = self.prompt.map(|prompt| prompt.with(PromptState::Failed));
    }

    /// Dismisses an offer that was on screen for long enough. Returns how much
    /// longer it has.
    fn expire(&mut self, now: Instant) -> Option<Duration> {
        let (id, since) = self.shown?;
        let scanner = self.scanner.as_ref()?;
        let open = scanner.prompts().offer.is_some_and(|(open, ..)| open == id);
        let left = OFFER_LASTS.saturating_sub(now.saturating_duration_since(since));
        if left.is_zero() {
            scanner.dismiss(id);
        } else if open {
            return Some(left);
        }
        self.shown = None;
        None
    }
}

impl Drop for CallDetection {
    fn drop(&mut self) {
        self.turn_off(None);
    }
}

/// Drops `scanner` on a thread of its own, since that waits for the scan under
/// way. The flag is set when it has ended. Without a thread the scanner is
/// leaked and the flag stays unset, so that no second one starts beside it.
fn close(scanner: CallScanner, waker: Option<Waker>) -> Arc<AtomicBool> {
    let closed = Arc::new(AtomicBool::new(false));
    let ended = Arc::clone(&closed);
    let (hand_over, handed) = mpsc::channel::<CallScanner>();
    let closer = thread::Builder::new()
        .name("call-scanner-close".into())
        .spawn(move || {
            drop(handed.recv());
            ended.store(true, Ordering::Release);
            if let Some(wake) = waker {
                wake();
            }
        });
    if closer.is_ok() {
        let _ = hand_over.send(scanner);
    } else {
        std::mem::forget(scanner);
    }
    closed
}

/// The scanner for this computer, or `None` where there is none.
fn start_scanner() -> Option<(CallScanner, Receiver<()>)> {
    #[cfg(windows)]
    {
        CallScanner::start().ok()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

impl State {
    /// Keeps the scanner, what it knows of the recorder, and the prompt current.
    /// Returns whether the prompt changed.
    pub(super) fn call_detection_tick(&mut self, tx: &mut Tx) -> bool {
        let scan = self.may_scan_for_calls();
        let (changed, expires) = self.update_call_detection(scan, start_scanner, Instant::now());
        if let Some(left) = expires {
            tx.wake_after(left);
        }
        changed
    }

    /// Only a real window scans: a headless scene has no waker, and the
    /// listener has no [`State`].
    pub(super) fn may_scan_for_calls(&self) -> bool {
        self.config.offer_to_record_calls
            && self.waker.is_some()
            && rune::tooling::headless_run().is_none()
            && !sidenote::desktop::startup::probe::active()
            && !super::isolated()
    }

    /// Returns whether the prompt changed, and when its offer runs out.
    pub(super) fn update_call_detection(
        &mut self,
        scan: bool,
        start: impl FnOnce() -> Option<(CallScanner, Receiver<()>)>,
        now: Instant,
    ) -> (bool, Option<Duration>) {
        let before = self.call_detection.prompt;
        let waker = self.waker.as_ref();
        if !scan {
            self.call_detection.turn_off(waker);
            return (before.is_some(), None);
        }
        self.call_detection.turn_on(waker, start);
        self.tell_scanner_of_recorder();
        let expires = self.call_detection.expire(now);
        self.check_hex_for_offer();
        self.call_detection.prompt = self.next_call_prompt();
        (self.call_detection.prompt != before, expires)
    }

    /// Reports a recording as begun by hand unless it is the one an accepted
    /// offer started, which [`CallDetection::start_confirmed`] reports.
    fn tell_scanner_of_recorder(&mut self) {
        if let Some((sequence, _)) = &self.call_detection.starting {
            if self.hex_start_sequence() == Some(*sequence) {
                return;
            }
            self.call_detection.start_failed();
        }
        let native = self.native_live_snapshot();
        if native.is_none() && self.hex.native_recorder.is_some() {
            return;
        }
        let paused = native.as_ref().is_some_and(|live| live.paused);
        let observed = if native.is_some_and(|live| live.live == LiveStatus::Transcribing) {
            None
        } else {
            hex::recording_id(self).and_then(RecordingId::new)
        };
        let calls = &mut self.call_detection;
        let Some(scanner) = &calls.scanner else {
            return;
        };
        if calls.recording != observed {
            if let Some(ended) = &calls.recording {
                scanner.recording_stopped(ended);
                calls.prompt = None;
            }
            if let Some(begun) = &observed {
                scanner.recording_started(begun.clone());
            }
            calls.recording = observed;
        }
        scanner.set_paused(paused);
    }

    /// Asks Hex once about each new offer, which is held back until the answer.
    /// Without Hex there is nobody to ask.
    fn check_hex_for_offer(&mut self) {
        let calls = &self.call_detection;
        let prompts = calls.scanner.as_ref().map(CallScanner::prompts);
        let Some((id, ..)) = prompts.and_then(|prompts| prompts.offer) else {
            return;
        };
        if calls.hex_checked.is_some_and(|(checked, _)| checked == id) {
            return;
        }
        let without_hex = self.hex_needs_install();
        self.call_detection.hex_checked = Some((id, without_hex));
        if !without_hex && !self.hex_ask_about_offer(id) {
            self.hex_answered_offer(id, false);
        }
    }

    /// Hex answered about an offer. Unless it leaves the call to Sidenote, this
    /// call is never offered.
    pub(super) fn hex_answered_offer(&mut self, id: OfferId, ours: bool) {
        let calls = &mut self.call_detection;
        if calls.hex_checked != Some((id, false)) {
            return;
        }
        calls.hex_checked = Some((id, ours));
        if !ours && let Some(scanner) = &calls.scanner {
            scanner.dismiss(id);
        }
    }

    /// An answer being carried out keeps its prompt. A failed one gives way to
    /// the next open prompt.
    fn next_call_prompt(&self) -> Option<NubPrompt> {
        let calls = &self.call_detection;
        let prompts = calls.scanner.as_ref()?.prompts();
        if let Some(pending) = calls
            .prompt
            .filter(|prompt| prompt.is(PromptState::Pending))
        {
            let going = calls.starting.is_some() || self.hex_stop_pending();
            return Some(pending.with(if going {
                PromptState::Pending
            } else {
                PromptState::Failed
            }));
        }
        let state = PromptState::Open;
        let question = prompts
            .call_over
            .filter(|_| self.config.ask_to_stop_when_call_ends)
            .map(|(id, call, app)| NubPrompt::CallOver {
                id,
                call,
                app: app.name(),
                state,
            });
        let offer = prompts
            .offer
            .filter(|(id, ..)| calls.hex_checked == Some((*id, true)))
            .map(|(id, call, app)| NubPrompt::Offer {
                id,
                call,
                app: app.name(),
                state,
            });
        let failed = calls.prompt.filter(|prompt| prompt.is(PromptState::Failed));
        question.or(offer).or(failed)
    }
}

/// The user's answers.
impl State {
    /// The offer is on screen, so its time starts now.
    pub(super) fn call_offer_shown(&mut self, id: OfferId, now: Instant) {
        let calls = &mut self.call_detection;
        let Some(prompt @ NubPrompt::Offer { id: open, .. }) = calls.prompt else {
            return;
        };
        let counting = calls.shown.is_some_and(|(shown, _)| shown == id);
        if open == id && prompt.is(PromptState::Open) && !counting {
            calls.shown = Some((id, now));
        }
    }

    /// Records the offered call like New meeting, with all of its checks, but
    /// leaves the open page alone. A New meeting that is waiting to start goes first.
    pub(super) fn accept_call_offer(&mut self, id: OfferId) {
        self.tell_scanner_of_recorder();
        self.call_detection.prompt = self.next_call_prompt();
        let calls = &mut self.call_detection;
        let Some(prompt @ NubPrompt::Offer { id: open, .. }) = calls.prompt else {
            return;
        };
        if open != id || !prompt.is(PromptState::Open) {
            return;
        }
        let Some(accepted) = calls.scanner.as_ref().and_then(|scan| scan.accept(id)) else {
            return;
        };
        let blocked = super::nav::start_meeting_block(self).is_some()
            || hex::start_blocked(self).is_some()
            || super::live::paused_live_id(self).is_some()
            || self.pending_recording_start()
            || self.hex_start_unresolved(None)
            || self.hex_stop_pending()
            || self.hex.new_meeting_after_generate
            || self.hex_recording();
        if !blocked {
            self.call_detection.started_one = true;
            self.start_meeting(false);
        }
        let sequence = self.hex_start_sequence().filter(|_| !blocked);
        let calls = &mut self.call_detection;
        calls.prompt = Some(prompt.with(PromptState::Pending));
        match sequence {
            Some(sequence) => calls.starting = Some((sequence, accepted)),
            None => calls.start_failed(),
        }
    }

    /// "No", or closing the offer, also when it was withdrawn just before. A
    /// start under way goes on.
    pub(super) fn decline_call_offer(&mut self, id: OfferId) {
        let calls = &mut self.call_detection;
        if let Some(scanner) = &calls.scanner {
            scanner.dismiss(id);
        }
        if let Some(prompt @ NubPrompt::Offer { id: open, .. }) = calls.prompt
            && open == id
            && !prompt.is(PromptState::Pending)
        {
            calls.prompt = None;
        }
    }

    /// "Keep recording", or closing the question. A stop under way goes on.
    pub(super) fn keep_call_recording(&mut self, id: EndId) {
        let calls = &mut self.call_detection;
        if let Some(prompt @ NubPrompt::CallOver { id: open, .. }) = calls.prompt
            && open == id
            && !prompt.is(PromptState::Pending)
        {
            if let Some(scanner) = &calls.scanner {
                scanner.keep_recording(id);
            }
            calls.prompt = None;
        }
    }

    /// Stops the recording the question is about, like Stop, with notes when
    /// they can be written. Does nothing unless the scanner confirms that the
    /// question still holds.
    pub(super) fn stop_ended_call(&mut self, id: EndId) {
        if self.hex_stop_pending() {
            super::hex::StopSource::Pill.reject("refused reason=pending");
            self.notice = Some("Stopping recording…".into());
            return;
        }
        let calls = &self.call_detection;
        let (Some(scanner), Some(recording), Some(prompt @ NubPrompt::CallOver { id: open, .. })) =
            (&calls.scanner, &calls.recording, calls.prompt)
        else {
            super::hex::StopSource::Pill.reject("refused reason=call-changed");
            self.notice = Some("The call changed. Stop was not sent.".into());
            return;
        };
        let part = recording.as_str().to_owned();
        if open != id
            || !prompt.is(PromptState::Open)
            || self.native_paused()
            || self.native_active_recording_id().as_ref() != Some(&part)
            || !scanner.confirm_over(id, recording)
        {
            super::hex::StopSource::Pill.reject("refused reason=call-changed");
            self.notice = Some("The call changed. Stop was not sent.".into());
            return;
        }
        self.call_detection.prompt = Some(prompt.with(PromptState::Pending));
        self.parts_sync();
        let generate = self.notes_request_problem().is_none();
        self.hex_scoped_stop_from(part, generate, super::hex::StopSource::Pill);
        self.call_detection.prompt = self.next_call_prompt();
    }
}
