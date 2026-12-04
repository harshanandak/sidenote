use super::*;
use crate::core::meeting_parts::{self, EndedNotes, Meeting, NotesIntent::Automatic};
use crate::core::meeting_router::revision::{self, Revision};
pub(super) fn dir(root: &Path) -> PathBuf {
    root.join("local/transcripts").join(ID)
}
pub(super) fn selected(root: &Path, folder: &Path) -> (String, Revision) {
    let selection = transcript::chosen(root, ID, folder, None, 0, 10_000)
        .unwrap()
        .unwrap();
    let (_, data) = revision::load(&dir(root), Some(&selection.revision))
        .unwrap()
        .unwrap();
    let id = crate::core::meeting_router::jobs::handoff::tests::complete(
        root,
        ID,
        &data.transcript.baseline,
        "te",
    )
    .unwrap();
    let (_, data) = revision::load(&dir(root), Some(&id)).unwrap().unwrap();
    (id, data)
}
#[test]
fn routed_fallback_renders_preferred_bytes_with_or_without_an_override() {
    let (root, folder, _) = routing_setup();
    let first_row = r#"{"start_ms":1000,"end_ms":2000,"source":"microphone","text":"Synthetic first-part speech"}"#;
    let second_row = r#"{"start_ms":2500,"end_ms":3500,"source":"microphone","text":"Synthetic second-part speech"}"#;
    let preferred = format!(" \t{first_row}\r\n \t\r\n");
    let fallback = format!("\r\n  {second_row}\r\n\t\r\n");
    let first_line = "[00:00:01.000] You (English): Synthetic first-part speech\n";
    let second_line = "[00:00:02.500] You (English): Synthetic second-part speech\n";
    store_io::atomic_write(
        &folder.join("hex-original/transcript.ndjson"),
        preferred.as_bytes(),
    )
    .unwrap();
    let hex = folder.parent().unwrap();
    let second_id = "1793946900000-456";
    let second = hex.join(second_id);
    fs::create_dir(&second).unwrap();
    fs::copy(folder.join("manifest.json"), second.join("manifest.json")).unwrap();
    fs::write(second.join("transcript.ndjson"), &fallback).unwrap();
    let mut meeting =
        crate::core::meeting_parts::Meeting::begin(&root.0, ID, 1793946600000).unwrap();
    meeting.resume(&root.0, second_id, 1793946900000).unwrap();
    let mut ended = crate::core::meeting_parts::end_in_hex(&root.0, ID, second_id)
        .unwrap()
        .unwrap();
    let prepared = ended.prepare_notes(&root.0, hex).unwrap();
    let sidecar_path = prepared.join("sidenote-part-baselines.bin");
    let sidecar = fs::read(&sidecar_path).unwrap();
    let mut frames = sidecar.as_slice();
    for (id, source, expected, line) in [
        (ID, &folder, preferred, first_line),
        (second_id, &second, fallback, second_line),
    ] {
        let captured = transcript::captured(source).unwrap();
        assert_eq!(captured, expected.as_bytes());
        let (len, rest) = frames.split_at(8);
        assert_eq!(
            u64::from_le_bytes(len.try_into().unwrap()),
            captured.len() as u64
        );
        let (frame, rest) = rest.split_at(captured.len());
        assert_eq!(frame, captured.as_slice());
        frames = rest;
        let rendered = transcript::chosen_part(&root.0, id, source, None, 0, 10_000)
            .unwrap()
            .unwrap()
            .render();
        assert_eq!(rendered, line);
    }
    assert!(frames.is_empty());

    let parts: Vec<crate::core::meeting_parts::Part> =
        store_io::read(&prepared.join("sidenote-parts.json")).unwrap();
    let manifest: serde_json::Value = store_io::read(&prepared.join("manifest.json")).unwrap();
    let aggregate = fs::read_to_string(prepared.join("transcript.ndjson")).unwrap();
    let frames = super::super::external_baselines::frames(&sidecar, parts.len()).unwrap();
    let retained = super::super::joined::Retained {
        requested_ms: manifest["notes_requested_at_ms"].as_i64().unwrap(),
        parts: &parts,
        frames: &frames,
        transcript: &aggregate,
    };
    let rendered = |at| {
        super::super::joined::chosen(&root.0, hex, ID, &prepared, None, 0, at)
            .unwrap()
            .unwrap()
            .1
    };
    let expected =
        format!("{first_line}[00:05:02.500] You (English): Synthetic second-part speech\n");
    assert_eq!(rendered(20_000), expected);
    let edited = br#"{"start_ms":1000,"text":"Edited physical transcript"}"#;
    fs::write(folder.join("hex-original/transcript.ndjson"), edited).unwrap();
    fs::write(second.join("transcript.ndjson"), edited).unwrap();
    assert!(rendered(30_000).contains("Edited physical transcript"));
    fs::remove_file(sidecar_path).unwrap();
    for name in ["manifest.json", "sidenote-parts.json", "transcript.ndjson"] {
        fs::write(prepared.join(name), b"invalid after capture").unwrap();
    }
    let choose = |pin, at| {
        super::super::joined::chosen_with(
            &root.0,
            hex,
            ID,
            &prepared,
            pin,
            (0, at),
            Some(&retained),
        )
    };
    assert_eq!(choose(None, 40_000).unwrap().unwrap().1, expected);
    let missing = "0".repeat(64);
    let deadline = retained.requested_ms + 360_000;
    assert!(deadline - 1 > 360_000);
    let error = choose(Some(&missing), deadline - 1).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(store_io::message(&error), Some("routing_pending"));
    assert_eq!(
        choose(Some(&missing), deadline).unwrap().unwrap().1,
        transcript::render(&aggregate)
    );

    // A regression cannot reach the catalog scan while this migration lock is held.
    let _migration_lock = store_io::lock(&root.0.join("local/config.lock")).unwrap();
    super::super::joined::BEFORE_RETAINED_CONFIG.set(Some(|root| {
        fs::remove_file(root.join("config.json")).unwrap();
    }));
    let error = choose(Some(&missing), deadline).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(!root.0.join("config.json").exists());
}

#[test]
fn damaged_bound_receipt_stays_visible_and_inactive_without_rewriting_it() {
    let (temp, first, settings) = routing_setup();
    let root = &temp.0;
    let hex = first.parent().unwrap();
    Meeting::begin(root, ID, 1793946600000).unwrap();
    let mut ended = meeting_parts::end_in_hex(root, ID, ID).unwrap().unwrap();
    let folder = ended.prepare_notes(root, hex).unwrap();
    queue::bind_fixture(root, &folder, &ended, &settings).unwrap();
    let job_path = root.join("local/notes-jobs").join(format!("{ID}.json"));
    let original = fs::read(&job_path).unwrap();
    let mut job: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let legacy = crate::core::recording_source::revision::input(&folder).unwrap();
    let notes = folder.join("notes.md");
    fs::write(&notes, b"Synthetic prior notes").unwrap();
    let scan = || {
        queue::start_worker_in(root, hex, i64::MAX, || panic!("refused job launched")).unwrap();
        drain(root, &settings, &mut Fake::new(vec![]));
    };
    for revision in ["ended:1", legacy.as_str()] {
        job["input_revision"] = revision.into();
        store_io::write(&job_path, &job).unwrap();
        let damaged = fs::read(&job_path).unwrap();
        for _ in 0..2 {
            scan();
            assert!(!queue::active(root, ID).unwrap());
            assert_eq!(
                super::super::status_records(root, [ID])[ID].state,
                JobState::InputBlocked
            );
        }
        assert!(
            queue::enqueue_in(
                root,
                folder.parent().unwrap(),
                ID,
                Some(Request::TryAgain),
                &settings
            )
            .is_err()
        );
        assert_eq!(fs::read(&job_path).unwrap(), damaged);
        assert_eq!(fs::read(&notes).unwrap(), b"Synthetic prior notes");
    }
    fs::write(&job_path, &original).unwrap();
    for (error, active) in [(5, false), (32, true)] {
        queue::BINDING_READ_ERROR.set(Some(error));
        for _ in 0..2 {
            scan();
            assert_eq!(queue::active(root, ID).unwrap(), active);
            assert_eq!(
                super::super::status_records(root, [ID])[ID].state,
                if active {
                    JobState::Queued
                } else {
                    JobState::InputBlocked
                }
            );
        }
        assert_eq!(fs::read(&job_path).unwrap(), original);
        assert_eq!(fs::read(&notes).unwrap(), b"Synthetic prior notes");
    }
    queue::BINDING_READ_ERROR.set(None);
    assert!(queue::active(root, ID).unwrap());
    assert_eq!(
        super::super::status_records(root, [ID])[ID].state,
        JobState::Queued
    );
    fs::remove_file(folder.join("sidenote-part-baselines.bin")).unwrap();
    scan();
    assert!(queue::active(root, ID).unwrap());
    assert_eq!(
        super::super::status_records(root, [ID])[ID].state,
        JobState::Queued
    );
}

