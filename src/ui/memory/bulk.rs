use super::*;
use crate::ui::ToastKind;
use crate::ui::kit::tokens::{Radius, corner};
use crate::ui::widgets::ButtonDisabled;
use sidenote::core::memory::ProposalStatus;

pub(super) const CONFIRM_YES: &str = "memory-bulk-confirm-yes";
pub(super) const CONFIRM_NO: &str = "memory-bulk-confirm-no";

#[derive(Clone)]
pub struct Request {
    pub(super) accept: bool,
    pub(super) items: Vec<PendingProposal>,
    pub(super) label: String,
    pub(super) staying: usize,
    pub(super) from_key: bool,
}

pub struct BulkDone {
    accept: bool,
    ok: usize,
    succeeded: Vec<String>,
    failed: Vec<(String, String)>,
    undo: Vec<(String, String)>,
    export_error: Option<String>,
}

pub struct UndoDone {
    restored: usize,
    remaining: Vec<(String, String)>,
    reason: Option<String>,
    export_error: Option<String>,
}

pub(super) fn acceptable(m: &MemState, pp: &PendingProposal) -> bool {
    let pr = &pp.proposal;
    matches!(pr.op, ProposalOp::Add | ProposalOp::Confirm)
        && !unapplied_comment(pp)
        && match &pr.target_id {
            None => pr.op == ProposalOp::Add,
            Some(id) => {
                m.records.iter().find(|r| &r.id == id).is_some_and(|r| {
                    r.status == RecordStatus::Active && pr.matches_target_version(r)
                })
            }
        }
}

pub(super) fn keys_ok(m: &MemState) -> bool {
    !m.bulk_busy && !m.panel && !m.editing && !m.typing() && m.comment_for.is_none()
}

fn needs_ask(accept: bool, count: usize, from_key: bool) -> bool {
    (accept && from_key) || (!accept && count > 1)
}

fn begin_state(m: &mut MemState, req: Request) -> Option<(bool, Vec<PendingProposal>)> {
    if m.bulk_busy || req.items.is_empty() {
        return None;
    }
    if needs_ask(req.accept, req.items.len(), req.from_key) {
        m.bulk_ask = Some(req);
        return None;
    }
    Some((req.accept, req.items))
}

fn message(error: &std::io::Error) -> String {
    sidenote::core::validation_message(error)
        .unwrap_or("This proposal changed and needs another look.")
        .to_string()
}

#[cfg(test)]
fn run_batch(
    store: &MemoryStore,
    accept: bool,
    items: &[PendingProposal],
) -> (usize, Vec<(String, String)>) {
    let done = run_batch_commit(store, accept, items);
    (done.ok, done.failed)
}

fn run_batch_commit(store: &MemoryStore, accept: bool, items: &[PendingProposal]) -> BulkDone {
    let (mut ok, mut succeeded, mut failed, mut undo, mut export_error) =
        (0, Vec::new(), Vec::new(), Vec::new(), None);
    for pp in items {
        let res = if accept {
            store.accept_shown_commit(pp, AcceptChoice::Shown)
        } else {
            store.reject_proposal_commit(&pp.proposal.id)
        };
        match res {
            Ok(out) => {
                ok += 1;
                succeeded.push(pp.proposal.id.clone());
                undo.extend(out.undo);
                export_error = export_error.or_else(|| out.export_error.map(|e| message(&e)));
            }
            Err(e) => failed.push((pp.proposal.id.clone(), message(&e))),
        }
    }
    BulkDone {
        accept,
        ok,
        succeeded,
        failed,
        undo,
        export_error,
    }
}

/// The items this batch decided. A failed item may have an older decision that is not ours to undo.
#[cfg(test)]
fn decided(items: &[PendingProposal], failed: &[(String, String)]) -> Vec<String> {
    items
        .iter()
        .map(|pp| pp.proposal.id.clone())
        .filter(|id| !failed.iter().any(|(other, _)| other == id))
        .collect()
}

/// Our decisions, oldest first. The store does not keep its events in time order.
#[cfg(test)]
fn undo_for(events: &[MemoryEvent], ids: &[String]) -> Vec<(String, String)> {
    let wanted: std::collections::BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    let mut found: Vec<(String, String)> = events
        .iter()
        .filter(|e| e.undone_at.is_none() && e.undo.is_some())
        .filter(|e| {
            e.proposal_id
                .as_deref()
                .is_some_and(|id| wanted.contains(id))
        })
        .map(|e| (e.record_id.clone(), e.at.clone()))
        .collect();
    found.sort_by_key(|(_, at)| DateTime::parse_from_rfc3339(at).ok());
    found
}

