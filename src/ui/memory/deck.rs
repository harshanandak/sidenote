use super::*;
use crate::ui::{
    icons,
    kit::tokens::{Elevation, Radius, Size, Space, corner, row_height},
    theme::display,
    widgets::{ButtonDisabled, keycap},
};

const ACTIONS: [(&str, &str); 4] = [
    ("Dismiss", "d"),
    ("Skip", "s"),
    ("Edit", "e"),
    ("Accept", "a"),
];

const QUEUE_WIDTH: f32 = 244.0;
const CARD_MAX: f32 = 640.0;
const QUEUE_ROW_H: f32 = 34.0;
const X24: f32 = 24.0;
const SHEET_ONE_OPACITY: f32 = 0.85;
const SHEET_TWO_OPACITY: f32 = 0.55;
const STACKED_LAYOUT: f32 = 760.0;

pub(super) fn meeting_parts(reference: &str) -> Option<(&str, Option<&str>)> {
    let reference = reference.strip_prefix("[[")?.strip_suffix("]]")?;
    Some(match reference.split_once('@') {
        Some((id, at)) => (id, Some(at)),
        None => (reference, None),
    })
}

fn first_meeting(sources: &[MemorySource]) -> Option<(&str, Option<&str>)> {
    sources.iter().find_map(|source| {
        let MemorySource::Meeting { reference } = source else {
            return None;
        };
        meeting_parts(reference)
    })
}

fn meeting_source(pp: &PendingProposal) -> Option<(&str, Option<&str>)> {
    first_meeting(&pp.proposal.sources)
}

pub(super) fn first_meeting_id(sources: &[MemorySource]) -> &str {
    first_meeting(sources).map_or("", |(id, _)| id)
}

pub(super) fn note(pp: &PendingProposal) -> &str {
    first_meeting_id(&pp.proposal.sources)
}

pub(super) fn meeting_at(meetings: &[sidenote::core::Meeting], id: &str) -> Option<i64> {
    meetings
        .iter()
        .find(|meeting| meeting.id == id)
        .and_then(|meeting| meeting.started)
        .map(|at| at.timestamp_millis())
}

pub(super) fn ordered<'a>(
    waiting: impl IntoIterator<Item = &'a PendingProposal>,
    meetings: &[sidenote::core::Meeting],
) -> Vec<&'a PendingProposal> {
    let mut ordered: Vec<_> = waiting.into_iter().collect();
    ordered.sort_by_cached_key(|&pp| {
        let id = note(pp);
        (std::cmp::Reverse(meeting_at(meetings, id)), id)
    });
    ordered
}

fn note_title(s: &State, id: &str) -> String {
    note_title_in(&s.meetings, id)
}

pub(super) fn note_title_in(meetings: &[sidenote::core::Meeting], id: &str) -> String {
    if id.is_empty() {
        "No meeting source".into()
    } else {
        meetings
            .iter()
            .find(|meeting| meeting.id == id)
            .map_or(id, |meeting| meeting.title.as_str())
            .into()
    }
}

pub(super) fn note_date(meetings: &[sidenote::core::Meeting], id: &str) -> String {
    meetings
        .iter()
        .find(|meeting| meeting.id == id)
        .and_then(|meeting| meeting.started)
        .map(|started| started.format("%-d %b").to_string())
        .unwrap_or_default()
}

fn conflicts_count(m: &MemState) -> usize {
    let query = m.search.text.trim().to_lowercase();
    m.shown_proposals(m.kind)
        .filter(|pp| {
            let pr = &pp.proposal;
            proposal_tab(pp) == Tab::Conflicts
                && m.project
                    .as_ref()
                    .is_none_or(|p| pr.project.as_ref() == Some(p))
                && (query.is_empty()
                    || pr.text.to_lowercase().contains(&query)
                    || pr.rationale.to_lowercase().contains(&query))
        })
        .count()
}

fn queue_row(
    title: String,
    count: usize,
    key: String,
    selected: bool,
    urgent: bool,
    p: Palette,
) -> El {
    let (role, ink) = if urgent {
        (roles::NAV.bold(), p.warn)
    } else {
        (roles::NAV.medium(), p.ink)
    };
    let mut shell = row()
        .w_full()
        .h(row_height(QUEUE_ROW_H))
        .px(Space::X8)
        .gap(Space::X6)
        .items_center()
        .radius(corner(Radius::ROW))
        .hover(p.chip);
    if selected {
        shell = shell.fill(p.sel);
    }
    if urgent {
        shell = shell.child(icons::draw(&icons::FLAG, icons::INLINE, ink));
    }
    pressable(
        shell
            .child(role.line(title, ink).grow(1.0).min_w(0.0))
            .child(roles::META.line(count.to_string(), p.faint)),
    )
    .key(key)
}

