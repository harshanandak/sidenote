use super::*;
use crate::core::summary_edits::{Field, Store};

#[test]
fn regeneration_keeps_edits_and_sends_corrections_to_notes() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let personal = "  Northwind café\r\n\r\n";
    fs::write(folder.join("notes.md"), personal).unwrap();
    let path = folder.join("english-summary.json");
    let mut old: serde_json::Value = serde_json::from_str(&summary()).unwrap();
    old["context"] = serde_json::json!(["Old context"]);
    fs::write(&path, old.to_string()).unwrap();
    let store = Store::new(&root.0, &folder, ID);
    for (field, text) in [
        (Field::Title, "Correct title"),
        (Field::Context, "Correct context"),
    ] {
        store
            .save(field, &store.current(field).unwrap(), text)
            .unwrap();
    }
    let s = settings_fixture();
    let mut fresh = old.clone();
    fresh["title"] = serde_json::json!("Regenerated title");
    let mut fake = Fake::new(vec![Ok(fresh.to_string()), Ok(sorted())]);
    let consent = store.edit_revision().unwrap();
    assert!(consent.is_some());
    queue::enqueue_with_consent(
        &root.0,
        folder.parent().unwrap(),
        ID,
        Some(Request::TryAgain),
        &s,
        true,
        consent,
    )
    .unwrap();
    drain(&root.0, &s, &mut fake);

    assert_eq!(
        fake.calls.len(),
        2,
        "confirmed TryAgain must run notes and tasks"
    );
    assert_eq!(
        fs::read(folder.join("notes.md")).unwrap(),
        personal.as_bytes()
    );
    let prompt = &fake.calls[0].0;
    assert!(prompt.contains(r#""Plan the delivery" -> "Correct title""#));
    assert!(prompt.contains(r#""Old context" -> "Correct context""#));
    let mut view = store.generated().unwrap();
    assert_eq!(view["title"], "Regenerated title");
    assert_eq!(view["context"], serde_json::json!(["Old context"]));
    let aside = store.overlay(&mut view).unwrap();
    assert_eq!(aside.len(), 1);
    assert_eq!(aside[0].text, "Correct title");
    assert_eq!(view["context"], serde_json::json!(["Correct context"]));
}

#[test]
fn regeneration_retries_only_sorting_after_publication() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let path = folder.join("english-summary.json");
    let original = summary();
    fs::write(&path, &original).unwrap();
    let s = settings_fixture();
    queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();

    let mut busy = Fake::new(vec![Err(Failure::Busy)]);
    drain(&root.0, &s, &mut busy);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(!queue::read(&root.0, ID).unwrap().unwrap().sorting_pending);

    let mut first = Fake::new(vec![
        Ok(original.replace("Plan the delivery", "Regenerated title")),
        Err(Failure::Busy),
    ]);
    drain(&root.0, &s, &mut first);
    let published = fs::read_to_string(&path).unwrap();
    assert!(published.contains("Regenerated title"));
    let mut retry = Fake::new(vec![Ok(sorted())]);
    drain(&root.0, &s, &mut retry);
    assert_eq!(retry.calls.as_slice(), &first.calls[1..]);
    assert_eq!(fs::read_to_string(&path).unwrap(), published);
    assert!(matches!(state(&root.0), JobState::Done { .. }));
    assert!(folder.join("tasks.json").is_file());
}

fn assert_task_retry_uses_edited_notes(request: Request) {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let path = folder.join("english-summary.json");
    let original = summary();
    fs::write(&path, &original).unwrap();
    let store = Store::new(&root.0, &folder, ID);
    store
        .save(
            Field::Title,
            &store.current(Field::Title).unwrap(),
            "Edited for tasks",
        )
        .unwrap();
    let s = settings_fixture();
    enqueue(&root.0, &s, Some(request));
    let mut responses = Vec::new();
    if request == Request::RedoTasks {
        responses.push(Ok(
            r#"{"todo":[{"title":"Send report","description":"Share the figures"}]}"#.into(),
        ));
    }
    responses.push(Ok(sorted()));
    let mut fake = Fake::new(responses);
    drain(&root.0, &s, &mut fake);

    assert!(fake.calls[0].0.contains("Edited for tasks"), "{request:?}");
    if request == Request::SortAgain {
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
    assert_eq!(store.generated().unwrap()["title"], "Plan the delivery");
    assert_eq!(
        store.current(Field::Title).unwrap().text,
        "Edited for tasks"
    );
}

#[test]
fn sorting_reads_edited_notes() {
    assert_task_retry_uses_edited_notes(Request::SortAgain);
}

#[test]
fn redoing_tasks_reads_edited_notes() {
    assert_task_retry_uses_edited_notes(Request::RedoTasks);
}

type Files = Vec<(PathBuf, Vec<u8>)>;

fn collect_files(dir: &Path, base: &Path, out: &mut Files) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, base, out);
        } else if path.is_file() {
            out.push((
                path.strip_prefix(base).unwrap().to_path_buf(),
                fs::read(&path).unwrap(),
            ));
        }
    }
}

