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

#[test]
fn startup_applies_automatically_as_the_window() {
    let called = std::cell::Cell::new(false);
    let result = apply_at_startup(true, "publish", |intent, from_window, args, publish| {
        assert!(intent == Automatic);
        assert!(from_window);
        assert!(args.is_empty());
        assert_eq!(publish, "publish");
        called.set(true);
        Err("synthetic apply failure".into())
    });
    assert!(called.get());
    assert_eq!(result, Err("synthetic apply failure".into()));
    let idle = apply_at_startup(false, (), |_, _, _, ()| panic!("no update is pending"));
    assert_eq!(idle, Ok(()));
}

#[test]
fn unconfirmed_handoff_is_logged_before_a_listener_failure() {
    const TEST: &str = "unconfirmed_handoff_is_logged_before_a_listener_failure";
    const ROOT: &str = "SIDENOTE_TEST_UPDATE_LOG_ROOT";
    const LOG: &str = "Sidenote/updates/logs/velopack.log";
    const FAILURE: &str = "synthetic listener failure";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = Path::new(&root);
        init_logging();
        let store = root.join("store");
        fs::create_dir(&store).unwrap();
        write_json(&store.join(crate::updates::CONFIRMATION_TARGET), &TARGET).unwrap();
        let key = Target::new(PACKAGE, "stable", TARGET);
        let handed_off = auto_apply::handoff(&store, key, Automatic, || Ok(()), Ok);
        assert_eq!(handed_off, Ok(HandedOff));
        let fail_after = |records: usize| -> Result<(), String> {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !fs::read_to_string(root.join(LOG))
                .is_ok_and(|log| log.ends_with('\n') && log.lines().count() == records)
            {
                assert!(Instant::now() < deadline, "handoff was not logged first");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(FAILURE.into())
        };
        for recovery in [false, true] {
            if recovery {
                fs::write(store.join("update-listener.resume"), b"resume").unwrap();
            }
            let result = start_installed(
                &store,
                Instant::now(),
                |_, _| {
                    assert!(recovery);
                    fail_after(2)
                },
                |_| {
                    assert!(!recovery);
                    fail_after(1)
                },
                |_| panic!("no pipeline install is pending"),
                || panic!("a listener failure must not resume the update"),
                |_| serde_json::Value::Null,
            );
            assert_eq!(result, Err(FAILURE.into()));
        }
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(format!(
            "updates::implementation::auto_apply_wiring_tests::{TEST}"
        ))
        .arg("--nocapture")
        .env(ROOT, root.path())
        .env("LOCALAPPDATA", root.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let log = fs::read_to_string(root.path().join(LOG)).unwrap();
    assert_eq!(log.lines().count(), 2);
    for line in log.lines() {
        assert!(line.starts_with("phase=handoff_unconfirmed pid="), "{line}");
        assert!(line.ends_with(" target=2.0.0 os_error=-"), "{line}");
    }
}
