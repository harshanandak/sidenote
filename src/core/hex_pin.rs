use super::{file_reads, store_io};
use crate::hex_policy::{self, Backend, Error};
use crate::hex_policy::{Ownership, RegistryValue, disabled_value};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    fs::File,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) enum Phase {
    Pending(Pending),
    Ready,
    Failed(Failed),
    Unmanaged,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) enum Pending {
    Missing,
    AwaitExit,
    AwaitLaunch,
    PolicyUncertain,
    PolicyFinalize,
    ReverseFinalize,
    Busy,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) enum Failed {
    RejectedInstall,
    PolicyConflict,
    InvalidJournal,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
enum Direction {
    Apply,
    Reverse,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
enum Outcome {
    Intent,
    Succeeded,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    generation: u64,
    direction: Direction,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expected: Option<RegistryValue>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    replacement: Option<RegistryValue>,
    outcome: Outcome,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Journal {
    schema: u8,
    manifest_fingerprint: [u8; 32],
    phase: Phase,
    generation: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    ownership: Option<Ownership>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    operation: Option<Operation>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    exit_after_apply: Option<u64>,
    #[serde(default)]
    rejection_attempts: u8,
    #[serde(default)]
    rejection_install: String,
    #[serde(default)]
    accepted: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate: Option<String>,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            schema: 1,
            manifest_fingerprint: fingerprint(),
            phase: Phase::Unmanaged,
            generation: 0,
            ownership: None,
            operation: None,
            exit_after_apply: None,
            rejection_attempts: 0,
            rejection_install: String::new(),
            accepted: None,
            candidate: None,
        }
    }
}

fn fingerprint() -> [u8; 32] {
    *blake3::hash(crate::hex_dependency::PACKAGED.as_bytes()).as_bytes()
}

impl Journal {
    fn valid(&self) -> bool {
        if self.schema != 1 {
            return false;
        }
        let (Some(op), Some(ownership)) = (&self.operation, &self.ownership) else {
            return self.operation.is_none()
                && self.ownership.is_none()
                && self.exit_after_apply.is_none()
                && !matches!(
                    self.phase,
                    Phase::Ready
                        | Phase::Pending(
                            Pending::PolicyUncertain
                                | Pending::PolicyFinalize
                                | Pending::ReverseFinalize
                        )
                );
        };
        if op.generation == 0 || op.generation != self.generation || self.phase == Phase::Unmanaged
        {
            return false;
        }
        let (prior, disabled) = match op.direction {
            Direction::Apply => (&op.expected, &op.replacement),
            Direction::Reverse => (&op.replacement, &op.expected),
        };
        let applied = !ownership.is_pending();
        let witnessed = self.exit_after_apply == Some(self.generation);
        let successful_apply = op.direction == Direction::Apply && op.outcome == Outcome::Succeeded;
        prior.as_ref() == ownership.previous()
            && disabled.as_ref() == Some(&disabled_value())
            && (self.exit_after_apply.is_none() || (witnessed && successful_apply && applied))
            && (self.phase != Phase::Ready || witnessed)
            && match op.direction {
                Direction::Apply => !applied || successful_apply,
                Direction::Reverse => applied,
            }
    }

    fn clear_policy(&mut self) {
        self.phase = Phase::Unmanaged;
        self.ownership = None;
        self.operation = None;
        self.exit_after_apply = None;
        self.rejection_attempts = 0;
        self.rejection_install.clear();
    }
}

type Result<T> = std::result::Result<T, Phase>;
const INVALID: Phase = Phase::Failed(Failed::InvalidJournal);
const CONFLICT: Phase = Phase::Failed(Failed::PolicyConflict);
const UNCERTAIN: Phase = Phase::Pending(Pending::PolicyUncertain);
const APPLY_FINALIZE: Phase = Phase::Pending(Pending::PolicyFinalize);
const REVERSE_FINALIZE: Phase = Phase::Pending(Pending::ReverseFinalize);
/// Startup re-tests a rejected install at most this many times for the same install and pin.
#[cfg(windows)]
pub(crate) const REJECTION_ATTEMPTS: u8 = 3;

pub(crate) struct Session {
    _lock: File,
    path: PathBuf,
    journal: RefCell<Journal>,
    replaced: Cell<bool>,
    write_failed: Cell<bool>,
}

impl Session {
    pub(crate) fn open(root: &Path) -> Result<Self> {
        let lock = store_io::try_lock(&root.join("journal.lock")).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock
                || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)))
            {
                Phase::Pending(Pending::Busy)
            } else {
                INVALID
            }
        })?;
        let path = root.join("journal.json");
        let journal: Journal = store_io::read_fresh(&path).map_err(|_| INVALID)?;
        if !journal.valid() {
            return Err(INVALID);
        }
        Ok(Self {
            _lock: lock,
            path,
            journal: RefCell::new(journal),
            replaced: Cell::new(false),
            write_failed: Cell::new(false),
        })
    }

    #[cfg(windows)]
    pub(crate) fn refuses_detection(&self) -> bool {
        let journal = self.journal.borrow();
        matches!(
            journal.phase,
            Phase::Failed(Failed::RejectedInstall | Failed::InvalidJournal)
                | Phase::Pending(
                    Pending::PolicyUncertain | Pending::PolicyFinalize | Pending::ReverseFinalize
                )
        ) || journal
            .operation
            .as_ref()
            .is_some_and(|op| op.direction == Direction::Reverse)
            || journal
                .ownership
                .as_ref()
                .is_some_and(Ownership::is_pending)
    }

    #[cfg(windows)]
    pub(crate) fn phase(&self) -> Phase {
        self.journal.borrow().phase
    }

    #[cfg(windows)]
    pub(crate) fn set_phase(&self, phase: Phase) -> io::Result<()> {
        if self.journal.borrow().phase == phase {
            return Ok(());
        }
        self.save(|journal| {
            if journal.phase == Phase::Failed(Failed::RejectedInstall) {
                journal.rejection_attempts = 0;
                journal.rejection_install.clear();
            }
            if phase == Phase::Failed(Failed::RejectedInstall) {
                journal.candidate = None;
            }
            journal.phase = phase;
        })
    }

    /// True when this journal last worked against a different pinned manifest.
    #[cfg(windows)]
    pub(crate) fn pin_changed(&self) -> bool {
        self.journal.borrow().manifest_fingerprint != fingerprint()
    }

    /// Startup re-tests a rejection, but the count persists, so the same install under the same pin
    /// cannot retry on every start forever. A different install or a newer pin starts a new budget.
    #[cfg(windows)]
    pub(crate) fn retry_rejection(&self, install: &str, pin_changed: bool) -> Result<bool> {
        if self.journal.borrow().phase != Phase::Failed(Failed::RejectedInstall) {
            return Ok(true);
        }
        let attempts = {
            let journal = self.journal.borrow();
            if pin_changed || journal.rejection_install != install {
                0
            } else {
                journal.rejection_attempts
            }
        };
        if attempts >= REJECTION_ATTEMPTS {
            return Ok(false);
        }
        self.save(|journal| {
            journal.rejection_attempts = attempts.saturating_add(1);
            journal.rejection_install = install.into();
        })
        .map_err(|_| INVALID)?;
        Ok(true)
    }

    /// Records the exact install a reconcile accepted despite the pin disagreement, so detection
    /// does not reject again what Hex itself was seen answering with. Reconcile clears it before
    /// deciding anything and records it only on the path that re-confirmed the same install.
    #[cfg(windows)]
    pub(crate) fn accept(&self, install: Option<&str>) -> io::Result<()> {
        if self.journal.borrow().accepted.as_deref() == install {
            return Ok(());
        }
        self.save(|journal| journal.accepted = install.map(Into::into))
    }

    #[cfg(windows)]
    pub(crate) fn accepted(&self) -> Option<String> {
        self.journal.borrow().accepted.clone()
    }

    /// Records the install a reconcile inspected before waiting for Hex to answer. Detection
    /// trusts the on-disk build only while it is still exactly this install.
    #[cfg(windows)]
    pub(crate) fn record_candidate(&self, install: Option<&str>) -> io::Result<()> {
        if self.journal.borrow().candidate.as_deref() == install {
            return Ok(());
        }
        self.save(|journal| journal.candidate = install.map(Into::into))
    }

    #[cfg(windows)]
    pub(crate) fn candidate(&self) -> Option<String> {
        self.journal.borrow().candidate.clone()
    }

    /// Tests only: simulates a Sidenote update that ships a different pinned manifest.
    #[cfg(all(windows, test))]
    pub(crate) fn stale_pin_for_test(&self) -> io::Result<()> {
        self.save(|journal| journal.manifest_fingerprint = [7; 32])
    }

    #[cfg(all(windows, test))]
    pub(crate) fn rejection_attempts(&self) -> u8 {
        self.journal.borrow().rejection_attempts
    }

    #[cfg(windows)]
    pub(crate) fn invalidate_ready(&self) -> io::Result<()> {
        let manifest = fingerprint();
        let journal = self.journal.borrow();
        if journal.phase != Phase::Ready && journal.manifest_fingerprint == manifest {
            return Ok(());
        }
        let pin_changed = journal.manifest_fingerprint != manifest;
        drop(journal);
        self.save(|journal| {
            if pin_changed && journal.phase == Phase::Failed(Failed::RejectedInstall) {
                journal.rejection_attempts = 0;
                journal.rejection_install.clear();
            }
            journal.manifest_fingerprint = manifest;
            if journal.phase == Phase::Ready {
                journal.phase = Phase::Pending(Pending::AwaitExit);
            }
        })
    }

    #[cfg(windows)]
    pub(crate) fn applied(&self) -> bool {
        self.journal.borrow().ownership.is_some()
    }

    #[cfg(windows)]
    pub(crate) fn witnessed(&self) -> bool {
        self.journal.borrow().exit_after_apply.is_some()
    }

    #[cfg(windows)]
    pub(crate) fn witness_exit(&self) -> Result<Phase> {
        let phase = Phase::Pending(Pending::AwaitLaunch);
        self.save(|journal| {
            journal.exit_after_apply = Some(journal.generation);
            journal.phase = phase;
        })
        .map_err(|_| INVALID)?;
        Ok(phase)
    }

    #[cfg(windows)]
    pub(crate) fn recover(&self, registry: &mut impl Backend) -> Result<bool> {
        let result = apply_locked(self, registry, false);
        if let Err(phase) = result
            && self.journal.borrow().phase != Phase::Failed(Failed::RejectedInstall)
        {
            self.set_phase(phase).map_err(|_| INVALID)?;
        }
        result
    }

    fn save(&self, change: impl FnOnce(&mut Journal)) -> io::Result<()> {
        if self.write_failed.get() {
            return Err(io::Error::other(
                "Hex policy journal write failed earlier in this session",
            ));
        }
        let mut next = self.journal.borrow().clone();
        change(&mut next);
        let bytes = serde_json::to_vec_pretty(&next)?;
        if !next.valid() || bytes.len() as u64 > file_reads::SUMMARY_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Hex policy journal",
            ));
        }
        // The file may already have been published when the write returns an error.
        #[cfg(not(test))]
        store_io::atomic_write_checked(&self.path, &bytes, |_| Ok(()))
            .inspect_err(|_| self.write_failed.set(true))?;
        #[cfg(test)]
        tests::before_save()
            .and_then(|()| {
                store_io::atomic_write_checked(&self.path, &bytes, tests::check_write_stage)
            })
            .inspect_err(|_| self.write_failed.set(true))?;
        self.journal.replace(next);
        Ok(())
    }

    fn begin(&self, direction: Direction, ownership: &Ownership) -> io::Result<()> {
        let generation = self
            .journal
            .borrow()
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Hex policy generation exhausted"))?;
        let prior = ownership.previous().cloned();
        let disabled = Some(disabled_value());
        let (expected, replacement, phase) = match direction {
            Direction::Apply => (prior, disabled, UNCERTAIN),
            Direction::Reverse => (disabled, prior, REVERSE_FINALIZE),
        };
        self.save(|journal| {
            journal.generation = generation;
            journal.phase = phase;
            journal.ownership = Some(ownership.clone());
            journal.exit_after_apply = None;
            if direction == Direction::Apply {
                journal.manifest_fingerprint = fingerprint();
            }
            journal.operation = Some(Operation {
                generation,
                direction,
                expected,
                replacement,
                outcome: Outcome::Intent,
            });
        })
    }

    fn finish_apply(&self) -> io::Result<()> {
        self.save(|journal| {
            journal.ownership.as_mut().unwrap().mark_applied();
            journal.phase = Phase::Pending(Pending::AwaitExit);
        })
    }

    fn receipt(&self) -> io::Result<()> {
        self.save(|journal| {
            let operation = journal.operation.as_mut().unwrap();
            operation.outcome = Outcome::Succeeded;
            if operation.direction == Direction::Apply {
                journal.phase = APPLY_FINALIZE;
            }
        })
    }

    fn finish_reverse(&self) -> Result<()> {
        self.save(Journal::clear_policy)
            .map_err(|_| REVERSE_FINALIZE)
    }
}