fn snapshot_edits(root: &Path) -> Files {
    let mut files = Vec::new();
    let legacy = root.join("summary-edits.json");
    if legacy.is_file() {
        files.push((
            PathBuf::from("summary-edits.json"),
            fs::read(&legacy).unwrap(),
        ));
    }
    collect_files(&root.join("state"), root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

fn edited_fixture(title: &str) -> (Temp, PathBuf, NotesSettings, Vec<u8>, Files) {
    let root = Temp::new();
    let folder = meeting(&root.0, "Northwind planning call");
    let path = folder.join("english-summary.json");
    let original = summary();
    fs::write(&path, &original).unwrap();
    let store = Store::new(&root.0, &folder, ID);
    store
        .save(Field::Title, &store.current(Field::Title).unwrap(), title)
        .unwrap();
    let edit_bytes = snapshot_edits(&root.0);
    (
        root,
        folder,
        settings_fixture(),
        original.into_bytes(),
        edit_bytes,
    )
}

#[test]
fn unedited_meeting_needs_no_consent_and_regenerates() {
    let root = Temp::new();
    let folder = meeting(&root.0, "Contoso sync");
    let path = folder.join("english-summary.json");
    let original = summary();
    fs::write(&path, &original).unwrap();
    let s = settings_fixture();
    assert_eq!(
        queue::pending_edit_consent(&root.0, folder.parent().unwrap(), ID, Request::TryAgain, &s)
            .unwrap(),
        None
    );
    queue::regenerate_in(&root.0, folder.parent().unwrap(), ID, &s).unwrap();
    let mut fake = Fake::new(vec![
        Ok(original.replace("Plan the delivery", "Contoso revised")),
        Ok(sorted()),
    ]);
    drain(&root.0, &s, &mut fake);
    assert!(matches!(state(&root.0), JobState::Done { .. }));
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("Contoso revised")
    );
}

#[test]
fn consent_survives_restart_and_publishes_new_summary() {
    let (root, folder, s, _, _) = edited_fixture("Northwind edited title");
    let path = folder.join("english-summary.json");
    let store = Store::new(&root.0, &folder, ID);
    let rev = store.edit_revision().unwrap().unwrap();
    queue::enqueue_with_consent(
        &root.0,
        folder.parent().unwrap(),
        ID,
        Some(Request::TryAgain),
        &s,
        true,
        Some(rev.clone()),
    )
    .unwrap();
    let persisted = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(persisted.edit_consent.as_deref(), Some(rev.as_str()));
    let mut fake = Fake::new(vec![
        Ok(summary().replace("Plan the delivery", "Fabrikam fresh title")),
        Ok(sorted()),
    ]);
    drain(&root.0, &s, &mut fake);
    assert!(matches!(state(&root.0), JobState::Done { .. }));
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("Fabrikam fresh title")
    );
    assert!(
        queue::read(&root.0, ID)
            .unwrap()
            .unwrap()
            .edit_consent
            .is_none()
    );
}

