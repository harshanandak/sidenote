//! Memory search, filters, and the actions that accompany the list.
use super::*;
use crate::ui::kit::tokens::{Elevation, Radius, Size, Space};
use crate::ui::widgets::{ButtonDisabled, keycap};
use crate::ui::{cards, icons};

pub(super) fn count(s: &State, p: Palette, counts: &layout::FilterCounts) -> El {
    let (pending, review, all, accepted) = (counts[0].2, counts[1].2, counts[2].2, counts[3].2);
    let waiting = (pending > 0).then(|| format!("{pending} waiting"));
    let remembered = (accepted > 0).then(|| format!("{accepted} remembered"));
    let parts: Vec<String> = match s.memory.tab {
        Tab::Review => vec![
            waiting,
            (review > 0).then(|| format!("{review} disagree")),
            remembered,
        ],
        Tab::Conflicts => {
            vec![(review > 0).then(|| format!("{review} disagree with what is remembered"))]
        }
        Tab::All => vec![
            (all > 0).then(|| plural(all, "fact", "facts")),
            waiting,
            remembered,
        ],
        Tab::Accepted => vec![remembered],
    }
    .into_iter()
    .flatten()
    .collect();
    let text = if parts.is_empty() {
        "Nothing needs you right now.".to_string()
    } else {
        parts.join(" \u{b7} ")
    };
    roles::SMALL.line(text, p.soft).key("memory-count")
}

pub(super) fn search(s: &State, k: &Kit, p: Palette) -> El {
    TextInput::new(&s.memory.search)
        .disabled(s.memory.dirty_proposal().is_some())
        .plain()
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(icons::ROW)
        .placeholder("Search memory")
        .on_edit(|s: &mut State| &mut s.memory.search)
        .on_change(|s: &mut State, _| s.clear_diary_claim_scope())
        .on_key(search_key)
        .on_submit(|s: &mut State, _| {
            let q = s.memory.search.text.clone();
            if s.has_agent() {
                // The answer shows under the Ask dock on this page.
                s.send(&q);
            } else {
                s.memory.result = Some(
                    "Choose a helper in Settings to ask about memory. You can still search here."
                        .into(),
                );
            }
        })
        .height(Size::CONTROL)
        .build(k)
        .key("mem-search")
        .border(Elevation::RING_SPREAD, p.line)
        .radius(Radius::ROW)
        .fill(p.card)
        .min_w(Space::X0)
}

pub(super) fn filter_menu(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let m = &s.memory;
    let open = m.filter_menu;
    let trigger = crate::ui::widgets::button(
        "Filter \u{25be}",
        "memory-filter",
        crate::ui::widgets::ButtonRole::Secondary,
        p,
    )
    .expanded(open)
    .on_press(move |s: &mut State| {
        s.memory.filter_menu = !s.memory.filter_menu;
    });
    let mut menu = Menu::new("memory-filter-menu")
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomStart)
        .min_width(240.0);
    if open {
        menu = menu
            .on_close(|s: &mut State| s.memory.filter_menu = false)
            .group_label("Type");
        for (name, kind) in [("All types", None)]
            .into_iter()
            .chain(KINDS.into_iter().map(|t| (kind_label(t), Some(t))))
        {
            let count = if layout::pending_only(m.tab) {
                layout::proposals(m, kind).count()
            } else {
                m.records
                    .iter()
                    .filter(|r| {
                        r.status != RecordStatus::Forgotten
                            && kind.is_none_or(|t| r.record_type == t)
                    })
                    .count()
            };
            menu = menu.item(
                MenuItem::new(format!("{name} ({count})"))
                    .checked(m.kind == kind)
                    .on_select(move |s: &mut State| s.set_memory_kind(kind)),
            );
        }
        menu = menu.separator().group_label("State");
        for (name, scope) in [
            ("Active", Scope::Active),
            ("Not recently confirmed", Scope::NeedsReview),
            ("Retired and superseded", Scope::Retired),
        ] {
            menu = menu.item(
                MenuItem::new(name)
                    .checked(m.tab == Tab::All && m.scope == scope)
                    .on_select(move |s: &mut State| {
                        s.apply_memory_filter(|m| {
                            m.tab = Tab::All;
                            m.scope = scope;
                        });
                    }),
            );
        }
        menu = menu.separator().group_label("Project");
        menu = menu.item(
            MenuItem::new("All projects")
                .checked(m.project.is_none())
                .on_select(|s: &mut State| {
                    s.apply_memory_filter(|m| m.project = None);
                }),
        );
        for project in m.projects() {
            let count = m
                .records
                .iter()
                .filter(|r| {
                    r.project.as_ref() == Some(&project) && r.status != RecordStatus::Forgotten
                })
                .count();
            menu = menu.item(
                MenuItem::new(format!("{project} ({count})"))
                    .checked(m.project.as_ref() == Some(&project))
                    .on_select(move |s: &mut State| {
                        s.apply_memory_filter(|m| m.project = Some(project.clone()));
                    }),
            );
        }
    }
    menu.build(k, layer)
}