fn run_undo(store: &MemoryStore, undo: &[(String, String)]) -> UndoDone {
    let mut restored = 0;
    let mut export_error = None;
    for index in (0..undo.len()).rev() {
        let (record, at) = &undo[index];
        match store.undo_event_commit(record, at) {
            Ok(err) => {
                restored += 1;
                if export_error.is_none()
                    && let Some(err) = err
                {
                    export_error = Some(message(&err));
                }
            }
            Err(error) => {
                return UndoDone {
                    restored,
                    remaining: undo[..=index].to_vec(),
                    reason: Some(message(&error)),
                    export_error,
                };
            }
        }
    }
    UndoDone {
        restored,
        remaining: Vec::new(),
        reason: None,
        export_error,
    }
}

/// Makes `undo` the decision Undo acts on. A bulk toast, shown or still queued, loses its own Undo.
pub(super) fn remember(m: &mut MemState, undo: Option<(String, String)>) {
    m.last_decision = undo.into_iter().collect();
    m.bulk_toast_action = false;
    if let Some((_, _, keep_undo)) = m.bulk_pending_toast.as_mut() {
        *keep_undo = false;
    }
}

pub(super) fn note_set(
    s: &State,
    note: &str,
    after: Option<&str>,
) -> (Vec<PendingProposal>, usize, String) {
    let m = &s.memory;
    let waiting = deck::ordered(layout::proposals(m, m.kind), &s.meetings);
    let in_note = waiting.iter().filter(|pp| deck::note(pp) == note).count();
    let start = match after {
        None => 0,
        Some(id) => waiting
            .iter()
            .position(|pp| pp.proposal.id == id)
            .map_or(waiting.len(), |at| at + 1),
    };
    let items: Vec<PendingProposal> = waiting[start..]
        .iter()
        .filter(|pp| deck::note(pp) == note && acceptable(m, pp))
        .map(|pp| (*pp).clone())
        .collect();
    let staying = in_note - items.len();
    (
        items,
        staying,
        deck::note_title_in(&s.meetings, note).to_string(),
    )
}

pub(super) fn shift_a(s: &mut State, tx: &mut Tx, note: &str, after: Option<&str>) -> bool {
    if !keys_ok(&s.memory) {
        return false;
    }
    let (items, staying, label) = note_set(s, note, after);
    if items.is_empty() {
        return false;
    }
    s.bulk_begin(
        tx,
        Request {
            accept: true,
            items,
            label,
            staying,
            from_key: true,
        },
    );
    true
}

pub(super) fn action_button(
    text: String,
    key: &str,
    primary: bool,
    busy: bool,
    req: Request,
    p: Palette,
) -> El {
    button(text, key, primary, p)
        .button_disabled(busy)
        .on_press(move |s: &mut State, tx: &mut Tx| s.bulk_begin(tx, req.clone()))
}

/// Drops a waiting question once any of its items was decided elsewhere, so its number stays true.
pub(super) fn drop_stale_ask(m: &mut MemState) {
    let stale = m.bulk_ask.as_ref().is_some_and(|ask| {
        ask.items.iter().any(|item| {
            !m.proposals.iter().any(|pp| {
                pp.proposal.id == item.proposal.id && pp.status == ProposalStatus::Pending
            })
        })
    });
    if stale {
        m.bulk_ask = None;
    }
}

