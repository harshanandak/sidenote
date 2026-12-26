use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{CreateEventW, WaitForMultipleObjects},
};

const WATCH: &str = "hex-meeting-watch.ps1";
const POINTER: &str = ".pipeline-current.json";
const LEGACY: &str = "SCRIPTS = Path(__file__).resolve().parent\n";
static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

fn legacy_profile(home: &Path) -> PathBuf {
    let scripts = home.join(".config/hex/scripts");
    fs::create_dir_all(&scripts).unwrap();
    for (name, _) in pipeline_members() {
        fs::write(scripts.join(name), LEGACY).unwrap();
    }
    scripts
}

fn isolated(command: &mut Command, script: &mut String, home: &Path) {
    let original = r"'Local\SidenotePipelineInstall'";
    assert_eq!(script.matches(original).count(), 1);
    let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = format!(r"'Local\SidenotePipelineFixture-{pid}-{sequence}'");
    *script = script.replace(original, &name);
    command.envs([("USERPROFILE", home), ("TEMP", home), ("TMP", home)]);
    // Every required setting is supplied in Process scope, so User scope is never read.
    for key in pipeline_diagnostic::SETTINGS.split_ascii_whitespace() {
        command.env(key, "synthetic-install");
    }
}

fn fast_hook(directory: &Path) -> Result<bool, String> {
    reconcile_installed(
        directory,
        Run::new("after_update_fast", Instant::now()),
        ReconciliationBudget::FastUpdate,
        |mode, _| {
            assert!(matches!(mode, ListenerTaskMode::Preflight));
            Ok(())
        },
        |_| panic!("fast hook launched the pipeline installer"),
        |_| panic!("fast hook waited for listener readiness"),
        |_| serde_json::Value::Null,
    )
}

fn restarted_hook(
    directory: &Path,
    pipeline: impl FnOnce(&Run) -> Result<PipelineCompletion, String>,
    listener: impl FnOnce(Instant) -> Result<(), String>,
) -> Result<bool, String> {
    reconcile_installed(
        directory,
        Run::new("after_update", Instant::now()),
        ReconciliationBudget::InstallOrRecovery,
        |_, _| Ok(()),
        pipeline,
        listener,
        |_| serde_json::Value::Null,
    )
}

fn read_json(path: PathBuf) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn after_update_fast_defers_configured_install_until_restarted() {
    let home = tempfile::tempdir().unwrap();
    let scripts = legacy_profile(home.path());
    let updates = home.path().join("updates");
    let restarting = serde_json::json!({"phase": "Restarting", "version": VERSION});
    write_json(&updates.join("updates.json"), &restarting).unwrap();
    assert!(fast_hook(&updates).unwrap());
    assert!(install_state::pipeline_pending(&updates));
    assert!(install_state::pipeline_deferred(&updates));
    assert!(install_state::listener_pending(&updates));
    assert!(install_state::completion_receipt_version(&updates).is_none());
    assert!(!scripts.join(POINTER).exists());
    for status in [read_saved_status(&updates), read_status(&updates)] {
        assert_eq!(status.phase, Phase::Idle);
        assert!(status.error.is_none());
    }
    let installed = std::cell::Cell::new(false);
    let install = |run: &Run| {
        assert_eq!(run.mode, "after_update");
        assert!(run.deadline.is_some());
        assert_eq!(
            install_state::pipeline_version(&updates).as_deref(),
            Some(VERSION)
        );
        assert!(!install_state::pipeline_deferred(&updates));
        installed.set(true);
        Ok(PipelineCompletion::Complete)
    };
    assert!(restarted_hook(&updates, install, |_| Ok(())).unwrap());
    assert!(installed.get());
    assert!(read_saved_status(&updates).error.is_none());
    assert!(!install_state::pipeline_pending(&updates));
    assert!(!install_state::listener_pending(&updates));
    assert_eq!(
        install_state::completion_receipt_version(&updates).as_deref(),
        Some(VERSION)
    );
}