#[test]
fn optimistic_binding_read_converges_on_the_admitted_generation() {
    for prepare in [false, true] {
        let (temp, first, settings) = routing_setup();
        let root = &temp.0;
        let hex = first.parent().unwrap();
        Meeting::begin(root, ID, 1793946600000).unwrap();
        let mut ended = meeting_parts::end_in_hex(root, ID, ID).unwrap().unwrap();
        let folder = ended.prepare_notes(root, hex).unwrap();
        queue::BEFORE_BINDING_MARKER_READ.set(Some(Box::new({
            let (root, folder, ended, settings) = (
                root.clone(),
                folder.clone(),
                ended.clone(),
                settings.clone(),
            );
            move || {
                let _claim = queue::try_job_claim(&root, ID).unwrap();
                queue::bind_fixture(&root, &folder, &ended, &settings).unwrap();
                if prepare {
                    queue::BEFORE_BINDING_MARKER_READ.set(Some(Box::new(move || {
                        let claim = queue::try_job_claim(&root, ID);
                        assert!(claim.is_err_and(|e| crate::core::meeting_delete::busy(&e)));
                    })));
                }
            }
        })));
        let submit = || {
            queue::enqueue_request(
                root,
                folder.parent().unwrap(),
                ID,
                Some(Request::TryAgain),
                &settings,
                false,
            )
        };
        let admission = if prepare {
            let result = ended
                .admit_ended_notes(root, hex, Automatic, |_, _, _| submit().map(Some))
                .unwrap();
            let EndedNotes::Admitted(admission) = result else {
                panic!("preparation failed to confirm the admitted binding: {result:?}");
            };
            admission
        } else {
            submit().unwrap()
        };
        let saved = queue::read(root, ID).unwrap().unwrap();
        assert!(queue::BEFORE_BINDING_MARKER_READ.take().is_none());
        assert!(saved.generation.is_some());
        assert_eq!(admission, Admission::Existing(saved.generation));
        assert_eq!(
            fs::read(folder.join("sidenote-notes-binding-1")).unwrap(),
            saved.input_revision.unwrap().as_bytes(),
        );
    }
}

#[test]
fn missing_helper_sweep_preserves_the_receipt_that_won_the_job_claim() {
    sweep_claim(false);
    sweep_claim(true);
}

fn sweep_claim(busy: bool) {
    struct Installing<F>(std::cell::Cell<Option<F>>, Fake);
    impl<F: FnOnce()> Run for Installing<F> {
        fn installed(&self, _: Helper) -> bool {
            if let Some(checkpoint) = self.0.take() {
                checkpoint();
            }
            true
        }
        fn run(
            &mut self,
            helper: Helper,
            model: &str,
            prompt: String,
            timeout: Duration,
        ) -> Result<String, Failure> {
            self.1.run(helper, model, prompt, timeout)
        }
    }

    let (temp, first, settings) = routing_setup();
    let root = &temp.0;
    let hex = first.parent().unwrap();
    Meeting::begin(root, ID, 1793946600000).unwrap();
    let mut ended = meeting_parts::end_in_hex(root, ID, ID).unwrap().unwrap();
    let folder = ended.prepare_notes(root, hex).unwrap();
    queue::enqueue_in(
        root,
        folder.parent().unwrap(),
        ID,
        Some(Request::TryAgain),
        &settings,
    )
    .unwrap();
    let path = root.join(format!("local/notes-jobs/{ID}.json"));
    let mut missing = queue::read(root, ID).unwrap().unwrap();
    missing.state = JobState::HelperMissing;
    store_io::write(&path, &missing).unwrap();

    let later = enqueue_later(root, hex, &settings);
    let _claim = busy.then(|| queue::try_job_claim(root, ID).unwrap());
    if busy {
        queue::BEFORE_JOB_CLAIM.set(Some(Box::new(|id| assert_ne!(id, ID))));
    }
    let marker = folder.join("sidenote-notes-binding-1");
    let winner = std::cell::Cell::new(None);
    let checkpoint = || {
        if busy {
            winner.set(Some((fs::read(&path).unwrap(), None)));
            return;
        }
        let _claim = queue::try_job_claim(root, ID).unwrap();
        let generation = queue::bind_fixture(root, &folder, &ended, &settings).unwrap();
        let mut accepted = queue::read(root, ID).unwrap().unwrap();
        assert_ne!(accepted.generation, missing.generation);
        assert_eq!(accepted.generation, Some(generation));
        accepted.state = JobState::NoHelper;
        store_io::write(&path, &accepted).unwrap();
        let binding = fs::read(&marker).unwrap();
        winner.set(Some((fs::read(&path).unwrap(), Some(binding))));
    };
    let mut run = Installing(
        std::cell::Cell::new(Some(checkpoint)),
        Fake::new(vec![Ok(summary()), Ok(sorted())]),
    );
    drain(root, &settings, &mut run);
    drop(queue::BEFORE_JOB_CLAIM.take());
    let (receipt, binding) = winner.take().unwrap();
    assert_eq!(fs::read(path).unwrap(), receipt);
    assert_eq!(fs::read(marker).ok(), binding);
    assert!(later.join("english-summary.json").is_file());
}

#[test]
fn ended_worker_admits_resumed_capture_and_keeps_it_through_drain() {
    let changed = "Wrong speech ".repeat(25);
    let auth = JobState::HelperAuth { exit: Some(1) };
    retained_capture_after_change(&changed, auth.clone());
    retained_capture_after_change("Wrong speech", auth);
    retained_capture_after_change("", JobState::NoHelper);
    retained_capture_after_change("", JobState::InputBlocked);
}

