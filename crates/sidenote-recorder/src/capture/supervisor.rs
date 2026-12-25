//! Self-healing audio sources: a failed capture is dropped and reopened with
//! bounded backoff while the rest of the recording keeps going.
//!
//! Adapted from Hex `src/meeting/capture.rs` (MIT); see ADR 0011.

use super::{AudioSource, Packet, SourceEvent};
use crate::warning::{SilencePolicy, TrackWarning};
use crate::{RecorderError, Source};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const RETRY_INITIAL: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);
/// A stream that ran this long and delivered audio counts as having started.
const STARTED_AFTER: Duration = Duration::from_secs(1);
/// How long a microphone may deliver nothing before its stream counts as stalled.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(3);

type Reopen = Box<dyn FnMut() -> Result<Box<dyn AudioSource>, RecorderError> + Send>;
type OpenResult = Result<Box<dyn AudioSource>, RecorderError>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Default)]
struct OpenSlot {
    state: Mutex<OpenState>,
    ready: Condvar,
}

#[derive(Default)]
struct OpenState {
    stopped: bool,
    outcome: Option<OpenResult>,
}

fn stop_opened(result: OpenResult) {
    if let Ok(mut source) = result {
        source.stop();
    }
}

fn store_open_result(slot: &OpenSlot, result: OpenResult) {
    let mut state = lock(&slot.state);
    if state.stopped {
        drop(state);
        stop_opened(result);
        return;
    }
    state.outcome = Some(result);
    slot.ready.notify_one();
}

/// An [`AudioSource`] that reopens its inner source after it fails.
///
/// The initial source is already open. Later opens run on a helper thread so a
/// slow device enumeration never blocks the capture thread that polls both
/// sides of a call.
pub struct Supervised {
    kind: Source,
    inner: Option<Box<dyn AudioSource>>,
    reopen: Option<Reopen>,
    open_tx: Option<mpsc::Sender<()>>,
    open_slot: Arc<OpenSlot>,
    open_pending: bool,
    next_open_at: Option<Instant>,
    stream_started: Instant,
    last_packet: Instant,
    delivered_audio: bool,
    resumed_pending: bool,
    retry_delay: Duration,
    backing_off: bool,
    stall_timeout: Option<Duration>,
    /// Watches a microphone for dead streams; system output is often truly silent.
    silence: Option<SilencePolicy>,
    /// Packets read from a silent stream just before it was given up.
    drained: VecDeque<Packet>,
    /// The stream was closed only for being silent, so nothing is lost unless the reopen fails.
    silence_reopen: bool,
    stopped: bool,
}

impl Supervised {
    /// Wraps `inner`; `reopen` opens the same source again after it fails.
    /// `stall_timeout` is the longest packetless span treated as a failure.
    pub fn new(
        inner: Box<dyn AudioSource>,
        reopen: impl FnMut() -> Result<Box<dyn AudioSource>, RecorderError> + Send + 'static,
        stall_timeout: Option<Duration>,
    ) -> Self {
        let kind = inner.source();
        let now = Instant::now();
        Self {
            kind,
            inner: Some(inner),
            reopen: Some(Box::new(reopen)),
            open_tx: None,
            open_slot: Arc::new(OpenSlot::default()),
            open_pending: false,
            next_open_at: None,
            stream_started: now,
            last_packet: now,
            delivered_audio: false,
            resumed_pending: false,
            retry_delay: RETRY_INITIAL,
            backing_off: false,
            stall_timeout,
            silence: (kind == Source::Microphone).then(SilencePolicy::default),
            drained: VecDeque::new(),
            silence_reopen: false,
            stopped: false,
        }
    }

    fn ensure_opener(&mut self) {
        if self.open_tx.is_some() {
            return;
        }
        let Some(mut reopen) = self.reopen.take() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let slot = Arc::clone(&self.open_slot);
        thread::spawn(move || {
            while rx.recv().is_ok() {
                store_open_result(&slot, reopen());
            }
        });
        self.open_tx = Some(tx);
    }

    fn take_retry_delay(&mut self) -> Duration {
        let wait = self.retry_delay;
        self.retry_delay = self.retry_delay.saturating_mul(2).min(RETRY_MAX);
        wait
    }

