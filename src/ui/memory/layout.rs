use super::*;
use sidenote::core::UiPrefs;

pub(super) fn pending_only(tab: Tab) -> bool {
    matches!(tab, Tab::Review | Tab::Conflicts)
}

fn effective(m: &MemState) -> MemoryLayout {
    match m.layout {
        MemoryLayout::Auto if m.person.is_some() => MemoryLayout::Ledger,
        MemoryLayout::Auto if pending_only(m.tab) => MemoryLayout::Deck,
        MemoryLayout::Auto => MemoryLayout::Matrix,
        forced => forced,
    }
}

pub(super) fn uses_cards(m: &MemState) -> bool {
    !m.migrated || effective(m) == MemoryLayout::Deck
}

pub(super) fn matches_person(m: &MemState, people: &[String]) -> bool {
    m.person
        .as_ref()
        .is_none_or(|person| people.contains(person))
}

pub(super) fn proposals(m: &MemState) -> impl Iterator<Item = &PendingProposal> {
    let query = m.search.text.trim().to_lowercase();
    m.proposals.iter().filter(move |pp| {
        let pr = &pp.proposal;
        (m.tab != Tab::Accepted)
            && (m.tab != Tab::Conflicts || pr.op == ProposalOp::Supersede)
            && (!matches!(m.tab, Tab::Kind(kind) if pr.record_type != kind))
            && (pending_only(m.tab) || m.scope == Scope::Active)
            && m.project
                .as_ref()
                .is_none_or(|p| pr.project.as_ref() == Some(p))
            && matches_person(m, &pr.people)
            && m.matches_meeting(&pr.sources)
            && (query.is_empty()
                || pr.text.to_lowercase().contains(&query)
                || pr.rationale.to_lowercase().contains(&query))
    })
}

pub(super) fn toolbar(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    use MemoryLayout::{Auto, Deck, Ledger, Matrix};
    let m = &s.memory;
    let layout_name = |layout| match layout {
        Auto => "Auto",
        Deck => "Deck",
        Matrix => "Matrix",
        Ledger => "Ledger",
    };
    let controls = || row().w_full().flex_wrap().gap(8.0).items_center();
    let layouts = controls()
        .child(roles::CONTROL.wrap("Layout", p.soft))
        .children([Auto, Deck, Matrix, Ledger].into_iter().map(|choice| {
            let name = layout_name(choice);
            let label = if choice == Auto && m.layout == Auto {
                format!("Auto · {}", layout_name(effective(m)))
            } else {
                name.into()
            };
            let key = format!("memory-layout-{name}");
            button(label, key, m.layout == choice, p).on_press(move |s: &mut State| {
                if UiPrefs::save_memory_layout(&s.store.root, choice).is_ok() {
                    s.memory.layout = choice;
                } else {
                    s.memory.notice = Some("Could not save the Memory layout.".into());
                }
            })
        }))
        .children((m.layout != Auto).then(|| dot(7.0, p.warn).label("Layout override")));
    let filters = controls().children(
        [
            ("Pending", Tab::Review),
            ("Review", Tab::Conflicts),
            ("All", Tab::All),
            ("Accepted", Tab::Accepted),
        ]
        .into_iter()
        .map(|(name, tab)| {
            button(name, format!("memory-view-{name}"), m.tab == tab, p)
                .on_press(move |s: &mut State| s.memory.tab = tab)
        }),
    );
    landing::toolbar(s, k, p, layer).children([layouts, filters])
}
