use super::*;
use crate::ui::{cards, widgets::ButtonDisabled};

const ACTIONS: [(&str, &str); 4] = [
    ("Dismiss", "d"),
    ("Skip", "s"),
    ("Edit", "e"),
    ("Accept", "a"),
];

pub(super) fn note(pp: &PendingProposal) -> &str {
    pp.proposal
        .sources
        .iter()
        .find_map(|source| {
            let MemorySource::Meeting { reference } = source else {
                return None;
            };
            let reference = reference.strip_prefix("[[")?.strip_suffix("]]")?;
            Some(reference.split_once('@').map_or(reference, |(id, _)| id))
        })
        .unwrap_or_default()
}

pub(super) fn body(s: &State, lay: Lay, width: f32, p: Palette) -> El {
    let m = &s.memory;
    if !layout::pending_only(m.tab) {
        return proposal_list(s, lay, p);
    }
    let mut waiting: Vec<_> = layout::proposals(m, m.kind).collect();
    if waiting.is_empty() {
        return proposal_list(s, lay, p);
    }
    waiting.sort_by_key(|pp| note(pp));
    let index = waiting
        .iter()
        .position(|pp| Some(&pp.proposal.id) == m.cursor.as_ref())
        .unwrap_or(0);
    let pp = waiting[index];
    let next = waiting[(index + 1) % waiting.len()];
    let queue = col()
        .key("memory-deck-queue")
        .gap(4.0)
        .child(roles::NAME.wrap("Waiting, by note", p.ink))
        .children(waiting.chunk_by(|a, b| note(a) == note(b)).map(|group| {
            let id = note(group[0]);
            let title = if id.is_empty() {
                "No meeting source"
            } else {
                s.meetings
                    .iter()
                    .find(|meeting| meeting.id == id)
                    .map_or(id, |meeting| meeting.title.as_str())
            };
            let first = group[0].proposal.id.clone();
            button(
                format!("{title} ({})", group.len()),
                format!("memory-deck-note-{id}"),
                note(pp) == id,
                p,
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if !s.memory.editing && !s.block_comment_change(None) {
                    s.memory.cancel_comment();
                    s.close_record();
                    s.memory.cursor = Some(first.clone());
                    tx.focus_when_shown("memory-deck-card", tx.focus_visible());
                }
            })
        }));
    let card = card(s, pp, &next.proposal.id, p);
    let content = if width < 520.0 {
        col().child(card).child(queue)
    } else {
        row()
            .child(queue.w(180.0).min_w(180.0))
            .child(card.w(0.0).grow(1.0))
    };
    content.w_full().mt(10.0).gap(12.0)
}

fn diff_block(s: &State, pp: &PendingProposal, p: Palette) -> El {
    let pr = &pp.proposal;
    let target_text = pr
        .target_id
        .as_deref()
        .and_then(|id| s.memory.record(id))
        .and_then(|r| r.text.clone())
        .unwrap_or_default();
    let after_text = pp.revision_text().unwrap_or(&pr.text).to_owned();
    let (before, after) = match pr.op {
        ProposalOp::Add => (None, ("New claim", after_text)),
        ProposalOp::Confirm => (
            Some(("Claim now", target_text)),
            (
                "After",
                format!(
                    "Same claim, confirmed {}, with the new source below.",
                    s.memory.today.format("%-d %b %Y")
                ),
            ),
        ),
        ProposalOp::Supersede => (
            Some(("Claim now", target_text)),
            ("Replaced by", after_text),
        ),
        ProposalOp::Retire => (
            Some(("Claim now", target_text)),
            ("After", "Retired. The text stays in history.".into()),
        ),
    };
    before_after_block(before, after, p)
}

fn warning(s: &State, pr: &sidenote::core::memory::MemoryProposal) -> Option<&'static str> {
    let target = pr.target_id.as_deref().and_then(|id| s.memory.record(id));
    if pr.op != ProposalOp::Add && target.is_none() {
        Some("The claim this refers to is gone or no longer active. Accepting will refuse.")
    } else if target.is_some_and(|t| !pr.matches_target_version(t)) {
        Some("This claim changed after the check suggested it. Accepting will refuse.")
    } else {
        None
    }
}

fn card(s: &State, pp: &PendingProposal, next: &str, p: Palette) -> El {
    let pr = &pp.proposal;
    let shown = Rc::new(pp.clone());
    let next = Rc::<str>::from(next);
    let handle = move |s: &mut State, action: &str, tx: &mut Tx| act(s, &shown, &next, action, tx);
    let keys = handle.clone();
    cards::panel(p)
        .key("memory-deck-card")
        .px(16.0)
        .py(12.0)
        .gap(12.0)
        .focusable(true)
        .role("group")
        .label("Pending proposal")
        .on_key(move |s: &mut State, event, tx| {
            if s.memory.typing()
                || event.mods.cmd
                || event.mods.alt
                || event.mods.ctrl
                || event.mods.logo
                || tx.key_repeat()
            {
                return false;
            }
            let Key::Text(key) = &event.key else {
                return false;
            };
            let Some((_, action)) = ACTIONS
                .iter()
                .find(|(_, action)| key.eq_ignore_ascii_case(action))
            else {
                return false;
            };
            keys(s, action, tx);
            true
        })
        .child(
            row()
                .flex_wrap()
                .gaps(6.0, 6.0)
                .child(badge(op_name(pr.op), p.ink, Some(p.chip)))
                .child(badge(kind_one(pr.record_type), p.soft, Some(p.chip))),
        )
        .child(diff_block(s, pp, p))
        .child(spaced_caps("Why the check suggests it", p))
        .child(roles::SMALL.wrap(&pr.rationale, p.ink))
        .children(warning(s, pr).map(|text| roles::SMALL.medium().wrap(text, p.warn)))
        .child(source_block(s, &pr.sources, "memory-deck", p))
        .children(
            s.memory
                .errors
                .get(&pr.id)
                .map(|error| roles::SMALL.wrap(error, p.warn).role("alert")),
        )
        .child(
            row()
                .flex_wrap()
                .gap(8.0)
                .children(ACTIONS.map(|(name, action)| {
                    let handle = handle.clone();
                    button(
                        format!("{name} {}", action.to_uppercase()),
                        format!("memory-deck-{name}"),
                        action == "a",
                        p,
                    )
                    .button_disabled(action == "a" && unapplied_comment(pp))
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| handle(s, action, tx))
                })),
        )
}

fn act(s: &mut State, pp: &PendingProposal, next: &str, action: &str, tx: &mut Tx) {
    let id = &pp.proposal.id;
    if s.memory.refresh_pending || s.memory.editing {
        s.memory.notice = Some("Finish the current Memory edit or wait for the update.".into());
        return;
    }
    if s.block_comment_change(None) {
        return;
    }
    match action {
        "e" => {
            s.open_record(id);
            s.memory.comment_for = Some(id.clone());
            s.memory.comment = TextEdit::new(pp.comment.as_deref().unwrap_or_default());
            tx.focus_when_shown("memory-comment-input", true);
            return;
        }
        "a" if !unapplied_comment(pp) => s.proposal_accept(pp, AcceptChoice::Shown),
        "d" => s.proposal_reject(id),
        "s" => {}
        _ => return,
    }
    if action == "s" || !s.memory.errors.contains_key(id) {
        s.memory.cancel_comment();
        s.close_record();
        s.memory.cursor = Some(next.to_owned());
        tx.focus_when_shown("memory-deck-card", tx.focus_visible());
    }
}