    fn interrupt(&mut self, message: String) -> SourceEvent {
        if let Some(mut inner) = self.inner.take() {
            inner.stop();
        }
        let started = self.delivered_audio && self.stream_started.elapsed() >= STARTED_AFTER;
        if started {
            self.retry_delay = RETRY_INITIAL;
            self.backing_off = false;
        }
        let wait = if self.backing_off {
            self.take_retry_delay()
        } else {
            Duration::ZERO
        };
        self.backing_off = true;
        self.open_pending = false;
        self.next_open_at = Some(Instant::now() + wait);
        SourceEvent::Interrupted(message)
    }

    fn start_open(&mut self) {
        self.ensure_opener();
        let sent = self.open_tx.as_ref().is_some_and(|tx| tx.send(()).is_ok());
        if sent {
            self.open_pending = true;
        } else {
            let wait = self.take_retry_delay();
            self.next_open_at = Some(Instant::now() + wait);
        }
    }

    fn take_open_result(&self) -> Option<OpenResult> {
        lock(&self.open_slot.state).outcome.take()
    }

    fn wait_open_result(&self, wait: Duration) -> Option<OpenResult> {
        let deadline = Instant::now() + wait;
        let mut state = lock(&self.open_slot.state);
        loop {
            if let Some(outcome) = state.outcome.take() {
                return Some(outcome);
            }
            if state.stopped {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, _) = self
                .open_slot
                .ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
    }

    /// Applies one finished open. Returns the interruption to report when a
    /// stream closed for being silent could not be reopened.
    fn handle_open_result(&mut self, result: OpenResult) -> Option<SourceEvent> {
        self.open_pending = false;
        let silence_reopen = std::mem::take(&mut self.silence_reopen);
        match result {
            Ok(inner) => {
                let now = Instant::now();
                self.inner = Some(inner);
                self.stream_started = now;
                self.last_packet = now;
                self.delivered_audio = false;
                self.resumed_pending = true;
                self.next_open_at = None;
                if let Some(silence) = self.silence.as_mut() {
                    silence.stream_opened();
                }
                None
            }
            Err(error) => {
                let wait = self.take_retry_delay();
                self.next_open_at = Some(Instant::now() + wait);
                silence_reopen.then(|| SourceEvent::Interrupted(error.to_string()))
            }
        }
    }

    /// Gives up a stream that delivers only exact zeros. Audio already queued is
    /// read first, and any sound in it keeps the stream.
    fn reopen_silent(&mut self) {
        let (Some(inner), Some(silence)) = (self.inner.as_mut(), self.silence.as_mut()) else {
            return;
        };
        while let SourceEvent::Packet(packet) = inner.recv(Duration::ZERO) {
            let audible = packet.samples.iter().any(|&sample| sample != 0.0);
            if audible {
                silence.observe(&packet.samples, packet.sample_rate);
            }
            self.drained.push_back(packet);
            if audible {
                return;
            }
        }
        inner.stop();
        self.inner = None;
        self.silence_reopen = true;
        self.retry_delay = RETRY_INITIAL;
        self.backing_off = true;
        self.next_open_at = Some(Instant::now());
    }

    fn stalled(&self) -> bool {
        self.stall_timeout
            .is_some_and(|timeout| self.last_packet.elapsed() >= timeout)
    }

    /// Polls the open stream. A stall is checked only once nothing is queued: a
    /// capture loop that was busy for longer than the timeout still has
    /// recorded audio to read.
    fn poll_running(&mut self, timeout: Duration) -> SourceEvent {
        let Some(inner) = self.inner.as_mut() else {
            return SourceEvent::Timeout;
        };
        match inner.recv(timeout) {
            SourceEvent::Packet(mut packet) => {
                self.last_packet = Instant::now();
                if self.resumed_pending {
                    packet.resumed = true;
                    self.resumed_pending = false;
                }
                if !packet.samples.is_empty() {
                    self.delivered_audio = true;
                }
                if self
                    .silence
                    .as_mut()
                    .is_some_and(|silence| silence.observe(&packet.samples, packet.sample_rate))
                {
                    self.reopen_silent();
                }
                SourceEvent::Packet(packet)
            }
            SourceEvent::Timeout if self.stalled() => {
                self.interrupt("audio capture stopped delivering audio".to_owned())
            }
            SourceEvent::Timeout => SourceEvent::Timeout,
            SourceEvent::Failed(message) => self.interrupt(message),
            SourceEvent::Interrupted(message) => self.interrupt(message),
            SourceEvent::Ended => self.interrupt("audio capture ended unexpectedly".to_owned()),
        }
    }
}

impl AudioSource for Supervised {
    fn stream_open(&self) -> bool {
        self.inner.is_some()
    }

