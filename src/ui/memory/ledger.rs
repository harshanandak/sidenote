use super::*;
use crate::ui::kit::line_input::LineInput;
use crate::ui::kit::tokens::{Radius, Size, Space, corner, row_height};
use crate::ui::widgets::ButtonDisabled;
use chrono::NaiveDate;
use std::collections::{BTreeSet, HashMap};

const ROW_H: f32 = 42.0;
const BAR_MAX_W: f32 = 210.0;
pub(super) const PANE_AT: f32 = 860.0;
pub(super) const PANE_W: f32 = 372.0;
const MENU_W: f32 = 260.0;
const WAIT_W: f32 = 84.0;
const DIS_W: f32 = 84.0;
const NAME_MIN_W: f32 = 64.0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PersonRow {
    pub(super) name: String,
    /// Names in saved items that resolve to this person, so search still finds them.
    saved_as: BTreeSet<String>,
    pub(super) by_kind: [usize; 6],
    pub(super) waiting: usize,
    pub(super) remembered: usize,
    pub(super) disagrees: usize,
}

impl PersonRow {
    pub(super) fn total(&self) -> usize {
        self.waiting + self.remembered
    }

    fn matches_search(&self, query: &str) -> bool {
        sidenote::core::normalize_search_text(&self.name).contains(query)
            || self
                .saved_as
                .iter()
                .any(|name| sidenote::core::normalize_search_text(name).contains(query))
    }
}

pub(super) struct CachedLedger {
    search: String,
    kind: Option<RecordType>,
    tab: Tab,
    scope: Scope,
    project: Option<String>,
    meeting: Option<String>,
    diary_claim_only: bool,
    today: NaiveDate,
    people: Vec<PersonRow>,
}

impl CachedLedger {
    fn matches(&self, m: &MemState, search: &str) -> bool {
        self.search == search
            && self.kind == m.kind
            && self.tab == m.tab
            && self.scope == m.scope
            && self.project == m.project
            && self.meeting == m.meeting
            && self.diary_claim_only == m.diary_claim_only
            && self.today == m.today
    }
}

fn slot(kind: RecordType) -> usize {
    KINDS.iter().position(|k| *k == kind).unwrap_or_default()
}

fn canonical_key(m: &MemState, name: &str) -> String {
    sidenote::core::people::key(&m.owner_name(name))
}

fn name_matches(m: &MemState, chosen: &str, people: &[String]) -> bool {
    let key = canonical_key(m, chosen);
    people.iter().any(|name| canonical_key(m, name) == key)
}

fn bump_all(
    rows: &mut HashMap<String, PersonRow>,
    m: &MemState,
    people: &[String],
    kind: RecordType,
    waiting: bool,
    disagrees: bool,
) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for name in people {
        let resolved = m.owner_name(name);
        let key = sidenote::core::people::key(&resolved);
        let entry = rows.entry(key.clone()).or_insert_with(|| PersonRow {
            name: resolved,
            ..Default::default()
        });
        if !entry.saved_as.contains(name) {
            entry.saved_as.insert(name.clone());
        }
        if seen.insert(key) {
            entry.by_kind[slot(kind)] += 1;
            if waiting {
                entry.waiting += 1;
            } else {
                entry.remembered += 1;
            }
            if disagrees {
                entry.disagrees += 1;
            }
        }
    }
}

fn compute_people(m: &MemState) -> Vec<PersonRow> {
    let mut rows: HashMap<String, PersonRow> = HashMap::new();
    for pp in layout::matching_proposals_in(m, m.kind, Some(m.tab), false) {
        bump_all(
            &mut rows,
            m,
            &pp.proposal.people,
            pp.proposal.record_type,
            true,
            pp.proposal.op == ProposalOp::Supersede,
        );
    }
    if !layout::pending_only(m.tab) {
        let query = m.search.text.trim().to_lowercase();
        for record in &m.records {
            if record_matches(m, record, &query) {
                bump_all(
                    &mut rows,
                    m,
                    &record.people,
                    record.record_type,
                    false,
                    false,
                );
            }
        }
    }
    let mut people: Vec<PersonRow> = rows.into_values().collect();
    people.sort_by(|a, b| {
        b.waiting
            .cmp(&a.waiting)
            .then(b.total().cmp(&a.total()))
            .then(a.name.cmp(&b.name))
    });
    people
}

fn record_matches(m: &MemState, record: &MemoryRecord, query: &str) -> bool {
    m.record_matches_tab(record, m.tab) && m.record_matches_filters_in(record, query, false)
}

pub(super) fn people(m: &MemState) -> Vec<PersonRow> {
    let search = m.search.text.trim().to_owned();
    let cacheable = m.scope != Scope::NeedsReview;
    if cacheable
        && let Some(cached) = m.ledger_cache.borrow().as_ref()
        && cached.matches(m, &search)
    {
        return cached.people.clone();
    }
    let rows = compute_people(m);
    if cacheable {
        *m.ledger_cache.borrow_mut() = Some(CachedLedger {
            search,
            kind: m.kind,
            tab: m.tab,
            scope: m.scope,
            project: m.project.clone(),
            meeting: m.meeting.clone(),
            diary_claim_only: m.diary_claim_only,
            today: m.today,
            people: rows.clone(),
        });
    }
    rows
}

