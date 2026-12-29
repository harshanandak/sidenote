use super::ledger::{Fact, PANE_AT, PANE_W, fact_row};
use super::*;
use crate::ui::kit::tokens::{Radius, Space, corner, row_height};
use chrono::NaiveDate;
use std::collections::HashMap;

const NAME_W: f32 = 196.0;
const CELL_MIN_W: f32 = 68.0;
const CELL_BESIDE_W: f32 = 60.0;
const CELL_MAX_W: f32 = 140.0;
const CELL_H: f32 = 30.0;
const ALL_W: f32 = 48.0;
const ROW_H: f32 = 40.0;
const HEADER_H: f32 = 34.0;
const TOP_NOTES: usize = 8;
const MIX_BASE: f32 = 0.15;
const MIX_SPREAD: f32 = 0.30;
const GROUP_ROWS: usize = 6;
const PANE_MIN_W: f32 = 300.0;

type Counts = HashMap<String, [CellCounts; 6]>;

/// Waiting, remembered and disagreeing facts in one matrix cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CellCounts {
    pub(super) waiting: usize,
    pub(super) remembered: usize,
    pub(super) disagrees: usize,
}

impl CellCounts {
    pub(super) fn total(self) -> usize {
        self.waiting + self.remembered
    }
}

/// One matrix row: a note, the folded older notes, or facts with no note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MatrixRow {
    pub(super) note: String,
    pub(super) title: String,
    pub(super) date: String,
    pub(super) folded: bool,
    pub(super) cells: Vec<CellCounts>,
    pub(super) total: usize,
    pub(super) waiting: usize,
    pub(super) remembered: usize,
    pub(super) disagrees: usize,
}

/// The matrix as plain data, built in one pass over the filtered facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MatrixData {
    pub(super) columns: Vec<RecordType>,
    pub(super) column_totals: Vec<usize>,
    pub(super) rows: Vec<MatrixRow>,
    pub(super) grand_total: usize,
    pub(super) total_waiting: usize,
    pub(super) total_remembered: usize,
    pub(super) total_disagrees: usize,
    /// The busiest cell of a single note. The folded row adds up many and would pale the rest.
    pub(super) max_waiting: usize,
    pub(super) older_notes: usize,
}

impl MatrixData {
    pub(super) fn is_empty(&self) -> bool {
        self.grand_total == 0
    }
}

pub(super) struct CachedMatrix {
    search: String,
    kind: Option<RecordType>,
    tab: Tab,
    scope: Scope,
    project: Option<String>,
    meeting: Option<String>,
    person: Option<String>,
    diary_claim_only: bool,
    today: NaiveDate,
    counts: Counts,
}

impl CachedMatrix {
    fn matches(&self, m: &MemState, search: &str) -> bool {
        self.search == search
            && self.kind == m.kind
            && self.tab == m.tab
            && self.scope == m.scope
            && self.project == m.project
            && self.meeting == m.meeting
            && self.person == m.person
            && self.diary_claim_only == m.diary_claim_only
            && self.today == m.today
    }
}

/// A kind's fixed place in the count arrays. `KINDS` lists every kind.
fn slot(kind: RecordType) -> usize {
    KINDS.iter().position(|k| *k == kind).unwrap_or_default()
}

fn compute_counts(m: &MemState) -> Counts {
    let mut counts: Counts = HashMap::new();
    for pp in layout::matching_proposals(m, m.kind, Some(m.tab)) {
        let index = slot(pp.proposal.record_type);
        let cell = &mut counts.entry(deck::note(pp).to_owned()).or_default()[index];
        cell.waiting += 1;
        if pp.proposal.op == ProposalOp::Supersede {
            cell.disagrees += 1;
        }
    }
    if !layout::pending_only(m.tab) {
        let query = m.search_query();
        for record in &m.records {
            if !(m.record_matches_tab(record, m.tab) && m.record_matches_filters(record, &query)) {
                continue;
            }
            let index = slot(record.record_type);
            counts
                .entry(deck::first_meeting_id(&record.sources).to_owned())
                .or_default()[index]
                .remembered += 1;
        }
    }
    counts
}

fn counts_for(m: &MemState) -> Counts {
    let search = m.search.text.trim().to_owned();
    let cacheable = m.scope != Scope::NeedsReview;
    if cacheable
        && let Some(cached) = m.matrix_cache.borrow().as_ref()
        && cached.matches(m, &search)
    {
        return cached.counts.clone();
    }
    let counts = compute_counts(m);
    if cacheable {
        *m.matrix_cache.borrow_mut() = Some(CachedMatrix {
            search,
            kind: m.kind,
            tab: m.tab,
            scope: m.scope,
            project: m.project.clone(),
            meeting: m.meeting.clone(),
            person: m.person.clone(),
            diary_claim_only: m.diary_claim_only,
            today: m.today,
            counts: counts.clone(),
        });
    }
    counts
}

fn make_row(
    note: String,
    title: String,
    date: String,
    folded: bool,
    counts: [CellCounts; 6],
    columns: &[RecordType],
) -> MatrixRow {
    let cells: Vec<CellCounts> = columns
        .iter()
        .map(|kind| {
            let index = slot(*kind);
            counts[index]
        })
        .collect();
    let (mut waiting, mut remembered, mut disagrees) = (0, 0, 0);
    for cell in &cells {
        waiting += cell.waiting;
        remembered += cell.remembered;
        disagrees += cell.disagrees;
    }
    MatrixRow {
        note,
        title,
        date,
        folded,
        cells,
        total: waiting + remembered,
        waiting,
        remembered,
        disagrees,
    }
}