    fn restart_capture(&mut self) {
        if self.inner.is_some() {
            let _ = self.interrupt("capture stalled".into());
        }
    }

    fn source(&self) -> Source {
        self.kind
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if self.stopped {
            return SourceEvent::Ended;
        }
        if let Some(packet) = self.drained.pop_front() {
            return SourceEvent::Packet(packet);
        }
        let deadline = Instant::now() + timeout;
        loop {
            if self.inner.is_some() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                return self.poll_running(remaining);
            }
            if let Some(result) = self.take_open_result() {
                if let Some(event) = self.handle_open_result(result) {
                    return event;
                }
                continue;
            }
            let now = Instant::now();
            if now >= deadline {
                return SourceEvent::Timeout;
            }
            if !self.open_pending && self.next_open_at.is_none_or(|due| due <= now) {
                self.start_open();
                continue;
            }
            let mut wait = deadline.saturating_duration_since(now);
            if !self.open_pending
                && let Some(due) = self.next_open_at
            {
                wait = wait.min(due.saturating_duration_since(now));
            }
            if wait.is_zero() {
                continue;
            }
            if let Some(result) = self.wait_open_result(wait)
                && let Some(event) = self.handle_open_result(result)
            {
                return event;
            }
        }
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        if let Some(mut inner) = self.inner.take() {
            inner.stop();
        }
        let outcome = {
            let mut state = lock(&self.open_slot.state);
            state.stopped = true;
            state.outcome.take()
        };
        if let Some(outcome) = outcome {
            stop_opened(outcome);
        }
        self.open_tx = None;
        self.open_pending = false;
        self.next_open_at = None;
    }

    fn warning(&self) -> Option<TrackWarning> {
        self.silence.as_ref().and_then(SilencePolicy::warning)
    }