fn selected_pair(s: &State) -> Option<(Vec<&PendingProposal>, usize)> {
    let waiting = ordered(layout::proposals(&s.memory, s.memory.kind), &s.meetings);
    if waiting.is_empty() {
        return None;
    }
    let index = waiting
        .iter()
        .position(|pp| Some(&pp.proposal.id) == s.memory.cursor.as_ref())
        .unwrap_or(0);
    Some((waiting, index))
}

pub(super) fn body(s: &State, width: f32, p: Palette) -> El {
    let m = &s.memory;
    if !layout::pending_only(m.tab) {
        return proposal_list(s, p);
    }
    let Some((waiting, index)) = selected_pair(s) else {
        return proposal_list(s, p);
    };
    let pp = waiting[index];
    let next = waiting[(index + 1) % waiting.len()];
    let current_note = note(pp);
    let in_note: Vec<_> = waiting
        .iter()
        .copied()
        .filter(|item| note(item) == current_note)
        .collect();
    let position = in_note
        .iter()
        .position(|item| item.proposal.id == pp.proposal.id)
        .unwrap_or(0)
        + 1;
    let total = in_note.len();

    let conflicts = conflicts_count(m);
    let mut queue = col()
        .key("memory-deck-queue")
        .gap(Space::X4)
        .child(roles::NAME.wrap("By meeting", p.ink));
    if conflicts > 0 {
        queue = queue.child(
            queue_row(
                "Conflicts".into(),
                conflicts,
                "memory-deck-conflicts".into(),
                m.tab == Tab::Conflicts,
                true,
                p,
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.set_memory_view(Tab::Conflicts);
                tx.focus_when_shown("memory-deck-card", tx.focus_visible());
            }),
        );
    }
    for group in waiting.chunk_by(|a, b| note(a) == note(b)) {
        let id = note(group[0]);
        let title = note_title(s, id);
        let first = group[0].proposal.id.clone();
        queue = queue.child(
            queue_row(
                title,
                group.len(),
                format!("memory-deck-note-{id}"),
                m.tab == Tab::Review && current_note == id,
                false,
                p,
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if !s.memory.editing && !s.block_comment_change(None) {
                    s.memory.cancel_comment();
                    s.close_record();
                    s.memory.cursor = Some(first.clone());
                    tx.focus_when_shown("memory-deck-card", tx.focus_visible());
                }
            }),
        );
    }

    let note_name = note_title(s, current_note);
    let heading = col()
        .w_full()
        .gap(Space::X6)
        .child(
            roles::META
                .line(format!("{note_name}  {position} of {total}"), p.faint)
                .key("memory-deck-position"),
        )
        .child(
            row()
                .w_full()
                .h(Space::X4)
                .radius(Space::X2)
                .fill(p.chip)
                .child(
                    el().w_frac(position as f32 / total as f32)
                        .h_full()
                        .radius(Space::X2)
                        .fill(p.soft),
                ),
        );
    let sheets = (waiting.len() - 1).min(2);
    let mut stack = col().w_full().pb(X24);
    if sheets == 2 {
        stack = stack.child(sheet(
            Space::X32,
            X24,
            Space::X0,
            SHEET_TWO_OPACITY,
            "memory-deck-sheet-2",
            p,
        ));
    }
    if sheets >= 1 {
        stack = stack.child(sheet(
            Space::X16,
            Space::X12,
            Space::X12,
            SHEET_ONE_OPACITY,
            "memory-deck-sheet-1",
            p,
        ));
    }
    stack = stack.child(card(s, pp, &next.proposal.id, p));

    let mut column = col()
        .w_full()
        .max_w(CARD_MAX)
        .gap(Space::X10)
        .child(heading)
        .child(stack);
    let (rest, rest_staying, rest_label) = bulk::note_set(s, deck::note(pp), Some(&pp.proposal.id));
    if !rest.is_empty() {
        let count = rest.len();
        column = column.child(
            row().w_full().flex_wrap().center().child(
                bulk::action_button(
                    format!("Accept the rest of this note ({count})"),
                    "memory-deck-accept-rest",
                    false,
                    s.memory.bulk_busy,
                    bulk::Request {
                        accept: true,
                        items: rest,
                        label: rest_label,
                        staying: rest_staying,
                        from_key: false,
                    },
                    p,
                )
                .label("Accept the rest of this note"),
            ),
        );
    }
    if let Some(next_up) = next_up(s, &waiting, index) {
        column = column.child(
            row()
                .w_full()
                .center()
                .child(roles::META.wrap(next_up, p.faint).key("memory-deck-next")),
        );
    }

    if width < STACKED_LAYOUT {
        col()
            .w_full()
            .mt(Space::X10)
            .gap(Space::X12)
            .child(column)
            .child(queue.w_full())
    } else {
        row()
            .w_full()
            .mt(Space::X10)
            .gap(Space::X12)
            .child(queue.w(QUEUE_WIDTH).min_w(QUEUE_WIDTH))
            .child(
                col()
                    .w(0.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .child(column),
            )
    }
}

