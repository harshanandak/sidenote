use super::*;
use crate::core::notes::{
    attempt,
    partial::{self, Partial},
};
use std::{collections::BTreeSet, time::Instant};

const HALF: &str = r#"{"title":"Plan the delivery","context":["The kit is late."],"topics":[{"title":"Lamp","points":[{"type":"decided","text":"Print three samples."},{"type":"fact","text":"Cost is fo"#;

fn files(folder: &Path, into: &mut BTreeSet<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, into);
        } else {
            into.insert(path);
        }
    }
}
fn all_files(root: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    files(root, &mut found);
    found
}

/// Shows half an answer before each notes reply, and checks who can see it.
struct Showing<'a> {
    root: &'a Path,
    fake: Fake,
    shown: usize,
    left_behind: Option<Vec<u8>>,
}
impl<'a> Showing<'a> {
    fn new(root: &'a Path, replies: Vec<Result<String, Failure>>) -> Self {
        Self {
            root,
            fake: Fake::new(replies),
            shown: 0,
            left_behind: None,
        }
    }
}
impl Run for Showing<'_> {
    fn installed(&self, _: Helper) -> bool {
        true
    }
    fn run(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
    ) -> Result<String, Failure> {
        assert!(
            !partial::path(self.root, ID).exists(),
            "unfinished text outlived the notes call"
        );
        self.fake.run(helper, model, prompt, timeout)
    }
    fn run_shown(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
        partial: &Partial,
    ) -> Result<String, Failure> {
        let path = partial::path(self.root, ID);
        assert!(!path.exists(), "text from a rejected answer was kept");
        let before = all_files(self.root);
        let first = Instant::now();
        let after = |ms| move || first + Duration::from_millis(ms);
        partial.show_by(HALF, after(0));
        let text = partial::read(self.root, ID).unwrap().unwrap();
        assert_eq!(text.title, "Plan the delivery");
        assert_eq!(text.topics[0].points.len(), 1);
        let added: Vec<_> = all_files(self.root).difference(&before).cloned().collect();
        assert_eq!(added, std::slice::from_ref(&path));
        self.left_behind = Some(fs::read(&path).unwrap());

        fs::remove_file(&path).unwrap();
        let more = format!("{HALF}ur cents.\"");
        partial.show_by(&more, after(499));
        assert!(!path.exists(), "written again inside the interval");
        partial.show_by(HALF, after(500));
        assert!(!path.exists(), "unchanged text was written again");
        partial.show_by(&more, after(1000));
        let text = partial::read(self.root, ID).unwrap().unwrap();
        assert_eq!(text.topics[0].points[1].text, "Cost is four cents.");
        self.shown += 1;
        self.fake.run(helper, model, prompt, timeout)
    }
}

/// The first answer is rejected, so the second must start with nothing shown.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn unfinished_text_is_gone_once_the_checked_notes_are_saved() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    enqueue(&root.0, &settings, None);
    let mut run = Showing::new(&root.0, vec![Ok(HALF.into()), Ok(summary()), Ok(sorted())]);
    drain(&root.0, &settings, &mut run);
    assert_eq!(run.shown, 2);
    assert!(matches!(
        state(&root.0),
        JobState::Done {
            tasks_failed: false,
            ..
        }
    ));
    assert!(folder.join("english-summary.json").is_file());
    assert!(!partial::path(&root.0, ID).exists());
    assert_eq!(partial::read(&root.0, ID).unwrap(), None);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_failed_run_removes_its_text_and_keeps_the_saved_notes() {
    for replies in [
        vec![Err(Failure::Backend { exit: Some(1) })],
        vec![Err(Failure::TimedOut)],
        vec![Err(Failure::Busy)],
        vec![Ok(HALF.into()), Ok("not notes".into())],
    ] {
        let root = Temp::new();
        let folder = meeting(&root.0, PRIVATE);
        let settings = settings_fixture();
        enqueue(&root.0, &settings, None);
        drain(
            &root.0,
            &settings,
            &mut Fake::new(vec![Ok(summary()), Ok(sorted())]),
        );
        let saved = || {
            ["english-summary.json", "tasks.json"].map(|name| fs::read(folder.join(name)).unwrap())
        };
        let before = saved();
        queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &settings).unwrap();
        let mut run = Showing::new(&root.0, replies);
        drain(&root.0, &settings, &mut run);
        assert!(run.shown > 0);
        assert!(!matches!(state(&root.0), JobState::Done { .. }));
        assert!(!partial::path(&root.0, ID).exists());
        assert_eq!(saved(), before);
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn text_left_by_a_crash_is_never_served_and_the_next_worker_removes_it() {
    let root = Temp::new();
    meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    enqueue(&root.0, &settings, None);
    let mut run = Showing::new(&root.0, vec![Err(Failure::TimedOut)]);
    drain(&root.0, &settings, &mut run);
    let path = partial::path(&root.0, ID);
    fs::write(&path, run.left_behind.unwrap()).unwrap();
    assert_eq!(partial::read(&root.0, ID).unwrap(), None);
    drain(&root.0, &settings, &mut Fake::new(vec![]));
    assert!(!path.exists());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_cancelled_run_stops_showing_its_text() {
    struct Cancel<'a>(&'a Path);
    impl Run for Cancel<'_> {
        fn installed(&self, _: Helper) -> bool {
            true
        }
        fn run(&mut self, _: Helper, _: &str, _: String, _: Duration) -> Result<String, Failure> {
            unreachable!("only the notes call runs")
        }
        fn run_shown(
            &mut self,
            _: Helper,
            _: &str,
            _: String,
            _: Duration,
            partial: &Partial,
        ) -> Result<String, Failure> {
            partial.show(HALF);
            assert!(partial::read(self.0, ID).unwrap().is_some());
            let run = attempt::active(self.0, ID).unwrap().unwrap();
            assert!(attempt::request_cancel(self.0, &run).unwrap());
            assert_eq!(partial::read(self.0, ID).unwrap(), None);
            Err(Failure::Backend { exit: None })
        }
    }
    let root = Temp::new();
    meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    enqueue(&root.0, &settings, None);
    drain(&root.0, &settings, &mut Cancel(&root.0));
    assert!(!partial::path(&root.0, ID).exists());
}

