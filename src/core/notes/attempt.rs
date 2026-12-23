use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::queue;
use crate::core::store_io;

const WORK: Duration = Duration::from_secs(110);
const CLEANUP: Duration = Duration::from_secs(10);

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_PROCESS_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Durable identity of a newly queued request, independent of the input revision.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Generation(String);

impl Generation {
    pub(super) fn new() -> io::Result<Self> {
        crate::core::device::random_id().map(Self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Identity {
    meeting: String,
    input_revision: Option<String>,
    generation: Generation,
    // A deferred job can start again in the same worker under the same generation.
    run: Generation,
    owner: Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Owner {
    pid: u32,
    started: u64,
}

#[cfg(windows)]
fn process_start(pid: u32) -> io::Result<Option<u64>> {
    crate::platform::update_processes::live_creation_time(pid)
}

#[cfg(target_os = "linux")]
fn process_start(pid: u32) -> io::Result<Option<u64>> {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    stat.rsplit_once(") ")
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .and_then(|start| start.parse().ok())
        .map(Some)
        .ok_or_else(|| store_io::invalid("Invalid process start time"))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn process_start(_: u32) -> io::Result<Option<u64>> {
    Ok(None)
}

impl Identity {
    fn signal(&self, root: &Path) -> io::Result<PathBuf> {
        let key = blake3::hash(&serde_json::to_vec(self)?);
        Ok(root
            .join("local/notes-controls")
            .join(key.to_hex().as_str()))
    }

    fn retire_signal(&self, root: &Path) -> io::Result<()> {
        let signal = self.signal(root)?;
        #[cfg(target_os = "linux")]
        {
            let parent = store_io::checked_parent_existing(&signal)?;
            fs::remove_file(parent.path.join(signal.file_name().unwrap()))
        }
        #[cfg(not(target_os = "linux"))]
        {
            store_io::reject_reparse(&signal)?;
            fs::remove_file(signal)
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_signal_for_test(&self, root: &Path) -> io::Result<()> {
        let path = self.signal(root)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, b"xx")
    }

    pub fn cancelled(&self, root: &Path) -> io::Result<bool> {
        let signal = self.signal(root)?;
        if let Some(parent) = signal.parent() {
            match fs::symlink_metadata(parent) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
                Ok(_) => {}
            }
        }
        match store_io::read_bounded(&signal, 1) {
            Ok(bytes) if bytes == b"1" => Ok(true),
            Ok(_) => Err(store_io::invalid("Invalid summary cancellation")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

pub fn active(root: &Path, meeting: &str) -> io::Result<Option<Identity>> {
    let Some(identity) = queue::read(root, meeting)?.and_then(|job| job.active_attempt) else {
        return Ok(None);
    };
    let live = identity.meeting == meeting
        && queue::job_owned(root, meeting)?
        && process_start(identity.owner.pid)? == Some(identity.owner.started);
    Ok(live.then_some(identity))
}

/// Signal exactly the observed run, even if another run starts during this call.
pub fn request_cancel(root: &Path, identity: &Identity) -> io::Result<bool> {
    if active(root, &identity.meeting)?.as_ref() != Some(identity) {
        return Ok(false);
    }
    let signal = identity.signal(root)?;
    if !matches!(identity.cancelled(root), Ok(true)) {
        store_io::atomic_write(&signal, b"1")?;
    }
    let current = active(root, &identity.meeting)?.as_ref() == Some(identity);
    if !current {
        let _ = identity.retire_signal(root);
    }
    Ok(current)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Cancelled,
    TimedOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub cause: Cause,
    pub cleanup_by: Instant,
}

pub struct Budget {
    work_by: Instant,
    stopped: Option<Stop>,
}

impl Budget {
    pub fn new(started: Instant) -> Self {
        Self {
            work_by: started + WORK,
            stopped: None,
        }
    }

    pub fn work_by(&self) -> Instant {
        self.work_by
    }

    pub fn stop(&mut self, now: Instant, cancelled: bool) -> Option<Stop> {
        if self.stopped.is_none() {
            let (cause, cleanup_from) = if now >= self.work_by {
                (Cause::TimedOut, self.work_by)
            } else if cancelled {
                (Cause::Cancelled, now)
            } else {
                return None;
            };
            self.stopped = Some(Stop {
                cause,
                cleanup_by: cleanup_from + CLEANUP,
            });
        }
        self.stopped
    }
}

pub struct Attempt {
    root: PathBuf,
    identity: Identity,
    budget: Budget,
}

thread_local! {
    static CURRENT_CANCEL: std::cell::RefCell<Option<(PathBuf, Identity)>> =
        const { std::cell::RefCell::new(None) };
}

pub(in crate::core) fn cancel_requested() -> bool {
    CURRENT_CANCEL.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|(root, identity)| identity.cancelled(root).unwrap_or(true))
    })
}

pub(super) struct CancelGuard(Option<(PathBuf, Identity)>);

impl Drop for CancelGuard {
    fn drop(&mut self) {
        CURRENT_CANCEL.with(|slot| {
            *slot.borrow_mut() = self.0.take();
        });
    }
}

pub(super) fn spawn_with_cancel(
    work: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let context = CURRENT_CANCEL.with(|slot| slot.borrow().clone());
    std::thread::spawn(move || {
        let _guard = context.map(|(root, identity)| {
            let previous = CURRENT_CANCEL.with(|slot| slot.borrow_mut().replace((root, identity)));
            CancelGuard(previous)
        });
        work();
    })
}

impl Attempt {
    pub(super) fn start(root: &Path, meeting: &str, job: &queue::Job) -> io::Result<Option<Self>> {
        let started = Instant::now();
        let pid = std::process::id();
        let lookup = process_start(pid);
        #[cfg(test)]
        let lookup = if FAIL_PROCESS_START.replace(false) {
            Err(io::ErrorKind::PermissionDenied.into())
        } else {
            lookup
        };
        let process_started = match lookup {
            Ok(Some(started)) => started,
            Ok(None) => return Ok(None),
            Err(_) => {
                let _ = queue::log(root, meeting, "attempt process lookup failed");
                return Ok(None);
            }
        };
        let run = Generation::new()?;
        Ok(Some(Self {
            root: root.to_owned(),
            identity: Identity {
                meeting: meeting.into(),
                input_revision: job.input_revision.clone(),
                generation: job.generation.clone().unwrap_or_else(|| run.clone()),
                run,
                owner: Owner {
                    pid,
                    started: process_started,
                },
            },
            budget: Budget::new(started),
        }))
    }

    pub(super) fn identity(&self) -> &Identity {
        &self.identity
    }

    pub(super) fn enter(&self) -> CancelGuard {
        let previous = CURRENT_CANCEL.with(|slot| {
            slot.borrow_mut()
                .replace((self.root.clone(), self.identity.clone()))
        });
        CancelGuard(previous)
    }

    pub fn stop(&mut self, now: Instant) -> io::Result<Option<Stop>> {
        if let Some(stop) = self.budget.stop(now, false) {
            return Ok(Some(stop));
        }
        Ok(self.budget.stop(now, self.identity.cancelled(&self.root)?))
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let _ = self.identity.retire_signal(&self.root);
    }
}
