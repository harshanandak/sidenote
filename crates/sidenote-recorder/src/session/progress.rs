//! How far transcription startup has got, so stopping a recording waits for a
//! slow model load without waiting forever. Sidenote's own; Hex has no counterpart.

use std::{
    sync::{Arc, Condvar, Mutex, atomic::AtomicUsize},
    time::{Duration, Instant},
};

use super::lock;

/// Transcription startup progress shared by the transcription worker and
/// `finish`. The worker continuously owns and drains `jobs`; these fields only
/// tell stop when loading finished and whether the startup backlog is making
/// progress.
pub(super) struct TranscriptionProgress {
    pub(super) state: Mutex<TranscriptionProgressState>,
    changed: Condvar,
    /// Chunks taken up so far, whatever became of them.
    pub(super) chunks_taken: AtomicUsize,
}

pub(super) struct TranscriptionProgressState {
    #[cfg(test)]
    pub(super) test_now: Option<Instant>,
    pub(super) factory_started_at: Instant,
    factory_finished: bool,
    backlog_total: usize,
    backlog_completed: usize,
    backlog_progress_at: Option<Instant>,
    worker_ended: bool,
}

impl TranscriptionProgressState {
    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.test_now {
            return now;
        }
        Instant::now()
    }
}

impl TranscriptionProgress {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(TranscriptionProgressState {
                #[cfg(test)]
                test_now: None,
                factory_started_at: Instant::now(),
                factory_finished: false,
                backlog_total: 0,
                backlog_completed: 0,
                backlog_progress_at: None,
                worker_ended: false,
            }),
            changed: Condvar::new(),
            chunks_taken: AtomicUsize::new(0),
        }
    }

    pub(super) fn note_factory_started(&self) {
        let mut state = lock(&self.state);
        state.factory_started_at = Instant::now();
        drop(state);
        self.changed.notify_all();
    }

    pub(super) fn note_factory_done(&self, backlog_total: usize) {
        let mut state = lock(&self.state);
        state.factory_finished = true;
        state.backlog_total = backlog_total;
        if backlog_total > 0 {
            state.backlog_progress_at = Some(state.now());
        }
        drop(state);
        self.changed.notify_all();
    }

    fn note_backlog_completed(&self) {
        let mut state = lock(&self.state);
        state.backlog_completed += 1;
        state.backlog_progress_at = Some(state.now());
        drop(state);
        self.changed.notify_all();
    }

    fn note_worker_ended(&self) {
        let mut state = lock(&self.state);
        state.worker_ended = true;
        drop(state);
        self.changed.notify_all();
    }

    pub(super) fn finish_guard(self: &Arc<Self>) -> TranscriptionProgressGuard {
        TranscriptionProgressGuard {
            progress: Arc::clone(self),
        }
    }

    /// Waits for factory completion, bounded by the existing worker Load
    /// timeout, then waits for the startup backlog to drain. The backlog
    /// inactivity clock is the worker's own completion timestamp: it starts
    /// when draining starts after the load and resets whenever a chunk
    /// finishes. The result is false when either bound is consumed, so the
    /// caller does not wait the same bound again.
    pub(super) fn wait_for_startup(
        &self,
        load_timeout: Duration,
        inactivity_timeout: Duration,
    ) -> bool {
        let mut guard = lock(&self.state);
        loop {
            if guard.factory_finished || guard.worker_ended {
                break;
            }
            let elapsed = guard.now().duration_since(guard.factory_started_at);
            if elapsed >= load_timeout {
                return false;
            }
            let remaining = load_timeout - elapsed;
            let (next, _) = self
                .changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
        loop {
            if guard.worker_ended || guard.backlog_completed >= guard.backlog_total {
                return true;
            }
            let now = guard.now();
            let inactive = now.duration_since(guard.backlog_progress_at.unwrap_or(now));
            if inactive >= inactivity_timeout {
                return false;
            }
            let remaining = inactivity_timeout - inactive;
            let (next, _) = self
                .changed
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
    }
}

/// Marks transcription ended even when the worker thread unwinds.
pub(super) struct TranscriptionProgressGuard {
    progress: Arc<TranscriptionProgress>,
}

impl Drop for TranscriptionProgressGuard {
    fn drop(&mut self) {
        self.progress.note_worker_ended();
    }
}

/// Marks one startup-backlog chunk as attempted when its loop iteration
/// finishes, including every early-continue path.
pub(super) struct BacklogJobProgress<'a> {
    pub(super) progress: &'a TranscriptionProgress,
}

impl Drop for BacklogJobProgress<'_> {
    fn drop(&mut self) {
        self.progress.note_backlog_completed();
    }
}
