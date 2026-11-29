use super::{ApplyIntent, ApplyOutcome, log_writer};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io, path::Path};

const FILE: &str = "auto-apply-attempts.json";

#[derive(Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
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

impl Attempts {
    fn read(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn already_attempted(&self, target: &Target) -> bool {
        self.targets.contains(target)
    }

    fn reserve(mut self, path: &Path, target: Target) -> io::Result<()> {
        if self.targets.insert(target) {
            let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            serde_json::to_writer(&mut temp, &self)?;
            temp.as_file().sync_all()?;
            crate::platform::replace_file(&temp.into_temp_path(), path)?;
        }
        Ok(())
    }
}

pub(super) fn observe_startup(directory: &Path, installed: &str) -> Option<Version> {
    let bytes = fs::read(directory.join(crate::updates::CONFIRMATION_TARGET)).ok()?;
    let target: String = serde_json::from_slice(&bytes).ok()?;
    let version: Version = target.parse().ok()?;
    let attempts = Attempts::read(&directory.join(FILE)).ok()?;
    (version > installed.parse().ok()? && attempts.targets.iter().any(|key| key.version == target))
        .then_some(version)
}

// The caller holds update-check admission across the read, reservation, and spawn.
pub(super) fn handoff<T>(
    directory: &Path,
    target: Target,
    intent: ApplyIntent,
    prepare: impl FnOnce() -> Result<T, String>,
    launch: impl FnOnce(T) -> Result<(), String>,
) -> Result<ApplyOutcome, String> {
    let path = directory.join(FILE);
    let version = target.version.parse().ok();
    let report = |error: &io::Error| {
        log_writer::event(
            "handoff_attempt_state_unavailable",
            version.as_ref(),
            error.raw_os_error(),
            false,
        );
    };
    let attempts = Attempts::read(&path);
    if intent == ApplyIntent::Automatic {
        match &attempts {
            Ok(state) if state.already_attempted(&target) => return Ok(ApplyOutcome::Skipped),
            Err(error) => {
                report(error);
                return Ok(ApplyOutcome::Skipped);
            }
            Ok(_) => {}
        }
    }
    let ready = prepare()?;
    if let Err(error) = attempts.and_then(|state| state.reserve(&path, target)) {
        report(&error);
        if intent == ApplyIntent::Automatic {
            return Ok(ApplyOutcome::Skipped);
        }
    }
    launch(ready)?;
    Ok(ApplyOutcome::HandedOff)
}

#[cfg(test)]
mod tests {
    use super::super::{VERSION, apply_pending, save_channel, start_installed, write_json};
    use super::*;
    use crate::{core::Channel, updates::CONFIRMATION_TARGET};
    use std::time::Instant;

    const TARGET: &str = "2.0.0";

    fn stable() -> Target {
        Target::new("Sidenote", "stable", TARGET)
    }

    fn launch(
        root: &Path,
        intent: ApplyIntent,
        spawn: impl FnOnce(()) -> Result<(), String>,
    ) -> Result<ApplyOutcome, String> {
        handoff(root, stable(), intent, || Ok(()), spawn)
    }

    fn skipped(root: &Path, target: Target) -> Result<(), String> {
        let auto = ApplyIntent::Automatic;
        let outcome = handoff(root, target, auto, || unexpected(()), unexpected)?;
        assert_eq!(outcome, ApplyOutcome::Skipped);
        Ok(())
    }

    fn unexpected(_: ()) -> Result<(), String> {
        panic!("skipped attempt prepared or launched the updater");
    }

    fn handed_off(result: Result<ApplyOutcome, String>) {
        assert_eq!(result, Ok(ApplyOutcome::HandedOff));
    }

