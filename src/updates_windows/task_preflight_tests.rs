#[test]
fn preflight_uses_native_com_for_absent_task() {
    super::inspect_listener_task(
        &format!("Sidenote absent test {}", std::process::id()),
        std::path::Path::new("unused.exe"),
        "--listen",
        std::time::Instant::now() + std::time::Duration::from_secs(10),
    )
    .unwrap();
}

use super::super::hook_failure_reason;
use super::*;

#[test]
fn expired_deadline() {
    assert!(matches!(
        inspect_listener_task("unused", Path::new("unused"), "", Instant::now()),
        Err(TimedOut)
    ));
}

#[test]
fn live_task_when_requested() {
    if let Ok(name) = std::env::var("SIDENOTE_TEST_EXISTING_TASK") {
        let task = std::thread::spawn(move || inspect(&name))
            .join()
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(task.action.is_some());
        assert!(task.owner.is_some());
        assert!(task.principal.is_some());
    }
}

#[test]
fn snapshot_policy() {
    fn valid() -> Snapshot {
        Snapshot {
            current: "me".into(),
            admin: false,
            principal: Some("me".into()),
            logon: 3,
            level: 0,
            enabled: true,
            count: 1,
            action: Some(("App.EXE".into(), "--listen".into())),
            working_directory: String::new(),
            owner: Some("me".into()),
        }
    }
    fn validate(s: Snapshot) -> Result<()> {
        validate_task_snapshot(&s, "app.exe", "--listen")
    }
    validate(valid()).unwrap();
    assert!(matches!(
        validate(Snapshot {
            principal: Some("them".into()),
            ..valid()
        }),
        Err(OtherUser)
    ));
    assert!(matches!(
        validate(Snapshot {
            logon: 2,
            ..valid()
        }),
        Err(OtherUser)
    ));
    assert!(matches!(
        validate(Snapshot {
            level: 1,
            ..valid()
        }),
        Err(Elevated)
    ));
    assert!(matches!(
        validate(Snapshot {
            enabled: false,
            ..valid()
        }),
        Err(Disabled)
    ));
    for (path, args) in [("other.exe", "--listen"), ("app.exe", "--Listen")] {
        assert!(matches!(
            validate(Snapshot {
                action: Some((path.into(), args.into())),
                ..valid()
            }),
            Err(UnmanagedAction)
        ));
    }
    assert!(matches!(
        validate(Snapshot {
            count: 2,
            ..valid()
        }),
        Err(UnmanagedAction)
    ));
    assert!(matches!(
        validate(Snapshot {
            action: None,
            ..valid()
        }),
        Err(UnmanagedAction)
    ));
    assert!(matches!(
        validate(Snapshot {
            owner: Some("them".into()),
            ..valid()
        }),
        Err(OtherUser)
    ));
    validate(Snapshot {
        owner: Some(ADMINS.into()),
        admin: true,
        ..valid()
    })
    .unwrap();
    assert!(matches!(
        validate(Snapshot {
            owner: Some(ADMINS.into()),
            ..valid()
        }),
        Err(OtherUser)
    ));
    assert!(matches!(
        validate(Snapshot {
            principal: None,
            ..valid()
        }),
        Err(PermissionDenied)
    ));
    assert!(matches!(
        validate(Snapshot {
            owner: None,
            ..valid()
        }),
        Err(PermissionDenied)
    ));
    let root = tempfile::tempdir().unwrap();
    let existing_dir = root.path().to_string_lossy().into_owned();
    let missing_dir = root
        .path()
        .join("missing-working-dir")
        .to_string_lossy()
        .into_owned();
    for (path, args) in [
        ("app\u{00AD}.exe", "--listen"),
        ("app.exe", "--lis\u{00AD}ten"),
    ] {
        assert!(matches!(
            validate(Snapshot {
                action: Some((path.into(), args.into())),
                ..valid()
            }),
            Err(UnmanagedAction)
        ));
    }
    validate(Snapshot {
        working_directory: existing_dir,
        ..valid()
    })
    .unwrap();
    assert!(matches!(
        validate(Snapshot {
            working_directory: missing_dir.clone(),
            ..valid()
        }),
        Err(MissingWorkingDirectory)
    ));
    assert!(matches!(
        validate(Snapshot {
            owner: Some("them".into()),
            working_directory: missing_dir,
            ..valid()
        }),
        Err(OtherUser)
    ));
}

#[test]
fn failure_tags_are_static() {
    for (kind, tag) in [
        (TimedOut, "timed_out"),
        (OtherUser, "other_user"),
        (Elevated, "elevated"),
        (Disabled, "disabled"),
        (UnmanagedAction, "unmanaged_action"),
        (PermissionDenied, "permission_denied"),
    ] {
        assert_eq!(hook_failure_reason(kind.description()), tag);
    }
    assert_eq!(
        hook_failure_reason(super::super::install_state::CONTENTION),
        "busy"
    );
    assert_eq!(
        hook_failure_reason(super::super::PIPELINE_INSTALL_ERROR),
        "pipeline"
    );
    assert_eq!(
        hook_failure_reason("Could not clear the listener stop marker."),
        "listener"
    );
    assert_eq!(hook_failure_reason(r"C:\Users\private"), "failed");
    assert_eq!(
        hook_failure_reason(MissingWorkingDirectory.description()),
        "missing_working_directory"
    );
}
