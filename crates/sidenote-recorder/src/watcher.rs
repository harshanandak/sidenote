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
                    let _ = started_at_ms;
                    *self = Self::Recording {
                        started: Instant::now(),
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

/// Polls `backend` until `shutdown` is set, sending each changed [`LiveStatus`] on `events`. A status error folds to Idle, so a dead backend never leaves a stale Recording showing.
pub fn spawn_watcher(
    backend: Arc<dyn RecorderBackend>,
    poll: Duration,
    shutdown: Arc<AtomicBool>,
    events: SyncSender<LiveStatus>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("sidenote-recorder-watcher".to_owned())
        .spawn(move || {
            let mut shown = LiveStatus::Idle;
            let mut sent_idle = false;
            while !shutdown.load(Ordering::Relaxed) {
                let status = backend.status().unwrap_or(RecorderStatus::Idle);
                let mut next = shown.clone();
                next.apply(&status);
                if next != shown {
                    shown = next;
                    sent_idle = false;
                    if events.send(shown.clone()).is_err() {
                        return;
                    }
                } else if !sent_idle {
                    sent_idle = true;
                    if events.send(shown.clone()).is_err() {
                        return;
                    }
                }
                thread::sleep(poll);
            }
        })
        .unwrap_or_else(|_| thread::spawn(move || {}))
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