#[cfg(windows)]
mod cli {
    use super::*;
    use crate::core::{notes::helper, runner_process::TEST_CHILD};
    use serde_json::json;
    use std::process::Command;

    fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(30), "no {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn delta(text: &str) {
        eprintln!(
            r#"{{"type":"stream_event","event":{}}}"#,
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":text}})
        );
    }

    /// Stands in for the CLI. The parent names the mode and a release file.
    #[test]
    fn partial_fixture_child() {
        let mut args = std::env::args_os();
        let Some(mode) = args.find_map(|arg| {
            arg.to_str()?
                .strip_prefix("partial-fixture:")
                .map(str::to_owned)
        }) else {
            return;
        };
        args.next();
        let release = PathBuf::from(args.next().unwrap());
        std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
        let result = |text: String| json!({"type":"result","is_error":false,"result":text});
        match mode.as_str() {
            "stream" => {
                delta(r#"{"title":"Plan the delivery","#);
                std::thread::sleep(Duration::from_millis(600));
                delta(r#""context":["The kit"#);
                wait_for("release", || release.exists());
                eprintln!("{}", result(summary()));
            }
            "cut" => delta(HALF),
            "unended" => delta(&summary()),
            "tasks" => eprintln!("{}", result(sorted())),
            "codex" => eprintln!(
                "{}",
                json!({"type":"item.completed","item":{"id":"1","type":"agent_message","text":summary()}})
            ),
            _ => panic!("unexpected mode {mode}"),
        }
        std::process::exit(0);
    }

    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_CHILD.with(|c| c.take());
        }
    }
    /// Runs the real CLI path with each command answered by the fixture `mode` picks.
    fn run(root: &Path, helper: Helper, mode: impl Fn(&[String]) -> &'static str + 'static) {
        let release = root.join("release");
        TEST_CHILD.with(|c| {
            c.replace(Some(Box::new(move |command: &Command| {
                let args: Vec<_> = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap().to_owned())
                    .collect();
                let mut child = Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::notes::tests::partial::cli::partial_fixture_child",
                        "--nocapture",
                        "--skip",
                    ])
                    .arg(format!("partial-fixture:{}", mode(&args)))
                    .arg("--skip")
                    .arg(&release);
                child
            })))
        });
        let _reset = Reset;
        let settings = NotesSettings {
            helper: Some(helper),
            ..settings_fixture()
        };
        enqueue(root, &settings, None);
        drain(root, &settings, &mut helper::Cli::new(None));
    }
    fn streams(args: &[String]) -> bool {
        args.iter().any(|arg| arg == "stream-json")
            && args.iter().any(|arg| arg == "--include-partial-messages")
    }

    /// The fixture exits only after the reader thread has seen the text.
    #[test]
    fn claude_text_is_readable_before_the_cli_exits() {
        let root = Temp::new();
        let folder = meeting(&root.0, PRIVATE);
        let watched = root.0.clone();
        let reader = std::thread::spawn(move || {
            let mut text = None;
            wait_for("unfinished text", || {
                text = partial::read(&watched, ID).ok().flatten();
                text.is_some()
            });
            assert!(
                !watched
                    .join("meetings")
                    .join(ID)
                    .join("english-summary.json")
                    .exists()
            );
            fs::write(watched.join("release"), "").unwrap();
            text.unwrap()
        });
        run(&root.0, Helper::Claude, |args| {
            if streams(args) { "stream" } else { "tasks" }
        });
        assert_eq!(reader.join().unwrap().title, "Plan the delivery");
        assert!(matches!(
            state(&root.0),
            JobState::Done {
                tasks_failed: false,
                ..
            }
        ));
        assert!(folder.join("english-summary.json").is_file());
        assert!(!partial::path(&root.0, ID).exists());
    }

    #[test]
    fn a_stream_without_its_final_result_is_rejected() {
        for mode in ["cut", "unended"] {
            let root = Temp::new();
            let folder = meeting(&root.0, PRIVATE);
            run(&root.0, Helper::Claude, move |args| {
                assert!(streams(args));
                mode
            });
            assert!(
                matches!(state(&root.0), JobState::BackendError { .. }),
                "{mode}"
            );
            assert!(!folder.join("english-summary.json").exists(), "{mode}");
            assert!(!partial::path(&root.0, ID).exists(), "{mode}");
        }
    }

    #[test]
    fn codex_is_asked_exactly_as_before() {
        let root = Temp::new();
        let folder = meeting(&root.0, PRIVATE);
        run(&root.0, Helper::Codex, |args| {
            let model = Helper::Codex.default_model();
            let plain: Vec<_> = helper::runner(Helper::Codex, "")
                .args
                .iter()
                .map(|arg| arg.replace("{model}", model))
                .collect();
            assert_eq!(args, plain);
            "codex"
        });
        assert!(folder.join("english-summary.json").is_file());
        assert!(!root.0.join("local/notes-partial").exists());
    }
}
