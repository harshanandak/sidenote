use super::*;
use serde_json::json;
use std::collections::VecDeque;

#[derive(Default)]
struct Fake {
    registry: hex_pin::FakeRegistry,
    samples: VecDeque<Option<bool>>,
    status: Option<EngineState>,
    install: Option<Installation>,
    swap_pointer: bool,
}

impl Backend for Fake {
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
    fn verify(&mut self, _: &Installation) -> bool {
        true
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
fn enrollment_waits_for_exit_and_launch() {
    for case in ["normal", "launch", "save"] {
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
        assert_eq!(
            result,
            match case {
                "launch" => Ok(AWAIT_EXIT),
                "save" => Err(INVALID),
                _ => Ok(AWAIT_LAUNCH),
            }
        );
        assert_eq!(fake.registry.writes, 1);
        fake.status = Some(idle());
        assert_eq!(
            reconcile_in(root, &mut fake),
            Ok(if case == "normal" {
                Phase::Ready
            } else {
                AWAIT_EXIT
            })
        );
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
    fake.status = Some(wrong_version);
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    fake.status = Some(idle());
    fake.swap_pointer = true;
    assert_eq!(reconcile_in(root, &mut fake), Ok(AWAIT_EXIT));
    assert_eq!(fake.registry.writes, 1);
}

pub(crate) fn reconcile_fixture(root: &Path, install: Installation) -> Result<Phase> {
    let mut fake = Fake {
        install: Some(install),
        samples: [Some(true)].into(),
        ..Fake::default()
    };
    reconcile_in(root, &mut fake)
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
