use super::*;
use serde_json::json;
use std::{cell::Cell, collections::VecDeque};

#[derive(Default)]
struct Fake<'a> {
    registry: hex_pin::FakeRegistry,
    samples: VecDeque<Option<bool>>,
    status: Option<EngineState>,
    install: Option<Installation>,
    swap_pointer: bool,
    verifier: Option<&'a mut dyn FnMut(&Installation) -> InstallCheck>,
    check: InstallCheck,
    checks: Cell<usize>,
    key: Option<String>,
}

impl Backend for Fake<'_> {
    fn registry(&mut self) -> &mut impl hex_policy::Backend {
        &mut self.registry
    }
    fn detect(&mut self) -> Installation {
        self.install
            .clone()
            .unwrap_or_else(|| Installation::Installed {
                version: "1.2.3".into(),
                exe: PathBuf::from("fixture/hex.exe"),
            })
    }
    fn verify(&mut self, install: &Installation) -> InstallCheck {
        self.checks.set(self.checks.get() + 1);
        self.verifier
            .as_mut()
            .map_or(self.check, |verify| verify(install))
    }
    fn install_key(&mut self, install: &Installation) -> String {
        self.key
            .clone()
            .unwrap_or_else(|| hex_install::install_key(install))
    }
    fn status(&mut self) -> Option<EngineState> {
        if self.swap_pointer {
            self.install = Some(Installation::Missing);
        }
        self.status.clone()
    }
    fn running(&mut self) -> Option<bool> {
        self.samples
            .pop_front()
            .unwrap_or(Some(self.status.is_some()))
    }
}

fn status(meeting: &str, capture: &str, model: &str, preparing: Option<&str>) -> EngineState {
    HexEngine::new()
        .parse_maintenance_status(json!({
            "status":"status", "app_version":"1.2.3", "meeting":{"state":meeting},
            "capture":{"state":capture}, "model":{"id":model,"preparing":preparing}
        }))
        .unwrap()
}

fn idle() -> EngineState {
    status("idle", "idle", "parakeet_unified_en", None)
}

#[test]
fn reconcile_failure_message_uses_static_result_and_reason_codes() {
    let temp = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        swap_pointer: true,
        ..Fake::default()
    };
    for (outcome, result, reason) in [
        (
            reconcile_in(temp.path(), &mut fake),
            "failed_phase",
            "rejected_install",
        ),
        (Ok(INVALID), "failed_phase", "invalid_journal"),
        (
            Ok(Phase::Failed(Failed::PolicyConflict)),
            "failed_phase",
            "policy_conflict",
        ),
        (Err(REJECTED), "error", "rejected_install"),
        (Err(INVALID), "error", "invalid_journal"),
        (
            Err(Phase::Failed(Failed::PolicyConflict)),
            "error",
            "policy_conflict",
        ),
    ] {
        assert_eq!(
            reconcile_failure_message(outcome),
            Some(format!(
                "hex_pin_reconcile_failed result={result} reason={reason}"
            ))
        );
    }
    for (pending, reason) in [
        (Pending::Busy, "journal_busy"),
        (Pending::PolicyUncertain, "policy_uncertain"),
        (Pending::PolicyFinalize, "policy_finalize"),
        (Pending::ReverseFinalize, "reverse_finalize"),
        (Pending::Missing, "missing"),
        (Pending::AwaitExit, "await_exit"),
        (Pending::AwaitLaunch, "await_launch"),
    ] {
        let phase = Phase::Pending(pending);
        assert_eq!(
            reconcile_failure_message(Err(phase)),
            Some(format!(
                "hex_pin_reconcile_failed result=error reason={reason}"
            ))
        );
        assert_eq!(reconcile_failure_message(Ok(phase)), None);
    }
    for (phase, reason) in [(Phase::Ready, "ready"), (Phase::Unmanaged, "unmanaged")] {
        assert_eq!(
            reconcile_failure_message(Err(phase)),
            Some(format!(
                "hex_pin_reconcile_failed result=error reason={reason}"
            ))
        );
        assert_eq!(reconcile_failure_message(Ok(phase)), None);
    }
}

