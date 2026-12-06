use super::Runner;
use std::{
    collections::HashSet,
    io::Read,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::Duration,
};

pub type Outcome = Result<(Vec<Runner>, HashSet<String>), String>;

pub const TIMEOUT_SECONDS: f64 = 5.0;
const WORKER_LIMIT: usize = 2;
const TIMEOUT: &str = "Checking for agents took too long.";
const STOPPED: &str = "Runner discovery stopped.";
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;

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
    probe: Shared,
}

/// The probe child, shared so the deadline can kill it and let the probe thread return.
#[derive(Default)]
struct Probe {
    child: Option<Child>,
    job: Option<crate::platform::ProcessJob>,
    cancelled: bool,
}

type Shared = Arc<Mutex<Probe>>;

fn lock(probe: &Shared) -> MutexGuard<'_, Probe> {
    probe.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cancel(probe: &Shared) {
    let mut probe = lock(probe);
    probe.cancelled = true;
    stop(&mut probe);
}

/// Kills the child and anything it started, so no descendant holds its stdout open.
fn stop(probe: &mut Probe) {
    if let Some(child) = &mut probe.child {
        // Linux children lead their own group (containment::configure). The unreaped leader
        // keeps the group id from being reused.
        #[cfg(target_os = "linux")]
        if matches!(child.try_wait(), Ok(None)) {
            sidenote_sync::containment::kill_group(child.id());
        }
        let _ = child.kill();
    }
    probe.job = None;
}

/// Windows closes the child with this process: its job kills everything in it on close. Unix
/// job attach needs the namespace launcher; `stop` kills the child's process group instead.
#[cfg(windows)]
fn contain(child: &mut Child) -> Result<Option<crate::platform::ProcessJob>, String> {
    match crate::platform::ProcessJob::attach(child) {
        Ok(job) => Ok(Some(job)),
        // A child that already exited has nothing left to contain.
        Err(_) if child.try_wait().is_ok_and(|status| status.is_some()) => Ok(None),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("Could not contain runner discovery: {error}"))
        }
    }
}

#[cfg(not(windows))]
fn contain(_child: &mut Child) -> Result<Option<crate::platform::ProcessJob>, String> {
    Ok(None)
}

