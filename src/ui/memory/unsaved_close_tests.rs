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
        self.snapshot_loaded = true;
        self.layout_choice = layout::LayoutChoice::List;
        self.cursor = Some(id.into());
        self.panel = true;
        self.comment_for = Some(id.into());
        self.comment = TextEdit::new(text);
    }

    pub(in crate::ui) fn set_unsaved_edit_for_test(&mut self, id: &str, saved: &str, draft: &str) {
        let mut record = synthetic_record(id, RecordType::Decision, "Workshop");
        record.text = Some(saved.into());
        self.snapshot_loaded = true;
        self.layout_choice = layout::LayoutChoice::List;
        self.records = vec![record.clone()];
        self.cursor = Some(id.into());
        self.panel = true;
        self.editing = true;
        self.edit_base = Some(record);
        self.edit = TextEdit::new(draft);
    }

    pub(in crate::ui) fn close_guard_open_for_test(&self) -> bool {
        self.close_guard.open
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
    while rt.state.memory.refresh_pending
        || rt.state.memory.preview_running
        || rt.state.edit_busy
        || rt.state.memory.close_guard.saving
    {
        let event = rt.state.events_rx.recv().unwrap();
        rt.update(|s, _| s.apply_event(event));
    }
    rt.frame(0.0);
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

fn request_close_now(rt: &mut Runtime<State>) -> bool {
    let mut closed = true;
    rt.update(|s, tx| {
        closed = window::request_close(s, tx);
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    closed
}

fn dialog_open(rt: &Runtime<State>) -> bool {
    rt.elements()
        .iter()
        .any(|el| !el.exiting && el.key.as_deref() == Some("memory-close-dialog"))
}

fn has_dialog_alert(rt: &Runtime<State>, needle: &str) -> bool {
    rt.elements().iter().any(|el| {
        !el.exiting
            && el.role == "alert"
            && el.path.split('/').any(|key| key == "memory-close-dialog")
            && el.text.as_deref().is_some_and(|text| text.contains(needle))
    })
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
    rt.update(|s, _| s.set_memory_view(Tab::All));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("memory-legacy-edit-claim-b").is_some());

    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    assert!(rt.state.memory.editing);
    assert_eq!(rt.state.memory.cursor.as_deref(), Some("claim-a"));

    click_key(&mut rt, "mem-edit");
    press_key(&mut rt, Key::Text(" Unsaved draft on A.".into()));
    let expected_draft = rt.state.memory.edit.text.clone();
    assert!(expected_draft.contains("Unsaved draft on A."));
    let generation_before = rt.state.memory.editor_generation;

    press_button(&mut rt, "memory-legacy-edit-claim-b");

    assert_eq!(rt.state.memory.cursor.as_deref(), Some("claim-a"));
    assert!(rt.state.memory.editing);
    assert_eq!(rt.state.memory.edit.text, expected_draft);
    assert_eq!(
        rt.state.memory.edit_base.as_ref().map(|r| r.id.as_str()),
        Some("claim-a")
    );
    assert_eq!(rt.state.memory.editor_generation, generation_before);

    press_button(&mut rt, "mem-edit-cancel");
    assert!(!rt.state.memory.editing);

    press_button(&mut rt, "memory-legacy-edit-claim-b");
    assert_eq!(rt.state.memory.cursor.as_deref(), Some("claim-b"));
    assert!(rt.state.memory.editing);
    assert_eq!(rt.state.memory.edit.text, "Original claim B wording.");
}

#[test]
fn quit_refuses_unsaved_memory_proposal_comment_through_real_view() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut file = migrated_file();
    let mut proposal = sample_proposal();
    proposal.proposal.sources.clear();
    file.proposals = vec![proposal];
    let store = seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    click_key(&mut rt, "mprop-sample");
    press_button(&mut rt, "memory-comment-sample");
    click_key(&mut rt, "memory-comment-input");
    press_key(&mut rt, Key::Text("Keep this unsaved comment".into()));
    assert_eq!(rt.state.memory.comment.text, "Keep this unsaved comment");

    assert!(!request_close_now(&mut rt));
    assert!(!window::close_accepted());
    assert_eq!(rt.state.memory.comment.text, "Keep this unsaved comment");
    assert!(dialog_open(&rt));
    assert!(rt.find("memory-close-save").is_some());
    assert!(rt.find("memory-close-discard").is_some());
    assert!(rt.find("memory-close-stay").is_some());

    press_button(&mut rt, "memory-close-stay");
    assert!(!dialog_open(&rt));
    assert!(!window::close_accepted());
    assert_eq!(rt.state.memory.comment.text, "Keep this unsaved comment");

    assert!(!request_close_now(&mut rt));
    assert!(dialog_open(&rt));
    press_button(&mut rt, "memory-close-save");
    wait_memory(&mut rt);

    assert!(window::close_accepted());
    assert!(!dialog_open(&rt));
    let saved = store.load().unwrap();
    assert_eq!(
        saved.proposals[0].comment.as_deref(),
        Some("Keep this unsaved comment")
    );
    window::reset_close_accepted();
}

#[test]
fn quit_discard_drops_unsaved_memory_proposal_comment_without_writing() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut file = migrated_file();
    let mut proposal = sample_proposal();
    proposal.proposal.sources.clear();
    file.proposals = vec![proposal];
    let store = seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    click_key(&mut rt, "mprop-sample");
    press_button(&mut rt, "memory-comment-sample");
    click_key(&mut rt, "memory-comment-input");
    press_key(&mut rt, Key::Text("Discardable comment".into()));

    assert!(!request_close_now(&mut rt));
    assert!(dialog_open(&rt));
    press_button(&mut rt, "memory-close-discard");

    assert!(window::close_accepted());
    assert!(rt.state.memory.comment_for.is_none());
    let saved = store.load().unwrap();
    assert_eq!(saved.proposals[0].comment, None);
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
    let store = seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    press_button(&mut rt, "memory-view-Accepted");
    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    click_key(&mut rt, "mem-edit");
    press_key(&mut rt, Key::Text(" Unsaved edit.".into()));
    let draft = rt.state.memory.edit.text.clone();
    assert!(draft.contains("Unsaved edit."));

    assert!(!request_close_now(&mut rt));
    assert!(!window::close_accepted());
    assert_eq!(rt.state.memory.edit.text, draft);
    assert!(dialog_open(&rt));

    press_button(&mut rt, "memory-close-stay");
    assert!(!dialog_open(&rt));
    assert_eq!(rt.state.memory.edit.text, draft);

    assert!(!request_close_now(&mut rt));
    press_button(&mut rt, "memory-close-save");
    wait_memory(&mut rt);

    assert!(window::close_accepted());
    let saved = store.load().unwrap();
    assert_eq!(saved.records[0].text.as_deref(), Some(draft.as_str()));
    window::reset_close_accepted();
}

