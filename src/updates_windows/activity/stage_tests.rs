use super::*;
use std::cell::RefCell;

struct Fixture {
    root: PathBuf,
    writer: Writer,
    samples: Vec<(String, String)>,
}

thread_local! {
    static FIXTURE: RefCell<Option<Fixture>> = const { RefCell::new(None) };
}

pub(crate) fn acquire(kind: ActivityKind) -> Option<io::Result<ActivityGuard>> {
    FIXTURE.with_borrow(|fixture| {
        let fixture = fixture.as_ref()?;
        Some(super::super::activity_at(
            &fixture.root,
            kind,
            Some(&fixture.writer),
        ))
    })
}

pub(super) fn checkpoint(stage: &str) {
    FIXTURE.with_borrow_mut(|fixture| {
        if let Some(fixture) = fixture {
            fixture.writer.flush();
            fixture
                .samples
                .push((stage.into(), admit(&fixture.root).unwrap_err()));
        }
    });
}

const MODE: &str = "SIDENOTE_TEST_ACTIVITY_STAGE_MODE";
const ROOT: &str = "SIDENOTE_TEST_ACTIVITY_STAGE_ROOT";

fn child(mode: &str) -> process::Command {
    let current = std::thread::current();
    let test = current.name().unwrap();
    let mut child = process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", test, "--nocapture"]).env(MODE, mode);
    child
}

#[test]
fn production_stages() {
    match std::env::var(MODE).as_deref() {
        Ok("runner") => {
            io::copy(&mut io::stdin().lock(), &mut io::sink()).unwrap();
            let result = serde_json::json!({"title":"Synthetic notes","context":[],"topics":[],"todo":[],"to_settle":[]});
            eprintln!(
                "{}",
                serde_json::json!({"type":"result","result":result.to_string(),"is_error":false})
            );
        }
        Ok("workflow") => workflow(),
        _ => {
            let root = tempfile::tempdir().unwrap();
            assert!(
                child("workflow")
                    .env(ROOT, root.path())
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}

fn workflow() {
    use crate::core::{
        self, Config, TEST_CHILD,
        notes::{Helper, NotesSettings, queue},
    };
    let root: PathBuf = std::env::var_os(ROOT).unwrap().into();
    let writer = Writer::start(&root).unwrap();
    FIXTURE.set(Some(Fixture {
        root,
        writer,
        samples: Vec::new(),
    }));
    let state = core::state_dir();
    let mut config = Config::load_in(&state).unwrap();
    config.notes = Some(NotesSettings {
        helper: Some(Helper::Claude),
        enabled_at_ms: Some(1),
        ..NotesSettings::default()
    });
    config.save(&state).unwrap();

    let folder = core::meetings_dir().join("1793946600000-4");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        br#"{"status":"complete","created_at_ms":1793946600000,"duration_ms":300000}"#,
    )
    .unwrap();
    fs::write(
        folder.join("quick-title.json"),
        br#"{"title":"Synthetic notes"}"#,
    )
    .unwrap();
    fs::write(
        folder.join("transcript.ndjson"),
        serde_json::json!({
            "start_ms": 1000, "end_ms": 2000, "source": "microphone",
            "text": "synthetic ".repeat(30)
        })
        .to_string(),
    )
    .unwrap();

    TEST_CHILD.set(Some(Box::new(|_| child("runner"))));
    crate::listener::pipeline(None).unwrap();
    queue::run_pending().unwrap();
    let _ = TEST_CHILD.take();
    assert!(folder.join("english-summary.json").is_file());

    let samples = FIXTURE.take().unwrap().samples;
    for (kind, stage) in [
        ("Notes catch-up", "settings read"),
        ("Notes catch-up", "meeting scan"),
        ("Notes catch-up", "enqueue"),
        ("Notes catch-up", "readiness scan"),
        ("Notes catch-up", "worker launch"),
        ("Notes worker", "recovery"),
        ("Notes worker", "runner wait"),
        ("Notes worker", "cleanup"),
    ] {
        assert!(
            samples
                .iter()
                .any(|(_, text)| text.contains(kind) && text.contains(&format!("({stage},"))),
            "missing {kind} {stage}: {samples:?}"
        );
    }
    for pair in samples.windows(2) {
        let (phase, _) = &pair[0];
        if phase == "recovery" || phase == "cleanup" {
            let (next, text) = &pair[1];
            assert!(next.is_empty(), "stage after {phase}: {next}");
            assert!(
                text.contains("Notes worker")
                    && !text.contains("recovery")
                    && !text.contains("cleanup"),
                "{text}"
            );
        }
    }
    assert!(samples.last().unwrap().0.is_empty(), "{samples:?}");
}

#[cfg(feature = "desktop")]
#[test]
fn restart_repair_admission_and_keep() {
    if std::env::var(MODE).as_deref() == Ok("restart") {
        super::super::pipeline_install_tests::restart_repair_fixture();
    } else {
        assert!(child("restart").status().unwrap().success());
    }
}
