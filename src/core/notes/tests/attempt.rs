use super::*;

#[test]
fn generation_changes_only_when_new_work_is_queued() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    let saved = || queue::read(&root.0, ID).unwrap().unwrap();

    enqueue(&root.0, &settings, None);
    let original = saved().generation.expect("queued generation");
    enqueue(&root.0, &settings, Some(Request::MakeNotes));
    assert_eq!(saved().generation.as_ref(), Some(&original));

    drain(&root.0, &settings, &mut Fake::new(vec![Err(Failure::Busy)]));
    assert_eq!(saved().generation.as_ref(), Some(&original));
    drain(
        &root.0,
        &settings,
        &mut Fake::new(vec![Ok(summary()), Ok(sorted())]),
    );
    assert!(matches!(saved().state, JobState::Done { .. }));
    assert_eq!(saved().generation.as_ref(), Some(&original));

    enqueue(&root.0, &settings, Some(Request::MakeNotes));
    assert!(matches!(saved().state, JobState::Done { .. }));
    assert_eq!(saved().generation.as_ref(), Some(&original));

    let manifest = folder.join("manifest.json");
    let complete = fs::read(&manifest).unwrap();
    fs::write(&manifest, br#"{"status":"recording"}"#).unwrap();
    let job_path = root.0.join("local/notes-jobs").join(format!("{ID}.json"));
    let previous = fs::read(&job_path).unwrap();
    assert!(queue::regenerate_in(&root.0, meetings, ID, &settings).is_err());
    assert_eq!(fs::read(job_path).unwrap(), previous);
    fs::write(manifest, complete).unwrap();

    queue::regenerate_in(&root.0, meetings, ID, &settings).unwrap();
    let replacement = saved();
    assert!(matches!(replacement.state, JobState::Queued));
    assert_ne!(
        replacement.generation.expect("replacement generation"),
        original
    );
}

#[test]
fn legacy_queued_job_still_completes_without_a_generation() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    enqueue(&root.0, &settings, None);
    let path = root.0.join("local/notes-jobs").join(format!("{ID}.json"));
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("generation");
    store_io::write(&path, &legacy).unwrap();

    let queued = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(queued.state, JobState::Queued));
    assert!(queued.generation.is_none());
    let mut helper = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &settings, &mut helper);

    let done = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(
        done.state,
        JobState::Done {
            tasks_failed: false,
            ..
        }
    ));
    assert!(done.generation.is_none());
    assert_eq!(helper.calls.len(), 2);
    assert!(folder.join("english-summary.json").is_file());
}
