use super::routing::{dir, selected};
use super::*;
use crate::core::meeting_router::{jobs, revision};
fn disable(root: &Path) {
    let p = root.join("config.json");
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
    v["labs"]["after_stop_language_routing"] = false.into();
    fs::write(p, v.to_string()).unwrap();
}
#[test]
fn persisted_busy_pin_and_corrupt_pin_are_ignored_after_disable_without_enqueue() {
    for corrupt in [false, true] {
        let (root, folder, s) = routing_setup();
        let (id, _) = selected(&root.0, &folder);
        enqueue(&root.0, &s, None);
        let mut busy = Fake::new(vec![Err(Failure::Busy)]);
        drain(&root.0, &s, &mut busy);
        let mut job = queue::read(&root.0, ID).unwrap().unwrap();
        assert_eq!(job.transcript_revision.as_deref(), Some(id.as_str()));
        if corrupt {
            fs::write(
                dir(&root.0).join("revisions").join(format!("{id}.json")),
                b"bad pinned bytes",
            )
            .unwrap();
        }
        job.message = "waiting for transcript revision".into();
        job.next_try_at = Some(i64::MAX);
        store_io::write(
            &root.0.join("local/notes-jobs").join(format!("{ID}.json")),
            &job,
        )
        .unwrap();
        disable(&root.0);
        let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
        drain(&root.0, &s, &mut fake);
        assert!(fake.calls[0].0.contains(PRIVATE));
        assert!(!fake.calls[0].0.contains("తెలుగు selected revision"));
        assert!(
            queue::read(&root.0, ID)
                .unwrap()
                .unwrap()
                .transcript_revision
                .is_none()
        );
    }
}
#[test]
fn corrupt_latest_waits_then_uses_hex_and_preserves_bad_bytes_and_edited_notes() {
    for malformed in [true, false] {
        let (root, folder, s) = routing_setup();
        let (old, data) = selected(&root.0, &folder);
        let release = root
            .0
            .join("local/router-work")
            .join(ID)
            .join("released.json");
        let released: serde_json::Value =
            serde_json::from_slice(&fs::read(release).unwrap()).unwrap();
        let base_ms = released["completed_ms"].as_i64().unwrap();
        let clock = queue::ClockGuard::set(base_ms);
        let manifest = folder.join("manifest.json");
        let mut m: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        m["ended_at_ms"] = base_ms.into();
        fs::write(&manifest, m.to_string()).unwrap();
        let latest = dir(&root.0).join("transcript.segments.v1.json");
        let bad = if malformed {
            b"{broken".to_vec()
        } else {
            let mut v: serde_json::Value =
                serde_json::from_slice(&fs::read(&latest).unwrap()).unwrap();
            v["segments"][0]["text_original"] = "tampered".into();
            serde_json::to_vec(&v).unwrap()
        };
        fs::write(&latest, &bad).unwrap();
        enqueue(&root.0, &s, None);
        let mut pending = Fake::new(vec![]);
        drain(&root.0, &s, &mut pending);
        assert!(matches!(state(&root.0), JobState::Queued));
        clock.advance(400_000);
        let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
        drain(&root.0, &s, &mut fake);
        assert!(fake.calls[0].0.contains(PRIVATE));
        assert_eq!(fs::read(&latest).unwrap(), bad);
        let chosen = queue::read(&root.0, ID)
            .unwrap()
            .unwrap()
            .transcript_revision
            .unwrap();
        assert_ne!(chosen, old);
        assert!(
            revision::load(&dir(&root.0), Some(&chosen))
                .unwrap()
                .unwrap()
                .1
                .transcript
                .degraded()
        );
        let edited = summary().replace("Plan the delivery", "Owner edited these notes");
        fs::write(folder.join("english-summary.json"), &edited).unwrap();
        jobs::handoff::tests::complete(&root.0, ID, &data.transcript.baseline, "hi").unwrap();
        enqueue(&root.0, &s, None);
        let mut again = Fake::new(vec![]);
        drain(&root.0, &s, &mut again);
        assert_eq!(
            fs::read_to_string(folder.join("english-summary.json")).unwrap(),
            edited
        );
    }
}
#[test]
fn edit_and_new_batch_revision_during_helper_never_replace_the_owners_notes() {
    struct Edit<'a> {
        root: &'a Path,
        folder: &'a Path,
        baseline: &'a [crate::core::meeting_router::Chunk],
        calls: usize,
    }
    impl Run for Edit<'_> {
        fn installed(&self, _: Helper) -> bool {
            true
        }
        fn run(
            &mut self,
            _: Helper,
            _: &str,
            prompt: String,
            _: Duration,
        ) -> Result<String, Failure> {
            assert!(prompt.contains("తెలుగు selected revision"));
            self.calls += 1;
            jobs::handoff::tests::complete(self.root, ID, self.baseline, "hi").unwrap();
            fs::write(
                self.folder.join("english-summary.json"),
                summary().replace("Plan the delivery", "Owner edit during generation"),
            )
            .unwrap();
            Ok(summary())
        }
    }
    let (root, folder, s) = routing_setup();
    let (_, data) = selected(&root.0, &folder);
    enqueue(&root.0, &s, None);
    let mut helper = Edit {
        root: &root.0,
        folder: &folder,
        baseline: &data.transcript.baseline,
        calls: 0,
    };
    queue::drain(&root.0, &root.0.join("meetings"), &mut helper, || {
        Ok(s.clone())
    })
    .unwrap();
    assert_eq!(helper.calls, 1);
    assert_eq!(
        fs::read_to_string(folder.join("english-summary.json")).unwrap(),
        summary().replace("Plan the delivery", "Owner edit during generation")
    );
}
#[test]
fn missing_prepared_input_does_not_starve_healthy_notes() {
    // Setup copies `multipart_pause_resume_end_runs_once_over_ordered_parts`
    // (Meeting::begin + prepare_notes for the prepared meeting) and the
    // starvation shape of `routing_dependency_does_not_starve_another_meetings_notes`.
    use crate::core::meeting_parts::{self, Meeting};
    let root = Temp::new();
    let hex = root.0.join("meetings");
    meeting(&root.0, PRIVATE);
    let mut session = Meeting::begin(&root.0, ID, 1793946600000).unwrap();
    let prepared = session.prepare_notes(&root.0, &hex).unwrap();
    assert!(prepared.is_dir());
    let settings = settings_fixture();
    // Seed config so B's drain cannot enable routing for the restored input.
    let mut config = crate::core::Config::default();
    config.notes = Some(settings.clone());
    config.labs.after_stop_language_routing = false;
    store_io::write(&root.0.join("config.json"), &config).unwrap();
    let inputs = meeting_parts::inputs(&root.0);
    // A prepared multipart meeting runs on explicit request, as in
    // `multipart_pause_resume_end_runs_once_over_ordered_parts`; an
    // automatic (None) request stays ineligible by design.
    queue::enqueue_in(&root.0, &inputs, ID, Some(Request::TryAgain), &settings).unwrap();
    // Remove only A's prepared child folder; the durable job and record stay.
    let backup = root.0.join("backup-prepared-input");
    fs::rename(inputs.join(ID), &backup).unwrap();
    // Healthy B (no prepared record) sorts after A so A would block it first.
    let other = "1793946900000-2";
    let second = hex.join(other);
    fs::create_dir_all(&second).unwrap();
    for name in ["manifest.json", "transcript.ndjson", "quick-title.json"] {
        fs::copy(hex.join(ID).join(name), second.join(name)).unwrap();
    }
    let part_backup = root.0.join("backup-part-input");
    fs::rename(hex.join(ID), &part_backup).unwrap();
    queue::enqueue_in(&root.0, &hex, other, None, &settings).unwrap();
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    queue::drain(&root.0, &hex, &mut fake, || Ok(settings.clone())).unwrap();
    let other_state = queue::read(&root.0, other).unwrap().unwrap().state;
    assert!(
        matches!(other_state, JobState::Done { .. }),
        "healthy B must finish while A is deferred, got {other_state:?}"
    );
    let deferred_state = queue::read(&root.0, ID).unwrap().unwrap().state;
    assert!(
        matches!(deferred_state, JobState::Queued),
        "deferred A must stay queued, got {deferred_state:?}"
    );
    assert_eq!(fake.calls.len(), 2);
    // Restore A's input; the deferred job becomes eligible again and completes.
    fs::rename(&part_backup, hex.join(ID)).unwrap();
    fs::rename(&backup, inputs.join(ID)).unwrap();
    let mut waiting = queue::read(&root.0, ID).unwrap().unwrap();
    waiting.next_try_at = Some(0);
    store_io::write(&queue::job_path(&root.0, ID), &waiting).unwrap();
    let mut fake = Fake::new(vec![
        Ok(r#"{"title":"Delivery planning"}"#.into()),
        Ok(summary()),
        Ok(sorted()),
    ]);
    queue::drain(&root.0, &hex, &mut fake, || Ok(settings.clone())).unwrap();
    let restored_state = queue::read(&root.0, ID).unwrap().unwrap().state;
    assert!(
        matches!(restored_state, JobState::Done { .. }),
        "restored A must complete, got {restored_state:?}"
    );
}
#[test]
fn shared_summary_store_failure_still_aborts_drain() {
    // Setup copies `multipart_pause_resume_end_runs_once_over_ordered_parts`
    // for the prepared meeting. Obstructing the shared prepared-input root
    // (not just the child) must stay an error, proving the missing-child
    // deferral above does not swallow shared failures.
    use crate::core::meeting_parts::{self, Meeting};
    let root = Temp::new();
    let hex = root.0.join("meetings");
    meeting(&root.0, PRIVATE);
    let mut session = Meeting::begin(&root.0, ID, 1793946600000).unwrap();
    session.prepare_notes(&root.0, &hex).unwrap();
    let settings = settings_fixture();
    let inputs = meeting_parts::inputs(&root.0);
    queue::enqueue_in(&root.0, &inputs, ID, None, &settings).unwrap();
    fs::remove_dir_all(&inputs).unwrap();
    let mut fake = Fake::new(vec![]);
    let result = queue::drain(&root.0, &hex, &mut fake, || Ok(settings.clone()));
    assert!(
        result.is_err(),
        "shared root failure must abort the drain, got {result:?}"
    );
    assert!(fake.calls.is_empty());
}

fn assert_redo_input(root: &Path, settings: &NotesSettings, transcript: &str) {
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(root, settings, &mut fake);
    assert!(matches!(state(root), JobState::Done { .. }));
    assert_eq!(fake.calls.len(), 2);
    let material = format!("Transcript:\n{transcript}\nExisting notes:");
    assert!(fake.calls[0].0.contains(&material));
}

const NEXT_MEETING: &str = "1793946900000-2";

fn break_capture(folder: &Path) -> (PathBuf, String) {
    let capture = folder.join("transcript.ndjson");
    let broken = fs::read_to_string(&capture).unwrap() + "\n{\"text\":";
    fs::write(&capture, &broken).unwrap();
    (capture, broken)
}

#[test]
fn unknown_redo_defers_broken_tail_without_saved_input() {
    assert_redo_deferral(false, "");
}

#[test]
fn unknown_redo_defers_bom_only_and_preserves_bom_before_text() {
    assert_redo_deferral(false, "\u{feff}");
}

#[test]
fn routing_disabled_after_selection_uses_saved_redo_or_defers() {
    assert_redo_deferral(true, "");
}

fn assert_redo_deferral(disable_after_pin: bool, prefix: &str) {
    let (root, folder, settings, _) = pinned_redo();
    let config = root.0.join("config.json");
    let enabled = fs::read(&config).unwrap();
    let disable_routing = || {
        if disable_after_pin {
            queue::BEFORE_PIN_CHECK.set(Some(disable));
        } else {
            disable(&root.0);
        }
    };
    let notes = folder.join("english-summary.json");
    let tasks = folder.join("tasks.json");
    fs::write(&tasks, sorted()).unwrap();
    crate::core::TaskStore::new(root.0.clone())
        .update_override(ID, 0, "Send the report", |entry| {
            entry.status = Some(crate::core::TaskStatus::Review);
        })
        .unwrap();
    let device = crate::core::DeviceSettings::load_in(&root.0).unwrap().id;
    let store = blake3::hash(b"task-overrides.json").to_hex();
    let journals = root.0.join(format!("state/{device}/{store}"));
    let mut entries = fs::read_dir(&journals).unwrap();
    let overrides = entries.next().unwrap().unwrap().path();
    assert!(entries.next().is_none());
    let outputs = [&notes, &tasks, &overrides].map(|path| fs::read(path).unwrap());

    let hex = root.0.join("meetings");
    let second = meeting(&root.0.join("other"), PRIVATE);
    fs::rename(second, hex.join(NEXT_MEETING)).unwrap();
    let (capture, broken) = break_capture(&folder);

    let saved_path = folder.join("english-transcript.md");
    assert!(!saved_path.exists());
    queue::enqueue_in(&root.0, &hex, NEXT_MEETING, None, &settings).unwrap();
    let mut healthy = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    disable_routing();
    drain(&root.0, &settings, &mut healthy);
    assert!(matches!(
        queue::read(&root.0, NEXT_MEETING).unwrap().unwrap().state,
        JobState::Done { .. }
    ));
    assert_eq!(healthy.calls.len(), 2);
    let mut unexpected = Fake::new(vec![]);
    fs::create_dir(&saved_path).unwrap();
    drain(&root.0, &settings, &mut unexpected);
    fs::remove_dir(&saved_path).unwrap();
    for blank in [" \r\n", "\u{feff}\n"] {
        fs::write(&saved_path, blank).unwrap();
        drain(&root.0, &settings, &mut unexpected);
        assert!(unexpected.calls.is_empty());
        assert_eq!(state(&root.0), JobState::Queued);
    }
    assert_eq!(
        [&notes, &tasks, &overrides].map(|path| fs::read(path).unwrap()),
        outputs
    );
    assert_eq!(fs::read_dir(journals).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(&capture).unwrap(), broken);

    let saved = format!("{prefix}[00:00:01.000] You (English): Use the saved proof.\r\n");
    fs::write(&saved_path, &saved).unwrap();
    fs::write(config, enabled).unwrap();
    disable_routing();
    assert_redo_input(&root.0, &settings, &saved);
    assert_eq!(fs::read_to_string(&saved_path).unwrap(), saved);
    assert_eq!(fs::read_to_string(&capture).unwrap(), broken);
}

fn pinned_redo() -> (Temp, PathBuf, NotesSettings, String) {
    let (root, folder, settings) = routing_setup();
    let (pin, _) = selected(&root.0, &folder);
    enqueue(&root.0, &settings, None);
    let mut initial = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &settings, &mut initial);
    assert!(matches!(state(&root.0), JobState::Done { .. }));
    enqueue(&root.0, &settings, Some(Request::RedoTasks));
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(job.transcript_revision.as_deref(), Some(pin.as_str()));
    (root, folder, settings, pin)
}

