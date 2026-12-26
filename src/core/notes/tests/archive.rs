use super::super::archive;
use super::*;

fn seed_derived(folder: &Path) -> Vec<(&'static str, Vec<u8>)> {
    let files = vec![
        ("english-summary.json", summary().into_bytes()),
        (
            "english-summary.md",
            b"# Plan the delivery\n\nOld summary.\n".to_vec(),
        ),
        (
            "tasks.json",
            br#"{"meeting_project":null,"tasks":[{"i":0,"project":"Old"}]}"#.to_vec(),
        ),
        (
            "english-transcript.md",
            b"[00:00:01.000] You (English): Old transcript line.\n".to_vec(),
        ),
    ];
    for (name, bytes) in &files {
        fs::write(folder.join(name), bytes).unwrap();
    }
    files
}

fn archive_dirs(folder: &Path) -> Vec<PathBuf> {
    let root = folder.join(archive::ARCHIVE_DIR);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut dirs: Vec<_> = entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn read_archive_files(dir: &Path) -> Vec<(&'static str, Vec<u8>)> {
    archive::DERIVED_FILES
        .into_iter()
        .filter_map(|name| fs::read(dir.join(name)).ok().map(|bytes| (name, bytes)))
        .collect()
}

struct MutateDuringRun {
    trigger: Duration,
    target: PathBuf,
    bytes: Vec<u8>,
    reply: Option<String>,
    calls: usize,
}

impl Run for MutateDuringRun {
    fn installed(&self, _: Helper) -> bool {
        true
    }

    fn run(&mut self, _: Helper, _: &str, _: String, timeout: Duration) -> Result<String, Failure> {
        if timeout != self.trigger {
            return Ok("Northwind".into());
        }
        self.calls += 1;
        fs::write(&self.target, &self.bytes).unwrap();
        Ok(self.reply.take().expect("unexpected helper call"))
    }
}

#[test]
fn regenerate_archives_all_derived_files_without_overwriting_and_hides_from_catalog() {
    let root = Temp::new();
    let folder = meeting(&root.0, "Northwind archive test");
    let first_files = seed_derived(&folder);
    let s = settings_fixture();

    queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();
    let mut first = Fake::new(vec![
        Ok(summary().replace("Plan the delivery", "Contoso second summary")),
        Ok(sorted()),
    ]);
    drain(&root.0, &s, &mut first);
    assert!(matches!(state(&root.0), JobState::Done { .. }));

    let dirs = archive_dirs(&folder);
    assert_eq!(dirs.len(), 1);
    assert_eq!(read_archive_files(&dirs[0]), first_files);
    assert!(dirs[0].join("archive.json").is_file());
    assert!(
        fs::read_to_string(folder.join("english-summary.json"))
            .unwrap()
            .contains("Contoso second summary")
    );
    assert_eq!(
        fs::read(folder.join("english-summary.md")).unwrap(),
        first_files[1].1
    );

    let (meetings, errors) = crate::core::meetings::scan_catalog(
        &root.0,
        folder.parent().unwrap(),
        &root.0.join("peers"),
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        meetings.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec![ID]
    );

    let second_snapshot: Vec<_> = archive::DERIVED_FILES
        .into_iter()
        .map(|name| (name, fs::read(folder.join(name)).unwrap()))
        .collect();
    queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();
    let mut second = Fake::new(vec![
        Ok(summary().replace("Plan the delivery", "Fabrikam third summary")),
        Ok(sorted()),
    ]);
    drain(&root.0, &s, &mut second);
    assert!(matches!(state(&root.0), JobState::Done { .. }));

    let dirs_after = archive_dirs(&folder);
    assert_eq!(dirs_after.len(), 2);
    assert_eq!(read_archive_files(&dirs[0]), first_files);
    let newest = dirs_after.iter().find(|p| *p != &dirs[0]).unwrap();
    assert_eq!(read_archive_files(newest), second_snapshot);
}

#[test]
fn regenerate_refuses_replacement_when_any_derived_file_changes_during_run() {
    for changed_name in archive::DERIVED_FILES {
        let root = Temp::new();
        let folder = meeting(&root.0, "Northwind change guard");
        let original = seed_derived(&folder);
        let s = settings_fixture();
        queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();

        let mutated = match changed_name {
            "english-summary.json" => summary()
                .replace("Plan the delivery", "Late change")
                .into_bytes(),
            "english-summary.md" => b"# Late markdown change\n".to_vec(),
            "tasks.json" => br#"{"meeting_project":"Late","tasks":[]}"#.to_vec(),
            _ => b"[00:00:02.000] You (English): Late transcript change.\n".to_vec(),
        };
        let mut runner = MutateDuringRun {
            trigger: helper::NOTES_TIMEOUT,
            target: folder.join(changed_name),
            bytes: mutated.clone(),
            reply: Some(summary().replace("Plan the delivery", "Must not land")),
            calls: 0,
        };
        drain(&root.0, &s, &mut runner);

        let job = queue::read(&root.0, ID).unwrap().unwrap();
        assert_eq!(runner.calls, 1, "{changed_name}");
        assert_eq!(job.state, JobState::NeedsClick, "{changed_name}");
        assert_eq!(job.message, queue::NOTES_CHANGED, "{changed_name}");
        for (name, old_bytes) in &original {
            let expected = if *name == changed_name {
                mutated.as_slice()
            } else {
                old_bytes.as_slice()
            };
            assert_eq!(fs::read(folder.join(name)).unwrap(), expected, "{name}");
        }
        let dirs = archive_dirs(&folder);
        assert_eq!(dirs.len(), 1, "{changed_name}");
        assert_eq!(read_archive_files(&dirs[0]), original, "{changed_name}");
    }
}

#[test]
fn archive_failure_stops_replacement_and_keeps_old_notes() {
    let root = Temp::new();
    let folder = meeting(&root.0, "Contoso archive failure");
    let original = seed_derived(&folder);
    fs::write(folder.join(archive::ARCHIVE_DIR), b"not a directory").unwrap();
    let s = settings_fixture();

    queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();
    let mut fake = Fake::new(vec![Ok(
        summary().replace("Plan the delivery", "Must not land")
    )]);
    drain(&root.0, &s, &mut fake);

    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(fake.calls.len(), 0);
    assert!(matches!(
        job.state,
        JobState::BackendError {
            next_try_ms: None,
            exit: None
        }
    ));
    assert_eq!(job.message, queue::ARCHIVE_FAILED);
    for (name, old_bytes) in &original {
        assert_eq!(fs::read(folder.join(name)).unwrap(), *old_bytes, "{name}");
    }
}

#[test]
fn retry_after_partial_archive_crash_completes_without_duplicate_or_overwrite() {
    let root = Temp::new();
    let folder = meeting(&root.0, "Fabrikam crash recovery");
    let original = seed_derived(&folder);
    let s = settings_fixture();

    queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();
    let mut crashed = Fake::new(vec![Err(Failure::Busy)]);
    drain(&root.0, &s, &mut crashed);

    let dirs = archive_dirs(&folder);
    assert_eq!(dirs.len(), 1);
    fs::remove_file(dirs[0].join("tasks.json")).unwrap();
    fs::remove_file(dirs[0].join("archive.json")).unwrap();

    let mut retry = Fake::new(vec![
        Ok(summary().replace("Plan the delivery", "Recovered summary")),
        Ok(sorted()),
    ]);
    drain(&root.0, &s, &mut retry);
    assert!(matches!(state(&root.0), JobState::Done { .. }));

    let dirs_after = archive_dirs(&folder);
    assert_eq!(dirs_after, dirs);
    assert_eq!(read_archive_files(&dirs[0]), original);
    assert!(dirs[0].join("archive.json").is_file());
    assert!(
        fs::read_to_string(folder.join("english-summary.json"))
            .unwrap()
            .contains("Recovered summary")
    );

    let root_bad = Temp::new();
    let folder_bad = meeting(&root_bad.0, "Fabrikam corrupt archive");
    let original_bad = seed_derived(&folder_bad);
    archive::prepare(&folder_bad).unwrap();
    let bad_dirs = archive_dirs(&folder_bad);
    assert_eq!(bad_dirs.len(), 1);
    let corrupt = b"corrupt-archive-bytes";
    fs::write(bad_dirs[0].join("english-summary.json"), corrupt).unwrap();

    queue::regenerate_in(&root_bad.0, folder_bad.parent().unwrap(), ID, &s).unwrap();
    let mut blocked = Fake::new(vec![Ok(
        summary().replace("Plan the delivery", "Must not land")
    )]);
    drain(&root_bad.0, &s, &mut blocked);
    let job = queue::read(&root_bad.0, ID).unwrap().unwrap();
    assert_eq!(blocked.calls.len(), 0);
    assert_eq!(job.message, queue::ARCHIVE_FAILED);
    assert_eq!(
        fs::read(bad_dirs[0].join("english-summary.json")).unwrap(),
        corrupt
    );
    for (name, old_bytes) in &original_bad {
        assert_eq!(
            fs::read(folder_bad.join(name)).unwrap(),
            *old_bytes,
            "{name}"
        );
    }
}

#[test]
fn first_ever_notes_creates_no_archive() {
    let root = Temp::new();
    let folder = meeting(&root.0, "Northwind first notes");
    let s = settings_fixture();

    let empty = archive::prepare(&folder).unwrap();
    assert!(!folder.join(archive::ARCHIVE_DIR).exists());

    enqueue(&root.0, &s, None);
    let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &s, &mut fake);
    assert!(matches!(state(&root.0), JobState::Done { .. }));
    assert!(!folder.join(archive::ARCHIVE_DIR).exists());
    assert!(empty.verify_unchanged(&folder).is_err());
}

#[test]
fn redo_tasks_archives_and_refuses_when_files_change() {
    let root = Temp::new();
    let folder = meeting(&root.0, "Contoso redo archive");
    let original = seed_derived(&folder);
    let s = settings_fixture();

    enqueue(&root.0, &s, Some(Request::RedoTasks));
    let mut runner = MutateDuringRun {
        trigger: helper::TASKS_TIMEOUT,
        target: folder.join("english-summary.md"),
        bytes: b"# Changed during redo\n".to_vec(),
        reply: Some(
            r#"{"todo":[{"ref":"t2","title":"New task","description":"New.","owner":"You","at":["00:00:01"]}]}"#
                .into(),
        ),
        calls: 0,
    };
    drain(&root.0, &s, &mut runner);
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(job.state, JobState::NeedsClick);
    assert_eq!(job.message, queue::NOTES_CHANGED);
    assert_eq!(
        fs::read(folder.join("english-summary.json")).unwrap(),
        original[0].1
    );
    let dirs = archive_dirs(&folder);
    assert_eq!(dirs.len(), 1);
    assert_eq!(read_archive_files(&dirs[0]), original);
}