fn build_from(counts: &Counts, meetings: &[sidenote::core::Meeting]) -> MatrixData {
    let columns: Vec<RecordType> = KINDS
        .into_iter()
        .filter(|kind| {
            let index = slot(*kind);
            counts.values().any(|cells| cells[index].total() > 0)
        })
        .collect();
    let column_totals: Vec<usize> = columns
        .iter()
        .map(|kind| {
            let index = slot(*kind);
            counts.values().map(|cells| cells[index].total()).sum()
        })
        .collect();
    let mut dated: Vec<(&String, &[CellCounts; 6])> =
        counts.iter().filter(|(note, _)| !note.is_empty()).collect();
    dated.sort_by_cached_key(|(note, _)| {
        (
            std::cmp::Reverse(deck::meeting_at(meetings, note.as_str())),
            (*note).clone(),
        )
    });
    let top = &dated[..dated.len().min(TOP_NOTES)];
    let older: &[(&String, &[CellCounts; 6])] = if dated.len() > TOP_NOTES {
        &dated[TOP_NOTES..]
    } else {
        &[]
    };
    let mut rows: Vec<MatrixRow> = top
        .iter()
        .map(|(note, cells)| {
            make_row(
                (*note).clone(),
                deck::note_title_in(meetings, note.as_str()),
                deck::note_date(meetings, note.as_str()),
                false,
                **cells,
                &columns,
            )
        })
        .collect();
    if !older.is_empty() {
        let mut folded = [CellCounts::default(); 6];
        for (_, cells) in older {
            for index in 0..6 {
                folded[index].waiting += cells[index].waiting;
                folded[index].remembered += cells[index].remembered;
                folded[index].disagrees += cells[index].disagrees;
            }
        }
        let before = older
            .first()
            .map(|(note, _)| deck::note_date(meetings, note.as_str()))
            .unwrap_or_default();
        rows.push(make_row(
            String::new(),
            plural(older.len(), "older note", "older notes"),
            if before.is_empty() {
                before
            } else {
                format!("before {before}")
            },
            true,
            folded,
            &columns,
        ));
    }
    if let Some(cells) = counts.get("") {
        rows.push(make_row(
            String::new(),
            deck::note_title_in(meetings, ""),
            String::new(),
            false,
            *cells,
            &columns,
        ));
    }
    let (mut grand_total, mut total_waiting, mut total_remembered, mut total_disagrees) =
        (0, 0, 0, 0);
    let mut max_waiting = 0;
    for row in &rows {
        grand_total += row.total;
        total_waiting += row.waiting;
        total_remembered += row.remembered;
        total_disagrees += row.disagrees;
        if !row.folded {
            for cell in &row.cells {
                max_waiting = max_waiting.max(cell.waiting);
            }
        }
    }
    MatrixData {
        columns,
        column_totals,
        rows,
        grand_total,
        total_waiting,
        total_remembered,
        total_disagrees,
        max_waiting,
        older_notes: older.len(),
    }
}

pub(super) fn data(m: &MemState, meetings: &[sidenote::core::Meeting]) -> MatrixData {
    build_from(&counts_for(m), meetings)
}

pub(super) fn cell_label(row: &MatrixRow, kind: RecordType, cell: CellCounts) -> String {
    let mut label = format!(
        "{}, {}: {} waiting, {} remembered",
        row.title,
        kind_one(kind),
        cell.waiting,
        cell.remembered
    );
    if cell.disagrees > 0 {
        label.push_str(&format!(", {} disagrees", cell.disagrees));
    }
    label
}

pub(super) fn selected(data: &MatrixData, cursor: (usize, usize)) -> Option<(usize, usize)> {
    if data.rows.is_empty() || data.columns.is_empty() {
        return None;
    }
    let row = cursor.0.min(data.rows.len() - 1);
    let col = cursor.1.min(data.columns.len() - 1);
    if data.rows[row].cells[col].total() > 0 {
        return Some((row, col));
    }
    data.rows.iter().enumerate().find_map(|(index, row)| {
        let col = row.cells.iter().position(|cell| cell.total() > 0)?;
        Some((index, col))
    })
}

/// Moves to the next filled cell. A row with nothing in this column gives its nearest one.
pub(super) fn moved(
    data: &MatrixData,
    cursor: (usize, usize),
    row_delta: isize,
    col_delta: isize,
) -> (usize, usize) {
    let Some((row, col)) = selected(data, cursor) else {
        return cursor;
    };
    let filled = |row: usize| {
        let cells = data.rows[row].cells.iter().enumerate();
        cells
            .filter(|(_, cell)| cell.total() > 0)
            .map(|(col, _)| col)
    };
    if row_delta != 0 {
        return row
            .checked_add_signed(row_delta)
            .filter(|row| *row < data.rows.len())
            .and_then(|row| Some((row, filled(row).min_by_key(|c| c.abs_diff(col))?)))
            .unwrap_or((row, col));
    }
    let next = if col_delta < 0 {
        filled(row).rfind(|c| *c < col)
    } else {
        filled(row).find(|c| *c > col)
    };
    (row, next.unwrap_or(col))
}

fn cell_facts<'a>(
    m: &'a MemState,
    data: &MatrixData,
    line: &MatrixRow,
    kind: RecordType,
) -> (Vec<&'a PendingProposal>, Vec<&'a MemoryRecord>) {
    let in_row = |note: &str| {
        if line.folded {
            !note.is_empty() && !data.rows.iter().any(|r| !r.folded && r.note == note)
        } else {
            note == line.note
        }
    };
    let waiting = layout::matching_proposals(m, m.kind, Some(m.tab))
        .filter(|pp| pp.proposal.record_type == kind && in_row(deck::note(pp)))
        .collect();
    let query = m.search_query();
    let remembered = if layout::pending_only(m.tab) {
        Vec::new()
    } else {
        m.records
            .iter()
            .filter(|r| {
                r.record_type == kind
                    && m.record_matches_tab(r, m.tab)
                    && m.record_matches_filters(r, &query)
                    && in_row(deck::first_meeting_id(&r.sources))
            })
            .collect()
    };
    (waiting, remembered)
}