#[test]
fn unknown_redo_accepts_only_saved_text_or_valid_pin() {
    let (root, folder, settings, pin) = pinned_redo();
    let expected = transcript::pinned(&root.0, ID, &pin).unwrap().render();
    let mut metadata = queue::manifest(&folder).unwrap();
    metadata["ended_at_ms"] = (chrono::Utc::now().timestamp_millis() - 3_600_000).into();
    fs::write(folder.join("manifest.json"), metadata.to_string()).unwrap();
    let (capture, broken) = break_capture(&folder);
    let path = dir(&root.0).join("revisions").join(format!("{pin}.json"));
    let valid = fs::read(&path).unwrap();
    let config = root.0.join("config.json");
    let enabled = fs::read(&config).unwrap();
    let summary_path = folder.join("english-summary.json");
    let notes = fs::read(&summary_path).unwrap();
    let mut unexpected = Fake::new(vec![]);
    fs::remove_file(&path).unwrap();
    drain(&root.0, &settings, &mut unexpected);
    fs::write(&path, b"damaged pin").unwrap();
    drain(&root.0, &settings, &mut unexpected);
    assert_eq!(fs::read(&path).unwrap(), b"damaged pin");
    fs::write(&path, valid).unwrap();
    disable(&root.0);
    drain(&root.0, &settings, &mut unexpected);
    assert!(unexpected.calls.is_empty());
    assert_eq!(state(&root.0), JobState::Queued);
    assert_eq!(fs::read(summary_path).unwrap(), notes);
    assert_eq!(fs::read_to_string(&capture).unwrap(), broken);

    fs::write(config, enabled).unwrap();
    fs::remove_file(capture).unwrap();
    assert_redo_input(&root.0, &settings, &expected);
}