fn retained_capture_after_change(speech_after_capture: &str, expected: JobState) {
    use super::super::external_baselines::Capture;
    let (temp, first, settings) = routing_setup();
    let root = &temp.0;
    let hex = first.parent().unwrap();
    let mut config: crate::core::Config = store_io::read(&root.join("config.json")).unwrap();
    config.labs.after_stop_language_routing = false;
    store_io::write(&root.join("config.json"), &config).unwrap();
    let mut meeting = Meeting::begin(root, ID, 1793946600000).unwrap();
    let second_id = "1793946900000-456";
    let second = hex.join(second_id);
    let speech = fs::read(first.join("transcript.ndjson")).unwrap();
    let write_part = |folder: &Path, duration_ms, rows: &[u8]| {
        let manifest = serde_json::json!({"status":"complete", "duration_ms":duration_ms});
        store_io::write(&folder.join("manifest.json"), &manifest).unwrap();
        fs::write(folder.join("transcript.ndjson"), rows).unwrap();
    };
    write_part(
        &first,
        20_000,
        br#"{"start_ms":0,"text":"Short first part"}"#,
    );
    let end = |part| meeting_parts::end_in_hex(root, ID, part).unwrap().unwrap();
    let mut ended = end(ID);
    let short = ended
        .admit_ended_notes(root, hex, Automatic, |_, inputs, id| {
            queue::enqueue_request(root, inputs, id, None, &settings, false).map(Some)
        })
        .unwrap();
    assert!(matches!(short, EndedNotes::Admitted(Admission::Skipped)));
    assert!(queue::read(root, ID).unwrap().is_none());
    meeting.resume(root, second_id, 1793946900000).unwrap();
    write_part(&second, 40_000, &speech);
    ended = end(second_id);
    let folder = meeting_parts::inputs(root).join(ID);
    let admitted = ended
        .admit_ended_notes(root, hex, Automatic, |_, _, id| {
            let saved = meeting_parts::read(root, id)?.unwrap();
            let capture = Capture::read(&folder, &saved)?;
            if !capture.eligible(root, id, &capture.revision(), true)? {
                return Ok(None);
            }
            queue::bind_fixture(root, &folder, &saved, &settings).map(Some)
        })
        .unwrap();
    let EndedNotes::Admitted(generation) = admitted else {
        panic!("resumed capture was not admitted")
    };
    let mut unknown = Capture::read(&folder, &ended).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_slice(&unknown.manifest).unwrap();
    manifest["duration_ms"] = serde_json::Value::Null;
    unknown.manifest = serde_json::to_vec(&manifest).unwrap();
    assert!(
        !unknown
            .eligible(root, ID, &unknown.revision(), true)
            .unwrap()
    );
    ended
        .save_progress(root, false, Some((second_id, 900_000)))
        .unwrap();
    let blocked = || {
        queue::start_worker_in(root, hex, i64::MAX, || panic!("invalid input launched")).unwrap();
        drain(root, &settings, &mut Fake::new(vec![]));
    };
    let sidecar = folder.join("sidenote-part-baselines.bin");
    let frames = fs::read(&sidecar).unwrap();
    fs::remove_file(&sidecar).unwrap();
    blocked();
    assert!(queue::active(root, ID).unwrap());
    fs::write(&sidecar, b"invalid frames").unwrap();
    blocked();
    fs::write(sidecar, frames).unwrap();
    let suppression = root.join("local/deleted-meeting-ids.json");
    let deleted = serde_json::json!({(ID):"Synthetic receipt"});
    store_io::write(&suppression, &deleted).unwrap();
    blocked();
    fs::remove_file(&suppression).unwrap();
    let modified = folder.clone();
    let guard = root.join(format!("local/recording-guard/{ID}.json"));
    let speech = speech_after_capture.to_owned();
    let outcome = expected.clone();
    queue::AFTER_BOUND_CAPTURE.set(Some(Box::new(move || match outcome {
        JobState::NoHelper => store_io::write(&suppression, &deleted).unwrap(),
        JobState::InputBlocked => fs::write(guard, b"{broken").unwrap(),
        _ => {
            let path = modified.join("manifest.json");
            let mut manifest: serde_json::Value = store_io::read(&path).unwrap();
            manifest["duration_ms"] = 600_000.into();
            store_io::write(&path, &manifest).unwrap();
            let row = serde_json::json!({"start_ms":1,"text":speech});
            fs::write(modified.join("transcript.ndjson"), row.to_string()).unwrap();
        }
    })));
    fs::write(folder.join("quick-title.json"), r#"{"title":"Synthetic"}"#).unwrap();
    let export = folder.join("english-transcript.md");
    fs::write(&export, "stale export").unwrap();
    let mut fake = Fake::new(vec![Err(Failure::Auth { exit: Some(1) })]);
    drain(root, &settings, &mut fake);
    assert_eq!(
        fake.calls.len(),
        usize::from(!speech_after_capture.is_empty()),
        "unexpected helper count after capture for {expected:?} and {speech_after_capture:?}"
    );
    let job = queue::read(root, ID).unwrap().unwrap();
    assert_eq!(job.state, expected);
    if expected == JobState::InputBlocked {
        assert_eq!(fs::read_to_string(&export).unwrap(), "stale export");
    }
    if speech_after_capture.is_empty() {
        return;
    }
    let (prompt, _) = &fake.calls[0];
    assert!(prompt.contains(PRIVATE), "prompt lost retained speech");
    assert!(
        prompt.contains("Length: about 1 minutes\n"),
        "prompt lost retained duration"
    );
    assert!(fs::read_to_string(export).unwrap().contains(PRIVATE));
    assert_eq!(job.generation, Some(generation));
}

fn blocked_capture_setup() -> (Temp, PathBuf, NotesSettings, Generation) {
    bound_capture_setup(300_000)
}

fn set_capture_duration(folder: &Path, duration: u64) {
    let path = folder.join("manifest.json");
    let mut manifest: serde_json::Value = store_io::read(&path).unwrap();
    manifest["duration_ms"] = duration.into();
    store_io::write(&path, &manifest).unwrap();
}

fn bound_capture_setup(duration: u64) -> (Temp, PathBuf, NotesSettings, Generation) {
    let (temp, first, settings) = routing_setup();
    let root = &temp.0;
    let config_path = root.join("config.json");
    let mut config: crate::core::Config = store_io::read(&config_path).unwrap();
    config.labs.after_stop_language_routing = false;
    store_io::write(&config_path, &config).unwrap();
    set_capture_duration(&first, duration);
    Meeting::begin(root, ID, 1793946600000).unwrap();
    let mut ended = meeting_parts::end_in_hex(root, ID, ID).unwrap().unwrap();
    let folder = ended.prepare_notes(root, first.parent().unwrap()).unwrap();
    let generation = queue::bind_fixture(root, &folder, &ended, &settings).unwrap();
    fs::copy(
        first.join("quick-title.json"),
        folder.join("quick-title.json"),
    )
    .unwrap();
    (temp, folder, settings, generation)
}

fn guard_path(root: &Path) -> PathBuf {
    root.join(format!("local/recording-guard/{ID}.json"))
}

fn write_short_guard(path: &Path, key: &str) -> Vec<u8> {
    let state = serde_json::json!({"short":true,"kept":false,"input_revision":key});
    let bytes = serde_json::to_vec(&state).unwrap();
    store_io::atomic_write(path, &bytes).unwrap();
    bytes
}

const STALE_GUARD: &str = "ended:1:stale";

#[test]
fn busy_bound_guard_does_not_starve_a_later_job() {
    contended_bound_job(false);
}

#[test]
fn busy_bound_delete_claim_does_not_abort_the_drain() {
    contended_bound_job(true);
}

fn enqueue_later(root: &Path, meetings: &Path, settings: &NotesSettings) -> PathBuf {
    const LATER: &str = "1793946900000-456";
    let later = meetings.join(LATER);
    fs::create_dir(&later).unwrap();
    for file in ["manifest.json", "transcript.ndjson", "quick-title.json"] {
        fs::copy(meetings.join(ID).join(file), later.join(file)).unwrap();
    }
    let admission = queue::enqueue_request(root, meetings, LATER, None, settings, false).unwrap();
    assert!(matches!(admission, Admission::Queued(_)));
    later
}

fn contended_bound_job(deletion: bool) {
    let (temp, folder, settings, generation) = blocked_capture_setup();
    let root = &temp.0;
    let later = enqueue_later(root, &root.join("meetings"), &settings);
    let job = root.join(format!("local/notes-jobs/{ID}.json"));
    let receipt = fs::read(&job).unwrap();
    let outputs = [
        "english-transcript.md",
        "english-summary.json",
        crate::core::live::NOTES_FILE,
    ]
    .map(|name| folder.join(name));
    let before = outputs.each_ref().map(|path| fs::read(path).ok());
    let guard = guard_path(root);
    write_short_guard(&guard, STALE_GUARD);
    let claim = if deletion {
        crate::core::meeting_delete::writer_claim(root, ID).unwrap()
    } else {
        crate::core::meeting_delete::MeetingClaim::try_lock(&guard.with_extension("lock")).unwrap()
    };
    let mut selected = false;
    queue::BEFORE_JOB_CLAIM.set(Some(Box::new(move |id| {
        if id == ID {
            assert!(!selected, "the drain selected the same contended job twice");
            selected = true;
        }
    })));
    let mut other = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(root, &settings, &mut other);
    drop(queue::BEFORE_JOB_CLAIM.take());
    assert_eq!(other.calls.len(), 2);
    assert!(later.join("english-summary.json").is_file());
    assert_eq!(fs::read(job).unwrap(), receipt);
    assert_eq!(outputs.map(|path| fs::read(path).ok()), before);
    drop(claim);
    let mut retry = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(root, &settings, &mut retry);
    assert_eq!(retry.calls.len(), 2);
    assert!(folder.join("english-summary.json").is_file());
    assert_eq!(
        queue::read(root, ID).unwrap().unwrap().generation,
        Some(generation)
    );
}

#[test]
fn keep_during_prompt_guard_check_retries_the_bound_request() {
    use crate::core::recording_guard as guard;
    let (temp, folder, settings, generation) = blocked_capture_setup();
    let root = &temp.0;
    let meetings = root.join("meetings");
    set_capture_duration(&meetings.join(ID), 20_000);
    let claim_root = root.clone();
    queue::AFTER_BOUND_CAPTURE.set(Some(Box::new(move || {
        assert_eq!(
            guard::eligibility(&claim_root, &meetings, ID).unwrap(),
            guard::Eligibility::Short
        );
        guard::BEFORE_GUARD_LOCK.set(Some(Box::new(move || {
            guard::keep_in(&claim_root, ID).unwrap();
        })));
    })));
    let mut blocked = Fake::new(vec![]);
    drain(root, &settings, &mut blocked);
    assert!(blocked.calls.is_empty());
    let saved = queue::read(root, ID).unwrap().unwrap();
    assert_eq!(saved.generation.as_ref(), Some(&generation));
    assert_eq!(saved.state, JobState::Queued);
    assert_eq!(guard::receipt(root, ID), guard::Eligibility::Eligible);
    let mut retry = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(root, &settings, &mut retry);
    assert_eq!(retry.calls.len(), 2);
    assert!(folder.join("english-summary.json").is_file());
    assert_eq!(
        queue::read(root, ID).unwrap().unwrap().generation,
        Some(generation)
    );
}

#[test]
fn bound_short_capture_publishes_only_when_its_guard_needs_updating() {
    for existing in [None, Some(false), Some(true)] {
        let (temp, folder, settings, generation) = bound_capture_setup(20_000);
        let root = &temp.0;
        let guard = guard_path(root);
        let revision = fs::read_to_string(folder.join("sidenote-notes-binding-1")).unwrap();
        let initial = existing.map(|current| {
            write_short_guard(&guard, if current { &revision } else { STALE_GUARD })
        });
        let mut launched = false;
        queue::start_worker_in(root, &root.join("meetings"), i64::MAX, || {
            launched = true;
            assert_eq!(fs::read(&guard).ok(), initial);
            Ok(())
        })
        .unwrap();
        assert_eq!(launched, existing != Some(true));
        let mut fake = Fake::new(vec![]);
        drain(root, &settings, &mut fake);
        assert!(fake.calls.is_empty());
        let state: serde_json::Value = store_io::read(&guard).unwrap();
        assert_eq!(state["short"], true);
        assert_eq!(state["input_revision"], revision);
        if existing == Some(true) {
            assert_eq!(fs::read(&guard).ok(), initial);
        }
        let saved = queue::read(root, ID).unwrap().unwrap();
        assert_eq!(saved.generation, Some(generation));
        assert_eq!(saved.state, JobState::Queued);
    }
}

#[test]
fn readiness_scan_leaves_guard_transitions_to_the_locked_check() {
    let (temp, folder, settings, _) = blocked_capture_setup();
    let root = &temp.0;
    let config = root.join("config.json");
    let mut settings_file: crate::core::Config = store_io::read(&config).unwrap();
    settings_file.engine_settings.steps.tasks = false;
    store_io::write(&config, &settings_file).unwrap();
    let guard = guard_path(root);
    let before = write_short_guard(&guard, STALE_GUARD);
    let mut launched = false;
    queue::start_worker_in(root, &root.join("meetings"), i64::MAX, || {
        launched = true;
        assert_eq!(fs::read(&guard)?, before);
        Ok(())
    })
    .unwrap();
    assert!(launched);
    let scanned = guard.clone();
    queue::BEFORE_JOB_CLAIM.set(Some(Box::new(move |id| {
        assert_eq!(id, ID);
        assert_eq!(fs::read(&scanned).unwrap(), before);
    })));
    let claimed = guard.clone();
    let revision = fs::read_to_string(folder.join("sidenote-notes-binding-1")).unwrap();
    queue::AFTER_BOUND_CAPTURE.set(Some(Box::new(move || {
        let state: serde_json::Value = store_io::read(&claimed).unwrap();
        assert_eq!(state["short"], false);
        assert_eq!(state["input_revision"], revision);
    })));
    let mut fake = Fake::new(vec![Ok(summary())]);
    drain(root, &settings, &mut fake);
    drop(queue::BEFORE_JOB_CLAIM.take());
    assert!(queue::AFTER_BOUND_CAPTURE.take().is_none());
    assert_eq!(fake.calls.len(), 1);
}

fn assert_refused(root: &Path, settings: &NotesSettings, generation: &Generation) {
    queue::start_worker_in(root, &root.join("meetings"), i64::MAX, || {
        panic!("blocked input launched a worker")
    })
    .unwrap();
    let mut fake = Fake::new(vec![]);
    drain(root, settings, &mut fake);
    assert!(fake.calls.is_empty());
    assert!(!queue::active(root, ID).unwrap());
    let detail = &super::super::status_records(root, [ID])[ID];
    assert_eq!(detail.state, JobState::InputBlocked);
    assert_eq!(detail.generation.as_ref(), Some(generation));
    assert_eq!(
        super::super::status_record(root, ID).unwrap().state,
        JobState::InputBlocked
    );
}

fn assert_launches(root: &Path) {
    let mut launches = 0;
    queue::start_worker_in(root, &root.join("meetings"), i64::MAX, || {
        launches += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(launches, 1, "the repaired job must become ready");
}

#[test]
fn damaged_capture_refuses_and_recovers_after_exact_repair() {
    for (name, damaged) in [
        (
            "transcript.ndjson",
            br#"{"start_ms":1,"text":"Different valid synthetic speech"}"#.as_slice(),
        ),
        ("sidenote-part-baselines.bin", b"invalid frames".as_slice()),
    ] {
        let (temp, folder, settings, generation) = blocked_capture_setup();
        let root = &temp.0;
        let receipt_path = root.join("local/notes-jobs").join(format!("{ID}.json"));
        let mut job = queue::read(root, ID).unwrap().unwrap();
        job.request = Some(Request::SortAgain);
        store_io::write(&receipt_path, &job).unwrap();
        let receipt = fs::read(&receipt_path).unwrap();
        let binding = folder.join("sidenote-notes-binding-1");
        let marker = fs::read(&binding).unwrap();
        let notes = folder.join("english-summary.json");
        let tasks = folder.join("tasks.json");
        let saved_summary = summary();
        let saved_tasks = sorted();
        fs::write(&notes, &saved_summary).unwrap();
        fs::write(&tasks, &saved_tasks).unwrap();
        let capture = folder.join(name);
        let original = fs::read(&capture).unwrap();
        fs::write(&capture, damaged).unwrap();
        let saved = meeting_parts::read(root, ID).unwrap().unwrap();
        let verified = super::super::external_baselines::Capture::read(&folder, &saved);
        if name == "transcript.ndjson" {
            assert_ne!(Some(verified.unwrap().revision()), job.input_revision);
        } else {
            assert!(verified.is_err_and(|error| {
                store_io::message(&error) == Some("Invalid meeting part baseline framing")
            }));
        }
        for _ in 0..2 {
            assert_refused(root, &settings, &generation);
            assert_eq!(fs::read(&receipt_path).unwrap(), receipt);
            assert_eq!(fs::read(&binding).unwrap(), marker);
            assert_eq!(fs::read(&notes).unwrap(), saved_summary.as_bytes());
            assert_eq!(fs::read(&tasks).unwrap(), saved_tasks.as_bytes());
        }
        fs::write(capture, original).unwrap();
        let detail = &super::super::status_records(root, [ID])[ID];
        assert_eq!(detail.state, JobState::Queued);
        assert_eq!(
            super::super::status_record(root, ID).unwrap().state,
            JobState::Queued
        );
        assert!(queue::active(root, ID).unwrap());
        assert_eq!(fs::read(&receipt_path).unwrap(), receipt);
        assert_launches(root);
        let mut fake = Fake::new(vec![Err(Failure::Auth { exit: Some(1) })]);
        drain(root, &settings, &mut fake);
        assert_eq!(fake.calls.len(), 1);
        let recovered = queue::read(root, ID).unwrap().unwrap();
        assert_eq!(recovered.generation, Some(generation));
        assert_eq!(recovered.input_revision, job.input_revision);
        assert_eq!(fs::read(binding).unwrap(), marker);
        assert_eq!(fs::read(notes).unwrap(), saved_summary.as_bytes());
        assert_eq!(fs::read(tasks).unwrap(), saved_tasks.as_bytes());
    }
}

#[test]
fn owned_running_capture_keeps_its_status_when_prepared_bytes_change() {
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
    struct PausedRun(SyncSender<()>, Receiver<()>);
    impl Run for PausedRun {
        fn installed(&self, _: Helper) -> bool {
            true
        }
        fn run(
            &mut self,
            _: Helper,
            _: &str,
            prompt: String,
            timeout: Duration,
        ) -> Result<String, Failure> {
            if timeout == helper::NOTES_TIMEOUT {
                assert!(prompt.contains(PRIVATE));
                self.0.send(()).unwrap();
                self.1.recv().unwrap();
                Ok(summary())
            } else {
                assert_eq!(timeout, helper::TASKS_TIMEOUT);
                Ok(sorted())
            }
        }
    }
    let (temp, folder, settings, generation) = blocked_capture_setup();
    let root = &temp.0;
    std::thread::scope(|scope| {
        // Dropping the sender on unwind also releases a worker waiting here.
        let (entered, waiting) = sync_channel(1);
        let (resume, released) = sync_channel(1);
        scope.spawn(move || {
            queue::drain(
                root,
                &root.join("meetings"),
                &mut PausedRun(entered, released),
                || Ok(settings.clone()),
            )
            .unwrap();
        });
        waiting.recv().unwrap();
        fs::write(
            folder.join("sidenote-part-baselines.bin"),
            b"changed during helper",
        )
        .unwrap();
        let visible = super::super::status_records(root, [ID])[ID].state.clone();
        let active = queue::active(root, ID).unwrap();
        resume.send(()).unwrap();
        assert_eq!(visible, JobState::Running);
        assert!(active);
    });
    assert!(folder.join("english-summary.json").is_file());
    let job = queue::read(root, ID).unwrap().unwrap();
    assert_eq!(job.generation, Some(generation));
    assert!(matches!(
        job.state,
        JobState::Done {
            tasks_failed: false,
            ..
        }
    ));
}

struct AfterReply<F>(Fake, F);
impl<F: FnMut()> Run for AfterReply<F> {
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
        let reply = self.0.run(helper, model, prompt, timeout);
        if self.0.replies.is_empty() {
            (self.1)();
        }
        reply
    }
}

fn guard_fixture(root: &Path) -> (PathBuf, Vec<u8>) {
    crate::core::recording_guard::keep_in(root, ID).unwrap();
    let guard = root.join(format!("local/recording-guard/{ID}.json"));
    let bytes = fs::read(&guard).unwrap();
    (guard, bytes)
}

#[test]
fn repaired_guard_keeps_published_summary_and_routed_input() {
    for reply in [
        Some(Ok(sorted())),
        Some(Err(Failure::Auth { exit: Some(1) })),
        None,
    ] {
        let (temp, folder, settings, generation) = blocked_capture_setup();
        let root = &temp.0;
        let (guard, original_guard) = guard_fixture(root);
        let config_path = root.join("config.json");
        let mut config: crate::core::Config = store_io::read(&config_path).unwrap();
        config.labs.after_stop_language_routing = true;
        store_io::write(&config_path, &config).unwrap();
        let notes_path = folder.join("english-summary.json");
        let exported = folder.join("english-transcript.md");
        let binding = folder.join("sidenote-notes-binding-1");
        let joined = br#"{"text":"Distinct synthetic routed reading","parts":[],"reasons":[]}"#;
        let pin = blake3::hash(joined).to_hex().to_string();
        let cache = root.join("local/joined-transcripts").join(ID);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join(format!("{pin}.json")), joined).unwrap();
        let receipt_path = root.join(format!("local/notes-jobs/{ID}.json"));
        let mut job = queue::read(root, ID).unwrap().unwrap();
        job.transcript_revision = Some(pin.clone());
        store_io::write(&receipt_path, &job).unwrap();
        let mut first = AfterReply(Fake::new(vec![Ok(summary())]), || {
            fs::write(&guard, b"{broken").unwrap()
        });
        drain(root, &settings, &mut first);
        let outputs = || [&notes_path, &exported, &binding].map(|path| fs::read(path).unwrap());
        let published = outputs();
        assert_eq!(published[1], b"Distinct synthetic routed reading");
        assert_eq!(
            published[2],
            job.input_revision.as_deref().unwrap().as_bytes()
        );
        let receipt = fs::read(&receipt_path).unwrap();
        for _ in 0..2 {
            assert_refused(root, &settings, &generation);
            assert_eq!(fs::read(&receipt_path).unwrap(), receipt);
            assert_eq!(outputs(), published);
            assert!(!folder.join("tasks.json").exists());
        }
        fs::write(guard, original_guard).unwrap();
        config.labs.after_stop_language_routing = false;
        config.engine_settings.steps.tasks = reply.is_some();
        store_io::write(&config_path, &config).unwrap();
        assert_launches(root);
        let expected = reply.as_ref().map(|_| helper::TASKS_TIMEOUT);
        let tasks_failed = reply.as_ref().is_some_and(Result::is_err);
        let mut run = Fake::new(reply.into_iter().collect());
        drain(root, &settings, &mut run);
        assert_eq!(run.calls.first().map(|call| call.1), expected);
        let recovered = queue::read(root, ID).unwrap().unwrap();
        assert_eq!(
            recovered.state,
            JobState::Done {
                fallback: false,
                tasks_failed
            }
        );
        assert_eq!(recovered.generation, Some(generation));
        assert_eq!(recovered.input_revision, job.input_revision);
        assert_eq!(recovered.transcript_revision, Some(pin));
        assert_eq!(outputs(), published);
    }
}

#[test]
fn sharing_interruption_resumes_only_sorting_for_notes_and_redo() {
    use std::os::windows::fs::OpenOptionsExt;
    for redo in [false, true] {
        let (temp, folder, settings, generation) = blocked_capture_setup();
        let root = &temp.0;
        let (guard, _) = guard_fixture(root);
        let summary_path = folder.join("english-summary.json");
        let tasks = folder.join("tasks.json");
        let prior_tasks = sorted();
        fs::write(&tasks, &prior_tasks).unwrap();
        let mut replies = vec![Ok(summary())];
        if redo {
            fs::write(&summary_path, summary()).unwrap();
            let mut job = queue::read(root, ID).unwrap().unwrap();
            job.request = Some(Request::RedoTasks);
            store_io::write(&root.join(format!("local/notes-jobs/{ID}.json")), &job).unwrap();
            agent_instructions::save(root, Agent::Tasks, "Custom synthetic instructions").unwrap();
            replies = vec![Ok("invalid".into()), Ok("invalid".into()), Ok(summary())];
        }
        let lock = std::cell::OnceCell::new();
        let mut first = AfterReply(Fake::new(replies), || {
            let mut options = fs::OpenOptions::new();
            lock.set(options.read(true).share_mode(0).open(&guard).unwrap())
                .unwrap();
        });
        drain(root, &settings, &mut first);
        assert_eq!(first.0.calls.len(), if redo { 3 } else { 1 });
        drop(first);
        drop(lock);
        assert!(queue::read(root, ID).unwrap().unwrap().sorting_pending);
        let published = fs::read(&summary_path).unwrap();
        let config_path = root.join("config.json");
        let mut config: crate::core::Config = store_io::read(&config_path).unwrap();
        config.engine_settings.steps.tasks = !redo;
        store_io::write(&config_path, &config).unwrap();
        assert_launches(root);
        let mut retry = Fake::new(vec![Err(Failure::Auth { exit: Some(1) })]);
        drain(root, &settings, &mut retry);
        assert_eq!(retry.calls.len(), 1);
        assert_eq!(retry.calls[0].1, helper::TASKS_TIMEOUT);
        let done = queue::read(root, ID).unwrap().unwrap();
        assert_eq!(done.generation, Some(generation));
        assert_eq!(
            done.state,
            JobState::Done {
                fallback: redo,
                tasks_failed: true
            }
        );
        assert_eq!(fs::read(summary_path).unwrap(), published);
        assert_eq!(fs::read(tasks).unwrap(), prior_tasks.as_bytes());
    }
}

#[test]
fn title_guard_repair_respects_routing_wait_and_reaches_the_helper() {
    struct BreakBeforeTitle<'a>(&'a Path);
    impl Run for BreakBeforeTitle<'_> {
        fn installed(&self, _: Helper) -> bool {
            true
        }
        fn glossary(&self) -> Vec<String> {
            fs::write(self.0, b"{broken").unwrap();
            Vec::new()
        }
        fn run(&mut self, _: Helper, _: &str, _: String, _: Duration) -> Result<String, Failure> {
            panic!("helper called with a broken guard")
        }
    }
    let (temp, folder, settings, generation) = blocked_capture_setup();
    let root = &temp.0;
    let (guard, original) = guard_fixture(root);
    let title = folder.join("quick-title.json");
    fs::remove_file(&title).unwrap();
    let export = folder.join("english-transcript.md");
    let saved = transcript::read(&folder).unwrap();
    fs::write(&export, &saved).unwrap();
    drain(root, &settings, &mut BreakBeforeTitle(&guard));
    assert_refused(root, &settings, &generation);
    assert!(!title.exists());
    assert_eq!(fs::read_to_string(&export).unwrap(), saved);
    fs::write(&guard, &original).unwrap();
    let meetings = root.join("meetings");
    let path = root.join("config.json");
    let mut config: crate::core::Config = store_io::read(&path).unwrap();
    config.labs.after_stop_language_routing = true;
    store_io::write(&path, &config).unwrap();
    let mut older = queue::read(root, ID).unwrap().unwrap();
    let joined = br#"{"text":"Synthetic routed speech","reasons":[],"parts":[]}"#;
    let pin = blake3::hash(joined).to_hex().to_string();
    older.transcript_revision = Some(pin.clone());
    let receipt_path = root.join(format!("local/notes-jobs/{ID}.json"));
    store_io::write(&receipt_path, &older).unwrap();
    let enqueue_later = |id| {
        let second = meetings.join(id);
        fs::create_dir(&second).unwrap();
        for name in ["manifest.json", "transcript.ndjson", "quick-title.json"] {
            fs::copy(meetings.join(ID).join(name), second.join(name)).unwrap();
        }
        queue::enqueue_in(root, &meetings, id, None, &settings).unwrap();
    };
    let later = "1793946600001-123";
    enqueue_later(later);
    let passes = std::cell::Cell::new(0);
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    queue::drain(root, &meetings, &mut fake, || {
        passes.set(passes.get() + 1);
        assert!(passes.get() <= 8, "routing backoff was bypassed");
        Ok(settings.clone())
    })
    .unwrap();
    assert_eq!(fake.calls.len(), 2);
    assert!(matches!(
        queue::read(root, later).unwrap().unwrap().state,
        JobState::Done { .. }
    ));
    let mut waiting = queue::read(root, ID).unwrap().unwrap();
    assert_eq!(waiting.state, JobState::Queued);
    assert_eq!(waiting.generation, Some(generation.clone()));
    assert_eq!(waiting.transcript_revision, older.transcript_revision);
    for detail in [
        super::super::status_record(root, ID).unwrap(),
        super::super::status_records(root, [ID]).remove(ID).unwrap(),
    ] {
        assert_eq!(detail.state, JobState::Queued);
        assert!(detail.waiting_for_transcript());
        assert_eq!(detail.generation.as_ref(), Some(&generation));
        assert_eq!(detail.transcript_revision, older.transcript_revision);
    }
    let due = waiting.next_try_at.unwrap();
    queue::start_worker_in(root, &meetings, due - 1, || panic!("routing wait bypassed")).unwrap();
    let mut launched = false;
    queue::start_worker_in(root, &meetings, due, || {
        launched = true;
        Ok(())
    })
    .unwrap();
    assert!(launched);
    let future = chrono::Utc::now().timestamp_millis() + 60_000;
    waiting.next_try_at = Some(future);
    store_io::write(&receipt_path, &waiting).unwrap();
    let mut off = config.clone();
    off.labs.after_stop_language_routing = false;
    store_io::write(&path, &off).unwrap();
    queue::AFTER_BOUND_CAPTURE.set(Some(Box::new(move || {
        store_io::write(&path, &config).unwrap();
    })));
    drain(root, &settings, &mut fake);
    assert_eq!(
        queue::read(root, ID).unwrap().unwrap().next_try_at,
        Some(future)
    );

    waiting.next_try_at = Some(0);
    store_io::write(&receipt_path, &waiting).unwrap();
    let receipt = fs::read(&receipt_path).unwrap();
    fs::write(&guard, b"{broken").unwrap();
    assert_refused(root, &settings, &generation);
    let latest = "1793946600002-123";
    enqueue_later(latest);
    let mut healthy = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    assert_launches(root);
    drain(root, &settings, &mut healthy);
    assert_eq!(healthy.calls.len(), 2);
    assert!(matches!(
        queue::read(root, latest).unwrap().unwrap().state,
        JobState::Done { .. }
    ));
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt);
    assert_eq!(fs::read_to_string(&export).unwrap(), saved);
    fs::write(&guard, original).unwrap();
    let cache = root.join("local/joined-transcripts").join(ID);
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join(format!("{pin}.json")), joined).unwrap();
    assert_launches(root);
    let mut run = Fake::new(vec![
        Ok("Synthetic title".into()),
        Err(Failure::Auth { exit: Some(1) }),
    ]);
    drain(root, &settings, &mut run);
    assert_eq!(run.calls[0].1, helper::TITLE_TIMEOUT);
    assert!(title.is_file());
}

