use crate::ui::{State, hex, isolated_process};
use std::{fs, path::Path, process::Command};

const TEST_NAME: &str =
    "ui::ask::isolated_process_tests::isolated_run_overrides_inherited_state_dir";
const MIDDLE_MARKER: &str = "SIDENOTE_ISOLATED_STATE_DIR_MIDDLE";
const CHILD_MARKER: &str = "SIDENOTE_ISOLATED_STATE_DIR_CHILD";
const MIDDLE_PASS_FILE: &str = "middle-test-passed";
const DECOY_VERSION: &str = "1.0.0-decoy";
const DECOY_MODEL: &str = "Decoy Model";
const CHILD_VERSION: &str = "2.0.0-child";
const CHILD_MODEL: &str = "Child Model";

fn fixture_json(version: &str, model: &str) -> String {
    serde_json::json!({
        "version": version,
        "model": {
            "id": model,
            "name": model,
            "language": "en",
            "installed": true
        },
        "models": [
            {
                "id": model,
                "name": model,
                "languages": ["en"],
                "size": "12 MB",
                "installed": true,
                "selected": true
            }
        ],
        "vocabulary": [
            { "term": model }
        ],
        "settings": [
            {
                "key": "about.build",
                "value": version,
                "kind": "text",
                "writable": false
            }
        ]
    })
    .to_string()
}

/// Checks that `isolated_process::run` overrides an inherited `SIDENOTE_STATE_DIR`
/// by re-running this test in a middle process with a decoy fixture, then invoking
/// `hex::scene` in the isolated child process.
#[test]
fn isolated_run_overrides_inherited_state_dir() {
    if std::env::var(CHILD_MARKER).as_deref() == Ok(TEST_NAME) {
        let mut state = State::new();
        hex::scene(&mut state, false);
        let status = state
            .hex
            .status
            .as_ref()
            .expect("hex::scene should load status from hex-fixture.json")
            .as_ref()
            .expect("hex::scene status should be Ok");
        assert_eq!(status.version, CHILD_VERSION);
        assert_eq!(status.model.name.as_deref(), Some(CHILD_MODEL));
        assert_eq!(state.hex.models.len(), 1);
        assert_eq!(state.hex.models[0].name, CHILD_MODEL);
        isolated_process::acknowledge_pass();
        return;
    }

    if std::env::var(MIDDLE_MARKER).as_deref() == Ok(TEST_NAME) {
        assert!(isolated_process::run(CHILD_MARKER, TEST_NAME, |state| {
            fs::write(
                state.join("hex-fixture.json"),
                fixture_json(CHILD_VERSION, CHILD_MODEL),
            )
            .unwrap();
        }));
        fs::write(sidenote::core::state_dir().join(MIDDLE_PASS_FILE), []).unwrap();
        return;
    }

    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-storage");
    fs::create_dir_all(&parent).unwrap();
    let decoy = tempfile::tempdir_in(parent).unwrap();
    fs::write(
        decoy.path().join("hex-fixture.json"),
        fixture_json(DECOY_VERSION, DECOY_MODEL),
    )
    .unwrap();

    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(MIDDLE_MARKER, TEST_NAME)
        .env("SIDENOTE_DATA_DIR", decoy.path())
        .env("SIDENOTE_STATE_DIR", decoy.path());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success() && decoy.path().join(MIDDLE_PASS_FILE).is_file(),
        "{TEST_NAME} middle process did not complete successfully:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