#[cfg(windows)]
pub(crate) fn root() -> Option<PathBuf> {
    if let Some(path) = super::paths::data() {
        let normalized = |path: &Path| {
            PathBuf::from(
                path.to_string_lossy()
                    .trim_start_matches(r"\\?\")
                    .replace('/', "\\")
                    .to_lowercase(),
            )
        };
        let roaming = crate::platform::data_home();
        if !path.is_absolute()
            || !roaming.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || normalized(&path).starts_with(normalized(&roaming))
        {
            return None;
        }
        return Some(path.join("local/hex-pin"));
    }
    let local = crate::platform::local_home();
    local
        .is_absolute()
        .then(|| local.join("Sidenote/updates/hex-pin"))
}

struct Journaled<'a, B> {
    backend: &'a mut B,
    session: &'a Session,
}

impl<B: Backend> Backend for Journaled<'_, B> {
    fn read(&mut self) -> io::Result<Option<RegistryValue>> {
        self.backend.read()
    }

    fn replace(
        &mut self,
        expected: Option<&RegistryValue>,
        replacement: Option<&RegistryValue>,
    ) -> std::result::Result<(), Error> {
        self.backend.replace(expected, replacement)?;
        self.session.replaced.set(true);
        self.session.receipt()?;
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn load_in(root: &Path) -> Result<Journal> {
    Ok(Session::open(root)?.journal.into_inner())
}

#[cfg(test)]
pub(super) fn apply_in(root: &Path, registry: &mut impl Backend) -> Result<Journal> {
    let session = Session::open(root)?;
    apply_locked(&session, registry, true)?;
    Ok(session.journal.into_inner())
}

pub(crate) fn apply_locked(
    session: &Session,
    registry: &mut impl Backend,
    enroll: bool,
) -> Result<bool> {
    let saved = session.journal.borrow().clone();
    if let Some(op) = &saved.operation {
        if op.direction == Direction::Reverse {
            if op.outcome == Outcome::Intent {
                if enroll {
                    return Err(REVERSE_FINALIZE);
                }
                match registry.read().map_err(|_| REVERSE_FINALIZE)? {
                    value if value == op.replacement => {}
                    value if value == op.expected => return Err(REVERSE_FINALIZE),
                    _ => return Err(CONFLICT),
                }
            }
            session.finish_reverse()?;
            return Ok(true);
        }
        if op.outcome == Outcome::Intent {
            return Err(UNCERTAIN);
        }
        if registry.read().map_err(|_| UNCERTAIN)? != Some(disabled_value()) {
            return Err(CONFLICT);
        }
        if saved.ownership.as_ref().is_some_and(Ownership::is_pending) {
            session.finish_apply().map_err(|_| APPLY_FINALIZE)?;
        }
    } else if enroll {
        let mut backend = Journaled {
            backend: registry,
            session,
        };
        let result = hex_policy::apply(&mut backend, &mut None, |record| match record {
            Some(record) if record.is_pending() => session.begin(Direction::Apply, record),
            Some(_) => session.finish_apply(),
            // The policy replace succeeded, but the receipt save failed. Keep the Intent.
            None if session.replaced.get() => Ok(()),
            None => session.save(Journal::clear_policy),
        });
        if let Err(error) = result {
            let state = session.journal.borrow();
            return Err(if state.operation.is_some() {
                state.phase
            } else if matches!(error, Error::Conflict) {
                CONFLICT
            } else {
                UNCERTAIN
            });
        }
    }
    Ok(false)
}

#[cfg(test)]
pub(super) fn unmanage_in(root: &Path, registry: &mut impl Backend) -> Result<Journal> {
    let session = Session::open(root)?;
    let saved = session.journal.borrow().clone();
    let Some(operation) = saved.operation.as_ref() else {
        return Ok(saved);
    };
    let mut ownership = saved.ownership.unwrap();
    let needs_restore = match (operation.direction, operation.outcome) {
        (Direction::Apply, Outcome::Intent) => return Err(UNCERTAIN),
        (Direction::Apply, Outcome::Succeeded)
            if registry.read().map_err(|_| REVERSE_FINALIZE)? == operation.expected =>
        {
            false
        }
        (Direction::Apply, Outcome::Succeeded) => {
            if ownership.is_pending() {
                session.finish_apply().map_err(|_| APPLY_FINALIZE)?;
                ownership.mark_applied();
            }
            session
                .begin(Direction::Reverse, &ownership)
                .map_err(|_| REVERSE_FINALIZE)?;
            true
        }
        (Direction::Reverse, Outcome::Succeeded) => false,
        (Direction::Reverse, Outcome::Intent) => {
            match registry.read().map_err(|_| REVERSE_FINALIZE)? {
                current if current == operation.replacement => false,
                // A later writer could have chosen the same disabled value.
                current if current == operation.expected => return Err(REVERSE_FINALIZE),
                _ => return Err(CONFLICT),
            }
        }
    };
    if needs_restore {
        let mut backend = Journaled {
            backend: registry,
            session: &session,
        };
        hex_policy::reverse(&mut backend, &mut Some(ownership)).map_err(|error| match error {
            Error::Conflict => CONFLICT,
            _ => REVERSE_FINALIZE,
        })?;
    }
    session.finish_reverse()?;
    Ok(session.journal.into_inner())
}

#[cfg(test)]
mod tests;

#[cfg(all(windows, test))]
pub(crate) use tests::{Fake as FakeRegistry, fail_save};