fn sheet(inset: f32, top: f32, bottom: f32, opacity: f32, key: &str, p: Palette) -> El {
    el().key(key)
        .pin(Some(inset), Some(top), Some(inset), Some(bottom))
        .radius(corner(Radius::CARD))
        .fill(p.card)
        .border(Elevation::RING_SPREAD, p.line)
        .opacity(opacity)
        .inert()
        .a11y_hidden()
}

fn next_up(s: &State, waiting: &[&PendingProposal], index: usize) -> Option<String> {
    let current = note(waiting[index]);
    let more = waiting[index + 1..]
        .iter()
        .filter(|pp| note(pp) == current)
        .count();
    if more > 0 {
        return Some(format!("Next up: {} more from this note", more));
    }
    waiting[index + 1..]
        .first()
        .map(|pp| format!("Next up: {}", note_title(s, note(pp))))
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

fn compared_block(s: &State, pp: &PendingProposal, p: Palette) -> El {
    let pr = &pp.proposal;
    match pr.op {
        ProposalOp::Add => roles::SMALL
            .wrap("No existing memory is linked to this yet.", p.soft)
            .w_full(),
        ProposalOp::Supersede => {
            let old = pr
                .target_id
                .as_deref()
                .and_then(|id| s.memory.record(id))
                .and_then(|r| r.text.as_deref());
            let new = pp.revision_text().unwrap_or(&pr.text);
            let comparison = match old {
                Some(old) => format!("Saved: {old}  \u{2192}  New: {new}"),
                None => format!("Suggested: {new}"),
            };
            col()
                .w_full()
                .px(Space::X12)
                .py(Space::X10)
                .radius(corner(Radius::ROW))
                .fill(p.warnbg)
                .child(roles::SMALL.wrap(comparison, p.ink).selectable(true))
        }
        ProposalOp::Confirm | ProposalOp::Retire => diff_block(s, pp, p),
    }
}

fn source_line(s: &State, pp: &PendingProposal) -> (String, bool) {
    let Some((id, at)) = meeting_source(pp) else {
        return ("No meeting source".into(), false);
    };
    let mut parts = vec![note_title(s, id)];
    if let Some(date) = s
        .meetings
        .iter()
        .find(|meeting| meeting.id == id)
        .and_then(|meeting| meeting.started)
        .map(|started| started.format("%-d %b").to_string())
    {
        parts.push(date);
    }
    if let Some(at) = at {
        parts.push(at.to_string());
    }
    (parts.join(" · "), at.is_some())
}

fn action_button(
    name: &str,
    cap: &str,
    key: &str,
    primary: bool,
    disabled: bool,
    p: Palette,
    handle: impl Fn(&mut State, &mut Tx) + Clone + 'static,
) -> El {
    use crate::ui::kit::button::{ButtonVariant, paint, stateful_shell};
    let variant = if primary {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Neutral
    };
    let paint = paint(variant, p);
    let base = row()
        .h(Size::CONTROL)
        .px(Space::X12)
        .gap(Space::X6)
        .center()
        .radius(Radius::BUTTON)
        .child(icons::styled(name, roles::CONTROL.medium().style(), paint.ink).max_lines(1))
        .child(if primary {
            keycap(cap.to_uppercase(), p)
                .color(paint.ink)
                .border(1.0, paint.ink)
        } else {
            keycap(cap.to_uppercase(), p)
        })
        .role("button")
        .label(format!("{name} {}", cap.to_uppercase()))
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
    .on_press(move |s: &mut State, tx: &mut rune::Tx| handle(s, tx))
}

fn card(s: &State, pp: &PendingProposal, next: &str, p: Palette) -> El {
    let pr = &pp.proposal;
    let shown = Rc::new(pp.clone());
    let shown_key = shown.clone();
    let next = Rc::<str>::from(next);
    let handle = move |s: &mut State, action: &str, tx: &mut Tx| act(s, &shown, &next, action, tx);
    let keys = handle.clone();
    let review = s.memory.tab == Tab::Conflicts;
    let (source, clear_source) = source_line(s, pp);
    let source_status = if pr.op == ProposalOp::Supersede {
        roles::META.bold().wrap("Disagrees", p.warn)
    } else if clear_source {
        roles::META.bold().wrap("Clear source", p.ok)
    } else {
        roles::META.wrap("Unclear source", p.faint)
    };
    let mut shell = col()
        .key("memory-deck-card")
        .w_full()
        .min_w(Space::X0)
        .pt(Space::X20)
        .px(X24)
        .pb(Space::X18)
        .gap(Space::X12)
        .radius(corner(Radius::CARD))
        .fill(p.card);
    for shadow in Elevation::card(p.line, p.shadow) {
        shell = shell.box_shadow(shadow);
    }
    let shell = shell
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
            if event.mods.shift && key == "A" {
                return bulk::shift_a(s, tx, deck::note(&shown_key), Some(&shown_key.proposal.id));
            }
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
                .w_full()
                .flex_wrap()
                .gaps(Space::X8, Space::X6)
                .items_center()
                .child(badge(kind_one(pr.record_type), p.soft, Some(p.chip)))
                .child(roles::META.line(source, p.faint).grow(1.0).min_w(Space::X0))
                .child(source_status),
        )
        .child(
            text(pp.revision_text().unwrap_or(&pr.text))
                .font(display(20.0).lh(27.0))
                .color(p.ink)
                .wrap()
                .selectable(true),
        )
        .child(titled(
            "Why SideNote suggested this",
            roles::SMALL.wrap(&pr.rationale, p.ink),
            p,
        ))
        .child(source_block(s, &pr.sources, "memory-deck", p))
        .child(titled(
            "Compared with saved memory",
            compared_block(s, pp, p),
            p,
        ))
        .children(warning(s, pr).map(|text| roles::SMALL.medium().wrap(text, p.warn)))
        .children(
            s.memory
                .errors
                .get(&pr.id)
                .map(|error| roles::SMALL.wrap(error, p.warn).role("alert")),
        )
        .child(hairline(p));
    let actions = row()
        .key(format!("memory-deck-actions-{}", pr.id))
        .w_full()
        .flex_wrap()
        .gap(Space::X8)
        .items_center();
    let mut actions = actions;
    for (name, action) in ACTIONS {
        let visible = match (review, name) {
            (true, "Dismiss") => "Keep current",
            (true, "Accept") => "Use the new one",
            _ => name,
        };
        let handle = handle.clone();
        let action_button = action_button(
            visible,
            action,
            &format!("memory-deck-{name}"),
            action == "a",
            action == "a" && unapplied_comment(pp),
            p,
            move |s, tx| handle(s, action, tx),
        );
        actions = actions.child(action_button);
        if name == "Edit" {
            actions = actions.child(el().grow(1.0).min_w(Space::X8));
        }
    }
    shell.child(actions)
}

