//! Ported from Hex `src/meeting/runtime.rs` and the `MeetingMenuState` in Hex `src/meeting/watcher.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved. Hex's watcher detects calls from call applications and drives its own recorder; Sidenote's native watcher instead polls any [`RecorderBackend`] (the built-in recorder, so live status needs no Hex) and folds its status into the same tray state Hex shows. Call detection itself is not ported.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::backend::{RecorderBackend, RecorderStatus};
use crate::warning::TrackWarning;

/// The recording state a tray or capsule shows, mirroring Hex's `MeetingMenuState` without its chapters.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum LiveStatus {
    #[default]
    Idle,
    Starting,
    Recording {
        started: Instant,
        id: String,
        title: String,
        warning: Option<TrackWarning>,
    },
    Transcribing,
}

impl LiveStatus {
    /// Sets the recording's microphone warning; other states have none.
    pub fn source_warning(&mut self, warning: Option<TrackWarning>) {
        if let Self::Recording { warning: shown, .. } = self {
            *shown = warning;
        }
    }

    /// Folds one backend status poll into this state, as Hex's `follow` mirrors controller events. Re-entering Recording for the same id keeps its start instant, title, and warning.
    pub fn apply(&mut self, status: &RecorderStatus) {
        match status {
            RecorderStatus::Idle => *self = Self::Idle,
            RecorderStatus::Starting(_) => *self = Self::Starting,
            RecorderStatus::Recording { id, started_at_ms } => {
                let same =
                    matches!(self, Self::Recording { id: shown, .. } if shown == id.as_str());
                if !same {
                    *self = Self::Recording {
                        started: instant_from_started_at_ms(*started_at_ms),
                        id: id.as_str().to_owned(),
                        title: String::new(),
                        warning: None,
                    };
                }
            }
            RecorderStatus::Finishing(_) => *self = Self::Transcribing,
        }
    }

    /// The state this status folds to from idle, for a first poll.
    pub fn from_status(status: &RecorderStatus) -> Self {
        let mut state = Self::Idle;
        state.apply(status);
        state
    }
}