#[test]
fn quit_discard_drops_unsaved_memory_claim_edit_without_writing() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut claim = synthetic_record("claim-a", RecordType::Decision, "Workshop");
    claim.text = Some("Original claim text.".into());
    let mut file = migrated_file();
    file.records = vec![claim];
    let store = seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    press_button(&mut rt, "memory-view-Accepted");
    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    click_key(&mut rt, "mem-edit");
    press_key(&mut rt, Key::Text(" Discardable edit.".into()));

    assert!(!request_close_now(&mut rt));
    assert!(dialog_open(&rt));
    press_button(&mut rt, "memory-close-discard");

    assert!(window::close_accepted());
    assert!(!rt.state.memory.editing);
    let saved = store.load().unwrap();
    assert_eq!(
        saved.records[0].text.as_deref(),
        Some("Original claim text.")
    );
    window::reset_close_accepted();
}

#[test]
fn quit_from_home_reveals_memory_and_keeps_unsaved_comment() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut file = migrated_file();
    let mut proposal = sample_proposal();
    proposal.proposal.sources.clear();
    file.proposals = vec![proposal];
    seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    click_key(&mut rt, "mprop-sample");
    press_button(&mut rt, "memory-comment-sample");
    click_key(&mut rt, "memory-comment-input");
    press_key(&mut rt, Key::Text("Draft kept across home".into()));
    click_key(&mut rt, "nav-home");
    assert!(!rt.state.on_memory());

    assert!(!request_close_now(&mut rt));
    assert!(rt.state.on_memory());
    assert!(dialog_open(&rt));
    assert_eq!(rt.state.memory.comment.text, "Draft kept across home");
    window::reset_close_accepted();
}

