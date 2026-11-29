use super::log_writer;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const JOURNAL: &str = "auto-apply-attempts.json";
const FALLBACK: &str = "auto-apply-fallback.json";
const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ApplyIntent {
    Automatic,
    Manual,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum ApplyOutcome {
    Skipped,
    HandedOff,
}

#[derive(Clone, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Target {
    package_id: String,
    channel: String,
    version: String,
}

impl Target {
    pub(super) fn new(package_id: &str, channel: &str, version: &str) -> Self {
        Self {
            package_id: package_id.into(),
            channel: channel.into(),
            version: version.into(),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Attempts {
    schema_version: Schema,
    targets: BTreeSet<Target>,
}

#[derive(Default, Deserialize, Serialize)]
enum Schema {
    #[default]
    V1,
}

fn check_size(len: usize) -> io::Result<()> {
    if len > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update attempt state exceeds its size limit",
        ));
    }
    Ok(())
}

fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    check_size(bytes.len())?;
    Ok(bytes)
}

impl Attempts {
    fn read(path: &Path) -> io::Result<Self> {
        match read_bounded(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn merge(&mut self, fallback: &Self) -> bool {
        let len = self.targets.len();
        self.targets.extend(fallback.targets.iter().cloned());
        self.targets.len() != len
    }

    fn already_attempted(&self, target: &Target) -> bool {
        self.targets.contains(target)
    }

    fn reserve(mut self, path: &Path, target: &Target, merged: bool) -> io::Result<()> {
        if self.targets.insert(target.clone()) || merged {
            let bytes = serde_json::to_vec(&self)?;
            check_size(bytes.len())?;
            let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            temp.write_all(&bytes)?;
            temp.as_file().sync_all()?;
            crate::platform::replace_file(&temp.into_temp_path(), path)?;
        }
        Ok(())
    }
}

pub(super) fn observe_startup(directory: &Path, installed: &str) -> Option<Version> {
    let bytes = read_bounded(&directory.join(crate::updates::CONFIRMATION_TARGET)).ok()?;
    let target: String = serde_json::from_slice(&bytes).ok()?;
    let version: Version = target.parse().ok()?;
    if version <= installed.parse().ok()? {
        return None;
    }
    [JOURNAL, FALLBACK]
        .iter()
        .any(|name| {
            Attempts::read(&directory.join(name))
                .is_ok_and(|state| state.targets.iter().any(|key| key.version == target))
        })
        .then_some(version)
}

// The caller holds update-check admission across both reads, reservation, and spawn.
pub(super) fn handoff<T>(
    directory: &Path,
    target: Target,
    intent: ApplyIntent,
    prepare: impl FnOnce() -> Result<T, String>,
    launch: impl FnOnce(T) -> Result<(), String>,
) -> Result<ApplyOutcome, String> {
    let path = directory.join(JOURNAL);
    let fallback_path = directory.join(FALLBACK);
    let mut journal = Attempts::read(&path);
    let fallback = Attempts::read(&fallback_path);
    let merged = match (&mut journal, &fallback) {
        (Ok(primary), Ok(fallback)) => primary.merge(fallback),
        _ => false,
    };
    let version = target.version.parse().ok();
    let report = |phase, error: &io::Error| {
        log_writer::event(phase, version.as_ref(), error.raw_os_error(), false);
    };
    if intent == ApplyIntent::Automatic {
        if let Some(error) = journal.as_ref().err().or(fallback.as_ref().err()) {
            report("handoff_attempt_state_unavailable", error);
            return Ok(ApplyOutcome::Skipped);
        }
        if let Ok(state) = journal.as_ref()
            && state.already_attempted(&target)
        {
            // Keep the fallback receipt even when the primary merge succeeds.
            let _ = journal
                .and_then(|state| state.reserve(&path, &target, merged))
                .inspect_err(|error| report("handoff_attempt_state_unavailable", error));
            return Ok(ApplyOutcome::Skipped);
        }
    }
    let ready = prepare()?;
    if let Err(error) = journal.and_then(|state| state.reserve(&path, &target, merged)) {
        report("handoff_attempt_state_unavailable", &error);
        if intent == ApplyIntent::Automatic {
            return Ok(ApplyOutcome::Skipped);
        }
        let _ = fallback
            .and_then(|state| state.reserve(&fallback_path, &target, false))
            .inspect_err(|error| report("handoff_attempt_fallback_unavailable", error));
    }
    launch(ready)?;
    Ok(ApplyOutcome::HandedOff)
}

#[cfg(test)]
mod tests {
    use super::super::{exclusive_at, write_json};
    use super::*;
    use crate::updates::CONFIRMATION_TARGET;
    use ApplyIntent::{Automatic, Manual};
    use std::fs;

    const VERSION: &str = "2.0.0";

    fn target(version: &str) -> Target {
        Target::new("Sidenote", "stable", version)
    }

    fn skipped(root: &Path, key: Target) {
        let outcome = handoff::<()>(
            root,
            key,
            Automatic,
            || panic!("skipped attempt reached preparation"),
            |()| panic!("skipped attempt launched the updater"),
        );
        assert_eq!(outcome, Ok(ApplyOutcome::Skipped));
    }

    #[test]
    fn automatic_target_is_reserved_before_spawn_and_not_retried() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join(JOURNAL);
        let prepare = || {
            assert!(!path.exists());
            write_json(&root.join(CONFIRMATION_TARGET), &VERSION).unwrap();
            Ok(())
        };
        let spawn = |()| {
            assert!(
                Attempts::read(&path)
                    .unwrap()
                    .already_attempted(&target(VERSION))
            );
            Err("spawn failed".into())
        };
        assert_eq!(
            handoff(root, target(VERSION), Automatic, prepare, spawn),
            Err("spawn failed".into())
        );
        assert_eq!(
            observe_startup(root, "1.0.0"),
            Some(VERSION.parse().unwrap())
        );
        assert_eq!(observe_startup(root, VERSION), None);
        skipped(root, target(VERSION));
    }

    #[test]
    fn manual_retry_remains_available_after_failed_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let failed = |()| Err("spawn failed".into());
        for intent in [Automatic, Manual] {
            assert_eq!(
                handoff(root, target(VERSION), intent, || Ok(()), failed),
                Err("spawn failed".into())
            );
            skipped(root, target(VERSION));
        }
        assert_eq!(
            handoff(root, target(VERSION), Manual, || Ok(()), Ok),
            Ok(ApplyOutcome::HandedOff)
        );
        skipped(root, target(VERSION));
    }