fn hint_item(cap: &str, label: &str, p: Palette) -> El {
    row()
        .gap(Space::X4)
        .items_center()
        .child(keycap(cap, p))
        .child(roles::META.line(label, p.faint))
}

pub(super) fn key_hints(s: &State, p: Palette) -> El {
    let mut hints = row()
        .key("memory-key-hints")
        .flex_wrap()
        .gaps(Space::X12, Space::X4)
        .min_h(Space::X26)
        .items_center()
        .child(hint_item("J K", "move", p))
        .child(hint_item("Enter", "open", p));
    if layout::pending_only(s.memory.tab)
        && s.memory.layout() == layout::EffectiveLayout::Deck
        && layout::proposals(&s.memory, s.memory.kind).next().is_some()
    {
        hints = hints
            .child(hint_item("S", "skip", p))
            .child(hint_item("E", "edit", p));
    }
    if layout::has_selected_proposal(s) {
        hints = hints
            .child(hint_item("A", "accept", p))
            .child(hint_item("D", "dismiss", p));
    }
    if !s.memory.last_decision.is_empty() {
        hints = hints.child(hint_item("Z", "undo", p));
    }
    hints
}

pub(super) fn chips(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let m = &s.memory;
    let mut active = row()
        .flex_wrap()
        .gap(crate::ui::kit::tokens::Space::X6)
        .items_center()
        .child(filter_menu(s, k, p, layer));
    let mut any = false;
    if let Some(kind) = m.kind {
        any = true;
        let label = kind_label(kind);
        active = active.child(
            crate::ui::widgets::button(
                format!("Type: {label} \u{d7}"),
                "memory-clear-type",
                crate::ui::widgets::ButtonRole::Secondary,
                p,
            )
            .h(28.0)
            .label(format!("Remove type filter: {label}"))
            .on_press(|s: &mut State| s.set_memory_kind(None)),
        );
    }
    if m.tab == Tab::All && m.scope != Scope::Active {
        any = true;
        let label = if m.scope == Scope::NeedsReview {
            "Needs review"
        } else {
            "Retired"
        };
        active = active.child(
            crate::ui::widgets::button(
                format!("State: {label} \u{d7}"),
                "memory-clear-state",
                crate::ui::widgets::ButtonRole::Secondary,
                p,
            )
            .h(28.0)
            .label("Remove state filter")
            .on_press(|s: &mut State| {
                s.apply_memory_filter(|m| m.scope = Scope::Active);
            }),
        );
    }
    if let Some(project) = &m.project {
        any = true;
        active = active.child(
            crate::ui::widgets::button(
                format!("Project: {project} \u{d7}"),
                "memory-clear-project",
                crate::ui::widgets::ButtonRole::Secondary,
                p,
            )
            .h(28.0)
            .label(format!("Remove project filter: {project}"))
            .on_press(|s: &mut State| {
                s.apply_memory_filter(|m| m.project = None);
            }),
        );
    }
    if m.person.is_some() {
        any = true;
    }
    if m.meeting.is_some() {
        any = true;
        active = active.child(
            crate::ui::widgets::button(
                "From meeting \u{d7}",
                "memory-clear-meeting",
                crate::ui::widgets::ButtonRole::Secondary,
                p,
            )
            .h(28.0)
            .label("Remove meeting filter")
            .on_press(|s: &mut State| {
                s.apply_memory_filter(|m| m.meeting = None);
            }),
        );
    }
    if any {
        active = active.child(
            crate::ui::widgets::quiet_button("Clear all", "memory-clear-all", p).on_press(
                |s: &mut State| {
                    let clear_kind = s.memory.kind.is_some();
                    if s.change_memory_filters(|m| {
                        m.tab = Tab::All;
                        m.kind = None;
                        m.scope = Scope::Active;
                        m.project = None;
                        m.meeting = None;
                        m.person = None;
                        m.person_menu = false;
                        m.person_query = TextEdit::default();
                    }) {
                        s.write_memory_filters(clear_kind);
                    }
                },
            ),
        );
    }
    active
}