struct BoundRetry {
    temp: Temp,
    folder: PathBuf,
    settings: NotesSettings,
    pin: String,
}

impl BoundRetry {
    fn completed(language: Language) -> Self {
        let (temp, first, settings) = routing_setup();
        let root = &temp.0;
        let preferred = first.join("hex-original/transcript.ndjson");
        store_io::atomic_write(
            &preferred,
            br#"{"start_ms":1000,"end_ms":2000,"source":"microphone","text":"Synthetic routed speech"}"#,
        )
        .unwrap();
        if language == Language::Routed {
            selected(root, &first);
        }
        Meeting::begin(root, ID, 1793946600000).unwrap();
        let mut ended = meeting_parts::end_in_hex(root, ID, ID).unwrap().unwrap();
        let folder = ended.prepare_notes(root, first.parent().unwrap()).unwrap();
        let path = folder.join("manifest.json");
        let mut manifest: serde_json::Value = store_io::read(&path).unwrap();
        let requested = if language == Language::Routed {
            chrono::Utc::now().timestamp_millis()
        } else {
            1
        };
        manifest["notes_requested_at_ms"] = requested.into();
        store_io::write(&path, &manifest).unwrap();
        queue::bind_fixture(root, &folder, &ended, &settings).unwrap();
        fs::write(preferred, b"Modified physical override").unwrap();
        fs::write(folder.join("quick-title.json"), r#"{"title":"Synthetic"}"#).unwrap();
        let mut run = Fake::new(vec![Ok(summary()), Ok(sorted())]);
        drain(root, &settings, &mut run);
        let expected = if language == Language::Routed {
            "selected revision"
        } else {
            "Synthetic routed speech"
        };
        assert!(run.calls[0].0.contains(expected));
        assert!(queue::input_finished(root, &folder, ID).unwrap());
        let job = queue::read(root, ID).unwrap().unwrap();
        assert!(matches!(job.state, JobState::Done { .. }));
        fs::write(folder.join("audio-evidence.json"), b"{broken").unwrap();
        Self {
            temp,
            folder,
            settings,
            pin: job.transcript_revision.unwrap(),
        }
    }

    fn root(&self) -> &Path {
        &self.temp.0
    }

    fn set_routing(&self, enabled: bool) {
        let path = self.root().join("config.json");
        let mut config: crate::core::Config = store_io::read(&path).unwrap();
        config.labs.after_stop_language_routing = enabled;
        store_io::write(&path, &config).unwrap();
    }

    fn remove_pin(&self) {
        fs::remove_file(
            self.root()
                .join("local/joined-transcripts")
                .join(ID)
                .join(format!("{}.json", self.pin)),
        )
        .unwrap();
    }

    fn requeue(&self, request: Request) {
        let mut job = queue::read(self.root(), ID).unwrap().unwrap();
        job.request = Some(request);
        job.state = JobState::Queued;
        job.replace_summary = true;
        let path = self.root().join(format!("local/notes-jobs/{ID}.json"));
        store_io::write(&path, &job).unwrap();
    }

    fn outputs(&self) -> (Vec<u8>, Option<Vec<u8>>, Option<String>) {
        let summary = match fs::read(self.folder.join("english-summary.json")) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{error}"),
        };
        (
            fs::read(self.folder.join("english-transcript.md")).unwrap(),
            summary,
            queue::read(self.root(), ID)
                .unwrap()
                .unwrap()
                .transcript_revision,
        )
    }

