use super::*;
use crate::ui::{theme, window};
use rune::{Env, Key, Runtime, text::TextSystem};
use sidenote::core::{
    self,
    memory::{MemoryEvent, MemoryFile, ProposalStatus},
};
use std::{fs, path::Path};

impl MemState {
    pub(in crate::ui) fn set_unsaved_comment_for_test(&mut self, id: &str, text: &str) {
        self.comment_for = Some(id.into());
        self.comment = TextEdit::new(text);
    }
}

fn synthetic_record(id: &str, kind: RecordType, project: &str) -> MemoryRecord {
    serde_json::from_value(serde_json::json!({
        "id": id, "type": kind, "text": "Synthetic workshop reference", "project": project,
        "people": [], "sources": [], "first_seen": null, "last_confirmed": null,
        "status": "active", "basis": "source_supported", "supersedes": null,
        "updated_at": "2026-11-01T00:00:00Z", "source_fingerprint": "synthetic"
    }))
    .unwrap()
}

fn migrated_file() -> MemoryFile {
    MemoryFile {
        migration: Some(sidenote::core::memory::MigrationInfo {
            version: 1,
            source_path: "local/memory/company.legacy.md".into(),
            fingerprint: "synthetic".into(),
            accepted_at: "2026-11-01T00:00:00Z".into(),
        }),
        ..Default::default()
    }
}

fn seed_memory(root: &Path, file: &MemoryFile) -> MemoryStore {
    let path = root.join("memory/records.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(file).unwrap()).unwrap();
    MemoryStore::new(root.to_owned())
}

fn wait_memory(rt: &mut Runtime<State>) {
    while rt.state.memory.refresh_pending || rt.state.memory.preview_running || rt.state.edit_busy {
        let event = rt.state.events_rx.recv().unwrap();
        rt.update(|s, _| s.apply_event(event));
    }
    rt.settle_all();
    rt.frame(0.0);
}

fn press_key(rt: &mut Runtime<State>, key: Key) {
    rt.key(key.into());
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn press_button(rt: &mut Runtime<State>, key: &str) {
    rt.update(|_, tx| tx.focus(key, true));
    rt.frame(0.0);
    press_key(rt, Key::Text(" ".into()));
}

fn click_key(rt: &mut Runtime<State>, key: &str) {
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn open_memory_fixture(root: &Path) -> Runtime<State> {
    let mut state = State::new_in(Some(core::StateStore::new(root.to_owned())), false);
    state.go_home();
    state.config.features.memory = true;
    state.config.features.daily_check = true;
    state.meetings = core::scan_catalog(root, &root.join("meetings"), &root.join("peers")).0;
    super::super::scene_sidebar(&mut state, true);
    super::super::scene_agents(&mut state, super::super::ALL_AGENTS);
    state.app_w.set(1320.0);
    let mut rt = Runtime::with_text(
        state,
        super::super::view,
        (1320.0, 900.0),
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.on_key = Some(super::super::on_key);
    rt.poll = Some(super::super::poll);
    rt.settle_all();
    rt.frame(0.0);
    click_key(&mut rt, "view-memory");
    wait_memory(&mut rt);
    rt.update(|s, _| s.memory.layout_choice = layout::LayoutChoice::List);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

#[test]
fn legacy_edit_link_preserves_active_claim_draft_when_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut claim_a = synthetic_record("claim-a", RecordType::Decision, "Workshop");
    claim_a.text = Some("Original claim A wording.".into());
    let mut claim_b = synthetic_record("claim-b", RecordType::Decision, "Workshop");
    claim_b.text = Some("Original claim B wording.".into());
    claim_b.updated_at = "2026-11-01T00:00:00Z".into();

    let mut accepted = sample_proposal();
    accepted.proposal.id = "legacy-comment-b".into();
    accepted.proposal.text = "Original claim B wording.".into();
    accepted.proposal.sources.clear();
    accepted.status = ProposalStatus::Accepted;
    accepted.comment = Some("Clarify the schedule for B".into());

    let mut file = migrated_file();
    file.records = vec![claim_a, claim_b];
    file.proposals = vec![accepted];
    file.events = vec![MemoryEvent {
        at: "2026-11-01T01:00:00Z".into(),
        operation: "accept_proposal".into(),
        record_id: "claim-b".into(),
        proposal_id: Some("legacy-comment-b".into()),
        undone_at: None,
        decision: None,
        undo: None,
    }];
    seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    press_button(&mut rt, "memory-view-All");
    assert!(rt.find("memory-legacy-edit-claim-b").is_some());

    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    assert!(rt.state.memory.editing);
    assert_eq!(rt.state.memory.cursor.as_deref(), Some("claim-a"));

    click_key(&mut rt, "mem-edit");
    press_key(&mut rt, Key::Text(" Unsaved draft on A.".into()));
    let expected_draft = rt.state.memory.edit.text.clone();
    assert!(expected_draft.contains("Unsaved draft on A."));

    press_button(&mut rt, "memory-legacy-edit-claim-b");

    assert_eq!(rt.state.memory.cursor.as_deref(), Some("claim-a"));
    assert!(rt.state.memory.editing);
    assert_eq!(rt.state.memory.edit.text, expected_draft);
    assert_eq!(
        rt.state.memory.edit_base.as_ref().map(|r| r.id.as_str()),
        Some("claim-a")
    );
}

#[test]
fn quit_refuses_unsaved_memory_proposal_comment_through_real_view() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut file = migrated_file();
    file.proposals = vec![sample_proposal()];
    seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    click_key(&mut rt, "mprop-sample");
    press_button(&mut rt, "memory-comment-sample");
    click_key(&mut rt, "memory-comment-input");
    press_key(&mut rt, Key::Text("Keep this unsaved comment".into()));
    assert_eq!(rt.state.memory.comment.text, "Keep this unsaved comment");

    let mut closed = true;
    rt.update(|s, tx| {
        closed = window::request_close(s, tx);
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    assert!(!closed, "quit must be refused with an unsaved comment");
    assert!(!window::close_accepted());
    assert_eq!(rt.state.memory.comment.text, "Keep this unsaved comment");
    assert!(
        rt.elements()
            .iter()
            .any(|el| !el.exiting && el.role == "dialog"),
        "expected a close confirmation dialog"
    );
    window::reset_close_accepted();
}

#[test]
fn quit_refuses_unsaved_memory_claim_edit_through_real_view() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut claim = synthetic_record("claim-a", RecordType::Decision, "Workshop");
    claim.text = Some("Original claim text.".into());
    let mut file = migrated_file();
    file.records = vec![claim];
    seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    click_key(&mut rt, "mem-edit");
    press_key(&mut rt, Key::Text(" Unsaved edit.".into()));
    let draft = rt.state.memory.edit.text.clone();
    assert!(draft.contains("Unsaved edit."));

    let mut closed = true;
    rt.update(|s, tx| {
        closed = window::request_close(s, tx);
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    assert!(!closed, "quit must be refused with an unsaved claim edit");
    assert!(!window::close_accepted());
    assert_eq!(rt.state.memory.edit.text, draft);
    assert!(
        rt.elements()
            .iter()
            .any(|el| !el.exiting && el.role == "dialog"),
        "expected a close confirmation dialog"
    );
    window::reset_close_accepted();
}