fn sources(s: &State, values: &[MemorySource], prefix: &str, p: Palette) -> El {
    let mut out = col().w_full().gap(2.0).children(source_rows(
        s,
        values.iter().map(MemorySource::reference),
        &format!("{prefix}-source"),
        p,
    ));
    if values.is_empty() {
        out = out.child(roles::META.wrap("No source recorded", p.faint));
    }
    out
}

fn proposal(s: &State, k: &Kit, pp: &PendingProposal, p: Palette) -> El {
    let pr = &pp.proposal;
    let target = pr.target_id.as_deref().and_then(|id| s.memory.record(id));
    let id = pr.id.clone();
    let shown = pp.clone();
    let reject_id = id.clone();
    let (title, yes, no) = match pr.op {
        ProposalOp::Add => ("Add this to memory?", "Add to memory", "Leave out"),
        ProposalOp::Supersede => (
            "Which version should Sidenote keep?",
            "Use suggestion",
            "Keep current",
        ),
        ProposalOp::Confirm => ("Confirm this memory?", "Confirm", "Keep as is"),
        ProposalOp::Retire => ("Close this item?", "Close item", "Keep open"),
    };
    let commented = pp.can_rewrite() && pp.comment.is_some();
    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .child(roles::NAME.wrap(title, p.ink))
        .children(
            pp.revision_text()
                .is_none()
                .then(|| roles::SMALL.wrap(&pr.rationale, p.soft)),
        );
    if let Some(target) = target {
        body = body
            .child(roles::SMALL.wrap(
                format!(
                    "Current: {}",
                    plain(target.text.as_deref().unwrap_or_default())
                ),
                p.ink,
            ))
            .child(sources(
                s,
                &target.sources,
                &format!("need-{id}-current"),
                p,
            ));
    }
    body = body
        .children(
            pp.revision_text()
                .is_none()
                .then(|| roles::SMALL.wrap(format!("Suggested: {}", pr.text), p.ink)),
        )
        .child(sources(s, &pr.sources, &format!("need-{id}-suggested"), p))
        .children(proposal_comment(s, pp, p));
    body = body.child(
        row()
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .child(
                button(
                    if commented { "Accept" } else { yes },
                    format!("memory-accept-{id}"),
                    true,
                    p,
                )
                .button_disabled(!s.memory.migrated || unapplied_comment(pp))
                .on_press(move |s: &mut State| s.proposal_accept(&shown, AcceptChoice::Shown)),
            )
            .children(original_button(
                &s.memory,
                pp,
                format!("memory-accept-original-{id}"),
                p,
            ))
            .child(
                button(
                    if commented { "Reject" } else { no },
                    format!("memory-reject-{id}"),
                    false,
                    p,
                )
                .border(1.0, p.line)
                .on_press(move |s: &mut State| s.proposal_reject(&reject_id)),
            ),
    );
    if !matches!(s.memory.panel_target(), Some(PanelTarget::Proposal(current)) if current.proposal.id == id)
    {
        body = comment_editor(body, s, k, pp, p);
    }
    proposal_card(s, body, &id, p)
}