#[test]
fn quit_save_failure_keeps_dialog_open_and_preserves_text() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut claim = synthetic_record("claim-a", RecordType::Decision, "Workshop");
    claim.text = Some("Original claim text.".into());
    let mut proposal = sample_proposal();
    proposal.proposal.sources.clear();
    proposal.comment = Some("Existing saved comment".into());
    let mut file = migrated_file();
    file.records = vec![claim];
    file.proposals = vec![proposal];
    seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    press_button(&mut rt, "memory-view-Accepted");
    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    rt.update(|s, _| s.memory.edit = TextEdit::new("   "));
    rt.frame(0.0);

    assert!(!request_close_now(&mut rt));
    assert!(dialog_open(&rt));
    press_button(&mut rt, "memory-close-save");
    assert!(!window::close_accepted());
    assert!(dialog_open(&rt));
    assert_eq!(rt.state.memory.edit.text, "   ");
    assert!(has_dialog_alert(&rt, "A claim needs some text."));

    press_button(&mut rt, "memory-close-stay");
    press_button(&mut rt, "mem-edit-cancel");

    press_button(&mut rt, "memory-view-Pending");
    click_key(&mut rt, "mprop-sample");
    press_button(&mut rt, "memory-comment-sample");
    rt.update(|s, _| s.memory.comment = TextEdit::new("   "));
    rt.frame(0.0);

    assert!(!request_close_now(&mut rt));
    assert!(dialog_open(&rt));
    press_button(&mut rt, "memory-close-save");
    wait_memory(&mut rt);

    assert!(!window::close_accepted());
    assert!(dialog_open(&rt));
    assert_eq!(rt.state.memory.comment.text, "   ");
    assert!(has_dialog_alert(
        &rt,
        "Write a comment of up to 4000 characters"
    ));
    window::reset_close_accepted();
}

#[test]
fn quit_allows_closing_when_editor_is_open_without_changes() {
    window::reset_close_accepted();
    let root = tempfile::tempdir().unwrap();
    let mut claim = synthetic_record("claim-a", RecordType::Decision, "Workshop");
    claim.text = Some("Unchanged claim text.".into());
    let mut file = migrated_file();
    file.records = vec![claim];
    seed_memory(root.path(), &file);

    let mut rt = open_memory_fixture(root.path());
    press_button(&mut rt, "memory-view-Accepted");
    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    assert!(rt.state.memory.editing);

    assert!(request_close_now(&mut rt));
    assert!(window::close_accepted());
    assert!(!dialog_open(&rt));
    window::reset_close_accepted();
}

const CLAIM_DRAFT: &str = "Northwind ships on Friday.";

fn ready_fixture(root: &Path) -> Runtime<State> {
    window::reset_close_accepted();
    crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
    let mut rt = open_memory_fixture(root);
    rt.update(|s, _| s.updates.status.phase = sidenote::updates::Phase::Ready);
    assert_eq!(rt.state.install_blocker(), None);
    rt
}

fn ready_with_claim_draft(root: &Path) -> (Runtime<State>, MemoryStore) {
    let mut claim = synthetic_record("claim-a", RecordType::Decision, "Workshop");
    claim.text = Some("Original claim text.".into());
    let mut file = migrated_file();
    file.records = vec![claim];
    let store = seed_memory(root, &file);
    let mut rt = ready_fixture(root);
    press_button(&mut rt, "memory-view-Accepted");
    click_key(&mut rt, "mrow-claim-a");
    press_button(&mut rt, "mem-edit");
    rt.update(|s, _| s.memory.edit = TextEdit::new(CLAIM_DRAFT));
    rt.frame(0.0);
    (rt, store)
}

fn saved_claim(store: &MemoryStore) -> Option<String> {
    store.load().unwrap().records[0].text.clone()
}