#[test]
fn restarted_preflight_failure_exposes_deferred_pipeline_debt() {
    let root = tempfile::tempdir().unwrap();
    let updates = root.path();
    assert!(fast_hook(updates).unwrap());
    assert_eq!(read_status(updates).phase, Phase::Idle);

    let error = reconcile_installed(
        updates,
        Run::new("after_update", Instant::now()),
        ReconciliationBudget::InstallOrRecovery,
        |mode, _| {
            assert!(matches!(mode, ListenerTaskMode::Preflight));
            assert_eq!(
                install_state::pipeline_version(updates).as_deref(),
                Some(VERSION)
            );
            Err(ListenerTaskError::OtherUser)
        },
        |_| panic!("rejected task reached the installer"),
        |_| panic!("rejected task reached listener recovery"),
        |_| serde_json::Value::Null,
    )
    .unwrap_err();
    assert_eq!(error, ListenerTaskError::OtherUser.message());
    assert!(install_state::pipeline_pending(updates));
    assert!(install_state::listener_pending(updates));
    assert!(install_state::completion_receipt_version(updates).is_none());
    let status = read_status(updates);
    assert_eq!(status.phase, Phase::Error);
    assert!(status.error.is_some());
}

#[test]
fn window_start_completes_deferred_pipeline_after_listener_recovery() {
    let root = tempfile::tempdir().unwrap();
    let updates = root.path();
    assert!(fast_hook(updates).unwrap());
    fs::remove_file(updates.join("update-listener.resume")).unwrap();
    assert!(read_status(updates).error.is_none());
    let marker = updates.join("pipeline-install.pending");
    let deferred = fs::read(&marker).unwrap();
    let installed = std::cell::Cell::new(false);
    let prepared = std::cell::Cell::new(None);
    let prepare = || {
        prepared.set(fs::read(&marker).ok());
        Ok(())
    };
    let report = |_: &Status| serde_json::Value::Null;
    let start = || {
        start_installed(
            updates,
            Instant::now(),
            |_, _| panic!("the listener has recovered"),
            |_| prepare(),
            |_| {
                installed.set(true);
                Ok(PipelineCompletion::Complete)
            },
            || false,
            report,
        )
    };
    let writable = fs::metadata(&marker).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&marker, readonly).unwrap();
    let refused = start();
    assert_eq!(prepared.take().as_deref(), Some(deferred.as_slice()));
    let channel = Channel::DEFAULT_UPDATE;
    let checked = check_installed(updates, channel, || Ok(None), drop, report).unwrap();
    for status in [checked, read_status(updates)] {
        assert_eq!(status.phase, Phase::Error);
        assert_eq!(status.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
    }
    fs::write(updates.join("update-listener.resume"), b"resume").unwrap();
    let restarted = restarted_hook(updates, |_| panic!("activation failed"), |_| prepare());
    fs::set_permissions(&marker, writable).unwrap();
    assert!(!refused.unwrap());
    assert!(restarted.unwrap_err().starts_with(PIPELINE_INSTALL_ERROR));
    assert_eq!(prepared.take().as_deref(), Some(deferred.as_slice()));
    assert!(!install_state::listener_pending(updates));
    assert_eq!(fs::read(&marker).unwrap(), deferred);
    assert_eq!(read_status(updates).phase, Phase::Error);
    assert!(!installed.get());
    assert!(install_state::completion_receipt_version(updates).is_none());
    for interrupted in [false, true] {
        if interrupted {
            fs::remove_file(updates.join("install-hook.complete")).unwrap();
            fs::write(&marker, b"").unwrap();
            assert_eq!(read_status(updates).phase, Phase::Error);
        }
        installed.set(false);
        assert!(!start().unwrap());
        assert_eq!(prepared.take().as_deref(), Some(VERSION.as_bytes()));
        assert!(installed.get());
        assert!(!install_state::pipeline_pending(updates));
        assert_eq!(read_status(updates).phase, Phase::Idle);
        assert_eq!(
            install_state::completion_receipt_version(updates).as_deref(),
            Some(VERSION)
        );
    }
}

struct ParkedInstaller(Option<PipelineInstaller>);

impl Drop for ParkedInstaller {
    fn drop(&mut self) {
        if let Some(installer) = &mut self.0 {
            let _ = installer.child.kill();
            let _ = installer.child.wait();
        }
    }
}

