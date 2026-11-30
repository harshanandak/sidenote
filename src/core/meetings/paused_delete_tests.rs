use super::recycle_meeting_in;
use crate::core::{
    meeting_delete::{DeleteError, DeleteStage, Eligibility, Storage, busy, suppressed_ids},
    meeting_parts::{self, Meeting, Phase},
    meeting_router::jobs,
    notes::{Helper, NotesSettings, Request, queue},
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::PathBuf,
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

const FIRST: &str = "1000-1";
const SECOND: &str = "2000-1";
const WAIT: Duration = Duration::from_secs(2);

struct Fixture {
    _temp: tempfile::TempDir,
    state: PathBuf,
    hex: PathBuf,
    notes_lock: Mutex<()>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let fixture = Self {
            state: temp.path().join("state"),
            hex: temp.path().join("hex"),
            _temp: temp,
            notes_lock: Mutex::new(()),
        };
        fs::create_dir(&fixture.state).unwrap();
        for id in [FIRST, SECOND] {
            let capture = fixture.hex.join(id);
            fs::create_dir_all(&capture).unwrap();
            fs::write(
                capture.join("manifest.json"),
                br#"{"status":"complete","created_at_ms":1000,"duration_ms":60000}"#,
            )
            .unwrap();
            fs::write(
                capture.join("transcript.ndjson"),
                json!({"start_ms":1000,"end_ms":2000,"source":"microphone", "text":"synthetic ".repeat(30)}).to_string(),
            )
            .unwrap();
            fs::write(capture.join("audio.wav"), id).unwrap();
        }
        fixture
    }

    fn paused(&self) -> Meeting {
        let mut meeting = Meeting::begin(&self.state, FIRST, 1000).unwrap();
        meeting.pause(&self.state).unwrap();
        meeting
    }

    fn store(&self) -> Storage {
        Storage::new(&self.hex, &self.state).unwrap()
    }

    fn recycle(
        &self,
        unsaved: bool,
        status: impl FnOnce() -> Value,
    ) -> Result<String, DeleteError> {
        recycle_meeting_in(
            &self.state,
            &self.hex,
            FIRST,
            "Synthetic meeting".into(),
            unsaved,
            &self.notes_lock,
            || Some(status()),
        )
    }

    fn enqueue(&self, settings: &NotesSettings) {
        let source = meeting_parts::source(&self.state, &self.hex, FIRST);
        queue::enqueue_in(
            &self.state,
            &source,
            FIRST,
            Some(Request::MakeNotes),
            settings,
        )
        .unwrap();
    }
}

fn idle() -> Value {
    json!({"protocol":6,"meeting_state":"idle"})
}

fn assert_writer_busy(result: Result<String, DeleteError>) {
    let Err(DeleteError::RefusedBusy(failure)) = result else {
        panic!("expected a writer claim refusal");
    };
    assert_eq!(
        failure.stage.details().0,
        DeleteStage::WriterClaims.details().0
    );
    assert!(busy(&failure.source));
}

