use super::*;
use ApplyIntent::{Automatic, Manual};
use ApplyOutcome::{HandedOff, Skipped};
use Channel::{Latest, Stable};

#[path = "paused_lifecycle_tests.rs"]
mod paused_lifecycle_tests;

const PACKAGE: &str = "sidenote";
const TARGET: &str = "2.0.0";
const JOURNAL: &str = "auto-apply-attempts.json";

fn ready(root: &Path, channel: Channel, version: &str) {
    let asset = VelopackAsset {
        PackageId: PACKAGE.into(),
        Version: version.into(),
        FileName: format!("{PACKAGE}-{version}-full.nupkg"),
        ..Default::default()
    };
    save_channel(root, channel).unwrap();
    let ready = (channel_name(channel), asset);
    write_json(&root.join("update-ready.json"), &ready).unwrap();
}

fn pending(root: &Path, channel: Channel) -> Option<VelopackAsset> {
    pending_asset_at(root, channel, "1.0.0".parse().unwrap(), |asset| {
        Some(Manifest {
            id: PACKAGE.into(),
            channel: channel_name(channel).into(),
            version: asset.Version.parse().ok()?,
            ..Default::default()
        })
    })
}

fn attempt<T>(
    root: &Path,
    intent: ApplyIntent,
    expected: Target,
    prepare: impl FnOnce() -> Result<T, String>,
    spawn: impl FnOnce(T) -> Result<(), String>,
) -> Result<ApplyOutcome, String> {
    with_pending_target(
        root,
        intent,
        |channel| Ok((pending(root, channel), ())),
        |_, (), key| {
            assert!(key == expected);
            auto_apply::handoff(root, key, intent, prepare, spawn)
        },
    )
}

fn startup(root: &Path, recovery: bool, channel: Channel, version: &str, expected: ApplyOutcome) {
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
        |_| Err(PIPELINE_INSTALL_ERROR.into()),
        || pending(root, selected_channel(root, Channel::DEFAULT_UPDATE)).is_some(),
        |_| serde_json::Value::Null,
    )
    .unwrap();
    let mut outcome = None;
    apply_pending(pending, |intent| {
        assert!(intent == Automatic);
        let key = Target::new(PACKAGE, channel_name(channel), version);
        let result = attempt(
            root,
            intent,
            key,
            || {
                assert_eq!(expected, HandedOff, "unexpected listener preparation");
                Ok(())
            },
            |()| {
                assert_eq!(expected, HandedOff, "unexpected updater launch");
                Ok(())
            },
        );
        outcome = Some(result);
        Ok(())
    })
    .unwrap();
    assert_eq!(outcome, Some(Ok(expected)));
}

#[test]
fn both_startup_branches_share_the_attempt_gate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    ready(root, Stable, TARGET);
    startup(root, false, Stable, TARGET, HandedOff);
    fs::write(root.join("update-listener.resume"), b"resume").unwrap();
    startup(root, true, Stable, TARGET, Skipped);
    startup(root, false, Stable, TARGET, Skipped);
}

#[test]
fn new_version_gets_one_attempt_and_channel_toggle_does_not_reset_old_one() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (channel, version) in [(Stable, TARGET), (Latest, TARGET), (Stable, "2.1.0")] {
        ready(root, channel, version);
        startup(root, false, channel, version, HandedOff);
        startup(root, false, channel, version, Skipped);
    }
    ready(root, Stable, TARGET);
    startup(root, false, Stable, TARGET, Skipped);
}

#[test]
fn corrupt_or_unwritable_attempt_state_skips_auto_but_keeps_startup_usable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let path = root.join(JOURNAL);
    let key = || Target::new(PACKAGE, "stable", TARGET);
    ready(root, Stable, TARGET);
    let prepare = || {
        fs::create_dir(&path).unwrap();
        Ok(())
    };
    let automatic = attempt(root, Automatic, key(), prepare, |()| {
        panic!("unreserved launch")
    });
    assert_eq!(automatic, Ok(Skipped));
    startup(root, false, Stable, TARGET, Skipped);
    assert_eq!(attempt(root, Manual, key(), || Ok(()), Ok), Ok(HandedOff));
    assert!(path.is_dir());
    fs::remove_dir(&path).unwrap();
    fs::write(&path, b"broken json").unwrap();
    startup(root, false, Stable, TARGET, Skipped);
    assert_eq!(attempt(root, Manual, key(), || Ok(()), Ok), Ok(HandedOff));
    assert_eq!(fs::read(&path).unwrap(), b"broken json");
    startup(root, false, Stable, TARGET, Skipped);
}

