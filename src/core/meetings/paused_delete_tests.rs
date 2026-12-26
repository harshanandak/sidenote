use super::{reachable_status, recycle_meeting_in};
#[path = "paused_recycle_races.rs"]
mod races;
use crate::core::{
    meeting_delete::{DeleteError, Eligibility, Storage, suppressed_ids},
    meeting_parts::{self, Meeting, Phase},
    meeting_router::jobs,
    notes::{NotesSettings, Request, queue},
};
pub(in crate::core) use races::{Point, at};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Mutex};

const FIRST: &str = "1000-1";
const SECOND: &str = "2000-1";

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

    fn recycle(&self, unsaved: bool, status: impl FnMut() -> Value) -> Result<String, DeleteError> {
        let mut status = status;
        self.recycle_with(unsaved, || Some(status()))
    }

    fn recycle_without_hex(&self) -> Result<String, DeleteError> {
        self.recycle_with(false, || None)
    }

    fn write_status(&self, status: &str) {
        let manifest = self.hex.join(FIRST).join("manifest.json");
        fs::write(manifest, json!({ "status": status }).to_string()).unwrap();
    }

    fn recycle_with(
        &self,
        unsaved: bool,
        status: impl FnMut() -> Option<Value>,
    ) -> Result<String, DeleteError> {
        recycle_meeting_in(
            &self.state,
            &self.hex,
            (FIRST, "Synthetic meeting".into()),
            unsaved,
            &self.notes_lock,
            status,
            &mut None,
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
    json!({"protocol":crate::hex_engine::PROTOCOL,"meeting_state":"idle"})
}

fn recycle_and_restore_paused(job_state: &str, status: impl FnMut() -> Value) {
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
        || json!({"protocol":crate::hex_engine::PROTOCOL,"meeting_state":"paused","id":SECOND}),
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
            || json!({"protocol":crate::hex_engine::PROTOCOL,"meeting_state":"recording","id":FIRST})
        ),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));
    let mut session = meeting_parts::read(&f.state, FIRST).unwrap().unwrap();
    session.pending_start_ms = Some(5000);
    session.save(&f.state).unwrap();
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
fn paused_failed_and_finished_meetings_recycle_without_hex() {
    let paused = Fixture::new();
    paused.paused();
    paused.write_status("recording");

    let failed = Fixture::new();
    let mut meeting = failed.paused();
    meeting.phase = Phase::Ended;
    meeting.save(&failed.state).unwrap();
    failed.enqueue(&NotesSettings::default());
    let job = failed.state.join(format!("local/notes-jobs/{FIRST}.json"));
    let mut row: Value = serde_json::from_slice(&fs::read(&job).unwrap()).unwrap();
    row["state"] = "backend_error".into();
    fs::write(&job, row.to_string()).unwrap();

    let interrupted = Fixture::new();
    interrupted.write_status("interrupted");

    for f in [paused, failed, interrupted, Fixture::new()] {
        let transaction = f.recycle_without_hex().unwrap();
        assert!(suppressed_ids(&f.state).unwrap().contains(FIRST));
        f.store().restore(&transaction).unwrap();
        assert!(suppressed_ids(&f.state).unwrap().is_empty());
    }
}

#[test]
fn unfinished_summary_text_is_discarded_and_never_part_of_the_delete() {
    let f = Fixture::new();
    f.paused();
    let folder = f.state.join("local/notes-partial");
    fs::create_dir_all(&folder).unwrap();
    let text = folder.join(format!("{FIRST}.json"));
    let other = folder.join(format!("{SECOND}.json"));
    fs::write(&text, "{}").unwrap();
    fs::write(&other, "{}").unwrap();
    let store = f.store();
    let members = store.inventory(FIRST).unwrap().members;
    assert!(
        members
            .iter()
            .all(|member| !member.relative.starts_with("local/notes-partial"))
    );
    let transaction = f.recycle(false, idle).unwrap();
    assert!(!text.exists());
    assert!(other.exists());
    store.restore(&transaction).unwrap();
    assert!(!text.exists());
}

#[test]
fn a_recording_meeting_is_refused_without_hex() {
    let saved = Fixture::new();
    Meeting::begin(&saved.state, FIRST, 1000).unwrap();
    assert!(matches!(
        saved.recycle_without_hex(),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));

    let pending = Fixture::new();
    let mut session = pending.paused();
    Meeting::pending(&pending.state, 5000).unwrap();
    session.pending_start_ms = Some(5000);
    session.save(&pending.state).unwrap();
    assert!(matches!(
        pending.recycle_without_hex(),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));

    let other_pending = Fixture::new();
    other_pending.paused();
    Meeting::pending(&other_pending.state, 5000).unwrap();
    assert!(other_pending.recycle_without_hex().is_ok());

    let unrecorded = Fixture::new();
    for (status, expected) in [
        ("starting", Eligibility::Recording),
        ("recording", Eligibility::Recording),
        ("transcribing", Eligibility::Processing),
    ] {
        unrecorded.write_status(status);
        assert!(matches!(
            unrecorded.recycle_without_hex(),
            Err(DeleteError::Refused(refused)) if refused == expected
        ));
        assert!(suppressed_ids(&unrecorded.state).unwrap().is_empty());
    }
}

#[test]
fn a_reply_hex_rejects_is_not_treated_as_hex_being_absent() {
    use crate::hex_engine::{CompatibilityReason, HexError};
    assert!(reachable_status(Err(HexError::HexNotRunning)).is_none());
    assert!(reachable_status(Err(HexError::Timeout)).is_none());
    let rejected = HexError::unsupported(CompatibilityReason::ServerVersionMismatch);
    let status = reachable_status(Err(rejected)).unwrap();
    let f = Fixture::new();
    assert!(matches!(
        f.recycle(false, || status.clone()),
        Err(DeleteError::Refused(Eligibility::StatusUnknown))
    ));
}