pub(super) fn bar(s: &State, p: Palette) -> Option<El> {
    let ask = s.memory.bulk_ask.as_ref()?;
    let verb = if ask.accept { "Accept" } else { "Dismiss" };
    let mut text = format!(
        "{verb} {} from {}?",
        plural(ask.items.len(), "fact", "facts"),
        ask.label
    );
    if ask.staying > 0 {
        let stays = if ask.staying == 1 {
            "fact stays"
        } else {
            "facts stay"
        };
        text.push_str(&format!(" {} {stays} in the queue.", ask.staying));
    }
    let bar = row()
        .key("memory-bulk-confirm")
        .w_full()
        .gap(Space::X8)
        .items_center()
        .flex_wrap()
        .px(Space::X12)
        .py(Space::X8)
        .radius(corner(Radius::ROW))
        .fill(p.chip)
        .role("group")
        .label(text.clone())
        .child(roles::SMALL.wrap(text, p.ink).grow(1.0).min_w(Space::X0))
        .child(button("Cancel", CONFIRM_NO, false, p).on_press(|s: &mut State| s.bulk_cancel()))
        .child(
            button(format!("{verb} {}", ask.items.len()), CONFIRM_YES, true, p)
                .focus_ring(Space::X0, Space::X0, p.accent)
                .on_press(|s: &mut State| s.bulk_confirm_yes()),
        )
        .on_key(|s: &mut State, event: &KeyEvent, tx: &mut Tx| {
            if tx.key_repeat() {
                return false;
            }
            if event.key == Key::Escape {
                s.bulk_cancel();
                return true;
            }
            if event.key == Key::Enter && tx.focused() != Some(CONFIRM_NO) {
                s.bulk_confirm_yes();
                return true;
            }
            false
        });
    Some(col().w_full().px(Space::X12).child(bar))
}

impl State {
    pub(super) fn bulk_begin(&mut self, tx: &mut Tx, req: Request) {
        match begin_state(&mut self.memory, req) {
            Some((accept, items)) => self.bulk_launch(accept, items),
            None if self.memory.bulk_ask.is_some() => {
                tx.focus_when_shown(CONFIRM_YES, tx.focus_visible());
            }
            None => {}
        }
    }

    fn spawn_worker(
        &mut self,
        run: impl FnOnce(MemoryStore) -> crate::ui::Event + Send + 'static,
    ) -> bool {
        self.memory.bulk_busy = true;
        let store = self.memory_store();
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        match std::thread::Builder::new()
            .name("memory-bulk".into())
            .spawn(move || {
                let _ = events.send(run(store));
                if let Some(waker) = waker {
                    waker();
                }
            }) {
            Ok(_) => true,
            Err(_) => {
                self.memory.bulk_busy = false;
                self.memory.notice =
                    Some("Could not start the background worker. Try again in a moment.".into());
                false
            }
        }
    }

    pub(super) fn bulk_confirm_yes(&mut self) {
        if self.memory.bulk_busy || self.block_comment_change(None) {
            return;
        }
        if let Some(ask) = self.memory.bulk_ask.take() {
            self.bulk_launch(ask.accept, ask.items);
        }
    }

    pub(super) fn bulk_cancel(&mut self) {
        self.memory.bulk_ask = None;
    }

    fn bulk_launch(&mut self, accept: bool, items: Vec<PendingProposal>) {
        if self.memory.bulk_busy || items.is_empty() || self.block_comment_change(None) {
            return;
        }
        for pp in &items {
            self.cancel_rewrite(&pp.proposal.id);
        }
        self.spawn_worker(move |store| {
            crate::ui::Event::MemoryBulkDone(run_batch_commit(&store, accept, &items))
        });
    }

    pub fn memory_undo_last(&mut self) {
        if self.memory.bulk_busy
            || self.memory.last_decision.is_empty()
            || self.block_comment_change(None)
        {
            return;
        }
        let undo = std::mem::take(&mut self.memory.last_decision);
        let rollback = undo.clone();
        if !self
            .spawn_worker(move |store| crate::ui::Event::MemoryBulkUndone(run_undo(&store, &undo)))
        {
            self.memory.last_decision = rollback;
        } else if self.memory.bulk_toast_action {
            self.toast = None;
            self.memory.bulk_toast_action = false;
        }
    }

    pub fn bulk_finished(&mut self, mut done: BulkDone) {
        self.memory.bulk_busy = false;
        for id in &done.succeeded {
            self.memory.errors.remove(id);
        }
        for (id, error) in &done.failed {
            self.memory.errors.insert(id.clone(), error.clone());
        }
        let verb = if done.accept { "Accepted" } else { "Dismissed" };
        let mut text = format!("{verb} {}.", done.ok);
        if !done.failed.is_empty() {
            text.push_str(&format!(
                " {} changed and need another look.",
                done.failed.len()
            ));
        }
        let kind = if done.failed.is_empty() {
            ToastKind::Done
        } else {
            ToastKind::Problem
        };
        let with_undo = !done.undo.is_empty();
        if with_undo {
            self.memory.last_decision = std::mem::take(&mut done.undo);
        }
        if self.memory.bulk_toast_action {
            self.toast = None;
            self.memory.bulk_toast_action = false;
        }
        self.memory.bulk_pending_toast = Some((text, kind, with_undo));
        self.refresh_memory(false);
        if let Some(export_error) = done.export_error {
            self.memory.notice = Some(format!(
                "Decisions were saved, but updating company.md failed: {export_error}"
            ));
        }
    }