pub(super) fn selected(rows: &[PersonRow], cursor: usize) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    Some(cursor.min(rows.len() - 1))
}

pub(super) fn moved(rows: &[PersonRow], cursor: usize, delta: isize) -> usize {
    let Some(current) = selected(rows, cursor) else {
        return cursor;
    };
    current
        .checked_add_signed(delta)
        .filter(|next| *next < rows.len())
        .unwrap_or(current)
}

fn segment_widths(counts: &[usize; 6], bar_w: f32) -> Vec<(usize, f32)> {
    let present: Vec<(usize, usize)> = counts
        .iter()
        .enumerate()
        .filter(|(_, count)| **count > 0)
        .map(|(index, count)| (index, *count))
        .collect();
    let total: usize = present.iter().map(|(_, count)| count).sum();
    if total == 0 || bar_w <= Space::X0 {
        return Vec::new();
    }
    let mut widths = Vec::new();
    let mut used = Space::X0;
    for (position, (index, count)) in present.iter().enumerate() {
        if position + 1 == present.len() {
            widths.push((*index, bar_w - used));
        } else {
            let w = bar_w * *count as f32 / total as f32;
            used += w;
            widths.push((*index, w));
        }
    }
    widths
}

fn bar_width(rows_w: f32, show_disagree: bool) -> f32 {
    let fixed = Space::X8 * 2.0
        + Size::AVATAR
        + Space::X8 * 3.0
        + NAME_MIN_W
        + WAIT_W
        + if show_disagree {
            DIS_W + Space::X8
        } else {
            Space::X0
        };
    (rows_w - fixed).clamp(Space::X0, BAR_MAX_W)
}

fn segment_color(index: usize, p: Palette) -> rune::Color {
    match index {
        0 => matrix::heat(p, 0.8),
        1 => matrix::heat(p, 0.55),
        2 => matrix::heat(p, 0.35),
        3 => p.soft,
        4 => matrix::heat(p, 0.18),
        _ => p.mark,
    }
}

fn slug(name: &str) -> String {
    sidenote::core::people::key(name)
        .replace('-', "--")
        .replace(' ', "-")
}

fn person_key(rows: &[PersonRow], index: usize) -> String {
    format!("memory-ledger-person-{}", slug(&rows[index].name))
}

