use super::*;

fn request(root: &Path) -> Result<(), InstallRefusal> {
    admit_install(
        root,
        true,
        || false,
        |_| panic!(),
        DrainTiming {
            wait: Duration::ZERO,
            poll: Duration::ZERO,
            sleep: |_| panic!(),
        },
        |_| Ok(()),
    )
    .map_err(|error| error.1)
}

#[test]
fn listener_scan_waits_without_handoff_and_releases() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let asset = VelopackAsset {
        PackageId: "sidenote".into(),
        Version: "2.0.0".into(),
        FileName: "sidenote-2.0.0-full.nupkg".into(),
        ..Default::default()
    };
    let ready = root.join("update-ready.json");
    write_json(&ready, &(channel_name(Channel::Stable), asset)).unwrap();
    let before = fs::read(&ready).unwrap();
    let writer = activity::Writer::start(root).unwrap();
    let hold = activity_at(root, ActivityKind::NotesCatchUp, Some(&writer)).unwrap();
    hold.stage("meeting scan");
    writer.flush();
    let mut files = fs::read_dir(root.join("update-activity.d")).unwrap();
    let path = files.next().unwrap().unwrap().path();
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["role"] = "the listener".into();
    fs::write(&path, record.to_string()).unwrap();
    let reason = request(root).unwrap_err();
    assert!(reason.retryable());
    assert!(
        reason
            .message()
            .contains("Notes catch-up in the listener (meeting scan,")
    );
    for name in [
        "update-listener.stop",
        "auto-apply-attempts.json",
        ACTIVITY_DRAIN,
    ] {
        assert!(!root.join(name).exists());
    }
    assert_eq!(fs::read(ready).unwrap(), before);
    record["process_start"] = 0.into();
    fs::write(path, record.to_string()).unwrap();
    assert_eq!(request(root).unwrap_err().message(), activity::WAITING);
    drop(hold);
    request(root).unwrap();
}

#[test]
fn only_contention_waits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (name, reason) in [
        ("update-check.lock", InstallRefusal::Download),
        ("install-hook.lock", InstallRefusal::Installing),
    ] {
        let _lock = exclusive_at(&root.join(name)).unwrap();
        assert!(reason.retryable());
        assert_eq!(request(root), Err(reason));
    }
    InstallGuard::acquire(root)
        .unwrap()
        .mark_listener_pending()
        .unwrap();
    assert_eq!(request(root), Err(InstallRefusal::ListenerRecovery));
    fs::create_dir(root.join("blocked")).unwrap();
    fs::create_dir(root.join("blocked/update-check.lock")).unwrap();
    assert_eq!(request(&root.join("blocked")), Err(InstallRefusal::Storage));
    let unknown = recording_admission(false, Err(HexError::Timeout), || Ok(true)).unwrap_err();
    assert_eq!(unknown, InstallRefusal::RecordingUnknown);
    assert!(!unknown.retryable());
}