/// A small heading with its text close under it, spaced like the Sources block.
fn titled(heading: &str, body: El, p: Palette) -> El {
    col()
        .w_full()
        .gap(Space::X4)
        .child(spaced_caps(heading, p))
        .child(body)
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

fn act(s: &mut State, pp: &PendingProposal, next: &str, action: &str, tx: &mut Tx) {
    let id = &pp.proposal.id;
    if s.memory.refresh_pending || s.memory.editing {
        s.memory.notice = Some("Finish the current Memory edit or wait for the update.".into());
        return;
    }
    if s.block_comment_change(None) {
        return;
    }
    let Some(current) = s
        .memory
        .proposals
        .iter()
        .find(|item| item.proposal.id == *id)
        .cloned()
    else {
        if action == "s" {
            s.memory.cancel_comment();
            s.close_record();
            s.memory.cursor = Some(next.to_owned());
            tx.focus_when_shown("memory-deck-card", tx.focus_visible());
            return;
        }
        s.memory.notice = Some("That proposal is no longer waiting for review.".into());
        return;
    };
    match action {
        "e" => {
            s.open_record(id);
            s.memory.comment_for = Some(id.clone());
            s.memory.comment = TextEdit::new(current.comment.as_deref().unwrap_or_default());
            tx.focus_when_shown("memory-comment-input", true);
            return;
        }
        "a" if !unapplied_comment(&current) => s.proposal_accept(&current, AcceptChoice::Shown),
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
