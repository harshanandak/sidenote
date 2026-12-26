use super::{tests::*, *};
use rune::{Runtime, rune_a11y::Live};
use serde_json::json;
use std::{fs, time::Instant};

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

fn assert_announcement(rt: &Runtime<State>, message: &str, live: Live) {
    assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| {
        node.live() == Some(live)
            && node
                .label()
                .is_some_and(|label| label.trim_end_matches('\u{200b}') == message)
    }));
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
        s.meetings[0].lines = core::parse_transcript("A synthetic transcript line").into();
    });
    open_more(&mut rt, &id);
    let mut expected = [
        "Copy summary",
        "Copy transcript",
        "Write an email",
        "Summary template",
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
        let (_, node) = rt
            .accessibility_tree()
            .nodes
            .into_iter()
            .find(|(_, node)| node.author_id() == Some("delete-meeting"))
            .unwrap();
        assert!(node.is_disabled());
        let row = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("delete-meeting"))
            .unwrap();
        assert!(!row.focusable);
    }
}

#[test]
fn paused_or_resumable_meeting_opened_from_notes_requires_confirmation() {
    if in_parent("paused_or_resumable_meeting_opened_from_notes_requires_confirmation") {
        return;
    }
    let (id, rt) = fixture();
    let root = rt.state.store.root.clone();
    drop(rt);
    let mut session =
        meeting_parts::Meeting::begin(&root, &id, Utc::now().timestamp_millis()).unwrap();
    session.pause(&root).unwrap();
    let folder = meeting_parts::inputs(&root).join(&id);
    write(
        &folder.join("english-summary.json"),
        json!({"title": "Synthetic paused workshop"}),
    );

    for phase in [meeting_parts::Phase::Paused, meeting_parts::Phase::Ended] {
        session.phase = phase;
        session.save(&root).unwrap();
        let mut rt = runtime(State::new());
        tap(&mut rt, &format!("meeting-{id}"));
        assert_eq!(rt.state.current().unwrap().folder, folder);
        assert!(!rt.state.on_live());
        open_more(&mut rt, &id);
        tap(&mut rt, "delete-meeting");
        assert!(rt.find("delete-confirm").is_some(), "{phase:?}");
        assert!(rt.state.delete_ui.pending.is_none());
        tap(&mut rt, "delete-cancel");
        assert_eq!(rt.state.current().unwrap().id, id);
        assert!(storage(&root).unwrap().transactions().unwrap().is_empty());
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
    let release = hold_recycle(&mut rt);
    let hex = hex_status("idle", &id);
    delete(&mut rt, &id);
    assert_eq!(rt.state.deleting_meeting(), Some(id.as_str()));
    assert_eq!(rt.state.notice.as_deref(), Some("Deleting…"));
    assert_announcement(&rt, "Deleting…", Live::Polite);
    assert_eq!(rt.state.current().unwrap().id, id);
    assert!(member.is_dir() && rt.find("delete-undo").is_none());

    let before = Instant::now();
    release.send(()).unwrap();
    wait_recycle(&mut rt);
    hex.join().unwrap();
    let (message, end) = rt.state.toast.as_ref().unwrap();
    let quick_undo = Duration::from_secs(8);
    assert_eq!(message, "Meeting moved to Deleted notes");
    assert!((before + quick_undo..=Instant::now() + quick_undo).contains(end));
    assert!(rt.state.selected.is_none() && rt.state.meetings.is_empty());
    let suppressed = core::meeting_delete::suppressed_ids(&root).unwrap();
    assert!(suppressed.contains(&id));
    let tx = rt.state.delete_ui.undo.clone().unwrap();
    let store = storage(&root).unwrap();
    assert_eq!(store.transactions().unwrap(), std::slice::from_ref(&tx));
    assert!(!member.exists());
    assert_eq!(hex_hash(&id), hash);

    tap(&mut rt, "delete-undo");
    wait_recycle(&mut rt);
    assert_eq!(store.receipt(&tx).unwrap().phase, Phase::Restored);
    assert_eq!(rt.state.current().unwrap().id, id);
    let restored = Meeting::load(&member).unwrap();
    assert_eq!(restored.summary_raw, summary.to_string());
    assert_eq!(hex_hash(&id), hash);
}

#[test]
fn deleting_open_meeting_drops_its_ask_draft_and_restores_shared_draft() {
    if in_parent("deleting_open_meeting_drops_its_ask_draft_and_restores_shared_draft") {
        return;
    }
    let (id, mut rt) = fixture();
    let shared = "Shared Ask draft";
    rt.update(|s, _| s.question = rune::TextEdit::new(shared));
    saved_page(&mut rt, &id);
    assert!(rt.state.question.text.is_empty());
    rt.update(|s, _| s.question = rune::TextEdit::new("Open meeting draft"));
    let hex = hex_status("idle", &id);
    delete(&mut rt, &id);
    wait_recycle(&mut rt);
    hex.join().unwrap();
    assert!(rt.state.selected.is_none());
    assert_eq!(rt.state.question.text, shared);
    assert!(rt.state.question.anchor <= shared.len());
    assert!(rt.state.question.focus <= shared.len());
    assert!(
        !rt.state
            .ask_settings
            .question_drafts
            .contains_key(&crate::ui::ask_settings::QuestionOwner::Meeting(id))
    );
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
    let stopping_notes = reason_for(
        DeleteError::RefusedBusy(DeleteStage::JobState.error(io::Error::from_raw_os_error(32))),
        None,
    );
    let processing = reason_for(
        DeleteError::RefusedBusy(DeleteStage::Queue.error(io::Error::from_raw_os_error(32))),
        None,
    );
    let assert_refused = |rt: &Runtime<State>, message: &str| {
        assert_eq!(rt.state.notice.as_deref(), Some(message));
        assert_announcement(rt, message, Live::Assertive);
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
    for (version, state, refusal) in [
        (5, "idle", Eligibility::StatusUnknown),
        (6, "unknown", Eligibility::StatusUnknown),
        (6, "recording", Eligibility::Recording),
        (6, "starting", Eligibility::Recording),
    ] {
        let reply =
            json!({"status":"status", "version":version, "meeting":{"state":state,"id":id}});
        let hex = hex_replies([("status", reply)]);
        delete(&mut rt, &id);
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert_refused(&rt, &reason(DeleteError::Refused(refusal)));
    }
    for (path, expected, replies) in [
        ("notes-jobs", &stopping_notes, 2),
        ("router-queue", &processing, 1),
    ] {
        let lock = root.join(format!("local/{path}/{id}.lock"));
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let file = fs::File::create(lock).unwrap();
        file.lock().unwrap();
        let reply = json!({"status": "status", "version": sidenote::hex_engine::PROTOCOL,
            "meeting": {"state": "idle", "id": id}});
        let hex = hex_replies(vec![("status", reply); replies]);
        delete(&mut rt, &id);
        wait_recycle(&mut rt);
        hex.join().unwrap();
        assert_refused(&rt, expected);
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
    let mut close = Tx::default();
    let mut quit = Tx::default();
    quit.quit();
    assert!(crate::ui::window::request_close(&mut rt.state, &mut close));
    assert_eq!(format!("{close:?}"), format!("{quit:?}"));
    drop(rt);

    let store = storage(&root).unwrap();
    let deleted_ms = store.receipt(&transaction).unwrap().deleted_ms;
    for elapsed in [8_001, RETENTION.num_milliseconds() - 1] {
        assert!(!store.purge(&transaction, deleted_ms + elapsed).unwrap());
    }
    let mut rt = runtime(State::new_with_delete_maintenance(true));
    assert_eq!(store.receipt(&transaction).unwrap().phase, Phase::Deleted);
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
    let (first, rt) = fixture();
    let second = write_meeting(Utc::now().timestamp_millis() - 2000, "Second workshop");
    let other = write_meeting(Utc::now().timestamp_millis() - 1000, "Other workshop");
    drop(rt);
    let mut rt = runtime(State::new());
    saved_page(&mut rt, &first);
    let hex = hex_status("idle", &first);
    delete(&mut rt, &first);
    wait_recycle(&mut rt);
    hex.join().unwrap();
    let first_transaction = rt.state.delete_ui.undo.clone().unwrap();
    assert!(rt.find("delete-undo").is_some());

    saved_page(&mut rt, &second);
    let release = hold_recycle(&mut rt);
    let hex = hex_status("idle", &second);
    delete(&mut rt, &second);
    let generation = rt.state.delete_ui.generation;
    delete(&mut rt, &second);
    assert_eq!(rt.state.delete_ui.generation, generation);
    let stale = RecycleResult::Deleted("stale".into());
    rt.state.recycle_finished(generation.wrapping_sub(1), stale);
    let pending = rt.state.delete_ui.pending.as_ref().unwrap();
    assert!(pending.result.is_none());
    saved_page(&mut rt, &other);
    assert_eq!(
        rt.state.delete_ui.undo.as_deref(),
        Some(first_transaction.as_str())
    );
    release.send(()).unwrap();
    wait_recycle(&mut rt);
    hex.join().unwrap();
    rt.state
        .recycle_finished(generation, RecycleResult::Deleted("duplicate".into()));
    assert!(rt.state.delete_ui.pending.is_none());
    assert_eq!(rt.state.current().unwrap().id, other);
    assert!(rt.state.delete_ui.undo.is_none());
    assert!(rt.state.toast.is_none() && rt.find("delete-undo").is_none());
    assert_eq!(rt.state.meetings.len(), 1);
    let store = storage(&rt.state.store.root).unwrap();
    assert_eq!(store.transactions().unwrap().len(), 2);
    assert_eq!(
        store.receipt(&first_transaction).unwrap().phase,
        Phase::Deleted
    );
}