#[test]
fn pipeline_timeout_keeps_selection_and_retry() {
    let home = tempfile::tempdir().unwrap();
    let scripts = legacy_profile(home.path());
    let updates = home.path().join("updates");
    assert!(fast_hook(&updates).unwrap());
    let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "Local\\SidenotePipelineProof-{}-{sequence}",
        std::process::id()
    );
    let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
    assert!(!raw.is_null());
    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
    let configure = |command: &mut Command, script: &mut String| {
        isolated(command, script, home.path());
        command.env("SIDENOTE_TEST_POINTER_EVENT", &name);
        assert_eq!(
            script
                .matches("        Publish-Pointer $next $current")
                .count(),
            1
        );
        *script = script.replace(
            "        Publish-Pointer $next $current",
            r"
        [void][Threading.EventWaitHandle]::OpenExisting($env:SIDENOTE_TEST_POINTER_EVENT).Set()
        [void][Threading.ManualResetEvent]::new($false).WaitOne()
        Publish-Pointer $next $current",
        );
    };
    let prepare = Run::new("fixture_prepare", Instant::now());
    let mut installer =
        ParkedInstaller(Some(spawn_pipeline_installer(&prepare, configure).unwrap()));
    // Wait for the publish barrier or a child failure before forcing an expired deadline.
    let handles = [
        event.as_raw_handle(),
        installer.0.as_ref().unwrap().child.as_raw_handle(),
    ];
    let outcome = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 120_000) };
    assert_eq!(
        outcome, WAIT_OBJECT_0,
        "pipeline fixture missed the pointer publish barrier"
    );
    let pointer = scripts.join(POINTER);
    let selected = fs::read(&pointer).unwrap_or_default();
    let recovered = std::cell::Cell::new(false);
    let result = restarted_hook(
        &updates,
        |run| wait_for_pipeline_installer(run, installer.0.take().unwrap(), Some(run.started)),
        |_| {
            recovered.set(true);
            Ok(())
        },
    );
    let error = result.unwrap_err();
    assert!(error.contains("stage=child_wait reason=timeout target=- exit=- os_error=-"));
    assert!(!selected.is_empty());
    assert_eq!(fs::read(pointer).unwrap(), selected);
    assert!(install_state::pipeline_pending(&updates));
    assert!(recovered.get());
    assert!(!install_state::listener_pending(&updates));
    assert!(install_state::completion_receipt_version(&updates).is_none());
    let saved = read_saved_status(&updates);
    assert_eq!(saved.phase, Phase::Error);
    assert_eq!(saved.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
}

/// Verifies that the pipeline installer published all 15 sealed members and backed up `WATCH`.
fn assert_legacy_pipeline_installed(scripts: &Path) {
    let pointer = read_json(scripts.join(POINTER));
    let generation = scripts
        .join(".pipeline-generations")
        .join(pointer["current"]["generation"].as_str().unwrap());
    let manifest = read_json(generation.join(".generation.json"));
    assert_eq!(manifest["files"].as_object().unwrap().len(), 15);
    for (name, expected) in pipeline_members() {
        let bytes = fs::read(generation.join(name)).unwrap();
        assert_eq!(bytes, expected.as_bytes(), "{name}");
        let hash = hex::encode(Sha256::digest(&bytes));
        assert_eq!(manifest["files"][name], hash);
        if name != WATCH {
            assert_eq!(fs::read(scripts.join(name)).unwrap(), LEGACY.as_bytes());
        }
    }
    let mut backups = fs::read_dir(scripts.join(".pipeline-backups")).unwrap();
    assert!(backups.any(|entry| {
        fs::read(entry.unwrap().path().join(WATCH)).is_ok_and(|bytes| bytes == LEGACY.as_bytes())
    }));
}

#[test]
fn pipeline_diagnostic_writer_failure_preserves_install_result() {
    let home = tempfile::tempdir().unwrap();
    let scripts = legacy_profile(home.path());
    let configure = |command: &mut Command, script: &mut String| {
        isolated(command, script, home.path());
        command.env(pipeline_diagnostic::ENV, scripts.join("absent/diagnostic"));
    };
    let install = |run: &Run| {
        let installer = spawn_pipeline_installer(run, configure)?;
        wait_for_pipeline_installer(run, installer, run.deadline)
    };
    let run = Run::new("startup", Instant::now());
    assert_eq!(install(&run), Ok(PipelineCompletion::Complete));
    assert_legacy_pipeline_installed(&scripts);
    fs::write(scripts.join(POINTER), "synthetic invalid pointer").unwrap();
    let error = install(&run).unwrap_err();
    assert_eq!(error, PIPELINE_INSTALL_ERROR);
    let expected = "stage=child_exit reason=diagnostic_unavailable target=- exit=1 os_error=-";
    assert!(run.explain(error).contains(expected));
}

