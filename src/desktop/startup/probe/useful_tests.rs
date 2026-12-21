use super::*;
use rune::{Color, Cx, El, Env, Runtime, col, el, text};
use std::process::Command;
const CASE: &str = "SIDENOTE_STARTUP_PROBE_USEFUL_CASE";
const CASE_ROOT: &str = "SIDENOTE_STARTUP_PROBE_USEFUL_ROOT";
const SURVIVED: &str = "startup-probe-useful-survived";
const USEFUL: (&str, &str) = ("home-needs-you", "useful token");
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("sidenote-startup-useful");
    for relative in ROOTS
        .iter()
        .map(|&(_, path)| path)
        .chain(["receipts", "localappdata/Sidenote/updates"])
    {
        std::fs::create_dir_all(root.join(relative)).unwrap();
    }
    (temp, root)
}
fn spawn(test: &str, case: &str, root: &Path) -> std::process::Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--nocapture"])
        .env(CASE, case)
        .env(CASE_ROOT, root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.output().unwrap()
}
fn activate() {
    use Stage::*;
    let root = PathBuf::from(std::env::var_os(CASE_ROOT).unwrap());
    let fixture = prepare_fixture(&root).unwrap();
    let native = [
        RustEntry,
        FixtureCopied,
        LocksAcquired,
        ConstructorComplete,
        SetupComplete,
        NativeCreated,
        ViewBuilt,
        Encoded,
        Presented,
        Copied,
        Shown,
    ];
    let probe = Probe {
        _fixture: fixture,
        entry: Instant::now(),
        rust_entry_unix_us: 1,
        content_token: 1,
        output: root.join("receipts").join("launch.json"),
        expected: vec![(USEFUL.0.into(), USEFUL.1.into())],
        marks: Mutex::new(Some(native.into_iter().zip(0..).collect())),
    };
    assert!(PROBE.set(probe).is_ok());
}
fn useful(mode: u8, content_text: &str) -> El {
    let content = text(content_text)
        .key(USEFUL.0)
        .transition(rune::Transition::opacity());
    let content = match mode {
        2 => content.opacity(0.0),
        3 => content.reveal(10.0),
        _ => content,
    };
    el().size(180.0, 40.0).child(content)
}
fn view(state: &(u8, bool), _: &mut Cx<(u8, bool)>) -> El {
    let (mode, shown) = *state;
    let root = col().size(200.0, 100.0);
    if mode == 5 && !shown {
        return root;
    }
    match mode {
        0 => root.child(text("Good morning").key("home-greeting")),
        1 => root.child(useful(1, USEFUL.1)).child(
            el().key("cover")
                .absolute(0.0, 0.0)
                .size(200.0, 100.0)
                .fill(Color::BLACK),
        ),
        4 => root.child(
            el().size(180.0, 8.0)
                .clip_rounded(0.0)
                .child(useful(4, USEFUL.1)),
        ),
        3 => root.child(useful(3, if shown { USEFUL.1 } else { "" })),
        6 => {
            let root = root.child(useful(6, USEFUL.1));
            if shown {
                root.child(
                    el().key("exiting-cover")
                        .absolute(0.0, 0.0)
                        .size(200.0, 100.0)
                        .fill(Color::BLACK)
                        .transition(rune::Transition::scale(0.9).fade_last(0.01)),
                )
            } else {
                root
            }
        }
        _ => root.child(useful(mode, USEFUL.1)),
    }
}
fn runtime(mode: u8) -> Runtime<(u8, bool)> {
    let mut rt = Runtime::new((mode, true), view, (200.0, 100.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}
fn revealing() -> Runtime<(u8, bool)> {
    let mut rt = Runtime::new((3, false), view, (200.0, 100.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.state.1 = true;
    rt.invalidate();
    rt.frame(0.0);
    rt
}
fn exiting_runtime() -> Runtime<(u8, bool)> {
    let mut rt = runtime(5);
    rt.state.1 = false;
    rt.invalidate();
    rt.frame(0.0);
    rt.frame(0.05);
    rt
}
fn exiting_overlay_runtime() -> Runtime<(u8, bool)> {
    let mut rt = runtime(6);
    rt.state.1 = false;
    rt.invalidate();
    rt.frame(0.0);
    rt.frame(0.05);
    rt
}
fn child() -> bool {
    let Some(case) = std::env::var_os(CASE) else {
        return false;
    };
    activate();
    first_drawn(&runtime(0));
    if case == "useful" {
        let probe = PROBE.get().unwrap();
        let late = elapsed(probe.entry, Instant::now());
        if let Some(marks) = probe.marks.lock().unwrap().as_mut()
            && !marks.iter().any(|&(stage, _)| stage == Stage::TextComplete)
        {
            marks.push((Stage::TextComplete, late));
        }
        first_drawn(&runtime(5));
        std::thread::sleep(std::time::Duration::from_secs(5));
        panic!("the receipt writer did not exit");
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
    eprintln!("{SURVIVED}");
    true
}
#[test]
fn shell_frame_does_not_finish_useful_content() {
    if child() {
        return;
    }
    let (_temp, root) = fixture();
    let output = spawn("shell_frame_does_not_finish_useful_content", "shell", &root);
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stderr).contains(SURVIVED),
        "shell child: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!root.join("receipts").join("launch.json").exists());
}
#[test]
fn useful_frame_after_a_shell_writes_a_valid_receipt() {
    if child() {
        return;
    }
    let (_temp, root) = fixture();
    let output = spawn(
        "useful_frame_after_a_shell_writes_a_valid_receipt",
        "useful",
        &root,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt = std::fs::read_to_string(root.join("receipts").join("launch.json")).unwrap();
    let receipt: serde_json::Value = serde_json::from_str(&receipt).unwrap();
    let marks: Vec<(String, u64)> = serde_json::from_value(receipt["marks_us"].clone()).unwrap();
    let marks: std::collections::HashMap<_, _> = marks.into_iter().collect();
    assert_eq!(marks["drawn"], marks["useful"]);
    assert!(marks["drawn"] > marks["shown"]);
}
#[test]
fn covered_or_exiting_text_cannot_pass() {
    let expected = vec![(USEFUL.0.into(), USEFUL.1.into())];
    for mode in [1, 2, 4] {
        assert_eq!(useful_content(&runtime(mode), &expected), 0, "mode {mode}");
    }
    assert_eq!(useful_content(&revealing(), &expected), 0, "revealing");
    assert_eq!(useful_content(&exiting_runtime(), &expected), 0, "exiting");
    assert_eq!(useful_content(&runtime(5), &expected), 1);
}
#[test]
fn exiting_scale_overlay_cannot_pass() {
    let expected = vec![(USEFUL.0.into(), USEFUL.1.into())];
    let rt = exiting_overlay_runtime();
    let elements = rt.elements();
    let cover = elements
        .iter()
        .find(|el| el.key.as_deref() == Some("exiting-cover"))
        .expect("exiting overlay must still be presented");
    assert!(cover.exiting);
    assert!(cover.opacity >= 0.999);
    assert_eq!(useful_content(&rt, &expected), 0, "exiting scale overlay");
}