pub(super) fn comment_editor(
    mut body: El,
    s: &State,
    k: &Kit,
    pp: &PendingProposal,
    p: Palette,
) -> El {
    let id = &pp.proposal.id;
    if s.memory.comment_for.as_deref() == Some(id) {
        let submit_id = id.clone();
        let save_id = id.clone();
        body = body
            .child(
                TextInput::new(&s.memory.comment)
                    .placeholder(if pp.can_rewrite() {
                        "Add a correction or context"
                    } else {
                        "Add a note to this decision"
                    })
                    .on_edit(|s: &mut State| &mut s.memory.comment)
                    .on_change(|_: &mut State, tx| {
                        tx.focus_when_shown("memory-comment-input", tx.focus_visible())
                    })
                    .on_submit(move |s: &mut State, _| s.memory_comment_save(&submit_id))
                    .height(36.0)
                    .build(k)
                    .key("memory-comment-input")
                    .focus_return("mem-search")
                    .w_full(),
            )
            .child(
                button("Save comment", "memory-comment-save", true, p)
                    .on_press(move |s: &mut State| s.memory_comment_save(&save_id)),
            )
            .child(
                button("Cancel comment", "memory-comment-cancel", false, p)
                    .on_press(|s: &mut State| s.memory.cancel_comment()),
            );
    } else {
        let initial = pp.comment.clone().unwrap_or_default();
        let comment_id = id.clone();
        body = body.child(
            button(
                if pp.comment.is_some() {
                    "Edit comment"
                } else {
                    "Add a comment for Sidenote"
                },
                format!("memory-comment-{id}"),
                false,
                p,
            )
            .on_press(move |s: &mut State| {
                if s.block_comment_change(None) || s.memory.editing {
                    return;
                }
                if s.memory.cursor.as_ref() != Some(&comment_id) {
                    s.close_record();
                }
                s.memory.comment_for = Some(comment_id.clone());
                s.memory.comment = TextEdit::new(&initial);
            }),
        );
    }
    body
}