/// Asks for an install. The receiver gets a message once the stand-in installer runs and
/// disconnects once the install is dropped.
fn start_install(rt: &mut Runtime<State>) -> std::sync::mpsc::Receiver<()> {
    let (started, installer) = std::sync::mpsc::channel();
    rt.update(|s, _| {
        let _ = s.install_update_with(move |_| {
            let _ = started.send(());
            Err("Stand-in installer".into())
        });
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    installer
}

fn installed(installer: &std::sync::mpsc::Receiver<()>) -> bool {
    use std::sync::mpsc::RecvTimeoutError;
    match installer.recv_timeout(std::time::Duration::from_secs(60)) {
        Ok(()) => true,
        Err(RecvTimeoutError::Disconnected) => false,
        Err(RecvTimeoutError::Timeout) => panic!("the install is still waiting"),
    }
}

#[test]
fn installing_with_a_memory_edit_saves_or_discards_it_and_then_installs() {
    for (answer, kept) in [
        ("memory-close-save", CLAIM_DRAFT),
        ("memory-close-discard", "Original claim text."),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut rt, store) = ready_with_claim_draft(root.path());

        let installer = start_install(&mut rt);
        assert!(dialog_open(&rt));
        assert!(installer.try_recv().is_err());
        assert!(!rt.state.updates.applying);

        press_button(&mut rt, answer);
        wait_memory(&mut rt);
        assert!(installed(&installer), "{answer}");
        assert_eq!(saved_claim(&store).as_deref(), Some(kept));
        assert!(!window::close_accepted());
    }
}

#[test]
fn stay_cancels_the_install_and_a_later_close_only_closes() {
    let root = tempfile::tempdir().unwrap();
    let (mut rt, _) = ready_with_claim_draft(root.path());

    let installer = start_install(&mut rt);
    press_button(&mut rt, "memory-close-stay");
    assert!(!installed(&installer));
    assert_eq!(rt.state.memory.edit.text, CLAIM_DRAFT);

    let installer = start_install(&mut rt);
    assert!(!request_close_now(&mut rt));
    assert!(!installed(&installer));
    press_button(&mut rt, "memory-close-discard");
    assert!(window::close_accepted());
    assert!(!rt.state.updates.applying);
    window::reset_close_accepted();
}

#[test]
fn a_failed_memory_save_cancels_the_install_and_keeps_the_text() {
    let root = tempfile::tempdir().unwrap();
    let mut proposal = sample_proposal();
    proposal.proposal.sources.clear();
    proposal.comment = Some("Existing saved comment".into());
    let mut file = migrated_file();
    file.proposals = vec![proposal];
    seed_memory(root.path(), &file);
    let mut rt = ready_fixture(root.path());
    click_key(&mut rt, "mprop-sample");
    press_button(&mut rt, "memory-comment-sample");
    rt.update(|s, _| s.memory.comment = TextEdit::new("   "));
    rt.frame(0.0);

    let installer = start_install(&mut rt);
    press_button(&mut rt, "memory-close-save");
    wait_memory(&mut rt);
    assert!(!installed(&installer));
    assert!(dialog_open(&rt));
    assert_eq!(rt.state.memory.comment.text, "   ");

    press_button(&mut rt, "memory-close-discard");
    assert!(!dialog_open(&rt));
    assert!(!window::close_accepted());
    assert!(!rt.state.updates.applying);
}

#[test]
fn an_automatic_install_waits_for_unsaved_memory_text() {
    let root = tempfile::tempdir().unwrap();
    let (mut rt, store) = ready_with_claim_draft(root.path());
    rt.update(|s, _| s.go_home());

    for saving in [false, true] {
        let (answer, admitted) = std::sync::mpsc::channel();
        rt.update(|s, _| {
            s.memory.close_guard.saving = saving;
            s.apply_event(crate::ui::Event::InstallAsked(answer));
        });
        assert_eq!(admitted.try_recv(), Ok(false));
        assert!(!rt.state.on_memory());
        assert!(!rt.state.memory.close_guard.open);
        assert!(!rt.state.updates.applying);
        assert_eq!(rt.state.memory.edit.text, CLAIM_DRAFT);
        assert_eq!(saved_claim(&store).as_deref(), Some("Original claim text."));
    }
}
