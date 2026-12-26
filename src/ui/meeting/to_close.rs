//! Pending Memory proposals tied to a saved meeting.
use super::*;
use crate::ui::kit::tokens::{Elevation, Radius, Size, Space, corner, row_height};
use crate::ui::{icons, memory};
use rune::KeyEvent;
use sidenote::core::memory::{
    AcceptChoice, MemorySource, PendingProposal, ProposalOp, ProposalStatus,
};

const PANEL_LIMIT: usize = 3;
const BUTTON_SIZE: f32 = Space::X12 * 2.0;
const MARK_STROKE: f32 = 1.4;
const ICON_SIZE: f32 = 13.0;
#[cfg(test)]
const MORE_KEY: &str = "meeting-to-close-more";

#[derive(Clone)]
enum Target {
    Meeting(String),
    Person(String),
    Project { name: String, focus: &'static str },
}

impl Target {
    fn key_prefix(&self) -> &'static str {
        match self {
            Self::Meeting(_) => "meeting-to-close",
            Self::Person(_) => "person-to-close",
            Self::Project { .. } => "project-to-close",
        }
    }

    fn fallback_focus(&self) -> &'static str {
        match self {
            Self::Meeting(_) => "meeting-view",
            Self::Person(_) => "people-panel-close",
            Self::Project { focus, .. } => focus,
        }
    }
}

pub(super) fn source_matches_meeting(sources: &[MemorySource], meeting_id: &str) -> bool {
    let exact = format!("[[{meeting_id}]]");
    let timed = format!("[[{meeting_id}@");
    sources.iter().any(|src| {
        matches!(
            src,
            MemorySource::Meeting { reference }
                if reference == &exact || reference.starts_with(&timed)
        )
    })
}

fn person_name(s: &State, name: &str) -> String {
    s.people.affiliations.owner_name(name, &s.tasks.teams)
}

fn pending_for<'a>(s: &'a State, target: &Target) -> Vec<&'a PendingProposal> {
    if !s.config.features.memory {
        return Vec::new();
    }
    match target {
        Target::Meeting(meeting_id) => s
            .memory
            .proposals
            .iter()
            .filter(|pp| {
                pp.status == ProposalStatus::Pending
                    && source_matches_meeting(&pp.proposal.sources, meeting_id)
            })
            .collect(),
        Target::Person(name) => {
            let key = core::people::key(&person_name(s, name));
            if key.is_empty() {
                return Vec::new();
            }
            s.memory
                .proposals
                .iter()
                .filter(|pp| {
                    pp.status == ProposalStatus::Pending
                        && pp
                            .proposal
                            .people
                            .iter()
                            .any(|entry| core::people::key(&person_name(s, entry)) == key)
                })
                .collect()
        }
        Target::Project { name, .. } => {
            let resolved = s.tasks.projects.resolve(name);
            s.memory
                .proposals
                .iter()
                .filter(|pp| {
                    pp.status == ProposalStatus::Pending
                        && pp.proposal.project.as_deref() == Some(resolved.as_str())
                })
                .collect()
        }
    }
}

pub(super) fn pending<'a>(s: &'a State, meeting_id: &str) -> Vec<&'a PendingProposal> {
    pending_for(s, &Target::Meeting(meeting_id.to_owned()))
}

/// Confirming keeps the saved wording, so a row that reads differently needs the full view.
fn confirms_unseen_wording(s: &State, pp: &PendingProposal) -> bool {
    pp.proposal.op == ProposalOp::Confirm
        && s.memory
            .records
            .iter()
            .find(|record| Some(&record.id) == pp.proposal.target_id.as_ref())
            .is_none_or(|record| {
                record.text.as_deref().map(str::trim) != Some(pp.proposal.text.trim())
            })
}

pub(super) fn needs_memory_review(s: &State, pp: &PendingProposal) -> bool {
    !s.memory.migrated
        || matches!(pp.proposal.op, ProposalOp::Supersede | ProposalOp::Retire)
        || confirms_unseen_wording(s, pp)
        || (pp.can_rewrite() && pp.comment.is_some())
}

pub(super) fn in_panel(s: &State, m: &Meeting) -> bool {
    wide(s) && s.meeting_ui.side_panel_open && main_tab(s, m) != Tab::Transcript
}

pub(super) fn in_summary(s: &State, m: &Meeting) -> bool {
    !in_panel(s, m) && main_tab(s, m) == Tab::Summary
}

fn accept_key(prefix: &str, id: &str) -> String {
    format!("{prefix}-accept-{id}")
}

fn dismiss_key(prefix: &str, id: &str) -> String {
    format!("{prefix}-dismiss-{id}")
}

fn more_key(prefix: &str) -> String {
    format!("{prefix}-more")
}