#[test]
fn enrollment_waits_for_exit_and_launch() {
    for (case, expected, launch_phase) in [
        ("normal", Ok(AWAIT_LAUNCH), Phase::Ready),
        ("launch", Ok(AWAIT_EXIT), AWAIT_EXIT),
        ("save", Err(INVALID), AWAIT_EXIT),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut fake = Fake {
            status: Some(idle()),
            ..Fake::default()
        };
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
        assert_eq!(fake.registry.writes, 0);
        fake.status = None;
        fake.samples = [Some(false), Some(false), Some(case == "launch")].into();
        let result = if case == "save" {
            hex_pin::fail_save(4, || reconcile_in(root, &mut fake))
        } else {
            reconcile_in(root, &mut fake)
        };
        assert_eq!(result, expected);
        assert_eq!(fake.registry.writes, 1);
        fake.status = Some(idle());
        assert_eq!(reconcile_in(root, &mut fake), Ok(launch_phase));
        fake.status = None;
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_LAUNCH));
        fake.status = Some(idle());
        assert_eq!(reconcile_in(root, &mut fake), Ok(Phase::Ready));
        fake.registry.value = None;
        assert_eq!(
            reconcile_in(root, &mut fake),
            Err(Phase::Failed(Failed::PolicyConflict))
        );
        assert_eq!(fake.registry.writes, 1);
    }
}

#[test]
fn busy_unknown_and_identity_change_defer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut fake = Fake::default();
    for samples in [[None, Some(false)], [Some(false), Some(true)]] {
        fake.samples = samples.into();
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
        assert_eq!(fake.registry.writes, 0);
        fake.samples.clear();
    }
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_LAUNCH));
    fake.status = Some(idle());
    assert_eq!(reconcile_in(root, &mut fake), Ok(Phase::Ready));
    for (meeting, capture, model, preparing) in [
        ("starting", "idle", "parakeet_unified_en", None),
        ("recording", "idle", "parakeet_unified_en", None),
        ("stopping", "idle", "parakeet_unified_en", None),
        ("transcribing", "idle", "parakeet_unified_en", None),
        ("idle", "recording", "parakeet_unified_en", None),
        ("idle", "transcribing", "parakeet_unified_en", None),
        ("idle", "unknown", "parakeet_unified_en", None),
        ("idle", "idle", "other", None),
        ("idle", "idle", "parakeet_unified_en", Some("preparing")),
    ] {
        fake.status = Some(status(meeting, capture, model, preparing));
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    }
    let mut wrong_version = idle();
    wrong_version.version = "9.9.9".into();
    let mut wrong_protocol_high = idle();
    wrong_protocol_high.protocol = PROTOCOL + 1;
    let mut wrong_protocol_low = idle();
    wrong_protocol_low.protocol = PROTOCOL - 1;
    let mut not_running = idle();
    not_running.running = false;
    let mut dictating_true = idle();
    dictating_true.dictating = Some(true);
    let mut dictating_none = idle();
    dictating_none.dictating = None;
    for (name, state) in [
        ("wrong version", wrong_version),
        ("protocol above pin", wrong_protocol_high),
        ("protocol below pin", wrong_protocol_low),
        ("running false", not_running),
        ("dictating true", dictating_true),
        ("dictating unknown", dictating_none),
    ] {
        fake.status = Some(state);
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT), "{name}");
    }
    fake.status = Some(idle());
    fake.samples = [None].into();
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    fake.status = None;
    for samples in [vec![None], vec![Some(false), None]] {
        fake.samples = samples.into();
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    }
    fake.status = Some(idle());
    fake.swap_pointer = true;
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    assert_eq!(fake.registry.writes, 1);

    let changed = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    assert_eq!(reconcile_in(changed.path(), &mut fake), Ok(AWAIT_LAUNCH));
    fake.status = Some(idle());
    fake.samples = [None].into();
    fake.swap_pointer = true;
    assert_eq!(reconcile_in(changed.path(), &mut fake), Ok(REJECTED));
    assert_eq!(fake.registry.writes, 1);
}