struct EditDuringRun {
    root: PathBuf,
    folder: PathBuf,
    reply: Option<String>,
    calls: usize,
}

impl Run for EditDuringRun {
    fn installed(&self, _: Helper) -> bool {
        true
    }

    fn run(&mut self, _: Helper, _: &str, _: String, timeout: Duration) -> Result<String, Failure> {
        if timeout != helper::NOTES_TIMEOUT {
            return Ok("Northwind".into());
        }
        self.calls += 1;
        let store = Store::new(&self.root, &self.folder, ID);
        store
            .save(
                Field::Title,
                &store.current(Field::Title).unwrap(),
                "Contoso late edit",
            )
            .unwrap();
        Ok(self.reply.take().expect("unexpected helper call"))
    }
}

#[test]
fn edit_after_consent_blocks_publication_byte_for_byte() {
    let (root, folder, s, original, _) = edited_fixture("Northwind first edit");
    let path = folder.join("english-summary.json");
    let store = Store::new(&root.0, &folder, ID);
    let rev = store.edit_revision().unwrap().unwrap();
    queue::enqueue_with_consent(
        &root.0,
        folder.parent().unwrap(),
        ID,
        Some(Request::TryAgain),
        &s,
        true,
        Some(rev),
    )
    .unwrap();
    store
        .save(
            Field::Title,
            &store.current(Field::Title).unwrap(),
            "Northwind second edit",
        )
        .unwrap();
    let edits_after = snapshot_edits(&root.0);
    let mut fake = Fake::new(vec![
        Ok(summary().replace("Plan the delivery", "Must not land")),
        Ok(sorted()),
    ]);
    drain(&root.0, &s, &mut fake);
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(job.state, JobState::NeedsClick);
    assert_eq!(job.message, queue::EDITS_NEED_CONFIRM);
    assert_eq!(fake.calls.len(), 0);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(snapshot_edits(&root.0), edits_after);

    let (root2, folder2, s2, original2, _) = edited_fixture("Fabrikam initial edit");
    let path2 = folder2.join("english-summary.json");
    let rev2 = Store::new(&root2.0, &folder2, ID)
        .edit_revision()
        .unwrap()
        .unwrap();
    queue::enqueue_with_consent(
        &root2.0,
        folder2.parent().unwrap(),
        ID,
        Some(Request::TryAgain),
        &s2,
        true,
        Some(rev2),
    )
    .unwrap();
    let mut racer = EditDuringRun {
        root: root2.0.clone(),
        folder: folder2.clone(),
        reply: Some(summary().replace("Plan the delivery", "Race must not land")),
        calls: 0,
    };
    drain(&root2.0, &s2, &mut racer);
    let job2 = queue::read(&root2.0, ID).unwrap().unwrap();
    assert_eq!(racer.calls, 1);
    assert_eq!(job2.state, JobState::NeedsClick);
    assert_eq!(job2.message, queue::EDITS_NEED_CONFIRM);
    assert_eq!(fs::read(&path2).unwrap(), original2);
    assert_eq!(
        Store::new(&root2.0, &folder2, ID)
            .current(Field::Title)
            .unwrap()
            .text,
        "Contoso late edit"
    );
}