    fn failed_retry(&self, request: Request) {
        let before = self.outputs();
        self.requeue(request);
        let mut run = AfterReply(
            Fake::new(vec![Err(Failure::Auth { exit: Some(1) })]),
            || assert_eq!(self.outputs(), before),
        );
        drain(self.root(), &self.settings, &mut run);
        assert_eq!(run.0.calls.len(), 1);
        assert!(run.0.calls[0].0.contains("Synthetic routed speech"));
        assert_eq!(self.outputs(), before);
        assert_eq!(
            super::super::status_record(self.root(), ID).unwrap().state,
            JobState::HelperAuth { exit: Some(1) }
        );
    }

    fn refused_retry(&self, request: Request) {
        let before = self.outputs();
        self.requeue(request);
        let mut run = Fake::new(vec![]);
        drain(self.root(), &self.settings, &mut run);
        assert!(run.calls.is_empty());
        assert_eq!(self.outputs(), before);
        assert_eq!(
            super::super::status_record(self.root(), ID).unwrap().state,
            JobState::InputBlocked
        );
    }
}

#[test]
fn bound_try_again_keeps_saved_export_when_joined_pin_is_missing() {
    let retry = BoundRetry::completed(Language::EnglishOnly);
    retry.remove_pin();
    retry.failed_retry(Request::TryAgain);
}

