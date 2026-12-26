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

/// Adding a target would take the store past `LIMIT`. A full disk is a different error.
#[derive(Debug)]
struct StoreFull;

impl std::fmt::Display for StoreFull {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Update attempt state is full")
    }
}

impl std::error::Error for StoreFull {}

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
            check_size(bytes.len()).map_err(|_| io::Error::other(StoreFull))?;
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
    let report = |unavailable, error: &io::Error| {
        let phase = if error.get_ref().is_some_and(|inner| inner.is::<StoreFull>()) {
            "handoff_attempt_store_full"
        } else {
            unavailable
        };
        log_writer::event(
            phase,
            version.as_ref(),
            crate::core::store_io::os_code(error),
            false,
        );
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
    use std::{
        fs,
        process::Command,
        time::{Duration, Instant},
    };

    const VERSION: &str = "2.0.0";
    const LOG_ROOT: &str = "SIDENOTE_TEST_UPDATE_LOG_ROOT";

    fn target(version: &str) -> Target {
        Target::new("Sidenote", "stable", version)
    }

    fn filled(name: &str, len: usize) -> Vec<u8> {
        let encode = |package: &str| {
            serde_json::to_vec(&Attempts {
                targets: BTreeSet::from([Target::new(package, "stable", "1.9.0")]),
                ..Default::default()
            })
            .unwrap()
        };
        let padding = "a".repeat(len - encode(name).len());
        let bytes = encode(&format!("{name}{padding}"));
        assert_eq!(bytes.len(), len);
        bytes
    }

    fn manual(root: &Path) {
        assert_eq!(
            handoff(root, target(VERSION), Manual, || Ok(()), Ok),
            Ok(ApplyOutcome::HandedOff)
        );
    }

    fn unreserved(root: &Path) {
        let outcome = handoff(
            root,
            target(VERSION),
            Automatic,
            || Ok(()),
            |()| panic!("unreserved attempt launched the updater"),
        );
        assert_eq!(outcome, Ok(ApplyOutcome::Skipped));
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

    #[test]
    fn oversized_fallback_skips_automatic_and_allows_manual_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let fallback = root.join(FALLBACK);
        let mut bytes = filled("fallback", LIMIT);
        fs::write(&fallback, &bytes).unwrap();
        assert!(Attempts::read(&fallback).is_ok());
        bytes.push(b' ');
        fs::write(&fallback, &bytes).unwrap();
        skipped(root, target(VERSION));
        assert!(!root.join(JOURNAL).exists());
        manual(root);
        assert!(
            Attempts::read(&root.join(JOURNAL))
                .unwrap()
                .already_attempted(&target(VERSION))
        );
        assert_eq!(fs::read(&fallback).unwrap(), bytes);
        skipped(root, target(VERSION));
    }

    #[test]
    fn stores_over_the_limit_only_when_merged_keep_the_journal() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let journal = root.join(JOURNAL);
        let fallback = root.join(FALLBACK);
        let primary = filled("primary", LIMIT * 3 / 4);
        let secondary = filled("fallback", LIMIT * 3 / 4);
        fs::write(&journal, &primary).unwrap();
        fs::write(&fallback, &secondary).unwrap();
        unreserved(root);
        assert_eq!(fs::read(&journal).unwrap(), primary);
        assert_eq!(fs::read(&fallback).unwrap(), secondary);
        manual(root);
        assert_eq!(fs::read(&journal).unwrap(), primary);
        let saved = Attempts::read(&fallback).unwrap();
        assert_eq!(saved.targets.len(), 2);
        assert!(saved.already_attempted(&target(VERSION)));
        skipped(root, target(VERSION));
        assert_eq!(fs::read(&journal).unwrap(), primary);
    }

    #[test]
    fn full_store_is_logged_apart_from_an_unreadable_one() {
        const TEST: &str = "full_store_is_logged_apart_from_an_unreadable_one";
        const LOG: &str = "Sidenote/updates/logs/velopack.log";
        if let Some(root) = std::env::var_os(LOG_ROOT) {
            let root = Path::new(&root);
            super::super::init_logging();
            let store = |name: &str| {
                let store = root.join(name);
                fs::create_dir(&store).unwrap();
                store
            };
            let full = store("full");
            let bytes = filled("primary", LIMIT);
            fs::write(full.join(JOURNAL), &bytes).unwrap();
            unreserved(&full);
            manual(&full);
            skipped(&full, target(VERSION));
            assert_eq!(fs::read(full.join(JOURNAL)).unwrap(), bytes);

            let both = store("both");
            let fallback = filled("fallback", LIMIT);
            fs::write(both.join(JOURNAL), &bytes).unwrap();
            fs::write(both.join(FALLBACK), &fallback).unwrap();
            manual(&both);
            assert_eq!(fs::read(both.join(JOURNAL)).unwrap(), bytes);
            assert_eq!(fs::read(both.join(FALLBACK)).unwrap(), fallback);

            let broken = store("broken");
            fs::write(broken.join(JOURNAL), b"broken json").unwrap();
            skipped(&broken, target(VERSION));

            let deadline = Instant::now() + Duration::from_secs(5);
            while !fs::read_to_string(root.join(LOG))
                .is_ok_and(|log| log.ends_with('\n') && log.lines().count() >= 6)
            {
                assert!(Instant::now() < deadline, "writer did not finish");
                std::thread::sleep(Duration::from_millis(5));
            }
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(format!(
                "updates::implementation::auto_apply::tests::{TEST}"
            ))
            .arg("--nocapture")
            .env(LOG_ROOT, root.path())
            .env("LOCALAPPDATA", root.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = fs::read_to_string(root.path().join(LOG)).unwrap();
        let phases: Vec<_> = log
            .lines()
            .map(|line| {
                assert!(line.ends_with(" target=2.0.0 os_error=-"), "{line}");
                line.split(' ').next().unwrap()
            })
            .collect();
        let full = "phase=handoff_attempt_store_full";
        let unreadable = "phase=handoff_attempt_state_unavailable";
        assert_eq!(phases, [full, full, full, full, full, unreadable]);
    }
}