    #[test]
    fn manual_attempt_survives_journal_lock_failed_launch_and_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join(JOURNAL);
        let older = target("1.9.0");
        Attempts::default().reserve(&path, &older, false).unwrap();
        let lock = exclusive_at(&path).unwrap();
        let spawn = |()| {
            assert!(
                Attempts::read(&root.join(FALLBACK))
                    .unwrap()
                    .already_attempted(&target(VERSION))
            );
            Err("spawn failed".into())
        };
        assert_eq!(
            handoff(root, target(VERSION), Manual, || Ok(()), spawn),
            Err("spawn failed".into())
        );
        skipped(root, target(VERSION));
        drop(lock);
        assert!(
            !Attempts::read(&path)
                .unwrap()
                .already_attempted(&target(VERSION))
        );
        skipped(root, target(VERSION));
        let reconciled = Attempts::read(&path).unwrap();
        assert!(reconciled.already_attempted(&older));
        assert!(reconciled.already_attempted(&target(VERSION)));
    }

    #[test]
    fn oversized_journal_skips_automatic_and_allows_manual_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join(JOURNAL);
        let mut bytes = serde_json::to_vec(&Attempts::default()).unwrap();
        bytes.resize(LIMIT, b' ');
        fs::write(&path, &bytes).unwrap();
        assert!(Attempts::read(&path).is_ok());
        bytes.push(b' ');
        fs::write(&path, &bytes).unwrap();
        write_json(&root.join(CONFIRMATION_TARGET), &VERSION).unwrap();
        assert_eq!(observe_startup(root, "1.0.0"), None);
        skipped(root, target(VERSION));
        assert_eq!(
            handoff(root, target(VERSION), Manual, || Ok(()), Ok),
            Ok(ApplyOutcome::HandedOff)
        );
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(
            observe_startup(root, "1.0.0"),
            Some(VERSION.parse().unwrap())
        );
    }

    #[test]
    fn oversized_reservation_keeps_existing_journal() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(JOURNAL);
        Attempts::default()
            .reserve(&path, &target(VERSION), false)
            .unwrap();
        let before = fs::read(&path).unwrap();
        let huge = Target::new(&"a".repeat(LIMIT), "stable", VERSION);
        assert!(
            Attempts::read(&path)
                .unwrap()
                .reserve(&path, &huge, false)
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), before);
    }
}
