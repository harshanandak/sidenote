use super::{tests::*, *};
use rune::Runtime;
use serde_json::json;
use std::{fs, sync::mpsc, time::Instant};

fn saved_page(rt: &mut Runtime<State>, id: &str) {
    rt.update(|s, tx| s.select(id, tx));
    rt.settle_all();
    rt.frame(0.0);
}

fn open_more(rt: &mut Runtime<State>, id: &str) {
    tap(rt, &format!("more-meeting-{id}-button"));
}

fn delete(rt: &mut Runtime<State>, id: &str) {
    open_more(rt, id);
    tap(rt, "delete-meeting");
    assert!(rt.find("delete-confirm").is_none());
}

#[test]
fn saved_more_orders_its_actions_and_keeps_gated_delete_visible() {
    if in_parent("saved_more_orders_its_actions_and_keeps_gated_delete_visible") {
        return;
    }
    let (id, mut rt) = fixture();
    saved_page(&mut rt, &id);
    rt.update(|s, _| {
        s.delete_ui.enabled_in_fixture = false;
        s.meetings[0].lines = core::parse_transcript("A synthetic transcript line");
    });
    open_more(&mut rt, &id);
    let mut expected = [
        "Copy summary",
        "Copy transcript",
        "Write an email",
        "Export as Markdown",
        "Open meeting folder",
        "Delete meeting",
    ];
    let mut labels: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.role == "menuitem" && !e.exiting)
        .filter_map(|e| e.label)
        .collect();
    assert!(
        labels
            .iter()
            .all(|label| label != "Copy decisions" && label != "Copy tasks")
    );
    // The rail lane removes the legacy actions and changes the order of its two rows.
    if labels.iter().any(|label| label == "Ask model and effort") {
        labels.retain(|label| expected.contains(&label.as_str()));
        expected.swap(1, 2);
    }
    assert_eq!(labels, expected);
    if !rt.state.delete_available() {
        tap(&mut rt, "delete-meeting");
        let ui = &rt.state.delete_ui;
        assert!(ui.pending.is_none() && ui.dialog.is_none());
    }
}

#[test]
fn saved_page_delete_moves_without_a_confirm_and_offers_eight_second_undo() {
    if in_parent("saved_page_delete_moves_without_a_confirm_and_offers_eight_second_undo") {
        return;
    }
    let (id, mut rt) = fixture();
    saved_page(&mut rt, &id);
    let root = rt.state.store.root.clone();
    let member = root.join("local/evidence").join(&id);
    let summary = json!({"title": "Synthetic evidence"});
    write(&member.join("english-summary.json"), summary.clone());
    let hash = hex_hash(&id);
    let (release, held) = mpsc::channel();
    let hex = hex_status_with("idle", &id, move || {
        held.recv_timeout(Duration::from_secs(2)).unwrap()
    });
    delete(&mut rt, &id);
    assert_eq!(rt.state.deleting_meeting(), Some(id.as_str()));
    assert_eq!(rt.state.notice.as_deref(), Some("Deleting…"));
    assert_eq!(rt.state.current().unwrap().id, id);
    assert!(member.is_dir() && rt.find("delete-undo").is_none());

    let before = Instant::now();
    release.send(()).unwrap();
    wait_recycle(&mut rt);
    hex.join().unwrap();
    let (message, end) = rt.state.toast.as_ref().unwrap();
    let quick_undo = Duration::from_secs(8);
    assert_eq!(message, "Meeting moved to Deleted meetings");
    assert!((before + quick_undo..=Instant::now() + quick_undo).contains(end));
    assert!(rt.state.selected.is_none() && rt.state.meetings.is_empty());
    let suppressed = core::meeting_delete::suppressed_ids(&root).unwrap();
    assert!(suppressed.contains(&id));
    let transaction = rt.state.delete_ui.undo.clone().unwrap();
    let store = storage(&root).unwrap();
    assert_eq!(
        store.transactions().unwrap(),
        std::slice::from_ref(&transaction)
    );
    assert!(!member.exists());
    assert_eq!(hex_hash(&id), hash);

    tap(&mut rt, "delete-undo");
    wait_recycle(&mut rt);
    assert_eq!(store.receipt(&transaction).unwrap().phase, Phase::Restored);
    assert_eq!(rt.state.current().unwrap().id, id);
    let restored = Meeting::load(&member).unwrap();
    assert_eq!(restored.summary_raw, summary.to_string());
    assert_eq!(hex_hash(&id), hash);
}