    fn start(
        root: &Path,
        recovery: bool,
        pending: bool,
        apply: impl FnOnce() -> Result<(), String>,
    ) {
        let pending = start_installed(
            root,
            Instant::now(),
            |guard, _| {
                assert!(recovery);
                guard.clear_listener_pending().unwrap();
                Ok(())
            },
            |_| {
                assert!(!recovery);
                Ok(())
            },
            || Err("pipeline failed".into()),
            || pending,
            |_| serde_json::Value::Null,
        )
        .unwrap();
        apply_pending(pending, apply).unwrap();
    }

    #[test]
    fn automatic_target_is_reserved_before_spawn_and_not_retried() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join(FILE);
        let prepare = || {
            assert!(!path.exists());
            write_json(&root.join(CONFIRMATION_TARGET), &TARGET).unwrap();
            Ok(())
        };
        let spawn = |()| {
            assert!(Attempts::read(&path).unwrap().already_attempted(&stable()));
            Ok(())
        };
        let auto = ApplyIntent::Automatic;
        handed_off(handoff(root, stable(), auto, prepare, spawn));
        assert_eq!(
            observe_startup(root, "1.0.0"),
            Some(TARGET.parse().unwrap())
        );
        assert_eq!(observe_startup(root, TARGET), None);
        skipped(root, stable()).unwrap();
    }

    #[test]
    fn both_startup_branches_share_the_attempt_gate() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        handed_off(launch(root, ApplyIntent::Automatic, Ok));
        for recovery in [true, false] {
            if recovery {
                fs::write(root.join("update-listener.resume"), b"resume").unwrap();
            }
            start(root, recovery, true, || skipped(root, stable()));
        }
    }

    #[test]
    fn manual_retry_remains_available_after_failed_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let failed = launch(root, ApplyIntent::Manual, |()| Err("spawn failed".into()));
        assert_eq!(failed, Err("spawn failed".into()));
        skipped(root, stable()).unwrap();
        handed_off(launch(root, ApplyIntent::Manual, Ok));
        skipped(root, stable()).unwrap();
    }

    #[test]
    fn new_version_gets_one_attempt_and_channel_toggle_does_not_reset_old_one() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for (channel, version) in [
            (Channel::Stable, TARGET),
            (Channel::Latest, TARGET),
            (Channel::Stable, "2.1.0"),
        ] {
            save_channel(root, channel).unwrap();
            let key = || Target::new("Sidenote", super::super::channel_name(channel), version);
            let auto = ApplyIntent::Automatic;
            handed_off(handoff(root, key(), auto, || Ok(()), Ok));
            skipped(root, key()).unwrap();
        }
        skipped(root, stable()).unwrap();
    }

    #[test]
    fn corrupt_or_unwritable_attempt_state_skips_auto_but_keeps_startup_usable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join(FILE);
        let prepare = || {
            fs::create_dir(&path).unwrap();
            Ok(())
        };
        let auto = ApplyIntent::Automatic;
        let automatic = handoff(root, stable(), auto, prepare, unexpected);
        assert_eq!(automatic, Ok(ApplyOutcome::Skipped));
        start(root, false, true, || skipped(root, stable()));
        handed_off(launch(root, ApplyIntent::Manual, Ok));
        assert!(path.is_dir());
        fs::remove_dir(&path).unwrap();
        fs::write(&path, b"broken json").unwrap();
        start(root, false, true, || skipped(root, stable()));
        handed_off(launch(root, ApplyIntent::Manual, Ok));
        assert_eq!(fs::read(&path).unwrap(), b"broken json");
        skipped(root, stable()).unwrap();
    }

    #[test]
    fn no_pending_package_does_not_write_attempt_state() {
        let root = tempfile::tempdir().unwrap();
        start(root.path(), false, false, || panic!("no package"));
        assert!(!root.path().join(FILE).exists());
    }

    #[test]
    fn pipeline_failure_does_not_reenable_an_attempt() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        handed_off(launch(root, ApplyIntent::Automatic, Ok));
        fs::write(root.join("pipeline-install.pending"), VERSION).unwrap();
        start(root, false, true, || skipped(root, stable()));
        assert!(root.join("pipeline-install.pending").exists());
    }
}
