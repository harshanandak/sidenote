use super::{file_reads, store_io};
use crate::hex_policy::{Ownership, RegistryValue, disabled_value};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs::File,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) enum Phase {
    Pending(Pending),
    Ready,
    Failed(Failed),
    Unmanaged,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) enum Pending {
    Missing,
    AwaitExit,
    AwaitLaunch,
    PolicyUncertain,
    PolicyFinalize,
    ReverseFinalize,
    Busy,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) enum Failed {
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
#[serde(deny_unknown_fields)]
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
}

type Result<T> = std::result::Result<T, Phase>;
const INVALID: Phase = Phase::Failed(Failed::InvalidJournal);

struct Session {
    _lock: File,
    path: PathBuf,
    journal: RefCell<Journal>,
}

impl Session {
    fn open(root: &Path) -> Result<Self> {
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
        })
    }

    fn save(&self, change: impl FnOnce(&mut Journal)) -> io::Result<()> {
        let mut next = self.journal.borrow().clone();
        change(&mut next);
        if !next.valid() || serde_json::to_vec_pretty(&next)?.len() as u64 > file_reads::SUMMARY_MAX
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Hex policy journal",
            ));
        }
        store_io::write(&self.path, &next)?;
        self.journal.replace(next);
        Ok(())
    }
}

pub(super) fn load_in(root: &Path) -> Result<Journal> {
    Ok(Session::open(root)?.journal.into_inner())
}

#[cfg(test)]
mod tests;