fn cell_accepts(m: &MemState, waiting: &[&PendingProposal]) -> Vec<PendingProposal> {
    waiting
        .iter()
        .filter(|pp| bulk::acceptable(m, pp))
        .map(|pp| (*pp).clone())
        .collect()
}

fn fact_group(
    s: &State,
    line: &MatrixRow,
    kind: RecordType,
    name: &str,
    facts: &[Fact<'_>],
    p: Palette,
) -> Option<El> {
    if facts.is_empty() {
        return None;
    }
    let (note, folded) = (line.note.clone(), line.folded);
    let more = facts.len().saturating_sub(GROUP_ROWS);
    let mut group = col()
        .w_full()
        .gap(Space::X2)
        .child(group_head(name, facts.len(), p))
        .children(
            facts
                .iter()
                .take(GROUP_ROWS)
                .map(|fact| fact_row(s, fact, "memory-matrix-fact", p)),
        );
    if more > 0 {
        group = group.child(
            pressable(roles::META.line(format!("{more} more in List"), p.soft))
                .key(format!("memory-matrix-more-{name}"))
                .label(format!("Open {more} more {name} facts in List"))
                .on_press(move |s: &mut State| open_cell(s, &note, kind, folded)),
        );
    }
    Some(group)
}

fn cell_pane(s: &State, data: &MatrixData, at: (usize, usize), p: Palette) -> El {
    let m = &s.memory;
    let line = &data.rows[at.0];
    let kind = data.columns[at.1];
    let cell = line.cells[at.1];
    let (waiting, remembered) = cell_facts(m, data, line, kind);
    let when = if line.date.is_empty() {
        line.title.clone()
    } else {
        line.date.clone()
    };
    let kind_count = plural(
        cell.total(),
        &kind_one(kind).to_lowercase(),
        &match kind {
            RecordType::Story => "stories".to_string(),
            _ => kind_label(kind).to_lowercase(),
        },
    );
    let disagree = match cell.disagrees {
        0 => "none disagree".to_string(),
        1 => "1 disagrees".to_string(),
        n => format!("{n} disagree"),
    };
    let waiting_facts: Vec<Fact<'_>> = waiting.iter().copied().map(Fact::Waiting).collect();
    let remembered_facts: Vec<Fact<'_>> =
        remembered.iter().copied().map(Fact::Remembered).collect();
    let dismiss: Vec<PendingProposal> = waiting.iter().map(|pp| (*pp).clone()).collect();
    let accept = cell_accepts(m, &waiting);
    let (dismiss_count, accept_count) = (dismiss.len(), accept.len());
    let label = line.title.clone();
    let mut foot = row()
        .key("memory-matrix-cell-foot")
        .w_full()
        .pt(Space::X8)
        .gap(Space::X8)
        .items_center()
        .flex_wrap();
    if accept_count > 0 {
        foot = foot.child(
            bulk::action_button(
                format!("Accept {accept_count}"),
                "memory-matrix-cell-accept",
                true,
                m.bulk_busy,
                bulk::Request {
                    accept: true,
                    items: accept,
                    label: label.clone(),
                    staying: dismiss_count - accept_count,
                    from_key: false,
                },
                p,
            )
            .label(format!("Accept {accept_count} waiting facts from {label}")),
        );
    }
    if dismiss_count > 0 {
        foot = foot.child(
            bulk::action_button(
                format!("Dismiss {dismiss_count}"),
                "memory-matrix-cell-dismiss",
                false,
                m.bulk_busy,
                bulk::Request {
                    accept: false,
                    items: dismiss,
                    label: label.clone(),
                    staying: 0,
                    from_key: false,
                },
                p,
            )
            .label(format!(
                "Dismiss {dismiss_count} waiting facts from {label}"
            )),
        );
    }
    crate::ui::cards::panel(p)
        .key("memory-matrix-pane")
        .gap(Space::X12)
        .px(Space::X14)
        .py(Space::X14)
        .child(
            col()
                .w_full()
                .gap(Space::X4)
                .child(
                    roles::META.line(format!("{} \u{b7} {}", kind_one(kind), line.title), p.faint),
                )
                .child(roles::NAME.wrap(format!("{} from {when}", kind_count), p.ink))
                .child(roles::META.line(
                    format!(
                        "{} waiting \u{b7} {} remembered \u{b7} {disagree}",
                        cell.waiting, cell.remembered
                    ),
                    p.soft,
                )),
        )
        .children(fact_group(s, line, kind, "Waiting", &waiting_facts, p))
        .children(fact_group(
            s,
            line,
            kind,
            "Remembered",
            &remembered_facts,
            p,
        ))
        .children(
            (dismiss_count > 0)
                .then(|| col().w_full().pt(Space::X4).child(hairline(p)).child(foot)),
        )
}

fn cell_key(cursor: (usize, usize)) -> String {
    format!("memory-matrix-cell:{}:{}", cursor.0, cursor.1)
}

/// Opens the List layout filtered to one cell's type and note, as shipped without the cell pane.
pub(super) fn open_cell(s: &mut State, note: &str, kind: RecordType, folded: bool) {
    if s.block_comment_change(None) {
        return;
    }
    if s.memory.editing {
        s.memory.notice =
            Some("Your draft is kept. Save or cancel it before opening another claim.".into());
        return;
    }
    s.memory.layout_choice = layout::LayoutChoice::List;
    s.memory.kind = Some(kind);
    let meeting = (!folded).then(|| note.to_owned());
    s.memory.meeting.clone_from(&meeting);
    s.reconcile_memory_selection();
    s.save_memory_choice(|prefs| {
        prefs.memory_kind = Some(kind);
        prefs.memory_meeting = meeting;
    });
}

fn handle_key(s: &mut State, event: &KeyEvent, tx: &mut Tx, include_enter: bool) -> bool {
    if !layout::takes_page_key(&s.memory, event, layout::EffectiveLayout::Matrix) {
        return false;
    }
    let data = data(&s.memory, &s.meetings);
    let Some(current) = selected(&data, s.memory.matrix_cursor) else {
        return false;
    };
    if event.key == Key::Enter {
        if !include_enter {
            return false;
        }
        let row = &data.rows[current.0];
        let kind = data.columns[current.1];
        let note = row.note.clone();
        let folded = row.folded;
        open_cell(s, &note, kind, folded);
        return true;
    }
    if event.mods.shift && matches!(&event.key, Key::Text(text) if text == "A") {
        let row = &data.rows[current.0];
        if row.folded {
            return false;
        }
        return bulk::shift_a(s, tx, &row.note, None);
    }
    let (row_delta, col_delta) = match &event.key {
        Key::Left => (0, -1),
        Key::Right => (0, 1),
        Key::Up => (-1, 0),
        Key::Down => (1, 0),
        Key::Text(text) if text == "j" => (1, 0),
        Key::Text(text) if text == "k" => (-1, 0),
        _ => return false,
    };
    let next = moved(&data, current, row_delta, col_delta);
    s.memory.matrix_cursor = next;
    tx.scroll_into_view(cell_key(next));
    true
}

/// Enter opens the selected cell only from the grid itself, so a focused button inside keeps it.
fn grid_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let on_grid = tx.focused() == Some("memory-matrix");
    handle_key(s, event, tx, on_grid)
}