fn next_focus_key(
    target: &Target,
    ids: &[String],
    index: usize,
    accept: bool,
    panel: bool,
    has_more: bool,
) -> String {
    let prefix = target.key_prefix();
    let button_key = if accept { accept_key } else { dismiss_key };
    if let Some(next_id) = ids.get(index + 1) {
        return button_key(prefix, next_id);
    }
    if let Some(prev_id) = index.checked_sub(1).and_then(|i| ids.get(i)) {
        return button_key(prefix, prev_id);
    }
    if panel && has_more {
        return more_key(prefix);
    }
    target.fallback_focus().to_owned()
}

fn clear_memory_filters(s: &mut State, tab: memory::Tab) {
    s.open_memory();
    s.memory.tab = tab;
    s.memory.tab_auto = false;
    s.memory.kind = None;
    s.memory.project = None;
    s.memory.meeting = None;
    s.memory.person = None;
    s.memory.search = TextEdit::default();
}

fn open_proposal_in_memory(s: &mut State, pp: &PendingProposal) {
    let tab = memory::proposal_tab(pp);
    let id = pp.proposal.id.clone();
    clear_memory_filters(s, tab);
    s.open_record(&id);
}

fn open_memory_to_close(s: &mut State, target: &Target) {
    let tab = if pending_for(s, target)
        .iter()
        .any(|pp| memory::proposal_tab(pp) == memory::Tab::Review)
    {
        memory::Tab::Review
    } else {
        memory::Tab::Conflicts
    };
    clear_memory_filters(s, tab);
    match target {
        Target::Meeting(_) => {}
        Target::Person(name) => {
            s.memory.person = Some(person_name(s, name));
        }
        Target::Project { name, .. } => {
            s.memory.project = Some(s.tasks.projects.resolve(name));
        }
    }
}

fn decide(s: &mut State, tx: &mut Tx, pp: &PendingProposal, accept: bool, next_focus: &str) {
    if accept && needs_memory_review(s, pp) {
        open_proposal_in_memory(s, pp);
        return;
    }
    let id = pp.proposal.id.clone();
    let blocked = s.memory.bulk_busy
        || s.memory
            .dirty_proposal()
            .is_some_and(|open| open.proposal.id == id);
    let earlier = s.memory.notice.take();
    if accept {
        s.proposal_accept(pp, AcceptChoice::Shown);
    } else {
        s.proposal_reject(&id);
    }
    let saved = !s.memory.errors.contains_key(&id) && !blocked;
    if s.memory.notice.is_some() {
        s.notice.clone_from(&s.memory.notice);
        s.meeting_ui.memory_warning.clone_from(&s.memory.notice);
    } else {
        s.memory.notice = earlier;
        if saved && let Some(warning) = s.meeting_ui.memory_warning.take() {
            s.notice.take_if(|notice| *notice == warning);
            s.memory.notice.take_if(|notice| *notice == warning);
        }
    }
    if saved {
        tx.focus(next_focus, true);
    }
}

type RowAction = Rc<dyn Fn(&mut State, &mut Tx)>;

fn action_button(
    icon: &'static rune::Icon,
    label: String,
    help: &'static str,
    key: String,
    on_action: RowAction,
    icon_size: f32,
    p: Palette,
) -> El {
    let on_key_action = Rc::clone(&on_action);
    pressable(
        el().size(BUTTON_SIZE, BUTTON_SIZE)
            .radius(Radius::PILL)
            .border(Space::X1, p.line)
            .center()
            .child(icons::draw(icon, icon_size, p.soft).a11y_hidden()),
    )
    .key(key)
    .label(label)
    .help(help)
    .hover(p.button_hover)
    .focus_ring(Space::X2, Space::X1, p.accent)
    .on_press(move |s: &mut State, tx: &mut Tx| on_action(s, tx))
    .on_key(move |s: &mut State, event: &KeyEvent, tx: &mut Tx| {
        let activate = (event.key == Key::Enter
            || matches!(&event.key, Key::Text(text) if text == " "))
            && event.mods == rune::Mods::default();
        if activate && !tx.key_repeat() {
            on_key_action(s, tx);
        }
        activate
    })
}