/// The instant `started_at_ms` (epoch milliseconds) happened, derived from
/// the clock now so a recording first seen mid-flight shows its real age.
/// A timestamp in the future or unrepresentably far back falls back to now.
fn instant_from_started_at_ms(started_at_ms: u64) -> Instant {
    let now = Instant::now();
    let epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(u64::MAX, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    now.checked_sub(Duration::from_millis(
        epoch_ms.saturating_sub(started_at_ms),
    ))
    .unwrap_or(now)
}

/// How long the watcher waits between polls: the caller's `poll` while a
/// meeting is shown, backing off to at least [`IDLE_POLL`] while idle so an
/// idle watcher does not wake the process several times a second
/// (adapted from Hex's idle backoff, MIT, hex 12157b471).
pub const IDLE_POLL: Duration = Duration::from_secs(2);

/// Unchanged idle polls before the backoff above applies.
pub const IDLE_BACKOFF_AFTER_POLLS: u32 = 4;

/// The poll delay for one watcher iteration.
pub fn poll_delay(poll: Duration, idle: bool) -> Duration {
    if idle { poll.max(IDLE_POLL) } else { poll }
}

/// Sleeps in short slices so `shutdown` lands promptly even during the
/// idle backoff.
fn sleep_poll(delay: Duration, shutdown: &AtomicBool) {
    let deadline = Instant::now() + delay;
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

/// Sends `status` without ever blocking past `shutdown`: a full channel is
/// retried briefly, and setting `shutdown` (or dropping the receiver) ends
/// the send. Returns whether the status was delivered.
fn send_status(
    events: &SyncSender<LiveStatus>,
    status: &LiveStatus,
    shutdown: &AtomicBool,
) -> bool {
    loop {
        match events.try_send(status.clone()) {
            Ok(()) => return true,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return false,
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                if shutdown.load(Ordering::Relaxed) {
                    return false;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Polls `backend` until `shutdown` is set, sending each changed [`LiveStatus`] on `events`. A status error folds to Idle, so a dead backend never leaves a stale Recording showing.
pub fn spawn_watcher(
    backend: Arc<dyn RecorderBackend>,
    poll: Duration,
    shutdown: Arc<AtomicBool>,
    events: SyncSender<LiveStatus>,
) -> JoinHandle<()> {
    let spare_release = Arc::new(AtomicBool::new(false));
    let spare = thread::Builder::new()
        .name("sidenote-recorder-watcher-spare".to_owned())
        .spawn({
            let shutdown = Arc::clone(&shutdown);
            let release = Arc::clone(&spare_release);
            move || {
                while !shutdown.load(Ordering::Relaxed) && !release.load(Ordering::Relaxed) {
                    thread::park_timeout(Duration::from_millis(1));
                }
            }
        });
    let watcher = thread::Builder::new()
        .name("sidenote-recorder-watcher".to_owned())
        .spawn(move || {
            let mut shown = LiveStatus::Idle;
            let mut sent_idle = false;
            let mut idle_polls = 0_u32;
            while !shutdown.load(Ordering::Relaxed) {
                let status = backend.status().unwrap_or(RecorderStatus::Idle);
                let mut next = shown.clone();
                next.apply(&status);
                if next != shown {
                    shown = next;
                    if !send_status(&events, &shown, &shutdown) {
                        return;
                    }
                    sent_idle = true;
                } else if !sent_idle {
                    if !send_status(&events, &shown, &shutdown) {
                        return;
                    }
                    sent_idle = true;
                }
                // Back off only once idle has held for a few polls, so a
                // recording that starts right after an idle spell is still
                // picked up at the caller's poll rate first.
                if matches!(shown, LiveStatus::Idle) {
                    idle_polls = idle_polls.saturating_add(1);
                } else {
                    idle_polls = 0;
                }
                sleep_poll(
                    poll_delay(poll, idle_polls >= IDLE_BACKOFF_AFTER_POLLS),
                    &shutdown,
                );
            }
        });
    match watcher {
        Ok(handle) => {
            spare_release.store(true, Ordering::Relaxed);
            if let Ok(spare) = spare {
                std::mem::forget(spare);
            }
            handle
        }
        Err(error) => match spare {
            Ok(handle) => handle,
            Err(_) => panic!("could not start the watcher thread: {error}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{
        Availability, BackendKind, RecorderError, RecordingId, StartRequest, StopReport,
    };
    use std::sync::Mutex;

    struct StubBackend {
        status: Mutex<RecorderStatus>,
    }

    impl RecorderBackend for StubBackend {
        fn kind(&self) -> BackendKind {
            BackendKind::Native
        }
        fn availability(&self) -> Availability {
            Availability::Ready
        }
        fn start(&self, _request: &StartRequest) -> Result<RecordingId, RecorderError> {
            Err(RecorderError::Busy)
        }
        fn stop(&self, _id: &RecordingId) -> Result<StopReport, RecorderError> {
            Err(RecorderError::NotRecording)
        }
        fn status(&self) -> Result<RecorderStatus, RecorderError> {
            Ok(self
                .status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone())
        }
        fn levels(&self) -> Result<Option<crate::backend::Levels>, RecorderError> {
            Ok(None)
        }
    }

    /// Idle wakeups (hex 12157b471): the watcher backs off to 2 s while
    /// idle and polls at the caller's rate while a meeting is shown.
    #[test]
    fn idle_polls_back_off_and_active_polls_do_not() {
        assert_eq!(
            poll_delay(Duration::from_millis(250), true),
            Duration::from_secs(2)
        );
        assert_eq!(
            poll_delay(Duration::from_millis(250), false),
            Duration::from_millis(250)
        );
        // A slower caller poll is never shortened.
        assert_eq!(
            poll_delay(Duration::from_secs(5), true),
            Duration::from_secs(5)
        );
    }

    #[test]
    fn statuses_fold_to_hexs_tray_states() {
        let id = RecordingId::new("1760000000000-1")
            .unwrap_or_else(|| RecordingId::new("1").unwrap_or_else(|| unreachable!("1 is valid")));
        let mut state = LiveStatus::Idle;
        state.apply(&RecorderStatus::Starting(id.clone()));
        assert_eq!(state, LiveStatus::Starting);
        state.apply(&RecorderStatus::Recording {
            id: id.clone(),
            started_at_ms: 1,
        });
        let LiveStatus::Recording {
            id: shown, warning, ..
        } = &state
        else {
            panic!("expected Recording, got {state:?}");
        };
        assert_eq!(shown, id.as_str());
        assert_eq!(*warning, None);
        let started = if let LiveStatus::Recording { started, .. } = state {
            started
        } else {
            unreachable!("recording")
        };
        state.source_warning(Some(TrackWarning::DigitalSilence));
        state.apply(&RecorderStatus::Recording {
            id: id.clone(),
            started_at_ms: 1,
        });
        assert!(
            matches!(state, LiveStatus::Recording { started: again, warning: Some(TrackWarning::DigitalSilence), .. } if again == started)
        );
        state.apply(&RecorderStatus::Finishing(id.clone()));
        assert_eq!(state, LiveStatus::Transcribing);
        state.apply(&RecorderStatus::Idle);
        assert_eq!(state, LiveStatus::Idle);
    }

    #[test]
    fn the_watcher_reports_status_changes_without_hex() {
        use std::sync::mpsc;
        let backend = Arc::new(StubBackend {
            status: Mutex::new(RecorderStatus::Idle),
        });
        let (sender, receiver) = mpsc::sync_channel(8);
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = spawn_watcher(
            backend.clone(),
            Duration::from_millis(1),
            Arc::clone(&shutdown),
            sender,
        );
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(2)),
            Ok(LiveStatus::Idle)
        );
        let recorded = RecordingId::new("42-1");
        if let Some(id) = recorded {
            *backend.status.lock().unwrap_or_else(|e| e.into_inner()) = RecorderStatus::Recording {
                id,
                started_at_ms: 1,
            };
            let seen = receiver
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|_| panic!("watcher did not report Recording"));
            assert!(matches!(seen, LiveStatus::Recording { .. }));
        }
        shutdown.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }
}