#[test]
fn bound_try_again_keeps_saved_input_with_routing_off() {
    let retry = BoundRetry::completed(Language::EnglishOnly);
    retry.set_routing(false);
    retry.failed_retry(Request::TryAgain);
}

#[test]
fn bound_redo_tasks_keeps_pin_with_routing_off_or_joined_reading_missing() {
    let retry = BoundRetry::completed(Language::EnglishOnly);
    retry.set_routing(false);
    retry.failed_retry(Request::RedoTasks);
    retry.set_routing(true);
    retry.remove_pin();
    retry.failed_retry(Request::RedoTasks);
}

#[test]
fn bound_try_again_prefers_accepted_pin_to_changed_or_invalid_export() {
    let retry = BoundRetry::completed(Language::EnglishOnly);
    for bytes in [b"Unrelated saved text".as_slice(), b"\xff"] {
        fs::write(retry.folder.join("english-transcript.md"), bytes).unwrap();
        retry.failed_retry(Request::TryAgain);
    }
}

#[test]
fn bound_try_again_with_missing_summary_preserves_export_and_pin() {
    let retry = BoundRetry::completed(Language::EnglishOnly);
    retry.set_routing(false);
    fs::remove_file(retry.folder.join("english-summary.json")).unwrap();
    retry.refused_retry(Request::TryAgain);
}