#[test]
fn automatic_job_on_edited_meeting_ends_in_needs_click() {
    let (root, folder, s, original, edit_bytes) = edited_fixture("Northwind auto guard");
    let path = folder.join("english-summary.json");
    assert!(queue::read(&root.0, ID).unwrap().is_none());
    let old_rev = crate::core::recording_source::revision::input(&folder).unwrap();
    let mut raw_job = serde_json::json!({
        "state": "done",
        "fallback": false,
        "tasks_failed": false,
        "attempts": 1,
        "next_try_at": null,
        "helper": "claude",
        "model": s.model,
        "instructions": "default",
        "updated_at": 1,
        "message": "done",
        "request": null,
        "input_revision": old_rev,
        "replace_summary": false
    });
    store_io::write(&queue::job_path(&root.0, ID), &raw_job).unwrap();
    meeting(&root.0, "Updated Northwind line");
    queue::enqueue_in(&root.0, folder.parent().unwrap(), ID, None, &s).unwrap();
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(job.state, JobState::NeedsClick);
    assert_eq!(job.message, queue::EDITS_NEED_CONFIRM);
    assert!(job.replace_summary);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(snapshot_edits(&root.0), edit_bytes);

    raw_job["state"] = serde_json::json!("queued");
    raw_job["replace_summary"] = serde_json::json!(true);
    raw_job.as_object_mut().unwrap().remove("fallback");
    raw_job.as_object_mut().unwrap().remove("tasks_failed");
    raw_job["input_revision"] =
        serde_json::json!(crate::core::recording_source::revision::input(&folder).unwrap());
    store_io::write(&queue::job_path(&root.0, ID), &raw_job).unwrap();
    let mut fake = Fake::new(vec![Ok(summary())]);
    drain(&root.0, &s, &mut fake);
    let after = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(after.state, JobState::NeedsClick);
    assert_eq!(after.message, queue::EDITS_NEED_CONFIRM);
    assert_eq!(fake.calls.len(), 0);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(snapshot_edits(&root.0), edit_bytes);
}

#[test]
fn request_without_consent_keeps_the_edited_summary_and_offers_to_ask() {
    let (root, folder, s, original, edit_bytes) = edited_fixture("Northwind page button");
    let meetings = folder.parent().unwrap();
    queue::regenerate_in(&root.0, meetings, ID, &s).unwrap();
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(job.state, JobState::NeedsClick);
    assert_eq!(job.message, queue::EDITS_NEED_CONFIRM);
    let mut fake = Fake::new(vec![Ok(summary())]);
    drain(&root.0, &s, &mut fake);
    assert_eq!(fake.calls.len(), 0);
    assert_eq!(
        fs::read(folder.join("english-summary.json")).unwrap(),
        original
    );
    assert_eq!(snapshot_edits(&root.0), edit_bytes);
    let consent =
        queue::pending_edit_consent(&root.0, meetings, ID, Request::TryAgain, &s).unwrap();
    assert!(consent.is_some());
    queue::enqueue_with_consent(
        &root.0,
        meetings,
        ID,
        Some(Request::TryAgain),
        &s,
        false,
        consent,
    )
    .unwrap();
    assert_eq!(state(&root.0), JobState::Queued);
}

#[test]
fn old_job_file_without_edit_consent_loads_as_no_consent() {
    let (root, folder, s, original, edit_bytes) = edited_fixture("Contoso legacy job");
    let path = folder.join("english-summary.json");
    let rev = crate::core::recording_source::revision::input(&folder).unwrap();
    let legacy = serde_json::json!({
        "state": "queued",
        "attempts": 0,
        "next_try_at": null,
        "helper": "claude",
        "model": s.model,
        "instructions": "default",
        "updated_at": 1,
        "message": "queued",
        "request": "try_again",
        "input_revision": rev,
        "replace_summary": true
    });
    store_io::write(&queue::job_path(&root.0, ID), &legacy).unwrap();
    let loaded = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(loaded.edit_consent.is_none());
    let mut fake = Fake::new(vec![Ok(summary())]);
    drain(&root.0, &s, &mut fake);
    let after = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(after.state, JobState::NeedsClick);
    assert_eq!(after.message, queue::EDITS_NEED_CONFIRM);
    assert_eq!(fake.calls.len(), 0);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(snapshot_edits(&root.0), edit_bytes);
}
