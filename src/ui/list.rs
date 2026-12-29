//! The Notes page: every note in one calm column under day headings, with the view control,
//! the Filter menu and the sidebar's project and device filters narrowing it.
use super::{
    ListItem, ListKind, State,
    annotations::MarkScreen,
    ask,
    nav::Filter,
    project, roles,
    theme::{PAGE_TITLE, Palette, display},
    widgets::{
        ButtonDisabled, highlighted, home_page_shell_with_outset, icon_button, link, menu_row,
        menu_surface, menu_trigger, notice_bar, page_notices, pressable, quiet_button, scroll,
        state::empty_state,
    },
};
use crate::ui::kit::line_input::LineInput;
use rune::{Align, El, Key, Side, Span, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Kit, TextInput};
use sidenote::core::{
    self, Meeting, SearchHit, SearchSource,
    notes::{JobState, Request},
};

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn attendees(m: &Meeting) -> String {
    match m.summary.people.as_slice() {
        [] => m.summary.kind.clone(),
        [a] => a.clone(),
        [a, b] => format!("{a}, {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// Who was there, else what kind of meeting it was, then what came out of it.
pub(super) fn people_line(m: &Meeting) -> String {
    let who = attendees(m);
    let decided = m.points().filter(|p| p.kind == "decided").count();
    let mut parts = vec![who];
    if let Some(device) = &m.device {
        parts.push(format!("from {device}"));
    }
    if decided > 0 {
        parts.push(plural(decided, "decision", "decisions"));
    }
    if !m.summary.todo.is_empty() {
        parts.push(plural(m.summary.todo.len(), "task", "tasks"));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" \u{b7} ")
}

fn source_name(source: SearchSource) -> &'static str {
    match source {
        SearchSource::Title => "Title",
        SearchSource::Summary => "Summary",
        SearchSource::Notes => "Your notes",
        SearchSource::Transcript => "Transcript",
    }
}

pub(super) fn snippet(hit: &SearchHit, p: Palette) -> El {
    let (text, matches) = flat_ranges(&hit.snippet.text, &hit.snippet.matches);
    col()
        .mt(4.0)
        .gap(1.0)
        .child(roles::CAPTION.wrap(source_name(hit.source), p.faint))
        .child(highlighted(&text, &matches, roles::SMALL, p.soft, p.hit))
}

pub(super) fn excerpt(snippet: &core::Snippet, p: Palette) -> El {
    let (text, matches) = flat_ranges(&snippet.text, &snippet.matches);
    highlighted(&text, &matches, roles::SMALL, p.soft, p.hit)
        .truncate()
        .min_w(0.0)
}

struct RowSnippet {
    text: String,
    matches: Vec<std::ops::Range<usize>>,
}

impl RowSnippet {
    fn new(hit: &SearchHit) -> Option<Self> {
        if hit.source == SearchSource::Title {
            return None;
        }
        let lead = format!("{}: ", source_name(hit.source));
        let (text, matches) = flat_ranges(&hit.snippet.text, &hit.snippet.matches);
        let matches = matches
            .into_iter()
            .map(|r| r.start + lead.len()..r.end + lead.len())
            .collect();
        Some(Self {
            text: format!("{lead}{text}"),
            matches,
        })
    }

    fn draw(&self, p: Palette) -> El {
        let spans = self
            .matches
            .iter()
            .map(|r| Span::new(r.start, r.end).weight(600.0).bg(p.hit, 1.5))
            .collect::<Vec<_>>();
        roles::SMALL.line(self.text.clone(), p.soft).spans(spans)
    }
}

fn clear_search(s: &mut State) {
    s.search = TextEdit::new("");
    s.on_search_changed();
}

fn search_key(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    match e.key {
        Key::Up => {
            s.keyboard = true;
            s.move_cursor(-1, tx)
        }
        Key::Down => {
            s.keyboard = true;
            s.move_cursor(1, tx)
        }
        Key::Enter => s.open_cursor(tx),
        Key::Escape => {
            clear_search(s);
            tx.blur();
        }
        _ => return false,
    }
    true
}

fn search_box(s: &State, k: &Kit, p: Palette) -> El {
    use crate::ui::kit::tokens::{Radius, Size};
    TextInput::new(&s.search)
        .leading_icon(&super::icons::SEARCH)
        .leading_icon_size(super::icons::INLINE)
        .plain()
        .placeholder("Search notes")
        .label("Search notes")
        .on_line_edit(|s: &mut State| &mut s.search)
        .on_change(|s: &mut State, _| s.on_search_changed())
        .on_key(search_key)
        .height(Size::ICON_BUTTON)
        .build(k)
        .key("search")
        .border(
            1.0,
            if s.search.focused {
                p.accent
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .radius(Radius::ICON_BUTTON)
        .fill(p.chip)
        .w_full()
        .min_w(0.0)
}

fn list_empty_state(s: &State, p: Palette) -> El {
    let no_notes = !s.list_has_notes;
    let load_failed = !s.scan_errors.is_empty()
        || s.note_catalog.captures_unavailable
        || s.note_catalog.notebooks_unavailable;
    let (title, body, action) = if no_notes && s.launch_preview.is_some() {
        (
            "Loading your notes...",
            "They will appear here in a moment.",
            None,
        )
    } else if no_notes && load_failed {
        (
            "Could not read your notes",
            "Sidenote has not changed or deleted any files. Try again, or check the message above.",
            Some(
                quiet_button("Try again", "meetings-read-again", p)
                    .on_press(|s: &mut State| s.request_refresh()),
            ),
        )
    } else if no_notes {
        (
            "No meetings yet",
            "Choose New note to start a recording. It will appear here when it is ready.",
            None,
        )
    } else if !s.search.text.trim().is_empty() {
        (
            "No notes match",
            "Try a different search or clear the search field.",
            Some(
                quiet_button("Clear search", "meetings-clear-search", p).on_press(
                    |s: &mut State| {
                        clear_search(s);
                        s.search.focused = true;
                    },
                ),
            ),
        )
    } else if s.meetings_view != MeetingsView::All
        || s.meetings_facet != MeetingsFacet::Any
        || s.notes_filter.is_active()
    {
        (
            "No notes match this view",
            "Show all notes to see the full list.",
            Some(
                quiet_button("Show all notes", "meetings-view-reset", p)
                    .on_press(|s: &mut State| s.clear_notes_filters()),
            ),
        )
    } else {
        (
            "No notes here yet",
            "Show all notes to see the full list.",
            None,
        )
    };
    empty_state(title, body, action, p)
        .px(crate::ui::kit::tokens::Space::X10)
        .key("meetings-empty-state")
}

// ---- home --------------------------------------------------------------------------------

/// The meetings list's own view filter. It is orthogonal to the sidebar's project and
/// device filters, which narrow the same rows through `matches_filter`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum MeetingsView {
    #[default]
    All,
    Mine,
    WithOthers,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum MeetingsFacet {
    #[default]
    Any,
    WithTasks,
    WithDecisions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotesDateFilter {
    #[default]
    AnyTime,
    Today,
    Last7Days,
    Last30Days,
}

impl NotesDateFilter {
    pub(super) fn matches(
        self,
        at: Option<chrono::DateTime<chrono::Local>>,
        today: chrono::NaiveDate,
    ) -> bool {
        if self == Self::AnyTime {
            return true;
        }
        let Some(date) = at.map(|t| t.with_timezone(&chrono::Local).date_naive()) else {
            return false;
        };
        let days = (today - date).num_days();
        match self {
            Self::AnyTime => true,
            Self::Today => days == 0,
            Self::Last7Days => (0..=6).contains(&days),
            Self::Last30Days => (0..=29).contains(&days),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotesFilter {
    pub person_key: Option<String>,
    pub date: NotesDateFilter,
    pub with_pictures: bool,
}

impl NotesFilter {
    pub(super) fn is_active(&self) -> bool {
        self.person_key.is_some() || self.date != NotesDateFilter::AnyTime || self.with_pictures
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl State {
    pub(super) fn matches_meetings_view(&self, meeting: &Meeting) -> bool {
        let has_others = || {
            meeting.summary.people.iter().any(|name| {
                !name.trim().is_empty()
                    && !self.people.affiliations.is_self(name, &self.tasks.teams)
            })
        };
        let owned = match self.meetings_view {
            MeetingsView::All => true,
            MeetingsView::Mine => !has_others(),
            MeetingsView::WithOthers => has_others(),
        };
        owned
            && match self.meetings_facet {
                MeetingsFacet::Any => true,
                MeetingsFacet::WithTasks => !meeting.summary.todo.is_empty(),
                MeetingsFacet::WithDecisions => meeting.points().any(|p| p.kind == "decided"),
            }
    }

    pub(super) fn set_meetings_view(&mut self, view: MeetingsView) {
        if self.meetings_view != view {
            self.meetings_view = view;
            self.cursor = 0;
            self.refresh_list();
        }
    }
}

/// One round initial for a person on a meeting row: a 20px circle on the chip fill with a
/// 2px ring matching the row fill, the first letter upcased in 9.5/600, labelled with the full
/// name. The 24px rings overlap by 10px, leaving the disc centres 14px apart.
fn row_avatar(name: &str, overlap: bool, ring: rune::Color, p: Palette) -> El {
    // The first letter or digit, so leading spaces or symbols do not leave a blank circle.
    let initial: String = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| name.trim().chars().next())
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let disc = col()
        .size(20.0, 20.0)
        .radius(10.0)
        .fill(if ring == p.chip { p.bg } else { p.chip })
        .center()
        .label(name)
        .child(
            text(initial)
                .font(TextStyle::new(9.5, 600.0).lh(20.0))
                .color(p.ink),
        );
    let mut avatar = col()
        .size(24.0, 24.0)
        .radius(12.0)
        .fill(ring)
        .center()
        .child(disc);
    if overlap {
        avatar = avatar.ml(-10.0);
    }
    avatar
}

/// Saved text on one line: line breaks and runs of spaces become single spaces.
pub(super) fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
pub(super) const BROKEN_TITLES: [&str; 2] = ["Supplier\ncatch up", "Supplier\r\ncatch up"];
#[cfg(test)]
pub(super) const TITLED_MEETING: &str = "1800000000000-1";

/// Draws `view` with a saved meeting title that has a line break, and checks that every text and
/// label is on one line, that `want` is among them, and that the saved title is unchanged.
#[cfg(test)]
pub(super) fn assert_titles_on_one_line(
    want: &[&str],
    setup: impl Fn(&mut State),
    view: fn(&State, &mut rune::Cx<State>) -> El,
) {
    use chrono::TimeZone;

    let _scoped = crate::test_paths::scoped();
    for raw in BROKEN_TITLES {
        let mut state = State::new();
        let mut meeting = super::perf_meeting(
            TITLED_MEETING.into(),
            raw.into(),
            chrono::Local
                .with_ymd_and_hms(2026, 11, 12, 9, 0, 0)
                .unwrap(),
            serde_json::from_value(serde_json::json!({
                "title": "Supplier",
                "topics": [{
                    "title": "Plan",
                    "points": [{"type": "decided", "text": "Ship on Friday"}]
                }],
                "todo": [
                    {"task": "Send the quote", "owner": "Avery"},
                    {"task": "Send the quote", "owner": "Avery"}
                ]
            }))
            .unwrap(),
        );
        meeting.diary_title = raw.into();
        state.meetings = vec![meeting];
        let tasks = &mut state.tasks;
        tasks.all = core::build_tasks(
            &state.meetings,
            &tasks.pipeline,
            &tasks.projects,
            &tasks.overrides,
            &tasks.checked,
        );
        tasks.items = tasks.all.clone();
        tasks.items_changed();
        setup(&mut state);
        let mut rt = rune::Runtime::with_text(
            state,
            view,
            (900.0, 2000.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                super::theme::fonts(),
                (super::theme::SANS, "Inter Variable"),
            ),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let shown: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .flat_map(|e| [e.text, e.label, e.help, e.accessible_name])
            .flatten()
            .collect();
        for text in &shown {
            assert!(!text.contains(['\n', '\r']), "{raw:?} drew {text:?}");
        }
        for text in want {
            assert!(
                shown.iter().any(|s| s == text),
                "{raw:?} is missing {text:?} in {shown:?}"
            );
        }
        assert_eq!(rt.state.meetings[0].title, raw);
    }
}

pub(super) fn flat_ranges(
    s: &str,
    ranges: &[std::ops::Range<usize>],
) -> (String, Vec<std::ops::Range<usize>>) {
    let mut out = String::with_capacity(s.len());
    let mut map = vec![0; s.len() + 1];
    let mut space = false;
    for (i, ch) in s.char_indices() {
        let pos = if ch.is_whitespace() {
            space |= !out.is_empty();
            out.len()
        } else {
            if std::mem::take(&mut space) {
                out.push(' ');
            }
            let at = out.len();
            out.push(ch);
            at
        };
        map[i..i + ch.len_utf8()].fill(pos);
    }
    map[s.len()] = out.len();
    let mapped = ranges
        .iter()
        .filter_map(|r| {
            let (a, b) = (map[r.start.min(s.len())], map[r.end.min(s.len())]);
            (a < b).then_some(a..b)
        })
        .collect();
    (out, mapped)
}

/// Compact avatar stack: up to 3 initial circles and "+n" for the rest. A count of two digits
/// takes the third circle's place, so it still fits the column.
fn row_people(m: &Meeting, extra: Option<&str>, ring: rune::Color, p: Palette) -> Option<El> {
    let people = &m.summary.people;
    let shown = &people[..people.len().min(if people.len() > 12 { 2 } else { 3 })];
    if shown.is_empty() {
        return None;
    }

    let mut stack = row().items_center();
    for (i, name) in shown.iter().enumerate() {
        stack = stack.child(row_avatar(name, i > 0, ring, p));
    }
    if let Some(extra) = extra {
        stack = stack.child(row_line(extra, (10.0, 400.0, 16.0), p.faint).ml(-2.0));
    }
    Some(stack)
}

/// Project dot and name when the Projects feature is enabled and the meeting belongs to one.
fn row_project(s: &State, id: &str, p: Palette) -> Option<El> {
    let name = s
        .meeting_project(id)?
        .name
        .filter(|n| !n.trim().is_empty())?;
    let dot_color = super::projects_page::named_project_dot_color(s, &name, p);
    Some(
        row()
            .items_center()
            .gap(8.0)
            .shrink()
            .child(el().size(8.0, 8.0).radius(4.0).fill(dot_color))
            .child(row_line(&name, ROW_FACT, p.soft).label(name)),
    )
}

static PICTURE_ICON: rune::Icon = rune::Icon {
    name: "solar-gallery-picture",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.8"><rect x="2.5" y="3.5" width="19" height="17" rx="4"/><circle cx="16" cy="8.5" r="1.7"/><path d="m3 15 3.2-2.8a2 2 0 0 1 2.7.1l4.2 4.2a2 2 0 0 0 2.6.2l.3-.2a2.4 2.4 0 0 1 3 .3l2 1.9"/></g>"#,
};

static FILTER_ICON: rune::Icon = rune::Icon {
    name: "solar-tuning",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.8"><path d="M9.5 14C11.1569 14 12.5 15.3431 12.5 17C12.5 18.6568 11.1569 20 9.5 20C7.84315 20 6.5 18.6568 6.5 17C6.5 15.3431 7.84315 14 9.5 14Z"/><path d="M14.5 3.99998C12.8431 3.99998 11.5 5.34312 11.5 6.99998C11.5 8.65683 12.8431 9.99998 14.5 9.99998C16.1569 9.99998 17.5 8.65683 17.5 6.99998C17.5 5.34312 16.1569 3.99998 14.5 3.99998Z"/><path d="M15 16.9585L22 16.9585"/><path d="M9 6.9585L2 6.9585"/><path d="M2 16.9585L4 16.9585"/><path d="M22 6.9585L20 6.9585"/></g>"#,
};

fn picture_count_label(count: u32) -> String {
    if count == 1 {
        "1 picture".into()
    } else {
        format!("{count} pictures")
    }
}

fn picture_text(count: u32) -> Option<(String, String)> {
    (count > 0).then(|| (picture_count_label(count), count.to_string()))
}

fn picture_count(value: Option<&(String, String)>, p: Palette) -> Option<El> {
    use crate::ui::kit::tokens::Space;
    let (label, count) = value?;
    Some(
        row()
            .items_center()
            .gap(Space::X5)
            .label(label.as_str())
            .child(rune::icon(&PICTURE_ICON, super::icons::INLINE).color(p.soft))
            .child(roles::META.line(count.clone(), p.soft)),
    )
}

const TIME_COL_W: f32 = 44.0;
const PICTURE_COL_W: f32 = 40.0;
const PEOPLE_COL_W: f32 = 64.0;
const PROJECT_COL_W: f32 = 104.0;

/// Size, weight and line height of a row's title, and of the facts beside it.
const ROW_TITLE: (f32, f32, f32) = (14.0, 500.0, 20.0);
const ROW_FACT: (f32, f32, f32) = (13.0, 400.0, 20.0);

/// One line of row text that ends in an ellipsis when it does not fit.
fn row_line(s: impl Into<String>, (size, weight, lh): (f32, f32, f32), ink: rune::Color) -> El {
    text(s.into())
        .font(roles::text_style(TextStyle::new(size, weight).lh(lh)))
        .color(ink)
        .truncate()
        .min_w(0.0)
}

/// The heading a day sits under: the last two days by name, then this week and last week, then
/// the month.
fn day_heading(date: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> String {
    use chrono::Datelike as _;
    let Some(date) = date else {
        return "Date unknown".into();
    };
    let monday = today.week(chrono::Weekday::Mon).first_day();
    if date == today {
        "Today".into()
    } else if Some(date) == today.pred_opt() {
        "Yesterday".into()
    } else if date > today {
        "Later".into()
    } else if date >= monday {
        "This week".into()
    } else if date >= monday - chrono::Days::new(7) {
        "Last week".into()
    } else if date.year() == today.year() {
        date.format("%B").to_string()
    } else {
        date.format("%B %Y").to_string()
    }
}

/// When a note was made, as far as its heading does not already say: the time today and
/// yesterday, the weekday up to last week, then the day of the month.
fn row_when(at: Option<chrono::DateTime<chrono::Local>>, today: chrono::NaiveDate) -> String {
    let Some(at) = at.map(|t| t.with_timezone(&chrono::Local)) else {
        return String::new();
    };
    let date = at.date_naive();
    let last_week = today.week(chrono::Weekday::Mon).first_day() - chrono::Days::new(7);
    if date == today || Some(date) == today.pred_opt() {
        at.format("%H:%M").to_string()
    } else if date < today && date >= last_week {
        at.format("%a").to_string()
    } else {
        at.format("%-d %b").to_string()
    }
}

/// The leading time cell, the same width on every row so the titles line up.
fn when_cell(when: &str, p: Palette) -> El {
    let (size, weight, lh) = ROW_FACT;
    row().w(TIME_COL_W).child(
        text(when.to_owned())
            .font(roles::text_style(
                TextStyle::new(size, weight).lh(lh).features("'tnum' 1"),
            ))
            .color(p.soft),
    )
}

/// The pictures, people and project columns of a wide row.
fn meta_columns(pictures: Option<El>, people: Option<El>, project: Option<El>) -> [El; 3] {
    [
        (PICTURE_COL_W, pictures),
        (PEOPLE_COL_W, people),
        (PROJECT_COL_W, project),
    ]
    .map(|(width, cell)| row().w(width).items_center().min_w(0.0).children(cell))
}

/// The same facts under the title, when the page has no room for the columns.
fn meta_line(pictures: Option<El>, people: Option<El>, project: Option<El>) -> Option<El> {
    use crate::ui::kit::tokens::Space;
    let cells: Vec<El> = [pictures, people, project].into_iter().flatten().collect();
    (!cells.is_empty()).then(|| {
        row()
            .items_center()
            .gap(Space::X8)
            .flex_wrap()
            .children(cells)
    })
}

/// How the page lays its rows out: below the narrow breakpoint, with room for the columns, and
/// the day the times are written for.
#[derive(Clone, Copy)]
struct RowLayout {
    narrow: bool,
    wide: bool,
    today: chrono::NaiveDate,
}

/// The card every row sits in, at the approved 36px for one line of text.
fn row_card(top: El) -> El {
    use crate::ui::kit::tokens::{Radius, Size, Space, corner, row_height};
    col()
        .w_full()
        .min_h(row_height(Size::ROW))
        .justify_center()
        .gap(Space::X6)
        .px(Space::X10)
        .py(row_height(Size::ROW - Size::ICON_BUTTON) / 2.0)
        .radius(corner(Radius::ROW))
        .cursor(rune::Cursor::Pointer)
        .child(top)
}

fn home_row(
    s: &State,
    k: &Kit,
    item: &ListItem,
    position: usize,
    RowLayout { narrow, wide, .. }: RowLayout,
    p: Palette,
) -> El {
    use crate::ui::kit::tokens::Space;
    let m = &s.meetings[item.index];
    let prepared = &s.list_rows[position];
    let notes_job = super::notes_status::list_job(s, m)
        .filter(|j| j.state != JobState::NoHelper || !super::ai_notes::setup_visible(s));
    let failed = notes_job
        .as_ref()
        .is_some_and(|j| super::notes_status::is_failure(&j.state));
    let problem = failed
        || notes_job.as_ref().is_some_and(|j| {
            matches!(
                j.state,
                JobState::NoHelper
                    | JobState::Done {
                        tasks_failed: true,
                        ..
                    }
            )
        });
    let status = notes_job.as_ref().and_then(|job| {
        // Task-only jobs leave the saved summary alone, so they keep their task wording.
        // Other failures (sign-in, usage limit, too long, retry scheduled) keep their reason.
        let tasks_only = matches!(job.request, Some(Request::SortAgain | Request::RedoTasks));
        match job.state {
            _ if tasks_only || job.waiting_for_transcript() => super::notes_status::list_label(job),
            JobState::Running => Some("Writing the summary now."),
            JobState::BackendError {
                next_try_ms: None, ..
            } => Some("Summary failed."),
            _ => super::notes_status::list_label(job),
        }
    });
    let hovered = s.hovered_meeting.as_deref() == Some(m.id.as_str());
    let keyboard = s.shows_cursor_at(position);
    let ring = if keyboard {
        p.chip
    } else if hovered {
        p.card
    } else {
        p.bg
    };
    let pictures = picture_count(prepared.pictures.as_ref(), p);
    let people = row_people(m, prepared.extra.as_deref(), ring, p);
    let project = row_project(s, &m.id, p);
    let device = prepared.device.clone();
    let title = prepared.title.clone();
    let mut text_col =
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(row_line(title.as_str(), ROW_TITLE, p.ink));
    if let Some(status) = status {
        text_col = text_col.child(roles::META.wrap(
            status.to_owned(),
            if failed {
                p.warn
            } else if problem {
                p.ink
            } else {
                p.faint
            },
        ));
    }
    if let Some((id, message)) = &s.hex.summary_refusal
        && m.device.is_none()
        && id == &m.id
    {
        text_col = text_col.child(roles::META.wrap(*message, p.warn).role("alert"));
    }
    if let Some(device) = device {
        text_col = text_col.child(roles::META.line(device, p.soft));
    }
    let columns = if wide {
        Some(meta_columns(pictures, people, project))
    } else {
        text_col = text_col.children(meta_line(pictures, people, project));
        None
    };
    text_col = text_col.children(prepared.snippet.as_ref().map(|line| line.draw(p)));
    let open = {
        let id = m.id.clone();
        move |s: &mut State, tx: &mut rune::Tx| s.open_notes_row(&id, tx)
    };
    let main = pressable(row().items_center().child(text_col))
        .key(prepared.key.clone())
        .label(title)
        .grow(1.0)
        .min_w(0.0)
        .on_press(open.clone());
    // The row action ("Try again", "Choose an agent", "Turn on Meeting summary",
    // "Use first 4 hours"). Same key, label and press in both layouts; only its
    // placement changes.
    let mut action: Option<El> = None;
    if problem && let Some(job) = &notes_job {
        let setup = job.state == JobState::NoHelper;
        let id = m.id.clone();
        let request = if matches!(
            job.state,
            core::notes::JobState::Done {
                tasks_failed: true,
                ..
            }
        ) {
            core::notes::Request::SortAgain
        } else if matches!(job.state, core::notes::JobState::TooLong { .. }) {
            core::notes::Request::FirstPart
        } else {
            job.retry_request()
        };
        let needs_page = matches!(job.state, core::notes::JobState::ContextTooLong { .. });
        action = Some(
            super::area::button(
                if setup {
                    if matches!(job.state, core::notes::JobState::NoHelper)
                        && s.ai_notes
                            .found
                            .contains(&(core::notes::Helper::Claude, true))
                    {
                        "Turn on Meeting summary"
                    } else {
                        "Choose an agent"
                    }
                } else if matches!(job.state, core::notes::JobState::TooLong { .. }) {
                    "Use first 4 hours"
                } else {
                    "Try again"
                },
                &prepared.action,
                p,
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if setup {
                    s.open_ai_notes_from_page(tx);
                } else if needs_page {
                    s.select(&id, tx);
                } else {
                    s.request_notes(id.clone(), request);
                }
            }),
        );
    }

    let menu_open = s.more_menu.as_deref() == Some(prepared.menu.as_str());
    let mut more = super::more::trigger(m, &prepared.menu, &prepared.trigger, false, menu_open, p);
    if !menu_open && !keyboard {
        more = more.group_opacity(0.0, 1.0);
    }
    let mut top = row()
        .w_full()
        .gap(Space::X12)
        .items_center()
        .child(when_cell(&prepared.when, p))
        .child(main);
    let mut below = None;
    if narrow {
        below = action;
    } else {
        top = top.children(action);
    }
    if let Some(columns) = columns {
        top = top.children(columns);
    }
    top = top.child(more);
    let hover_id = m.id.clone();
    let mut r = row_card(top)
        .hover_group()
        .on_hover_change(move |s: &mut State, inside, _| {
            if inside {
                s.hovered_meeting = Some(hover_id.clone());
            } else if s.hovered_meeting.as_deref() == Some(hover_id.as_str()) {
                s.hovered_meeting = None;
            }
        })
        .focusable(false)
        .on_press(open);
    if let Some(button) = below {
        r = r.child(row().w_full().pl(TIME_COL_W + Space::X12).child(button));
    }
    if keyboard {
        r = r.fill(p.chip);
    } else if hovered {
        r = r.fill(p.card).shadow(1.0, 2.0, p.shadow);
    }
    let mut out = col().key(prepared.outer.clone()).w_full().child(r);
    if let Some(form) = project::form(s, k, &m.id, p) {
        out = out.child(form.mx(10.0).mb(6.0));
    }
    out
}

fn annotation_row(
    s: &State,
    item: &ListItem,
    position: usize,
    RowLayout { wide, .. }: RowLayout,
    p: Palette,
) -> El {
    use crate::ui::kit::tokens::{Size, Space};
    let ListKind::Annotation { catalog_id, .. } = &item.kind else {
        return col();
    };
    let Some(note) = s.note_catalog.rows.get(item.index) else {
        return col();
    };
    let keyboard = s.shows_cursor_at(position);
    let prepared = &s.list_rows[position];
    let count = picture_count(prepared.pictures.as_ref(), p);
    let mut text_col = col().grow(1.0).min_w(0.0).gap(Space::X2).child(row_line(
        prepared.title.clone(),
        ROW_TITLE,
        p.ink,
    ));
    let columns = if wide {
        Some(meta_columns(count, None, None))
    } else {
        text_col = text_col.children(meta_line(count, None, None));
        None
    };
    let open = {
        let id = catalog_id.clone();
        move |s: &mut State, tx: &mut rune::Tx| s.open_annotation_catalog_row(&id, tx)
    };
    let main = pressable(row().items_center().child(text_col))
        .key(prepared.key.clone())
        .label(&note.title)
        .grow(1.0)
        .min_w(0.0)
        .on_press(open.clone());
    let top = row()
        .w_full()
        .gap(Space::X12)
        .items_center()
        .child(when_cell(&prepared.when, p))
        .child(main)
        .children(columns.into_iter().flatten())
        .children(wide.then(|| el().w(Size::ICON_BUTTON)));
    let mut r = row_card(top).hover(p.card).focusable(false).on_press(open);
    if keyboard {
        r = r.fill(p.chip);
    }
    col().key(prepared.outer.clone()).w_full().child(r)
}

#[cfg(test)]
thread_local! {
    static ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) struct PreparedRow {
    pub(super) group: usize,
    pub(super) within: usize,
    heading: Option<(String, String)>,
    menu: String,
    trigger: String,
    action: String,
    when: String,
    title: String,
    device: Option<String>,
    key: String,
    outer: String,
    snippet: Option<RowSnippet>,
    pictures: Option<(String, String)>,
    extra: Option<String>,
}

pub(super) fn prepare_rows(s: &State, today: chrono::NaiveDate) -> Vec<PreparedRow> {
    let mut rows = Vec::new();
    let mut previous = None;
    for (group, day) in s.groups.iter().enumerate() {
        let label = day_heading(day.date, today);
        let mut heading = (previous.as_ref() != Some(&label))
            .then(|| (format!("notes-group-{label}"), label.clone()));
        previous = Some(label);
        for (within, item) in day.items.iter().enumerate() {
            let (at, title, device, count, extra) = match &item.kind {
                ListKind::Meeting { pictures, .. } => {
                    let m = &s.meetings[item.index];
                    let n = m.summary.people.len();
                    let shown = if n > 12 { 2 } else { 3 };
                    (
                        m.started,
                        flat(&m.title),
                        m.device.as_ref().map(|d| format!("from {d}")),
                        *pictures,
                        (n > shown).then(|| format!("+{}", n - shown)),
                    )
                }
                ListKind::Annotation { pictures, .. } => {
                    let note = &s.note_catalog.rows[item.index];
                    (note.at, flat(&note.title), None, *pictures, None)
                }
            };
            let (menu, trigger, action) = match &item.kind {
                ListKind::Meeting { id, .. } => (
                    format!("more-row-{id}"),
                    format!("more-row-{id}-button"),
                    format!("notes-list-action-{id}"),
                ),
                ListKind::Annotation { .. } => Default::default(),
            };
            rows.push(PreparedRow {
                menu,
                trigger,
                action,
                group,
                within,
                heading: heading.take(),
                when: row_when(at, today),
                title,
                device,
                key: item.row_key(&s.meetings),
                outer: item.outer_row_key(&s.meetings),
                snippet: item.hit.as_ref().and_then(RowSnippet::new),
                pictures: picture_text(count),
                extra,
            });
        }
    }
    rows
}

/// The narrowing the list was built for, without the search text. A new one starts a new list, so
/// its rows appear at once instead of gliding out of the old one.
fn filter_version(s: &State) -> u64 {
    let mut hash = super::theme::Fnv::new();
    hash.value(s.meetings_view as u64);
    hash.value(s.meetings_facet as u64);
    hash.value(s.notes_filter.date as u64);
    hash.value(u64::from(s.notes_filter.with_pictures));
    hash.text(s.notes_filter.person_key.as_deref().unwrap_or_default());
    match &s.filter {
        Filter::Project(name) => hash.text(name),
        Filter::Area(id) => hash.text(id),
        filter => hash.value(u64::from(*filter != Filter::All)),
    }
    hash.finish()
}

/// Refresh rebuilds the row index and advances list_rev. Scrolling and hover leave it alone.
fn meetings_version(
    s: &State,
    RowLayout {
        narrow,
        wide,
        today,
    }: RowLayout,
    p: Palette,
) -> (u64, u64, u64) {
    use chrono::Datelike as _;
    let mut hash = super::theme::Fnv::new();
    hash.value(u64::from(narrow));
    hash.value(u64::from(wide));
    hash.value(i64::from(today.num_days_from_ce()) as u64);
    hash.value(s.list_rev);
    (
        hash.finish(),
        super::theme::palette_epoch(&p),
        rune::text::font_epoch(),
    )
}

/// Virtual rows build only the trigger. The open menu belongs in the page layer.
fn row_surface(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) {
    let Some(id) = s
        .more_menu
        .as_deref()
        .and_then(|menu| menu.strip_prefix("more-row-"))
    else {
        return;
    };
    if let Some(m) = s.list_meetings.get(id).and_then(|&i| s.meetings.get(i)) {
        let _ = super::more::menu(s, k, m, "row", p, layer);
    }
}

/// The Notes page: saved and pending notes, newest first under day headings, with the Ask bar
/// floating over it. Ask here covers all of them. Rows are flattened, each heading riding on the
/// first row under it, so only the rows in the mounted window are built.
pub fn home(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    if s.filter == Filter::Short {
        return short_recordings(s, p, narrow);
    }
    let today = s
        .list_day
        .unwrap_or_else(|| chrono::Local::now().date_naive());
    let content = home_page_shell_with_outset(
        narrow,
        |wide| {
            let layout = RowLayout {
                narrow,
                wide,
                today,
            };
            home_body(s, k, layout, p, layer)
        },
        p,
        crate::ui::kit::tokens::Space::X10,
    )
    .pt(if narrow { 8.0 } else { 20.0 })
    .pb(ask::FADE_CLEAR);
    // "meeting-pane" is the key the Ask thread measures to size itself.
    let mut pane = col()
        .key("meeting-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg);
    pane = pane.children(page_notices(
        s.notice.as_ref().map(|note| notice_bar(note, p)),
    ));
    let ask = ask::overlay(s, k, p, layer);
    pane.child(scroll(content, "list-scroll"))
        .child(ask.pin(Some(0.0), None, Some(0.0), Some(0.0)))
}

fn home_body(s: &State, k: &Kit, layout: RowLayout, p: Palette, layer: &mut Vec<El>) -> El {
    let inset = |panel: El| {
        col()
            .w_full()
            .px(crate::ui::kit::tokens::Space::X10)
            .child(panel)
    };
    let doc = col()
        .key("home")
        .child(title_bar(s, k, layout.narrow, p, layer))
        .child(view_control(s, p))
        .children(filter_line(s, p))
        .children(super::ai_notes::setup_card(s, p).map(inset))
        .children(super::project_merge::panel(s, k, p, layer).map(inset))
        .children(super::area::project_tools(s, k, p, layer).map(inset));
    let total = s.row_count();
    if total == 0 {
        return doc.child(list_empty_state(s, p));
    }
    let version = meetings_version(s, layout, p);
    let kit = k.clone();
    let rows = col()
        .key("meetings-rows")
        .w_full()
        .growth(rune::GrowthSpec::default())
        .virtual_rows(
            total,
            crate::ui::kit::tokens::row_height(crate::ui::kit::tokens::Size::ROW),
            move |s: &State, i| {
                s.list_rows.get(i).map_or_else(
                    || format!("meeting-row-missing-{i}").into(),
                    |row| row.outer.clone().into(),
                )
            },
            move |s: &State, position| {
                let Some(item) = s.row_at(position) else {
                    return col();
                };
                #[cfg(test)]
                ROW_BUILDS.with(|count| count.set(count.get() + 1));
                let heading = s.list_rows[position].heading.as_ref();
                let body = match item.kind {
                    ListKind::Meeting { .. } => home_row(s, &kit, item, position, layout, p),
                    ListKind::Annotation { .. } => annotation_row(s, item, position, layout, p),
                };
                col()
                    .w_full()
                    .child(heading.map_or_else(el, |label| group_heading(&label.0, &label.1, p)))
                    .child(body)
            },
        )
        .virtual_rows_version(version);
    row_surface(s, k, p, layer);
    doc.child(
        col()
            .key(format!("meetings-list-{}", filter_version(s)))
            .child(rows),
    )
}

fn group_heading(key: &str, label: &str, p: Palette) -> El {
    use crate::ui::kit::tokens::Space;
    col()
        .key(key.to_owned())
        .w_full()
        .px(Space::X10)
        .pt(Space::X16)
        .pb(Space::X4)
        .child(row_line(label, (12.0, 600.0, 20.0), p.soft).role("heading"))
}

/// The page name with search, Filter and More on the same line.
fn title_bar(s: &State, k: &Kit, narrow: bool, p: Palette, layer: &mut Vec<El>) -> El {
    use crate::ui::kit::tokens::Space;
    let search = search_box(s, k, p);
    let search = if narrow {
        el().grow(1.0).min_w(0.0).child(search)
    } else {
        el().w(200.0).child(search)
    };
    col().key("screen-header").w_full().px(Space::X10).child(
        row()
            .key("meetings-title-row")
            .w_full()
            .items_center()
            .gap(Space::X8)
            .child(
                text("Notes")
                    .font(display(PAGE_TITLE).lh(32.0))
                    .color(p.ink)
                    .role("heading"),
            )
            .children((!narrow).then(|| el().grow(1.0)))
            .child(search)
            .child(filter_button(s, k, p, layer))
            .child(title_more(s, k, p, layer)),
    )
}

/// What the sidebar narrows the list to, and the way back to all of it. The project's own tools
/// follow this line, so it names the project they act on.
fn filter_line(s: &State, p: Palette) -> Option<El> {
    use crate::ui::kit::tokens::Space;
    if s.filter == Filter::All {
        return None;
    }
    let project = match &s.filter {
        Filter::Project(name) => Some(
            roles::TITLE
                .bold()
                .line(name.clone(), p.ink)
                .key("notes-filter-project"),
        ),
        _ => None,
    };
    Some(
        row()
            .w_full()
            .px(Space::X10)
            .items_center()
            .gap(Space::X12)
            .mt(Space::X4)
            .mb(Space::X10)
            .children(project)
            .child(
                link("Show all notes", p)
                    .key("filter-clear")
                    .on_press(|s: &mut State| s.show_all_notes()),
            ),
    )
}

pub(super) fn new_note(key: &'static str, p: Palette, narrow: bool) -> El {
    new_note_button(key, p, narrow).on_press(|s: &mut State, tx: &mut rune::Tx| {
        s.more_menu = None;
        super::nav::start_meeting_key(s, tx);
    })
}

fn new_note_button(key: &'static str, p: Palette, narrow: bool) -> El {
    use super::widgets::{ButtonRole, button};
    if narrow {
        icon_button(&super::icons::PLUS, "New note", key, ButtonRole::Primary, p)
    } else {
        button("New note", key, ButtonRole::Primary, p)
    }
}

/// The key of the open title menu, so only one menu is ever open.
pub(super) const TITLE_MENU: &str = "meetings-title-menu";

/// The title row's More button. Its menu holds `Mark the screen` (when annotation recording is
/// available), `Record the screen`, `Deleted notes`, and `Short recordings`.
/// One row of the title menu: a named, focusable menu item that closes the menu.
fn title_menu_row(label: &str, key: &str, p: Palette, press: impl Fn(&mut State) + 'static) -> El {
    menu_row(label, p, None, None, None)
        .key(key)
        .on_press(press)
}

fn start_mark_screen(s: &mut State) {
    s.more_menu = None;
    s.start_annotation();
}

fn stop_mark_screen(s: &mut State) {
    s.more_menu = None;
    s.stop_annotation();
}

const MARK_SCREEN: &str = "Mark the screen";
const STOP_MARKING: &str = "Stop marking the screen";
const SAVING_PICTURES: &str = "Saving the pictures…";
/// Room for `0:00:00` in tabular figures, so the button keeps one width as time passes.
const MARK_TIME_EMS: f32 = 4.6;

/// The title bar control that starts, times and stops Hex's screen annotation recording.
pub(in crate::ui) fn mark_screen_button(s: &State, key: &str, p: Palette) -> Option<El> {
    use crate::ui::kit::tokens::{Size, Space};
    let ghost = super::widgets::ButtonRole::Ghost;
    let start = || icon_button(&super::icons::ANNOTATIONS, MARK_SCREEN, key, ghost, p);
    Some(match s.mark_screen()? {
        MarkScreen::Start => start().on_press(start_mark_screen),
        MarkScreen::Starting => start().button_disabled(true),
        MarkScreen::Recording(time) => {
            let time_w = roles::CONTROL.style().size * MARK_TIME_EMS;
            let time = roles::CONTROL.line(time, p.ink).w(time_w).a11y_hidden();
            icon_button(&super::icons::STOP, STOP_MARKING, key, ghost, p)
                .w(Size::ICON_BUTTON + Space::X6 + time_w)
                .gap(Space::X6)
                .child(time)
                .on_press(stop_mark_screen)
        }
        MarkScreen::Finishing => row()
            .key(key)
            .h(Size::ICON_BUTTON)
            .px(Space::X6)
            .items_center()
            .role("status")
            .label(SAVING_PICTURES)
            .disabled(true)
            .child(roles::CONTROL.line(SAVING_PICTURES, p.soft).a11y_hidden()),
    })
}

fn mark_screen_row(s: &State, p: Palette) -> Option<El> {
    let item = |label: &str, icon: &'static rune::Icon| {
        menu_row(label, p, None, Some(icon), None).key("meetings-mark-screen")
    };
    let waiting = |label: &str| {
        item(label, &super::icons::ANNOTATIONS)
            .disabled(true)
            .focusable(false)
            .layer_opacity(0.5)
    };
    Some(match s.mark_screen()? {
        MarkScreen::Start => {
            item(MARK_SCREEN, &super::icons::ANNOTATIONS).on_press(start_mark_screen)
        }
        MarkScreen::Starting => waiting(MARK_SCREEN),
        MarkScreen::Recording(_) => {
            item(STOP_MARKING, &super::icons::STOP).on_press(stop_mark_screen)
        }
        MarkScreen::Finishing => waiting(SAVING_PICTURES),
    })
}

fn title_more(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let open = s.more_menu.as_deref() == Some(TITLE_MENU);
    let trigger = menu_trigger(
        icon_button(
            &super::icons::MORE,
            "More actions",
            "meetings-title-more",
            super::widgets::ButtonRole::Ghost,
            p,
        ),
        open,
        p,
        |s| {
            let same = s.more_menu.as_deref() == Some(TITLE_MENU);
            if !same {
                s.probe_annotation_recording();
            }
            s.more_menu = (!same).then(|| TITLE_MENU.to_string());
        },
    );
    if open {
        let mut menu = col()
            .children(mark_screen_row(s, p))
            .children(super::screen_recording::entry(s, None, p));
        // The delete gate stays, as with the old button; hidden without the capability.
        if s.delete_available() {
            menu = menu.child(title_menu_row(
                "Deleted notes",
                "meetings-open-deleted",
                p,
                |s| {
                    s.more_menu = None;
                    s.open_deleted();
                },
            ));
        }
        // The removed tab survives as a row so the Keep action stays reachable.
        menu = menu.child(title_menu_row(
            "Short recordings",
            "meetings-open-short",
            p,
            |s| {
                s.more_menu = None;
                s.set_filter(Filter::Short);
            },
        ));
        menu_surface(
            k,
            p,
            layer,
            menu,
            (
                TITLE_MENU,
                "meetings-title-more",
                Side::Bottom,
                Align::End,
                240.0,
            ),
            |s| s.more_menu = None,
        );
    }
    trigger
}

/// The key of the open Filter popover, so only one menu is ever open.
const FILTER_MENU: &str = "meetings-filter";

/// The All, Mine and With others control under the title.
fn view_control(s: &State, p: Palette) -> El {
    use crate::ui::kit::{
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::Space,
    };
    let compact = SegmentedVariant::Compact;
    let segments = [
        (MeetingsView::All, "All", "meetings-view-all"),
        (MeetingsView::Mine, "Mine", "meetings-view-mine"),
        (
            MeetingsView::WithOthers,
            "With others",
            "meetings-view-with-others",
        ),
    ]
    .map(|(view, label, key)| {
        let selected = s.meetings_view == view;
        segment(
            "meetings-view",
            segment_label(label, selected, compact, p),
            None,
            selected,
            compact,
            p,
        )
        .key(key)
        .label(label)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.set_meetings_view(view);
            if !tx.by_keys() {
                tx.blur();
            }
        })
    });
    row()
        .key("meetings-toolbar")
        .px(Space::X10)
        .mt(Space::X10)
        .mb(Space::X6)
        .child(segmented_track(segments, compact, p))
}

/// A Filter menu row that shows only the notes with tasks, or only those with decisions.
fn facet_row(s: &State, label: &str, key: &str, facet: MeetingsFacet, p: Palette) -> El {
    let on = s.meetings_facet == facet;
    menu_row(label, p, None, on.then_some(&*super::icons::CHECK), None)
        .key(key)
        .on_press(move |s: &mut State| {
            s.more_menu = None;
            s.meetings_facet = if on { MeetingsFacet::Any } else { facet };
            s.cursor = 0;
            s.refresh_list();
        })
}

fn filter_button(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    use crate::ui::kit::tokens::{Radius, Size, Space};
    let open = s.more_menu.as_deref() == Some(FILTER_MENU);
    let mut button = pressable(
        row()
            .h(Size::ICON_BUTTON)
            .px(Space::X12)
            .gap(Space::X8)
            .items_center()
            .radius(Radius::ICON_BUTTON)
            .child(rune::icon(&FILTER_ICON, super::icons::INLINE).color(p.ink))
            .child(
                text("Filter")
                    .font(roles::control_style(TextStyle::new(13.0, 400.0).lh(20.0)))
                    .color(p.ink),
            ),
    )
    .key("meetings-filter")
    .label("Filter")
    .hover(p.chip);
    if s.filter != Filter::All
        || s.meetings_facet != MeetingsFacet::Any
        || s.notes_filter.is_active()
    {
        button = button.fill(p.sel);
    }
    let trigger = menu_trigger(button, open, p, |s| {
        let same = s.more_menu.as_deref() == Some(FILTER_MENU);
        if !same {
            s.rebuild_notes_filter_people();
            s.notes_filter_projects = s.nav.project_counts.keys().cloned().collect();
            s.notes_filter_projects.sort();
        }
        s.more_menu = (!same).then(|| FILTER_MENU.to_string());
    });
    if open {
        let on = s.config.features.projects;
        let names = if on {
            s.notes_filter_projects.as_slice()
        } else {
            &[]
        };
        let mut menu = col().child(
            menu_row("Clear filters", p, None, None, None)
                .key("meetings-filter-all")
                .on_press(|s: &mut State| {
                    s.more_menu = None;
                    s.clear_notes_filters();
                }),
        );
        menu = menu.child(
            menu_row(
                "With pictures",
                p,
                None,
                s.notes_filter
                    .with_pictures
                    .then_some(&*super::icons::CHECK),
                None,
            )
            .key("meetings-filter-with-pictures")
            .on_press(|s: &mut State| {
                s.more_menu = None;
                s.notes_filter.with_pictures = !s.notes_filter.with_pictures;
                s.cursor = 0;
                s.refresh_list();
            }),
        );
        menu = menu
            .child(facet_row(
                s,
                "With tasks",
                "meetings-view-with-tasks",
                MeetingsFacet::WithTasks,
                p,
            ))
            .child(facet_row(
                s,
                "With decisions",
                "meetings-view-with-decisions",
                MeetingsFacet::WithDecisions,
                p,
            ))
            .child(super::widgets::menu_separator(p));
        for (date, label, key) in [
            (
                NotesDateFilter::AnyTime,
                "Any time",
                "meetings-filter-date-any",
            ),
            (
                NotesDateFilter::Today,
                "Today",
                "meetings-filter-date-today",
            ),
            (
                NotesDateFilter::Last7Days,
                "Last 7 days",
                "meetings-filter-date-7d",
            ),
            (
                NotesDateFilter::Last30Days,
                "Last 30 days",
                "meetings-filter-date-30d",
            ),
        ] {
            let icon = (s.notes_filter.date == date).then_some(&*super::icons::CHECK);
            menu = menu.child(menu_row(label, p, None, icon, None).key(key).on_press(
                move |s: &mut State| {
                    s.more_menu = None;
                    s.notes_filter.date = date;
                    s.cursor = 0;
                    s.refresh_list();
                },
            ));
        }
        if !names.is_empty() {
            menu = menu.child(super::widgets::menu_separator(p));
            for name in names {
                let name = name.as_str().to_owned();
                let icon =
                    (s.filter == Filter::Project(name.clone())).then_some(&*super::icons::CHECK);
                menu = menu.child(
                    menu_row(name.clone(), p, None, icon, None)
                        .key(format!("meetings-filter-project-{name}"))
                        .on_press(move |s: &mut State| {
                            s.more_menu = None;
                            s.set_filter(Filter::Project(name.clone()));
                        }),
                );
            }
        }
        if !s.notes_filter_people.is_empty() {
            menu = menu.child(super::widgets::menu_separator(p));
            for (person_key, display) in &s.notes_filter_people {
                let target = person_key.clone();
                let icon = (s.notes_filter.person_key.as_deref() == Some(target.as_str()))
                    .then_some(&*super::icons::CHECK);
                menu = menu.child(
                    menu_row(display.clone(), p, None, icon, None)
                        .key(format!("meetings-filter-person-{target}"))
                        .on_press(move |s: &mut State| {
                            s.more_menu = None;
                            if s.notes_filter.person_key.as_deref() == Some(target.as_str()) {
                                s.notes_filter.person_key = None;
                            } else {
                                s.notes_filter.person_key = Some(target.clone());
                            }
                            s.cursor = 0;
                            s.refresh_list();
                        }),
                );
            }
        }
        menu_surface(
            k,
            p,
            layer,
            menu,
            (
                FILTER_MENU,
                "meetings-filter",
                Side::Bottom,
                Align::End,
                240.0,
            ),
            |s| s.more_menu = None,
        );
    }
    trigger
}

pub fn text_title(s: &str, size: f32, p: Palette) -> El {
    rune::text(s.to_string())
        .font(display(size))
        .color(p.ink)
        .wrap()
}

fn short_recordings(s: &State, p: Palette, narrow: bool) -> El {
    let mut doc = col()
        .w_full()
        .max_w(860.0)
        .px(if narrow { 16.0 } else { 40.0 })
        .py(20.0)
        .gap(16.0)
        .child(text_title(
            "Short recordings",
            if narrow { 28.0 } else { 34.0 },
            p,
        ))
        .child(roles::SMALL.wrap(core::recording_guard::EXPLANATION, p.soft))
        .child(
            link("Show all notes", p)
                .key("filter-clear")
                .self_start()
                .on_press(|s: &mut State| s.show_all_notes()),
        );
    if s.short_recordings.is_empty() {
        doc = doc.child(roles::SMALL.wrap("No short recordings.", p.soft));
    }
    for recording in &s.short_recordings {
        let id = recording.id.clone();
        doc = doc.child(row().w_full().items_center().gap(12.0).py(12.0)
            .child(col().grow(1.0).min_w(0.0).gap(4.0)
                .child(roles::TITLE.wrap(&recording.date, p.ink))
                .child(roles::META.wrap(&recording.length, p.soft)))
            .child(super::area::button("Keep", &format!("keep-recording-{id}"), p)
                .on_press(move |s: &mut State| {
                    match core::recording_guard::keep(&id) {
                        Ok(()) => { s.short_recordings.retain(|r| r.id != id); s.notice = Some("Recording kept. Normal processing is queued.".into()); }
                        Err(_) => { s.notice = Some("Could not queue this recording. Try again after the next refresh.".into()); }
                    }
                    if let Some(handle) = &s.scan_tx { handle.invalidate(); }
                })));
    }
    let mut pane = col()
        .key("meeting-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg);
    pane = pane.children(page_notices(
        s.notice.as_ref().map(|note| notice_bar(note, p)),
    ));
    pane.child(scroll(
        col().w_full().items_center().child(doc),
        "list-scroll",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Meeting {
        Meeting::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tools/ui-fixtures/screens/meetings/1793955600000-1"),
        )
        .unwrap()
    }

    #[test]
    fn meetings_version_changes_with_the_width_class_and_the_day() {
        let state = home_state(solo_meeting());
        let p = super::super::theme::palette(false);
        let today = chrono::NaiveDate::from_ymd_opt(2025, 11, 26).unwrap();
        let layout = |narrow, wide, today| RowLayout {
            narrow,
            wide,
            today,
        };
        let version = meetings_version(&state, layout(false, true, today), p);
        assert_eq!(
            version,
            meetings_version(&state, layout(false, true, today), p)
        );
        for other in [
            layout(true, true, today),
            layout(false, false, today),
            layout(false, true, today.succ_opt().unwrap()),
        ] {
            assert_ne!(
                version,
                meetings_version(&state, other, p),
                "a new width or day reused the old rows"
            );
        }
    }

    #[test]
    fn meeting_row_uses_the_singular_for_one_task() {
        let mut meeting = fixture();
        assert!(!meeting.summary.todo.is_empty());
        meeting.summary.todo.truncate(1);
        assert!(people_line(&meeting).ends_with("1 task"));
    }

    #[test]
    fn home_names_the_failed_step_beside_retry() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.go_meetings(); // Startup moved from Meetings to Home; exercise the Meetings list here.
        let meeting = fixture();
        let action_key = format!("notes-list-action-{}", meeting.id);
        let root = tempfile::tempdir().unwrap();
        let jobs = root.path().join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let record = jobs.join(format!("{}.json", meeting.id));
        std::fs::write(&record, r#"{"state":"backend_error"}"#).unwrap();
        state.meetings.push(meeting);
        state.ai_notes.jobs = super::super::notes_status::read(root.path(), &state.meetings);
        state.refresh_list();
        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (390.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Summary failed."))
        );
        assert!(elements.iter().any(|e| {
            e.key.as_deref() == Some(action_key.as_str()) && e.label.as_deref() == Some("Try again")
        }));
    }

    fn synthetic_meeting(id: &str, title: &str) -> Meeting {
        Meeting {
            source_device_id: None,
            folder: std::path::PathBuf::from(format!("synthetic/{id}")),
            device: None,
            id: id.into(),
            title: title.into(),
            diary_title: String::new(),
            summary: core::Summary {
                title: title.into(),
                ..Default::default()
            },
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
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: title.to_lowercase().into(),
        }
    }

    fn solo_meeting() -> Vec<Meeting> {
        vec![synthetic_meeting(
            "1793955600000-1",
            "Invented blueberry standup",
        )]
    }

    fn trio_meetings() -> Vec<Meeting> {
        vec![
            synthetic_meeting("1793955600000-1", "Invented blueberry standup"),
            synthetic_meeting("1793955600000-2", "Invented clover review"),
            synthetic_meeting("1793955600000-3", "Invented juniper retro"),
        ]
    }

    fn home_state(meetings: Vec<Meeting>) -> State {
        let mut state = State::new();
        // Without Hex (as on Windows CI) startup opens Hex setup over the list.
        state.hex_open = false;
        state.go_meetings(); // Startup moved from Meetings to Home; exercise the Meetings list here.
        state.meetings = meetings;
        state.refresh_list();
        state
    }

    fn render_home(state: State, width: f32) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (width, 900.0),
            rune::Env::default(),
        );
        // The app's key handler, as `spec()` installs it, so list keys reach the list.
        rt.on_key = Some(super::super::on_key);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn notes_search_keeps_its_quiet_fill_and_accent_focus_border() {
        use crate::ui::theme;

        crate::test_paths::isolate();
        for (dark, rgb) in [(false, [0xec, 0xe4, 0xd3]), (true, [0x35, 0x39, 0x30])] {
            let p = theme::palette(dark);
            assert_eq!(theme::color_to_rgb(p.chip), rgb);
            let view: fn(&State, &mut rune::Cx<State>) -> rune::El = if dark {
                |s, _| search_box(s, &theme::kit(&theme::palette(true)), theme::palette(true))
            } else {
                |s, _| {
                    search_box(
                        s,
                        &theme::kit(&theme::palette(false)),
                        theme::palette(false),
                    )
                }
            };
            for focused in [false, true] {
                let mut state = home_state(Vec::new());
                state.search.focused = focused;
                let mut rt = rune::Runtime::new(state, view, (320.0, 60.0), rune::Env::default());
                rt.frame(0.0);
                let elements = rt.elements();
                let field = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("search"))
                    .unwrap();
                assert_eq!(field.fill, p.chip);
                if focused {
                    assert_eq!(field.border_color, Some(p.accent));
                    assert!(theme::contrast_ratio(p.accent, field.fill) >= 3.0);
                }
            }
        }
    }

    #[test]
    fn day_headings_sit_above_their_rows() {
        crate::test_paths::isolate();
        let today = chrono::Local::now().date_naive();
        for width in [390.0, 1320.0] {
            let mut meetings = trio_meetings();
            for (meeting, offset) in meetings.iter_mut().zip([0, 1, 900]) {
                meeting.started = (today - chrono::Days::new(offset))
                    .and_hms_opt(12, 0, 0)
                    .unwrap()
                    .and_local_timezone(chrono::Local)
                    .single();
            }
            let keys: Vec<_> = meetings
                .iter()
                .map(|m| {
                    let day = m.started.unwrap().date_naive();
                    (
                        format!("notes-group-{}", day_heading(Some(day), today)),
                        format!("meeting-{}", m.id),
                    )
                })
                .collect();
            let mut rt = render_home(home_state(meetings), width);
            settle(&mut rt);
            let mut left = None;
            let mut last_bottom = 0.0;
            for (day, meeting) in keys {
                let [_, day_y, _, day_h] = rt.presented(&day).unwrap().0;
                let [x, y, _, h] = rt.presented(&meeting).unwrap().0;
                assert!(day_y >= last_bottom, "{day} follows the day before it");
                assert!(y >= day_y + day_h, "{day} is above its row");
                assert_eq!(*left.get_or_insert(x), x, "the titles line up");
                last_bottom = y + h;
            }
        }
    }

    #[test]
    fn days_under_one_heading_show_it_once() {
        crate::test_paths::isolate();
        let mut meetings = trio_meetings();
        for (meeting, day) in meetings.iter_mut().zip([20, 10, 5]) {
            meeting.started = chrono::NaiveDate::from_ymd_opt(2020, 1, day)
                .unwrap()
                .and_hms_opt(12, 0, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single();
        }
        let mut rt = render_home(home_state(meetings), 1320.0);
        settle(&mut rt);
        assert_eq!(rt.state.groups.len(), 3);
        let elements = rt.elements();
        let headings: Vec<_> = elements
            .iter()
            .filter_map(|e| e.key.as_deref())
            .filter(|key| key.starts_with("notes-group-"))
            .collect();
        assert_eq!(headings, ["notes-group-January 2020"]);
        for when in ["20 Jan", "10 Jan", "5 Jan"] {
            assert!(elements.iter().any(|e| e.text.as_deref() == Some(when)));
        }
    }

    #[test]
    fn day_headings_and_times_split_what_they_say() {
        let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let today = date(2025, 11, 26);
        for (day, heading, when) in [
            (today, "Today", "09:05"),
            (date(2025, 11, 25), "Yesterday", "09:05"),
            (date(2025, 11, 24), "This week", "Mon"),
            (date(2025, 11, 23), "Last week", "Sun"),
            (date(2025, 11, 17), "Last week", "Mon"),
            (date(2025, 11, 16), "November", "16 Nov"),
            (date(2025, 10, 31), "October", "31 Oct"),
            (date(2024, 12, 30), "December 2024", "30 Dec"),
            (date(2025, 11, 27), "Later", "27 Nov"),
        ] {
            let at = day
                .and_hms_opt(9, 5, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single();
            assert_eq!(day_heading(Some(day), today), heading, "{day}");
            assert_eq!(row_when(at, today), when, "{day}");
        }
        assert_eq!(day_heading(None, today), "Date unknown");
        assert_eq!(row_when(None, today), "");
    }

    #[test]
    fn day_column_uses_weekday_and_short_date_for_older_days() {
        let today = chrono::NaiveDate::from_ymd_opt(2025, 11, 26).unwrap();
        for (date, primary, secondary) in [
            (Some(today), "Today", "Wed 26"),
            (today.pred_opt(), "Yesterday", "Tue 25"),
            (
                today.checked_sub_days(chrono::Days::new(2)),
                "Monday",
                "24 Nov",
            ),
            (None, "Date unknown", ""),
        ] {
            assert_eq!(
                core::day_column(date, today),
                (primary.into(), secondary.into())
            );
        }
    }

    #[test]
    fn today_strip_is_gone_from_the_meetings_list() {
        crate::test_paths::isolate();
        let mut meeting = fixture();
        meeting.started = Some(chrono::Local::now());
        let row_key = format!("meeting-{}", meeting.id);
        let mut state = home_state(vec![meeting]);
        state.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Making,
            None,
        ));
        let rt = render_home(state, 1334.0);
        assert!(rt.find("today").is_none());
        assert!(rt.find(&row_key).is_some());
    }

    fn summary_job_home(raw: &str) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let meeting = fixture();
        let id = meeting.id.clone();
        let mut state = home_state(vec![meeting]);
        state
            .ai_notes
            .jobs
            .insert(id, serde_json::from_str(raw).unwrap());
        render_home(state, 390.0)
    }

    #[test]
    fn writing_the_summary_now_shows_only_on_running_rows() {
        for (raw, expected) in [
            (r#"{"state":"running"}"#, "Writing the summary now."),
            (r#"{"state":"queued"}"#, "Summary queued"),
            (
                r#"{"state":"queued","message":"waiting for recording recovery"}"#,
                "Waiting for the transcript",
            ),
        ] {
            let rt = summary_job_home(raw);
            let elements = rt.elements();
            assert!(elements.iter().any(|e| e.text.as_deref() == Some(expected)));
            assert_eq!(
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Writing the summary now.")),
                raw.contains("running")
            );
            assert!(
                !elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some(people_line(&fixture()).as_str()))
            );
        }
    }

    #[test]
    fn failed_rows_pair_summary_failed_with_try_again() {
        let rt = summary_job_home(r#"{"state":"backend_error"}"#);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Summary failed."))
        );
        assert!(rt.find("notes-list-action-1793955600000-1").is_some());
    }

    #[test]
    fn failed_rows_keep_task_wording_for_task_only_jobs() {
        let rt = summary_job_home(r#"{"state":"backend_error","request":"sort_again"}"#);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Task sorting failed"))
        );
        assert!(
            !elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Summary failed."))
        );
    }

    #[test]
    fn failed_rows_keep_the_reason_for_other_failures() {
        let rt = summary_job_home(r#"{"state":"too_long","minutes":300}"#);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Meeting too long for a summary"))
        );
    }

    /// A home state whose single row shows "Turn on Meeting summary": a NoHelper
    /// job with Claude found, so the row action offers the one-tap setup.
    fn turn_on_summary_state() -> State {
        crate::test_paths::isolate();
        let meeting = fixture();
        let id = meeting.id.clone();
        let mut state = home_state(vec![meeting]);
        state.ai_notes.found = vec![(core::notes::Helper::Claude, true)];
        state.ai_notes.jobs.insert(
            id,
            serde_json::from_str(r#"{"state":"no_helper"}"#).unwrap(),
        );
        state
    }

    fn title_and_action(
        elements: &[rune::ElementInfo],
        title: &str,
        action_key: &str,
    ) -> ([f32; 4], [f32; 4]) {
        let title_rect = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(title))
            .unwrap_or_else(|| panic!("the row title {title}"))
            .rect;
        let action_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(action_key))
            .unwrap_or_else(|| panic!("the row action {action_key}"))
            .rect;
        (title_rect, action_rect)
    }

    #[test]
    fn narrow_action_sits_below_the_title_at_phone_width() {
        let title = fixture().title.clone();
        let action_key = "notes-list-action-1793955600000-1";
        let mut rt = render_home(turn_on_summary_state(), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements.iter().any(|e| e.key.as_deref() == Some(action_key)
                && e.label.as_deref() == Some("Turn on Meeting summary")),
            "the row keeps its action key and label"
        );
        let (title_rect, action_rect) = title_and_action(&elements, &title, action_key);
        // The pressable title area grows into the free width, so it shows the squeeze;
        // the title text itself is only as wide as its words. Beside the button it was
        // about 40px; under it, the day column and the More button leave about 187px.
        let title_area = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meeting-1793955600000-1"))
            .expect("the row's title area")
            .rect;
        assert!(
            title_area[2] >= 160.0,
            "the title area keeps its width, got {}",
            title_area[2]
        );
        assert!(
            action_rect[1] >= title_rect[1] + title_rect[3],
            "the action sits below the title (action top {}, title bottom {})",
            action_rect[1],
            title_rect[1] + title_rect[3]
        );
    }

    #[test]
    fn narrow_action_keeps_the_title_path_when_an_action_appears() {
        // Rune tracks focus by element path, so a focused title must keep its path
        // when a failed summary adds the action under it.
        let path = |state: State| {
            let mut rt = render_home(state, 390.0);
            rt.settle_all();
            rt.frame(0.0);
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("meeting-1793955600000-1"))
                .expect("the row's title area")
                .path
        };
        let with_action = path(turn_on_summary_state());
        crate::test_paths::isolate();
        let without_action = path(home_state(vec![fixture()]));
        assert_eq!(with_action, without_action);
    }

    /// Crossing the row breakpoint must preserve the focused element's path.
    #[test]
    fn narrow_action_keeps_title_focus_across_the_breakpoint() {
        let key = "meeting-1793955600000-1";
        for with_action in [true, false] {
            for (from, to) in [(830.0, 810.0), (810.0, 830.0)] {
                let state = if with_action {
                    turn_on_summary_state()
                } else {
                    crate::test_paths::isolate();
                    home_state(vec![fixture()])
                };
                state.sidebar_open.set(false);
                state.sidebar_sized.set(true);
                let mut rt = render_home(state, from);
                rt.settle_all();
                rt.frame(0.0);
                let narrow = rt.state.narrow.get();
                rt.update(|_, tx| tx.focus(key, true));
                rt.settle_all();
                rt.frame(0.0);
                let focused = |rt: &rune::Runtime<State>| {
                    rt.elements()
                        .into_iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .is_some_and(|e| e.focused)
                };
                assert!(focused(&rt), "focused at {from} (action {with_action})");
                rt.set_viewport((to, 900.0), 1.0);
                rt.settle_all();
                rt.frame(0.0);
                assert_ne!(rt.state.narrow.get(), narrow, "{from} to {to} crosses");
                assert!(
                    focused(&rt),
                    "focus kept from {from} to {to} (action {with_action})"
                );
            }
        }
    }

    /// The narrowest a row's title area may get before a title stops being readable.
    const MIN_TITLE_W: f32 = 160.0;

    #[test]
    fn row_metadata_placement_follows_the_list_width() {
        let cases = [
            ("phone", 390.0, false, true, true),
            ("narrow window", 800.0, false, false, true),
            ("sidebar beside a small page", 900.0, true, true, true),
            ("small page", 900.0, false, false, false),
            ("wide", 1320.0, false, false, false),
            ("wide with the sidebar", 1320.0, true, false, false),
        ];
        for (name, width, sidebar, expect_stacked, expect_action_below) in cases {
            for with_meta in [true, false] {
                crate::test_paths::isolate();
                let mut meeting = fixture();
                if with_meta {
                    meeting.summary.people = vec!["Ada".into(), "Boris".into()];
                } else {
                    meeting.summary.people.clear();
                }
                let id = meeting.id.clone();
                let title = meeting.title.clone();
                let mut state = home_state(vec![meeting]);
                state.sidebar_open.set(sidebar);
                state.sidebar_sized.set(true);
                state.ai_notes.found = vec![(core::notes::Helper::Claude, true)];
                state.ai_notes.jobs.insert(
                    id.clone(),
                    serde_json::from_str(r#"{"state":"no_helper"}"#).unwrap(),
                );
                if with_meta {
                    state.config.features.projects = true;
                    state.areas.meeting_projects.insert(
                        id.clone(),
                        super::super::project::MeetingProject {
                            name: Some("Invented Atlas".into()),
                            confirmed: true,
                        },
                    );
                }

                let mut rt = render_home(state, width);
                settle(&mut rt);
                let shell = rt.presented("page-shell").unwrap().0;
                assert_eq!(shell[2] < 780.0, expect_stacked, "{name}: {}", shell[2]);
                let elements = rt.elements();
                let (title_rect, action_rect) =
                    title_and_action(&elements, &title, "notes-list-action-1793955600000-1");
                let main_rect = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("meeting-1793955600000-1"))
                    .expect("title area")
                    .rect;
                assert!(
                    main_rect[2] >= MIN_TITLE_W,
                    "{name} (with_meta={with_meta}): title area width {} < {MIN_TITLE_W}",
                    main_rect[2]
                );
                if expect_action_below {
                    assert!(
                        action_rect[1] >= title_rect[1] + title_rect[3],
                        "{name} (with_meta={with_meta}): action sits below title"
                    );
                } else {
                    assert!(
                        action_rect[0] >= main_rect[0] + main_rect[2],
                        "{name} (with_meta={with_meta}): action stays inline beside main"
                    );
                }
                if with_meta {
                    let project_rect = elements
                        .iter()
                        .find(|e| e.text.as_deref() == Some("Invented Atlas"))
                        .expect("project text")
                        .rect;
                    if expect_stacked {
                        assert!(
                            project_rect[1] >= title_rect[1] + title_rect[3],
                            "{name}: project sits below title"
                        );
                    } else {
                        assert!(
                            project_rect[0] >= main_rect[0] + main_rect[2],
                            "{name}: project sits beside title in its column"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn narrow_action_stays_beside_the_title_when_wide() {
        let title = fixture().title.clone();
        let action_key = "notes-list-action-1793955600000-1";
        let mut rt = render_home(turn_on_summary_state(), 1334.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements.iter().any(|e| e.key.as_deref() == Some(action_key)
                && e.label.as_deref() == Some("Turn on Meeting summary")),
            "the row keeps its action key and label"
        );
        let (_, action_rect) = title_and_action(&elements, &title, action_key);
        // The wide row centres the action on the whole text column (title, status and
        // people lines), so compare against the title area, not the title's own line.
        let main = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meeting-1793955600000-1"))
            .expect("the row's title area")
            .rect;
        let main_bottom = main[1] + main[3];
        let action_bottom = action_rect[1] + action_rect[3];
        assert!(
            action_rect[1] < main_bottom && action_bottom > main[1],
            "the action stays on the title area's line when wide (action {}..{}, title area {}..{})",
            action_rect[1],
            action_bottom,
            main[1],
            main_bottom
        );
        assert!(
            action_rect[0] >= main[0] + main[2],
            "the action sits to the right of the title area"
        );
    }

    #[test]
    fn row_shows_title_without_summary_context_or_counts() {
        let meeting = fixture();
        let title = meeting.title.clone();
        let first = meeting
            .summary
            .context
            .iter()
            .find(|s| !s.trim().is_empty())
            .cloned()
            .expect("the fixture has a summary context entry");
        let mut rt = render_home(home_state(vec![meeting]), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .all(|e| e.text.as_deref() != Some(first.as_str())),
            "the row omits the summary context line"
        );
        let title_el = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(title.as_str()))
            .expect("the row title");
        assert!(
            title_el.rect[3] < 33.0,
            "the title stays on one line, cut off with an ellipsis"
        );
    }

    #[test]
    fn avatar_discs_stay_distinct_from_the_row_backing() {
        crate::test_paths::isolate();
        for dark in [false, true] {
            for search in ["", "Moonflower"] {
                let mut meeting = synthetic_meeting("1793955600000-1", "Moonflower");
                meeting.summary.people = vec!["Ada".into()];
                let mut state = home_state(vec![meeting]);
                state.theme_mode = if dark {
                    core::ThemeMode::Dark
                } else {
                    core::ThemeMode::Light
                };
                state.search = rune::TextEdit::new(search);
                state.refresh_list();
                let p = super::super::page_palette(&state, dark);
                let mut rt = render_home(state, 1334.0);
                let key = "meeting-1793955600000-1";
                for hovered in [false, true] {
                    if hovered {
                        let (x, y) = rt.find(key).expect("meeting row");
                        rt.pointer_move(x, y);
                        rt.frame(0.2);
                    }
                    rt.settle_all();
                    rt.frame(0.0);
                    assert_eq!(rt.state.hovered_meeting.is_some(), hovered);
                    let selected = !search.is_empty();
                    assert_eq!(rt.state.shows_cursor_at(0), selected);
                    let elements = rt.elements();
                    let parent = |child: &rune::ElementInfo| {
                        let path = child.path.rsplit_once('/').unwrap().0;
                        elements
                            .iter()
                            .find(|e| !e.exiting && e.path == path)
                            .unwrap()
                    };
                    let disc = elements
                        .iter()
                        .find(|e| !e.exiting && e.label.as_deref() == Some("Ada"))
                        .expect("avatar disc");
                    let ring = parent(disc);
                    let backing = if selected {
                        p.chip
                    } else if hovered {
                        p.card
                    } else {
                        p.bg
                    };
                    if selected || hovered {
                        let row = elements
                            .iter()
                            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                            .unwrap();
                        assert_eq!(parent(parent(row)).fill, backing);
                    }
                    assert_eq!(ring.fill, backing);
                    assert_ne!(disc.fill, ring.fill);
                    if !selected {
                        assert_eq!(disc.fill, p.chip);
                    }
                }
            }
        }
    }

    #[test]
    fn avatar_rings_and_overflow_fit_the_people_column() {
        crate::test_paths::isolate();
        let names = [
            "Avi", "Bex", "Cy", "Dax", "Ena", "Fay", "Gus", "Hal", "Ivy", "Jo", "Kit", "Lu", "Mo",
        ];
        for width in [1320.0, 360.0] {
            for (n, discs) in [(1, 1), (3, 3), (5, 3), (12, 3), (13, 2)] {
                let id = "1793955600000-1";
                let mut meeting = synthetic_meeting(id, "Moonflower");
                meeting.summary_raw = "Invented summary".into();
                meeting.summary.people = names[..n].iter().copied().map(str::to_owned).collect();
                let mut rt = rune::Runtime::with_text(
                    home_state(vec![meeting]),
                    super::super::view,
                    (width, 900.0),
                    rune::Env::default(),
                    rune::text::TextSystem::new(
                        crate::ui::theme::fonts(),
                        (crate::ui::theme::SANS, "Inter Variable"),
                    ),
                );
                rt.frame(0.0);
                settle(&mut rt);
                if width > 1000.0 {
                    assert_eq!(note_row_shape(&rt, id).0, 36.0);
                }
                let elements = rt.elements();
                let parent = |child: &rune::ElementInfo| {
                    let path = child.path.rsplit_once('/').unwrap().0;
                    elements
                        .iter()
                        .find(|e| !e.exiting && e.path == path)
                        .expect("parent")
                };
                for (i, name) in names.iter().take(discs).enumerate() {
                    let disc = elements
                        .iter()
                        .find(|e| !e.exiting && e.label.as_deref() == Some(*name))
                        .expect("disc");
                    let ring = parent(disc);
                    let stack = parent(ring);
                    assert_eq!(
                        (disc.rect[2], disc.rect[3], disc.radius),
                        (20.0, 20.0, 10.0)
                    );
                    assert_eq!(
                        (ring.rect[2], ring.rect[3], ring.radius),
                        (24.0, 24.0, 12.0)
                    );
                    assert_eq!(ring.rect[0] - stack.rect[0], i as f32 * 14.0);
                    assert_eq!(disc.rect[0] - ring.rect[0], 2.0);
                    assert_eq!(disc.rect[1] - ring.rect[1], 2.0);
                    assert!(ring.rect[0] + ring.rect[2] <= stack.rect[0] + PEOPLE_COL_W);
                }
                if n > discs {
                    let count = format!("+{}", n - discs);
                    let more = elements
                        .iter()
                        .find(|e| !e.exiting && e.text.as_deref() == Some(count.as_str()))
                        .expect("extra people");
                    let stack = parent(more);
                    assert!(more.rect[0] >= stack.rect[0] + 8.0 + 14.0 * discs as f32);
                    assert!(more.rect[0] + more.rect[2] <= stack.rect[0] + PEOPLE_COL_W);
                }
            }
        }
    }

    #[test]
    fn row_avatars_are_initials_with_overflow_count() {
        let mut meeting = synthetic_meeting("1793955600000-1", "Invented blueberry standup");
        meeting.summary.people = ["Ada", "Boris", "Cleo", "Dara", "Elif"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut rt = render_home(home_state(vec![meeting]), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        for name in ["Ada", "Boris", "Cleo"] {
            assert!(
                elements.iter().any(|e| e.label.as_deref() == Some(name)),
                "an avatar labelled {name}"
            );
        }
        for name in ["Dara", "Elif"] {
            assert!(
                elements.iter().all(|e| e.label.as_deref() != Some(name)),
                "no avatar for {name}"
            );
        }
        assert!(elements.iter().any(|e| e.text.as_deref() == Some("+2")));
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meeting-1793955600000-1"))
            .expect("the row");
        let prefix = format!("{}/", row.path);
        let row_texts: Vec<&str> = elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text.as_deref())
            .collect();
        for initial in ["A", "B", "C"] {
            assert!(
                row_texts.contains(&initial),
                "the row shows initial {initial}"
            );
        }
    }

    #[test]
    fn row_omits_task_decision_question_counts_and_kind() {
        let mut meeting = fixture();
        let row_key = format!("meeting-row-{}", meeting.id);
        meeting.summary.kind = "Team meeting".into();
        meeting.device = Some("Pixel 9".into());
        meeting.minutes = Some(42);
        let mut rt = render_home(home_state(vec![meeting]), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(row_key.as_str()))
            .expect("the row card");
        let prefix = format!("{}/", row.path);
        let texts: Vec<_> = elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text.as_deref())
            .collect();
        for forbidden in ["decision", "task", "question", "Team meeting", "42 min"] {
            assert!(
                texts.iter().all(|t| !t.contains(forbidden)),
                "row must not show {forbidden:?}"
            );
        }
        assert!(texts.contains(&"from Pixel 9"));
    }

    #[test]
    fn pasted_lines_find_the_note_with_those_words() {
        crate::test_paths::isolate();
        for newline in ["\n", "\r\n"] {
            let mut meetings = solo_meeting();
            meetings.push(synthetic_meeting("1793955600000-2", "Design sync"));
            let mut rt = render_home(home_state(meetings), 1334.0);
            settle(&mut rt);
            assert_eq!(rt.state.row_count(), 2);
            rt.update(|s, _| s.search.focused = true);
            rt.frame(0.0);

            rt.paste(["Design", "sync"].join(newline));
            settle(&mut rt);

            assert_eq!(rt.state.search.text, "Design sync");
            assert_eq!(rt.state.row_count(), 1);
            assert_eq!(
                rt.state.row_at(0).unwrap().row_key(&rt.state.meetings),
                "meeting-1793955600000-2"
            );
        }
    }

    #[test]
    fn row_puts_saved_line_breaks_on_one_line() {
        let mut meeting = synthetic_meeting("1793955600000-1", "Invented blueberry\nstandup");
        meeting.summary_raw = "{}".into();
        meeting.summary.people = vec!["  ada".into()];
        let mut rt = render_home(home_state(vec![meeting]), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        for shown in ["Invented blueberry standup", "A"] {
            assert!(
                elements.iter().any(|e| e.text.as_deref() == Some(shown)),
                "the row shows {shown}"
            );
        }
    }

    #[test]
    fn row_without_outcomes_or_people_has_no_bottom_row() {
        let mut meeting = synthetic_meeting("1793955600000-1", "Invented blueberry standup");
        meeting.summary_raw = "{}".into();
        let mut rt = render_home(home_state(vec![meeting]), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meeting-1793955600000-1"))
            .expect("the row");
        let prefix = format!("{}/", row.path);
        let texts: Vec<&str> = elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text.as_deref())
            .filter(|t| !t.is_empty())
            .collect();
        assert_eq!(texts, ["Invented blueberry standup"]);
    }

    #[test]
    fn row_names_the_device_for_a_peer_meeting() {
        let mut meeting = synthetic_meeting("1793955600000-1", "Invented blueberry standup");
        meeting.device = Some("Pixel 9".into());
        let mut rt = render_home(home_state(vec![meeting]), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("from Pixel 9"))
        );
    }

    #[test]
    fn notes_header_uses_the_920_column_and_the_narrow_gutter() {
        crate::test_paths::isolate();
        for (width, sidebar, gutter, column) in [
            (1320.0, true, 32.0, 920.0),
            (1320.0, false, 32.0, 920.0),
            (900.0, false, 32.0, 836.0),
            (360.0, false, 16.0, 328.0),
        ] {
            let mut state = home_state(solo_meeting());
            super::super::scene_sidebar(&mut state, sidebar);
            let mut rt = render_home(state, width);
            settle(&mut rt);
            let rect = |key| rt.presented(key).unwrap().0;
            let (frame, title, body) =
                (rect("page-frame"), rect("meetings-title-row"), rect("home"));
            assert_eq!((title[0] - frame[0], title[2]), (gutter, column));
            assert_eq!((body[0], body[2]), (title[0] - 10.0, title[2] + 20.0));
            assert!(rt.find("meetings-week-chip").is_none());
        }
    }

    #[test]
    fn rows_stack_just_below_the_breakpoint_at_scaled_widths() {
        crate::test_paths::isolate();
        for (scale, docked) in [(2.0, false), (1.25, true)] {
            let mut state = home_state(solo_meeting());
            super::super::scene_sidebar(&mut state, docked);
            let sidebar = if docked {
                super::super::nav::open_width(&state) + 1.0
            } else {
                0.0
            };
            let width = 779.2 + sidebar;
            let mut rt = render_home(state, width);
            rt.set_viewport((width, 900.0), scale);
            settle(&mut rt);
            let rect = |key| rt.presented(key).unwrap().0;
            let context = format!("window {width} at scale {scale}");
            assert!(rect("page-shell")[2] < 780.0, "{context}");
            let gutter = rect("meetings-title-row")[0] - rect("page-frame")[0];
            assert!((gutter - 16.0).abs() < 0.5, "{context}: {gutter}");
            assert_eq!(rect("page-frame")[3], rect("home")[3]);
        }
    }

    /// Renders the home list and returns its elements. Asserts one title row (new):
    /// ≈33 high, not a stacked title-plus-count ≈54 (old).
    fn title_snapshot(meetings: Vec<Meeting>, search: &str) -> Vec<rune::ElementInfo> {
        let mut state = home_state(meetings);
        state.search = rune::TextEdit::new(search);
        state.refresh_list();
        let elements = render_home(state, 1334.0).elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meetings-title-row"))
            .expect("title row");
        assert!(row.rect[3] < 45.0);
        elements
    }

    /// The elements under the title row, for same-row assertions.
    fn under(elements: &[rune::ElementInfo]) -> Vec<&rune::ElementInfo> {
        let prefix = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meetings-title-row"))
            .map(|row| format!("{}/", row.path))
            .expect("title row");
        elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .collect()
    }

    #[test]
    fn one_click_anywhere_on_a_row_opens_the_note() {
        crate::test_paths::isolate();
        for width in [1320.0, 390.0] {
            let mut rt = render_home(home_state(trio_meetings()), width);
            settle(&mut rt);
            let target = "meeting-1793955600000-2";
            for part in ["title", "time"] {
                let [left, top, _, height] = rt.presented(target).unwrap().0;
                let x = if part == "title" {
                    left + 8.0
                } else {
                    left - 30.0
                };
                press_at(&mut rt, x, top + height / 2.0);
                assert_eq!(
                    rt.state.selected.as_deref(),
                    Some("1793955600000-2"),
                    "{part} at {width}"
                );
                key(&mut rt, Key::Escape);
                settle(&mut rt);
                assert!(rt.state.selected.is_none(), "Escape goes back to the list");
                assert!(rt.presented(target).is_some());
            }
        }
    }

    #[test]
    fn a_rows_own_buttons_do_not_open_the_note() {
        for width in [1320.0, 390.0] {
            let id = "1793955600000-1";
            let mut rt = render_home(turn_on_summary_state(), width);
            settle(&mut rt);
            tap(&mut rt, &format!("more-row-{id}-button"));
            assert_eq!(
                rt.state.more_menu.as_deref(),
                Some(format!("more-row-{id}").as_str())
            );
            assert!(rt.state.selected.is_none());
            key(&mut rt, Key::Escape);
            settle(&mut rt);
            assert!(rt.state.more_menu.is_none());
            tap(&mut rt, &format!("notes-list-action-{id}"));
            assert!(rt.state.selected.is_none());
            assert!(rt.state.on_hex(), "the action opens the summary setup");
        }
    }

    #[test]
    fn a_plain_row_is_36_high() {
        crate::test_paths::isolate();
        let mut meetings = trio_meetings();
        for meeting in &mut meetings {
            meeting.summary_raw = "Invented summary".into();
            assert!(meeting.has_summary());
        }
        let mut rt = render_home(home_state(meetings), 1334.0);
        settle(&mut rt);
        for id in ["1793955600000-1", "1793955600000-3"] {
            assert_eq!(note_row_shape(&rt, id).0, 36.0);
        }
    }

    #[test]
    fn a_meeting_row_counts_its_pictures() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        for width in [1320.0, 390.0] {
            let mut state = home_state(trio_meetings());
            state.config.features.annotations = true;
            let capture = synthetic_capture("cap-1", "Invented sketch", 0, 2);
            state.note_catalog = core::note_catalog::catalog(
                &state.meetings,
                std::slice::from_ref(&capture),
                Ok(Vec::new()),
            );
            state.note_catalog_sources.seed(vec![capture], Vec::new());
            let links = core::note_pictures::NotePicturesStore::new(root.path().to_path_buf());
            links
                .link("cap-1", &core::note_catalog::meeting_id("1793955600000-2"))
                .unwrap();
            state.set_note_pictures_for_test(links.load().unwrap());
            state.refresh_list();
            let mut rt = render_home(state, width);
            settle(&mut rt);
            let elements = rt.elements();
            let labels = |id: &str| -> Vec<String> {
                let key = format!("meeting-row-{id}");
                let row = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key.as_str()))
                    .unwrap();
                let prefix = format!("{}/", row.path);
                elements
                    .iter()
                    .filter(|e| e.path.starts_with(&prefix))
                    .filter_map(|e| e.label.clone())
                    .filter(|label| label.contains("picture"))
                    .collect()
            };
            assert_eq!(labels("1793955600000-2"), ["2 pictures"], "{width}");
            assert!(labels("1793955600000-1").is_empty(), "{width}");
        }
    }

    #[test]
    fn the_setup_card_speaks_for_every_row_and_stays_while_typing() {
        let mut state = turn_on_summary_state();
        state.ai_notes.settings = Some(Default::default());
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        assert!(super::super::ai_notes::setup_visible(&rt.state));
        assert!(rt.find("notes-list-action-1793955600000-1").is_none());
        let place = |rt: &rune::Runtime<State>| {
            ["search", "meetings-toolbar", "meetings-list"].map(|key| {
                rt.elements()
                    .iter()
                    .find(|e| e.key.as_deref().is_some_and(|k| k.starts_with(key)))
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .rect[1]
            })
        };
        let before = place(&rt);
        let title = fixture().title;
        tap(&mut rt, "search");
        rt.ime(rune::Ime::Commit(
            title.split_whitespace().next().unwrap().into(),
        ));
        settle(&mut rt);
        assert_eq!(rt.state.row_count(), 1);
        assert!(super::super::ai_notes::setup_visible(&rt.state));
        assert_eq!(place(&rt), before, "typing moved the page");
    }

    #[test]
    fn many_rows_needing_setup_share_one_prompt_in_every_view() {
        crate::test_paths::isolate();
        for (view, filter) in [
            (MeetingsView::All, Filter::All),
            (MeetingsView::Mine, Filter::All),
            (MeetingsView::All, Filter::Project("Atlas".into())),
            (MeetingsView::Mine, Filter::Project("Atlas".into())),
        ] {
            let mut state = home_state(trio_meetings());
            state.config.features.projects = true;
            for meeting in trio_meetings() {
                state.nav.meeting_project.insert(meeting.id, "Atlas".into());
            }
            state.set_filter(filter);
            state.set_meetings_view(view);
            state.ai_notes.settings = None;
            let mut rt = render_home(state, 1320.0);
            settle(&mut rt);
            assert_eq!(rt.state.row_count(), 3);
            let count = |rt: &rune::Runtime<State>, prefix: &str| {
                rt.elements()
                    .iter()
                    .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with(prefix)))
                    .count()
            };
            assert_eq!(count(&rt, "notes-list-action-"), 3, "each row needs setup");
            assert_eq!(count(&rt, "today-ai-notes"), 0);

            rt.update(|s, _| s.ai_notes.settings = Some(Default::default()));
            settle(&mut rt);
            assert_eq!(rt.state.row_count(), 3);
            assert_eq!(count(&rt, "notes-list-action-"), 0);
            assert_eq!(count(&rt, "today-ai-notes"), 1);
        }
    }

    #[test]
    fn a_match_in_the_title_adds_no_second_line() {
        let p = super::super::theme::palette(false);
        let meetings = trio_meetings();
        let mut hit = core::search(&meetings, "blueberry").remove(0);
        hit.source = SearchSource::Title;
        assert!(RowSnippet::new(&hit).map(|line| line.draw(p)).is_none());
        hit.source = SearchSource::Notes;
        assert!(RowSnippet::new(&hit).map(|line| line.draw(p)).is_some());
    }

    fn focused_notes_list(target: &str) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 830.0);
        settle(&mut rt);
        rt.update(|_, tx| tx.focus(target, true));
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(target) && e.focused)
        );
        rt
    }

    #[test]
    fn slash_on_a_focused_notes_row_opens_finder() {
        let mut rt = focused_notes_list("meeting-1793955600000-2");
        key(&mut rt, Key::Text("/".into()));
        settle(&mut rt);
        assert!(rt.state.finder.is_some());
        assert!(rt.state.finder_query.text.is_empty());
        assert!(rt.presented("finder-input").is_some());
    }

    #[test]
    fn enter_on_a_focused_notes_row_only_activates_the_row() {
        let mut rt = focused_notes_list("meeting-1793955600000-2");
        let id = "1793955600000-2";
        assert_ne!(rt.state.notes_row_position(id), Some(rt.state.cursor));
        rt.on_key = Some(|s, e, tx| {
            let handled = super::super::on_key(s, e, tx);
            assert!(!handled, "Enter belongs to the focused row");
            handled
        });
        key(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some(id));
    }

    #[test]
    fn slash_in_notes_search_is_typed_without_opening_finder() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 1334.0);
        tap(&mut rt, "search");
        assert!(rt.state.search.focused);
        key(&mut rt, Key::Text("/".into()));
        settle(&mut rt);
        assert_eq!(rt.state.search.text, "/");
        assert!(rt.state.finder.is_none());
    }

    fn assert_notes_focus_returns(back: impl FnOnce(&mut rune::Runtime<State>)) {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 830.0);
        settle(&mut rt);
        let target = "meeting-1793955600000-2";
        let focused = |rt: &rune::Runtime<State>, target: &str| {
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(target) && e.focused)
        };
        rt.update(|_, tx| tx.focus(target, true));
        settle(&mut rt);
        assert!(focused(&rt, target));
        key(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
        assert!(rt.presented(target).is_none());
        back(&mut rt);
        settle(&mut rt);
        assert!(rt.state.selected.is_none());
        assert!(focused(&rt, target));
        let next = rt.state.cursor + 1;
        let item = rt.state.row_at(next).unwrap();
        let next_key = format!("meeting-{}", rt.state.meetings[item.index].id);
        key(&mut rt, Key::Down);
        settle(&mut rt);
        assert_eq!(rt.state.cursor, next);
        assert!(focused(&rt, &next_key));
    }

    #[test]
    fn back_to_notes_reveals_the_opening_row_when_all_notes_push_it_offscreen() {
        crate::test_paths::isolate();
        let meetings = (0..50)
            .map(|i| synthetic_meeting(&format!("1793955600000-{i}"), "Invented standup"))
            .collect();
        let mut state = home_state(meetings);
        let id = "1793955600000-49";
        let target = "meeting-1793955600000-49";
        state.config.features.projects = true;
        state
            .nav
            .meeting_project
            .insert(id.into(), "Invented Atlas".into());
        state.set_filter(Filter::Project("Invented Atlas".into()));
        assert_eq!(state.row_count(), 1);
        let mut rt = render_home(state, 830.0);
        settle(&mut rt);
        rt.update(|_, tx| tx.focus(target, true));
        settle(&mut rt);
        key(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some(id));
        tap(&mut rt, "meeting-back");
        settle(&mut rt);
        assert_eq!(rt.state.row_count(), 50);
        assert_eq!(rt.state.cursor, 49);
        assert!(rt.scroll_offset_f64("list-scroll").unwrap().1 > 0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(target) && e.focused)
        );
    }

    #[test]
    fn escape_returns_focus_to_the_opening_notes_row() {
        assert_notes_focus_returns(|rt| key(rt, Key::Escape));
    }

    #[test]
    fn day_meetings_have_one_back_and_keep_the_open_day_until_it_disappears() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::{diary, nav::Page};
        let mut state = home_state(solo_meeting());
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        let now = chrono::Local::now();
        let date = now.date_naive();
        state.meetings[0].started = Some(now);
        let part = diary::part_key(date, diary::Part::Outcomes);
        let mut rt = render_home(state, 1320.0);
        for page in [Page::Home, Page::Check] {
            rt.update(|s, _| {
                s.go_home();
                s.check_open = page == Page::Check;
                s.check.diary_selected = Some(date);
                s.check.open_parts.insert(part.clone());
                s.check.shown = 30;
            });
            settle(&mut rt);
            for removed in [false, true] {
                rt.update(|s, tx| {
                    s.open_check_citation("1793955600000-1", format!("diary-{date}"), tx)
                });
                settle(&mut rt);
                assert!(rt.find("back-to-summary").is_none());
                if removed {
                    rt.update(|s, _| s.meetings[0].started = None);
                }
                tap(&mut rt, "meeting-back");
                assert!(rt.state.page() == if removed { Page::Meetings } else { page });
                assert_eq!(rt.state.check.diary_selected, Some(date));
                assert!(rt.state.check.open_parts.contains(&part));
                assert_eq!(rt.state.check.shown, 30);
            }
            rt.update(|s, _| s.meetings[0].started = Some(now));
        }
        rt.update(|s, tx| s.open_notes_row("1793955600000-1", tx));
        settle(&mut rt);
        tap(&mut rt, "meeting-back");
        assert!(rt.state.page() == Page::Meetings);
        assert!(rt.state.selected.is_none());
    }

    #[test]
    fn home_today_meeting_shows_one_back_button_and_reopens_the_same_day() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::nav::Page;
        let mut state = home_state(solo_meeting());
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        let now = chrono::Local::now();
        let date = now.date_naive();
        state.meetings[0].started = Some(now);
        state.go_home();
        state.check.diary_selected = Some(date);
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        for (page, row, back_label) in [
            (Page::Home, "home-today-1793955600000-1", "Back to Home"),
            (
                Page::Check,
                "diary-meeting-1793955600000-1",
                "Back to Diary",
            ),
        ] {
            rt.update(|s, _| {
                s.go_home();
                s.check_open = page == Page::Check;
                s.check.diary_selected = Some(date);
            });
            settle(&mut rt);
            tap(&mut rt, row);
            assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-1"));
            assert!(rt.find("back-to-summary").is_none());
            let visible: Vec<_> = rt.elements().into_iter().filter(|e| !e.exiting).collect();
            let back_buttons: Vec<_> = visible
                .iter()
                .filter(|e| {
                    e.label
                        .as_deref()
                        .is_some_and(|label| label.contains("Back to"))
                        || e.text
                            .as_deref()
                            .is_some_and(|text| text.contains("Back to"))
                })
                .collect();
            assert_eq!(back_buttons.len(), 1);
            assert_eq!(back_buttons[0].key.as_deref(), Some("meeting-back"));
            assert_eq!(back_buttons[0].label.as_deref(), Some(back_label));
            tap(&mut rt, "meeting-back");
            assert!(rt.state.page() == page);
            assert!(rt.state.selected.is_none());
            assert!(rt.find(row).is_some());
            assert_eq!(rt.state.check.diary_selected, Some(date));
        }
    }

    #[test]
    fn ask_settings_keep_where_the_meeting_was_opened_from() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::nav::Page;
        let mut state = home_state(solo_meeting());
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        let now = chrono::Local::now();
        state.meetings[0].started = Some(now);
        state.go_home();
        state.check.diary_selected = Some(now.date_naive());
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        tap(&mut rt, "home-today-1793955600000-1");
        rt.update(|s, _| s.open_connection_settings());
        settle(&mut rt);
        assert!(rt.state.on_hex());
        tap(&mut rt, "settings-back");
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-1"));
        tap(&mut rt, "meeting-back");
        assert!(rt.state.page() == Page::Home);
        assert!(rt.state.selected.is_none());
    }

    fn settings_and_back(rt: &mut rune::Runtime<State>) {
        rt.update(|s, _| s.open_hex());
        settle(rt);
        assert!(rt.state.on_hex());
        tap(rt, "settings-back");
        assert!(!rt.state.on_hex());
    }

    fn scroll_y(rt: &rune::Runtime<State>, key: &str) -> f64 {
        rt.scroll_offset_f64(key).unwrap().1
    }

    /// Two long meetings that need an AI tool, with the first scrolled to its setup button.
    fn meeting_scrolled_to_its_setup() -> rune::Runtime<State> {
        let mut state = turn_on_summary_state();
        state.meetings[0].summary.topics = (0..20)
            .map(|topic| core::Topic {
                title: format!("Northwind topic {topic}"),
                points: (0..4)
                    .map(|_| core::Point {
                        text: "Contoso and Fabrikam agreed the next delivery.".into(),
                        ..Default::default()
                    })
                    .collect(),
            })
            .collect();
        let mut other = state.meetings[0].clone();
        other.id = "1793955600000-2".into();
        state.meetings.push(other);
        state.refresh_list();
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        tap(&mut rt, "meeting-1793955600000-1");
        rt.update(|_, tx| tx.scroll_to_bottom_instant("meeting-scroll"));
        settle(&mut rt);
        assert!(scroll_y(&rt, "meeting-scroll") > 0.0);
        rt
    }

    #[test]
    fn summary_setup_back_returns_to_where_the_meeting_was_scrolled() {
        let mut rt = meeting_scrolled_to_its_setup();
        let before = scroll_y(&rt, "meeting-scroll");
        tap(&mut rt, "notes-state-setup");
        assert!(rt.state.on_hex());
        tap(&mut rt, "settings-back");
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-1"));
        let after = scroll_y(&rt, "meeting-scroll");
        assert!((after - before).abs() <= 1.0, "{after} is not {before}");
    }

    #[test]
    fn summary_setup_scroll_is_not_used_for_another_meeting() {
        let mut rt = meeting_scrolled_to_its_setup();
        tap(&mut rt, "notes-state-setup");
        assert!(rt.state.on_hex());
        rt.update(|s, tx| s.select("1793955600000-2", tx));
        settle(&mut rt);
        assert_eq!(scroll_y(&rt, "meeting-scroll"), 0.0);
        settings_and_back(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
        assert_eq!(scroll_y(&rt, "meeting-scroll"), 0.0);
    }

    #[test]
    fn summary_setup_back_returns_to_where_the_notes_list_was_scrolled() {
        crate::test_paths::isolate();
        for (card, offset) in [(true, 40.0), (false, 120.0)] {
            let meetings = (0..50)
                .map(|i| synthetic_meeting(&format!("1793955600000-{i}"), "Northwind standup"))
                .collect();
            let mut state = home_state(meetings);
            state.ai_notes.settings = card.then(Default::default);
            let mut rt = render_home(state, 1320.0);
            settle(&mut rt);
            rt.update(|_, tx| tx.scroll_to_instant("list-scroll", 0.0, offset));
            settle(&mut rt);
            let before = scroll_y(&rt, "list-scroll");
            assert!(before > 0.0);
            let button = if card {
                "today-notes-setup".to_owned()
            } else {
                rt.elements()
                    .into_iter()
                    .filter(|e| !e.exiting && (300.0..600.0).contains(&e.rect[1]))
                    .filter_map(|e| e.key)
                    .find(|key| key.starts_with("notes-list-action-"))
                    .unwrap()
            };
            tap(&mut rt, &button);
            assert!(rt.state.on_hex(), "{button}");
            tap(&mut rt, "settings-back");
            assert!(rt.state.page() == crate::ui::nav::Page::Meetings);
            let after = scroll_y(&rt, "list-scroll");
            assert!((after - before).abs() <= 1.0, "{after} is not {before}");
        }
    }

    #[test]
    fn settings_back_returns_to_the_open_company_or_the_company_list() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::nav::Page;
        let mut state = home_state(solo_meeting());
        state.config.features.people = true;
        state
            .tasks
            .store
            .update_org("northwind-co", |org| org.name = "Northwind Co".into())
            .unwrap();
        state.orgs = state.tasks.store.orgs_snapshot().unwrap();
        state.open_company(Some("northwind-co".into()));
        state.companies.tab = 1;
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        rt.update(|s, _| s.question = rune::TextEdit::new("Company question"));

        settings_and_back(&mut rt);
        assert!(rt.state.page() == Page::Companies);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("northwind-co"));
        assert_eq!(rt.state.companies.tab, 1);
        assert_eq!(rt.state.question.text, "Company question");
        assert!(rt.find("company-title").is_some());

        rt.update(|s, _| s.open_hex());
        settle(&mut rt);
        rt.update(|s, _| {
            s.tasks
                .store
                .update_org("northwind-co", |org| org.archived = true)
                .unwrap();
            s.orgs = s.tasks.store.orgs_snapshot().unwrap();
        });
        tap(&mut rt, "settings-back");
        assert!(rt.state.page() == Page::Companies);
        assert!(rt.state.companies.selected.is_none());
        assert!(rt.find("companies-title").is_some());
    }

    const COMPANY: &str = "company-northwind-co";

    /// The company list with Northwind Co and Contoso.
    fn companies_page() -> rune::Runtime<State> {
        let mut state = home_state(solo_meeting());
        state.config.features.people = true;
        for (id, name) in [("northwind-co", "Northwind Co"), ("contoso", "Contoso")] {
            state
                .tasks
                .store
                .update_org(id, |org| org.name = name.into())
                .unwrap();
        }
        state.orgs = state.tasks.store.orgs_snapshot().unwrap();
        state.open_company(None);
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        rt
    }

    fn company_list_through_home(rt: &mut rune::Runtime<State>) {
        for key in ["nav-home", "nav-people", "settings-tab-1"] {
            tap(rt, key);
        }
        crate::ui::people::tap_menu_item(rt, "people-companies");
        assert!(rt.find("companies-title").is_some());
    }

    fn type_into(rt: &mut rune::Runtime<State>, key: &str, text: &str) {
        tap(rt, key);
        rt.ime(rune::Ime::Commit(text.into()));
        settle(rt);
    }

    fn finish_company_save(rt: &mut rune::Runtime<State>) {
        rt.update(|s, _| {
            while s.edit_busy {
                let event = s
                    .events_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                s.apply_event(event);
            }
        });
        settle(rt);
    }

    fn company_form_open(rt: &rune::Runtime<State>) -> bool {
        element_shown(rt, "company-editor")
    }

    #[test]
    fn company_form_text_is_still_there_after_settings_or_home() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = companies_page();
        tap(&mut rt, COMPANY);
        tap(&mut rt, "company-more");
        type_into(&mut rt, "company-notes", "Call on Monday");

        settings_and_back(&mut rt);
        assert!(company_form_open(&rt));
        assert_eq!(rt.state.companies.notes.text, "Call on Monday");
        assert_eq!(rt.state.companies.name.text, "Northwind Co");
        tap(&mut rt, "company-more");
        assert_eq!(rt.state.companies.notes.text, "Call on Monday");

        company_list_through_home(&mut rt);
        assert!(!company_form_open(&rt));
        tap(&mut rt, COMPANY);
        assert!(company_form_open(&rt));
        assert_eq!(rt.state.companies.notes.text, "Call on Monday");
        assert!(rt.state.orgs.orgs["northwind-co"].data.notes.is_empty());
    }

    #[test]
    fn saving_kept_company_text_leaves_fields_changed_elsewhere_alone() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = companies_page();
        tap(&mut rt, COMPANY);
        tap(&mut rt, "company-more");
        type_into(&mut rt, "company-notes", "Call on Monday");
        rt.update(|s, _| s.open_hex());
        settle(&mut rt);
        rt.update(|s, _| {
            let store = &s.tasks.store;
            store
                .update_org("northwind-co", |org| {
                    org.name = "Northwind Group".into();
                    org.instructions = "Use full names".into();
                })
                .unwrap();
            s.orgs = store.orgs_snapshot().unwrap();
        });
        tap(&mut rt, "settings-back");
        assert_eq!(rt.state.companies.notes.text, "Call on Monday");
        tap(&mut rt, "company-save");
        finish_company_save(&mut rt);
        let saved = &rt.state.orgs.orgs["northwind-co"].data;
        assert_eq!(saved.notes, "Call on Monday");
        assert_eq!(saved.name, "Northwind Group");
        assert_eq!(saved.instructions, "Use full names");
    }

    #[test]
    fn a_name_another_company_took_meanwhile_blocks_only_a_changed_name() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = companies_page();
        tap(&mut rt, COMPANY);
        tap(&mut rt, "company-more");
        type_into(&mut rt, "company-notes", "Call on Monday");
        rt.update(|s, _| s.open_hex());
        settle(&mut rt);
        rt.update(|s, _| {
            let store = &s.tasks.store;
            for (id, name) in [
                ("northwind-co", "Northwind Group"),
                ("contoso", "Northwind Co"),
            ] {
                store.update_org(id, |org| org.name = name.into()).unwrap();
            }
            s.orgs = store.orgs_snapshot().unwrap();
        });
        tap(&mut rt, "settings-back");
        assert_eq!(rt.state.companies.name.text, "Northwind Co");
        tap(&mut rt, "company-save");
        assert_eq!(rt.state.companies.notice, None);
        finish_company_save(&mut rt);
        let saved = &rt.state.orgs.orgs["northwind-co"].data;
        assert_eq!(saved.notes, "Call on Monday");
        assert_eq!(saved.name, "Northwind Group");

        tap(&mut rt, "company-more");
        rt.update(|s, _| s.companies.name = rune::TextEdit::new("Northwind Co"));
        tap(&mut rt, "company-save");
        let notice = rt.state.companies.notice.as_deref().unwrap_or_default();
        assert!(notice.contains("belongs to"), "{notice}");
        let name = &rt.state.orgs.orgs["northwind-co"].data.name;
        assert_eq!(name, "Northwind Group");
    }

    #[test]
    fn add_company_text_is_still_there_after_settings_or_home() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = companies_page();
        tap(&mut rt, "company-add");
        type_into(&mut rt, "company-name", "Fabrikam");

        settings_and_back(&mut rt);
        assert!(company_form_open(&rt));
        assert_eq!(rt.state.companies.name.text, "Fabrikam");
        tap(&mut rt, "company-add");
        assert_eq!(rt.state.companies.name.text, "Fabrikam");

        company_list_through_home(&mut rt);
        assert!(company_form_open(&rt));
        assert_eq!(rt.state.companies.name.text, "Fabrikam");
        assert_eq!(rt.state.orgs.orgs.len(), 2);
    }

    #[test]
    fn company_form_text_stays_with_its_own_company() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = companies_page();
        tap(&mut rt, COMPANY);
        tap(&mut rt, "company-more");
        type_into(&mut rt, "company-notes", "Northwind only");

        company_list_through_home(&mut rt);
        tap(&mut rt, "company-add");
        assert!(rt.state.companies.notes.text.is_empty());
        type_into(&mut rt, "company-name", "Fabrikam");

        company_list_through_home(&mut rt);
        tap(&mut rt, "company-contoso");
        assert!(!company_form_open(&rt));
        tap(&mut rt, "company-more");
        assert_eq!(rt.state.companies.name.text, "Contoso");
        assert!(rt.state.companies.notes.text.is_empty());
        type_into(&mut rt, "company-notes", "Contoso only");
        tap(&mut rt, "company-save");
        finish_company_save(&mut rt);
        assert!(!company_form_open(&rt));

        company_list_through_home(&mut rt);
        assert_eq!(rt.state.companies.name.text, "Fabrikam");
        tap(&mut rt, COMPANY);
        assert!(company_form_open(&rt));
        assert_eq!(rt.state.companies.notes.text, "Northwind only");
        tap(&mut rt, "company-save");
        finish_company_save(&mut rt);
        let orgs = &rt.state.orgs.orgs;
        assert_eq!(orgs["northwind-co"].data.notes, "Northwind only");
        assert_eq!(orgs["contoso"].data.notes, "Contoso only");
        assert_eq!(orgs.len(), 2);
    }

    #[test]
    fn unchanged_and_cancelled_company_forms_stay_closed() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = companies_page();
        for (row, open, field) in [
            (None, "company-add", "company-name"),
            (Some(COMPANY), "company-more", "company-notes"),
        ] {
            for cancel in [false, true] {
                if let Some(row) = row {
                    tap(&mut rt, row);
                }
                tap(&mut rt, open);
                assert!(company_form_open(&rt));
                if cancel {
                    type_into(&mut rt, field, "Not wanted");
                    settings_and_back(&mut rt);
                    assert!(company_form_open(&rt));
                    tap(&mut rt, "company-cancel");
                }
                settings_and_back(&mut rt);
                assert!(!company_form_open(&rt), "{open} {cancel}");
                company_list_through_home(&mut rt);
                assert!(!company_form_open(&rt), "{open} {cancel}");
                if let Some(row) = row {
                    tap(&mut rt, row);
                    assert!(!company_form_open(&rt), "{open} {cancel}");
                }
                tap(&mut rt, open);
                assert!(rt.state.companies.notes.text.is_empty());
                assert_ne!(rt.state.companies.name.text, "Not wanted");
                tap(&mut rt, "company-cancel");
                company_list_through_home(&mut rt);
            }
        }
    }

    #[test]
    fn a_saved_company_form_stays_closed_even_when_left_while_saving() {
        let _scoped = crate::test_paths::scoped();
        for leave_first in [false, true] {
            let mut rt = companies_page();
            tap(&mut rt, COMPANY);
            tap(&mut rt, "company-more");
            type_into(&mut rt, "company-notes", "Saved ");
            tap(&mut rt, "company-save");
            assert!(rt.state.edit_busy);
            if leave_first {
                company_list_through_home(&mut rt);
            }
            finish_company_save(&mut rt);
            if !leave_first {
                settings_and_back(&mut rt);
                assert!(!company_form_open(&rt));
                company_list_through_home(&mut rt);
            }
            tap(&mut rt, COMPANY);
            assert!(!company_form_open(&rt), "{leave_first}");
            let saved = rt.state.orgs.orgs["northwind-co"].data.notes.clone();
            assert!(saved.contains("Saved"));
            tap(&mut rt, "company-more");
            assert_eq!(rt.state.companies.notes.text, saved);
        }
    }

    #[test]
    fn text_for_a_company_deleted_or_merged_while_away_is_not_put_on_another() {
        let _scoped = crate::test_paths::scoped();
        for merged in [true, false] {
            let mut rt = companies_page();
            let gone = if merged { "northwind-co" } else { "contoso" };
            tap(&mut rt, &format!("company-{gone}"));
            tap(&mut rt, "company-more");
            type_into(&mut rt, "company-notes", "Old company");
            rt.update(|s, _| s.open_hex());
            settle(&mut rt);
            rt.update(|s, _| {
                let store = &s.tasks.store;
                if merged {
                    store.merge_orgs(gone, "contoso").unwrap();
                } else {
                    store.update_org(gone, |org| org.archived = true).unwrap();
                }
                s.orgs = store.orgs_snapshot().unwrap();
            });
            tap(&mut rt, "settings-back");
            assert_eq!(
                rt.state.companies.selected.as_deref(),
                merged.then_some("contoso")
            );
            assert!(!company_form_open(&rt));
            tap(
                &mut rt,
                if merged {
                    "company-more"
                } else {
                    "company-add"
                },
            );
            assert!(company_form_open(&rt));
            assert!(rt.state.companies.notes.text.is_empty());
            let store = &rt.state.tasks.store;
            for org in store.orgs_snapshot().unwrap().orgs.values() {
                assert!(org.data.notes.is_empty());
            }
        }
    }

    /// The company list of an app that can close and has an update ready.
    fn closable_companies_page() -> rune::Runtime<State> {
        crate::ui::window::reset_close_accepted();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
        let mut rt = companies_page();
        rt.poll = Some(crate::ui::poll);
        rt.update(|s, _| s.updates.status.phase = sidenote::updates::Phase::Ready);
        assert_eq!(rt.state.install_blocker(), None);
        rt
    }

    /// Leaves unsaved notes in the form of the company behind `row`.
    fn type_company_notes(rt: &mut rune::Runtime<State>, row: &str, text: &str) {
        tap(rt, row);
        tap(rt, "company-more");
        type_into(rt, "company-notes", text);
    }

    fn ask_to_close(rt: &mut rune::Runtime<State>) {
        rt.update(|s, tx| {
            crate::ui::window::request_close(s, tx);
        });
        rt.frame(0.2);
        settle(rt);
    }

    fn app_closed() -> bool {
        let closed = crate::ui::window::close_accepted();
        crate::ui::window::reset_close_accepted();
        closed
    }

    fn element_shown(rt: &rune::Runtime<State>, key: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(key))
    }

    fn company_prompt(rt: &rune::Runtime<State>) -> bool {
        element_shown(rt, "company-close-dialog")
    }

    #[test]
    fn closing_the_app_asks_about_the_company_form_on_screen() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = closable_companies_page();
        type_company_notes(&mut rt, COMPANY, "Call on Monday");

        for escape in [false, true] {
            ask_to_close(&mut rt);
            assert!(company_prompt(&rt));
            if escape {
                rt.key(Key::Escape.into());
                settle(&mut rt);
            } else {
                tap(&mut rt, "company-close-keep");
            }
            assert!(!company_prompt(&rt));
            assert!(!app_closed());
            assert!(rt.state.tasks.closing.is_none());
            assert!(company_form_open(&rt));
            assert_eq!(rt.state.companies.notes.text, "Call on Monday");
        }

        ask_to_close(&mut rt);
        tap(&mut rt, "company-close-discard");
        assert!(app_closed());
        assert!(!company_form_open(&rt));
        assert!(rt.state.orgs.orgs["northwind-co"].data.notes.is_empty());
    }

    #[test]
    fn closing_the_app_shows_and_asks_about_every_kept_company_form() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = closable_companies_page();
        type_company_notes(&mut rt, COMPANY, "Northwind only");
        company_list_through_home(&mut rt);
        type_company_notes(&mut rt, "company-contoso", "Contoso only");
        company_list_through_home(&mut rt);
        tap(&mut rt, "company-add");
        type_into(&mut rt, "company-name", "Fabrikam");
        rt.update(|s, _| s.go_home());
        settle(&mut rt);

        ask_to_close(&mut rt);
        assert!(company_prompt(&rt) && company_form_open(&rt));
        assert_eq!(rt.state.companies.selected, None);
        assert_eq!(rt.state.companies.name.text, "Fabrikam");
        tap(&mut rt, "company-close-discard");
        assert!(company_prompt(&rt) && company_form_open(&rt));
        assert_eq!(rt.state.companies.selected.as_deref(), Some("contoso"));
        assert_eq!(rt.state.companies.notes.text, "Contoso only");
        tap(&mut rt, "company-close-keep");
        assert!(!company_prompt(&rt));
        assert!(!app_closed());
        assert_eq!(rt.state.companies.notes.text, "Contoso only");

        ask_to_close(&mut rt);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("contoso"));
        tap(&mut rt, "company-close-discard");
        assert!(company_prompt(&rt) && company_form_open(&rt));
        assert_eq!(rt.state.companies.selected.as_deref(), Some("northwind-co"));
        assert_eq!(rt.state.companies.notes.text, "Northwind only");
        tap(&mut rt, "company-close-discard");
        assert!(app_closed());
        assert_eq!(rt.state.orgs.orgs.len(), 2);
    }

    #[test]
    fn unchanged_cancelled_and_saved_company_forms_do_not_hold_up_a_close() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = closable_companies_page();
        tap(&mut rt, "company-add");
        ask_to_close(&mut rt);
        assert!(app_closed());

        type_into(&mut rt, "company-name", "Fabrikam");
        tap(&mut rt, "company-cancel");
        ask_to_close(&mut rt);
        assert!(app_closed());

        type_company_notes(&mut rt, COMPANY, "Call on Monday");
        tap(&mut rt, "company-save");
        finish_company_save(&mut rt);
        ask_to_close(&mut rt);
        assert!(app_closed());
        assert!(!company_prompt(&rt));
    }

    #[test]
    fn closing_waits_for_a_company_save_and_asks_if_it_fails() {
        use crate::ui::{Event, edit_worker::Completion};
        for fails in [false, true] {
            let _scoped = crate::test_paths::scoped();
            let mut rt = closable_companies_page();
            type_company_notes(&mut rt, COMPANY, "Call on Monday");
            rt.poll = None;
            tap(&mut rt, "company-save");
            assert!(rt.state.edit_busy);
            ask_to_close(&mut rt);
            assert!(!company_prompt(&rt));
            assert!(!app_closed());

            if fails {
                rt.update(|s, _| {
                    while s.edit_busy {
                        let wait = std::time::Duration::from_secs(5);
                        let event = match s.events_rx.recv_timeout(wait).unwrap() {
                            Event::Edited(_) => {
                                Event::Edited(Completion::Org(Err("Could not save.".into())))
                            }
                            other => other,
                        };
                        s.apply_event(event);
                    }
                });
            } else {
                finish_company_save(&mut rt);
            }
            rt.poll = Some(crate::ui::poll);
            rt.frame(0.2);
            settle(&mut rt);
            assert_eq!(app_closed(), !fails);
            assert_eq!(company_prompt(&rt), fails);
            assert_eq!(company_form_open(&rt), fails);
            if fails {
                assert_eq!(rt.state.companies.notes.text, "Call on Monday");
            }
        }
    }

    #[test]
    fn installing_asks_about_company_text_and_an_automatic_install_waits() {
        use std::{sync::mpsc, time::Duration};
        let _scoped = crate::test_paths::scoped();
        let mut rt = closable_companies_page();
        type_company_notes(&mut rt, COMPANY, "Call on Monday");
        rt.update(|s, _| s.go_home());
        settle(&mut rt);

        let (answer, admitted) = mpsc::channel();
        rt.update(|s, _| s.apply_event(crate::ui::Event::InstallAsked(answer)));
        settle(&mut rt);
        assert_eq!(admitted.try_recv(), Ok(false));
        assert!(!company_prompt(&rt));
        assert!(rt.state.page() == crate::ui::nav::Page::Home);

        for discard in [false, true] {
            let (started, installer) = mpsc::channel();
            rt.update(|s, _| {
                let _ = s.install_update_with(move |_| {
                    let _ = started.send(());
                    Err("Stand-in installer".into())
                });
            });
            settle(&mut rt);
            assert!(company_prompt(&rt) && company_form_open(&rt));
            assert_eq!(rt.state.companies.notes.text, "Call on Monday");
            assert_eq!(installer.try_recv(), Err(mpsc::TryRecvError::Empty));
            assert!(!rt.state.updates.applying);
            let key = if discard {
                "company-close-discard"
            } else {
                "company-close-keep"
            };
            tap(&mut rt, key);
            let ran = installer.recv_timeout(Duration::from_secs(5));
            if discard {
                assert_eq!(ran, Ok(()));
            } else {
                assert_eq!(ran, Err(mpsc::RecvTimeoutError::Disconnected));
                assert_eq!(rt.state.companies.notes.text, "Call on Monday");
            }
        }
        assert!(!app_closed());
    }

    #[test]
    fn the_company_form_cannot_be_typed_in_while_an_update_installs() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = closable_companies_page();
        type_company_notes(&mut rt, COMPANY, "Call on Monday");
        rt.update(|s, _| s.updates.applying = true);
        for key in ["company-name", "company-notes", "company-aliases"] {
            tap(&mut rt, key);
            rt.paste("later");
            settle(&mut rt);
        }
        assert_eq!(rt.state.companies.name.text, "Northwind Co");
        assert_eq!(rt.state.companies.notes.text, "Call on Monday");
        assert!(rt.state.companies.aliases.text.is_empty());
    }

    #[test]
    fn text_for_a_deleted_or_merged_company_does_not_block_closing() {
        let _scoped = crate::test_paths::scoped();
        for merged in [true, false] {
            let mut rt = closable_companies_page();
            let gone = if merged { "northwind-co" } else { "contoso" };
            type_company_notes(&mut rt, &format!("company-{gone}"), "Old company");
            rt.update(|s, _| s.go_home());
            settle(&mut rt);
            rt.update(|s, _| {
                let store = &s.tasks.store;
                if merged {
                    store.merge_orgs(gone, "contoso").unwrap();
                } else {
                    store.update_org(gone, |org| org.archived = true).unwrap();
                }
                s.orgs = store.orgs_snapshot().unwrap();
            });
            ask_to_close(&mut rt);
            assert!(app_closed(), "{merged}");
            assert!(!company_prompt(&rt));
        }
    }

    #[test]
    fn closing_can_be_answered_after_a_read_error_or_with_people_off() {
        let _scoped = crate::test_paths::scoped();
        for people in [true, false] {
            let mut rt = closable_companies_page();
            type_company_notes(&mut rt, COMPANY, "Call on Monday");
            rt.update(|s, _| {
                s.go_home();
                s.config.features.people = people;
                s.companies.org_read_error = true;
            });
            settle(&mut rt);
            for answer in ["company-close-keep", "company-close-discard"] {
                ask_to_close(&mut rt);
                assert!(company_prompt(&rt), "{people} {answer}");
                assert_eq!(company_form_open(&rt), people);
                tap(&mut rt, answer);
                assert!(!company_prompt(&rt), "{people} {answer}");
                assert_eq!(app_closed(), answer == "company-close-discard");
            }
        }
    }

    #[test]
    fn closing_asks_about_notes_a_company_and_a_new_task_one_at_a_time() {
        use crate::ui::{meeting::personal::Editor, tasks::Panel};
        let _scoped = crate::test_paths::scoped();
        let folder = tempfile::tempdir().unwrap();
        let mut rt = closable_companies_page();
        type_company_notes(&mut rt, COMPANY, "Call on Monday");
        let path = folder.path().to_path_buf();
        rt.update(|s, _| {
            s.config.features.tasks = true;
            s.personal = Editor::unsaved_for_test(path, "Ask Northwind");
            s.open_add();
            s.tasks.inputs.title = rune::TextEdit::new("Call Contoso");
        });
        settle(&mut rt);

        ask_to_close(&mut rt);
        assert!(element_shown(&rt, "personal-discard"));
        assert!(!company_prompt(&rt));
        tap(&mut rt, "personal-discard");
        assert!(company_prompt(&rt));
        assert!(!element_shown(&rt, "add-close-dialog"));
        tap(&mut rt, "company-close-keep");
        assert!(!app_closed());
        assert_eq!(rt.state.companies.notes.text, "Call on Monday");
        assert_eq!(rt.state.tasks.panel, Some(Panel::Add));

        ask_to_close(&mut rt);
        tap(&mut rt, "company-close-discard");
        assert!(!company_prompt(&rt));
        assert!(element_shown(&rt, "add-close-dialog"));
        assert!(!app_closed());
        tap(&mut rt, "add-close-keep");
        assert!(!app_closed());
        assert_eq!(rt.state.tasks.inputs.title.text, "Call Contoso");
        ask_to_close(&mut rt);
        tap(&mut rt, "add-close-discard");
        assert!(app_closed());
    }

    #[test]
    fn settings_back_returns_to_projects_an_open_project_and_chats() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::{nav::Page, project_workspace::ProjectTab};
        let mut state = home_state(solo_meeting());
        state.config.features.projects = true;
        state.tasks.projects = state.tasks.store.add_project("Northwind").unwrap();
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        let id = core::areas::project_id("Northwind");
        state.open_project_detail(Some(id.clone()));
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);
        tap(&mut rt, "project-tab-decisions");
        settings_and_back(&mut rt);
        assert!(rt.state.page() == Page::ProjectDetail);
        assert_eq!(rt.state.hub.project_id.as_ref(), Some(&id));
        assert_eq!(rt.state.project_workspace.tab, ProjectTab::Decisions);

        rt.update(|s, _| s.open_projects());
        settle(&mut rt);
        settings_and_back(&mut rt);
        assert!(rt.state.page() == Page::Projects);

        rt.update(|s, _| s.open_chats(None));
        settle(&mut rt);
        settings_and_back(&mut rt);
        assert!(rt.state.page() == Page::Chats);
    }

    #[test]
    fn project_meeting_back_restores_each_tab_and_respects_disabled_projects() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::{nav::Page, project_workspace::ProjectTab};
        let mut state = home_state(solo_meeting());
        state.config.features.projects = true;
        let name = "Invented orchard";
        state.tasks.projects = state.tasks.store.add_project(name).unwrap();
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        let id = core::areas::project_id(name);
        state
            .nav
            .meeting_project
            .insert(state.meetings[0].id.clone(), name.into());
        state.meetings[0]
            .summary
            .to_settle
            .push(serde_json::from_value(serde_json::json!({"question":"Pick a date?"})).unwrap());
        state.open_project_detail(Some(id.clone()));
        let mut rt = render_home(state, 1320.0);
        for (tab, row) in [
            (ProjectTab::Meetings, "project-meeting-1793955600000-1"),
            (ProjectTab::Decisions, "project-open-0"),
        ] {
            rt.update(|s, _| s.project_workspace.tab = tab);
            settle(&mut rt);
            tap(&mut rt, row);
            tap(&mut rt, "meeting-back");
            assert!(rt.state.page() == Page::ProjectDetail);
            assert_eq!(rt.state.hub.project_id.as_ref(), Some(&id));
            assert_eq!(rt.state.project_workspace.tab, tab);
        }
        tap(&mut rt, "project-open-0");
        rt.update(|s, _| s.config.features.projects = false);
        tap(&mut rt, "meeting-back");
        assert!(rt.state.page() == Page::Meetings);
    }

    #[test]
    fn ask_draft_survives_meetings_companies_and_back_navigation() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::{ask_settings::QuestionOwner, nav::Page, project_workspace::ProjectTab};
        let assert_valid_caret = |edit: &rune::TextEdit| {
            assert!(edit.anchor <= edit.text.len());
            assert!(edit.focus <= edit.text.len());
            assert!(edit.text.is_char_boundary(edit.anchor));
            assert!(edit.text.is_char_boundary(edit.focus));
            let (start, end) = edit.range();
            assert!(start <= end && end <= edit.text.len());
            assert!(edit.text.is_char_boundary(start));
            assert!(edit.text.is_char_boundary(end));
        };

        let mut state = home_state(trio_meetings());
        state.config.features.projects = true;
        state.config.features.people = true;
        state.config.features.daily_check = true;
        state.config.features.memory = true;
        let now = chrono::Local::now();
        state.meetings[0].started = Some(now);
        let first_id = state.meetings[0].id.clone();
        let second_id = state.meetings[1].id.clone();

        state.tasks.projects = state.tasks.store.add_project("Northwind").unwrap();
        state.tasks.projects = state.tasks.store.add_project("Contoso").unwrap();
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        let northwind = core::areas::project_id("Northwind");
        let contoso = core::areas::project_id("Contoso");
        state
            .nav
            .meeting_project
            .insert(first_id.clone(), "Northwind".into());
        state
            .tasks
            .store
            .update_org("northwind-co", |org| org.name = "Northwind Co".into())
            .unwrap();
        state.orgs = state.tasks.store.orgs_snapshot().unwrap();

        state.go_home();
        let mut rt = render_home(state, 1320.0);
        settle(&mut rt);

        let shared_draft = "Northwind \u{2014} open risks?";
        rt.update(|s, _| {
            s.question = rune::TextEdit::new(shared_draft);
            s.question.set_selection(0, "Northwind".len());
        });
        let home_row = format!("home-today-{first_id}");
        tap(&mut rt, &home_row);
        assert_eq!(rt.state.selected.as_deref(), Some(first_id.as_str()));
        assert!(rt.state.question.text.is_empty());
        assert_valid_caret(&rt.state.question);

        let first_draft = "First meeting question";
        rt.update(|s, _| s.question = rune::TextEdit::new(first_draft));

        tap(&mut rt, "meeting-back");
        assert!(rt.state.page() == Page::Home);
        assert_eq!(rt.state.question.text, shared_draft);
        assert_valid_caret(&rt.state.question);

        rt.update(|s, tx| s.select(&first_id, tx));
        assert_eq!(rt.state.question.text, first_draft);
        assert_valid_caret(&rt.state.question);
        rt.update(|s, tx| {
            s.question.set_selection(0, "First".len());
            s.select(&first_id, tx);
        });
        assert_eq!(rt.state.question.text, first_draft);
        assert_eq!(rt.state.question.range(), (0, "First".len()));

        let second_draft = "Second meeting \u{2014} budget?";
        rt.update(|s, tx| s.select(&second_id, tx));
        assert!(rt.state.question.text.is_empty());
        rt.update(|s, _| {
            s.question = rune::TextEdit::new(second_draft);
            s.question.set_selection(0, second_draft.len());
        });
        rt.update(|s, tx| s.select(&first_id, tx));
        assert_eq!(rt.state.question.text, first_draft);
        assert_valid_caret(&rt.state.question);
        rt.update(|s, tx| s.select(&second_id, tx));
        assert_eq!(rt.state.question.text, second_draft);
        assert_valid_caret(&rt.state.question);

        rt.update(|s, _| {
            s.open_project_detail(Some(northwind.clone()));
            s.project_workspace.tab = ProjectTab::Meetings;
        });
        settle(&mut rt);
        assert_eq!(rt.state.question.text, shared_draft);
        rt.update(|s, _| s.open_project_detail(Some(contoso.clone())));
        assert_eq!(rt.state.question.text, shared_draft);
        rt.update(|s, _| {
            s.open_project_detail(Some(northwind.clone()));
            s.project_workspace.tab = ProjectTab::Meetings;
        });
        settle(&mut rt);
        let project_row = format!("project-meeting-{first_id}");
        tap(&mut rt, &project_row);
        assert_eq!(rt.state.selected.as_deref(), Some(first_id.as_str()));
        assert_eq!(rt.state.question.text, first_draft);
        assert_valid_caret(&rt.state.question);
        tap(&mut rt, "meeting-back");
        assert!(rt.state.page() == Page::ProjectDetail);
        assert_eq!(rt.state.hub.project_id.as_ref(), Some(&northwind));
        assert_eq!(rt.state.question.text, shared_draft);
        assert_valid_caret(&rt.state.question);

        let company_draft = "Company renewal terms?";
        rt.update(|s, tx| s.select(&first_id, tx));
        assert_eq!(rt.state.question.text, first_draft);
        rt.update(|s, _| s.open_company(Some("northwind-co".into())));
        assert!(rt.state.companies.open);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("northwind-co"));
        assert!(rt.state.question.text.is_empty());
        rt.update(|s, _| s.question = rune::TextEdit::new(company_draft));
        rt.update(|s, tx| s.select(&first_id, tx));
        assert_eq!(rt.state.question.text, first_draft);
        assert_valid_caret(&rt.state.question);
        rt.update(|s, _| s.open_company(Some("northwind-co".into())));
        assert_eq!(rt.state.question.text, company_draft);
        assert_valid_caret(&rt.state.question);

        rt.update(|s, _| {
            s.question = rune::TextEdit::new("   ");
            s.go_home();
        });
        assert_eq!(rt.state.question.text, shared_draft);
        assert!(
            !rt.state
                .ask_settings
                .question_drafts
                .contains_key(&QuestionOwner::Company("northwind-co".into()))
        );
    }

    #[test]
    fn sending_in_a_meeting_clears_only_that_meetings_ask_draft() {
        let _scoped = crate::test_paths::scoped();
        use crate::ui::ask_settings::QuestionOwner;

        let mut state = home_state(trio_meetings());
        let first_id = state.meetings[0].id.clone();
        let second_id = state.meetings[1].id.clone();
        let mut local = core::provider::Settings::local();
        local.enabled = true;
        local.base_url = "http://127.0.0.1:1/v1".into();
        state.ask_settings.connection.settings = local;

        state.go_home();
        state.question = rune::TextEdit::new("Home follow-up");
        let mut tx = rune::Tx::default();
        state.select(&first_id, &mut tx);
        state.question = rune::TextEdit::new("First meeting send");
        state.select(&second_id, &mut tx);
        state.question = rune::TextEdit::new("Second meeting draft");

        state.select(&first_id, &mut tx);
        assert_eq!(state.question.text, "First meeting send");
        assert_eq!(state.ask_key(), first_id);
        state.send("First meeting send");
        assert!(state.question.text.is_empty());
        assert!(
            !state
                .ask_settings
                .question_drafts
                .contains_key(&QuestionOwner::Meeting(first_id.clone()))
        );
        if let Some(run) = state.asks.remove(&first_id) {
            run.cancel.stop();
        }

        state.go_home();
        assert_eq!(state.question.text, "Home follow-up");
        assert_eq!(state.ask_key(), core::ALL_KEY);
        assert_eq!(
            state
                .ask_settings
                .question_drafts
                .get(&QuestionOwner::Meeting(second_id))
                .map(String::as_str),
            Some("Second meeting draft")
        );
    }

    #[test]
    fn back_to_notes_returns_focus_to_the_opening_row() {
        assert_notes_focus_returns(|rt| tap(rt, "meeting-back"));
    }

    fn tap(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        press_at(rt, x, y);
    }

    fn press_at(rt: &mut rune::Runtime<State>, x: f32, y: f32) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    /// Opens the Filter menu and presses one of its rows.
    fn pick_filter(rt: &mut rune::Runtime<State>, key: &str) {
        tap(rt, "meetings-filter");
        tap(rt, key);
        assert!(rt.state.more_menu.is_none());
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        rt.settle_all();
        rt.frame(0.0);
        for _ in 0..200 {
            if !rt.elements().iter().any(|e| e.exiting) {
                break;
            }
            rt.frame(0.05);
        }
        rt.settle_all();
        rt.frame(0.0);
    }

    fn key(rt: &mut rune::Runtime<State>, key: Key) {
        rt.key(rune::KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
    }

    #[test]
    fn title_row_names_the_page_without_a_count_or_short_tab() {
        let elements = title_snapshot(trio_meetings(), "");
        let under = under(&elements);
        assert!(under.iter().any(|e| e.text.as_deref() == Some("Notes")));
        assert!(under.iter().all(|e| e.text.as_deref() != Some("3")));
        assert!(
            elements
                .iter()
                .all(|e| e.text.as_deref() != Some("Short recordings"))
        );
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("filter-short-recordings"))
        );
    }

    #[test]
    fn notes_menus_and_filter_reset_use_destination_copy() {
        crate::test_paths::isolate();
        let mut state = home_state(solo_meeting());
        state.enable_delete_for_tests();
        state.config.features.other_devices = true;
        let mut rt = render_home(state, 1334.0);
        let element = |rt: &rune::Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };

        tap(&mut rt, "meetings-filter");
        assert_eq!(
            element(&rt, "meetings-filter-all").label.as_deref(),
            Some("Clear filters")
        );
        tap(&mut rt, "meetings-filter-all");
        tap(&mut rt, "meetings-title-more");
        assert_eq!(
            element(&rt, "meetings-open-deleted").label.as_deref(),
            Some("Deleted notes")
        );
        tap(&mut rt, "meetings-open-short");
        assert_eq!(
            element(&rt, "filter-clear").text.as_deref(),
            Some("Show all notes")
        );
        rt.update(|s, _| s.set_filter(Filter::Peers));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            element(&rt, "filter-clear").text.as_deref(),
            Some("Show all notes")
        );
    }

    #[test]
    fn title_menu_opens_the_deleted_list() {
        let mut state = home_state(solo_meeting());
        // The row keeps the capability gate (old: at the button).
        state.enable_delete_for_tests();
        let mut rt = render_home(state, 1334.0);
        tap(&mut rt, "meetings-title-more");
        assert!(
            rt.find("meetings-open-deleted").is_some(),
            "pressing the title More button exposes Deleted notes"
        );
        tap(&mut rt, "meetings-open-deleted");
        assert!(
            rt.find("deleted-close").is_some(),
            "selecting it opens the same deleted list the old quiet button did"
        );
    }

    #[test]
    fn title_menu_keeps_a_short_recordings_entry() {
        let mut rt = render_home(home_state(solo_meeting()), 1334.0);
        tap(&mut rt, "meetings-title-more");
        assert!(
            rt.find("meetings-open-short").is_some(),
            "the removed tab survives as a menu row, not a tab"
        );
        tap(&mut rt, "meetings-open-short");
        assert!(
            rt.state.filter == Filter::Short,
            "selecting it opens the archived short-recordings list"
        );
        assert!(
            rt.find("meetings-title-row").is_none(),
            "the short-recordings list replaces the home list"
        );
    }

    /// Without the delete capability the gated row has nothing to show.
    #[cfg(target_os = "linux")]
    #[test]
    fn delete_stays_gated_without_the_fixture_flag() {
        assert!(!State::new().delete_available());
    }

    #[test]
    fn rows_keep_their_more_menu_and_show_the_project() {
        let mut state = home_state(solo_meeting());
        state.config.features.projects = true;
        state.areas.meeting_projects.insert(
            "1793955600000-1".into(),
            super::super::project::MeetingProject {
                name: Some("Invented Atlas".into()),
                confirmed: true,
            },
        );
        let elements = render_home(state, 1334.0).elements();
        // The row More menu stays (old and new key).
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some("more-row-1793955600000-1-button"))
        );
        assert!(
            elements
                .iter()
                .any(|e| { e.text.as_deref() == Some("Invented Atlas") })
        );
        assert!(
            elements
                .iter()
                .all(|e| e.text.as_deref() != Some("Add to project"))
        );
    }

    #[test]
    fn title_row_holds_search_and_filter_above_the_view_control() {
        for width in [1334.0, 390.0] {
            let mut rt = render_home(home_state(solo_meeting()), width);
            settle(&mut rt);
            let elements = rt.elements();
            for (bar, keys) in [
                (
                    "meetings-title-row",
                    ["search", "meetings-filter", "meetings-title-more"],
                ),
                (
                    "meetings-toolbar",
                    [
                        "meetings-view-all",
                        "meetings-view-mine",
                        "meetings-view-with-others",
                    ],
                ),
            ] {
                let bar = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(bar))
                    .unwrap_or_else(|| panic!("missing {bar}"));
                let prefix = format!("{}/", bar.path);
                let mut right = bar.rect[0];
                for key in keys {
                    let control = elements
                        .iter()
                        .find(|e| e.path.starts_with(&prefix) && e.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("{key} at {width}"));
                    assert!(control.rect[0] >= right - 0.5, "{key} overlaps at {width}");
                    right = control.rect[0] + control.rect[2];
                }
                assert!(right <= bar.rect[0] + bar.rect[2] + 0.5, "{width}");
            }
            for key in ["meetings-view-with-tasks", "meetings-view-with-decisions"] {
                assert!(rt.find(key).is_none(), "{key} is in the Filter menu");
            }
            tap(&mut rt, "meetings-filter");
            for key in ["meetings-view-with-tasks", "meetings-view-with-decisions"] {
                assert!(rt.find(key).is_some(), "{key} is in the Filter menu");
            }
        }
    }

    #[test]
    fn toolbar_click_leaves_the_list_keys_live() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 1334.0);
        tap(&mut rt, "meetings-view-mine");
        assert!(rt.state.meetings_view == MeetingsView::Mine);
        key(&mut rt, Key::Down);
        assert_eq!(rt.state.cursor, 1);
        key(&mut rt, Key::Enter);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
    }

    fn blocked_listener_state() -> State {
        let mut state = home_state(trio_meetings());
        crate::ui::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: false,
                preparing: true,
                error: None,
            }),
            None,
        );
        state
    }

    #[test]
    fn the_title_bar_holds_the_one_new_note_button() {
        use super::super::nav::TITLEBAR_NEW_MEETING;
        crate::test_paths::isolate();
        for width in [1320.0, 390.0] {
            let mut rt = render_home(blocked_listener_state(), width);
            settle(&mut rt);
            let named = |rt: &rune::Runtime<State>| {
                rt.elements()
                    .into_iter()
                    .filter(|e| e.role == "button")
                    .filter(|e| {
                        e.label
                            .as_deref()
                            .is_some_and(|label| label.starts_with("New note"))
                    })
                    .map(|e| e.key)
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                named(&rt),
                [Some(TITLEBAR_NEW_MEETING.to_string())],
                "{width}"
            );
            tap(&mut rt, TITLEBAR_NEW_MEETING);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| { e.text.as_deref() == Some("Checking the meeting listener") })
            );
            assert!(!rt.state.hex_record_busy() && !rt.state.on_live());
        }
    }

    #[cfg(windows)]
    #[test]
    fn title_more_requests_unknown_hex_status_for_annotations() {
        crate::test_paths::isolate();
        let mut state = home_state(trio_meetings());
        state.config.features.annotations = true;
        state.hex.status = None;
        let mut rt = render_home(state, 1320.0);
        assert!(!rt.state.hex.settings_status_pending);
        tap(&mut rt, "meetings-title-more");
        assert!(rt.state.hex.settings_status_pending);
        assert!(rt.find("meetings-mark-screen").is_none());
    }

    fn title_row(rt: &rune::Runtime<State>) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("meetings-mark-screen"))
            .expect("mark the screen row")
    }

    #[test]
    fn title_more_stops_a_recording_and_shows_saving() {
        crate::test_paths::isolate();
        for width in [1280.0, 390.0] {
            for dark in [false, true] {
                let mut state = home_state(trio_meetings());
                state.config.features.annotations = true;
                state.annotation_capture_fixture(Some(42_000));
                let mut rt = render_home(state, width);
                rt.set_system_dark(dark);
                tap(&mut rt, "meetings-title-more");
                let stop = title_row(&rt);
                assert_eq!(stop.label.as_deref(), Some("Stop marking the screen"));
                assert!(!stop.disabled);
                assert!(stop.rect[0] >= 0.0 && stop.rect[0] + stop.rect[2] <= width);
                tap(&mut rt, "meetings-mark-screen");
                assert!(rt.state.more_menu.is_none());
                assert_eq!(rt.state.annotation_capture_requests(), [true]);

                rt.update(|s, _| s.annotation_capture_fixture(None));
                tap(&mut rt, "meetings-title-more");
                let saving = title_row(&rt);
                assert_eq!(saving.label.as_deref(), Some("Saving the pictures…"));
                assert!(saving.disabled);
            }
        }
    }

    #[test]
    fn title_more_mark_the_screen_annotation() {
        crate::test_paths::isolate();
        let mut state = home_state(trio_meetings());
        state.config.features.annotations = true;
        state.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        state.annotation_recording_available(true);
        let mut rt = render_home(state, 1320.0);
        tap(&mut rt, "meetings-title-more");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Mark the screen"))
        );
        assert!(!rt.state.annotation_record_busy());
        tap(&mut rt, "meetings-mark-screen");
        assert!(rt.state.more_menu.is_none());
        assert!(rt.state.annotation_record_busy());
        tap(&mut rt, "meetings-title-more");
        let starting = title_row(&rt);
        assert!(starting.disabled);
        assert_eq!(starting.label.as_deref(), Some("Mark the screen"));
        let error = "Hex could not start recording.";
        rt.update(|s, _| {
            s.apply_event(crate::ui::Event::Annotations(
                crate::ui::annotations::Msg::Recording(Err(error.into())),
            ));
        });
        assert!(!rt.state.annotation_record_busy());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("notice-dismiss").is_some());
        let [_, strip, _, height] = super::super::widgets::notice_bounds(&rt);
        let page = rt.presented("list-scroll").unwrap().0[1];
        assert!((page - strip - height - 12.0).abs() < 0.1);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(error))
        );
        rt.update(|s, _| {
            use crate::ui::{Event, annotations::Msg};
            s.apply_event(Event::Annotations(Msg::Recording(Ok(()))));
            assert!(s.notice.is_none());

            s.apply_event(Event::Annotations(Msg::Recording(Err(error.into()))));
            s.notice = Some("Import failed".into());
            s.apply_event(Event::Annotations(Msg::Recording(Ok(()))));
            assert_eq!(s.notice.as_deref(), Some("Import failed"));
        });
    }

    #[test]
    fn ctrl_n_on_notes_reports_the_listener_block() {
        crate::test_paths::isolate();
        let mut rt = render_home(blocked_listener_state(), 1320.0);
        chord(&mut rt, 'n', false);
        assert!(rt.state.more_menu.is_none());
        assert_eq!(
            rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
            Some("Checking the meeting listener")
        );
        assert!(!rt.state.hex_record_busy() && !rt.state.on_live());
    }

    #[test]
    fn new_note_closes_an_open_menu_and_reports_the_block() {
        use super::super::nav::TITLEBAR_NEW_MEETING;
        crate::test_paths::isolate();
        for (trigger, menu) in [
            ("meetings-title-more", TITLE_MENU),
            ("meetings-filter", FILTER_MENU),
        ] {
            let mut rt = render_home(blocked_listener_state(), 1320.0);
            tap(&mut rt, trigger);
            assert_eq!(rt.state.more_menu.as_deref(), Some(menu));
            assert!(rt.find(&format!("{menu}-menu")).is_some());
            let blocked = |rt: &rune::Runtime<State>| {
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Checking the meeting listener"))
            };
            tap(&mut rt, TITLEBAR_NEW_MEETING);
            if !blocked(&rt) {
                tap(&mut rt, TITLEBAR_NEW_MEETING);
            }
            assert!(blocked(&rt));
            assert!(rt.state.more_menu.is_none());
            assert!(rt.find(&format!("{menu}-menu")).is_none());
            assert!(!rt.state.hex_record_busy() && !rt.state.on_live());
        }
    }

    #[test]
    fn toolbar_filter_keeps_enter_for_its_menu() {
        let mut rt = render_home(home_state(trio_meetings()), 1334.0);
        rt.update(|_, tx| tx.focus("meetings-filter", true));
        key(&mut rt, Key::Enter);
        assert_eq!(rt.state.more_menu.as_deref(), Some(FILTER_MENU));
        assert!(rt.state.selected.is_none());
    }

    #[test]
    fn with_empty_search_down_shows_the_cursor() {
        let mut rt = render_home(home_state(trio_meetings()), 1334.0);
        tap(&mut rt, "search");
        assert!(rt.state.search.focused);
        key(&mut rt, Key::Down);
        assert_eq!(rt.state.cursor, 1);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meeting-1793955600000-2"))
            .expect("second row");
        // The cursor fills the row's card: the title's row sits inside it.
        let top = row.path.rsplit_once('/').unwrap().0;
        let card = top.rsplit_once('/').unwrap().0;
        assert!(elements.iter().find(|e| e.path == card).unwrap().fill != rune::Color::TRANSPARENT);
    }

    #[test]
    fn meeting_hover_tracks_the_same_row_through_a_list_refresh() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(solo_meeting()), 1334.0);
        let original = "1793955600000-1";
        let inserted = "1793955600000-2";
        let (x, y) = rt.find(&format!("meeting-{original}")).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.hovered_meeting.as_deref(), Some(original));

        rt.update(|s, _| {
            s.meetings.push(synthetic_meeting(inserted, "New meeting"));
            s.refresh_list();
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.0);
        assert_eq!(rt.state.hovered_meeting.as_deref(), Some(original));

        // The next refresh puts a different meeting under the stationary pointer.
        rt.update(|s, _| {
            s.meetings.swap(0, 1);
            s.refresh_list();
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.0);
        assert_eq!(rt.state.hovered_meeting.as_deref(), Some(inserted));

        rt.update(|s, _| {
            s.meetings.remove(0);
            s.refresh_list();
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.0);
        assert_eq!(rt.state.hovered_meeting.as_deref(), Some(original));
        rt.pointer_leave();
        rt.frame(0.0);
        assert!(rt.state.hovered_meeting.is_none());
    }

    #[test]
    fn hovered_meeting_row_uses_the_approved_card_treatment() {
        let mut rt = render_home(home_state(solo_meeting()), 1334.0);
        let key = "meeting-1793955600000-1";
        let (x, y) = rt.find(key).expect("meeting row");
        rt.pointer_move(x, y);
        rt.frame(0.2);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.hovered_meeting.as_deref(), Some("1793955600000-1"));
        let p = super::super::theme::palette(true);
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .expect("meeting row element");
        let top = row.path.rsplit_once('/').unwrap().0;
        let card = top.rsplit_once('/').unwrap().0;
        let card = elements.iter().find(|e| e.path == card).expect("row card");
        assert_eq!(card.fill, p.card);
        assert!(include_str!("list.rs").contains(".shadow(1.0, 2.0, p.shadow)"));
    }

    #[test]
    fn with_no_meetings_shows_the_first_recording_hint() {
        crate::test_paths::isolate();
        let rt = render_home(home_state(Vec::new()), 1334.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("No meetings yet"))
        );
        assert!(elements.iter().any(|e| {
            e.text.as_deref()
                == Some(
                    "Choose New note to start a recording. It will appear here when it is ready.",
                )
        }));
        assert!(rt.find("meetings-clear-search").is_none());
    }

    #[test]
    fn an_unread_list_never_claims_to_be_empty() {
        let shows = |rt: &rune::Runtime<State>, text: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(text))
        };
        let mut loading = home_state(Vec::new());
        loading.launch_preview = Some(1);
        let rt = render_home(loading, 1334.0);
        assert!(shows(&rt, "Loading your notes..."));
        assert!(!shows(&rt, "No meetings yet"));

        let mut failed = home_state(Vec::new());
        failed.scan_errors = vec!["Synthetic catalog read error".into()];
        let mut rt = render_home(failed, 1334.0);
        assert!(shows(&rt, "Could not read your notes"));
        assert!(!shows(&rt, "No meetings yet"));
        assert!(rt.find("meetings-read-again").is_some());

        rt.update(|s, _| s.scan_errors.clear());
        settle(&mut rt);
        assert!(shows(&rt, "No meetings yet"));
    }

    fn chord(rt: &mut rune::Runtime<State>, letter: char, shift: bool) {
        rt.key(rune::KeyEvent {
            key: Key::Command(letter),
            mods: rune::Mods {
                ctrl: true,
                shift,
                ..rune::Mods::default()
            },
        });
        settle(rt);
    }

    #[test]
    fn ctrl_shift_c_preserves_the_clipboard_without_a_summary_body() {
        let _scoped = crate::test_paths::scoped();
        for title in ["", "Invented blueberry standup"] {
            let mut meeting = synthetic_meeting("1793955600000-1", title);
            meeting.summary_raw = r#"{"schema":1}"#.into();
            meeting.minutes = Some(12);
            meeting.summary.kind = "Standup".into();
            meeting.summary.people.push("Avery".into());
            if !title.is_empty() {
                meeting.summary.context.push("  ".into());
            }
            let (mut rt, clipboard) = list_with_clipboard(home_state(vec![meeting]));
            rt.update(|_, tx| tx.copy("Keep this".to_string()));
            settle(&mut rt);
            assert_eq!(
                clipboard.text().as_deref().map(String::as_str),
                Some("Keep this")
            );
            key(&mut rt, Key::Down);
            chord(&mut rt, 'c', true);
            assert_eq!(
                clipboard.text().as_deref().map(String::as_str),
                Some("Keep this")
            );
            assert_eq!(
                rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
                Some("No summary to copy")
            );
            assert_eq!(
                rt.state.toast_kind(),
                super::super::more::ToastKind::Problem
            );
        }
    }

    #[test]
    fn copy_summary_menu_requires_a_summary_body() {
        let _scoped = crate::test_paths::scoped();
        for enabled in [false, true] {
            let mut meetings = solo_meeting();
            if enabled {
                meetings[0].summary.verify.push("Confirm the date".into());
            }
            let mut rt = render_home(home_state(meetings), 1334.0);
            settle(&mut rt);
            tap(&mut rt, "more-row-1793955600000-1-button");
            settle(&mut rt);
            let elements = rt.elements();
            let item = elements
                .iter()
                .find(|e| e.label.as_deref() == Some("Copy summary"))
                .unwrap();
            assert_eq!(item.disabled, !enabled);
        }
    }

    #[test]
    fn ctrl_shift_c_copies_the_open_note_or_the_row_under_the_cursor() {
        let copied = |rt: &rune::Runtime<State>| rt.state.toast.clone().map(|(text, _)| text);
        let mut meetings = solo_meeting();
        meetings[0].summary.context.push("Plan the demo".into());
        let mut rt = render_home(home_state(meetings), 1334.0);
        chord(&mut rt, 'c', true);
        assert_eq!(copied(&rt), None, "no row is picked yet");

        key(&mut rt, Key::Down);
        chord(&mut rt, 'c', true);
        assert_eq!(copied(&rt).as_deref(), Some("Copied summary"));

        rt.update(|s, tx| {
            s.toast = None;
            s.open_cursor(tx);
        });
        settle(&mut rt);
        assert!(rt.state.selected.is_some());
        chord(&mut rt, 'c', true);
        assert_eq!(copied(&rt).as_deref(), Some("Copied summary"));
    }

    #[test]
    fn ctrl_shift_c_copies_the_focused_row_before_the_cursor() {
        let _scoped = crate::test_paths::scoped();
        let mut meetings = trio_meetings();
        for meeting in &mut meetings {
            meeting.summary.context.push("Review the demo".into());
        }
        let (mut rt, clipboard) = list_with_clipboard(home_state(meetings));
        key(&mut rt, Key::Down);
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-2");

        rt.update(|_, tx| tx.focus("meeting-1793955600000-2", true));
        settle(&mut rt);
        let target = "meeting-1793955600000-3";
        let is_focused = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(target) && e.focused)
        };
        for _ in 0..20 {
            key(&mut rt, Key::Tab);
            if is_focused(&rt) {
                break;
            }
        }
        assert!(is_focused(&rt), "Tab should reach the next meeting row");
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-2");

        chord(&mut rt, 'c', true);
        let copied = clipboard.text().expect("copied focused note");
        assert!(copied.contains("Review the demo"));
        assert!(copied.contains("Invented juniper retro"));
        assert!(!copied.contains("Invented clover review"));

        rt.update(|_, tx| tx.blur());
        settle(&mut rt);
        chord(&mut rt, 'c', true);
        let copied = clipboard.text().expect("copied cursor note");
        assert!(copied.contains("Invented clover review"));
        assert!(!copied.contains("Invented juniper retro"));
    }

    /// The notes list with its own clipboard, so a test sees exactly what Ctrl+Shift+C copied.
    fn list_with_clipboard(
        state: State,
    ) -> (rune::Runtime<State>, rune::clipboard::MemoryClipboard) {
        let clipboard = rune::clipboard::memory();
        let mut rt = render_home(state, 830.0);
        rt.use_clipboard(&clipboard);
        settle(&mut rt);
        (rt, clipboard)
    }

    fn cursor_key(rt: &rune::Runtime<State>) -> String {
        let row = rt.state.row_at(rt.state.cursor).unwrap();
        row.row_key(&rt.state.meetings)
    }

    /// Replaces the meetings before the list is rebuilt, as a background refresh does.
    fn replace_meetings(rt: &mut rune::Runtime<State>, meetings: Vec<Meeting>) {
        rt.update(|s, _| {
            s.meetings = meetings;
            s.refresh_list();
        });
        settle(rt);
    }

    #[test]
    fn row_added_above_keeps_the_cursor_on_its_note() {
        crate::test_paths::isolate();
        let (mut rt, clipboard) = list_with_clipboard(home_state(trio_meetings()));
        key(&mut rt, Key::Down);
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-2");

        let mut meetings = trio_meetings();
        meetings[1].summary.context = vec!["Approved the clover trial schedule.".into()];
        meetings.insert(0, synthetic_meeting("1793955600000-4", "Invented new call"));
        replace_meetings(&mut rt, meetings);
        assert_eq!(rt.state.cursor, 2);
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-2");
        assert!(rt.state.shows_cursor_at(2));

        chord(&mut rt, 'c', true);
        assert!(
            clipboard
                .text()
                .is_some_and(|text| text.contains("Invented clover review"))
        );
        key(&mut rt, Key::Enter);
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
    }

    #[test]
    fn row_added_above_an_unused_list_leaves_the_cursor_at_the_top() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 830.0);
        settle(&mut rt);
        let mut meetings = trio_meetings();
        meetings.insert(0, synthetic_meeting("1793955600000-4", "Invented new call"));
        replace_meetings(&mut rt, meetings);
        assert_eq!(rt.state.cursor, 0);
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-4");
    }

    #[test]
    fn row_removed_under_the_cursor_acts_on_nothing_until_the_next_move() {
        crate::test_paths::isolate();
        let (mut rt, clipboard) = list_with_clipboard(home_state(trio_meetings()));
        key(&mut rt, Key::Down);
        let mut meetings = trio_meetings();
        meetings[2].summary.context = vec!["Agreed to shorten the next review cycle.".into()];
        meetings.remove(1);
        for _ in 0..2 {
            replace_meetings(&mut rt, meetings.clone());
            assert!((0..2).all(|n| !rt.state.shows_cursor_at(n)));
            chord(&mut rt, 'c', true);
            assert!(clipboard.text().is_none());
            assert!(rt.state.toast.is_none());
            key(&mut rt, Key::Enter);
            settle(&mut rt);
            assert!(rt.state.selected.is_none());
        }

        key(&mut rt, Key::Down);
        settle(&mut rt);
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-3");
        assert!(rt.state.shows_cursor_at(1));
        chord(&mut rt, 'c', true);
        assert!(
            clipboard
                .text()
                .is_some_and(|text| text.contains("Invented juniper retro"))
        );
    }

    #[test]
    fn row_capture_and_notebook_beside_a_meeting_keep_their_own_cursor() {
        crate::test_paths::isolate();
        for (position, prefix) in ["note-capture:", "meeting-m-1", "note-notebook:"]
            .into_iter()
            .enumerate()
        {
            let (mut rt, clipboard) = list_with_clipboard(mixed_state());
            key(&mut rt, Key::Down);
            key(&mut rt, Key::Up);
            for _ in 0..position {
                key(&mut rt, Key::Down);
            }
            let picked = cursor_key(&rt);
            assert!(picked.starts_with(prefix), "{picked}");

            let mut meetings = rt.state.meetings.clone();
            meetings[0].summary.context = vec!["Set a date for the first prototype demo.".into()];
            let mut newest = synthetic_meeting("m-2", "Delta meeting");
            newest.started = meetings[0]
                .started
                .map(|at| at + chrono::TimeDelta::hours(2));
            meetings.insert(0, newest);
            replace_meetings(&mut rt, meetings);
            assert_eq!(rt.state.cursor, position + 1);
            assert_eq!(cursor_key(&rt), picked);

            chord(&mut rt, 'c', true);
            let copied = clipboard.text();
            assert_eq!(copied.is_some(), position == 1, "{picked}");
            assert!(copied.is_none_or(|text| text.contains("Alpha meeting")));

            key(&mut rt, Key::Enter);
            settle(&mut rt);
            let annotations = &rt.state.annotations;
            assert_eq!(annotations.selected_capture().is_some(), position == 0);
            assert_eq!(annotations.selected_notebook().is_some(), position == 2);
            let open = (position == 1).then_some("m-1");
            assert_eq!(rt.state.selected.as_deref(), open);
        }
    }

    #[test]
    fn row_capture_removed_above_a_meeting_does_not_copy_the_meeting() {
        crate::test_paths::isolate();
        let (mut rt, clipboard) = list_with_clipboard(mixed_state());
        key(&mut rt, Key::Down);
        key(&mut rt, Key::Up);
        assert_eq!(cursor_key(&rt), "note-capture:cap-1");
        rt.update(|s, _| {
            s.note_catalog.rows.retain(|r| r.id != "capture:cap-1");
            s.refresh_list();
        });
        settle(&mut rt);
        assert_eq!(cursor_key(&rt), "meeting-m-1");
        chord(&mut rt, 'c', true);
        assert!(clipboard.text().is_none());
    }

    #[test]
    fn filter_and_search_changes_put_the_cursor_at_the_top() {
        crate::test_paths::isolate();
        let mut state = home_state(trio_meetings());
        state.config.features.projects = true;
        for meeting in trio_meetings() {
            state
                .nav
                .meeting_project
                .insert(meeting.id, "Invented Atlas".into());
        }
        let mut rt = render_home(state, 1334.0);
        settle(&mut rt);
        let changes: [fn(&mut rune::Runtime<State>); 3] = [
            |rt| tap(rt, "meetings-view-mine"),
            |rt| {
                rt.update(|s, _| {
                    s.search = TextEdit::new("Invented");
                    s.on_search_changed();
                });
            },
            |rt| rt.update(|s, _| s.set_filter(Filter::Project("Invented Atlas".into()))),
        ];
        for change in changes {
            rt.update(|s, tx| {
                s.keyboard = true;
                s.move_cursor(2, tx);
            });
            assert_eq!(rt.state.cursor, 2);
            change(&mut rt);
            settle(&mut rt);
            assert_eq!(rt.state.row_count(), 3);
            assert_eq!(rt.state.cursor, 0);
        }
    }

    #[test]
    fn filter_person_renamed_by_a_refresh_keeps_the_cursor() {
        use crate::ui::refresh::{RelayRead, RelayResult};

        crate::test_paths::isolate();
        let mut meetings = trio_meetings();
        for meeting in &mut meetings {
            meeting.summary.people = vec!["Ada".into()];
        }
        let mut state = home_state(meetings);
        state.rebuild_notes_filter_people();
        state.notes_filter.person_key = Some(core::people::key("Ada"));
        state.refresh_list();
        let mut rt = render_home(state, 830.0);
        settle(&mut rt);
        key(&mut rt, Key::Down);
        let affiliations = core::people::Affiliations::with_roster(
            &rt.state.config,
            "| Person | Role | Aliases |\n| --- | --- | --- |\n| Ada Lovelace | Designer | Ada |\n",
        );
        let _pin = crate::ui::pin_mutation_generation();
        rt.update(|s, _| {
            assert!(s.apply_relay_result(RelayResult {
                generation: crate::ui::mutation_generation(),
                options: s.refresh_options(),
                read: RelayRead::default(),
                affiliations: Some(affiliations),
            }));
        });
        let renamed = core::people::key("Ada Lovelace");
        assert_eq!(rt.state.notes_filter.person_key, Some(renamed));
        assert_eq!(rt.state.row_count(), 3);
        assert_eq!(cursor_key(&rt), "meeting-1793955600000-2");
    }

    #[test]
    fn ctrl_n_says_why_a_meeting_cannot_start() {
        let mut state = home_state(solo_meeting());
        state.hex.error = None;
        let blocked = super::super::hex::start_blocked(&state).map(str::to_owned);
        let Some(reason) = blocked else {
            return;
        };
        let mut rt = render_home(state, 1334.0);
        chord(&mut rt, 'n', false);
        assert!(rt.state.live.is_none());
        assert_eq!(
            rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
            Some(reason.as_str())
        );
    }

    #[test]
    fn with_empty_project_filter_points_back_to_all_notes() {
        crate::test_paths::isolate();
        let mut state = home_state(solo_meeting());
        state.config.features.projects = true;
        state.set_filter(Filter::Project("Invented Atlas".into()));
        let rt = render_home(state, 1334.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("No notes here yet"))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Show all notes to see the full list."))
        );
        assert!(rt.find("filter-clear").is_some());
        assert!(rt.find("meetings-clear-search").is_none());
    }

    #[test]
    fn relay_roster_resolves_first_name_in_active_mine_view() {
        use crate::ui::refresh::{RelayRead, RelayResult};

        crate::test_paths::isolate();
        let mut meetings = solo_meeting();
        meetings[0].summary.people = vec!["Casey".into()];
        let mut state = home_state(meetings);
        state.tasks.teams = core::Teams::default();
        state.people.affiliations = core::people::Affiliations::identity(&state.config);
        state.people.affiliations.your_name = "Casey Morgan".into();
        state.set_meetings_view(MeetingsView::Mine);
        assert_eq!(state.row_count(), 0);

        let mut affiliations = core::people::Affiliations::with_roster(
            &state.config,
            "| Person | Role |\n|---|---|\n| Casey | Designer |",
        );
        affiliations.your_name = "Casey Morgan".into();
        let _pin = crate::ui::pin_mutation_generation();
        assert!(state.apply_relay_result(RelayResult {
            generation: crate::ui::mutation_generation(),
            options: state.refresh_options(),
            read: RelayRead::default(),
            affiliations: Some(affiliations),
        }));
        assert!(state.meetings_view == MeetingsView::Mine);
        assert_eq!(state.row_count(), 1);
    }

    #[test]
    fn date_filter_is_applied_again_on_a_new_day() {
        crate::test_paths::isolate();
        let mut state = home_state(solo_meeting());
        let yesterday = chrono::Local::now().date_naive().pred_opt();
        state.list_day = yesterday;
        assert!(!state.refresh_list_on_new_day());

        state.notes_filter.date = NotesDateFilter::Last7Days;
        assert!(state.refresh_list_on_new_day());
        assert!(!state.refresh_list_on_new_day());
    }

    #[test]
    fn person_filter_keeps_the_person_when_their_main_name_changes() {
        use crate::ui::refresh::{RelayRead, RelayResult};

        crate::test_paths::isolate();
        let mut meetings = solo_meeting();
        meetings[0].summary.people = vec!["Ada".into()];
        let mut state = home_state(meetings);
        state.rebuild_notes_filter_people();
        state.notes_filter.person_key = Some(core::people::key("Ada"));
        state.refresh_list();
        assert_eq!(state.row_count(), 1);

        let affiliations = core::people::Affiliations::with_roster(
            &state.config,
            "| Person | Role | Aliases |\n| --- | --- | --- |\n| Ada Lovelace | Designer | Ada |\n",
        );
        let _pin = crate::ui::pin_mutation_generation();
        assert!(state.apply_relay_result(RelayResult {
            generation: crate::ui::mutation_generation(),
            options: state.refresh_options(),
            read: RelayRead::default(),
            affiliations: Some(affiliations),
        }));
        assert_eq!(state.row_count(), 1);
        let ada = (
            core::people::key("Ada Lovelace"),
            "Ada Lovelace".to_string(),
        );
        assert_eq!(state.notes_filter.person_key.as_ref(), Some(&ada.0));
        assert_eq!(state.notes_filter_people, vec![ada]);
    }

    #[test]
    fn person_filter_follows_an_affiliations_update() {
        use crate::ui::refresh::{RelayRead, RelayResult};

        crate::test_paths::isolate();
        let mut meetings = solo_meeting();
        meetings[0].summary.people = vec!["Ada".into()];
        let mut state = home_state(meetings);
        state.notes_filter.person_key = Some(core::people::key("Ada Lovelace"));
        state.refresh_list();
        assert_eq!(state.row_count(), 0);

        let affiliations = core::people::Affiliations::with_roster(
            &state.config,
            "| Person | Role | Aliases |\n| --- | --- | --- |\n| Ada Lovelace | Designer | Ada |\n",
        );
        let _pin = crate::ui::pin_mutation_generation();
        assert!(state.apply_relay_result(RelayResult {
            generation: crate::ui::mutation_generation(),
            options: state.refresh_options(),
            read: RelayRead::default(),
            affiliations: Some(affiliations),
        }));
        assert_eq!(state.row_count(), 1);
    }

    #[test]
    fn ownership_combines_with_tasks_and_search() {
        crate::test_paths::isolate();
        let mut meetings = trio_meetings();
        meetings[0].summary.people = vec!["Me".into()];
        meetings[1].summary.people = vec!["You".into(), "Ada".into()];
        meetings[2].summary.people.clear();
        for meeting in &mut meetings[..2] {
            meeting.summary.todo.push(core::Todo {
                task: "Invented follow-up".into(),
                ..Default::default()
            });
        }
        let mut rt = render_home(home_state(meetings), 1334.0);
        tap(&mut rt, "meetings-view-with-others");
        assert_eq!(rt.state.row_count(), 1);
        assert!(rt.find("meeting-1793955600000-2").is_some());
        tap(&mut rt, "meetings-view-mine");
        assert_eq!(rt.state.row_count(), 2);
        assert!(rt.find("meeting-1793955600000-2").is_none());
        pick_filter(&mut rt, "meetings-view-with-tasks");
        assert_eq!(rt.state.row_count(), 1);
        assert!(rt.find("meeting-1793955600000-1").is_some());
        rt.update(|s, _| {
            s.search.text = "juniper".into();
            s.refresh_list();
        });
        assert_eq!(rt.state.row_count(), 0);
        settle(&mut rt);
        pick_filter(&mut rt, "meetings-view-with-tasks");
        assert!(rt.state.meetings_facet == MeetingsFacet::Any);
        assert_eq!(rt.state.row_count(), 1);
        assert!(rt.find("meeting-1793955600000-3").is_some());
    }

    #[test]
    fn with_empty_view_offers_all_and_go_meetings_resets_the_view() {
        let mut rt = render_home(home_state(solo_meeting()), 1334.0);
        pick_filter(&mut rt, "meetings-view-with-decisions");
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("No notes match this view"))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.text.as_deref() == Some("Show all notes to see the full list."))
        );
        assert!(rt.find("meetings-clear-search").is_none());
        tap(&mut rt, "meetings-view-reset");
        assert!(rt.state.meetings_view == MeetingsView::All);
        assert_eq!(rt.state.row_count(), 1, "the button brings the row back");
        pick_filter(&mut rt, "meetings-view-with-decisions");
        tap(&mut rt, "meetings-view-mine");
        rt.update(|s, _| s.go_meetings());
        assert!(rt.state.meetings_facet == MeetingsFacet::Any);
        assert!(rt.state.meetings_view == MeetingsView::All);
    }

    #[test]
    fn with_no_matches_clear_search_restores_rows_and_focus() {
        crate::test_paths::isolate();
        for keyboard in [false, true] {
            let mut rt = render_home(home_state(trio_meetings()), 1334.0);
            tap(&mut rt, "search");
            rt.ime(rune::Ime::Commit("zebra".into()));
            rt.frame(0.0);
            assert_eq!(rt.state.row_count(), 0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("No notes match"))
            );
            assert!(rt.find("meetings-clear-search").is_some());

            if keyboard {
                rt.update(|_, tx| tx.focus("meetings-clear-search", true));
                key(&mut rt, Key::Text(" ".into()));
            } else {
                tap(&mut rt, "meetings-clear-search");
            }
            assert!(rt.state.search.text.is_empty());
            assert!(rt.state.search.focused);
            assert!(rt.find("meetings-empty-state").is_none());
            for meeting in &rt.state.meetings {
                assert!(rt.find(&format!("meeting-{}", meeting.id)).is_some());
            }

            rt.ime(rune::Ime::Commit("clover".into()));
            rt.frame(0.0);
            assert_eq!(rt.state.search.text, "clover");
            assert_eq!(rt.state.row_count(), 1);
            assert!(rt.find("meeting-1793955600000-2").is_some());
        }
    }

    #[test]
    fn with_no_matches_state_fits_the_list_and_leaves_ask_in_place() {
        crate::test_paths::isolate();
        for width in [1320.0, 900.0, 820.0, 640.0, 360.0] {
            for sidebar_open in [false, true] {
                let mut state = home_state(solo_meeting());
                super::super::scene_sidebar(&mut state, sidebar_open);
                super::super::scene_agents(&mut state, &["codex"]);
                let mut rt = render_home(state, width);
                rt.settle_all();
                rt.frame(0.0);
                let ask = rt.presented("ask-overlay").unwrap().0;

                rt.update(|s, _| {
                    s.search = TextEdit::new("zebra");
                    s.on_search_changed();
                });
                rt.settle_all();
                rt.frame(0.0);
                let rect = |key| {
                    rt.presented(key)
                        .unwrap_or_else(|| panic!("missing {key}"))
                        .0
                };
                let [left, top, body_width, _] = rect("meetings-empty-state");
                let [list_left, list_top, list_width, _] = rect("home");
                let [button_left, button_top, button_width, button_height] =
                    rect("meetings-clear-search");
                let context = format!("width {width}, sidebar open {sidebar_open}");
                assert!(
                    left >= list_left && left + body_width <= list_left + list_width,
                    "{context}"
                );
                assert!(
                    top >= list_top && button_top + button_height <= ask[1],
                    "{context}"
                );
                assert!(
                    button_left >= left && button_left + button_width <= left + body_width,
                    "{context}"
                );
                assert_eq!(rect("ask-overlay"), ask, "{context}");
            }
        }
    }

    #[test]
    fn with_tasks_hides_meetings_without_todo() {
        let mut state = home_state(vec![
            synthetic_meeting("1793955600000-1", "Invented blueberry standup"),
            synthetic_meeting("1793955600000-2", "Invented clover review"),
        ]);
        state.meetings[1].summary.todo.push(core::Todo {
            task: "Invented follow-up".into(),
            ..Default::default()
        });
        let mut rt = render_home(state, 1334.0);
        pick_filter(&mut rt, "meetings-view-with-tasks");
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some("meeting-1793955600000-2"))
        );
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("meeting-1793955600000-1"))
        );
    }

    #[test]
    fn with_decisions_counts_only_decided_points() {
        let mut state = home_state(vec![
            synthetic_meeting("1793955600000-1", "Invented blueberry standup"),
            synthetic_meeting("1793955600000-2", "Invented clover review"),
        ]);
        state.meetings[0].summary.topics.push(core::Topic {
            title: "Invented topic".into(),
            points: vec![core::Point {
                kind: "discussed".into(),
                text: "Invented chatter".into(),
                ..Default::default()
            }],
        });
        state.meetings[1].summary.topics.push(core::Topic {
            title: "Invented topic".into(),
            points: vec![core::Point {
                kind: "decided".into(),
                text: "Invented decision".into(),
                ..Default::default()
            }],
        });
        let mut rt = render_home(state, 1334.0);
        pick_filter(&mut rt, "meetings-view-with-decisions");
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some("meeting-1793955600000-2"))
        );
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("meeting-1793955600000-1"))
        );
    }

    #[test]
    fn filter_popover_lists_existing_projects() {
        let mut state = home_state(vec![
            synthetic_meeting("1793955600000-1", "Invented blueberry standup"),
            synthetic_meeting("1793955600000-2", "Invented clover review"),
        ]);
        state.config.features.projects = true;
        state.nav.project_counts.insert("Invented Atlas".into(), 1);
        state
            .nav
            .meeting_project
            .insert("1793955600000-1".into(), "Invented Atlas".into());
        let mut rt = render_home(state, 1334.0);
        tap(&mut rt, "meetings-filter");
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Invented Atlas")),
            "the Filter popover lists the existing project filter"
        );
        tap(&mut rt, "meetings-filter-project-Invented Atlas");
        assert!(
            rt.state.filter == Filter::Project("Invented Atlas".into()),
            "selecting it narrows the list to that project"
        );
        assert!(rt.find("meeting-1793955600000-1").is_some());
        assert!(rt.find("meeting-1793955600000-2").is_none());
        // With Projects off, set_filter rejects project filters, so none are offered.
        rt.update(|s, _| s.config.features.projects = false);
        tap(&mut rt, "meetings-filter");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meetings-filter-project-Invented Atlas").is_none());
    }

    #[test]
    fn home_last_row_scrolls_clear_of_ask() {
        crate::test_paths::isolate();
        for width in [390.0, 1280.0, 1440.0, 1650.0] {
            assert_last_row_geometry(width);
        }
    }

    fn assert_last_row_geometry(width: f32) {
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        state.go_meetings(); // Startup moved from Meetings to Home; exercise the Meetings list here.
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::scene_agents(&mut state, &["codex"]);
        let meeting = fixture();
        state.meetings = (1..=40)
            .map(|suffix| {
                let mut meeting = meeting.clone();
                meeting.id = format!("1793955600000-{suffix}");
                meeting
            })
            .collect();
        state.refresh_list();
        let last = state.groups.last().unwrap().items.last().unwrap().index;
        let id = &state.meetings[last].id;
        let last_key = format!("meeting-{id}");
        let row_key = format!("meeting-row-{id}");
        let more_key = format!("more-row-{id}-button");
        let project = "Invented lighthouse research and navigation workshop";
        state.config.features.projects = true;
        state.areas.meeting_projects.insert(
            id.clone(),
            super::super::project::MeetingProject {
                name: Some(project.into()),
                confirmed: true,
            },
        );
        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (width, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        rt.frame(0.016);
        rt.update(|_, tx| tx.scroll_to_y("list-scroll", 10_000.0));
        rt.frame(0.016);
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        let [_, pane_top, _, pane_height] = rect("meeting-pane");
        let [_, list_top, _, list_height] = rect("list-scroll");
        let [_, ask_top, _, _] = rect("ask-overlay");
        let [_, last_top, _, last_height] = rect(&last_key);
        let [_, row_top, _, row_height] = rect(&row_key);
        assert!(
            row_top >= list_top && row_top + row_height <= ask_top + 1.0,
            "row at {width}"
        );
        let name = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(project))
            .expect("project name")
            .rect;
        assert!(
            name[2] > 0.0 && name[0] + name[2] <= rect(&more_key)[0],
            "project at {width}"
        );
        assert!(
            (list_top + list_height - (pane_top + pane_height)).abs() <= 1.0,
            "list-scroll extends to the bottom behind the floating Ask bar"
        );
        assert!(
            last_top >= list_top && last_top + last_height <= ask_top + 1.0,
            "the last note row scrolls clear above the floating Ask bar"
        );
    }

    fn synthetic_capture(
        id: &str,
        title: &str,
        at_ms: i64,
        keyframes: usize,
    ) -> core::annotations::Capture {
        core::annotations::Capture {
            folder: std::path::PathBuf::from(format!("synthetic/{id}.scrawl")),
            data: core::annotations::Scrawl {
                id: id.into(),
                created_at_ms: at_ms,
                target: core::annotations::Target {
                    window_title: Some(title.into()),
                    ..Default::default()
                },
                keyframes: (0..keyframes)
                    .map(|i| core::annotations::Keyframe {
                        index: i as u64,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
        }
    }

    fn synthetic_notebook(
        id: &str,
        title: &str,
        captures: usize,
    ) -> core::annotations::notebook::Notebook {
        let mut book = core::annotations::notebook::Notebook::new(title);
        book.id = id.into();
        for i in 0..captures {
            book.captures.push(core::annotations::notebook::Reference {
                key: format!("cap-{i}"),
                folder: std::path::PathBuf::from(format!("synthetic/cap-{i}.scrawl")),
                title: format!("Capture {i}"),
            });
        }
        book
    }

    fn mixed_state() -> State {
        let today = chrono::Local::now().date_naive();
        let at_today = |h: u32, m: u32| {
            today
                .and_hms_opt(h, m, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single()
                .unwrap()
        };
        let mut meeting = synthetic_meeting("m-1", "Alpha meeting");
        meeting.started = Some(at_today(10, 0));
        meeting.summary.people = vec!["Ada".into()];
        let cap = synthetic_capture(
            "cap-1",
            "Beta capture",
            at_today(11, 0).timestamp_millis(),
            4,
        );
        let book_at_ms = at_today(9, 0).timestamp_nanos_opt().unwrap();
        let book = synthetic_notebook(&format!("{book_at_ms}-1-1"), "Gamma notebook", 1);
        let mut state = home_state(vec![meeting]);
        state.config.features.annotations = true;
        state.note_catalog = core::note_catalog::catalog(
            &state.meetings,
            std::slice::from_ref(&cap),
            Ok(vec![book.clone()]),
        );
        state.note_catalog.rows.push(core::note_catalog::NoteRow {
            id: "unknown:skip-me".into(),
            note_type: core::note_catalog::NoteType::Annotation,
            title: "Unsupported kind".into(),
            at: Some(at_today(12, 0)),
            minutes: None,
            steps: None,
            annotations: None,
        });
        state.note_catalog_sources.seed(vec![cap], vec![book]);
        state.refresh_list();
        state
    }

    #[test]
    fn mixed_list_orders_three_kinds_and_omits_unknown_prefix() {
        crate::test_paths::isolate();
        let state = mixed_state();
        assert_eq!(state.list_total_count(), 3);
        let keys: Vec<String> = state
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .map(|item| item.row_key(&state.meetings))
            .collect();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], "note-capture:cap-1");
        assert_eq!(keys[1], "meeting-m-1");
        assert!(keys[2].starts_with("note-notebook:"));
        assert_eq!(state.groups.len(), 1);
    }

    #[test]
    fn mixed_rows_open_their_page_by_press_and_enter() {
        crate::test_paths::isolate();
        let mut rt = render_home(mixed_state(), 390.0);
        settle(&mut rt);
        tap(&mut rt, "note-capture:cap-1");
        settle(&mut rt);
        assert!(rt.state.annotations.open);
        assert_eq!(
            rt.state.annotations.selected_capture(),
            Some(std::path::Path::new("synthetic/cap-1.scrawl"))
        );

        let book_id = rt
            .state
            .note_catalog
            .rows
            .iter()
            .find(|r| r.id.starts_with("notebook:"))
            .unwrap()
            .id
            .clone();
        let book_key = format!("note-{book_id}");
        let raw_book_id = book_id.strip_prefix("notebook:").unwrap().to_owned();
        rt.update(|s, _| s.go_meetings());
        settle(&mut rt);
        rt.update(|s, tx| {
            s.keyboard = true;
            s.cursor = 2;
            tx.focus(&book_key, true);
        });
        settle(&mut rt);
        key(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(rt.state.annotations.open);
        assert_eq!(
            rt.state.annotations.selected_notebook(),
            Some(raw_book_id.as_str())
        );

        rt.update(|s, _| {
            s.go_meetings();
            let fresh = synthetic_capture("cap-1", "Renamed capture", 0, 5);
            s.note_catalog_sources.seed(vec![fresh], Vec::new());
        });
        settle(&mut rt);
        tap(&mut rt, "note-capture:cap-1");
        settle(&mut rt);
        assert_eq!(rt.state.annotations.selected_notebook(), None);
        let shows = |title: &str| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some(title))
        };
        assert!(shows("Renamed capture"));
        assert!(!shows("Beta capture"));

        rt.update(|s, _| s.go_meetings());
        settle(&mut rt);
        tap(&mut rt, "meeting-m-1");
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some("m-1"));
        assert!(!rt.state.annotations.open);
    }

    #[test]
    fn a_notebook_opened_from_notes_can_open_and_add_captures() {
        crate::test_paths::isolate();
        let temp = tempfile::tempdir().unwrap();
        let mut state = mixed_state();
        state.store = core::StateStore::new(temp.path().to_path_buf());
        let row = state
            .note_catalog
            .rows
            .iter()
            .find(|r| r.id.starts_with("notebook:"))
            .unwrap();
        let row_key = format!("note-{}", row.id);
        let listed = state
            .note_catalog_sources
            .notebook(row.id.strip_prefix("notebook:").unwrap())
            .unwrap()
            .clone();
        let mut edited = listed.clone();
        edited.title = "Gamma edited".into();
        core::annotations::notebook::save(temp.path(), &edited).unwrap();
        let captures = ["cap-0", "cap-1"].map(|id| synthetic_capture(id, id, 0, 1));
        let [in_book, addable] =
            [0, 1].map(|i| core::annotations::media::capture_key(&captures[i]));
        state
            .note_catalog_sources
            .seed(captures.to_vec(), vec![listed]);
        let mut rt = render_home(state, 390.0);
        settle(&mut rt);
        tap(&mut rt, &row_key);
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Gamma edited"))
        );
        tap(&mut rt, "notebook-add-captures");
        settle(&mut rt);
        assert!(rt.find(&format!("notebook-add-{in_book}")).is_none());
        assert!(rt.find(&format!("notebook-add-{addable}")).is_some());
        tap(&mut rt, "notebook-open-cap-0");
        settle(&mut rt);
        assert_eq!(
            rt.state.annotations.selected_capture(),
            Some(std::path::Path::new("synthetic/cap-0.scrawl"))
        );
    }

    #[test]
    fn an_unreadable_notebook_store_never_opens_the_listed_copy_for_editing() {
        crate::test_paths::isolate();
        let temp = tempfile::tempdir().unwrap();
        let notebooks = temp.path().join("annotations/notebooks");
        std::fs::create_dir_all(&notebooks).unwrap();
        std::fs::write(notebooks.join("damaged.json"), "{").unwrap();
        let mut state = mixed_state();
        state.store = core::StateStore::new(temp.path().to_path_buf());
        let row = state
            .note_catalog
            .rows
            .iter()
            .find(|r| r.id.starts_with("notebook:"))
            .unwrap();
        let row_key = format!("note-{}", row.id);
        let mut rt = render_home(state, 390.0);
        settle(&mut rt);
        tap(&mut rt, &row_key);
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Notebook unavailable"))
        );
        assert!(rt.find("edit-notebook").is_none());
    }

    #[test]
    fn mixed_list_filters_tabs_search_and_project() {
        crate::test_paths::isolate();
        let mut state = mixed_state();
        state.config.features.projects = true;
        state
            .nav
            .meeting_project
            .insert("m-1".into(), "Atlas".into());

        state.set_meetings_view(MeetingsView::Mine);
        let mine_keys: Vec<String> = state
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .map(|item| item.row_key(&state.meetings))
            .collect();
        assert!(mine_keys.iter().any(|k| k == "note-capture:cap-1"));
        assert!(mine_keys.iter().any(|k| k.starts_with("note-notebook:")));
        assert!(!mine_keys.iter().any(|k| k == "meeting-m-1"));

        state.set_meetings_view(MeetingsView::WithOthers);
        let others_keys: Vec<String> = state
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .map(|item| item.row_key(&state.meetings))
            .collect();
        assert_eq!(others_keys, vec!["meeting-m-1".to_string()]);

        state.set_meetings_view(MeetingsView::All);
        state.search = TextEdit::new("Beta");
        state.on_search_changed();
        assert_eq!(state.row_count(), 1);
        assert_eq!(
            state.row_at(0).unwrap().row_key(&state.meetings),
            "note-capture:cap-1"
        );

        state.search = TextEdit::new("");
        state.set_filter(Filter::Project("Atlas".into()));
        assert_eq!(state.row_count(), 1);
        assert_eq!(
            state.row_at(0).unwrap().row_key(&state.meetings),
            "meeting-m-1"
        );
    }

    #[test]
    fn picture_count_labels_and_absence_on_zero_and_no_meeting_actions() {
        crate::test_paths::isolate();
        assert_eq!(picture_count_label(1), "1 picture");
        assert_eq!(picture_count_label(4), "4 pictures");
        let p = super::super::theme::palette(false);
        assert!(picture_count(picture_text(0).as_ref(), p).is_none());
        assert!(picture_count(picture_text(1).as_ref(), p).is_some());

        let mut state = mixed_state();
        for row in &mut state.note_catalog.rows {
            if row.id.starts_with("notebook:") {
                row.steps = Some(1);
            }
        }
        state.refresh_list();
        let mut rt = render_home(state, 1280.0);
        settle(&mut rt);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.label.as_deref() == Some("4 pictures"))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.label.as_deref() == Some("1 picture"))
        );
        assert!(!elements.iter().any(|e| {
            e.key.as_deref().is_some_and(|k| {
                k.contains("more-row-capture:") || k.contains("notes-list-action-capture:")
            })
        }));
    }

    #[test]
    fn meeting_and_annotation_rows_share_the_picture_column() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        let mut state = mixed_state();
        for row in &mut state.note_catalog.rows {
            if row.id.starts_with("notebook:") {
                row.steps = Some(1);
            }
        }
        let links = core::note_pictures::NotePicturesStore::new(root.path().to_path_buf());
        links
            .link("cap-1", &core::note_catalog::meeting_id("m-1"))
            .unwrap();
        state.set_note_pictures_for_test(links.load().unwrap());
        state.refresh_list();
        let mut rt = render_home(state, 1280.0);
        settle(&mut rt);
        let elements = rt.elements();
        let left = |row: &str| {
            let row = elements
                .iter()
                .find(|e| e.key.as_deref().is_some_and(|key| key.starts_with(row)))
                .unwrap_or_else(|| panic!("missing {row}"));
            let prefix = format!("{}/", row.path);
            elements
                .iter()
                .filter(|e| e.path.starts_with(&prefix))
                .find(|e| {
                    e.label.as_deref().is_some_and(|label| {
                        label.ends_with(" picture") || label.ends_with(" pictures")
                    })
                })
                .expect("picture count")
                .rect[0]
        };
        assert_eq!(left("meeting-row-m-1"), left("note-row-notebook:"));
    }

    #[test]
    fn partial_catalog_failure_keeps_rows_and_shows_notice() {
        crate::test_paths::isolate();
        let mut state = mixed_state();
        state.note_catalog.captures_unavailable = true;
        state.note_catalog.notebooks_unavailable = true;
        let mut rt = render_home(state, 1280.0);
        settle(&mut rt);
        assert!(rt.find("note-capture:cap-1").is_some());
        assert!(rt.find("refresh-notice").is_some());
    }

    #[test]
    fn scrolling_and_hover_keep_the_ask_pill_and_build_only_the_window() {
        crate::test_paths::isolate();
        for width in [390.0, 1280.0] {
            let meetings = (0..600)
                .map(|i| synthetic_meeting(&format!("mint-{i}"), "Mint workshop"))
                .collect();
            let mut rt = render_home(home_state(meetings), width);
            settle(&mut rt);
            let ask = rt.presented("ask-pill").unwrap().0;
            let revision = rt.state.list_rev;
            let (x, y) = rt.find("meeting-mint-0").unwrap();
            rt.pointer_move(x, y);
            rt.frame(0.016);
            assert_eq!(rt.state.hovered_meeting.as_deref(), Some("mint-0"));
            assert_eq!(rt.presented("ask-pill").unwrap().0, ask);
            ROW_BUILDS.with(|count| count.set(0));
            rt.update(|_, tx| tx.scroll_to_instant("list-scroll", 0.0, 9000.0));
            rt.frame(0.016);
            assert!(scroll_y(&rt, "list-scroll") > 0.0);
            assert_eq!(rt.presented("ask-pill").unwrap().0, ask);
            assert_eq!(rt.state.list_rev, revision);
            let built = ROW_BUILDS.with(|count| count.get());
            assert!((1..300).contains(&built), "{built} builds at {width}");
        }
    }

    #[test]
    fn row_status_changes_only_when_the_session_snapshot_arrives() {
        let _scoped = crate::test_paths::scoped();
        let id = "1793955600000-1";
        let mut state = home_state(vec![synthetic_meeting(id, "Mint workshop")]);
        state.ai_notes.jobs.insert(
            id.into(),
            serde_json::from_str(r#"{"state":"running"}"#).unwrap(),
        );
        core::meeting_parts::Meeting::begin(&state.store.root, id, 1_793_955_600_000).unwrap();
        let mut rt = render_home(state, 1280.0);
        let running = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Writing the summary now."))
        };
        assert!(running(&rt));
        rt.update(|s, _| {
            s.pending_sessions =
                super::super::notes_status::pending_sessions(&s.store.root).unwrap();
        });
        settle(&mut rt);
        assert!(!running(&rt));
    }

    #[test]
    fn two_thousand_mixed_rows_virtualize_and_render_at_390_and_1280_light_dark() {
        crate::test_paths::isolate();
        let mut meetings = Vec::with_capacity(1000);
        let mut rows = Vec::with_capacity(1000);
        let today = chrono::Local::now().date_naive();
        for i in 0..1000 {
            let mut m = synthetic_meeting(&format!("m-{i}"), &format!("Meeting {i}"));
            m.started = today
                .and_hms_opt(10, 0, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single();
            meetings.push(m);
            rows.push(core::note_catalog::NoteRow {
                id: format!("capture:c-{i}"),
                note_type: core::note_catalog::NoteType::Annotation,
                title: format!("Capture {i}"),
                at: today
                    .and_hms_opt(11, 0, 0)
                    .unwrap()
                    .and_local_timezone(chrono::Local)
                    .single(),
                minutes: None,
                steps: Some(2),
                annotations: None,
            });
        }
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let mut state = home_state(meetings.clone());
            state.config.features.annotations = true;
            state.theme_mode = if dark {
                core::ThemeMode::Dark
            } else {
                core::ThemeMode::Light
            };
            state.note_catalog.rows = rows.clone();
            state.refresh_list();
            assert_eq!(state.row_count(), 2000);
            let mut rt = render_home(state, width);
            settle(&mut rt);
            let rendered_rows = rt
                .elements()
                .iter()
                .filter(|e| {
                    e.key.as_deref().is_some_and(|k| {
                        k.starts_with("meeting-row-") || k.starts_with("note-row-")
                    })
                })
                .count();
            assert!(
                rendered_rows > 0 && rendered_rows < 200,
                "got {rendered_rows}"
            );
        }
    }

    #[test]
    fn notes_filter_covers_pictures_person_alias_date_and_clear() {
        crate::test_paths::isolate();
        let today = chrono::Local::now().date_naive();
        let at_day = |offset: u64, h: u32| {
            (today - chrono::Days::new(offset))
                .and_hms_opt(h, 0, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single()
                .unwrap()
        };
        let mut m_today = synthetic_meeting("m-today", "Atlas standup");
        m_today.started = Some(at_day(0, 10));
        m_today.summary.people = vec!["Ada".into()];
        let mut m_old = synthetic_meeting("m-old", "Archive review");
        m_old.started = Some(at_day(40, 10));
        m_old.summary.people = vec!["Ada Lovelace".into()];
        let mut m_undated = synthetic_meeting("m-undated", "Undated draft");
        m_undated.started = None;
        m_undated.summary.people = vec!["Boris".into()];

        let cap_with_pics = synthetic_capture(
            "cap-pics",
            "Atlas sketch",
            at_day(0, 11).timestamp_millis(),
            3,
        );
        let cap_no_pics = synthetic_capture(
            "cap-empty",
            "Blank sketch",
            at_day(2, 11).timestamp_millis(),
            0,
        );
        let mut state = home_state(vec![m_today, m_old, m_undated]);
        state.config.features.annotations = true;
        state.config.features.projects = true;
        state
            .nav
            .meeting_project
            .insert("m-today".into(), "Atlas".into());
        state.people.affiliations = core::people::Affiliations::with_roster(
            &state.config,
            "| Person | Role | Aliases |\n| --- | --- | --- |\n| Ada Lovelace | Designer | Ada |\n",
        );
        state.note_catalog = core::note_catalog::catalog(
            &state.meetings,
            &[cap_with_pics.clone(), cap_no_pics.clone()],
            Ok(Vec::new()),
        );
        state
            .note_catalog_sources
            .seed(vec![cap_with_pics, cap_no_pics], Vec::new());
        state.rebuild_notes_filter_people();
        let person_names: Vec<&str> = state
            .notes_filter_people
            .iter()
            .map(|(_, display)| display.as_str())
            .collect();
        assert_eq!(person_names, vec!["Ada Lovelace", "Boris"]);

        state.notes_filter.with_pictures = true;
        state.refresh_list();
        assert_eq!(state.row_count(), 1);
        assert_eq!(
            state.row_at(0).unwrap().row_key(&state.meetings),
            "note-capture:cap-pics"
        );

        let root = tempfile::tempdir().unwrap();
        let links = core::note_pictures::NotePicturesStore::new(root.path().to_path_buf());
        links
            .link("cap-pics", &core::note_catalog::meeting_id("m-old"))
            .unwrap();
        links
            .link("cap-empty", &core::note_catalog::meeting_id("m-today"))
            .unwrap();
        state.set_note_pictures_for_test(links.load().unwrap());
        state.refresh_list();
        assert_eq!(state.row_count(), 1);
        assert_eq!(
            state.row_at(0).unwrap().row_key(&state.meetings),
            "meeting-m-old"
        );
        assert_eq!(state.list_total_count(), 3);
        state.notes_filter.clear();
        state.search = TextEdit::new("atlas sketch");
        state.on_search_changed();
        assert_eq!(state.row_count(), 1);
        assert_eq!(
            state.row_at(0).unwrap().row_key(&state.meetings),
            "meeting-m-old"
        );
        state.search = TextEdit::new("");
        state.set_note_pictures_for_test(Default::default());

        state.clear_notes_filters();
        state.notes_filter.person_key = Some(core::people::key("Ada Lovelace"));
        state.refresh_list();
        assert_eq!(state.row_count(), 2);

        state.notes_filter.date = NotesDateFilter::Today;
        state.refresh_list();
        assert_eq!(state.row_count(), 1);
        assert_eq!(
            state.row_at(0).unwrap().row_key(&state.meetings),
            "meeting-m-today"
        );

        state.notes_filter.date = NotesDateFilter::Last7Days;
        state.set_meetings_view(MeetingsView::WithOthers);
        state.search = TextEdit::new("Atlas");
        state.on_search_changed();
        assert_eq!(state.row_count(), 1);

        state.notes_filter.date = NotesDateFilter::Last30Days;
        state.notes_filter.person_key = Some(core::people::key("Boris"));
        state.search = TextEdit::new("");
        state.on_search_changed();
        assert_eq!(state.row_count(), 0);
        let mut rt = render_home(state, 1280.0);
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("No notes match this view"))
        );
        tap(&mut rt, "meetings-view-reset");
        settle(&mut rt);
        assert!(!rt.state.notes_filter.is_active());
        assert_eq!(rt.state.filter, Filter::All);

        rt.update(|s, _| {
            s.notes_filter.with_pictures = true;
            s.set_filter(Filter::Project("Atlas".into()));
        });
        settle(&mut rt);
        tap(&mut rt, "filter-clear");
        settle(&mut rt);
        assert!(!rt.state.notes_filter.is_active());
        assert_eq!(rt.state.row_count(), rt.state.list_total_count());
    }

    #[test]
    fn notes_filter_menu_handles_200_people_and_keyboard() {
        crate::test_paths::isolate();
        let mut m = synthetic_meeting("m-1", "Big standup");
        m.summary.people = (0..200).map(|i| format!("Person {i:03}")).collect();
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let mut state = home_state(vec![m.clone()]);
            state.theme_mode = if dark {
                core::ThemeMode::Dark
            } else {
                core::ThemeMode::Light
            };
            let mut rt = render_home(state, width);
            settle(&mut rt);
            rt.update(|_, tx| tx.focus("meetings-filter", true));
            settle(&mut rt);
            key(&mut rt, Key::Enter);
            settle(&mut rt);
            assert_eq!(rt.state.more_menu.as_deref(), Some(FILTER_MENU));
            assert_eq!(rt.state.notes_filter_people.len(), 200);
            assert!(rt.find("meetings-filter-scroll-area").is_some());
            if let Some(menu) = rt.presented("meetings-filter-menu") {
                assert!(menu.0[1] + menu.0[3] <= 900.0 + 1.0);
            }
            key(&mut rt, Key::Escape);
            settle(&mut rt);
            assert!(rt.state.more_menu.is_none());
        }
    }

    /// The drawn height and corner radius of one note row. The list's own box around the row and
    /// its day has the same key, so this takes the innermost one.
    fn note_row_shape(rt: &rune::Runtime<State>, id: &str) -> (f32, f32) {
        let elements = rt.elements();
        let key = format!("meeting-row-{id}");
        let holder = elements
            .iter()
            .filter(|e| e.key.as_deref() == Some(key.as_str()))
            .max_by_key(|e| e.path.len())
            .unwrap_or_else(|| panic!("missing {key}"));
        let prefix = format!("{}/", holder.path);
        let line = elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .min_by_key(|e| e.path.len())
            .unwrap();
        (line.rect[3], line.radius)
    }

    #[test]
    fn note_rows_follow_corners_and_row_height() {
        use crate::ui::kit::tokens::{Radius, Size, set_shape_prefs};
        use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, MIN_CORNERS, RowHeight};

        crate::test_paths::isolate();
        let shape = |corners, choice| {
            let mut state = home_state(solo_meeting());
            state.corners = corners;
            state.row_height = choice;
            let mut rt = render_home(state, 830.0);
            settle(&mut rt);
            note_row_shape(&rt, "1793955600000-1")
        };
        let (normal, radius) = shape(DEFAULT_CORNERS, RowHeight::Normal);
        assert!(normal >= Size::ROW, "{normal}");
        assert_eq!(radius, Radius::ROW);
        for (corners, choice, radius, delta) in [
            (MIN_CORNERS, RowHeight::Compact, 0.0, -4.0),
            (MAX_CORNERS, RowHeight::Roomy, 2.0 * Radius::ROW, 6.0),
        ] {
            let (height, drawn) = shape(corners, choice);
            assert!(
                (height - normal - delta).abs() < 0.01,
                "{choice:?}: {height} against {normal}"
            );
            assert_eq!(drawn, radius, "{choice:?}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn a_note_row_already_on_screen_takes_the_new_shape() {
        use crate::ui::kit::tokens::{Radius, set_shape_prefs};
        use sidenote::core::{DEFAULT_CORNERS, MAX_CORNERS, RowHeight};

        crate::test_paths::isolate();
        let id = "1793955600000-2";
        let mut rt = render_home(home_state(trio_meetings()), 830.0);
        settle(&mut rt);
        let (before, radius) = note_row_shape(&rt, id);
        assert_eq!(radius, Radius::ROW);

        rt.update(|s, _| {
            s.corners = MAX_CORNERS;
            s.row_height = RowHeight::Roomy;
        });
        settle(&mut rt);
        let (after, radius) = note_row_shape(&rt, id);
        assert!(
            (after - before - 6.0).abs() < 0.01,
            "{after} after {before}"
        );
        assert_eq!(radius, 2.0 * Radius::ROW);
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn the_keyboard_note_stays_in_view_on_roomy_rows() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, RowHeight};

        crate::test_paths::isolate();
        let meetings = (0..60)
            .map(|n| synthetic_meeting(&format!("1793955600000-{n}"), &format!("Note {n}")))
            .collect();
        let mut state = home_state(meetings);
        state.row_height = RowHeight::Roomy;
        let mut rt = render_home(state, 830.0);
        settle(&mut rt);
        for _ in 0..40 {
            rt.update(|s, tx| s.move_cursor(1, tx));
            settle(&mut rt);
        }
        assert_eq!(rt.state.cursor, 40);
        let key = rt.state.row_at(40).unwrap().row_key(&rt.state.meetings);
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        let (line, view) = (rect(&key), rect("list-scroll"));
        assert!(rt.scroll_offset_f64("list-scroll").unwrap().1 > 0.0);
        assert!(line[1] >= view[1] - 0.5 && line[1] + line[3] <= view[1] + view[3] + 0.5);
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }

    #[test]
    fn notes_list_stays_inside_home_and_clears_ask_at_1320_and_360() {
        for width in [1320.0, 360.0] {
            for dark in [false, true] {
                let _scoped = crate::test_paths::scoped();
                let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
                let mut state = home_state(trio_meetings());
                crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
                super::super::scene_agents(&mut state, &["codex"]);
                let mut rt = rune::Runtime::with_text(
                    state,
                    super::super::view,
                    (width, 900.0),
                    rune::Env::new(dark, 1.0),
                    rune::text::TextSystem::new(
                        super::super::theme::fonts(),
                        (super::super::theme::SANS, "Inter Variable"),
                    ),
                );
                settle(&mut rt);
                let warnings = rt.overflow_warnings();
                assert!(
                    warnings.is_empty(),
                    "width {width} dark={dark}: {warnings:?}"
                );
                let list_key = format!("meetings-list-{}", filter_version(&rt.state));
                let home = rt.presented("home").expect("home").0;
                let list = rt.presented(&list_key).expect("meetings-list").0;
                assert!(
                    list[0] >= home[0]
                        && list[1] >= home[1]
                        && list[0] + list[2] <= home[0] + home[2]
                        && list[1] + list[3] <= home[1] + home[3] + 0.01,
                    "width {width} dark={dark}: list {list:?} escapes home {home:?}"
                );
                let frame = rt.presented("page-frame").expect("page-frame").0;
                let title = rt.presented("meetings-title-row").expect("title").0;
                let gutter = if width > 780.0 {
                    crate::ui::kit::tokens::Size::PAGE_GUTTER
                } else {
                    16.0
                };
                let outset = crate::ui::kit::tokens::Space::X10;
                assert!((title[0] - (frame[0] + gutter)).abs() < 0.01);
                assert!((list[0] - (frame[0] + gutter - outset)).abs() < 0.01);
                assert!((list[2] - (title[2] + 2.0 * outset)).abs() < 0.01);
                let last = rt.state.groups.last().unwrap().items.last().unwrap().index;
                let row_key = format!("meeting-row-{}", rt.state.meetings[last].id);
                let target = format!("meeting-{}", rt.state.meetings[last].id);
                for (height, expect_scroll) in [(900.0, false), (360.0, true)] {
                    rt.set_viewport((width, height), 1.0);
                    settle(&mut rt);
                    rt.update(|_, tx| tx.scroll_to_y("list-scroll", 10_000.0));
                    rt.frame(0.016);
                    let (x, y) = rt.find(&target).expect("last meeting");
                    rt.pointer_move(x, y);
                    rt.frame(0.2);
                    settle(&mut rt);
                    assert_eq!(
                        rt.state.hovered_meeting.as_ref(),
                        Some(&rt.state.meetings[last].id)
                    );
                    let warnings = rt.overflow_warnings();
                    assert!(
                        warnings.is_empty(),
                        "{width}x{height} dark={dark}: {warnings:?}"
                    );
                    let elements = rt.elements();
                    let rect = |key: &str| {
                        elements
                            .iter()
                            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                            .unwrap_or_else(|| panic!("missing {key}"))
                            .rect
                    };
                    let scroll = rect("list-scroll");
                    let ask = rect("ask-overlay");
                    let row = rect(&row_key);
                    let list = rect(&list_key);
                    let rows = rect("meetings-rows");
                    assert_eq!(rows, list);
                    let hit = elements
                        .iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some(target.as_str()))
                        .unwrap();
                    let top = hit.path.rsplit_once('/').unwrap().0;
                    let path = top.rsplit_once('/').unwrap().0;
                    let card = elements
                        .iter()
                        .find(|e| !e.exiting && e.path == path)
                        .unwrap();
                    assert_eq!(card.fill, super::super::theme::palette(dark).card);
                    assert_eq!(card.rect, row);
                    assert_eq!((row[0], row[2]), (list[0], list[2]));
                    assert!(row[1] >= list[1] && row[1] + row[3] <= list[1] + list[3] + 0.01);
                    assert!(row[0] >= scroll[0] && row[0] + row[2] <= scroll[0] + scroll[2]);
                    if expect_scroll {
                        assert!(
                            rt.scroll_offset_f64("list-scroll").unwrap().1 > 0.0,
                            "width {width} height {height} dark={dark}: expected scroll"
                        );
                    }
                    assert!(
                        row[1] >= scroll[1] && row[1] + row[3] <= ask[1] + 1.0,
                        "width {width} height {height} dark={dark}: row {row:?}, ask {ask:?}, scroll {scroll:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn search_snippet_flattens_line_breaks_and_keeps_match_ranges() {
        for raw in ["Call\nthe\nsupplier", "Call\r\nthe\r\nsupplier"] {
            let hit = SearchHit {
                meeting_id: "synthetic".into(),
                source: SearchSource::Summary,
                snippet: core::make_snippet(raw, "supplier"),
            };
            let (flat_text, ranges) = flat_ranges(&hit.snippet.text, &hit.snippet.matches);
            assert_eq!(flat_text, "Call the supplier");
            assert_eq!(ranges.len(), 1);
            assert_eq!(&flat_text[ranges[0].clone()], "supplier");
            let mut rt = rune::Runtime::with_text(
                hit,
                |hit, _| snippet(hit, super::super::theme::palette(false)),
                (520.0, 120.0),
                rune::Env::default(),
                rune::text::TextSystem::new(
                    crate::ui::theme::fonts(),
                    (crate::ui::theme::SANS, "Inter Variable"),
                ),
            );
            rt.frame(0.0);
            let elements = rt.elements();
            let shown = elements
                .iter()
                .find(|e| e.text.as_deref() == Some("Call the supplier"))
                .expect("flattened snippet text");
            assert!(shown.rect[3] <= roles::SMALL.lh + 1.0, "{:?}", shown.rect);
            assert_eq!(rt.state.snippet.text, raw);
        }
    }

    #[test]
    fn search_snippet_flattens_phrases_across_whitespace_and_unicode() {
        for (raw, query, expected_flat, expected_highlight) in [
            (
                "Pack\nthe\nred\nbox\ntoday",
                "  the   red\tbox  ",
                "Pack the red box today",
                "the red box",
            ),
            (
                "Pack\r\nthe\r\nred\r\nbox\r\ntoday",
                "the red box",
                "Pack the red box today",
                "the red box",
            ),
            (
                "Northwind\t\u{130}stanbul\r\nworkshop  room",
                "i\u{307}stanbul  workshop",
                "Northwind \u{130}stanbul workshop room",
                "\u{130}stanbul workshop",
            ),
        ] {
            let snippet = core::make_snippet(raw, query);
            let (flat_text, ranges) = flat_ranges(&snippet.text, &snippet.matches);
            assert_eq!(flat_text, expected_flat, "{query:?}");
            assert_eq!(ranges.len(), 1, "{query:?}");
            assert_eq!(
                flat_text.get(ranges[0].clone()),
                Some(expected_highlight),
                "{query:?}"
            );
        }
    }

    #[test]
    fn ctrl_k_and_notes_page_find_phrases_across_line_breaks() {
        crate::test_paths::isolate();
        let mut target = synthetic_meeting("1793955600000-1", "Northwind planning");
        target.summary.todo.push(core::Todo {
            task: "Pack\nthe\nred\nbox\ntoday".into(),
            ..Default::default()
        });
        target.notes = "Agreed to move the spring\r\nworkshop to the larger hall.".into();
        target.rebuild_search();

        let mut split = synthetic_meeting("1793955600000-2", "Contoso spring");
        split.notes = "workshop kickoff".into();
        split.rebuild_search();
        assert!(!split.search.contains("spring workshop"));

        let mut rt = render_home(home_state(vec![split, target]), 1280.0);
        settle(&mut rt);

        for (query, notes_line, finder_line, highlight, split_fallback) in [
            (
                "the red box",
                "Summary: Pack the red box today",
                "Pack the red box today",
                "the red box",
                false,
            ),
            (
                "  spring   workshop  ",
                "Your notes: Agreed to move the spring workshop to the larger hall.",
                "Agreed to move the spring workshop to the larger hall.",
                "spring workshop",
                true,
            ),
        ] {
            rt.update(|s, _| {
                s.close_finder();
                s.search = TextEdit::new(query);
                s.on_search_changed();
            });
            settle(&mut rt);
            let expected_rows = if split_fallback { 2 } else { 1 };
            assert_eq!(rt.state.row_count(), expected_rows, "notes page {query:?}");
            assert!(rt.find("meeting-1793955600000-1").is_some(), "{query:?}");
            let hit_for = |id: &str| {
                (0..rt.state.row_count())
                    .filter_map(|n| rt.state.row_at(n)?.hit.as_ref())
                    .find(|hit| hit.meeting_id == id)
            };
            let hit = hit_for("1793955600000-1").expect("notes page hit");
            let (flat_text, ranges) = flat_ranges(&hit.snippet.text, &hit.snippet.matches);
            assert_eq!(ranges.len(), 1, "{query:?}");
            assert_eq!(flat_text.get(ranges[0].clone()), Some(highlight));
            if split_fallback {
                let second = hit_for("1793955600000-2").expect("forgiving fallback hit");
                let (second_text, second_ranges) =
                    flat_ranges(&second.snippet.text, &second.snippet.matches);
                assert_eq!(second_ranges.len(), 1, "{query:?}");
                assert_eq!(second_text.get(second_ranges[0].clone()), Some("spring"));
            } else {
                assert!(rt.find("meeting-1793955600000-2").is_none(), "{query:?}");
            }
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some(notes_line)),
                "missing notes snippet {notes_line:?}"
            );

            rt.update(|s, _| {
                s.search = TextEdit::new("");
                s.on_search_changed();
                s.open_finder();
                s.finder_query = TextEdit::new(query);
                s.finder_changed();
                s.wait_for_finder();
                let order: Vec<_> = s.finder.as_ref().unwrap().meeting_ids().collect();
                if split_fallback {
                    assert_eq!(order, ["1793955600000-1", "1793955600000-2"]);
                } else {
                    assert_eq!(order, ["1793955600000-1"]);
                }
            });
            settle(&mut rt);
            let elements = rt.elements();
            assert!(
                elements.iter().any(|e| {
                    !e.exiting
                        && e.key.as_deref() == Some(r#"finder-row-Meeting("1793955600000-1")"#)
                        && e.label.as_deref() == Some("Northwind planning")
                }),
                "missing Ctrl+K row for {query:?}"
            );
            assert!(
                elements
                    .iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some(finder_line)),
                "missing Ctrl+K snippet {finder_line:?}"
            );
            assert!(
                !elements
                    .iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some("Nothing matches.")),
                "unexpected empty Ctrl+K for {query:?}"
            );
            if split_fallback {
                assert!(
                    elements.iter().any(|e| {
                        !e.exiting
                            && e.key.as_deref() == Some(r#"finder-row-Meeting("1793955600000-2")"#)
                            && e.label.as_deref() == Some("Contoso spring")
                    }),
                    "expected forgiving fallback row after exact hit in Ctrl+K for {query:?}"
                );
            } else {
                assert!(
                    !elements.iter().any(|e| {
                        !e.exiting
                            && e.key
                                .as_deref()
                                .is_some_and(|k| k.starts_with("finder-row-"))
                            && e.label.as_deref() == Some("Contoso spring")
                    }),
                    "cross-field meeting matched in Ctrl+K for {query:?}"
                );
            }
        }
    }
}