fn row_view(
    s: &State,
    prefix: &str,
    pp: &PendingProposal,
    next_accept: String,
    next_dismiss: String,
    panel: bool,
    p: Palette,
) -> El {
    let id = pp.proposal.id.clone();
    let label = pp.proposal.text.trim().to_owned();
    let review = needs_memory_review(s, pp);
    let accept_label = if review {
        format!("Review in Memory: {label}")
    } else {
        format!("Accept: {label}")
    };
    let accept_help = if review {
        "Open in Memory to choose"
    } else {
        "Accept"
    };
    let accept_pp = pp.clone();
    let on_accept = Rc::new(move |s: &mut State, tx: &mut Tx| {
        decide(s, tx, &accept_pp, true, &next_accept);
    });
    let dismiss_pp = pp.clone();
    let on_dismiss = Rc::new(move |s: &mut State, tx: &mut Tx| {
        decide(s, tx, &dismiss_pp, false, &next_dismiss);
    });
    let icon_size = if panel { ICON_SIZE } else { Space::X12 };
    let mut line = row()
        .key(format!("{prefix}-row-{id}"))
        .w_full()
        .h(row_height(Size::TO_CLOSE_ROW))
        .items_center()
        .gap(if panel { Space::X6 } else { Space::X10 });
    let text = if panel {
        roles::CONTROL.line(&label, p.ink)
    } else {
        line = line.child(
            el().key(format!("{prefix}-mark-{id}"))
                .size(Space::X14, Space::X14)
                .radius(Radius::PILL)
                .border(MARK_STROKE, p.mark)
                .a11y_hidden(),
        );
        roles::NAV.line(&label, p.body)
    };
    let line = line
        .child(
            text.key(format!("{prefix}-text-{id}"))
                .grow(1.0)
                .min_w(Space::X0)
                .shrink()
                .help(&label),
        )
        .child(action_button(
            &icons::CHECK,
            accept_label,
            accept_help,
            accept_key(prefix, &id),
            on_accept,
            icon_size,
            p,
        ))
        .child(action_button(
            &icons::X,
            format!("Dismiss: {label}"),
            "Dismiss",
            dismiss_key(prefix, &id),
            on_dismiss,
            icon_size,
            p,
        ));
    if let Some(error) = s.memory.errors.get(&id) {
        col().w_full().gap(Space::X2).child(line).child(
            roles::SMALL
                .medium()
                .wrap(error, p.warn)
                .key(format!("{prefix}-error-{id}"))
                .role("alert"),
        )
    } else {
        line
    }
}

fn section_for(s: &State, target: &Target, panel: bool, p: Palette) -> Option<El> {
    let items = pending_for(s, target);
    if items.is_empty() {
        return None;
    }
    let prefix = target.key_prefix();
    let total = items.len();
    let shown = if panel { total.min(PANEL_LIMIT) } else { total };
    let more = total.saturating_sub(shown);
    let has_more = more > 0;
    let ids: Vec<String> = items[..shown]
        .iter()
        .map(|pp| pp.proposal.id.clone())
        .collect();
    let heading_row = row()
        .w_full()
        .items_center()
        .role("heading")
        .level(3)
        .label("To close");
    let heading_row = if panel {
        heading_row
            .gap(Space::X8)
            .child(roles::COMPACT_SECTION.line("To close", p.ink))
            .child(roles::META.line(total.to_string(), p.faint))
    } else {
        heading_row
            .key("meeting-to-close-heading")
            .h(Space::X26)
            .gap(Space::X7)
            .child(icons::draw(&icons::CHEVRON_DOWN, Space::X11, p.soft).a11y_hidden())
            .child(roles::NAV.bold().line("To close", p.ink))
            .child(roles::META.line(format!("{total} from this meeting"), p.faint))
    };
    let mut container = if panel {
        col().key(prefix).w_full().gap(Space::X4)
    } else {
        col()
            .w_full()
            .min_w(Space::X0)
            .radius(corner(Radius::CARD))
            .fill(p.card)
            .box_shadow(Elevation::ring(p.line))
            .key(prefix)
            .px(Space::X12)
            .pt(Space::X8)
            .pb(Space::X6)
    };
    container = container.child(heading_row);
    for (index, pp) in items[..shown].iter().enumerate() {
        let next_accept = next_focus_key(target, &ids, index, true, panel, has_more);
        let next_dismiss = next_focus_key(target, &ids, index, false, panel, has_more);
        container = container.child(row_view(s, prefix, pp, next_accept, next_dismiss, panel, p));
    }
    if panel && has_more {
        let more_target = target.clone();
        container = container.child(
            pressable(
                roles::META
                    .line(format!("{more} more"), p.link.unwrap_or(p.ink))
                    .key(format!("{prefix}-more-label")),
            )
            .key(more_key(prefix))
            .label(format!("{more} more in Memory"))
            .px(Space::X4)
            .py(Space::X2)
            .radius(corner(Radius::ROW))
            .self_start()
            .hover(p.button_hover)
            .focus_ring(Space::X2, Space::X1, p.accent)
            .on_press(move |s: &mut State| open_memory_to_close(s, &more_target)),
        );
    }
    Some(container)
}

pub(super) fn section(s: &State, m: &Meeting, panel: bool, p: Palette) -> Option<El> {
    section_for(s, &Target::Meeting(m.id.clone()), panel, p)
}

pub(in crate::ui) fn for_person(s: &State, name: &str, p: Palette) -> Option<El> {
    section_for(s, &Target::Person(name.to_owned()), true, p)
}

