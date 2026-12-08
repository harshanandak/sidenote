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
fn spawn(test: &str, root: &Path) -> std::process::Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test, "--nocapture"])
        .env(CASE, "1")
        .env(CASE_ROOT, root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.output().unwrap()
}
fn activate() {
    let root = PathBuf::from(std::env::var_os(CASE_ROOT).unwrap());
    let fixture = prepare_fixture(&root).unwrap();
    let probe = Probe {
        _fixture: fixture,
        entry: Instant::now(),
        rust_entry_unix_us: 1,
        content_token: 1,
        output: root.join("receipts").join("launch.json"),
        expected: vec![(USEFUL.0.into(), USEFUL.1.into())],
        marks: Mutex::new(Some(vec![(Stage::RustEntry, 0)])),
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
fn child() -> bool {
    if std::env::var_os(CASE).is_none() {
        return false;
    }
    activate();
    first_drawn(&runtime(0));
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
    let output = spawn("shell_frame_does_not_finish_useful_content", &root);
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stderr).contains(SURVIVED),
        "shell child: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!root.join("receipts").join("launch.json").exists());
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