fn person_label(entry: &PersonRow) -> String {
    let mut label = format!(
        "{}, {} waiting, {} remembered",
        entry.name, entry.waiting, entry.remembered
    );
    if entry.disagrees > 0 {
        label.push_str(&format!(", {} disagree", entry.disagrees));
    }
    label
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .take(2)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

fn bar(entry: &PersonRow, width: f32, p: Palette) -> El {
    let mut shell = row()
        .w(width)
        .h(Space::X8)
        .radius(Space::X4)
        .clip_rounded(Space::X4)
        .fill(p.chip)
        .items_center();
    for (index, w) in segment_widths(&entry.by_kind, width) {
        shell = shell.child(el().w(w).h_full().fill(segment_color(index, p)));
    }
    shell
}

fn person_row_el(
    entry: &PersonRow,
    index: usize,
    chosen: bool,
    width: f32,
    show_disagree: bool,
    p: Palette,
) -> El {
    let mut content = row()
        .w_full()
        .h(row_height(ROW_H))
        .px(Space::X8)
        .gap(Space::X8)
        .items_center()
        .child(crate::ui::kit::avatar::avatar(initials(&entry.name), p).a11y_hidden())
        .child(
            roles::SMALL
                .medium()
                .line(entry.name.clone(), p.ink)
                .grow(1.0)
                .min_w(Space::X0),
        )
        .child(bar(entry, width, p))
        .child(
            row()
                .w(WAIT_W)
                .justify_end()
                .child(roles::SMALL.bold().line(entry.waiting.to_string(), p.ink)),
        );
    if show_disagree {
        content = content.child(row().w(DIS_W).justify_end().child(if entry.disagrees > 0 {
            roles::META
                .medium()
                .line(format!("{} disagree", entry.disagrees), p.warn)
        } else {
            roles::META.line(String::new(), p.warn)
        }));
    }
    let mut shell = pressable(content)
        .key(format!("memory-ledger-person-{}", slug(&entry.name)))
        .label(person_label(entry))
        .focusable(false)
        .checked(chosen)
        .on_press(move |s: &mut State| {
            s.memory.ledger_cursor = index;
        });
    if chosen {
        shell = shell.fill(p.sel).radius(corner(Radius::ROW));
    }
    shell
}

pub(super) enum Fact<'a> {
    Waiting(&'a PendingProposal),
    Remembered(&'a MemoryRecord),
}

impl Fact<'_> {
    fn id(&self) -> &str {
        match self {
            Self::Waiting(pp) => &pp.proposal.id,
            Self::Remembered(record) => &record.id,
        }
    }

    fn claim(&self) -> String {
        match self {
            Self::Waiting(pp) => plain(pp.revision_text().unwrap_or(&pp.proposal.text)),
            Self::Remembered(record) => plain(record.text.as_deref().unwrap_or_default()),
        }
    }

    fn kind(&self) -> RecordType {
        match self {
            Self::Waiting(pp) => pp.proposal.record_type,
            Self::Remembered(record) => record.record_type,
        }
    }

    fn waiting(&self) -> bool {
        matches!(self, Self::Waiting(_))
    }
}

fn conflict_box(s: &State, pp: &PendingProposal, p: Palette) -> El {
    let pr = &pp.proposal;
    let old = pr
        .target_id
        .as_deref()
        .and_then(|id| s.memory.record(id))
        .and_then(|record| record.text.as_deref())
        .map(plain_multiline)
        .unwrap_or_default();
    let new = plain_multiline(pp.revision_text().unwrap_or(&pr.text));
    let comparison = if old.is_empty() {
        format!("Said later:\n{new}")
    } else {
        format!("Remembered:\n{old}\n\nSaid later:\n{new}")
    };
    let note_id = deck::note(pp);
    let date = deck::note_date(&s.meetings, note_id);
    let source = if date.is_empty() {
        deck::note_title_in(&s.meetings, note_id)
    } else {
        format!(
            "{} \u{b7} {date}",
            deck::note_title_in(&s.meetings, note_id)
        )
    };
    let shown = pp.clone();
    let reject_id = pr.id.clone();
    let detail_id = pr.id.clone();
    let needs_comment_detail = pr.op == ProposalOp::Supersede && unapplied_comment(pp);
    let mut actions = row()
        .w_full()
        .flex_wrap()
        .gap(Space::X8)
        .child(
            button("Use new", format!("memory-ledger-use-{}", pr.id), true, p)
                .button_disabled(!s.memory.migrated || unapplied_comment(pp))
                .label(format!("Use the new claim: {new}"))
                .on_press(move |next: &mut State| {
                    next.proposal_accept(&shown, AcceptChoice::Shown)
                }),
        )
        .child(
            button(
                "Keep current",
                format!("memory-ledger-keep-{}", pr.id),
                false,
                p,
            )
            .label(format!("Keep the remembered claim: {old}"))
            .on_press(move |next: &mut State| next.proposal_reject(&reject_id)),
        );
    if needs_comment_detail {
        actions = actions.child(crate::ui::ask::keep_caret(
            s,
            button(
                "Review comment",
                format!("memory-ledger-detail-{}", pr.id),
                false,
                p,
            )
            .label("Open this conflict in the detail panel to view its saved comment")
            .on_press(move |next: &mut State| {
                next.open_memory_detail(&detail_id, next.memory.diary_claim_only)
            }),
        ));
    }
    let mut shell = col()
        .w_full()
        .px(Space::X12)
        .py(Space::X10)
        .gap(Space::X8)
        .radius(corner(Radius::ROW))
        .fill(p.warnbg)
        .child(roles::SMALL.wrap(comparison, p.ink).selectable(true))
        .child(roles::META.wrap(source, p.faint))
        .child(actions);
    if let Some(error) = s.memory.errors.get(&pr.id) {
        shell = shell.child(roles::SMALL.wrap(error, p.warn).role("alert"));
    }
    shell
}

pub(super) fn fact_row(s: &State, fact: &Fact<'_>, key: &str, p: Palette) -> El {
    let id = fact.id().to_owned();
    let claim = fact.claim();
    let state_name = if fact.waiting() {
        "waiting"
    } else {
        "remembered"
    };
    let disagrees = matches!(fact, Fact::Waiting(pp) if pp.proposal.op == ProposalOp::Supersede);
    let line = pressable(
        col()
            .w_full()
            .gap(Space::X4)
            .px(Space::X8)
            .py(Space::X6)
            .child(roles::SMALL.wrap(claim.clone(), p.ink))
            .child(roles::META.line(
                format!("{} \u{b7} {state_name}", kind_one(fact.kind())),
                p.faint,
            ))
            .children(disagrees.then(|| {
                row()
                    .gap(Space::X6)
                    .items_center()
                    .child(dot(Space::X7, p.warn).a11y_hidden())
                    .child(roles::META.line("Disagrees with what is remembered", p.warn))
            })),
    )
    .key(format!("{key}-{id}"))
    .label(format!("Open the claim: {claim}"))
    .radius(corner(Radius::ROW))
    .hover(p.chip)
    .on_press(move |s: &mut State| s.open_memory_detail(&id, s.memory.diary_claim_only));
    crate::ui::ask::keep_caret(s, line)
}

fn pane(s: &State, entry: &PersonRow, p: Palette) -> El {
    let m = &s.memory;
    let proposals: Vec<&PendingProposal> =
        layout::matching_proposals_in(m, m.kind, Some(m.tab), false)
            .filter(|pp| name_matches(m, &entry.name, &pp.proposal.people))
            .collect();
    let conflicts: Vec<&PendingProposal> = proposals
        .iter()
        .copied()
        .filter(|pp| pp.proposal.op == ProposalOp::Supersede)
        .collect();
    let query = m.search.text.trim().to_lowercase();
    let remembered: Vec<&MemoryRecord> = if layout::pending_only(m.tab) {
        Vec::new()
    } else {
        m.records
            .iter()
            .filter(|record| {
                name_matches(m, &entry.name, &record.people) && record_matches(m, record, &query)
            })
            .collect()
    };
    let mut groups: HashMap<String, Vec<Fact<'_>>> = HashMap::new();
    for pp in &proposals {
        if pp.proposal.op != ProposalOp::Supersede {
            groups
                .entry(deck::note(pp).to_owned())
                .or_default()
                .push(Fact::Waiting(pp));
        }
    }
    for record in &remembered {
        groups
            .entry(deck::first_meeting_id(&record.sources).to_owned())
            .or_default()
            .push(Fact::Remembered(record));
    }
    let mut notes: Vec<&String> = groups.keys().collect();
    notes.sort_by_cached_key(|note| {
        (
            std::cmp::Reverse(deck::meeting_at(&s.meetings, note.as_str())),
            (*note).clone(),
        )
    });
    let counts = format!(
        "{} waiting \u{b7} {} remembered",
        entry.waiting, entry.remembered
    );
    let mut shell = crate::ui::cards::panel(p)
        .key("memory-ledger-pane")
        .gap(Space::X12)
        .px(Space::X14)
        .py(Space::X14)
        .child(
            row()
                .w_full()
                .gap(Space::X8)
                .items_center()
                .child(crate::ui::kit::avatar::avatar(initials(&entry.name), p).a11y_hidden())
                .child(
                    col()
                        .min_w(Space::X0)
                        .child(roles::NAME.line(entry.name.clone(), p.ink))
                        .child(roles::META.line(counts, p.faint)),
                ),
        );
    if !conflicts.is_empty() {
        shell = shell.child(spaced_caps("Disagrees with what is remembered", p));
        for pp in &conflicts {
            shell = shell.child(conflict_box(s, pp, p));
        }
    }
    for note in notes {
        let Some(items) = groups.get(note) else {
            continue;
        };
        let title = deck::note_title_in(&s.meetings, note.as_str());
        let date = deck::note_date(&s.meetings, note.as_str());
        let heading = if date.is_empty() {
            title.clone()
        } else {
            format!("{title} \u{b7} {date}")
        };
        let mut head = row().w_full().gap(Space::X8).items_center().child(
            group_head(&heading, items.len(), p)
                .grow(1.0)
                .min_w(Space::X0),
        );
        let group_accept: Vec<PendingProposal> = items
            .iter()
            .filter_map(|fact| match fact {
                Fact::Waiting(pp) if bulk::acceptable(m, pp) => Some((*pp).clone()),
                _ => None,
            })
            .collect();
        if !group_accept.is_empty() {
            let count = group_accept.len();
            let waiting_in_group = items.iter().filter(|fact| fact.waiting()).count();
            let label = title.clone();
            head = head.child(
                bulk::action_button(
                    format!("Accept {count}"),
                    &format!("memory-ledger-accept-{note}"),
                    false,
                    m.bulk_busy,
                    bulk::Request {
                        accept: true,
                        items: group_accept,
                        label,
                        staying: waiting_in_group - count,
                        from_key: false,
                    },
                    p,
                )
                .label(format!("Accept {count} waiting facts from {title}")),
            );
        }
        shell = shell.child(head);
        shell = shell.child(
            col().w_full().children(
                items
                    .iter()
                    .map(|item| fact_row(s, item, "memory-ledger-fact", p)),
            ),
        );
    }
    if !proposals.is_empty() {
        let dismiss_items: Vec<PendingProposal> =
            proposals.iter().map(|pp| (*pp).clone()).collect();
        let dismiss_count = dismiss_items.len();
        let foot_accept: Vec<PendingProposal> = dismiss_items
            .iter()
            .filter(|pp| bulk::acceptable(m, pp))
            .cloned()
            .collect();
        let accept_count = foot_accept.len();
        let person = entry.name.clone();
        let mut foot = row()
            .key("memory-ledger-foot")
            .w_full()
            .pt(Space::X8)
            .gap(Space::X8)
            .items_center()
            .flex_wrap();
        if accept_count > 0 {
            let label = person.clone();
            foot = foot.child(
                bulk::action_button(
                    format!("Accept {accept_count}"),
                    "memory-ledger-foot-accept",
                    true,
                    m.bulk_busy,
                    bulk::Request {
                        accept: true,
                        items: foot_accept,
                        label,
                        staying: dismiss_count - accept_count,
                        from_key: false,
                    },
                    p,
                )
                .label(format!("Accept {accept_count} waiting facts for {person}")),
            );
        }
        foot = foot.child(
            bulk::action_button(
                format!("Dismiss {dismiss_count}"),
                "memory-ledger-foot-dismiss",
                false,
                m.bulk_busy,
                bulk::Request {
                    accept: false,
                    items: dismiss_items,
                    label: person.clone(),
                    staying: 0,
                    from_key: false,
                },
                p,
            )
            .label(format!(
                "Dismiss {dismiss_count} waiting facts for {person}"
            )),
        );
        shell = shell.child(col().w_full().pt(Space::X4).child(hairline(p)).child(foot));
    }
    if conflicts.is_empty() && groups.is_empty() {
        shell = shell
            .child(roles::SMALL.wrap("No facts name this person in the current filters.", p.soft));
    }
    shell
}

fn key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if !layout::takes_page_key(&s.memory, event, layout::EffectiveLayout::Ledger) {
        return false;
    }
    let delta = match &event.key {
        Key::Down => 1,
        Key::Up => -1,
        Key::Text(text) if text == "j" => 1,
        Key::Text(text) if text == "k" => -1,
        _ => return false,
    };
    let rows = people(&s.memory);
    let Some(current) = selected(&rows, s.memory.ledger_cursor) else {
        return false;
    };
    let next = moved(&rows, current, delta);
    s.memory.ledger_cursor = next;
    tx.scroll_into_view(person_key(&rows, next));
    true
}

