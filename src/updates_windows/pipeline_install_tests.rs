use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{CreateEventW, WaitForSingleObject},
};

const WATCH: &str = "hex-meeting-watch.ps1";
const POINTER: &str = ".pipeline-current.json";
const LEGACY: &str = "SCRIPTS = Path(__file__).resolve().parent\n";
static NEXT_MUTEX: AtomicU64 = AtomicU64::new(0);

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
    let sequence = NEXT_MUTEX.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = format!(r"'Local\SidenotePipelineFixture-{pid}-{sequence}'");
    *script = script.replace(original, &name);
    command.envs([("USERPROFILE", home), ("TEMP", home), ("TMP", home)]);
    // Every required setting is supplied in Process scope, so User scope is never read.
    for key in pipeline_diagnostic::SETTINGS.split_ascii_whitespace() {
        command.env(key, "synthetic-install");
    }
}

fn fast_hook(
    directory: &Path,
    pipeline: impl FnOnce(&Run) -> Result<PipelineCompletion, String>,
) -> Result<bool, String> {
    reconcile_installed(
        directory,
        Run::new("after_update_fast", Instant::now()),
        ReconciliationBudget::FastUpdate,
        |_, _| Ok(()),
        pipeline,
        |_| panic!("fast hook waited for listener readiness"),
        |_| serde_json::Value::Null,
    )
}

fn read_json(path: PathBuf) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn after_update_fast_idle_configured_install_succeeds() {
    let home = tempfile::tempdir().unwrap();
    let scripts = legacy_profile(home.path());
    let updates = home.path().join("updates");
    let configure =
        |command: &mut Command, script: &mut String| isolated(command, script, home.path());
    let install = |run: &Run| run_pipeline_installer(run, configure, |deadline| deadline);
    assert!(fast_hook(&updates, install).unwrap());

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
    assert!(read_saved_status(&updates).error.is_none());
    assert!(!install_state::pipeline_pending(&updates));
    assert!(install_state::listener_pending(&updates));
}

#[test]
fn pipeline_timeout_keeps_selection_and_retry() {
    let home = tempfile::tempdir().unwrap();
    let scripts = legacy_profile(home.path());
    let updates = home.path().join("updates");
    let name = format!("Local\\SidenotePipelineProof-{}", std::process::id());
    let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
    assert!(!raw.is_null());
    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
    let configure = |command: &mut Command, script: &mut String| {
        isolated(command, script, home.path());
        command.env("SIDENOTE_TEST_POINTER_EVENT", &name);
        *script = script.replace(
            "        Publish-Pointer $next $current",
            r"
        [void][Threading.EventWaitHandle]::OpenExisting($env:SIDENOTE_TEST_POINTER_EVENT).Set()
        [void][Threading.ManualResetEvent]::new($false).WaitOne()
        Publish-Pointer $next $current",
        );
    };
    let pointer = scripts.join(POINTER);
    let mut selected = Vec::new();
    let deadline = |limit: Option<Instant>| {
        let remaining = limit.unwrap().saturating_duration_since(Instant::now());
        let result =
            unsafe { WaitForSingleObject(event.as_raw_handle(), remaining.as_millis() as u32) };
        if result == WAIT_OBJECT_0 {
            selected = fs::read(&pointer).unwrap_or_default();
        }
        Some(Instant::now())
    };
    let started = Instant::now();
    let error = fast_hook(&updates, |run| {
        run_pipeline_installer(run, configure, deadline)
    })
    .unwrap_err();
    assert!(started.elapsed() < UPDATE_HOOK_WORK_LIMIT);
    assert!(error.contains("stage=child_wait reason=timeout target=- exit=- os_error=-"));
    assert!(!selected.is_empty());
    assert_eq!(fs::read(pointer).unwrap(), selected);
    assert!(install_state::pipeline_pending(&updates));
    let saved = read_saved_status(&updates);
    assert_eq!(saved.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
}

#[test]
fn pipeline_diagnostic_writer_failure_preserves_install_result() {
    let home = tempfile::tempdir().unwrap();
    let scripts = legacy_profile(home.path());
    let configure = |command: &mut Command, script: &mut String| {
        isolated(command, script, home.path());
        command.env(pipeline_diagnostic::ENV, scripts.join("absent/diagnostic"));
    };
    let install = |run: &Run| run_pipeline_installer(run, configure, |deadline| deadline);
    let run = Run::new("startup", Instant::now());
    assert_eq!(install(&run), Ok(PipelineCompletion::Complete));
    fs::write(scripts.join(POINTER), "synthetic invalid pointer").unwrap();
    let error = install(&run).unwrap_err();
    assert_eq!(error, PIPELINE_INSTALL_ERROR);
    let expected = "stage=child_exit reason=diagnostic_unavailable target=- exit=1 os_error=-";
    assert!(run.explain(error).contains(expected));
}