#[test]
fn window_start_retries_pipeline_when_listener_prepare_fails() {
    let report = |_: &Status| serde_json::Value::Null;
    for succeeds in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let updates = root.path();
        let marker = updates.join("pipeline-install.pending");
        fs::write(&marker, VERSION).unwrap();
        write_json(
            &updates.join("updates.json"),
            &serde_json::json!({
                "phase": "Error",
                "version": VERSION,
                "error": PIPELINE_INSTALL_ERROR,
            }),
        )
        .unwrap();
        let listener_error = "synthetic listener preparation failure";
        let installed = std::cell::Cell::new(false);
        let result = start_installed(
            updates,
            Instant::now(),
            |_, _| panic!("no listener resume marker"),
            |_| Err(listener_error.into()),
            |_| {
                installed.set(true);
                if succeeds {
                    Ok(PipelineCompletion::Complete)
                } else {
                    Err(PIPELINE_INSTALL_ERROR.into())
                }
            },
            || panic!("failed listener preparation must not resume auto-apply"),
            report,
        );
        assert!(installed.get());
        assert_eq!(result.unwrap_err(), listener_error);
        if succeeds {
            assert!(!install_state::pipeline_pending(updates));
            assert_eq!(
                install_state::completion_receipt_version(updates).as_deref(),
                Some(VERSION)
            );
            assert!(read_saved_status(updates).error.is_none());
        } else {
            assert_eq!(fs::read(&marker).unwrap(), VERSION.as_bytes());
            assert!(install_state::completion_receipt_version(updates).is_none());
            let status = read_saved_status(updates);
            assert_eq!(status.phase, Phase::Error);
            assert_eq!(status.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
        }
    }
}

#[test]
fn window_start_repairs_truncated_semver_prefix_marker() {
    let report = |_: &Status| serde_json::Value::Null;
    let base = VERSION
        .split_once('-')
        .map(|(core, _)| core)
        .expect("prerelease VERSION required for semver prefix fixture");
    assert!(semver::Version::parse(base).is_ok());
    assert!(base.len() < VERSION.len() && VERSION.starts_with(base));

    let root = tempfile::tempdir().unwrap();
    let updates = root.path();
    let marker = updates.join("pipeline-install.pending");
    fs::write(&marker, base).unwrap();

    let installed = std::cell::Cell::new(false);
    let result = start_installed(
        updates,
        Instant::now(),
        |_, _| panic!("no listener resume marker"),
        |_| Ok(()),
        |_| {
            assert_eq!(fs::read(&marker).unwrap(), VERSION.as_bytes());
            installed.set(true);
            Err(PIPELINE_INSTALL_ERROR.into())
        },
        || false,
        report,
    );
    assert!(!result.unwrap());
    assert!(installed.get());
    assert_eq!(fs::read(&marker).unwrap(), VERSION.as_bytes());
    assert!(install_state::completion_receipt_version(updates).is_none());

    installed.set(false);
    let result = start_installed(
        updates,
        Instant::now(),
        |_, _| panic!("no listener resume marker"),
        |_| Ok(()),
        |_| {
            installed.set(true);
            Ok(PipelineCompletion::Complete)
        },
        || false,
        report,
    );
    assert!(!result.unwrap());
    assert!(installed.get());
    assert!(!install_state::pipeline_pending(updates));
    assert_eq!(
        install_state::completion_receipt_version(updates).as_deref(),
        Some(VERSION)
    );
}