pub(super) fn page_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let handled = key(s, event, tx);
    if handled {
        tx.focus("memory-ledger", true);
    }
    handled
}

pub(super) fn body(s: &State, width: f32, p: Palette) -> El {
    let m = &s.memory;
    let rows = people(m);
    if rows.is_empty() {
        return if layout::pending_only(m.tab) {
            deck::body(s, width, p)
        } else {
            col()
                .w_full()
                .child(proposal_list(s, p))
                .child(record_list(s, width, p))
        };
    }
    let cursor = selected(&rows, m.ledger_cursor).unwrap_or_default();
    let entry = rows[cursor].clone();
    let show_disagree = rows.iter().any(|person| person.disagrees > 0);
    let beside = width >= PANE_AT;
    let rows_w = if beside {
        (width - PANE_W - Space::X12).max(Space::X0)
    } else {
        width
    };
    let width_for_bar = bar_width(rows_w, show_disagree);
    let mut columns = row()
        .key("memory-ledger-columns")
        .w_full()
        .px(Space::X8)
        .pb(Space::X4)
        .gap(Space::X8)
        .items_center()
        .child(el().w(Size::AVATAR))
        .child(
            roles::META
                .medium()
                .line("Person", p.faint)
                .grow(1.0)
                .min_w(Space::X0),
        );
    if width_for_bar > Space::X0 {
        columns = columns.child(
            row()
                .w(width_for_bar)
                .child(roles::META.medium().line("Kinds", p.faint)),
        );
    }
    columns = columns.child(
        row()
            .w(WAIT_W)
            .justify_end()
            .child(roles::META.medium().line("Waiting", p.faint)),
    );
    if show_disagree {
        columns = columns.child(el().w(DIS_W));
    }
    let mut list = col()
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X2)
        .child(columns);
    for (index, person) in rows.iter().enumerate() {
        list = list.child(person_row_el(
            person,
            index,
            index == cursor,
            width_for_bar,
            show_disagree,
            p,
        ));
    }
    let facts = pane(s, &entry, p);
    let inner = if beside {
        row()
            .w_full()
            .gap(Space::X12)
            .items_start()
            .child(col().w(Space::X0).grow(1.0).min_w(Space::X0).child(list))
            .child(col().w(PANE_W).min_w(Space::X0).child(facts))
    } else {
        col()
            .w_full()
            .min_w(Space::X0)
            .gap(Space::X12)
            .child(list)
            .child(facts)
    };
    col()
        .key("memory-ledger")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X10)
        .gap(Space::X8)
        .focusable(true)
        .role("group")
        .label(format!(
            "Memory ledger. Arrow keys move between people. {}",
            person_label(&entry)
        ))
        .focus_return("memory-layout-Ledger")
        .on_key(key)
        .child(roles::META.wrap(
            "Memories grouped by person. Select someone to inspect or approve what SideNote remembers.",
            p.soft,
        ))
        .child(inner)
}