#[test]
fn bound_redo_tasks_with_empty_export_uses_pin_or_refuses() {
    let retry = BoundRetry::completed(Language::EnglishOnly);
    fs::write(retry.folder.join("english-transcript.md"), []).unwrap();
    retry.failed_retry(Request::RedoTasks);
    retry.remove_pin();
    retry.refused_retry(Request::RedoTasks);
}

#[test]
fn successful_bound_try_again_keeps_saved_language_provenance() {
    for language in [Language::EnglishOnly, Language::Routed] {
        let retry = BoundRetry::completed(language);
        let before = retry.outputs();
        let path = retry.folder.join("english-summary.json");
        let read_summary = || store_io::read::<serde_json::Value>(&path).unwrap();
        let original = read_summary();
        assert_eq!(
            original["made_by"]["language_passes"],
            serde_json::json!(language)
        );
        assert_eq!(original["made_by"]["transcript_revision"], retry.pin);
        retry.remove_pin();
        retry.requeue(Request::TryAgain);
        let mut reply: serde_json::Value = serde_json::from_str(&summary()).unwrap();
        reply["title"] = "Retried synthetic notes".into();
        let mut run = Fake::new(vec![Ok(reply.to_string()), Ok(sorted())]);
        drain(retry.root(), &retry.settings, &mut run);
        assert_eq!(run.calls.len(), 2);
        let expected = if language == Language::Routed {
            "selected revision"
        } else {
            "Synthetic routed speech"
        };
        assert!(run.calls[0].0.contains(expected));
        let refreshed = read_summary();
        assert_eq!(refreshed["title"], "Retried synthetic notes");
        for key in ["language_passes", "transcript_revision"] {
            assert_eq!(refreshed["made_by"][key], original["made_by"][key]);
        }
        let meeting = crate::core::Meeting::load(&retry.folder).unwrap();
        assert!(meeting.has_summary());
        assert_eq!(meeting.summary_language, Some(language));
        assert_eq!(
            meeting.summary_language == Some(Language::EnglishOnly),
            language == Language::EnglishOnly
        );
        let after = retry.outputs();
        assert_eq!(after.0, before.0);
        assert_eq!(after.2, before.2);
    }
}

