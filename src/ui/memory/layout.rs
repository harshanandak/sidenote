use super::*;

pub(super) fn pending_only(tab: Tab) -> bool {
    matches!(tab, Tab::Review | Tab::Conflicts)
}

pub(super) fn proposals(
    m: &MemState,
    kind: Option<RecordType>,
) -> impl Iterator<Item = &PendingProposal> {
    let query = m.search.text.trim().to_lowercase();
    m.shown_proposals(kind).filter(move |pp| {
        let pr = &pp.proposal;
        m.tab != Tab::Accepted
            && (m.tab != Tab::All || !m.diary_claim_only)
            && (m.tab != Tab::Conflicts || pr.op == ProposalOp::Supersede)
            && (pending_only(m.tab) || m.scope == Scope::Active)
            && m.project
                .as_ref()
                .is_none_or(|p| pr.project.as_ref() == Some(p))
            && (query.is_empty()
                || pr.text.to_lowercase().contains(&query)
                || pr.rationale.to_lowercase().contains(&query))
    })
}

pub(super) fn toolbar(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let tab = s.memory.tab;
    let filters = row().w_full().flex_wrap().gap(8.0).items_center().children(
        [
            ("Pending", Tab::Review),
            ("Review", Tab::Conflicts),
            ("All", Tab::All),
            ("Accepted", Tab::Accepted),
        ]
        .into_iter()
        .map(|(name, choice)| {
            button(name, format!("memory-view-{name}"), tab == choice, p)
                .on_press(move |s: &mut State| s.set_memory_view(choice))
        }),
    );
    landing::toolbar(s, k, p, layer)
        .child(roles::CONTROL.wrap("Auto · List", p.soft))
        .child(filters)
        .children(s.memory.diary_claim_only.then(|| {
            button("Saved claims from Diary ×", "memory-clear-diary", false, p)
                .label("Clear Saved claims from Diary")
                .on_press(State::clear_diary_claim_scope)
        }))
}