#[test]
fn unknown_process_after_apply_waits_for_exit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut fake = Fake {
        samples: [Some(false), Some(false), None].into(),
        ..Fake::default()
    };
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    assert_eq!(fake.registry.writes, 1);
    let session = hex_pin::Session::open(root).unwrap();
    assert!(session.applied());
    assert!(!session.witnessed());
    drop(session);

    for samples in [
        vec![None],
        vec![Some(false), None],
        vec![Some(false), Some(false), None],
    ] {
        fake.samples = samples.into();
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
        assert!(!hex_pin::Session::open(root).unwrap().witnessed());
    }
    fake.samples = [Some(false), Some(false), Some(false)].into();
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_LAUNCH));
    assert!(hex_pin::Session::open(root).unwrap().witnessed());
    assert_eq!(fake.registry.writes, 1);
}

#[test]
fn reconcile_uses_production_exact_file_verifier() {
    let Ok(pin) = crate::hex_dependency::select_asset(
        crate::hex_dependency::PACKAGED,
        std::env::consts::ARCH,
    ) else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let install_root = temp.path().join("hex");
    let journal = temp.path().join("journal");
    let version = install_root.join("versions").join(&pin.version);
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(install_root.join("current-version"), &pin.version).unwrap();
    std::fs::write(version.join("hex.exe"), b"bad").unwrap();
    std::fs::write(version.join("hex.com"), b"bad").unwrap();
    let installed = hex_install::detect_raw(&install_root);
    let mut windows = Windows {
        root: install_root,
        registry: UserRegistry,
    };
    let mut verify = |install: &Installation| Backend::verify(&mut windows, install);
    let mut fake = Fake {
        install: Some(installed),
        samples: [Some(true)].into(),
        verifier: Some(&mut verify),
        ..Fake::default()
    };
    assert_eq!(reconcile_in(&journal, &mut fake), Ok(REJECTED));
    assert_eq!(fake.checks.get(), 1);
}

pub(crate) fn reconcile_fixture(root: &Path, install: Installation) -> Result<Phase> {
    reconcile_fixture_with_verifier(root, install, &mut |_| InstallCheck::Verified)
}

pub(crate) fn reconcile_fixture_with_verifier(
    root: &Path,
    install: Installation,
    verifier: &mut dyn FnMut(&Installation) -> InstallCheck,
) -> Result<Phase> {
    let mut fake = Fake {
        install: Some(install),
        samples: [Some(true)].into(),
        verifier: Some(verifier),
        ..Fake::default()
    };
    reconcile_in(root, &mut fake)
}

/// A journal whose install never matched the pin, left behind by an older start.
fn stuck_rejection(root: &Path) {
    hex_pin::Session::open(root)
        .unwrap()
        .set_phase(REJECTED)
        .unwrap();
}

#[test]
fn stuck_rejection_recovers_when_hex_answers_with_the_installed_version() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    stuck_rejection(root);
    let mut fake = Fake {
        check: InstallCheck::Unpinned,
        status: Some(idle()),
        key: Some(String::from("1.2.3")),
        ..Fake::default()
    };
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    let session = hex_pin::Session::open(root).unwrap();
    assert_eq!(session.phase(), AWAIT_EXIT);
    assert!(!session.refuses_detection());
    assert_eq!(session.accepted().as_deref(), Some("1.2.3"));
}

#[test]
fn acceptance_needs_a_live_answer_matching_the_installed_version() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut not_running = idle();
    not_running.running = false;
    let mut other_protocol = idle();
    other_protocol.protocol = PROTOCOL + 1;
    let mut other_version = idle();
    other_version.version = "9.9.9".into();
    for (name, status) in [
        ("no answer", None),
        ("not running", Some(not_running)),
        ("other protocol", Some(other_protocol)),
        ("other version", Some(other_version)),
    ] {
        stuck_rejection(root);
        let mut fake = Fake {
            check: InstallCheck::Unpinned,
            status,
            ..Fake::default()
        };
        assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT), "{name}");
        assert_eq!(
            hex_pin::Session::open(root).unwrap().accepted(),
            None,
            "{name}"
        );
    }
}

#[test]
fn reconcile_clears_an_acceptance_it_cannot_reconfirm() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let session = hex_pin::Session::open(root).unwrap();
    session.set_phase(AWAIT_EXIT).unwrap();
    session.accept(Some("install-gone")).unwrap();
    drop(session);
    assert_eq!(
        reconcile_fixture(root, Installation::Missing),
        Ok(Phase::Pending(Pending::Missing))
    );
    assert_eq!(hex_pin::Session::open(root).unwrap().accepted(), None);
}