#[test]
fn window_start_rejects_foreign_semver_pipeline_marker() {
    let report = |_: &Status| serde_json::Value::Null;
    for foreign in ["0.1.0-dev.4", "9.9.9"] {
        assert_ne!(foreign, VERSION);
        assert!(!VERSION.starts_with(foreign));
        assert!(semver::Version::parse(foreign).is_ok());

        let root = tempfile::tempdir().unwrap();
        let updates = root.path();
        let marker = updates.join("pipeline-install.pending");
        fs::write(&marker, foreign).unwrap();

        let result = start_installed(
            updates,
            Instant::now(),
            |_, _| panic!("no listener resume marker"),
            |_| Ok(()),
            |_| panic!("foreign version marker reached installer"),
            || false,
            report,
        );
        assert!(!result.unwrap());
        assert_eq!(fs::read_to_string(&marker).unwrap(), foreign);
        assert!(install_state::completion_receipt_version(updates).is_none());
        let status = read_saved_status(updates);
        assert_eq!(status.phase, Phase::Error);
        assert_eq!(status.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
    }
}

#[test]
fn window_start_skips_pipeline_when_listener_stopping() {
    let root = tempfile::tempdir().unwrap();
    let updates = root.path();
    let marker = updates.join("pipeline-install.pending");
    fs::write(&marker, VERSION).unwrap();
    let saved = serde_json::json!({
        "phase": "Error",
        "version": VERSION,
        "error": PIPELINE_INSTALL_ERROR,
    });
    write_json(&updates.join("updates.json"), &saved).unwrap();
    let before = fs::read(updates.join("updates.json")).unwrap();
    let listener_error = "Sidenote is updating its meeting listener. Wait for the update to finish, then reopen Sidenote.";
    let result = start_installed(
        updates,
        Instant::now(),
        |_, _| panic!("no listener resume marker"),
        |_| Err(listener_error.into()),
        |_| Ok(PipelineCompletion::Deferred),
        || panic!("stopping listener must not resume auto-apply"),
        |_| panic!("stopping listener must not save status"),
    );
    assert_eq!(result.unwrap_err(), listener_error);
    assert_eq!(fs::read(&marker).unwrap(), VERSION.as_bytes());
    assert_eq!(fs::read(updates.join("updates.json")).unwrap(), before);
    assert!(install_state::completion_receipt_version(updates).is_none());
}

#[test]
fn missing_pipeline_marker_is_not_an_error() {
    let root = tempfile::tempdir().unwrap();
    let guard = InstallGuard::acquire(root.path()).unwrap();
    let result = install_pending_pipeline(
        &guard,
        || panic!("missing marker reached the installer"),
        || panic!("missing marker cleared status"),
    );
    assert_eq!(result, Ok(false));
    let error = guard.pipeline.explain(PIPELINE_INSTALL_ERROR.into());
    assert_eq!(error, PIPELINE_INSTALL_ERROR);
}

/// Windows refuses to read a directory (5) and to look inside an invalid folder name (123).
#[test]
fn unreadable_pipeline_marker_is_recorded_and_kept() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("pipeline-install.pending");
    fs::create_dir(&marker).unwrap();
    let invalid = root.path().join("invalid|name");
    for (directory, code) in [(root.path(), 5), (invalid.as_path(), 123)] {
        let guard = InstallGuard {
            _lock: tempfile::tempfile().unwrap(),
            directory,
            pipeline: Run::new("startup", Instant::now()),
        };
        let error = install_pending_pipeline(
            &guard,
            || panic!("unreadable marker reached the installer"),
            || panic!("unreadable marker cleared status"),
        )
        .unwrap_err();
        assert_eq!(error, PIPELINE_INSTALL_ERROR);
        let expected = format!(
            "stage=pending_read reason=diagnostic_unavailable \
            target=updates/pipeline-pending exit=- os_error={code})"
        );
        let diagnostic = guard.pipeline.explain(error);
        assert!(diagnostic.ends_with(&expected), "{diagnostic}");
    }
    assert!(marker.is_dir());
}

#[cfg(feature = "desktop")]
#[test]
fn restart_requires_both_current_markers_and_window_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let resume = root.join("update-listener.resume");
    let pending = root.join("pipeline-install.pending");
    let deferred = format!("{VERSION}\ndeferred");
    fs::write(&pending, &deferred).unwrap();
    assert!(!defer_restart(root, &[]));
    fs::write(&resume, "resume").unwrap();
    fs::remove_file(&pending).unwrap();
    assert!(!defer_restart(root, &[]));
    for marker in ["0.0.0-other\ndeferred", VERSION] {
        fs::write(&pending, marker).unwrap();
        assert!(!defer_restart(root, &[]));
    }
    fs::write(&pending, deferred).unwrap();
    assert!(defer_restart(root, &[]));
    assert!(defer_restart(
        root,
        &[
            "--data-dir",
            "state",
            "--meetings-dir",
            "meetings",
            "--peers-dir",
            "peers"
        ]
        .map(Into::into)
    ));
    for flag in [
        "--mcp",
        "--service",
        "--export-chats",
        "--listen",
        "--listener-isolated",
        "--listener-status",
        "--update-status",
        "--update-check",
        "--update-window-start",
        "--update-apply",
        "--update-probe",
        "--scene",
        "--snap",
        "--tree",
        "--script",
        "--frames",
        "--strip",
        "--video",
        "--list-scenes",
        "--help",
        "--sync-control",
        "--task-proposals",
        "--discover-runners",
        "--response-times",
        "--notebook-benchmark",
        "--notebook-live-proof",
        "--data-dir",
        "--future-flag",
    ] {
        assert!(!defer_restart(root, &[flag.into()]), "{flag}");
        assert!(
            !defer_restart(root, &["--data-dir".into(), flag.into()]),
            "{flag}"
        );
        assert!(!defer_restart(
            root,
            &[flag.into(), "value".into(), "--unknown".into()]
        ));
    }
    fs::write(root.join("pipeline-install.activation-failed"), "").unwrap();
    assert!(!defer_restart(root, &[]));
}