fn recycle_and_restore_paused(job_state: &str, status: impl FnOnce() -> Value) {
    let f = Fixture::new();
    for id in [FIRST, SECOND] {
        jobs::enqueue_in(&f.state, &f.hex, id).unwrap();
    }
    let mut meeting = f.paused();
    meeting.resume(&f.state, SECOND, 2000).unwrap();
    meeting.pause(&f.state).unwrap();
    let input = meeting_parts::inputs(&f.state).join(FIRST);
    let notes = input.join("notes.md");
    fs::write(&notes, "Synthetic notes").unwrap();
    f.enqueue(&NotesSettings::default());
    let job = f.state.join(format!("local/notes-jobs/{FIRST}.json"));
    let mut row: Value = serde_json::from_slice(&fs::read(&job).unwrap()).unwrap();
    assert_eq!(row["state"], "queued");
    row["state"] = job_state.into();
    fs::write(&job, row.to_string()).unwrap();

    let store = f.store();
    let inventory = store.inventory(FIRST).unwrap();
    assert_eq!(inventory.ids, [FIRST.to_owned(), SECOND.to_owned()].into());
    let router_rows =
        [FIRST, SECOND].map(|id| f.state.join(format!("local/router-queue/{id}.json")));
    let durable_files = [
        job,
        input.join("manifest.json"),
        f.state.join(format!("local/meeting-parts/{FIRST}.json")),
        notes,
    ]
    .into_iter()
    .chain(router_rows)
    .map(|path| {
        let bytes = fs::read(&path).unwrap();
        (path, bytes)
    })
    .collect::<Vec<_>>();
    assert!(!input.join("english-summary.json").exists());
    let transaction = f.recycle(false, status).unwrap();
    assert_eq!(suppressed_ids(&f.state).unwrap(), inventory.ids);
    assert!(
        inventory
            .members
            .iter()
            .all(|member| !f.state.join(&member.relative).exists())
    );
    for entry in inventory.hex_inputs.iter().filter(|entry| !entry.directory) {
        let bytes = fs::read(f.hex.join(&entry.relative)).unwrap();
        assert_eq!(blake3::hash(&bytes).to_hex().as_str(), entry.hash);
    }

    store.restore(&transaction).unwrap();
    assert!(suppressed_ids(&f.state).unwrap().is_empty());
    assert!(
        inventory
            .members
            .iter()
            .all(|member| f.state.join(&member.relative).exists())
    );
    for (path, bytes) in durable_files {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let restored = meeting_parts::read(&f.state, FIRST).unwrap().unwrap();
    assert_eq!(restored.phase, Phase::Paused);
    assert_eq!(restored.start_ms(), Some(1000));
    assert!(!input.join("english-summary.json").exists());
    assert_eq!(
        serde_json::to_value(store.inventory(FIRST).unwrap().hex_inputs).unwrap(),
        serde_json::to_value(inventory.hex_inputs).unwrap(),
    );
}

#[test]
fn paused_recorder_with_idle_queued_jobs_can_recycle_and_restore() {
    recycle_and_restore_paused(
        "queued",
        || json!({"protocol":6,"meeting_state":"paused","id":SECOND}),
    );
}

#[test]
fn saved_paused_session_with_ownerless_running_job_can_recycle_and_restore() {
    recycle_and_restore_paused("running", idle);
}

#[test]
fn paused_recycle_still_checks_recorder_unsaved_notes_and_pending_start() {
    let f = Fixture::new();
    f.paused();
    assert!(matches!(
        f.recycle(true, || panic!("unsaved notes must block before the probe")),
        Err(DeleteError::Refused(Eligibility::UnsavedNotes))
    ));
    assert!(matches!(
        f.recycle(
            false,
            || json!({"protocol":6,"meeting_state":"recording","id":FIRST})
        ),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));
    Meeting::pending(&f.state, 5000).unwrap();
    assert!(matches!(
        f.recycle(false, idle),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));
    assert_eq!(
        meeting_parts::read(&f.state, FIRST).unwrap().unwrap().phase,
        Phase::Paused
    );
}

#[test]
fn notes_worker_and_recycle_exclude_each_other() {
    let f = Fixture::new();
    let settings = NotesSettings {
        helper: Some(Helper::Claude),
        enabled_at_ms: Some(1),
        ..NotesSettings::default()
    };
    f.enqueue(&settings);
    let (checked, reached) = mpsc::channel();
    let (release, released) = mpsc::channel();
    thread::scope(|scope| {
        let (f, settings) = (&f, &settings);
        let worker = scope.spawn(move || {
            queue::drain_to_helper_check(&f.state, &f.hex, settings, || {
                checked.send(()).unwrap();
                released.recv_timeout(WAIT).unwrap();
            })
            .unwrap();
        });
        reached.recv_timeout(WAIT).unwrap();
        let result = f.recycle(false, idle);
        release.send(()).unwrap();
        worker.join().unwrap();
        assert_writer_busy(result);
    });
    f.enqueue(&settings);

    let (start, started) = mpsc::channel();
    let (finished, finish) = mpsc::channel();
    let drain = || {
        queue::drain_to_helper_check(&f.state, &f.hex, &settings, || {
            panic!("recycled job reached helper")
        })
    };
    thread::scope(|scope| {
        let drain = &drain;
        let worker = scope.spawn(move || {
            started.recv_timeout(WAIT).unwrap();
            finished.send(drain()).unwrap();
        });
        f.recycle(false, || {
            start.send(()).unwrap();
            assert!(busy(&finish.recv_timeout(WAIT).unwrap().unwrap_err()));
            idle()
        })
        .unwrap();
        worker.join().unwrap();
    });
    drain().unwrap();
    f.enqueue(&settings);
    assert!(
        !f.state
            .join(format!("local/notes-jobs/{FIRST}.json"))
            .exists()
    );
    assert!(!f.hex.join(FIRST).join("english-summary.json").exists());
}

#[test]
fn resume_save_and_recycle_exclude_each_other() {
    let f = Fixture::new();
    let mut meeting = f.paused();
    meeting.resume(&f.state, SECOND, 2000).unwrap();
    assert!(matches!(
        f.recycle(false, idle),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));
    meeting.pause(&f.state).unwrap();

    let (start, started) = mpsc::channel();
    let (finished, finish) = mpsc::channel();
    thread::scope(|scope| {
        let state = &f.state;
        let stale = &mut meeting;
        let resume = scope.spawn(move || {
            started.recv_timeout(WAIT).unwrap();
            finished.send(stale.resume(state, SECOND, 2000)).unwrap();
        });
        f.recycle(false, || {
            start.send(()).unwrap();
            assert!(busy(&finish.recv_timeout(WAIT).unwrap().unwrap_err()));
            idle()
        })
        .unwrap();
        resume.join().unwrap();
    });
    let error = meeting.resume(&f.state, SECOND, 2000).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(meeting_parts::list(&f.state).unwrap().is_empty());
    assert!(!meeting_parts::inputs(&f.state).join(FIRST).exists());
    assert_eq!(suppressed_ids(&f.state).unwrap().len(), 2);
}