#[test]
fn genuine_rejection_is_retried_only_up_to_the_bound() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    stuck_rejection(root);
    let mut fake = Fake {
        check: InstallCheck::Rejected,
        key: Some(String::from("1.2.3")),
        ..Fake::default()
    };
    for _ in 0..hex_pin::REJECTION_ATTEMPTS {
        assert_eq!(reconcile_in(root, &mut fake), Ok(REJECTED));
    }
    let bound = usize::from(hex_pin::REJECTION_ATTEMPTS);
    assert_eq!(fake.checks.get(), bound);
    for _ in 0..2 {
        assert_eq!(reconcile_in(root, &mut fake), Ok(REJECTED));
    }
    assert_eq!(fake.checks.get(), bound);
}

#[test]
fn rejection_retry_bound_survives_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    stuck_rejection(root);
    let mut fake = Fake {
        check: InstallCheck::Rejected,
        key: Some(String::from("1.2.3")),
        ..Fake::default()
    };
    for _ in 0..hex_pin::REJECTION_ATTEMPTS {
        assert_eq!(reconcile_in(root, &mut fake), Ok(REJECTED));
    }
    assert_eq!(
        hex_pin::Session::open(root).unwrap().rejection_attempts(),
        hex_pin::REJECTION_ATTEMPTS
    );
    let mut restarted = Fake {
        check: InstallCheck::Rejected,
        key: Some(String::from("1.2.3")),
        ..Fake::default()
    };
    assert_eq!(reconcile_in(root, &mut restarted), Ok(REJECTED));
    assert_eq!(restarted.checks.get(), 0);
}

#[test]
fn rejection_budget_resets_only_on_new_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    stuck_rejection(root);
    let mut fake = Fake {
        check: InstallCheck::Rejected,
        key: Some(String::from("install-a")),
        ..Fake::default()
    };
    for _ in 0..hex_pin::REJECTION_ATTEMPTS {
        assert_eq!(reconcile_in(root, &mut fake), Ok(REJECTED));
    }
    let attempts = |root: &Path| hex_pin::Session::open(root).unwrap().rejection_attempts();
    assert_eq!(attempts(root), hex_pin::REJECTION_ATTEMPTS);
    fake.key = Some(String::from("install-b"));
    assert_eq!(reconcile_in(root, &mut fake), Ok(REJECTED));
    assert_eq!(attempts(root), 1);
    hex_pin::Session::open(root)
        .unwrap()
        .stale_pin_for_test()
        .unwrap();
    assert_eq!(reconcile_in(root, &mut fake), Ok(REJECTED));
    assert_eq!(attempts(root), 1);
}

#[test]
fn desktop_command_refuses_other_entry_points() {
    assert!(desktop_command(&[]));
    assert!(desktop_command(&["--data-dir".into(), "fixture".into()]));
    for flag in [
        "--squirrel-install",
        "--listen",
        "--render-meeting-indicator",
        "--update-window-start",
    ] {
        assert!(!desktop_command(&[flag.into()]));
    }
}

#[test]
fn startup_eligibility_accepts_only_enabled_desktop_installed_builds() {
    let desktop: Vec<OsString> = vec![];
    let data_dir: Vec<OsString> = vec!["--data-dir".into(), "fixture".into()];
    let other: Vec<OsString> = vec!["--listen".into()];

    assert!(startup_eligible(true, || desktop.clone(), || Some(false)));
    assert!(startup_eligible(true, || data_dir.clone(), || Some(false)));

    assert!(!startup_eligible(true, || desktop.clone(), || None));
    assert!(!startup_eligible(true, || desktop.clone(), || Some(true)));
    assert!(!startup_eligible(true, || data_dir.clone(), || None));
    assert!(!startup_eligible(true, || data_dir.clone(), || Some(true)));

    assert!(!startup_eligible(
        false,
        || panic!("disabled startup must not read args"),
        || panic!("disabled startup must not locate app manifest"),
    ));
    assert!(!startup_eligible(
        true,
        || other.clone(),
        || panic!("non-desktop startup must not locate app manifest"),
    ));
}