/// Runs the child until it exits or `cancel` kills it. Its stdout is the JSON-encoded `Outcome`.
fn run_child(mut command: Command, shared: &Shared) -> Outcome {
    use crate::platform::CommandExt;
    let mut child = command
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start runner discovery: {error}"))?;
    let job = contain(&mut child)?;
    let stdout = child.stdout.take().ok_or(STOPPED)?;
    {
        let mut probe = lock(shared);
        probe.child = Some(child);
        probe.job = job;
        if probe.cancelled {
            stop(&mut probe);
        }
    }
    let mut output = Vec::new();
    let read = stdout.take(MAX_OUTPUT).read_to_end(&mut output);
    let success = loop {
        let state = lock(shared).child.as_mut().map(Child::try_wait);
        match state {
            Some(Ok(None)) => thread::sleep(Duration::from_millis(10)),
            Some(Ok(Some(status))) => break status.success(),
            _ => break false,
        }
    };
    let mut probe = lock(shared);
    probe.child = None;
    probe.job = None;
    drop(probe);
    if !success || read.is_err() {
        return Err(STOPPED.into());
    }
    serde_json::from_slice(&output)
        .unwrap_or_else(|_| Err("Runner discovery returned an unreadable result.".into()))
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
        self.begin(now, Shared::default(), |_| load(), wake)
    }

    /// Like `start`, but the probe is `command`, a child whose stdout is a JSON `Outcome`.
    /// The deadline kills it, so a hung probe frees its thread and its slot in the stalled cap.
    pub fn start_child(
        &mut self,
        now: f64,
        command: Command,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<Option<f64>, String> {
        let load = move |probe: Shared| run_child(command, &probe);
        self.begin(now, Shared::default(), load, wake)
    }

    fn begin(
        &mut self,
        now: f64,
        probe: Shared,
        load: impl FnOnce(Shared) -> Outcome + Send + 'static,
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
        let shared = probe.clone();
        thread::Builder::new()
            .spawn(move || {
                let _ = send.send(load(shared));
                wake();
            })
            .map_err(|error| format!("Could not start runner discovery: {error}"))?;
        let deadline = now + TIMEOUT_SECONDS;
        self.active = Some(Attempt {
            result,
            request: Request::Apply,
            deadline,
            probe,
        });
        Ok(Some(deadline))
    }

    pub fn poll(&mut self, now: f64, defer_result: bool) -> Option<Update> {
        let attempt = self.active.as_ref()?;
        let request = attempt.request;
        if now >= attempt.deadline {
            let expired = self.active.take().unwrap();
            cancel(&expired.probe);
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
            Err(TryRecvError::Disconnected) => Err(STOPPED.into()),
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
    use std::{sync::mpsc::Sender, time::Instant};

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

    const HUNG: &str = "SIDENOTE_TEST_HUNG_DISCOVERY_CHILD";

    // The synthetic probe child: the test binary re-run on this test. It sleeps only when the
    // variable is set, so a normal run passes at once.
    #[test]
    fn hung_discovery_child() {
        if std::env::var_os(HUNG).is_some() {
            thread::sleep(Duration::from_secs(300));
        }
    }

    fn child_command(hang: bool) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "core::runners::discovery::tests::hung_discovery_child",
        ]);
        if hang {
            command.env(HUNG, "1");
        } else {
            command.env_remove(HUNG);
        }
        command
    }

    fn woken() -> (impl FnOnce() + Send + 'static, Receiver<()>) {
        let (wake, exited) = mpsc::channel();
        (
            move || {
                let _ = wake.send(());
            },
            exited,
        )
    }

    #[test]
    fn killed_probe_children_free_capacity_for_a_later_refresh() {
        let mut worker = Worker::default();
        for count in 0..WORKER_LIMIT {
            let now = count as f64 * TIMEOUT_SECONDS;
            let (wake, exited) = woken();
            assert_eq!(
                worker.start_child(now, child_command(true), wake),
                Ok(Some(now + TIMEOUT_SECONDS))
            );
            // Wait for the child to run, so the deadline kills a live process.
            let give_up = Instant::now() + Duration::from_secs(30);
            let probe = worker.active.as_ref().unwrap().probe.clone();
            while lock(&probe).child.is_none() {
                assert!(Instant::now() < give_up, "probe child never started");
                thread::sleep(Duration::from_millis(5));
            }
            assert!(matches!(
                worker.poll(now + TIMEOUT_SECONDS, true),
                Some(Update::Finished(Err(error))) if error == TIMEOUT
            ));
            // The child sleeps for minutes, so the thread can only return because it was killed.
            exited.recv_timeout(Duration::from_secs(30)).unwrap();
        }

        let now = WORKER_LIMIT as f64 * TIMEOUT_SECONDS;
        let (wake, done) = woken();
        assert_eq!(
            worker.start(now, || Ok((Vec::new(), HashSet::new())), wake),
            Ok(Some(now + TIMEOUT_SECONDS))
        );
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            worker.poll(now, false),
            Some(Update::Finished(Ok((runners, found)))) if runners.is_empty() && found.is_empty()
        ));
        assert!(worker.stalled.is_empty());
    }

    // Closing the job is what ends the child when the app exits, so close it without a kill.
    #[cfg(windows)]
    #[test]
    fn closing_the_probe_job_kills_the_child() {
        let mut worker = Worker::default();
        let (wake, exited) = woken();
        worker.start_child(0.0, child_command(true), wake).unwrap();
        let probe = worker.active.as_ref().unwrap().probe.clone();
        let give_up = Instant::now() + Duration::from_secs(30);
        while lock(&probe).job.is_none() {
            assert!(Instant::now() < give_up, "probe child never started");
            thread::sleep(Duration::from_millis(5));
        }
        let job = lock(&probe).job.take();
        drop(job);
        exited.recv_timeout(Duration::from_secs(30)).unwrap();
    }

    // A descendant that inherits stdout would keep the probe thread reading after the kill.
    #[cfg(target_os = "linux")]
    #[test]
    fn deadline_kills_descendants_that_hold_the_output_open() {
        let mut worker = Worker::default();
        let (wake, exited) = woken();
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 300 & exec sleep 300"]);
        worker.start_child(0.0, command, wake).unwrap();
        let probe = worker.active.as_ref().unwrap().probe.clone();
        let give_up = Instant::now() + Duration::from_secs(30);
        while lock(&probe).child.is_none() {
            assert!(Instant::now() < give_up, "probe child never started");
            thread::sleep(Duration::from_millis(5));
        }
        // Let the shell start its background sleep before the deadline.
        thread::sleep(Duration::from_millis(300));
        assert!(matches!(
            worker.poll(TIMEOUT_SECONDS, true),
            Some(Update::Finished(Err(error))) if error == TIMEOUT
        ));
        exited.recv_timeout(Duration::from_secs(30)).unwrap();
    }

    #[test]
    fn child_with_unreadable_output_reports_an_error_and_exits() {
        let mut worker = Worker::default();
        let (wake, exited) = woken();
        assert_eq!(
            worker.start_child(0.0, child_command(false), wake),
            Ok(Some(TIMEOUT_SECONDS))
        );
        exited.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(matches!(
            worker.poll(1.0, false),
            Some(Update::Finished(Err(error))) if error.contains("unreadable")
        ));
        assert!(worker.stalled.is_empty());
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