#[test]
fn chosen_revision_reaches_helper_and_busy_retry_and_notes_rerun_do_no_asr() {
    let (root, folder, s) = routing_setup();
    let (first, data) = selected(&root.0, &folder);
    fs::write(folder.join("english-transcript.md"), "stale English file").unwrap();
    enqueue(&root.0, &s, None);
    let mut busy = Fake::new(vec![Err(Failure::Busy)]);
    drain(&root.0, &s, &mut busy);
    assert_eq!(
        queue::read(&root.0, ID)
            .unwrap()
            .unwrap()
            .transcript_revision,
        Some(first.clone())
    );
    let later = crate::core::meeting_router::jobs::handoff::tests::complete(
        &root.0,
        ID,
        &data.transcript.baseline,
        "hi",
    )
    .unwrap();
    assert_ne!(first, later);
    assert!(
        transcript::chosen(&root.0, ID, &folder, Some(&later), 0, 0)
            .unwrap()
            .unwrap()
            .render()
            .contains("(Hindi): हिंदी")
    );
    let work = root.0.join("local/router-work");
    let parked = root.0.join("parked-batches");
    assert!(
        work.canonicalize()
            .unwrap()
            .starts_with(root.0.canonicalize().unwrap())
    );
    assert_eq!(
        parked.parent().unwrap().canonicalize().unwrap(),
        root.0.canonicalize().unwrap()
    );
    fs::rename(work, parked).unwrap();
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut fake);
    assert!(
        fake.calls[0]
            .0
            .contains("(Telugu): తెలుగు selected revision")
    );
    assert!(!fake.calls[0].0.contains("later revision"));
    assert!(!fake.calls[0].0.contains("stale English file"));
    fs::remove_file(folder.join("english-summary.json")).unwrap();
    // A summary replay needs only the chosen cache, without any original or audio.
    fs::remove_file(folder.join("transcript.ndjson")).unwrap();
    enqueue(&root.0, &s, Some(Request::TryAgain));
    let mut rerun = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut rerun);
    assert!(rerun.calls[0].0.contains("తెలుగు selected revision"));
    assert!(!rerun.calls[0].0.contains("later revision"));
    // A notes-only replay still works after every original transcript has gone away.
    enqueue(&root.0, &s, Some(Request::RedoTasks));
    let mut redo = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut redo);
    assert!(redo.calls[0].0.contains("తెలుగు selected revision"));
    assert!(!root.0.join("local/router-work").exists());
    assert!(
        transcript::chosen(&root.0, ID, &folder, Some(&first), 0, 0)
            .unwrap()
            .unwrap()
            .render()
            .contains("తెలుగు")
    );
    assert!(!folder.join("system.wav").exists());
    assert!(!folder.join("microphone.wav").exists());
}
#[test]
fn slow_or_failed_routing_resolves_baseline_and_late_retry_preserves_edits() {
    for failed in [false, true] {
        let (root, folder, s) = routing_setup();
        let path = root.0.join("config.json");
        let mut c: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        c["engine_settings"]["stages"]["routing_deadline_seconds"] = 1.into();
        fs::write(path, c.to_string()).unwrap();
        let queue = root.0.join("local/router-queue");
        fs::create_dir_all(&queue).unwrap();
        fs::write(
            queue.join(format!("{ID}.json")),
            r#"{"id":"1793946600000-123","generation":7}"#,
        )
        .unwrap();
        revision::begin(&dir(&root.0), 7).unwrap();
        assert_eq!(
            transcript::chosen(&root.0, ID, &folder, None, 1000, 1999)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        if failed {
            let work = root.0.join("local/router-work").join(ID);
            fs::create_dir_all(&work).unwrap();
            fs::write(
                work.join("attempt.json"),
                r#"{"generation":7,"child":{"success":false,"timed_out":false}}"#,
            )
            .unwrap();
        }
        let selection = transcript::chosen(
            &root.0,
            ID,
            &folder,
            None,
            1000,
            if failed { 1999 } else { 2000 },
        )
        .unwrap()
        .unwrap();
        assert!(selection.render().contains(PRIVATE));
        assert_eq!(selection.source(), transcript::Source::HexBaseline);
        assert!(selection.render().contains("(English)"));
        let (_, mut data) = revision::load(&dir(&root.0), Some(&selection.revision))
            .unwrap()
            .unwrap();
        fs::write(folder.join("english-summary.json"), summary()).unwrap();
        let edited = fs::read(folder.join("english-summary.json")).unwrap();
        data.transcript.segments[0].status = "checked".into();
        revision::commit(&dir(&root.0), &data).unwrap();
        enqueue(&root.0, &s, None);
        let mut fake = Fake::new(vec![]);
        drain(&root.0, &s, &mut fake);
        assert!(fake.calls.is_empty());
        assert_eq!(
            fs::read(folder.join("english-summary.json")).unwrap(),
            edited
        );
    }
}
#[test]
fn flag_off_retains_compatibility_even_when_a_routed_revision_exists() {
    let (root, folder, s) = routing_setup();
    let (chosen, _) = selected(&root.0, &folder);
    enqueue(&root.0, &s, None);
    let mut initial = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut initial);
    let path = root.0.join("config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["labs"]["after_stop_language_routing"] = false.into();
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::remove_file(folder.join("english-summary.json")).unwrap();
    enqueue(&root.0, &s, Some(Request::TryAgain));
    assert!(
        queue::read(&root.0, ID)
            .unwrap()
            .unwrap()
            .transcript_revision
            .is_none()
    );
    let mut compat = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut compat);
    assert!(compat.calls[0].0.contains(PRIVATE));
    assert!(
        transcript::chosen(&root.0, ID, &folder, None, 0, 10_000)
            .unwrap()
            .is_none()
    );
    assert!(
        transcript::chosen(&root.0, ID, &folder, Some(&chosen), 0, 0)
            .unwrap()
            .is_none()
    );
}
#[test]
fn routing_dependency_does_not_starve_another_meetings_notes() {
    let (root, folder, s) = routing_setup();
    let other = "1793946600001-123";
    let second = root.0.join("meetings").join(other);
    fs::create_dir_all(&second).unwrap();
    for name in ["manifest.json", "transcript.ndjson", "quick-title.json"] {
        fs::copy(folder.join(name), second.join(name)).unwrap();
    }
    let path = folder.join("manifest.json");
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    m["ended_at_ms"] = (chrono::Utc::now().timestamp_millis() + 60_000).into();
    fs::write(path, m.to_string()).unwrap();
    let pending = root.0.join("local/router-queue");
    fs::create_dir_all(&pending).unwrap();
    fs::write(
        pending.join(format!("{ID}.json")),
        r#"{"id":"1793946600000-123","generation":7}"#,
    )
    .unwrap();
    revision::begin(&dir(&root.0), 7).unwrap();
    enqueue(&root.0, &s, None);
    queue::enqueue_in(&root.0, &root.0.join("meetings"), other, None, &s).unwrap();
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut fake);
    assert!(matches!(
        queue::read(&root.0, other).unwrap().unwrap().state,
        JobState::Done { .. }
    ));
    let waiting = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(waiting.state, JobState::Queued));
    assert!(waiting.transcript_revision.is_none());
    assert_eq!(fake.calls.len(), 2);
}

#[test]
fn joined_parts_keep_their_language_readings_and_pin_the_combined_text() {
    let (root, first, _) = routing_setup();
    let path = first.join("transcript.ndjson");
    let mut raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    raw["source"] = "system".into();
    raw["speaker"] = "s1".into();
    fs::write(&path, raw.to_string()).unwrap();
    let (_, data) = selected(&root.0, &first);
    let hex = root.0.join("meetings");
    let second_id = "1793947600000-456";
    let second = hex.join(second_id);
    fs::create_dir_all(&second).unwrap();
    for name in ["manifest.json", "transcript.ndjson"] {
        fs::copy(first.join(name), second.join(name)).unwrap();
    }
    let set_name = |folder: &Path, name| {
        let path = folder.join("manifest.json");
        let mut raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        raw["speakers"] = serde_json::json!([{"id":"s1","name":name,"from":"call_app"}]);
        fs::write(path, raw.to_string()).unwrap();
    };
    set_name(&first, "Mira Fennick");
    set_name(&second, "Rowan Clarke");
    let first_selection = transcript::chosen_part(&root.0, ID, &first, None, 0, 10_000)
        .unwrap()
        .unwrap();
    assert!(
        first_selection
            .resolve_for_prompt(&hex, &first, first_selection.render())
            .contains(" Mira_Fennick (")
    );
    let _selection = transcript::chosen_part(&root.0, second_id, &second, None, 0, 10000)
        .unwrap()
        .unwrap();
    crate::core::meeting_router::jobs::handoff::tests::complete(
        &root.0,
        second_id,
        &data.transcript.baseline,
        "hi",
    )
    .unwrap();
    let mut meeting =
        crate::core::meeting_parts::Meeting::begin(&root.0, ID, 1793946600000).unwrap();
    meeting.resume(&root.0, second_id, 1793947600000).unwrap();
    let folder = meeting.prepare_notes(&root.0, &hex).unwrap();
    let now = chrono::Utc::now().timestamp_millis() + 1000;
    let (pin, text, ..) = super::super::joined::chosen(&root.0, &hex, ID, &folder, None, 0, now)
        .unwrap()
        .unwrap();
    assert!(text.contains("(Telugu)"));
    assert!(text.contains("(Hindi)"));
    assert!(text.find("(Telugu)").unwrap() < text.find("(Hindi)").unwrap());
    assert!(text.contains("[00:05:01.000]"));
    assert_eq!(text.matches(" s1 (").count(), 2);
    assert_eq!(
        fs::read_to_string(folder.join("english-transcript.md")).unwrap(),
        text
    );
    fs::remove_file(first.join("transcript.ndjson")).unwrap();
    fs::remove_file(second.join("transcript.ndjson")).unwrap();
    let again = super::super::joined::chosen(&root.0, &hex, ID, &folder, Some(&pin), 0, now)
        .unwrap()
        .unwrap();
    assert_eq!(again.1, text);
    let selected = transcript::chosen(&root.0, ID, &folder, Some(&pin), 0, now)
        .unwrap()
        .unwrap();
    assert_eq!(selected.revision, pin);
    assert_eq!(selected.render(), text);
    let prompt = selected.resolve_for_prompt(&hex, &folder, selected.render());
    assert!(prompt.contains(" Mira_Fennick (Telugu):"));
    assert!(prompt.contains(" Rowan_Clarke (Hindi):"));
    set_name(&second, "Rowan Bell");
    let prompt = selected.resolve_for_prompt(&hex, &folder, selected.render());
    assert!(prompt.contains(" Rowan_Bell (Hindi):"));
    assert_eq!(
        fs::read_to_string(folder.join("english-transcript.md")).unwrap(),
        text
    );
    assert!(selected.transcript.is_none());
    let disposition =
        super::super::translation::prepare(&root.0, Some(&selected), None, now).unwrap();
    assert_eq!(disposition.reason, "language_passes_not_available");
    assert!(disposition.segment_keys.is_empty());
}