pub(super) fn choose_person(s: &mut State, name: Option<String>) {
    let chosen = name.clone();
    if s.change_memory_filters(|m| {
        m.person = chosen.clone();
        m.person_menu = false;
        m.person_query = TextEdit::default();
    }) && let Some(name) = &name
    {
        let rows = people(&s.memory);
        if let Some(index) = rows.iter().position(|entry| &entry.name == name) {
            s.memory.ledger_cursor = index;
        }
    }
}

pub(super) fn person_pill(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let m = &s.memory;
    let open = m.person_menu;
    let person = m.person.as_deref().map(|name| m.owner_name(name));
    let label = match &person {
        Some(name) => format!("Person: {name} \u{25be}"),
        None => "Person \u{25be}".to_string(),
    };
    let a11y = match &person {
        Some(name) => format!("Person filter {name}. Change person filter"),
        None => "Person filter".to_string(),
    };
    let toggle = !open;
    let trigger = button(label, "memory-person-pill", m.person.is_some(), p)
        .h(Size::CONTROL)
        .expanded(open)
        .label(a11y)
        .on_press(move |next: &mut State, tx: &mut Tx| {
            next.memory.person_menu = toggle;
            if toggle {
                tx.focus_when_shown("memory-person-search", true);
            }
        });
    let mut menu = Menu::new("memory-person-menu")
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomStart)
        .min_width(MENU_W);
    if open {
        menu = menu.on_close(|next: &mut State| {
            next.memory.person_menu = false;
            next.memory.person_query = TextEdit::default();
        });
        let search = TextInput::new(&m.person_query)
            .plain()
            .placeholder("Search people")
            .on_line_edit(|next: &mut State| &mut next.memory.person_query)
            .height(Size::CONTROL)
            .build(k)
            .key("memory-person-search")
            .border(Space::X1, p.line)
            .radius(corner(Radius::ROW))
            .fill(p.card)
            .min_w(Space::X0)
            .w_full();
        menu = menu.custom(search);
        menu = menu.item(
            MenuItem::new("All people")
                .checked(m.person.is_none())
                .on_select(|next: &mut State| choose_person(next, None)),
        );
        let query = sidenote::core::normalize_search_text(&m.person_query.text);
        let mut any = false;
        for entry in people(m) {
            if !query.is_empty() && !entry.matches_search(&query) {
                continue;
            }
            any = true;
            let name = entry.name.clone();
            let checked = m
                .person
                .as_deref()
                .is_some_and(|chosen| canonical_key(m, chosen) == canonical_key(m, &name));
            menu = menu.item(
                MenuItem::new(format!("{name} ({})", entry.waiting))
                    .checked(checked)
                    .on_select(move |next: &mut State| choose_person(next, Some(name.clone()))),
            );
        }
        if !any {
            menu = menu.group_label("No people match");
        }
    }
    menu.build(k, layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{self, theme};
    use chrono::{DateTime, Local};
    use rune::{Env, Key, Runtime, text::TextSystem};

    fn record(id: String, kind: RecordType, note: &str, people: &[&str]) -> MemoryRecord {
        let mut record: MemoryRecord = serde_json::from_value(serde_json::json!({
            "id": id, "type": kind, "text": format!("Synthetic fact {id}"),
            "project": "Workshop", "people": people, "sources": [],
            "first_seen": null, "last_confirmed": null, "status": "active",
            "basis": "source_supported", "supersedes": null,
            "updated_at": "2026-11-01T00:00:00Z", "source_fingerprint": "synthetic"
        }))
        .unwrap();
        if !note.is_empty() {
            record.sources.push(MemorySource::Meeting {
                reference: format!("[[{note}]]"),
            });
        }
        record
    }

    fn meeting(id: &str, title: &str, started: &str) -> sidenote::core::Meeting {
        sidenote::core::Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: id.into(),
            title: title.into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: DateTime::parse_from_rfc3339(started)
                .ok()
                .map(|at| at.with_timezone(&Local)),
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    fn proposal(
        id: String,
        kind: RecordType,
        note: &str,
        people: &[&str],
        supersede: bool,
    ) -> PendingProposal {
        let mut proposal = sample_proposal();
        proposal.proposal.id = id;
        proposal.proposal.record_type = kind;
        proposal.proposal.text = "Synthetic proposal fact".into();
        proposal.proposal.people = people.iter().map(|name| (*name).to_string()).collect();
        if supersede {
            proposal.proposal.op = ProposalOp::Supersede;
            proposal.proposal.target_id = Some("saved".into());
        }
        if !note.is_empty() {
            proposal.proposal.sources = vec![MemorySource::Meeting {
                reference: format!("[[{note}]]"),
            }];
        }
        proposal
    }

    fn teams_with_alias() -> sidenote::core::Teams {
        let mut teams = sidenote::core::Teams::default();
        teams.teams.push(sidenote::core::Team {
            id: "team".into(),
            name: "Team".into(),
            members: vec!["Alex Chen".into()],
            aliases: [("Alex".to_string(), "Alex Chen".to_string())]
                .into_iter()
                .collect(),
        });
        teams
    }

    #[test]
    fn person_filter_counts_once_per_alias_and_ledger_ignores_the_filter() {
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            teams: teams_with_alias(),
            ..Default::default()
        };
        memory.records.push(record(
            "r1".into(),
            RecordType::Decision,
            "note-a",
            &["Alex"],
        ));
        memory.records.push(record(
            "r2".into(),
            RecordType::Person,
            "note-a",
            &["Alex Chen", "Alex"],
        ));
        memory.records.push(record(
            "r3".into(),
            RecordType::Decision,
            "note-a",
            &["Priya"],
        ));
        memory.proposals.push(proposal(
            "p1".into(),
            RecordType::Story,
            "note-a",
            &["Alex"],
            false,
        ));
        let everyone = people(&memory);
        assert_eq!(everyone.len(), 2);
        let alex = &everyone[0];
        assert_eq!(alex.name, "Alex Chen");
        assert_eq!(alex.waiting, 1);
        assert_eq!(alex.remembered, 2);
        assert_eq!(alex.total(), 3);
        assert_eq!(alex.by_kind[slot(RecordType::Decision)], 1);
        assert_eq!(alex.by_kind[slot(RecordType::Person)], 1);
        assert_eq!(alex.by_kind[slot(RecordType::Story)], 1);
        let widths = segment_widths(&alex.by_kind, 120.0);
        assert!((widths.iter().map(|(_, w)| w).sum::<f32>() - 120.0).abs() < 0.001);
        memory.person = Some("Alex Chen".into());
        let counts = layout::filter_counts(&memory);
        assert_eq!(counts[0], (Tab::Review, "Pending", 1));
        assert_eq!(counts[2], (Tab::All, "All", 3));
        assert_eq!(counts[3], (Tab::Accepted, "Accepted", 2));
        assert_eq!(people(&memory).len(), 2);
        assert_eq!(
            layout::effective_layout(memory.layout_choice, memory.tab, true),
            layout::EffectiveLayout::Ledger
        );
        assert_eq!(
            layout::effective_layout(memory.layout_choice, memory.tab, false),
            layout::EffectiveLayout::List
        );
    }

    #[test]
    fn ledger_merges_knowledge_base_alias_and_keeps_ambiguous_alias_separate() {
        let config = sidenote::core::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R / Avery |
| Avery Patel | Eng | Avery |
";
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            affiliations: sidenote::core::people::Affiliations::with_roster(&config, roster),
            ..Default::default()
        };
        memory.records.push(record(
            "r1".into(),
            RecordType::Decision,
            "note-a",
            &["Avery R"],
        ));
        memory.records.push(record(
            "r2".into(),
            RecordType::Person,
            "note-a",
            &["Avery Reed", "Avery R"],
        ));
        memory.records.push(record(
            "r3".into(),
            RecordType::Decision,
            "note-a",
            &["Avery"],
        ));
        let everyone = people(&memory);
        assert_eq!(everyone.len(), 2);
        let avery_reed = &everyone[0];
        assert_eq!(avery_reed.name, "Avery Reed");
        assert_eq!(avery_reed.remembered, 2);
        assert_eq!(avery_reed.total(), 2);
        assert_eq!(avery_reed.by_kind[slot(RecordType::Decision)], 1);
        assert_eq!(avery_reed.by_kind[slot(RecordType::Person)], 1);
        let ambiguous = &everyone[1];
        assert_eq!(ambiguous.name, "Avery");
        assert_eq!(ambiguous.remembered, 1);
        assert_eq!(ambiguous.total(), 1);
    }

    #[test]
    fn people_search_finds_a_person_by_the_saved_alias() {
        let config = sidenote::core::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Quill |
";
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            ..Default::default()
        };
        memory.records.push(record(
            "r1".into(),
            RecordType::Decision,
            "note-a",
            &["Avery Reed", "Quill"],
        ));
        assert_eq!(people(&memory).len(), 2);
        memory.set_affiliations(sidenote::core::people::Affiliations::with_roster(
            &config, roster,
        ));
        let everyone = people(&memory);
        assert_eq!(everyone.len(), 1);
        assert_eq!(everyone[0].name, "Avery Reed");
        assert_eq!(everyone[0].total(), 1);
        assert!(everyone[0].matches_search("quill"));
        assert!(everyone[0].matches_search("reed"));
        assert!(!everyone[0].matches_search("patel"));
    }

    #[test]
    fn people_search_finds_a_person_by_the_name_shown() {
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            ..Default::default()
        };
        memory.records.push(record(
            "r1".into(),
            RecordType::Decision,
            "note-a",
            &["Avery Reed"],
        ));
        let mut person = people(&memory).remove(0);
        for name in ["Avery\nReed", "Avery\r\nReed", "Avery  Reed"] {
            person.name = name.into();
            assert!(person.matches_search("avery reed"), "{name:?}");
        }
    }

    #[test]
    fn ledger_local_team_alias_wins_over_knowledge_base() {
        let config = sidenote::core::Config::default();
        let roster = "\
| Person | Role | Aliases |
| --- | --- | --- |
| Avery Reed | Lead | Avery R |
";
        let mut teams = sidenote::core::Teams::default();
        teams.teams.push(sidenote::core::Team {
            id: "team".into(),
            name: "Team".into(),
            members: vec!["Avery Local".into()],
            aliases: [("Avery R".to_string(), "Avery Local".to_string())]
                .into_iter()
                .collect(),
        });
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            teams,
            affiliations: sidenote::core::people::Affiliations::with_roster(&config, roster),
            ..Default::default()
        };
        memory.records.push(record(
            "r1".into(),
            RecordType::Decision,
            "note-a",
            &["Avery R"],
        ));
        memory.records.push(record(
            "r2".into(),
            RecordType::Decision,
            "note-a",
            &["Avery Reed"],
        ));
        let everyone = people(&memory);
        assert_eq!(everyone.len(), 2);
        assert_eq!(everyone[0].name, "Avery Local");
        assert_eq!(everyone[0].total(), 1);
        assert_eq!(everyone[1].name, "Avery Reed");
        assert_eq!(everyone[1].total(), 1);
    }

    fn page_state(root: &std::path::Path) -> State {
        let mut state = State::new();
        state.go_home();
        state.sidebar_open.set(true);
        state.config.features.memory = true;
        state.memory_open = true;
        state.store.root = root.to_owned();
        state.memory = MemState {
            migrated: true,
            tab: Tab::All,
            person: Some("Hana".into()),
            ..Default::default()
        };
        state.meetings = vec![
            meeting("note-a", "Alpha note", "2026-11-25T10:00:00Z"),
            meeting("note-b", "Beta note", "2026-11-26T10:00:00Z"),
        ];
        let mut saved = record("saved".into(), RecordType::Decision, "note-b", &["Hana"]);
        saved.text = Some("Pilot clinics: five".into());
        state.memory.records.push(saved);
        state.memory.records.push(record(
            "r-priya".into(),
            RecordType::Decision,
            "note-a",
            &["Priya"],
        ));
        let mut conflict = proposal(
            "conflict".into(),
            RecordType::Decision,
            "note-b",
            &["Hana"],
            true,
        );
        conflict.proposal.text = "Pilot clinics: two".into();
        state.memory.proposals.push(conflict);
        state.memory.proposals.push(proposal(
            "p-hana".into(),
            RecordType::Decision,
            "note-a",
            &["Hana"],
            false,
        ));
        state
    }

    fn render(state: State, width: f32) -> Runtime<State> {
        state.app_w.set(width);
        let mut rt = Runtime::with_text(
            state,
            ui::view,
            (width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(ui::on_key);
        rt.settle_all();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn has_text(rt: &Runtime<State>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref().is_some_and(|text| text.contains(needle)))
    }

    #[test]
    fn ledger_arrows_conflict_and_typing_guard() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = render(page_state(root.path()), 1320.0);
        assert!(rt.find("memory-ledger").is_some());
        assert!(rt.find("memory-ledger-person-hana").is_some());
        assert!(rt.find("memory-ledger-person-priya").is_some());
        let rect = |key: &str| rt.presented(key).expect("shown").0;
        assert!(
            rect("memory-ledger-pane")[0] > rect("memory-ledger-person-hana")[0],
            "the person's facts sit beside the rows"
        );
        assert!(rt.find("memory-ledger-use-conflict").is_some());
        assert!(rt.find("memory-ledger-keep-conflict").is_some());
        assert!(has_text(&rt, "Pilot clinics: five"));
        assert!(has_text(&rt, "Pilot clinics: two"));
        assert_eq!(rt.state.memory.ledger_cursor, 0);
        rt.update(|_, tx| tx.focus("memory-ledger", true));
        rt.frame(0.0);
        rt.key(Key::Down.into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.memory.ledger_cursor, 1);
        rt.update(|s, tx| {
            s.memory.ledger_cursor = 0;
            tx.focus("mem-search", true);
        });
        rt.frame(0.0);
        rt.key(Key::Down.into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.memory.ledger_cursor, 1);
    }

    #[test]
    fn ledger_without_people_still_lists_proposals() {
        let root = tempfile::tempdir().unwrap();
        let mut state = page_state(root.path());
        state.memory.person = None;
        state.memory.layout_choice = layout::LayoutChoice::Ledger;
        state.memory.records.clear();
        for pp in &mut state.memory.proposals {
            pp.proposal.people.clear();
        }
        let rt = render(state, 1320.0);
        assert!(rt.find("mprop-p-hana").is_some());
    }

    #[test]
    fn ledger_stays_inside_a_360_page() {
        let root = tempfile::tempdir().unwrap();
        let mut state = page_state(root.path());
        state.memory.person = None;
        state.memory.layout_choice = layout::LayoutChoice::Ledger;
        let rt = render(state, 360.0);
        let rect = rt.presented("memory-ledger").expect("ledger").0;
        assert!(rect[0] >= 0.0 && rect[0] + rect[2] <= 360.0, "{rect:?}");
        assert!(rt.find("memory-ledger-person-hana").is_some());
    }

    #[test]
    fn ledger_conflict_shows_multiline_text_and_comment_detail_entry() {
        let root = tempfile::tempdir().unwrap();
        let mut state = page_state(root.path());
        state.memory.proposals[0].proposal.text = "Clinic plan\nBudget is $100".into();
        state.memory.proposals[0].comment = Some("Verify revised budget".into());
        let mut rt = render(state, 1320.0);
        assert!(rt.find("memory-ledger-columns").is_some());
        assert!(has_text(&rt, "Clinic plan"));
        assert!(has_text(&rt, "Budget is $100"));
        assert!(has_text(&rt, "Use new"));
        assert!(has_text(&rt, "Keep current"));
        assert!(rt.find("memory-ledger-detail-conflict").is_some());
        rt.update(|_, tx| tx.focus("memory-ledger-detail-conflict", true));
        rt.frame(0.0);
        rt.key(Key::Text(" ".into()).into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.memory.panel);
        assert!(has_text(&rt, "Verify revised budget"));
    }

    #[test]
    fn ledger_person_rows_follow_row_height_and_corners() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, RowHeight};

        for (choice, expected_h) in [
            (RowHeight::Compact, ROW_H - 4.0),
            (RowHeight::Normal, ROW_H),
            (RowHeight::Roomy, ROW_H + 6.0),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut state = page_state(root.path());
            state.memory.person = None;
            state.memory.layout_choice = layout::LayoutChoice::Ledger;
            state.row_height = choice;
            let rt = render(state, 1320.0);
            let rect = rt
                .presented("memory-ledger-person-hana")
                .expect("hana row")
                .0;
            assert_eq!(rect[3], expected_h, "{choice:?}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