/// Keys pressed elsewhere on the page, with Up and Down also from the search box. Focus follows, so Enter then opens the selected cell.
pub(super) fn page_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let handled = handle_key(s, event, tx, false);
    if handled && s.memory.bulk_ask.is_none() {
        tx.focus("memory-matrix", true);
    }
    handled
}

/// The page colour with a share of the button fill. Mixed in Oklab, because linear light turns the olive grey.
pub(super) fn heat(p: Palette, share: f32) -> rune::Color {
    let (page, fill) = (p.bg.to_oklab(), p.button_fill.to_oklab());
    rune::Color::from_oklab(std::array::from_fn(|i| {
        page[i] + (fill[i] - page[i]) * share
    }))
}

fn cell_fill(cell: CellCounts, max_waiting: usize, p: Palette) -> rune::Color {
    if cell.waiting == 0 {
        return p.chip;
    }
    let share = cell.waiting as f32 / max_waiting.max(1) as f32;
    heat(p, MIX_BASE + MIX_SPREAD * share.min(1.0))
}

fn cell_el(
    data: &MatrixData,
    row_index: usize,
    col_index: usize,
    is_selected: bool,
    cell_w: f32,
    p: Palette,
    wide: bool,
) -> El {
    let line = &data.rows[row_index];
    let kind = data.columns[col_index];
    let cell = line.cells[col_index];
    if cell.total() == 0 {
        return el().w(cell_w).h(CELL_H).radius(corner(Radius::ROW));
    }
    let mut content = row()
        .w_full()
        .h_full()
        .center()
        .child(roles::SMALL.bold().line(cell.total().to_string(), p.ink));
    if cell.disagrees > 0 {
        content = content.child(
            dot(Space::X7, p.warn)
                .pin(None, Some(Space::X4), Some(Space::X4), None)
                .a11y_hidden(),
        );
    }
    let note = line.note.clone();
    let folded = line.folded;
    let at = (row_index, col_index);
    let mut cell = pressable(content)
        .key(cell_key(at))
        .label(cell_label(line, kind, cell))
        .focusable(false)
        .checked(is_selected)
        .w(cell_w)
        .h(CELL_H)
        .radius(corner(Radius::ROW))
        .fill(cell_fill(cell, data.max_waiting, p))
        .on_press(move |s: &mut State| {
            if wide {
                s.memory.matrix_cursor = at;
            } else {
                open_cell(s, &note, kind, folded);
            }
        });
    if is_selected {
        let focus_ring = p.accent;
        cell = cell.outline(Space::X2, Space::X0, focus_ring);
    }
    cell
}