#[test]
fn no_pending_package_does_not_write_attempt_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    ready(root, Stable, TARGET);
    let result = with_pending_target(
        root,
        Automatic,
        |channel| {
            let asset = pending_asset_at(root, channel, "1.0.0".parse().unwrap(), |asset| {
                read_bundle_manifest(&root.join(&asset.FileName))
            });
            Ok((asset, ()))
        },
        |_, (), _| panic!("missing package reached handoff"),
    );
    assert_eq!(result, Ok(Skipped));
    assert!(!root.join(JOURNAL).exists());
    assert!(!root.join("auto-apply-fallback.json").exists());
}

#[test]
fn pipeline_failure_does_not_reenable_an_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    ready(root, Stable, TARGET);
    startup(root, false, Stable, TARGET, HandedOff);
    fs::write(root.join("pipeline-install.pending"), VERSION).unwrap();
    startup(root, false, Stable, TARGET, Skipped);
    assert!(root.join("pipeline-install.pending").exists());
    assert_eq!(
        read_saved_status(root).error.as_deref(),
        Some(PIPELINE_INSTALL_ERROR)
    );
}

#[test]
fn skipped_window_apply_returns_without_paint_or_exit() {
    let outcome = apply_ready(
        true,
        |phase| assert_eq!(phase, Phase::Preparing),
        |_| Ok(Skipped),
        |_| panic!("skipped apply waited for paint"),
    )
    .unwrap();
    assert_eq!(outcome, Skipped);
    exit_after_handoff(outcome, || panic!("skipped apply exited"));
}

#[test]
fn failed_launch_releases_the_recording_handoff_gate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = Target::new(PACKAGE, "stable", TARGET);
    let gate = crate::recorder::HandoffGate::new();
    ready(root, Stable, TARGET);

    let result = attempt(
        root,
        Automatic,
        key,
        || committed_recording_guard(&gate, || false, || Ok(())),
        |_guard| Err("spawn failed".into()),
    );

    assert_eq!(result, Err("spawn failed".into()));
    assert!(gate.handoff_guard(|| false).is_some());
}

#[test]
fn skipped_automatic_handoff_releases_the_recording_handoff_gate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = Target::new(PACKAGE, "stable", TARGET);
    let gate = crate::recorder::HandoffGate::new();
    let journal = root.join(JOURNAL);
    ready(root, Stable, TARGET);

    let result = attempt(
        root,
        Automatic,
        key,
        || {
            fs::create_dir(&journal).unwrap();
            committed_recording_guard(&gate, || false, || Ok(()))
        },
        |_guard| panic!("skipped handoff launched"),
    );

    assert_eq!(result, Ok(Skipped));
    assert!(gate.handoff_guard(|| false).is_some());
}

#[test]
fn refused_final_recording_check_releases_the_recording_handoff_gate() {
    let gate = crate::recorder::HandoffGate::new();

    assert!(matches!(
        committed_recording_guard(&gate, || false, || Err(RECORDING_BUSY.into())),
        Err(error) if error == RECORDING_STARTED
    ));
    assert!(gate.handoff_guard(|| false).is_some());
}

#[test]
fn automatic_native_recording_refusal_stays_quiet_and_keeps_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = Target::new(PACKAGE, "stable", TARGET);
    ready(root, Stable, TARGET);
    let result = attempt(
        root,
        Automatic,
        key,
        || recording_idle_with(true, Err(HexError::HexNotRunning), || Ok(false)),
        |()| panic!("capturing native recorder reached launch"),
    )
    .map(|_| ());
    assert_eq!(result, Err(RECORDING_BUSY.into()));
    assert_eq!(deferred_when_busy(Automatic, result), Ok(()));
    assert_eq!(
        deferred_when_busy(Automatic, Err(RECORDING_STARTED.into())),
        Ok(())
    );
    assert!(!root.join(JOURNAL).exists());
    assert!(!root.join("auto-apply-fallback.json").exists());
    startup(root, false, Stable, TARGET, HandedOff);
}
