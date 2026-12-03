use super::*;

pub(super) fn pending_only(tab: Tab) -> bool {
    matches!(tab, Tab::Review | Tab::Conflicts)
}

pub(super) fn proposals(
    m: &MemState,
    kind: Option<RecordType>,
) -> impl Iterator<Item = &PendingProposal> {
    proposals_in(m, kind, m.tab)
}

fn proposals_in(
    m: &MemState,
    kind: Option<RecordType>,
    tab: Tab,
) -> impl Iterator<Item = &PendingProposal> {
    let query = m.search.text.trim().to_lowercase();
    m.shown_proposals(kind).filter(move |pp| {
        let pr = &pp.proposal;
        tab != Tab::Accepted
            && (tab != Tab::All || !m.diary_claim_only)
            && (tab != Tab::Conflicts || pr.op == ProposalOp::Supersede)
            && (pending_only(tab) || m.scope == Scope::Active)
            && m.project
                .as_ref()
                .is_none_or(|p| pr.project.as_ref() == Some(p))
            && (query.is_empty()
                || pr.text.to_lowercase().contains(&query)
                || pr.rationale.to_lowercase().contains(&query))
    })
}

pub(super) fn toolbar(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let m = &s.memory;
    let filters = row().w_full().flex_wrap().gap(8.0).items_center().children(
        [
            ("Pending", Tab::Review),
            ("Review", Tab::Conflicts),
            ("All", Tab::All),
            ("Accepted", Tab::Accepted),
        ]
        .into_iter()
        .map(|(name, choice)| {
            let count = proposals_in(m, m.kind, choice).count()
                + if pending_only(choice) {
                    0
                } else {
                    m.records
                        .iter()
                        .filter(|r| m.shown_record(r, choice))
                        .count()
                };
            button(
                format!("{name} {count}"),
                format!("memory-view-{name}"),
                m.tab == choice,
                p,
            )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{self, isolated_process, theme};
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::{
        self,
        memory::{MemoryFile, MigrationInfo},
    };
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn memory_view_counts_follow_the_filtered_rows() {
        if isolated_process::run(
            "SIDENOTE_MEMORY_COUNTS_TEST",
            "ui::memory::layout::tests::memory_view_counts_follow_the_filtered_rows",
            |root| {
                let proposal = sample_proposal();
                let mut conflict = proposal.clone();
                conflict.proposal.id = "conflict".into();
                conflict.proposal.op = ProposalOp::Supersede;
                let saved = serde_json::from_value(serde_json::json!({
                    "id": "saved", "type": "decision", "text": "Synthetic lunch break",
                    "sources": [], "status": "active", "basis": "source_supported",
                    "updated_at": "2026-11-01T00:00:00Z", "source_fingerprint": "saved"
                }))
                .unwrap();
                let file = MemoryFile {
                    records: vec![saved],
                    proposals: vec![proposal, conflict],
                    migration: Some(MigrationInfo {
                        version: 1,
                        source_path: "synthetic".into(),
                        fingerprint: "fixture".into(),
                        accepted_at: "2026-11-01T00:00:00Z".into(),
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
        state.app_w.set(1320.0);
        ui::scene_sidebar(&mut state, true);
        let mut rt = Runtime::with_text(
            state,
            ui::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
        );
        rt.on_key = Some(ui::on_key);
        rt.poll = Some(ui::poll);
        let press = |rt: &mut Runtime<State>, id: &str| {
            rt.update(|_, tx| tx.focus(id, true));
            rt.frame(0.0);
            rt.key(Key::Text(" ".into()).into());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        rt.frame(0.0);
        press(&mut rt, "view-memory");
        let deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.memory.refresh_pending {
            assert!(Instant::now() < deadline, "Memory refresh timed out");
            std::thread::sleep(Duration::from_millis(1));
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.on_memory());
        for (filter, count) in [("Pending", 2), ("Review", 1), ("All", 3), ("Accepted", 1)] {
            let label = format!("{filter} {count}");
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| !el.exiting && el.text.as_deref() == Some(&label)),
                "Missing {label}"
            );
            press(&mut rt, &format!("memory-view-{filter}"));
            assert_eq!(rt.state.memory.shown_ids().len(), count);
        }
        isolated_process::acknowledge_pass();
    }
}