/// `focus` is the control on the calling page that takes focus once the last row is answered.
pub(in crate::ui) fn for_project(
    s: &State,
    name: &str,
    focus: &'static str,
    p: Palette,
) -> Option<El> {
    let target = Target::Project {
        name: name.to_owned(),
        focus,
    };
    section_for(s, &target, true, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::memory;
    use crate::ui::{theme, view};
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::memory::{
        MemoryFile, MemoryProposal, MemoryRecord, MemoryStore, MigrationInfo, RecordStatus,
        RecordType,
    };
    use std::path::Path;

    fn sample_proposal(id: &str, meeting_id: &str, text: &str, op: ProposalOp) -> PendingProposal {
        PendingProposal {
            proposal: MemoryProposal {
                id: id.into(),
                op,
                target_id: None,
                text: text.into(),
                record_type: RecordType::Decision,
                project: None,
                people: Vec::new(),
                sources: vec![MemorySource::Meeting {
                    reference: format!("[[{meeting_id}@00:01]]"),
                }],
                rationale: "Discussed in this meeting.".into(),
                target_updated_at: None,
            },
            status: ProposalStatus::Pending,
            created_at: "2026-12-01T10:00:00Z".into(),
            decided_at: None,
            comment: None,
            revision: None,
        }
    }

    fn saved_record(id: &str, text: &str) -> MemoryRecord {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "type": "decision",
            "text": text,
            "project": null,
            "sources": [],
            "first_seen": null,
            "last_confirmed": null,
            "status": "active",
            "basis": "owner_confirmed",
            "supersedes": null,
            "updated_at": "2026-12-01T00:00:00Z",
            "source_fingerprint": "test"
        }))
        .unwrap()
    }

    fn write_fixture_meeting(root: &Path, id: &str, with_task: bool) {
        let folder = root.join("meetings").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let todo = if with_task {
            serde_json::json!([{"id": "t1", "task": "Send the revised sheet"}])
        } else {
            serde_json::json!([])
        };
        std::fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "title": "Pilot planning",
                "status": "complete",
                "created_at_ms": 1_760_000_000_000_i64,
                "duration_ms": 60_000
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            serde_json::json!({
                "title": "Pilot planning",
                "context": ["Discussed the pilot timeline and pricing."],
                "todo": todo
            })
            .to_string(),
        )
        .unwrap();
        if with_task {
            std::fs::write(
                folder.join("tasks.json"),
                serde_json::json!({"tasks": [{"i": 0, "mine": true}]}).to_string(),
            )
            .unwrap();
        }
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:01.000] Sam (English): Pilot ends in March.\n",
        )
        .unwrap();
    }

    fn write_memory_file(
        root: &Path,
        proposals: Vec<PendingProposal>,
    ) -> (MemoryStore, MemoryFile) {
        let file = MemoryFile {
            records: Vec::<MemoryRecord>::new(),
            proposals,
            events: Vec::new(),
            migration: Some(MigrationInfo {
                version: 1,
                source_path: "local/memory/company.legacy.md".into(),
                fingerprint: "test".into(),
                accepted_at: "2026-12-01T00:00:00Z".into(),
            }),
            ..MemoryFile::default()
        };
        let path = root.join("memory/records.json");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
        (MemoryStore::new(root.to_owned()), file)
    }

    fn open_meeting_rt(
        root: &Path,
        meeting_id: &str,
        size: (f32, f32),
        panel_open: bool,
        proposals: Vec<PendingProposal>,
    ) -> Runtime<State> {
        if !root.join("memory/records.json").exists() {
            write_memory_file(root, proposals.clone());
        }
        let mut state = State::new_in(Some(core::StateStore::new(root.to_owned())), false);
        state.go_home();
        state.config.features.memory = true;
        state.meetings = core::scan_catalog(root, &root.join("meetings"), &root.join("peers")).0;
        state.tasks.pipeline = core::load_pipeline(&state.meetings);
        state.meeting_ui.side_panel_open = panel_open;
        state.memory.migrated = true;
        state.memory.proposals = proposals;
        state.selected = Some(meeting_id.to_owned());
        state.set_meeting_tab(Tab::Summary);
        let mut rt = Runtime::with_text(
            state,
            view,
            size,
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        rt.poll = Some(crate::ui::poll);
        rt.frame(0.0);
        settle_workers(&mut rt);
        rt
    }

    fn count_key(rt: &Runtime<State>, key: &str) -> usize {
        rt.elements()
            .into_iter()
            .filter(|el| !el.exiting && el.key.as_deref() == Some(key))
            .count()
    }

    fn rect_of(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.presented(key)
            .unwrap_or_else(|| panic!("Missing {key}"))
            .0
    }

    fn press_key(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn settle_workers(rt: &mut Runtime<State>) {
        memory::wait_for_workers(rt);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn only_this_meetings_pending_items_show_and_hide_when_memory_off() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let mut accepted = sample_proposal(
            "done",
            "1760000000000-1",
            "Already accepted",
            ProposalOp::Add,
        );
        accepted.status = ProposalStatus::Accepted;
        let proposals = vec![
            sample_proposal(
                "mine",
                "1760000000000-1",
                "Keep pilot rate until March",
                ProposalOp::Add,
            ),
            sample_proposal(
                "other",
                "1760000000000-2",
                "Other meeting item",
                ProposalOp::Add,
            ),
            accepted,
        ];
        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            proposals,
        );
        assert_eq!(count_key(&rt, "meeting-to-close"), 1);
        assert_eq!(count_key(&rt, "meeting-to-close-row-mine"), 1);
        assert_eq!(count_key(&rt, "meeting-to-close-row-other"), 0);
        assert_eq!(count_key(&rt, "meeting-to-close-row-done"), 0);

        rt.update(|s, _| s.config.features.memory = false);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count_key(&rt, "meeting-to-close"), 0);
    }

    #[test]
    fn placement_never_duplicates_and_hides_on_transcript() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", true);
        let proposals = vec![
            sample_proposal("p1", "1760000000000-1", "First item", ProposalOp::Add),
            sample_proposal("p2", "1760000000000-1", "Second item", ProposalOp::Add),
            sample_proposal("p3", "1760000000000-1", "Third item", ProposalOp::Add),
            sample_proposal("p4", "1760000000000-1", "Fourth item", ProposalOp::Add),
        ];

        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            true,
            proposals,
        );
        assert_eq!(count_key(&rt, "meeting-to-close"), 1);
        let panel_rect = rect_of(&rt, "meeting-tasks-column");
        let tc_rect = rect_of(&rt, "meeting-to-close");
        assert!(tc_rect[0] >= panel_rect[0]);
        assert!(tc_rect[1] <= rect_of(&rt, "meeting-task-count")[1]);
        assert_eq!(count_key(&rt, "meeting-to-close-row-p4"), 0);
        assert_eq!(count_key(&rt, MORE_KEY), 1);

        rt.update(|s, _| s.meeting_ui.side_panel_open = false);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count_key(&rt, "meeting-to-close"), 1);
        assert_eq!(count_key(&rt, "meeting-to-close-row-p4"), 1);
        assert_eq!(count_key(&rt, MORE_KEY), 0);
        assert!(rect_of(&rt, "meeting-to-close")[1] < rect_of(&rt, "sec-context")[1]);

        rt.set_viewport((390.0, 820.0), 1.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count_key(&rt, "meeting-to-close"), 1);
        assert!(rect_of(&rt, "meeting-to-close")[1] < rect_of(&rt, "sec-context")[1]);

        rt.update(|s, _| s.set_meeting_tab(Tab::Transcript));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count_key(&rt, "meeting-to-close"), 0);
    }

    #[test]
    fn focus_leaves_the_panel_when_its_last_proposal_goes() {
        let only = ["p1".to_owned()];
        let target = Target::Meeting("1760000000000-1".to_owned());
        for accept in [true, false] {
            assert_eq!(
                next_focus_key(&target, &only, 0, accept, true, false),
                "meeting-view"
            );
            assert_eq!(
                next_focus_key(&target, &only, 0, accept, true, true),
                MORE_KEY
            );
        }
    }

    #[test]
    fn accept_and_dismiss_store_through_memory_and_move_focus() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let p1 = sample_proposal(
            "p1",
            "1760000000000-1",
            "Confirm pilot end",
            ProposalOp::Add,
        );
        let p2 = sample_proposal("p2", "1760000000000-1", "Drop Friday call", ProposalOp::Add);
        let (store, saved) = write_memory_file(root.path(), vec![p1, p2]);

        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            saved.proposals,
        );
        press_key(&mut rt, "meeting-to-close-accept-p1");
        assert!(
            rt.state.memory.errors.is_empty() && rt.state.memory.notice.is_none(),
            "accept failed: {:?} {:?}",
            rt.state.memory.errors,
            rt.state.memory.notice
        );
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("meeting-to-close-accept-p2")));
        settle_workers(&mut rt);
        let after_accept = store.load().unwrap();
        assert!(
            after_accept.records.iter().any(|r| {
                r.status == RecordStatus::Active && r.text.as_deref() == Some("Confirm pilot end")
            }),
            "store={:?} root={:?} busy={} pending={:?} saved={:?}",
            rt.state.store.root,
            root.path(),
            rt.state.memory.bulk_busy,
            rt.state
                .memory
                .proposals
                .iter()
                .map(|p| (&p.proposal.id, p.status))
                .collect::<Vec<_>>(),
            after_accept
                .proposals
                .iter()
                .map(|p| (&p.proposal.id, p.status))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            after_accept
                .proposals
                .iter()
                .find(|p| p.proposal.id == "p1")
                .map(|p| p.status),
            Some(ProposalStatus::Accepted)
        );
        assert_eq!(count_key(&rt, "meeting-to-close-row-p1"), 0);

        press_key(&mut rt, "meeting-to-close-dismiss-p2");
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("segment0")));
        settle_workers(&mut rt);
        let after_dismiss = store.load().unwrap();
        assert_eq!(
            after_dismiss
                .proposals
                .iter()
                .find(|p| p.proposal.id == "p2")
                .map(|p| p.status),
            Some(ProposalStatus::Rejected)
        );
        assert_eq!(count_key(&rt, "meeting-to-close"), 0);
    }

    #[test]
    fn multi_choice_proposal_opens_memory_without_writing() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let conflict = sample_proposal(
            "c1",
            "1760000000000-1",
            "New pilot end date",
            ProposalOp::Supersede,
        );
        let (store, saved) = write_memory_file(root.path(), vec![conflict]);

        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            saved.proposals,
        );
        press_key(&mut rt, "meeting-to-close-accept-c1");
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.tab, memory::Tab::Conflicts);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("c1"));
        settle_workers(&mut rt);
        let loaded = store.load().unwrap();
        assert_eq!(
            loaded
                .proposals
                .iter()
                .find(|p| p.proposal.id == "c1")
                .map(|p| p.status),
            Some(ProposalStatus::Pending)
        );
    }

    #[test]
    fn retire_proposal_opens_memory_without_removing_the_saved_item() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let mut retire = sample_proposal(
            "r1",
            "1760000000000-1",
            "Old pilot date",
            ProposalOp::Retire,
        );
        retire.proposal.target_id = Some("saved-record".into());
        let (store, saved) = write_memory_file(root.path(), vec![retire]);

        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            saved.proposals,
        );
        press_key(&mut rt, "meeting-to-close-accept-r1");
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.tab, memory::Tab::Review);
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("r1"));
        settle_workers(&mut rt);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.proposals.len(), 1);
        assert_eq!(loaded.proposals[0].status, ProposalStatus::Pending);
    }

    #[test]
    fn failed_decision_keeps_row_and_shows_error() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let mut stale = sample_proposal(
            "s1",
            "1760000000000-1",
            "Confirm deleted fact",
            ProposalOp::Confirm,
        );
        stale.proposal.target_id = Some("missing-record".into());
        let (_, saved) = write_memory_file(root.path(), vec![stale]);

        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            saved.proposals,
        );
        rt.update(|s, _| {
            s.memory.records = vec![saved_record("missing-record", "Confirm deleted fact")];
        });
        press_key(&mut rt, "meeting-to-close-accept-s1");
        assert!(rt.state.memory.errors.contains_key("s1"));
        assert_eq!(count_key(&rt, "meeting-to-close-row-s1"), 1);
        assert_eq!(count_key(&rt, "meeting-to-close-error-s1"), 1);
    }

    #[test]
    fn confirming_different_wording_opens_memory_without_writing() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let mut same = sample_proposal(
            "same",
            "1760000000000-1",
            "Pilot ends in March",
            ProposalOp::Confirm,
        );
        same.proposal.target_id = Some("saved-record".into());
        let mut other = same.clone();
        other.proposal.id = "other".into();
        other.proposal.text = "Pilot ends in April".into();
        let (store, mut file) = write_memory_file(root.path(), vec![same, other]);
        file.records = vec![saved_record("saved-record", "Pilot ends in March")];
        std::fs::write(
            root.path().join("memory/records.json"),
            serde_json::to_vec(&file).unwrap(),
        )
        .unwrap();

        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            file.proposals.clone(),
        );
        rt.update(|s, _| s.memory.records.clear());
        assert!(needs_memory_review(&rt.state, &file.proposals[0]));
        rt.update(|s, _| s.memory.records = file.records.clone());
        assert!(!needs_memory_review(&rt.state, &file.proposals[0]));
        assert!(needs_memory_review(&rt.state, &file.proposals[1]));
        rt.settle_all();
        rt.frame(0.0);
        press_key(&mut rt, "meeting-to-close-accept-other");
        assert!(rt.state.on_memory());
        assert_eq!(rt.state.memory.cursor.as_deref(), Some("other"));
        settle_workers(&mut rt);
        assert!(
            store
                .load()
                .unwrap()
                .proposals
                .iter()
                .all(|pp| pp.status == ProposalStatus::Pending)
        );
    }

    #[test]
    fn a_failed_memory_export_shows_on_the_meeting_page_until_one_works() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let (store, saved) = write_memory_file(
            root.path(),
            vec![
                sample_proposal(
                    "p1",
                    "1760000000000-1",
                    "Pilot starts in May",
                    ProposalOp::Add,
                ),
                sample_proposal(
                    "p2",
                    "1760000000000-1",
                    "Vendor demo is on Friday",
                    ProposalOp::Add,
                ),
            ],
        );
        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            saved.proposals,
        );
        let export = root.path().join("local/memory/company.md");
        let _ = std::fs::remove_file(&export);
        std::fs::create_dir_all(&export).unwrap();
        press_key(&mut rt, "meeting-to-close-accept-p1");
        assert!(
            rt.state
                .notice
                .as_deref()
                .is_some_and(|note| note.contains("export failed")),
            "{:?}",
            rt.state.notice
        );
        assert_eq!(count_key(&rt, "meeting-reading-notice"), 1);

        settle_workers(&mut rt);
        assert_eq!(
            store.load().unwrap().proposals[0].status,
            ProposalStatus::Accepted
        );
        rt.update(|s, _| {
            s.memory.notice = None;
            s.memory.comment_for = Some("another-suggestion".into());
        });
        std::fs::remove_dir(&export).unwrap();
        press_key(&mut rt, "meeting-to-close-accept-p2");
        assert!(export.is_file());
        assert_eq!(rt.state.notice, None);
        assert_eq!(rt.state.memory.notice, None);
        assert_eq!(count_key(&rt, "meeting-reading-notice"), 0);

        settle_workers(&mut rt);
        assert_eq!(
            store.load().unwrap().proposals[1].status,
            ProposalStatus::Accepted
        );
    }

    #[test]
    fn memory_routes_clear_a_leftover_person_filter() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let conflict = sample_proposal(
            "c1",
            "1760000000000-1",
            "New pilot end date",
            ProposalOp::Supersede,
        );
        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            vec![conflict.clone()],
        );
        rt.update(|s, _| {
            s.memory.person = Some("Someone else".into());
            open_proposal_in_memory(s, &conflict);
            assert!(s.memory.person.is_none());
            s.memory.person = Some("Someone else".into());
            open_memory_to_close(s, &Target::Meeting("1760000000000-1".into()));
            assert!(s.memory.person.is_none());
        });
    }

    #[test]
    fn open_memory_to_close_clears_every_other_leftover_filter() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            false,
            Vec::new(),
        );
        rt.update(|s, _| {
            s.memory.kind = Some(RecordType::Decision);
            s.memory.search = TextEdit::new("stale query");
            s.memory.person = Some("Priya Nair".into());
            let target = Target::Project {
                name: "Atlas".into(),
                focus: "area-move",
            };
            open_memory_to_close(s, &target);
            assert_eq!(s.memory.project.as_deref(), Some("Atlas"));
            assert!(s.memory.person.is_none());
            assert!(s.memory.meeting.is_none());
            assert!(s.memory.kind.is_none());
            assert!(s.memory.search.text.is_empty());

            s.memory.kind = Some(RecordType::Decision);
            s.memory.search = TextEdit::new("stale query");
            open_memory_to_close(s, &Target::Meeting("1760000000000-1".into()));
            assert!(s.memory.project.is_none());
            assert!(s.memory.person.is_none());
            assert!(s.memory.meeting.is_none());
            assert!(s.memory.kind.is_none());
            assert!(s.memory.search.text.is_empty());

            s.memory.project = Some("Atlas".into());
            s.memory.meeting = Some("1760000000000-1".into());
            s.memory.kind = Some(RecordType::Decision);
            s.memory.search = TextEdit::new("stale query");
            open_memory_to_close(s, &Target::Person("Sam Patel".into()));
            assert_eq!(s.memory.person.as_deref(), Some("Sam Patel"));
            assert!(s.memory.project.is_none());
            assert!(s.memory.meeting.is_none());
            assert!(s.memory.kind.is_none());
            assert!(s.memory.search.text.is_empty());
        });
    }

    fn card_fixture<const DARK: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
        col().w_full().child(
            section_for(
                s,
                &Target::Meeting("pilot".into()),
                s.meeting_ui.side_panel_open,
                theme::palette(DARK),
            )
            .unwrap(),
        )
    }

    #[test]
    fn summary_card_and_panel_geometry() {
        let _scoped = crate::test_paths::scoped();
        let long = "Confirm the revised delivery window before Friday. ".repeat(12);
        for width in [360.0, 1320.0] {
            for dark in [false, true] {
                let p = theme::palette(dark);
                for (panel, count) in [(false, 1), (false, 3), (true, 3)] {
                    let mut s = State::new();
                    s.config.features.memory = true;
                    s.meeting_ui.side_panel_open = panel;
                    s.memory.proposals = (0..count)
                        .map(|i| sample_proposal(&i.to_string(), "pilot", &long, ProposalOp::Add))
                        .collect();
                    let mut rt = Runtime::with_text(
                        s,
                        if dark {
                            card_fixture::<true>
                        } else {
                            card_fixture::<false>
                        },
                        (width, 820.0),
                        Env::default(),
                        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
                    );
                    rt.frame(0.0);
                    let card = rect_of(&rt, "meeting-to-close");
                    let first = rect_of(&rt, "meeting-to-close-row-0");
                    let label = rect_of(&rt, "meeting-to-close-text-0");
                    let accept = rect_of(&rt, "meeting-to-close-accept-0");
                    let dismiss = rect_of(&rt, "meeting-to-close-dismiss-0");
                    assert_eq!(first[3], 34.0);
                    assert_eq!(&accept[2..], &[24.0, 24.0]);
                    assert_eq!(&dismiss[2..], &[24.0, 24.0]);
                    assert_eq!(dismiss[0] - accept[0], if panel { 30.0 } else { 34.0 });
                    assert!(label[3] <= 18.0 && label[2] > 0.0);
                    assert!(label[0] + label[2] <= accept[0]);
                    if count == 3 {
                        let second = rect_of(&rt, "meeting-to-close-row-1");
                        assert_eq!(second[1] - first[1], if panel { 38.0 } else { 34.0 });
                    }
                    if panel {
                        assert_eq!(first[1] - card[1], 24.0);
                        assert_eq!(label[0], first[0]);
                        assert_eq!(count_key(&rt, "meeting-to-close-mark-0"), 0);
                        continue;
                    }
                    let heading = rect_of(&rt, "meeting-to-close-heading");
                    assert_eq!(
                        heading,
                        [card[0] + 12.0, card[1] + 8.0, card[2] - 24.0, 26.0]
                    );
                    assert_eq!(first[1], heading[1] + 26.0);
                    assert_eq!(card[3], if count == 1 { 74.0 } else { 142.0 });
                    let mark = rect_of(&rt, "meeting-to-close-mark-0");
                    assert_eq!(&mark[2..], &[14.0, 14.0]);
                    assert_eq!(label[0], mark[0] + 24.0);
                    let expected = format!("{count} from this meeting");
                    let elements = rt.elements();
                    let active = |key: &str| {
                        elements
                            .iter()
                            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                            .unwrap()
                    };
                    assert!(
                        elements
                            .iter()
                            .any(|e| !e.exiting && e.text.as_deref() == Some(expected.as_str()))
                    );
                    assert_eq!(
                        active("meeting-to-close-text-0").help.as_deref(),
                        Some(long.as_str())
                    );
                    assert_eq!(active("meeting-to-close").fill, p.card);
                    assert_eq!(active("meeting-to-close").radius, 12.0);
                    assert_eq!(active("meeting-to-close-mark-0").border_color, Some(p.mark));
                    assert_eq!(
                        active("meeting-to-close-accept-0").border_color,
                        Some(p.line)
                    );
                    if count == 3 {
                        rt.update(|s, _| {
                            s.memory
                                .errors
                                .insert("0".into(), "Unable to save this decision. ".repeat(12));
                        });
                        rt.frame(0.0);
                        rt.settle_all();
                        rt.frame(0.0);
                        let error = rect_of(&rt, "meeting-to-close-error-0");
                        assert!(error[3] > 0.0);
                        assert!(rect_of(&rt, "meeting-to-close-row-1")[1] >= error[1] + error[3]);
                        assert!(rect_of(&rt, "meeting-to-close")[3] > card[3]);
                    }
                }
            }
        }
    }

    #[test]
    fn long_text_stays_on_one_line_at_390_wide() {
        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", false);
        let long = "Confirm the extended pilot schedule, courier pickup window, and revised pricing sheet before Friday noon";
        let proposals = vec![sample_proposal(
            "l1",
            "1760000000000-1",
            long,
            ProposalOp::Add,
        )];

        let rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (390.0, 820.0),
            false,
            proposals,
        );
        let row_rect = rect_of(&rt, "meeting-to-close-row-l1");
        let pane_rect = rect_of(&rt, "meeting-pane");
        assert_eq!(row_rect[3], Size::TO_CLOSE_ROW);
        assert!(row_rect[0] + row_rect[2] <= pane_rect[0] + pane_rect[2]);
    }

    #[test]
    fn meeting_rows_follow_corners_and_row_height() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, MIN_CORNERS, RowHeight};

        let root = tempfile::tempdir().unwrap();
        write_fixture_meeting(root.path(), "1760000000000-1", true);
        let proposals = ["p1", "p2", "p3", "p4"]
            .map(|id| sample_proposal(id, "1760000000000-1", id, ProposalOp::Add))
            .to_vec();
        let mut rt = open_meeting_rt(
            root.path(),
            "1760000000000-1",
            (1280.0, 820.0),
            true,
            proposals,
        );
        for (corners, choice, radius, height) in [
            (MIN_CORNERS, RowHeight::Compact, 0.0, 30.0),
            (DEFAULT_CORNERS, RowHeight::Normal, Radius::ROW, 34.0),
            (MAX_CORNERS, RowHeight::Roomy, 2.0 * Radius::ROW, 40.0),
        ] {
            rt.update(|s, _| {
                s.corners = corners;
                s.row_height = choice;
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let line = rect_of(&rt, "meeting-to-close-row-p1");
            assert_eq!(line[3], height, "{choice:?}");
            let more = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(MORE_KEY))
                .unwrap();
            assert_eq!(more.radius, radius, "{choice:?}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
