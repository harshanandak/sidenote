use std::path::Path;

const PASS_FILE: &str = "isolated-test-passed";

/// Runs the named test with private paths, returning true in the parent after the child passes.
pub(super) fn run(marker: &str, name: &str, seed_state: impl FnOnce(&Path)) -> bool {
    if std::env::var(marker).as_deref() == Ok(name) {
        return false;
    }

    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-storage");
    std::fs::create_dir_all(&parent).unwrap();
    let root = tempfile::tempdir_in(parent).unwrap();
    let state = root.path().join("state");
    std::fs::create_dir(&state).unwrap();
    seed_state(&state);

    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture"])
        .env(marker, name)
        .env("SIDENOTE_DATA_DIR", &state)
        .env("SIDENOTE_STATE_DIR", &state)
        .env("SIDENOTE_HEX_DIR", root.path().join("meetings"))
        .env("SIDENOTE_PEERS_DIR", root.path().join("peers"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output().unwrap();
    for line in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("_p95_us="))
    {
        println!("{line}");
    }
    assert!(
        output.status.success() && state.join(PASS_FILE).is_file(),
        "{name} did not complete successfully:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    true
}

pub(super) fn acknowledge_pass() {
    std::fs::write(sidenote::core::state_dir().join(PASS_FILE), []).unwrap();
}
