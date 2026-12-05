use super::Runner;
use std::{
    collections::HashSet,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

pub type Outcome = Result<(Vec<Runner>, HashSet<String>), String>;

pub const TIMEOUT_SECONDS: f64 = 5.0;
const WORKER_LIMIT: usize = 2;
const TIMEOUT: &str = "Checking for agents took too long.";

/// Read and validate runner configuration without holding the writer lock.
pub fn snapshot() -> Result<Vec<Runner>, String> {
    super::load_runners(&super::state_dir(), false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Apply,
    Discard,
    Restart,
}

struct Attempt {
    result: Receiver<Outcome>,
    request: Request,
    deadline: f64,
}

pub enum Update {
    Finished(Outcome),
    Restart,
}

#[derive(Default)]
pub struct Worker {
    active: Option<Attempt>,
    stalled: Vec<Receiver<Outcome>>,
}

// These callers have superseded the request and can discard any completed result.
fn still_running(result: &Receiver<Outcome>) -> bool {
    matches!(result.try_recv(), Err(TryRecvError::Empty))
}

impl Worker {
    pub fn discard(&mut self) {
        if let Some(attempt) = &mut self.active {
            attempt.request = Request::Discard;
        }
    }

    pub fn pending(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|attempt| attempt.request != Request::Discard)
    }

    /// Returns the deadline when a worker starts. An active worker keeps its original deadline.
    pub fn start(
        &mut self,
        now: f64,
        load: impl FnOnce() -> Outcome + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<Option<f64>, String> {
        if let Some(attempt) = &mut self.active
            && still_running(&attempt.result)
        {
            attempt.request = Request::Restart;
            return Ok(None);
        }
        self.active = None;
        self.stalled.retain(still_running);
        if self.stalled.len() >= WORKER_LIMIT {
            return Err(format!("{TIMEOUT} Previous checks are still running."));
        }

        let (send, result) = mpsc::channel();
        thread::Builder::new()
            .spawn(move || {
                let _ = send.send(load());
                wake();
            })
            .map_err(|error| format!("Could not start runner discovery: {error}"))?;
        let deadline = now + TIMEOUT_SECONDS;
        self.active = Some(Attempt {
            result,
            request: Request::Apply,
            deadline,
        });
        Ok(Some(deadline))
    }

    pub fn poll(&mut self, now: f64, defer_result: bool) -> Option<Update> {
        let attempt = self.active.as_ref()?;
        let request = attempt.request;
        if now >= attempt.deadline {
            let expired = self.active.take().unwrap();
            if still_running(&expired.result) {
                self.stalled.push(expired.result);
            }
            return (request != Request::Discard).then(|| Update::Finished(Err(TIMEOUT.into())));
        }
        if defer_result {
            return None;
        }

        let result = match attempt.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("Runner discovery stopped.".into()),
        };
        self.active = None;
        match request {
            Request::Apply => Some(Update::Finished(result)),
            Request::Discard => None,
            Request::Restart => Some(Update::Restart),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::Sender, time::Duration};

    fn blocked(worker: &mut Worker, now: f64) -> (Sender<()>, Receiver<()>) {
        let (started, start) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let (finished, finish) = mpsc::channel();
        assert_eq!(
            worker.start(
                now,
                move || {
                    started.send(()).unwrap();
                    let _ = wait.recv();
                    Err("Late result".into())
                },
                move || {
                    let _ = finished.send(());
                },
            ),
            Ok(Some(now + TIMEOUT_SECONDS))
        );
        start.recv_timeout(Duration::from_secs(5)).unwrap();
        (release, finish)
    }

    #[test]
    fn deadline_releases_pending_state_and_caps_stalled_workers() {
        let mut worker = Worker::default();
        let mut probes = Vec::new();
        for count in 1..=WORKER_LIMIT {
            let now = (count - 1) as f64 * TIMEOUT_SECONDS;
            probes.push(blocked(&mut worker, now));
            assert!(worker.pending());
            assert!(worker.poll(now + TIMEOUT_SECONDS - 0.1, false).is_none());
            assert!(matches!(
                worker.poll(now + TIMEOUT_SECONDS, true),
                Some(Update::Finished(Err(error))) if error == TIMEOUT
            ));
            assert!(worker.active.is_none());
            assert_eq!(worker.stalled.len(), count);
        }
        let now = WORKER_LIMIT as f64 * TIMEOUT_SECONDS;
        assert_eq!(
            worker.start(now, || unreachable!(), || {}),
            Err(format!("{TIMEOUT} Previous checks are still running."))
        );
        assert!(worker.active.is_none());

        let (release, finished) = probes.remove(0);
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        let _retry = blocked(&mut worker, now);
        assert_eq!(worker.stalled.len(), WORKER_LIMIT - 1);
    }

    #[test]
    fn new_requests_coalesce_and_discarded_results_stay_discarded() {
        let mut worker = Worker::default();
        let (release, finished) = blocked(&mut worker, 0.0);
        worker.discard();
        assert!(!worker.pending());
        assert_eq!(worker.start(1.0, || unreachable!(), || {}), Ok(None));
        assert_eq!(worker.start(2.0, || unreachable!(), || {}), Ok(None));
        assert!(worker.pending());
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(worker.poll(3.0, false), Some(Update::Restart)));

        let (release, finished) = blocked(&mut worker, 4.0);
        worker.discard();
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(worker.poll(4.0, false).is_none());
        assert!(!worker.pending());
    }

    #[test]
    fn snapshot_does_not_take_the_configuration_lock_or_write_defaults() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("runners.json");
        let (started, start) = mpsc::channel();
        let guard = super::super::CONFIG.lock().unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                let result = super::super::load_runners(root.path(), false);
                started.send(result).unwrap();
            });
            let result = start.recv_timeout(Duration::from_secs(5));
            drop(guard);
            let runners = result.unwrap().unwrap();
            assert!(runners.iter().any(|runner| runner.name == "Codex Sol"));
        });
        assert!(!path.exists());
    }
}
