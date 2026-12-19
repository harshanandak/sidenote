use super::*;
use crate::ui::kit::segmented::{SegmentedVariant, segment, segment_label, segmented_track};
use crate::ui::kit::tabs::{tab as kit_tab, tabs_row};
use crate::ui::kit::tokens::{Elevation, Radius, Size, Space};
use crate::ui::widgets::{ButtonDisabled, keycap};

const SELECTED_TEXT_MAX_W: f32 = 180.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LayoutChoice {
    #[default]
    Auto,
    Deck,
    Matrix,
    Ledger,
    List,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EffectiveLayout {
    Deck,
    Matrix,
    Ledger,
    List,
}

pub(super) fn effective_layout(
    choice: LayoutChoice,
    tab: Tab,
    has_person: bool,
) -> EffectiveLayout {
    match choice {
        LayoutChoice::Auto if has_person => EffectiveLayout::Ledger,
        LayoutChoice::Auto if pending_only(tab) => EffectiveLayout::Deck,
        LayoutChoice::Auto => EffectiveLayout::List,
        LayoutChoice::Deck => EffectiveLayout::Deck,
        LayoutChoice::Matrix => EffectiveLayout::Matrix,
        LayoutChoice::Ledger => EffectiveLayout::Ledger,
        LayoutChoice::List => EffectiveLayout::List,
    }
}

/// Whether the Memory page currently renders the Deck view, including Ledger's Deck fallback.
pub(super) fn shows_deck(m: &MemState) -> bool {
    let pick = m.layout();
    pick == EffectiveLayout::Deck
        || (pick == EffectiveLayout::Ledger && pending_only(m.tab) && ledger::people(m).is_empty())
}

/// Whether `event` may move the selection of the layout on screen. The search box gives up only
/// Up and Down; the other text boxes keep every key.
pub(super) fn takes_page_key(m: &MemState, event: &KeyEvent, shown: EffectiveLayout) -> bool {
    let from_search = m.search.focused && matches!(event.key, Key::Up | Key::Down);
    let typing = m.typing() && (!from_search || m.edit.focused || m.comment.focused);
    let plain = !(event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo);
    !m.panel && !typing && plain && m.layout() == shown
}

pub(super) fn layout_control(s: &State, narrow: bool, p: Palette) -> El {
    let m = &s.memory;
    let pick = m.layout();
    let options = [
        (LayoutChoice::List, EffectiveLayout::List, "List", "List"),
        (LayoutChoice::Deck, EffectiveLayout::Deck, "Deck", "Cards"),
        (
            LayoutChoice::Matrix,
            EffectiveLayout::Matrix,
            "Matrix",
            "By note",
        ),
        (
            LayoutChoice::Ledger,
            EffectiveLayout::Ledger,
            "Ledger",
            "By person",
        ),
    ];
    let segments =
        options
            .iter()
            .enumerate()
            .map(|(index, (choice, effective, key_suffix, label))| {
                let choice = *choice;
                let selected = pick == *effective;
                segment(
                    "memory-layout",
                    segment_label(*label, selected, SegmentedVariant::Compact, p).a11y_hidden(),
                    None,
                    selected,
                    SegmentedVariant::Compact,
                    p,
                )
                .key(format!("memory-layout-{key_suffix}"))
                .label((*label).to_string())
                .checked(selected)
                .position_in_set(index + 1, options.len())
                .focus_selected(selected)
                .focus_ring(Space::X2, Space::X1, p.accent)
                .hover(p.button_hover)
                .on_press(move |s: &mut State| s.set_memory_layout(choice))
                .on_key(move |s: &mut State, event, tx| {
                    if event.key == Key::Enter
                        && event.mods == rune::Mods::default()
                        && !tx.key_repeat()
                    {
                        s.set_memory_layout(choice);
                        true
                    } else {
                        false
                    }
                })
            });
    row()
        .key("memory-layout")
        .gap(Space::X8)
        .items_center()
        .children((!narrow).then(|| roles::META.line("View", p.faint).a11y_hidden()))
        .child(
            segmented_track(segments, SegmentedVariant::Compact, p)
                .key("memory-layout-segments")
                .label("View"),
        )
}

pub(super) fn pending_only(tab: Tab) -> bool {
    matches!(tab, Tab::Review | Tab::Conflicts)
}

pub(super) fn proposals(
    m: &MemState,
    kind: Option<RecordType>,
) -> impl Iterator<Item = &PendingProposal> {
    matching_proposals(m, kind, Some(m.tab))
}

fn all_includes_proposals(m: &MemState) -> bool {
    m.scope == Scope::Active
}

pub(super) fn matching_proposals(
    m: &MemState,
    kind: Option<RecordType>,
    tab: Option<Tab>,
) -> impl Iterator<Item = &PendingProposal> {
    matching_proposals_in(m, kind, tab, true)
}

pub(super) fn matching_proposals_in(
    m: &MemState,
    kind: Option<RecordType>,
    tab: Option<Tab>,
    use_person: bool,
) -> impl Iterator<Item = &PendingProposal> {
    let query = m.search.text.trim().to_lowercase();
    m.shown_proposals_in(kind, use_person).filter(move |pp| {
        let pr = &pp.proposal;
        tab.is_none_or(|tab| match tab {
            Tab::All => all_includes_proposals(m) && !m.diary_claim_only,
            Tab::Review | Tab::Conflicts => tab == proposal_tab(pp),
            Tab::Accepted => false,
        }) && m
            .project
            .as_ref()
            .is_none_or(|p| pr.project.as_ref() == Some(p))
            && (query.is_empty()
                || pr.text.to_lowercase().contains(&query)
                || pr.rationale.to_lowercase().contains(&query))
    })
}

#[cfg(test)]
thread_local! {
    static FILTER_COUNT_SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) type FilterCounts = [(Tab, &'static str, usize); 4];

pub(super) struct CachedFilterCounts {
    search: String,
    kind: Option<RecordType>,
    scope: Scope,
    project: Option<String>,
    meeting: Option<String>,
    person: Option<String>,
    today: NaiveDate,
    counts: FilterCounts,
}

pub(super) fn filter_counts(m: &MemState) -> FilterCounts {
    let search = m.search.text.trim();
    // Review status follows the local zone's day boundaries, which can move without any input
    // here, so that scope recounts every time.
    let cacheable = m.scope != Scope::NeedsReview;
    if cacheable
        && let Some(cached) = m.filter_count_cache.borrow().as_ref()
        && cached.search == search
        && cached.kind == m.kind
        && cached.scope == m.scope
        && cached.project == m.project
        && cached.meeting == m.meeting
        && cached.person == m.person
        && cached.today == m.today
    {
        return cached.counts;
    }

    let counts = compute_filter_counts(m, &search.to_lowercase());
    if !cacheable {
        return counts;
    }
    *m.filter_count_cache.borrow_mut() = Some(CachedFilterCounts {
        search: search.into(),
        kind: m.kind,
        scope: m.scope,
        project: m.project.clone(),
        meeting: m.meeting.clone(),
        person: m.person.clone(),
        today: m.today,
        counts,
    });
    counts
}

fn compute_filter_counts(m: &MemState, query: &str) -> FilterCounts {
    let (mut pending, mut review) = (0, 0);
    for pp in matching_proposals(m, m.kind, None) {
        if proposal_tab(pp) == Tab::Conflicts {
            review += 1;
        } else {
            pending += 1;
        }
    }
    let mut all = if all_includes_proposals(m) {
        pending + review
    } else {
        0
    };
    let mut accepted = 0;
    #[cfg(test)]
    FILTER_COUNT_SEARCHES.set(FILTER_COUNT_SEARCHES.get() + 1);
    for record in &m.records {
        let in_all = m.record_matches_tab(record, Tab::All);
        let in_accepted = m.record_matches_tab(record, Tab::Accepted);
        if (in_all || in_accepted) && m.record_matches_filters(record, query) {
            all += usize::from(in_all);
            accepted += usize::from(in_accepted);
        }
    }
    [
        (Tab::Review, "Pending", pending),
        (Tab::Conflicts, "Review", review),
        (Tab::All, "All", all),
        (Tab::Accepted, "Accepted", accepted),
    ]
}

fn selected_proposal_action(s: &State) -> Option<(PendingProposal, Option<String>)> {
    let m = &s.memory;
    if !m.migrated || m.editing || m.dirty_proposal().is_some() {
        return None;
    }
    if let Some((pp, next)) = deck::current_proposal(s) {
        return Some((pp, Some(next)));
    }
    let id = m.cursor.as_deref()?;
    proposals(m, m.kind)
        .find(|pp| pp.proposal.id == id)
        .map(|pp| (pp.clone(), None))
}

pub(super) fn trigger_selected(s: &mut State, accept: bool, tx: &mut Tx) -> bool {
    let Some((pp, deck_next)) = selected_proposal_action(s) else {
        return false;
    };
    if accept && unapplied_comment(&pp) {
        return false;
    }
    if let Some(next) = deck_next {
        deck::act_selected(s, &pp, &next, accept, tx);
    } else if accept {
        s.proposal_accept(&pp, AcceptChoice::Shown);
    } else {
        s.proposal_reject(&pp.proposal.id);
    }
    true
}

fn selected_pill_action(
    label: &str,
    cap: &str,
    key: &str,
    primary: bool,
    disabled: bool,
    accept: bool,
    p: Palette,
) -> El {
    use crate::ui::kit::button::{ButtonVariant, paint, stateful_shell};
    let paint = paint(
        if primary {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Neutral
        },
        p,
    );
    let mut cap_el = keycap(cap, p);
    if primary {
        cap_el = cap_el
            .color(paint.ink)
            .border(Elevation::RING_SPREAD, paint.ink);
    }
    let base = row()
        .h(Space::X26)
        .px(Space::X8)
        .gap(Space::X4)
        .center()
        .radius(Radius::BUTTON)
        .child(roles::META.medium().line(label, paint.ink))
        .child(cap_el)
        .role("button")
        .label(format!("{label} {cap}"))
        .focusable(true)
        .cursor(rune::Cursor::Pointer);
    stateful_shell(
        base,
        crate::ui::kit::ControlState::Rest,
        &paint,
        Radius::BUTTON,
        p,
    )
    .key(key)
    .button_disabled(disabled)
    .on_press(move |s: &mut State, tx: &mut Tx| {
        trigger_selected(s, accept, tx);
    })
    .on_key(move |s: &mut State, event, tx| {
        if event.key == Key::Enter && event.mods == rune::Mods::default() && !tx.key_repeat() {
            return trigger_selected(s, accept, tx);
        }
        false
    })
}

fn selected_pill(s: &State, p: Palette) -> Option<El> {
    let (pp, _) = selected_proposal_action(s)?;
    let summary = plain(pp.revision_text().unwrap_or(&pp.proposal.text));
    let dot_color = if pp.proposal.op == ProposalOp::Supersede {
        p.warn
    } else {
        p.ok
    };
    let blocked = unapplied_comment(&pp);
    Some(
        row()
            .key("memory-selected-pill")
            .h(Size::CONTROL)
            .px(Space::X8)
            .gap(Space::X6)
            .items_center()
            .radius(Radius::BUTTON)
            .fill(p.card)
            .border(Elevation::RING_SPREAD, p.line)
            .on_key(|s: &mut State, event, tx| {
                let plain = !(event.mods.cmd
                    || event.mods.ctrl
                    || event.mods.alt
                    || event.mods.logo
                    || event.mods.shift);
                if !plain || tx.key_repeat() || s.memory.typing() {
                    return false;
                }
                match &event.key {
                    Key::Text(k) if k.eq_ignore_ascii_case("a") => trigger_selected(s, true, tx),
                    Key::Text(k) if k.eq_ignore_ascii_case("d") => trigger_selected(s, false, tx),
                    _ => false,
                }
            })
            .child(dot(Space::X6, dot_color).a11y_hidden())
            .child(roles::META.line("Selected", p.soft))
            .child(
                roles::META
                    .bold()
                    .line(summary, p.ink)
                    .max_w(SELECTED_TEXT_MAX_W)
                    .min_w(Space::X0),
            )
            .child(selected_pill_action(
                "Accept",
                "A",
                "memory-selected-accept",
                true,
                blocked,
                true,
                p,
            ))
            .child(selected_pill_action(
                "Dismiss",
                "D",
                "memory-selected-dismiss",
                false,
                false,
                false,
                p,
            )),
    )
}

fn tab_display_label(tab: Tab) -> &'static str {
    match tab {
        Tab::All => "All",
        Tab::Accepted => "Saved",
        Tab::Review => "To review",
        Tab::Conflicts => "Conflicts",
    }
}

pub(super) fn toolbar(
    s: &State,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    counts: &FilterCounts,
    narrow: bool,
) -> El {
    let m = &s.memory;
    let ordered_tabs = [counts[2], counts[3], counts[0], counts[1]];
    let pills = tabs_row(ordered_tabs.iter().enumerate().map(
        |(index, (choice, key_name, count))| {
            let choice = *choice;
            let selected = m.tab == choice;
            let visible = tab_display_label(choice);
            let mut tab_el = kit_tab(
                "memory-views",
                visible,
                Some(count.to_string()),
                selected,
                p,
            )
            .key(format!("memory-view-{key_name}"))
            .label(format!("{visible} {count}"))
            .position_in_set(index + 1, ordered_tabs.len())
            .focus_selected(selected)
            .focus_ring(Space::X2, Space::X1, p.accent)
            .on_press(move |s: &mut State| s.set_memory_view(choice))
            .on_key(move |s: &mut State, event, tx| {
                if event.mods != rune::Mods::default() {
                    return false;
                }
                match event.key {
                    Key::Enter if !tx.key_repeat() => s.set_memory_view(choice),
                    Key::Down | Key::Up => return on_key(s, event, tx),
                    _ => return false,
                }
                true
            });
            if choice == Tab::Conflicts && *count > 0 {
                tab_el = tab_el.child(dot(Space::X6, p.warn).a11y_hidden());
            }
            tab_el
        },
    ))
    .key("memory-views")
    .role("tablist")
    .label("Memory sections")
    .focus_group()
    .flex_wrap()
    .min_w(Space::X0)
    .max_w_full();
    let divider = el().w(Space::X1).h(Space::X16).fill(p.line).a11y_hidden();
    let row2 = row()
        .w_full()
        .flex_wrap()
        .gap(Space::X8)
        .items_center()
        .child(pills)
        .children((!narrow).then_some(divider))
        .child(ledger::person_pill(s, k, p, layer))
        .child(landing::chips(s, k, p, layer))
        .children(s.memory.diary_claim_only.then(|| {
            button("Saved claims from Diary ×", "memory-clear-diary", false, p)
                .label("Clear Saved claims from Diary")
                .on_press(State::clear_diary_claim_scope)
        }))
        .child(el().grow(1.0).min_w(Space::X0))
        .children((!narrow).then(|| selected_pill(s, p)).flatten());
    col().w_full().child(row2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{self, isolated_process, theme};
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::{
        self,
        memory::{MemoryEvent, MemoryFile, MigrationInfo},
    };
    use std::fs;

    #[test]
    fn toolbar_reuses_filter_count_search_until_inputs_change() {
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new_in(Some(core::StateStore::new(root.path().to_owned())), false);
        let palette = theme::palette(false);
        let kit = theme::kit(&palette);
        let apply_records = |m: &mut MemState, records: &[MemoryRecord]| {
            m.apply_file(MemoryView {
                file: MemoryFile {
                    records: records.to_vec(),
                    ..Default::default()
                },
                ..Default::default()
            });
        };
        let mut records: Vec<MemoryRecord> = ["first", "second"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id": id, "type": "decision", "text": "Synthetic needle",
                    "project": "Workshop", "sources": [], "status": "active",
                    "basis": "source_supported", "updated_at": "2026-11-01T00:00:00Z",
                    "source_fingerprint": id
                }))
                .unwrap()
            })
            .collect();
        state.memory.search = TextEdit::new("needle");
        apply_records(&mut state.memory, &records[..1]);
        FILTER_COUNT_SEARCHES.set(0);
        for tab in [Tab::All, Tab::Accepted, Tab::Review, Tab::Conflicts]
            .into_iter()
            .cycle()
            .take(12)
        {
            state.memory.tab = tab;
            let _ = toolbar(
                &state,
                &kit,
                palette,
                &mut Vec::new(),
                &filter_counts(&state.memory),
                false,
            );
        }
        assert_eq!(FILTER_COUNT_SEARCHES.get(), 1, "12 toolbar rebuilds");

        let check_saved_counts = |m: &MemState, wanted, searches| {
            let counts = filter_counts(m);
            assert_eq!(counts[2], (Tab::All, "All", wanted));
            assert_eq!(counts[3], (Tab::Accepted, "Accepted", wanted));
            assert_eq!(FILTER_COUNT_SEARCHES.get(), searches);
        };
        apply_records(&mut state.memory, &records[..1]);
        check_saved_counts(&state.memory, 1, 1);

        apply_records(&mut state.memory, &records);
        check_saved_counts(&state.memory, 2, 2);
        records[1].text = Some("Synthetic update".into());
        apply_records(&mut state.memory, &records);
        check_saved_counts(&state.memory, 1, 3);
        apply_records(&mut state.memory, &records[1..]);
        check_saved_counts(&state.memory, 0, 4);

        state.memory.search = TextEdit::new(" UPDATE ");
        check_saved_counts(&state.memory, 1, 5);
        state.memory.kind = Some(RecordType::Person);
        check_saved_counts(&state.memory, 0, 6);

        state.memory.kind = None;
        state.memory.search = TextEdit::new("delivery");
        check_saved_counts(&state.memory, 0, 7);
        let mut projects = core::Projects::default();
        projects.projects.push("Workshop".into());
        projects
            .aliases
            .insert("Delivery".into(), "Workshop".into());
        state.memory.apply_snapshot(Snapshot {
            settled: Vec::new(),
            mutation_generation: 0,
            projects,
            teams: Default::default(),
            file: MemoryView {
                file: MemoryFile {
                    records: records[1..].to_vec(),
                    ..Default::default()
                },
                ..Default::default()
            },
            preview: None,
            legacy: String::new(),
        });
        check_saved_counts(&state.memory, 1, 8);

        // A zone change can move review status without touching any cached input.
        state.memory.scope = Scope::NeedsReview;
        let _ = filter_counts(&state.memory);
        let _ = filter_counts(&state.memory);
        assert_eq!(FILTER_COUNT_SEARCHES.get(), 10, "review recounts");
        state.memory.scope = Scope::Active;
        check_saved_counts(&state.memory, 1, 10);
    }

    #[test]
    fn memory_view_counts_follow_the_filtered_rows() {
        const SAVED_AT: &str = "2026-11-01T00:00:00Z";
        if isolated_process::run(
            "SIDENOTE_MEMORY_COUNTS_TEST",
            "ui::memory::layout::tests::memory_view_counts_follow_the_filtered_rows",
            |root| {
                let mut proposal = sample_proposal();
                proposal.proposal.rationale = "The side door is accessible.".into();
                let mut conflict = sample_proposal();
                conflict.proposal.id = "conflict".into();
                conflict.proposal.op = ProposalOp::Supersede;
                conflict.proposal.target_id = Some("saved".into());
                conflict.proposal.target_updated_at = Some(SAVED_AT.into());
                conflict.proposal.text = "Move the synthetic lunch break.".into();
                let saved = serde_json::from_value(serde_json::json!({
                    "id": "saved", "type": "decision", "text": "Synthetic lunch break",
                    "sources": [], "status": "active", "basis": "source_supported",
                    "updated_at": SAVED_AT, "source_fingerprint": "saved"
                }))
                .unwrap();
                let file = MemoryFile {
                    records: vec![saved],
                    proposals: vec![proposal, conflict],
                    events: vec![MemoryEvent {
                        record_id: "saved".into(),
                        operation: "accept_proposal".into(),
                        at: SAVED_AT.into(),
                        proposal_id: None,
                        undo: None,
                        undone_at: None,
                        decision: None,
                    }],
                    migration: Some(MigrationInfo {
                        version: 1,
                        source_path: "synthetic".into(),
                        fingerprint: "fixture".into(),
                        accepted_at: SAVED_AT.into(),
                    }),
                    ..Default::default()
                };
                fs::create_dir_all(root.join("memory")).unwrap();
                fs::write(
                    root.join("memory/records.json"),
                    serde_json::to_vec(&file).unwrap(),
                )
                .unwrap();
            },
        ) {
            return;
        }
        let mut state = State::new_in(Some(core::StateStore::new(core::state_dir())), false);
        state.go_home();
        state.config.features.memory = true;
        state.config.features.daily_check = true;
        state.app_w.set(1320.0);
        ui::scene_sidebar(&mut state, true);
        let mut rt = Runtime::with_text(
            state,
            ui::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(ui::on_key);
        rt.poll = Some(ui::poll);
        let settle = |rt: &mut Runtime<State>| {
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        let press = |rt: &mut Runtime<State>, id: &str| {
            rt.update(|_, tx| tx.focus(id, true));
            rt.frame(0.0);
            rt.key(Key::Text(" ".into()).into());
            settle(rt);
        };
        let click = |rt: &mut Runtime<State>, id: &str| {
            let (x, y) = rt.find(id).unwrap_or_else(|| panic!("Missing {id}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(rt);
        };
        let wait_for_refresh = |rt: &mut Runtime<State>| {
            super::wait_for_workers(rt);
            settle(rt);
        };
        let assert_count = |rt: &Runtime<State>, filter: &str, count: usize| {
            let visible = match filter {
                "Pending" => "To review",
                "Review" => "Conflicts",
                "Accepted" => "Saved",
                _ => filter,
            };
            let label = format!("{visible} {count}");
            assert!(
                rt.elements().iter().any(|el| {
                    !el.exiting
                        && el.key.as_deref() == Some(&format!("memory-view-{filter}"))
                        && el.label.as_deref() == Some(&label)
                }),
                "Missing {label}"
            );
        };
        let check_view = |rt: &mut Runtime<State>, filter: &str, ids: &[&str]| {
            assert_count(rt, filter, ids.len());
            press(rt, &format!("memory-view-{filter}"));
            assert_eq!(rt.state.memory.shown_ids(), ids, "{filter} rows");
        };

        rt.frame(0.0);
        press(&mut rt, "view-memory");
        wait_for_refresh(&mut rt);
        assert!(rt.state.on_memory());
        check_view(&mut rt, "Pending", &["sample"]);
        check_view(&mut rt, "Review", &["conflict"]);
        check_view(&mut rt, "Accepted", &["saved"]);
        check_view(&mut rt, "All", &["conflict", "sample", "saved"]);

        assert!(rt.find("memory-layout-List").is_some());
        press(&mut rt, "memory-layout-List");
        press(&mut rt, "memory-collapse-Decision");
        assert_eq!(rt.state.memory.shown_ids(), ["conflict", "sample"]);
        assert_count(&rt, "All", 3);
        assert_count(&rt, "Accepted", 1);
        press(&mut rt, "memory-collapse-Decision");
        rt.update(|s, _| s.set_memory_layout(LayoutChoice::Auto));
        settle(&mut rt);

        click(&mut rt, "mem-search");
        rt.key(Key::Text("SIDE DOOR".into()).into());
        settle(&mut rt);
        check_view(&mut rt, "Pending", &["sample"]);
        check_view(&mut rt, "Review", &[]);
        check_view(&mut rt, "Accepted", &[]);
        check_view(&mut rt, "All", &["sample"]);

        rt.update(|s, _| s.open_check());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let date = parse_day(SAVED_AT).unwrap();
        click(&mut rt, &format!("diary-fold-{date}:outcomes"));
        press(&mut rt, &format!("diary-memory-{date}-saved"));
        wait_for_refresh(&mut rt);
        assert_eq!(rt.state.memory.shown_ids(), ["saved"]);
        check_view(&mut rt, "All", &["conflict", "sample", "saved"]);

        check_view(&mut rt, "Pending", &["sample"]);
        assert!(rt.find("memory-deck-card").is_some());
        assert!(rt.find("memory-deck-Accept").is_some());
        press(&mut rt, "memory-deck-Accept");
        wait_for_refresh(&mut rt);
        check_view(&mut rt, "Pending", &[]);
        check_view(&mut rt, "Accepted", &["memory-sample", "saved"]);
        isolated_process::acknowledge_pass();
    }
}