#[cfg(feature = "desktop")]
pub(super) fn restart_repair_fixture() {
    use crate::core::{self, recording_guard};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fast_hook(root).unwrap();
    let defer = || restart_with(root, &[], || panic!("blocking repair"));
    let admitted = || assert!(activity(ActivityKind::ListenerPipeline).is_ok());
    defer();
    assert!(std::panic::catch_unwind(|| with_restart_repair(|| panic!("closed"))).is_err());
    admitted();
    assert!(install_state::listener_pending(root));
    assert!(install_state::pipeline_deferred(root));
    let start = |preflight: Result<(), String>| {
        with_restart_repair(|| {
            start_installed(
                root,
                Instant::now(),
                |guard, _| {
                    reconcile_and_save(
                        guard,
                        || preflight,
                        Some(|| Ok(PipelineCompletion::Complete)),
                        || Ok(ListenerCompletion::Ready),
                        |_| serde_json::Value::Null,
                    )
                    .and_then(|work| work.listener)
                },
                |_| panic!("skipped recovery"),
                |_| panic!("retry only"),
                || false,
                |_| serde_json::Value::Null,
            )
        })
    };
    assert!(!start(Ok(())).unwrap());
    assert!(!install_state::listener_pending(root));
    assert!(!install_state::pipeline_pending(root));
    assert_eq!(
        install_state::completion_receipt_version(root).as_deref(),
        Some(VERSION)
    );

    fast_hook(root).unwrap();
    defer();
    assert!(start(Err(ListenerTaskError::OtherUser.message())).is_err());
    assert_eq!(read_status(root).phase, Phase::Error);
    assert!(read_status(root).error.is_some());
    admitted();

    fast_hook(root).unwrap();
    defer();
    let (entered, ready) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            with_restart_repair(|| {
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(30)).unwrap();
                Ok(false)
            })
        });
        ready.recv().unwrap();
        let Err(error) = activity(ActivityKind::ListenerPipeline) else {
            panic!("admitted during repair")
        };
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(error.to_string(), "An update is being installed");
        assert!(activity(ActivityKind::ListenerCatchUp).is_ok());
        let state = core::state_dir();
        let meetings = core::meetings_dir();
        let id = "1793946600000-4";
        let folder = meetings.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            br#"{"status":"complete","duration_ms":20000,"created_at_ms":1793946600000}"#,
        )
        .unwrap();
        fs::write(folder.join("transcript.ndjson"), br#"{"text":"synthetic"}"#).unwrap();
        let mut config = core::Config::load_in(&state).unwrap();
        config.notes = Some(core::notes::NotesSettings {
            engine: "scripts".into(),
            script: Some(root.join("synthetic.ps1")),
            ..Default::default()
        });
        config.save(&state).unwrap();
        assert_eq!(
            recording_guard::eligibility(&state, &meetings, id).unwrap(),
            recording_guard::Eligibility::Short
        );
        assert_eq!(
            recording_guard::keep(id).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let receipt = read_json(
            state
                .join("local/recording-guard")
                .join(format!("{id}.json")),
        );
        assert_eq!(receipt["kept"], true);
        assert_eq!(receipt["work_queued"], false);
        assert_eq!(
            recording_guard::eligibility(&state, &meetings, id).unwrap(),
            recording_guard::Eligibility::Eligible
        );
        release.send(()).unwrap();
        worker.join().unwrap().unwrap();
    });
    admitted();
    start(Ok(())).unwrap();
    assert!(!install_state::listener_pending(root));
    assert!(!install_state::pipeline_pending(root));
    assert_eq!(
        install_state::completion_receipt_version(root).as_deref(),
        Some(VERSION)
    );
}