    pub fn bulk_undo_finished(&mut self, mut done: UndoDone) {
        self.memory.bulk_busy = false;
        let left = done.remaining.len();
        let (kind, text) = match &done.reason {
            None => (ToastKind::Done, format!("Restored {}.", done.restored)),
            Some(reason) => (
                ToastKind::Problem,
                format!(
                    "Restored {}. {left} could not be restored: {reason}",
                    done.restored
                ),
            ),
        };
        self.memory.last_decision = std::mem::take(&mut done.remaining);
        self.memory.bulk_pending_toast = Some((text, kind, left > 0));
        self.refresh_memory(false);
        if let Some(export_error) = done.export_error {
            self.memory.notice = Some(format!(
                "Undo was saved, but updating company.md failed: {export_error}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{self, theme};
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::memory::{MemoryFile, MigrationInfo};
    use std::{fs, path::Path};

    const SAVED_AT: &str = "2026-11-01T00:00:00Z";

    fn record(id: &str) -> MemoryRecord {
        serde_json::from_value(serde_json::json!({
            "id": id, "type": "decision", "text": "Synthetic saved fact",
            "project": "Workshop", "people": [], "sources": [],
            "first_seen": null, "last_confirmed": null, "status": "active",
            "basis": "source_supported", "supersedes": null,
            "updated_at": SAVED_AT, "source_fingerprint": "synthetic"
        }))
        .unwrap()
    }

    fn add(id: &str) -> PendingProposal {
        let mut pp = sample_proposal();
        pp.proposal.id = id.to_string();
        pp.proposal.op = ProposalOp::Add;
        pp.proposal.target_id = None;
        pp.proposal.text = format!("Synthetic fact {id}");
        pp.proposal.sources = Vec::new();
        pp.comment = None;
        pp.revision = None;
        pp
    }

    fn confirm(id: &str, target: Option<&str>, at: Option<&str>) -> PendingProposal {
        let mut pp = add(id);
        pp.proposal.op = ProposalOp::Confirm;
        pp.proposal.target_id = target.map(str::to_string);
        pp.proposal.target_updated_at = at.map(str::to_string);
        pp
    }

    #[test]
    fn accept_set_excludes_conflict_commented_and_stale() {
        let mut memory = MemState {
            migrated: true,
            records: vec![record("saved")],
            ..Default::default()
        };
        let mut conflict = confirm("conflict", Some("saved"), Some(SAVED_AT));
        conflict.proposal.op = ProposalOp::Supersede;
        let mut commented = add("commented");
        commented.comment = Some("Wording matters".into());
        let stale = confirm("stale", Some("saved"), Some("2026-10-01T00:00:00Z"));
        let missing = confirm("missing", Some("gone"), Some(SAVED_AT));
        let good_confirm = confirm("confirm", Some("saved"), Some(SAVED_AT));
        for pp in [
            add("add"),
            good_confirm,
            conflict,
            commented,
            stale,
            missing,
        ] {
            memory.proposals.push(pp);
        }
        let accepted: Vec<&str> = memory
            .proposals
            .iter()
            .filter(|pp| acceptable(&memory, pp))
            .map(|pp| pp.proposal.id.as_str())
            .collect();
        assert_eq!(accepted, ["add", "confirm"]);
    }

    fn write_store(root: &Path) -> MemoryStore {
        let proposals: Vec<PendingProposal> = (0..26).map(|i| add(&format!("p{i}"))).collect();
        let file = MemoryFile {
            schema_version: 1,
            records: Vec::new(),
            proposals,
            events: Vec::new(),
            migration: Some(MigrationInfo {
                version: 1,
                source_path: "synthetic".into(),
                fingerprint: "fixture".into(),
                accepted_at: SAVED_AT.into(),
            }),
        };
        let dir = root.join("memory");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("records.json"), serde_json::to_vec(&file).unwrap()).unwrap();
        MemoryStore::new(root.to_path_buf())
    }

    fn statuses(store: &MemoryStore) -> Vec<(String, ProposalStatus)> {
        store
            .load()
            .unwrap()
            .proposals
            .iter()
            .map(|pp| (pp.proposal.id.clone(), pp.status))
            .collect()
    }

    #[test]
    fn batch_accepts_24_leaves_2_changed_and_undo_restores() {
        let root = tempfile::tempdir().unwrap();
        let store = write_store(root.path());
        let shown: Vec<PendingProposal> = store.load().unwrap().proposals;
        let mut file = store.load().unwrap();
        file.proposals[0].proposal.text = "Changed underneath".into();
        file.proposals[1].proposal.text = "Changed underneath".into();
        fs::write(
            root.path().join("memory/records.json"),
            serde_json::to_vec(&file).unwrap(),
        )
        .unwrap();
        let (ok, failed) = run_batch(&store, true, &shown);
        assert_eq!(ok, 24);
        assert_eq!(
            failed.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["p0", "p1"]
        );
        let after = statuses(&store);
        assert_eq!(
            after
                .iter()
                .filter(|(_, status)| *status == ProposalStatus::Pending)
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["p0", "p1"]
        );
        let ids: Vec<String> = shown.iter().map(|pp| pp.proposal.id.clone()).collect();
        let undo = undo_for(&store.load().unwrap().events, &ids);
        assert_eq!(undo.len(), 24);
        let done = run_undo(&store, &undo);
        assert_eq!(done.restored, 24);
        assert!(done.remaining.is_empty() && done.reason.is_none());
        assert!(
            statuses(&store)
                .iter()
                .all(|(_, status)| *status == ProposalStatus::Pending)
        );
    }

    #[test]
    fn undo_refused_part_way_keeps_the_rest() {
        let root = tempfile::tempdir().unwrap();
        let store = write_store(root.path());
        let shown: Vec<PendingProposal> = store.load().unwrap().proposals;
        let (ok, failed) = run_batch(&store, true, &shown);
        assert_eq!((ok, failed.len()), (26, 0));
        let sixth = shown[5].proposal.id.as_str();
        store
            .edit_record(&format!("memory-{sixth}"), "Tampered synthetic fact")
            .unwrap();
        let ids: Vec<String> = shown.iter().map(|pp| pp.proposal.id.clone()).collect();
        let undo = undo_for(&store.load().unwrap().events, &ids);
        assert_eq!(undo.len(), 26);
        let done = run_undo(&store, &undo);
        assert_eq!(done.restored, 20);
        assert_eq!(done.remaining.len(), 6);
        assert!(
            done.reason
                .as_deref()
                .is_some_and(|reason| reason.contains("Memory changed"))
        );
        let after = statuses(&store);
        let pending: Vec<&str> = after
            .iter()
            .filter(|(_, status)| *status == ProposalStatus::Pending)
            .map(|(id, _)| id.as_str())
            .collect();
        assert_eq!(pending.len(), 20);
        assert!(!pending.contains(&sixth));
    }

    #[test]
    fn a_newer_decision_takes_undo_off_a_queued_bulk_toast() {
        let root = tempfile::tempdir().unwrap();
        let store = write_store(root.path());
        let mut memory = MemState {
            bulk_pending_toast: Some(("Accepted 3.".into(), ToastKind::Done, true)),
            ..Default::default()
        };
        let undo = store.reject_proposal_commit("p7").unwrap().undo;
        remember(&mut memory, undo);
        assert_eq!(
            memory.bulk_pending_toast,
            Some(("Accepted 3.".to_string(), ToastKind::Done, false))
        );
        assert_eq!(memory.last_decision.len(), 1);
    }

    #[test]
    fn undo_leaves_an_older_decision_on_a_failed_item() {
        let root = tempfile::tempdir().unwrap();
        let store = write_store(root.path());
        let shown: Vec<PendingProposal> = store.load().unwrap().proposals;
        store.reject_proposal("p0").unwrap();
        let (ok, failed) = run_batch(&store, true, &shown[..3]);
        assert_eq!((ok, failed.len()), (2, 1));
        let ids = decided(&shown[..3], &failed);
        let undo = undo_for(&store.load().unwrap().events, &ids);
        assert_eq!(run_undo(&store, &undo).restored, 2);
        assert_eq!(statuses(&store)[0], ("p0".into(), ProposalStatus::Rejected));
    }

    #[test]
    fn a_question_closes_when_one_of_its_items_is_gone() {
        let mut memory = MemState {
            proposals: vec![add("p0"), add("p1")],
            ..Default::default()
        };
        memory.bulk_ask = Some(Request {
            accept: false,
            items: memory.proposals.clone(),
            label: "Synthetic note".into(),
            staying: 0,
            from_key: false,
        });
        drop_stale_ask(&mut memory);
        assert!(memory.bulk_ask.is_some());
        memory.proposals.pop();
        drop_stale_ask(&mut memory);
        assert!(memory.bulk_ask.is_none());
    }

    #[test]
    fn dismissal_writes_undo_data() {
        let root = tempfile::tempdir().unwrap();
        let store = write_store(root.path());
        let shown: Vec<PendingProposal> = store.load().unwrap().proposals;
        let (ok, failed) = run_batch(&store, false, &shown[..1]);
        assert_eq!((ok, failed.len()), (1, 0));
        let ids = vec![shown[0].proposal.id.clone()];
        let undo = undo_for(&store.load().unwrap().events, &ids);
        assert_eq!(undo.len(), 1);
        let done = run_undo(&store, &undo);
        assert_eq!(done.restored, 1);
        assert_eq!(statuses(&store)[0].1, ProposalStatus::Pending);
    }

    #[test]
    fn ask_rules_and_keys_guard() {
        assert!(needs_ask(true, 1, true));
        assert!(needs_ask(false, 2, false));
        assert!(!needs_ask(false, 1, false));
        assert!(!needs_ask(true, 5, false));
        let mut memory = MemState {
            migrated: true,
            ..Default::default()
        };
        let outcome = begin_state(
            &mut memory,
            Request {
                accept: false,
                items: vec![add("p0"), add("p1")],
                label: "Synthetic note".into(),
                staying: 0,
                from_key: false,
            },
        );
        assert!(outcome.is_none() && memory.bulk_ask.is_some());
        assert_eq!(memory.bulk_ask.as_ref().unwrap().items.len(), 2);
        assert!(keys_ok(&memory));
        let mut typing = MemState {
            migrated: true,
            ..Default::default()
        };
        typing.search.focused = true;
        assert!(!keys_ok(&typing));
        let mut commenting = MemState {
            migrated: true,
            comment_for: Some("p0".into()),
            ..Default::default()
        };
        assert!(!keys_ok(&commenting));
        commenting.bulk_busy = true;
        assert!(!keys_ok(&commenting));
    }

    #[test]
    fn keys_do_nothing_while_typing() {
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.go_home();
        state.sidebar_open.set(true);
        state.config.features.memory = true;
        state.memory_open = true;
        state.store.root = root.path().to_path_buf();
        state.memory.migrated = true;
        state.memory.tab = Tab::Review;
        state.memory.proposals = vec![add("p0"), add("p1"), add("p2")];
        state.memory.last_decision = vec![("memory-p9".into(), "2026-11-01T00:00:00Z".into())];
        state.app_w.set(1320.0);
        let mut rt = Runtime::with_text(
            state,
            ui::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(ui::on_key);
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|_, tx| tx.focus("mem-search", true));
        rt.frame(0.0);
        rt.key(Key::Text("z".into()).into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.state.memory.bulk_busy);
        assert_eq!(rt.state.memory.last_decision.len(), 1);
        assert!(rt.state.memory.bulk_ask.is_none());
    }

    #[test]
    fn bulk_confirm_yes_guards_while_busy() {
        let mut state = ui::State::new();
        state.memory.bulk_busy = true;
        state.memory.bulk_ask = Some(Request {
            accept: true,
            items: vec![add("p0")],
            label: "Standup".into(),
            staying: 0,
            from_key: true,
        });
        state.bulk_confirm_yes();
        assert!(state.memory.bulk_ask.is_some());
        state.memory.bulk_busy = false;
        state.bulk_finished(BulkDone {
            accept: true,
            ok: 1,
            succeeded: vec!["p0".into()],
            failed: Vec::new(),
            undo: vec![("memory-p0".into(), SAVED_AT.into())],
            export_error: Some("disk full".into()),
        });
        assert!(
            state
                .memory
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("disk full"))
        );
    }

    #[cfg(feature = "tear-model")]
    mod tear_model {
        use super::*;
        use std::collections::BTreeSet;
        use tear_pbt::prelude::*;

        #[derive(Clone, Copy, Debug)]
        enum Act {
            Accept(u32),
            Dismiss(u32),
            AcceptPair(u32),
            DismissPair(u32),
            Undo,
            EmptyAccept,
            AskDismiss,
            ConfirmAsk,
            CancelAsk,
            RefreshAsk,
        }

        struct Fx {
            _root: tempfile::TempDir,
            store: MemoryStore,
            shown: Vec<PendingProposal>,
            mem: MemState,
            last_decided: Vec<String>,
        }

        fn fx() -> Fx {
            let root = tempfile::tempdir().unwrap();
            let store = write_store(root.path());
            let shown: Vec<PendingProposal> = store.load().unwrap().proposals[..3].to_vec();
            let mem = MemState {
                proposals: shown.clone(),
                ..Default::default()
            };
            Fx {
                _root: root,
                store,
                shown,
                mem,
                last_decided: Vec::new(),
            }
        }

        fn status_of(rows: &[(String, ProposalStatus)], id: &str) -> ProposalStatus {
            rows.iter()
                .find(|(row_id, _)| row_id == id)
                .map(|(_, status)| *status)
                .unwrap_or_else(|| panic!("missing proposal {id}"))
        }

        fn reload(fx: &mut Fx) {
            fx.mem.proposals = fx.store.load().unwrap().proposals;
        }

        fn batch(fx: &mut Fx, accept: bool, items: &[PendingProposal], step: usize) {
            let before = statuses(&fx.store);
            let (ok, failed) = run_batch(&fx.store, accept, items);
            let after = statuses(&fx.store);
            prop_assert_eq!(ok + failed.len(), items.len(), "batch-count step {step}");
            let selected: BTreeSet<String> =
                items.iter().map(|pp| pp.proposal.id.clone()).collect();
            for (id, status) in &before {
                if !selected.contains(id) {
                    prop_assert_eq!(
                        status_of(&after, id),
                        *status,
                        "outside-selection-untouched step {step}: {id}"
                    );
                }
            }
            for (id, _) in &failed {
                prop_assert_eq!(
                    status_of(&after, id),
                    status_of(&before, id),
                    "failed-item-unchanged step {step}: {id}"
                );
            }
            let ids = decided(items, &failed);
            for (id, _) in &failed {
                prop_assert!(
                    !ids.contains(id),
                    "decided-excludes-failed step {step}: {id}"
                );
            }
            let changed: Vec<String> = ids
                .iter()
                .filter(|id| {
                    status_of(&before, id) == ProposalStatus::Pending
                        && status_of(&after, id) != ProposalStatus::Pending
                })
                .cloned()
                .collect();
            prop_assert_eq!(&changed, &ids, "decided-changed step {step}");
            let undo = undo_for(&fx.store.load().unwrap().events, &ids);
            prop_assert_eq!(undo.len(), ids.len(), "undo-count step {step}");
            if !undo.is_empty() {
                let count = undo.len();
                prop_assert_eq!(count, changed.len(), "undo-matches-batch step {step}");
                fx.mem.last_decision = undo;
                fx.last_decided = changed;
            }
            reload(fx);
        }

        fn undo(fx: &mut Fx, step: usize) {
            let before = statuses(&fx.store);
            let had = std::mem::take(&mut fx.mem.last_decision);
            let expected = if had.is_empty() {
                Vec::new()
            } else {
                fx.last_decided.clone()
            };
            let done = run_undo(&fx.store, &had);
            let after = statuses(&fx.store);
            prop_assert_eq!(done.restored, had.len(), "undo-restored-count step {step}");
            prop_assert!(
                done.reason.is_none(),
                "undo-succeeds step {step}: {:?}",
                done.reason
            );
            let restored: BTreeSet<String> = after
                .iter()
                .filter(|(id, status)| {
                    *status == ProposalStatus::Pending
                        && status_of(&before, id) != ProposalStatus::Pending
                })
                .map(|(id, _)| id.clone())
                .collect();
            let wanted: BTreeSet<String> = expected.iter().cloned().collect();
            prop_assert_eq!(&restored, &wanted, "undo-restores-exactly step {step}");
            for (id, status) in &before {
                if !wanted.contains(id) {
                    prop_assert_eq!(
                        status_of(&after, id),
                        *status,
                        "undo-outside-batch-untouched step {step}: {id}"
                    );
                }
            }
            fx.mem.last_decision = done.remaining.clone();
            if done.remaining.is_empty() {
                fx.last_decided.clear();
            }
            reload(fx);
        }

        fn apply(fx: &mut Fx, act: Act, step: usize) {
            match act {
                Act::Accept(i) => batch(fx, true, &[fx.shown[i as usize % 3].clone()], step),
                Act::Dismiss(i) => batch(fx, false, &[fx.shown[i as usize % 3].clone()], step),
                Act::AcceptPair(i) => {
                    let at = i as usize % 3;
                    let items = vec![fx.shown[at].clone(), fx.shown[(at + 1) % 3].clone()];
                    batch(fx, true, &items, step);
                }
                Act::DismissPair(i) => {
                    let at = i as usize % 3;
                    let items = vec![fx.shown[at].clone(), fx.shown[(at + 1) % 3].clone()];
                    batch(fx, false, &items, step);
                }
                Act::Undo => undo(fx, step),
                Act::EmptyAccept => {
                    let before = statuses(&fx.store);
                    let (ok, failed) = run_batch(&fx.store, true, &[]);
                    prop_assert_eq!((ok, failed.len()), (0, 0), "empty-batch step {step}");
                    prop_assert_eq!(statuses(&fx.store), before, "empty-untouched step {step}");
                }
                Act::AskDismiss => {
                    let before = statuses(&fx.store);
                    let items = fx.shown[..2].to_vec();
                    let outcome = begin_state(
                        &mut fx.mem,
                        Request {
                            accept: false,
                            items,
                            label: "Synthetic note".into(),
                            staying: 0,
                            from_key: false,
                        },
                    );
                    prop_assert!(outcome.is_none(), "ask-not-launched step {step}");
                    prop_assert!(fx.mem.bulk_ask.is_some(), "ask-shown step {step}");
                    prop_assert_eq!(statuses(&fx.store), before, "ask-untouched step {step}");
                }
                Act::ConfirmAsk => {
                    if let Some(ask) = fx.mem.bulk_ask.take() {
                        let items = ask.items.clone();
                        batch(fx, ask.accept, &items, step);
                    }
                }
                Act::CancelAsk => {
                    let before = statuses(&fx.store);
                    fx.mem.bulk_ask = None;
                    prop_assert_eq!(statuses(&fx.store), before, "cancel-untouched step {step}");
                }
                Act::RefreshAsk => {
                    reload(fx);
                    drop_stale_ask(&mut fx.mem);
                }
            }
        }

        fn check(fx: &Fx, step: usize) {
            let rows = statuses(&fx.store);
            prop_assert_eq!(rows.len(), 26, "proposal-count step {step}");
            let mut ids: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
            ids.sort();
            let expected: Vec<String> = (0..26).map(|i| format!("p{i}")).collect();
            let mut wanted = expected.clone();
            wanted.sort();
            prop_assert_eq!(ids, wanted, "proposal-ids step {step}");
            prop_assert_eq!(
                fx.mem.last_decision.len(),
                fx.last_decided.len(),
                "last-decision-size step {step}"
            );
            if let Some(ask) = &fx.mem.bulk_ask {
                prop_assert_eq!(ask.items.len(), 2, "ask-size step {step}");
            }
        }

        #[test]
        fn memory_bulk_tear_model() {
            let act = r#gen::one_of([
                r#gen::u32_range(0..=2).map(Act::Accept),
                r#gen::u32_range(0..=2).map(Act::Dismiss),
                r#gen::u32_range(0..=2).map(Act::AcceptPair),
                r#gen::u32_range(0..=2).map(Act::DismissPair),
                r#gen::constant(Act::Undo),
                r#gen::constant(Act::EmptyAccept),
                r#gen::constant(Act::AskDismiss),
                r#gen::constant(Act::ConfirmAsk),
                r#gen::constant(Act::CancelAsk),
                r#gen::constant(Act::RefreshAsk),
            ]);
            let sequences = r#gen::vec(act, 0..=12);
            property(sequences, |cx, acts| {
                cx.collect(match acts.len() {
                    0..=4 => "short",
                    5..=9 => "medium",
                    _ => "long",
                });
                let mut fx = fx();
                check(&fx, 0);
                for (index, act) in acts.iter().enumerate() {
                    apply(&mut fx, *act, index + 1);
                    check(&fx, index + 1);
                }
            })
            .seed(42)
            .runs(48)
            .max_shrink_trials(400)
            .check();
        }
    }
}