fn proposal_card(s: &State, mut body: El, id: &str, p: Palette) -> El {
    if let Some(error) = s.memory.errors.get(id) {
        body = body.child(roles::SMALL.wrap(error, p.warn).role("alert"));
    }
    if !s.memory.migrated {
        body = body.child(roles::META.wrap(
            "Accept the migration above before accepting this proposal.",
            p.soft,
        ));
    }
    cards::panel(p).key(format!("memory-need-{id}")).child(
        cards::row_shell()
            .items_start()
            .child(cards::icon_tile(&icons::HELP, p))
            .child(body),
    )
}
fn recent(s: &State, p: Palette) -> El {
    let mut out = col().w_full().gap(8.0);
    let mut events: Vec<_> = s
        .memory
        .history
        .iter()
        .rev()
        .filter(|e| {
            !e.undone
                && matches!(
                    e.operation.as_str(),
                    "accept_proposal" | "reject_proposal" | "edit" | "confirm" | "retire"
                )
                && DateTime::parse_from_rfc3339(&e.at).is_ok_and(|at| {
                    let age = Local::now().signed_duration_since(at);
                    age >= chrono::Duration::zero() && age <= chrono::Duration::days(7)
                })
        })
        .collect();
    events.sort_by_key(|e| std::cmp::Reverse(DateTime::parse_from_rfc3339(&e.at).ok()));
    if events.is_empty() {
        return out;
    }
    out = out.mt(20.0);
    out = out.child(
        roles::GROUP
            .wrap("Recent changes you approved", p.soft)
            .mt(10.0),
    );
    let mut card = cards::panel(p);
    for (i, e) in events.into_iter().enumerate() {
        if i > 0 {
            card = card.child(hairline(p));
        }
        let title = e.decision.as_ref().and_then(|d| d.text.as_deref());
        let operation = event_name(&e.operation);
        let time = DateTime::parse_from_rfc3339(&e.at)
            .map(|d| d.with_timezone(&Local).format("%-d %b, %H:%M").to_string())
            .unwrap_or_else(|_| e.at.clone());
        let mut copy = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(roles::NAME.wrap(title.unwrap_or(&operation), p.ink))
            .child(roles::META.wrap(
                title.map_or_else(|| time.clone(), |_| format!("{operation} · {time}")),
                p.soft,
            ));
        if let Some(label) = e.comment_label {
            copy = copy.child(roles::META.wrap(label, p.soft));
        }
        if let Some(decision) = &e.decision {
            if let Some(comment) = &decision.comment {
                copy = copy.child(roles::SMALL.wrap(comment, p.soft));
            }
            copy = copy.child(sources(s, &decision.sources, &format!("recent-{i}"), p));
        }
        if let Some(error) = s.memory.errors.get(&e.record_id) {
            copy = copy.child(roles::SMALL.wrap(error, p.warn).role("alert"));
        }
        let mut line = cards::row_shell()
            .flex_wrap()
            .child(cards::icon_tile(&icons::FLAG, p))
            .child(copy);
        if e.can_undo {
            let record = e.record_id.clone();
            let at = e.at.clone();
            line = line.child(
                button("Undo", format!("memory-undo-{i}"), false, p).on_press(
                    move |s: &mut State, tx: &mut rune::Tx| s.memory_undo(&record, &at, tx),
                ),
            );
        }
        card = card.child(line);
    }
    out.child(card)
        .child(roles::META.wrap("The last 7 days.", p.faint))
}

fn legacy_comments(s: &State, p: Palette) -> Option<El> {
    if s.memory.comments_not_used.is_empty() {
        return None;
    }
    let mut list = col()
        .w_full()
        .gap(8.0)
        .key("memory-comments-not-used")
        .child(roles::GROUP.wrap("Your comment was not used", p.soft));
    for (id, comment) in &s.memory.comments_not_used {
        let Some(text) = s.memory.record(id).and_then(|r| r.text.as_deref()) else {
            continue;
        };
        let edit = id.clone();
        let confirm = id.clone();
        list = list.child(
            cards::panel(p).child(
                cards::row_shell()
                    .flex_wrap()
                    .child(cards::copy(roles::NAME.wrap(text, p.ink), comment, p))
                    .child(
                        button("Edit", format!("memory-legacy-edit-{id}"), false, p).on_press(
                            move |s: &mut State| {
                                if s.block_comment_change(None) {
                                    return;
                                }
                                s.memory.tab = Tab::All;
                                s.open_memory_detail(&edit, false);
                                s.memory_edit_start(&edit);
                            },
                        ),
                    )
                    .child(
                        button("Confirm", format!("memory-legacy-confirm-{id}"), false, p)
                            .on_press(move |s: &mut State| {
                                s.memory_confirm(&confirm);
                            }),
                    ),
            ),
        );
    }
    Some(list)
}

pub(super) fn migration_proposals(s: &State, k: &Kit, p: Palette) -> El {
    let m = &s.memory;
    let query = m.search.text.trim().to_lowercase();
    let pending: Vec<_> = m
        .proposals
        .iter()
        .filter(|pp| {
            query.is_empty()
                || format!("{} {}", pp.proposal.text, pp.proposal.rationale)
                    .to_lowercase()
                    .contains(&query)
        })
        .collect();
    col()
        .w_full()
        .gap(12.0)
        .children(pending.into_iter().map(|pp| proposal(s, k, pp, p)))
}

pub(super) fn history(s: &State, p: Palette) -> El {
    col()
        .w_full()
        .gap(12.0)
        .children(legacy_comments(s, p))
        .children(super::settled::section(s, p))
        .child(recent(s, p))
}