#[test]
fn immediate_delete_refuses_busy_unknown_and_unsaved_targets() {
    if in_parent("immediate_delete_refuses_busy_unknown_and_unsaved_targets") {
        return;
    }
    let (id, mut rt) = fixture();
    saved_page(&mut rt, &id);
    let root = rt.state.store.root.clone();
    let hash = hex_hash(&id);
    let recorder = reason(DeleteError::Refused(Eligibility::Recording));
    let processing = reason(DeleteError::Refused(Eligibility::Processing));
    let assert_refused = |rt: &Runtime<State>, message: &str| {
        assert_eq!(rt.state.notice.as_deref(), Some(message));
        assert_eq!(rt.state.current().unwrap().id, id);
        assert!(rt.state.delete_ui.dialog.is_none());
        assert!(rt.state.delete_ui.undo.is_none());
        assert!(storage(&root).unwrap().transactions().unwrap().is_empty());
        assert_eq!(hex_hash(&id), hash);
    };
    rt.state.edit_busy = true;
    delete(&mut rt, &id);
    assert_refused(&rt, "Wait for your changes to save, then try again.");
    rt.state.edit_busy = false;
    for (version, state) in [
        (5, "idle"),
        (6, "unknown"),
        (6, "recording"),
        (6, "starting"),
    ] {
        let reply =
            json!({"status":"status", "version":version, "meeting":{"state":state,"id":id}});
        let hex = hex_replies([("status", reply)], || {});
        delete(&mut rt, &id);
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert_refused(&rt, &recorder);
    }
    for path in ["notes-jobs", "router-queue"] {
        let lock = root.join(format!("local/{path}/{id}.lock"));
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let file = fs::File::create(lock).unwrap();
        file.lock().unwrap();
        let hex = hex_status("idle", &id);
        delete(&mut rt, &id);
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert_refused(&rt, &processing);
    }
    let _claim = core::meeting_delete::writer_claim(&root, &id).unwrap();
    delete(&mut rt, &id);
    wait_recycle(&mut rt);
    assert_refused(&rt, &processing);
}

#[test]
fn closing_during_undo_keeps_a_thirty_day_restore_receipt() {
    if in_parent("closing_during_undo_keeps_a_thirty_day_restore_receipt") {
        return;
    }
    let (id, mut rt) = fixture();
    saved_page(&mut rt, &id);
    let hex = hex_status("idle", &id);
    delete(&mut rt, &id);
    wait_recycle(&mut rt);
    hex.join().unwrap();
    let transaction = rt.state.delete_ui.undo.clone().unwrap();
    let root = rt.state.store.root.clone();
    drop(rt);

    let store = storage(&root).unwrap();
    let deleted_ms = store.receipt(&transaction).unwrap().deleted_ms;
    for elapsed in [8_001, RETENTION.num_milliseconds() - 1] {
        assert!(!store.purge(&transaction, deleted_ms + elapsed).unwrap());
    }
    maintain(&root).unwrap();
    assert_eq!(store.receipt(&transaction).unwrap().phase, Phase::Deleted);
    let mut rt = runtime(State::new());
    assert!(rt.state.meetings.is_empty() && rt.find("delete-undo").is_none());
    open_deleted_from_title(&mut rt);
    tap(&mut rt, &format!("restore-{transaction}"));
    wait_recycle(&mut rt);
    assert_eq!(rt.state.current().unwrap().id, id);
}

#[test]
fn immediate_delete_preserves_late_navigation_and_ignores_duplicate_results() {
    if in_parent("immediate_delete_preserves_late_navigation_and_ignores_duplicate_results") {
        return;
    }
    let (id, rt) = fixture();
    let other = write_meeting(Utc::now().timestamp_millis() - 1000, "Other workshop");
    drop(rt);
    let mut rt = runtime(State::new());
    saved_page(&mut rt, &id);
    let (release, held) = mpsc::channel();
    let hex = hex_status_with("idle", &id, move || {
        held.recv_timeout(Duration::from_secs(2)).unwrap()
    });
    delete(&mut rt, &id);
    let generation = rt.state.delete_ui.generation;
    delete(&mut rt, &id);
    assert_eq!(rt.state.delete_ui.generation, generation);
    let stale = RecycleResult::Deleted("stale".into());
    rt.state.recycle_finished(generation.wrapping_sub(1), stale);
    let pending = rt.state.delete_ui.pending.as_ref().unwrap();
    assert!(pending.result.is_none());
    saved_page(&mut rt, &other);
    release.send(()).unwrap();
    wait_recycle(&mut rt);
    hex.join().unwrap();
    rt.state
        .recycle_finished(generation, RecycleResult::Deleted("duplicate".into()));
    assert!(rt.state.delete_ui.pending.is_none());
    assert_eq!(rt.state.current().unwrap().id, other);
    assert!(rt.state.delete_ui.undo.is_none());
    assert_eq!(rt.state.meetings.len(), 1);
    let store = storage(&rt.state.store.root).unwrap();
    assert_eq!(store.transactions().unwrap().len(), 1);
}