    fn drain_pending(&mut self) -> Vec<Packet> {
        let mut out: Vec<Packet> = self.drained.drain(..).collect();
        if let Some(inner) = self.inner.as_mut() {
            for mut packet in inner.drain_pending() {
                if self.resumed_pending {
                    packet.resumed = true;
                    self.resumed_pending = false;
                }
                out.push(packet);
            }
        }
        out
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ScriptedSource {
        events: VecDeque<SourceEvent>,
        stopped: Arc<AtomicBool>,
    }

    impl ScriptedSource {
        fn boxed(events: Vec<SourceEvent>, stopped: Arc<AtomicBool>) -> Box<dyn AudioSource> {
            Box::new(Self {
                events: events.into(),
                stopped,
            })
        }
    }

    impl AudioSource for ScriptedSource {
        fn source(&self) -> Source {
            Source::Microphone
        }

        fn recv(&mut self, _timeout: Duration) -> SourceEvent {
            self.events.pop_front().unwrap_or(SourceEvent::Timeout)
        }

        fn stop(&mut self) {
            self.stopped.store(true, Ordering::Release);
        }
    }

    fn packet(arrival_us: u64) -> SourceEvent {
        SourceEvent::Packet(Packet {
            source: Source::Microphone,
            samples: vec![0.2; 160],
            sample_rate: 16_000,
            pts_us: None,
            arrival_us,
            resumed: false,
        })
    }

    /// `seconds` of one constant sample at a small rate.
    fn tone(value: f32, seconds: usize, arrival_us: u64) -> SourceEvent {
        SourceEvent::Packet(Packet {
            source: Source::Microphone,
            samples: vec![value; seconds * 100],
            sample_rate: 100,
            pts_us: None,
            arrival_us,
            resumed: false,
        })
    }

    #[test]
    fn a_silent_microphone_is_reopened_after_its_queued_audio_is_read() {
        let first_stopped = Arc::new(AtomicBool::new(false));
        let initial = ScriptedSource::boxed(
            vec![tone(0.0, 15, 100), tone(0.0, 1, 200), tone(0.0, 1, 300)],
            Arc::clone(&first_stopped),
        );
        let mut slot = Some(ScriptedSource::boxed(
            vec![tone(0.2, 1, 400)],
            Arc::new(AtomicBool::new(false)),
        ));
        let mut source =
            Supervised::new(initial, move || Ok(slot.take().expect("one reopen")), None);
        assert_eq!(source.recv(Duration::ZERO), tone(0.0, 15, 100));
        assert!(first_stopped.load(Ordering::Acquire));
        assert_eq!(source.recv(Duration::ZERO), tone(0.0, 1, 200));
        assert_eq!(source.recv(Duration::ZERO), tone(0.0, 1, 300));
        let SourceEvent::Packet(resumed) = source.recv(Duration::from_secs(5)) else {
            panic!("expected reopened audio");
        };
        assert!(resumed.resumed);
        assert_eq!(resumed.arrival_us, 400);
        assert_eq!(source.warning(), None);
    }

    #[test]
    fn sound_in_the_queue_keeps_a_stream_about_to_be_reopened() {
        let stopped = Arc::new(AtomicBool::new(false));
        let initial = ScriptedSource::boxed(
            vec![tone(0.0, 15, 100), tone(0.2, 1, 200), tone(0.0, 30, 300)],
            Arc::clone(&stopped),
        );
        let mut source = Supervised::new(initial, || panic!("no reopen"), None);
        for expected in [
            tone(0.0, 15, 100),
            tone(0.2, 1, 200),
            tone(0.0, 30, 300),
            SourceEvent::Timeout,
        ] {
            assert_eq!(source.recv(Duration::ZERO), expected);
        }
        assert!(!stopped.load(Ordering::Acquire));
    }

    #[test]
    fn a_silent_microphone_that_cannot_reopen_is_reported_interrupted_once() {
        let initial =
            ScriptedSource::boxed(vec![tone(0.0, 15, 100)], Arc::new(AtomicBool::new(false)));
        let mut source = Supervised::new(
            initial,
            || Err(RecorderError::Device("missing".to_owned())),
            None,
        );
        assert_eq!(source.recv(Duration::ZERO), tone(0.0, 15, 100));
        assert_eq!(
            source.recv(Duration::from_secs(5)),
            SourceEvent::Interrupted("audio device: missing".to_owned())
        );
        assert_eq!(source.recv(Duration::ZERO), SourceEvent::Timeout);
    }

    #[test]
    fn a_microphone_still_silent_after_two_reopens_warns_until_audio_returns() {
        let stream = |events| ScriptedSource::boxed(events, Arc::new(AtomicBool::new(false)));
        let mut streams = VecDeque::from([
            stream(vec![tone(0.0, 15, 200)]),
            stream(vec![tone(0.0, 15, 300), tone(0.2, 1, 400)]),
        ]);
        let mut source = Supervised::new(
            stream(vec![tone(0.0, 15, 100)]),
            move || Ok(streams.pop_front().expect("two reopens")),
            None,
        );
        for warning in [None, None, Some(TrackWarning::DigitalSilence), None] {
            assert!(matches!(
                source.recv(Duration::from_secs(5)),
                SourceEvent::Packet(_)
            ));
            assert_eq!(source.warning(), warning);
        }
    }

    #[test]
    fn a_failure_reopens_and_marks_only_the_first_new_packet_resumed() {
        let first_stopped = Arc::new(AtomicBool::new(false));
        let initial = ScriptedSource::boxed(
            vec![packet(100), SourceEvent::Failed("unplugged".to_owned())],
            Arc::clone(&first_stopped),
        );
        let reopened = ScriptedSource::boxed(
            vec![packet(200), packet(300)],
            Arc::new(AtomicBool::new(false)),
        );
        let mut slot = Some(reopened);
        let mut source =
            Supervised::new(initial, move || Ok(slot.take().expect("one reopen")), None);
        assert_eq!(source.recv(Duration::ZERO), packet(100));
        assert_eq!(
            source.recv(Duration::ZERO),
            SourceEvent::Interrupted("unplugged".to_owned())
        );
        assert!(first_stopped.load(Ordering::Acquire));
        let event = source.recv(Duration::from_millis(200));
        let SourceEvent::Packet(first) = event else {
            panic!("expected reopened audio, got {event:?}");
        };
        assert!(first.resumed);
        let SourceEvent::Packet(second) = source.recv(Duration::ZERO) else {
            panic!("expected the reopened stream to continue");
        };
        assert!(!second.resumed);
    }

    #[test]
    fn an_unexpected_end_is_reopened() {
        let initial =
            ScriptedSource::boxed(vec![SourceEvent::Ended], Arc::new(AtomicBool::new(false)));
        let reopened = ScriptedSource::boxed(vec![packet(200)], Arc::new(AtomicBool::new(false)));
        let mut slot = Some(reopened);
        let mut source =
            Supervised::new(initial, move || Ok(slot.take().expect("one reopen")), None);
        assert_eq!(
            source.recv(Duration::ZERO),
            SourceEvent::Interrupted("audio capture ended unexpectedly".to_owned())
        );
        assert!(matches!(
            source.recv(Duration::from_millis(200)),
            SourceEvent::Packet(_)
        ));
    }

    #[test]
    fn a_stalled_stream_counts_as_failed() {
        let initial = ScriptedSource::boxed(Vec::new(), Arc::new(AtomicBool::new(false)));
        let mut source = Supervised::new(
            initial,
            || Err(RecorderError::Device("still missing".to_owned())),
            Some(Duration::from_secs(3)),
        );
        source.last_packet = Instant::now() - Duration::from_secs(4);
        assert_eq!(
            source.recv(Duration::ZERO),
            SourceEvent::Interrupted("audio capture stopped delivering audio".to_owned())
        );
    }

    #[test]
    fn queued_audio_is_read_before_a_stream_counts_as_stalled() {
        let stopped = Arc::new(AtomicBool::new(false));
        let initial = ScriptedSource::boxed(vec![packet(100)], Arc::clone(&stopped));
        let mut source = Supervised::new(
            initial,
            || Err(RecorderError::Device("not needed".to_owned())),
            Some(Duration::from_secs(3)),
        );
        source.last_packet = Instant::now() - Duration::from_secs(4);
        assert_eq!(source.recv(Duration::ZERO), packet(100));
        assert_eq!(source.recv(Duration::ZERO), SourceEvent::Timeout);
        assert!(!stopped.load(Ordering::Acquire));
    }

    #[test]
    fn stop_during_a_slow_open_returns_promptly_and_discards_the_late_source() {
        let initial = ScriptedSource::boxed(
            vec![SourceEvent::Failed("unplugged".to_owned())],
            Arc::new(AtomicBool::new(false)),
        );
        let late_stopped = Arc::new(AtomicBool::new(false));
        let (opened_tx, opened_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let late_flag = Arc::clone(&late_stopped);
        let mut source = Supervised::new(
            initial,
            move || {
                let _ = opened_tx.send(());
                let _ = release_rx.recv();
                Ok(ScriptedSource::boxed(Vec::new(), Arc::clone(&late_flag)))
            },
            None,
        );
        assert_eq!(
            source.recv(Duration::ZERO),
            SourceEvent::Interrupted("unplugged".to_owned())
        );
        assert_eq!(source.recv(Duration::from_millis(10)), SourceEvent::Timeout);
        opened_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the reopen starts");
        let began = Instant::now();
        source.stop();
        assert!(began.elapsed() < Duration::from_millis(100));
        let _ = release_tx.send(());
        let deadline = Instant::now() + Duration::from_secs(1);
        while !late_stopped.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::yield_now();
        }
        assert!(late_stopped.load(Ordering::Acquire));
        assert_eq!(source.recv(Duration::ZERO), SourceEvent::Ended);
    }

    #[test]
    fn backoff_doubles_and_a_healthy_stream_resets_it() {
        let initial = ScriptedSource::boxed(
            vec![packet(100), SourceEvent::Failed("first".to_owned())],
            Arc::new(AtomicBool::new(false)),
        );
        let mut source = Supervised::new(
            initial,
            || Err(RecorderError::Device("missing".to_owned())),
            None,
        );
        assert_eq!(source.recv(Duration::ZERO), packet(100));
        source.stream_started = Instant::now() - Duration::from_secs(2);
        assert_eq!(
            source.recv(Duration::ZERO),
            SourceEvent::Interrupted("first".to_owned())
        );
        assert!(source.next_open_at.is_some_and(|due| due <= Instant::now()));
        assert_eq!(source.take_retry_delay(), Duration::from_millis(500));
        assert_eq!(source.take_retry_delay(), Duration::from_secs(1));
        assert_eq!(source.retry_delay, Duration::from_secs(2));
        source.delivered_audio = true;
        source.stream_started = Instant::now() - Duration::from_secs(2);
        assert_eq!(
            source.interrupt("again".to_owned()),
            SourceEvent::Interrupted("again".to_owned())
        );
        assert_eq!(source.retry_delay, Duration::from_millis(500));
        assert!(source.next_open_at.is_some_and(|due| due <= Instant::now()));
    }
}