pub(super) fn body(s: &State, width: f32, p: Palette) -> El {
    let m = &s.memory;
    let data = data(m, &s.meetings);
    if data.is_empty() {
        return if layout::pending_only(m.tab) {
            deck::body(s, width, p)
        } else {
            record_list(s, width, p)
        };
    }
    let cursor = selected(&data, m.matrix_cursor).unwrap_or((0, 0));
    let selected_label = selected(&data, m.matrix_cursor).map_or_else(
        || "Memory matrix".to_string(),
        |(row, col)| {
            cell_label(
                &data.rows[row],
                data.columns[col],
                data.rows[row].cells[col],
            )
        },
    );
    let columns = data.columns.len() as f32;
    let fixed_w = NAME_W + ALL_W + Space::X6 * (columns + 1.0) + Space::X8 * 2.0;
    let pane_w = (width - Space::X12 - fixed_w - CELL_BESIDE_W * columns).min(PANE_W);
    let beside = width >= PANE_AT && pane_w >= PANE_MIN_W;
    let (grid_w, cell_min) = if beside {
        (width - pane_w - Space::X12, CELL_BESIDE_W)
    } else {
        (width, CELL_MIN_W)
    };
    let cell_w = ((grid_w - fixed_w) / columns)
        .floor()
        .clamp(cell_min, CELL_MAX_W);
    let inner_w = fixed_w + cell_w * columns;
    let mut header = row()
        .w_full()
        .h(HEADER_H)
        .px(Space::X8)
        .gap(Space::X6)
        .items_center()
        .child(el().w(NAME_W));
    for (index, kind) in data.columns.iter().enumerate() {
        header = header.child(
            col()
                .w(cell_w)
                .items_center()
                .child(roles::META.medium().line(kind_one(*kind), p.soft))
                .child(roles::META.line(data.column_totals[index].to_string(), p.faint)),
        );
    }
    header = header.child(
        col()
            .w(ALL_W)
            .items_center()
            .child(roles::META.medium().line("All", p.soft))
            .child(roles::META.line(data.grand_total.to_string(), p.faint)),
    );
    let mut grid = col().w(inner_w).child(header);
    let matrix_notes = m.matrix_notes.clone();
    for (row_index, matrix_row) in data.rows.iter().enumerate() {
        let can_select = !matrix_row.folded && matrix_row.waiting > 0;
        let selected = can_select && matrix_notes.contains(&matrix_row.note);
        let note_id = matrix_row.note.clone();
        let mut name_cell = row().w(NAME_W).gap(Space::X6).items_center();
        if can_select {
            let (fill, border) = if selected {
                (p.button_fill, p.button_fill)
            } else {
                (p.card, p.line)
            };
            let box_el = row()
                .w(Space::X16)
                .h(Space::X16)
                .center()
                .radius(corner(Space::X4))
                .fill(fill)
                .border(Space::X1, border)
                .children(selected.then(|| roles::META.bold().line("\u{2713}", p.button_ink)));
            name_cell = name_cell.child(
                pressable(box_el)
                    .key(format!("memory-matrix-check-{row_index}"))
                    .label(format!("Select {}", matrix_row.title))
                    .checked(selected)
                    .on_press(move |s: &mut State| {
                        if !s.memory.matrix_notes.remove(&note_id) {
                            s.memory.matrix_notes.insert(note_id.clone());
                        }
                    }),
            );
        }
        name_cell = name_cell
            .child(
                roles::SMALL
                    .medium()
                    .line(matrix_row.title.clone(), p.ink)
                    .grow(1.0)
                    .min_w(Space::X0),
            )
            .children(
                (!matrix_row.date.is_empty())
                    .then(|| roles::META.line(matrix_row.date.clone(), p.faint)),
            );
        let mut line = row()
            .w_full()
            .h(row_height(ROW_H))
            .px(Space::X8)
            .gap(Space::X6)
            .items_center()
            .child(name_cell);
        for col_index in 0..data.columns.len() {
            line = line.child(cell_el(
                &data,
                row_index,
                col_index,
                cursor == (row_index, col_index),
                cell_w,
                p,
                beside,
            ));
        }
        line = line.child(
            row()
                .key(format!("memory-matrix-total-{row_index}"))
                .w(ALL_W)
                .center()
                .child(
                    roles::SMALL
                        .bold()
                        .line(matrix_row.total.to_string(), p.soft),
                ),
        );
        grid = grid.child(line);
    }
    let legend = row()
        .key("memory-matrix-legend")
        .w_full()
        .flex_wrap()
        .gap(Space::X12)
        .items_center()
        .mt(Space::X10)
        .children((data.total_disagrees > 0).then(|| {
            row()
                .gap(Space::X6)
                .items_center()
                .child(dot(Space::X7, p.warn))
                .child(roles::META.line("disagrees with something remembered", p.faint))
        }))
        .children(
            (data.max_waiting > 0)
                .then(|| roles::META.line("Stronger colour means more waiting", p.faint)),
        );
    let visible_selected: std::collections::BTreeSet<&str> = data
        .rows
        .iter()
        .filter(|r| !r.folded && r.waiting > 0 && matrix_notes.contains(&r.note))
        .map(|r| r.note.as_str())
        .collect();
    let n_notes = visible_selected.len();
    let multi_bar = (n_notes > 0).then(|| {
        let items: Vec<PendingProposal> = layout::proposals(m, m.kind)
            .filter(|pp| visible_selected.contains(deck::note(pp)) && bulk::acceptable(m, pp))
            .cloned()
            .collect();
        let n_accept = items.len();
        let summary = format!(
            "{} selected \u{b7} {}",
            plural(n_notes, "note", "notes"),
            plural(n_accept, "fact", "facts")
        );
        let req = bulk::Request {
            accept: true,
            items,
            label: plural(n_notes, "selected note", "selected notes"),
            staying: 0,
            from_key: false,
        };
        let accept_btn = (n_accept > 0).then(|| {
            bulk::action_button(
                format!("Accept {n_accept}"),
                "memory-matrix-multi-accept",
                true,
                m.bulk_busy,
                req,
                p,
            )
        });
        row()
            .key("memory-matrix-multi")
            .w_full()
            .flex_wrap()
            .gap(Space::X8)
            .mt(Space::X8)
            .px(Space::X12)
            .py(Space::X8)
            .radius(corner(Radius::ROW))
            .fill(p.chip)
            .items_center()
            .child(roles::SMALL.wrap(summary, p.ink).grow(1.0).min_w(Space::X0))
            .child(
                button("Clear", "memory-matrix-multi-clear", false, p)
                    .on_press(|s: &mut State| s.memory.matrix_notes.clear()),
            )
            .children(accept_btn)
    });
    let matrix = col()
        .key("memory-matrix")
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X8)
        .focusable(true)
        .role("group")
        .label(format!(
            "Memory matrix. Arrow keys move. Enter opens. {selected_label}"
        ))
        .focus_return("memory-layout")
        .on_key(grid_key)
        .child(roles::META.wrap(
            "Memories by meeting and category. Select any cell to inspect or approve.",
            p.soft,
        ))
        .child(
            crate::ui::cards::panel(p).py(Space::X8).child(
                col()
                    .key("memory-matrix-scroll")
                    .w_full()
                    .min_w(Space::X0)
                    .scroll_x()
                    .child(grid),
            ),
        )
        .child(legend)
        .children(multi_bar);
    if !beside {
        return matrix;
    }
    row()
        .w_full()
        .gap(Space::X12)
        .items_start()
        .child(col().w(Space::X0).grow(1.0).min_w(Space::X0).child(matrix))
        .child(
            col()
                .w(pane_w)
                .min_w(Space::X0)
                .child(cell_pane(s, &data, cursor, p)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{self, theme};
    use chrono::{DateTime, Local};
    use rune::{Env, Key, Runtime, text::TextSystem};

    fn record(id: String, kind: RecordType, note: &str) -> MemoryRecord {
        let text = format!("Synthetic fact {id}");
        let mut record: MemoryRecord = serde_json::from_value(serde_json::json!({
            "id": id, "type": kind, "text": text,
            "project": "Workshop", "people": [], "sources": [],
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

    fn proposal(id: String, kind: RecordType, note: &str, supersede: bool) -> PendingProposal {
        let mut proposal = sample_proposal();
        proposal.proposal.id = id;
        proposal.proposal.record_type = kind;
        proposal.proposal.text = "Synthetic proposal fact".into();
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

    #[test]
    fn matrix_totals_agree_with_filter_pills_and_older_notes_fold() {
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            ..Default::default()
        };
        let mut expected = [0usize; 6];
        for i in 0..240 {
            let kind = KINDS[i % 6];
            expected[i % 6] += 1;
            memory.proposals.push(proposal(
                format!("p{i}"),
                kind,
                &format!("note-{}", i % 20),
                i < 6,
            ));
        }
        for i in 0..140 {
            expected[i % 6] += 1;
            memory.records.push(record(
                format!("r{i}"),
                KINDS[i % 6],
                &format!("note-{}", i % 20),
            ));
        }
        let meetings: Vec<_> = (0..20)
            .map(|n| {
                meeting(
                    &format!("note-{n}"),
                    &format!("Note {n}"),
                    &format!("2026-11-{:02}T10:00:00Z", n + 1),
                )
            })
            .collect();
        let data = data(&memory, &meetings);
        let counts = layout::filter_counts(&memory);
        assert_eq!(counts[0], (Tab::Review, "Pending", 234));
        assert_eq!(counts[1], (Tab::Conflicts, "Review", 6));
        assert_eq!(counts[2], (Tab::All, "All", 380));
        assert_eq!(counts[3], (Tab::Accepted, "Accepted", 140));
        assert_eq!(data.total_waiting, counts[0].2 + counts[1].2);
        assert_eq!(data.total_remembered, counts[3].2);
        assert_eq!(data.total_disagrees, counts[1].2);
        assert_eq!(data.grand_total, counts[2].2);
        assert_eq!(data.column_totals, expected.to_vec());
        assert_eq!(data.column_totals.iter().sum::<usize>(), data.grand_total);
        assert_eq!(
            data.rows.iter().map(|row| row.total).sum::<usize>(),
            data.grand_total
        );
        assert_eq!(data.rows.len(), 9);
        assert_eq!(data.older_notes, 12);
        assert_eq!(data.rows[0].note, "note-19");
        assert_eq!(data.rows[0].title, "Note 19");
        assert!(data.rows[8].folded);
        assert_eq!(data.rows[8].title, "12 older notes");
    }

    #[test]
    fn matrix_cell_label_and_arrow_moves_skip_empty_cells() {
        let mut memory = MemState {
            migrated: true,
            tab: Tab::All,
            ..Default::default()
        };
        for i in 0..9 {
            memory.proposals.push(proposal(
                format!("p{i}"),
                RecordType::Decision,
                "note-a",
                i == 0,
            ));
        }
        for i in 0..4 {
            memory
                .records
                .push(record(format!("r{i}"), RecordType::Decision, "note-a"));
        }
        memory.proposals.push(proposal(
            "other".into(),
            RecordType::Person,
            "note-b",
            false,
        ));
        memory
            .records
            .push(record("other-r".into(), RecordType::Story, "note-b"));
        let meetings = vec![
            meeting("note-a", "Vendor pilot sync", "2026-11-25T10:00:00Z"),
            meeting("note-b", "Beta note", "2026-11-26T10:00:00Z"),
        ];
        let data = data(&memory, &meetings);
        let beta = &data.rows[0];
        let alpha = &data.rows[1];
        assert_eq!(beta.title, "Beta note");
        assert_eq!(alpha.title, "Vendor pilot sync");
        let decision = KINDS
            .iter()
            .position(|kind| *kind == RecordType::Decision)
            .unwrap();
        let visible = data
            .columns
            .iter()
            .position(|kind| *kind == RecordType::Decision)
            .unwrap();
        assert_eq!(
            alpha.cells[visible],
            CellCounts {
                waiting: 9,
                remembered: 4,
                disagrees: 1
            }
        );
        assert_eq!(
            cell_label(alpha, RecordType::Decision, alpha.cells[visible]),
            "Vendor pilot sync, Decision: 9 waiting, 4 remembered, 1 disagrees"
        );
        assert_eq!(moved(&data, (1, visible), 0, 1), (1, visible));
        assert_eq!(moved(&data, (1, visible), -1, 0), (0, 0));
        assert_eq!(moved(&data, (0, 0), 0, 1), (0, 2));
        assert_ne!(decision, visible);
    }

    #[test]
    fn opening_a_cell_forces_list_with_its_type_and_meeting() {
        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.store.root = root.path().to_owned();
        state.memory.migrated = true;
        state.memory.tab = Tab::All;
        open_cell(&mut state, "note-a", RecordType::Decision, false);
        assert_eq!(state.memory.layout_choice, layout::LayoutChoice::List);
        assert_eq!(state.memory.layout(), layout::EffectiveLayout::List);
        assert_eq!(state.memory.kind, Some(RecordType::Decision));
        assert_eq!(state.memory.meeting.as_deref(), Some("note-a"));
        open_cell(&mut state, "", RecordType::Decision, true);
        assert_eq!(state.memory.meeting, None);
        state.memory.tab = Tab::Review;
        assert_eq!(state.memory.layout(), layout::EffectiveLayout::List);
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
            layout_choice: layout::LayoutChoice::Matrix,
            ..Default::default()
        };
        state.meetings = vec![
            meeting("note-a", "Alpha note", "2026-11-25T10:00:00Z"),
            meeting("note-b", "Beta note", "2026-11-26T10:00:00Z"),
        ];
        state.memory.proposals = vec![
            proposal("p-b1".into(), RecordType::Decision, "note-b", true),
            proposal("p-b2".into(), RecordType::Decision, "note-b", false),
            proposal("p-b3".into(), RecordType::Person, "note-b", false),
            proposal("p-a1".into(), RecordType::Decision, "note-a", false),
        ];
        state.memory.records = vec![
            record("r-b".into(), RecordType::Decision, "note-b"),
            record("r-a1".into(), RecordType::Person, "note-a"),
            record("r-a2".into(), RecordType::Person, "note-a"),
            record("r-none".into(), RecordType::Story, ""),
        ];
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

    fn press(rt: &mut Runtime<State>, key: &str) {
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        rt.key(Key::Text(" ".into()).into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn matrix_arrows_enter_and_forced_deck_survive_filter_changes() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = render(page_state(root.path()), 1320.0);
        assert!(rt.find("memory-matrix").is_some());
        press(&mut rt, "memory-layout");
        assert!(rt.find("memory-layout-Matrix").is_some());
        press(&mut rt, "memory-layout-Matrix");
        rt.update(|_, tx| tx.focus("memory-matrix", true));
        rt.frame(0.0);
        rt.key(Key::Right.into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.memory.matrix_cursor, (0, 1));
        rt.key(Key::Enter.into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.memory.layout_choice, layout::LayoutChoice::List);
        assert_eq!(rt.state.memory.kind, Some(RecordType::Decision));
        assert_eq!(rt.state.memory.meeting.as_deref(), Some("note-b"));
        press(&mut rt, "memory-layout");
        press(&mut rt, "memory-layout-Deck");
        rt.update(|s, _| s.set_memory_view(Tab::All));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.memory.layout(), layout::EffectiveLayout::Deck);
        assert!(rt.find("mprop-p-b1").is_some());
        assert!(rt.find("mrow-r-b").is_some());
        assert!(rt.find("memory-matrix").is_none());
    }

    #[test]
    fn no_source_cell_and_forced_layouts_list_only_what_shows() {
        let root = tempfile::tempdir().unwrap();
        let mut state = page_state(root.path());
        state
            .memory
            .records
            .push(record("r-story".into(), RecordType::Story, "note-a"));
        open_cell(&mut state, "", RecordType::Story, false);
        assert_eq!(state.memory.shown_ids(), ["r-none"]);
        state.memory.kind = None;
        state.memory.meeting = None;
        state.memory.layout_choice = layout::LayoutChoice::Deck;
        assert_eq!(
            state.memory.shown_ids(),
            [
                "p-b1", "p-b2", "p-b3", "p-a1", "r-a1", "r-a2", "r-b", "r-none", "r-story"
            ],
            "Kept in Cards lists saved memory after the suggestions"
        );
    }

    #[test]
    fn arrows_from_filters_and_search_move_focus_to_the_matrix() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = render(page_state(root.path()), 1320.0);
        for start in ["memory-view-Pending", "mem-search"] {
            rt.update(|s, tx| {
                s.memory.layout_choice = layout::LayoutChoice::Matrix;
                s.memory.kind = None;
                s.memory.meeting = None;
                s.memory.matrix_cursor = (0, 0);
                tx.focus(start, true);
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            rt.key(Key::Down.into());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            rt.key(Key::Enter.into());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.memory.layout_choice,
                layout::LayoutChoice::List,
                "{start}"
            );
            assert_eq!(
                rt.state.memory.meeting.as_deref(),
                Some("note-a"),
                "{start}"
            );
        }
    }

    #[test]
    fn matrix_stays_inside_a_360_page() {
        let root = tempfile::tempdir().unwrap();
        let rt = render(page_state(root.path()), 360.0);
        let rect = rt.presented("memory-matrix").expect("matrix").0;
        assert!(rect[0] >= 0.0 && rect[0] + rect[2] <= 360.0, "{rect:?}");
        assert!(rt.find("memory-matrix-cell:0:0").is_some());
    }

    #[test]
    fn matrix_row_checkboxes_toggle_selection_and_multi_bar() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = render(page_state(root.path()), 1320.0);
        assert!(rt.find("memory-matrix-check-0").is_some());
        assert!(rt.find("memory-matrix-multi").is_none());
        press(&mut rt, "memory-matrix-check-0");
        assert_eq!(rt.state.memory.matrix_notes.len(), 1);
        assert!(rt.find("memory-matrix-multi").is_some());
        assert!(rt.find("memory-matrix-multi-accept").is_some());
        press(&mut rt, "memory-matrix-multi-clear");
        assert!(rt.state.memory.matrix_notes.is_empty());
        rt.state.memory.matrix_notes.insert("hidden-folded".into());
        rt.frame(0.0);
        assert!(rt.find("memory-matrix-multi").is_none());
    }

    #[test]
    fn enter_on_a_row_checkbox_selects_it_and_opens_no_cell() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = render(page_state(root.path()), 1320.0);
        rt.update(|_, tx| tx.focus("memory-matrix-check-0", true));
        rt.frame(0.0);
        rt.repeat_key(Key::Enter.into());
        rt.frame(0.0);
        assert!(rt.state.memory.matrix_notes.is_empty());
        rt.key(Key::Enter.into());
        rt.frame(0.0);
        assert_eq!(rt.state.memory.matrix_notes.len(), 1);
        assert_eq!(rt.state.memory.layout_choice, layout::LayoutChoice::Matrix);
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.click(key);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn cell_facts_match_the_cell_counts_for_normal_folded_and_no_source_rows() {
        let root = tempfile::tempdir().unwrap();
        let mut state = page_state(root.path());
        for i in 0..9 {
            let note = format!("note-c{i}");
            let started = format!("2026-10-{:02}T10:00:00Z", i + 1);
            state
                .meetings
                .push(meeting(&note, &format!("Older {i}"), &started));
            state
                .memory
                .records
                .push(record(format!("r-c{i}"), RecordType::Decision, &note));
        }
        let data = data(&state.memory, &state.meetings);
        let folded = data.rows.iter().position(|r| r.folded).unwrap();
        let none = data
            .rows
            .iter()
            .position(|r| !r.folded && r.note.is_empty());
        for row_index in [0, 1, folded, none.unwrap()] {
            let line = &data.rows[row_index];
            for (index, kind) in data.columns.iter().enumerate() {
                let (waiting, remembered) = cell_facts(&state.memory, &data, line, *kind);
                let cell = line.cells[index];
                assert_eq!(waiting.len(), cell.waiting, "{} {kind:?}", line.title);
                assert_eq!(remembered.len(), cell.remembered, "{} {kind:?}", line.title);
            }
        }
    }

    #[test]
    fn wide_cell_press_moves_the_pane_and_stays_in_the_matrix() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = render(page_state(root.path()), 1320.0);
        assert!(rt.find("memory-matrix-fact-p-b1").is_none());
        click(&mut rt, "memory-matrix-cell:0:1");
        assert_eq!(rt.state.memory.matrix_cursor, (0, 1));
        assert!(rt.find("memory-matrix-fact-p-b1").is_some());
        click(&mut rt, "memory-matrix-cell:1:1");
        assert_eq!(rt.state.memory.matrix_cursor, (1, 1));
        assert!(rt.find("memory-matrix-fact-p-b1").is_none());
        assert!(rt.find("memory-matrix-fact-p-a1").is_some());
        assert!(rt.find("memory-matrix").is_some());
        assert_ne!(rt.state.memory.layout_choice, layout::LayoutChoice::List);
        assert_eq!(rt.state.memory.meeting, None);

        let mut narrow = render(page_state(root.path()), 360.0);
        assert!(narrow.find("memory-matrix-pane").is_none());
        click(&mut narrow, "memory-matrix-cell:1:0");
        assert_eq!(
            narrow.state.memory.layout_choice,
            layout::LayoutChoice::List
        );
        assert_eq!(narrow.state.memory.meeting.as_deref(), Some("note-a"));
    }

    #[test]
    fn pane_leaves_every_column_in_view() {
        let root = tempfile::tempdir().unwrap();
        let mut state = page_state(root.path());
        for (i, kind) in KINDS.into_iter().enumerate() {
            let record = record(format!("r-all-{i}"), kind, "note-b");
            state.memory.records.push(record);
        }
        let rt = render(state, 1320.0);
        assert!(rt.find("memory-matrix-pane").is_some());
        let info = |key: &str| {
            let mut all = rt.elements().into_iter();
            all.find(|e| e.key.as_deref() == Some(key)).unwrap()
        };
        let total = info("memory-matrix-total-0");
        assert_eq!(total.visible, total.rect);
        let [x, _, w, _] = total.rect;
        assert!(x + w <= info("memory-matrix-pane").rect[0]);
    }

    #[test]
    fn cell_accept_skips_supersede_and_commented_proposals() {
        let memory = MemState {
            migrated: true,
            tab: Tab::All,
            ..Default::default()
        };
        let plain = proposal("plain".into(), RecordType::Decision, "note-a", false);
        let supersede = proposal("supersede".into(), RecordType::Decision, "note-a", true);
        let mut commented = proposal("commented".into(), RecordType::Decision, "note-a", false);
        commented.comment = Some("Check the date".into());
        let waiting = [&plain, &supersede, &commented];
        let accept = cell_accepts(&memory, &waiting);
        let ids: Vec<&str> = accept.iter().map(|pp| pp.proposal.id.as_str()).collect();
        assert_eq!(ids, ["plain"]);
    }
}
