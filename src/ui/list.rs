//! The home page: every summarised meeting in one calm column, grouped by day, with the
//! sidebar's project and device filters narrowing it.
mod inspector;

use super::{
    ListGroup, ListItem, ListKind, State,
    annotations::MarkScreen,
    ask,
    nav::Filter,
    project, roles,
    theme::{PAGE_TITLE, Palette, display},
    widgets::{
        ButtonDisabled, highlighted, icon_button, link, menu_row, menu_surface, menu_trigger,
        notice_bar, page_shell, pressable, quiet_button, row_button, screen_header, scroll,
        shell_is_wide, state::empty_state,
    },
};
use rune::{Align, El, Key, Side, TextEdit, TextStyle, col, el, row, text};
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
        SearchSource::Notes => "Typed notes",
        SearchSource::Transcript => "Transcript",
    }
}

pub(super) fn snippet(hit: &SearchHit, p: Palette) -> El {
    col()
        .mt(4.0)
        .gap(1.0)
        .child(roles::CAPTION.wrap(source_name(hit.source), p.faint))
        .child(highlighted(
            &hit.snippet.text,
            &hit.snippet.matches,
            roles::SMALL,
            p.soft,
            p.hit,
        ))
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
        Key::Escape if s.notes_inspector.take().is_some() => {}
        Key::Escape => {
            clear_search(s);
            tx.blur();
        }
        _ => return false,
    }
    true
}

fn search_box(s: &State, k: &Kit, height: f32, placeholder: &str, p: Palette) -> El {
    TextInput::new(&s.search)
        .plain()
        .placeholder(placeholder)
        .on_edit(|s: &mut State| &mut s.search)
        .on_change(|s: &mut State, _| s.on_search_changed())
        .on_key(search_key)
        .height(height)
        .build(k)
        .key("search")
        .border(1.0, if s.search.focused { p.accent } else { p.line })
        .radius(999.0)
        .fill(p.card)
        .w_full()
        .min_w(0.0)
}

fn list_empty_state(s: &State, p: Palette) -> El {
    let no_notes = s.list_total_count() == 0;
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
    empty_state(title, body, action, p).key("meetings-empty-state")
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
/// 2px ring matching the row fill, the first letter upcased in 10/600, labelled with the full
/// name. Each circle after the first pulls left 5px so the row reads as a stack.
fn row_avatar(name: &str, overlap: bool, ring: rune::Color, p: Palette) -> El {
    // The first letter or digit, so leading spaces or symbols do not leave a blank circle.
    let initial: String = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| name.trim().chars().next())
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let mut avatar = col()
        .size(20.0, 20.0)
        .radius(10.0)
        .fill(p.chip)
        .border(2.0, ring)
        .center()
        .label(name)
        .child(
            text(initial)
                .font(TextStyle::new(10.0, 600.0).lh(20.0))
                .color(p.soft),
        );
    if overlap {
        avatar = avatar.ml(-5.0);
    }
    avatar
}

/// Saved text on one line: line breaks and runs of spaces become single spaces.
fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Compact avatar stack: up to 3 initial circles and "+n" for the rest.
fn row_people(m: &Meeting, ring: rune::Color, p: Palette) -> Option<El> {
    let shown: Vec<&String> = m.summary.people.iter().take(3).collect();
    if shown.is_empty() {
        return None;
    }
    let extra = m.summary.people.len().saturating_sub(shown.len());
    let mut stack = row().items_center();
    for (i, name) in shown.iter().enumerate() {
        stack = stack.child(row_avatar(name, i > 0, ring, p));
    }
    if extra > 0 {
        stack = stack.child(roles::META.line(format!("+{extra}"), p.faint).ml(4.0));
    }
    Some(stack)
}

/// Project dot and name when the Projects feature is enabled and the meeting belongs to one.
fn row_project(s: &State, id: &str, p: Palette) -> Option<El> {
    let name = s
        .meeting_project(id)?
        .name
        .filter(|n| !n.trim().is_empty())?;
    let token = s
        .areas
        .catalog
        .projects
        .values()
        .find(|pr| pr.name.eq_ignore_ascii_case(&name))
        .and_then(|pr| s.areas.catalog.project_meta.get(&pr.id))
        .and_then(|meta| meta.core.as_ref())
        .and_then(|core| core.data.color_token.as_deref());
    let dot_color = super::projects_page::project_dot_color(token, true, p);
    Some(
        row()
            .items_center()
            .gap(6.0)
            .min_w(0.0)
            .child(el().size(8.0, 8.0).radius(4.0).fill(dot_color))
            .child(roles::META.line(name, p.soft).min_w(0.0)),
    )
}

static PICTURE_ICON: rune::Icon = rune::Icon {
    name: "solar-gallery-picture",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.8"><rect x="2.5" y="3.5" width="19" height="17" rx="4"/><circle cx="16" cy="8.5" r="1.7"/><path d="m3 15 3.2-2.8a2 2 0 0 1 2.7.1l4.2 4.2a2 2 0 0 0 2.6.2l.3-.2a2.4 2.4 0 0 1 3 .3l2 1.9"/></g>"#,
};

fn picture_count_label(count: u32) -> String {
    if count == 1 {
        "1 picture".into()
    } else {
        format!("{count} pictures")
    }
}

fn picture_count(count: u32, p: Palette) -> Option<El> {
    use crate::ui::kit::tokens::Space;
    if count == 0 {
        return None;
    }
    Some(
        row()
            .items_center()
            .gap(Space::X5)
            .label(picture_count_label(count))
            .child(rune::icon(&PICTURE_ICON, super::icons::INLINE).color(p.soft))
            .child(roles::META.line(count.to_string(), p.soft)),
    )
}

const DAY_COL_W: f32 = 76.0;
const TIME_COL_W: f32 = 44.0;
const PICTURE_COL_W: f32 = 40.0;
const PEOPLE_COL_W: f32 = 64.0;
const PROJECT_COL_W: f32 = 104.0;
const ACTION_COL_W: f32 = 180.0;
const MIN_TITLE_W: f32 = 180.0;
const INLINE_META_MIN_LIST_W: f32 = 2.0 * crate::ui::kit::tokens::Size::PAGE_GUTTER
    + DAY_COL_W
    + crate::ui::kit::tokens::Space::X8
    + 2.0 * crate::ui::kit::tokens::Space::X10
    + MIN_TITLE_W
    + ACTION_COL_W
    + 2.0 * crate::ui::kit::tokens::Elevation::RING_SPREAD
    + TIME_COL_W
    + PICTURE_COL_W
    + PEOPLE_COL_W
    + PROJECT_COL_W
    + crate::ui::kit::tokens::Size::ICON_BUTTON
    + 6.0 * crate::ui::kit::tokens::Space::X12;

const _: () = assert!(crate::ui::widgets::WIDE_WIDTH >= INLINE_META_MIN_LIST_W);

/// Whether row metadata (people and project) stacks under the title.
/// Non-wide windows use the 640px `page_shell` cap, so inline columns never fit.
/// Wide windows keep metadata inline when the inspector is closed (`WIDE_WIDTH >=
/// INLINE_META_MIN_LIST_W`), and stack it when `notes-split` minus `PANE_WIDTH`
/// falls below `INLINE_META_MIN_LIST_W`.
fn stack_row_meta(wide: bool, inspector_open: bool) -> bool {
    if !wide {
        return true;
    }
    if !inspector_open {
        return false;
    }
    rune::memo::layout_with("notes-split", |rect| rect[2])
        .is_none_or(|split_width| split_width - super::widgets::PANE_WIDTH < INLINE_META_MIN_LIST_W)
}

fn home_row(
    s: &State,
    k: &Kit,
    item: &ListItem,
    position: usize,
    (narrow, wide, stack_meta): (bool, bool, bool),
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    use crate::ui::kit::tokens::{Radius, Size, Space, corner, row_height};
    let m = &s.meetings[item.index];
    let at = m
        .started
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    let notes_job = super::notes_status::job(s, m);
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
            JobState::Queued | JobState::Running => Some("Writing the summary now."),
            JobState::BackendError {
                next_try_ms: None, ..
            } => Some("Summary failed."),
            _ => super::notes_status::list_label(job),
        }
    });
    let hovered = s.hovered_meeting.as_deref() == Some(m.id.as_str());
    let keyboard = s.shows_cursor_at(position);
    let selected = wide && s.notes_inspector.as_deref() == Some(m.id.as_str());
    let ring = if selected {
        p.sel
    } else if keyboard {
        p.chip
    } else if hovered {
        p.card
    } else {
        p.bg
    };
    let mut people = row_people(m, ring, p);
    let mut project = row_project(s, &m.id, p);
    let device = m.device.as_deref().map(|d| format!("from {d}"));

    let mut text_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(roles::TITLE.line(flat(&m.title), p.ink));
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
    if stack_meta {
        if people.is_some() || project.is_some() {
            let mut meta_row = row().items_center().gap(Space::X8).flex_wrap().mt(2.0);
            if let Some(ppl) = people {
                meta_row = meta_row.child(ppl);
            }
            if let Some(pj) = project {
                meta_row = meta_row.child(pj);
            }
            text_col = text_col.child(meta_row);
        }
        people = None;
        project = None;
    }
    if let Some(hit) = &item.hit {
        text_col = text_col.child(snippet(hit, p));
    }
    let id = m.id.clone();
    let main = pressable(row().gap(Space::X12).items_center().child(text_col))
        .key(format!("meeting-{}", m.id))
        .press_on_return()
        .label(&m.title)
        .grow(1.0)
        .min_w(0.0)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if wide {
                if let Some(position) = s.notes_row_position(&id) {
                    s.put_cursor(position);
                }
                s.notes_inspector = Some(id.clone());
                if !tx.by_keys() {
                    tx.blur();
                }
            } else {
                s.open_notes_row(&id, tx);
            }
        });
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
                &format!("notes-list-action-{id}"),
                p,
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if setup {
                    s.open_ai_notes();
                } else if needs_page {
                    s.select(&id, tx);
                } else {
                    s.request_notes(id.clone(), request);
                }
            }),
        );
    }
    let more = super::more::menu(s, k, m, "row", p, layer);
    let time = roles::meta(at, p);
    // Every row is a card whose first child is the title's row, at any width and with
    // or without an action, so the title keeps its element path (and its keyboard
    // focus) when an action appears or the window crosses the narrow breakpoint.
    let mut top = row().w_full().gap(Space::X12).child(main);
    let mut below = None;
    if narrow {
        // At phone width the action would squeeze the title to about 40px, so it
        // sits under the row text, left-aligned with the title.
        top = top
            .items_start()
            .child(col().items_end().child(more).child(time));
        below = action;
    } else {
        top = top.items_center();
        if let Some(button) = action {
            top = top.child(button);
        }
        top = top.child(row().w(TIME_COL_W).justify_end().child(time));
        if !stack_meta {
            let picture_slot = row().w(PICTURE_COL_W).justify_start();
            let people_slot = row().w(PEOPLE_COL_W).justify_start();
            let people_slot = match people {
                Some(ppl) => people_slot.child(ppl),
                None => people_slot,
            };
            let project_slot = row().w(PROJECT_COL_W).justify_start().min_w(0.0);
            let project_slot = match project {
                Some(pj) => project_slot.child(pj),
                None => project_slot,
            };
            top = top
                .child(picture_slot)
                .child(people_slot)
                .child(project_slot);
        }
        top = top.child(more);
    }
    let hover_id = m.id.clone();
    let mut r = col()
        .w_full()
        .min_h(row_height(Size::ROW))
        .justify_center()
        .gap(Space::X6)
        .px(Space::X10)
        .py(row_height(2.0 * Space::X6) / 2.0)
        .radius(corner(Radius::ROW))
        .on_hover_change(move |s: &mut State, inside, _| {
            if inside {
                s.hovered_meeting = Some(hover_id.clone());
            } else if s.hovered_meeting.as_deref() == Some(hover_id.as_str()) {
                s.hovered_meeting = None;
            }
        })
        .child(top);
    if let Some(button) = below {
        r = r.child(row().w_full().child(button));
    }
    if selected {
        r = r.fill(p.sel);
    } else if keyboard {
        r = r.fill(p.chip);
    } else if hovered {
        r = r.fill(p.card).shadow(1.0, 2.0, p.shadow);
    }
    let mut out = col().key(format!("meeting-row-{}", m.id)).w_full().child(r);
    if let Some(form) = project::form(s, k, &m.id, p) {
        out = out.child(form.mx(10.0).mb(6.0));
    }
    out
}

fn annotation_row(
    s: &State,
    item: &ListItem,
    position: usize,
    (narrow, stack_meta): (bool, bool),
    p: Palette,
) -> El {
    use crate::ui::kit::tokens::{Radius, Size, Space, corner, row_height};
    let ListKind::Annotation {
        catalog_id,
        pictures,
    } = &item.kind
    else {
        return col();
    };
    let Some(note) = s.note_catalog.rows.get(item.index) else {
        return col();
    };
    let at = note
        .at
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    let keyboard = s.shows_cursor_at(position);
    let count = picture_count(*pictures, p);
    let text_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::X2)
        .child(roles::TITLE.line(flat(&note.title), p.ink));
    let id = catalog_id.clone();
    let main = pressable(row().gap(Space::X12).items_center().child(text_col))
        .key(format!("note-{catalog_id}"))
        .press_on_return()
        .label(&note.title)
        .grow(1.0)
        .min_w(0.0)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.open_annotation_catalog_row(&id, tx);
        });
    let time = roles::meta(at, p);
    let mut top = row().w_full().gap(Space::X12).child(main);
    if narrow {
        let mut right = col().items_end().gap(Space::X2).child(time);
        if let Some(c) = count {
            right = right.child(c);
        }
        top = top.items_start().child(right);
    } else {
        top = top
            .items_center()
            .child(row().w(TIME_COL_W).justify_end().child(time));
        if !stack_meta {
            let mut picture_slot = row().w(PICTURE_COL_W).justify_start();
            if let Some(c) = count {
                picture_slot = picture_slot.child(c);
            }
            top = top
                .child(picture_slot)
                .child(el().w(PEOPLE_COL_W))
                .child(el().w(PROJECT_COL_W))
                .child(el().w(Size::ICON_BUTTON));
        } else if let Some(c) = count {
            top = top.child(c);
        }
    }
    let mut r = col()
        .w_full()
        .min_h(row_height(Size::ROW))
        .justify_center()
        .gap(Space::X6)
        .px(Space::X10)
        .py(row_height(2.0 * Space::X6) / 2.0)
        .radius(corner(Radius::ROW))
        .child(top);
    if keyboard {
        r = r.fill(p.chip);
    }
    col()
        .key(format!("note-row-{catalog_id}"))
        .w_full()
        .child(r)
}

/// Meetings from the current calendar week (Monday to today, local time): how many there
/// are, their recorded minutes, and the open tasks filed against them. `today` is a
/// parameter so tests can pin the week without depending on the clock.
///
/// The counts are kept until the day, the list or the tasks change, so hovering and
/// scrolling do not walk every meeting and task again.
fn this_week_stats(s: &State, today: chrono::NaiveDate) -> WeekStats {
    let key = (today, s.list_rev, s.tasks.items_rev);
    if let Some((kept, stats)) = s.week_stats.get()
        && kept == key
    {
        return stats;
    }
    let stats = count_week(s, today);
    s.week_stats.set(Some((key, stats)));
    stats
}

/// Meetings, recorded minutes and open tasks.
type WeekStats = (usize, u64, usize);
/// [`WeekStats`] with the day, list revision and task revision they were counted at.
pub(super) type KeptWeekStats = ((chrono::NaiveDate, u64, u64), WeekStats);

fn count_week(s: &State, today: chrono::NaiveDate) -> WeekStats {
    let week_start = today.week(chrono::Weekday::Mon).first_day();
    let mut ids = std::collections::HashSet::new();
    let mut minutes = 0u64;
    for m in &s.meetings {
        // Read the day in the current zone, the same one `today` comes from.
        let in_week = m.started.as_ref().is_some_and(|t| {
            let date = t.with_timezone(&chrono::Local).date_naive();
            date >= week_start && date <= today
        });
        // A meeting loaded twice (two peer copies of one id) counts once.
        if in_week && ids.insert(m.id.as_str()) {
            minutes = minutes.saturating_add(m.minutes.unwrap_or(0));
        }
    }
    let open: std::collections::HashSet<(&str, usize)> = s
        .tasks
        .all
        .iter()
        .filter(|t| !t.done && ids.contains(t.meeting_id.as_str()))
        .map(|t| (t.meeting_id.as_str(), t.index))
        .collect();
    (ids.len(), minutes, open.len())
}

/// Recorded minutes as the chip prints them: hours to one decimal, `.0` dropped.
fn week_hours(minutes: u64) -> String {
    let hours = format!("{:.1}", minutes as f64 / 60.0);
    format!("{} h", hours.strip_suffix(".0").unwrap_or(&hours))
}

fn week_chip(meetings: usize, minutes: u64, open: usize, p: Palette) -> El {
    use crate::ui::kit::tokens::{Space, corner};
    row()
        .key("meetings-week-chip")
        .items_center()
        .gap(Space::X6)
        .px(Space::X8)
        .py(Space::X4)
        .radius(corner(Space::X8))
        .fill(p.card)
        .child(roles::meta("This week \u{b7}", p))
        .child(roles::meta(plural(meetings, "meeting", "meetings"), p).key("week-meetings"))
        .child(roles::meta("\u{b7}", p))
        .child(roles::meta(week_hours(minutes), p).key("week-recorded"))
        .child(roles::meta("\u{b7}", p))
        .child(roles::meta(plural(open, "open task", "open tasks"), p).key("week-open-tasks"))
}

/// The `i`-th row of the flattened day groups: its group, item, position in
/// the whole list (the keyboard cursor's index) and whether it opens its day.
fn flat_item(s: &State, i: usize) -> Option<(&ListGroup, &ListItem, usize, bool)> {
    let mut position = 0;
    for group in &s.groups {
        if i < position + group.items.len() {
            let within = i - position;
            return Some((group, &group.items[within], position + within, within == 0));
        }
        position += group.items.len();
    }
    None
}

/// Row identities for [`El::virtual_rows_version`]: the day-group order, each
/// row's meeting index, id and title, the search text the hits are cut from,
/// the layout width class, the palette and the font epoch. Unchanged across
/// steady and scroll-only commits, so Rune skips its per-row key calls there.
fn meetings_version(s: &State, narrow: bool, p: Palette) -> (u64, u64, u64) {
    use chrono::Datelike as _;
    let mut hash = super::theme::Fnv::new();
    hash.value(u64::from(narrow));
    hash.text(&s.search.text);
    hash.text(s.notes_inspector.as_deref().unwrap_or_default());
    hash.value(s.meetings_view as u64);
    hash.value(s.meetings_facet as u64);
    hash.value(s.notes_filter.date as u64);
    hash.value(u64::from(s.notes_filter.with_pictures));
    hash.text(s.notes_filter.person_key.as_deref().unwrap_or_default());
    for group in &s.groups {
        match group.date {
            Some(date) => {
                hash.value(1);
                hash.value(i64::from(date.num_days_from_ce()) as u64);
            }
            None => hash.value(0),
        }
        for item in &group.items {
            hash.value(item.index as u64);
            match &item.kind {
                ListKind::Meeting { .. } => {
                    hash.value(1);
                    if let Some(m) = s.meetings.get(item.index) {
                        hash.text(&m.id);
                        hash.text(&m.title);
                    }
                }
                ListKind::Annotation {
                    catalog_id,
                    pictures,
                } => {
                    hash.value(2);
                    hash.text(catalog_id);
                    hash.value(u64::from(*pictures));
                    if let Some(row) = s.note_catalog.rows.get(item.index) {
                        hash.text(&row.title);
                    }
                }
            }
            hash.value(u64::from(item.hit.is_some()));
        }
    }
    (
        hash.finish(),
        super::theme::palette_epoch(&p),
        rune::text::font_epoch(),
    )
}

/// Builds the open row menu's surface into the view's layer. The trigger is
/// built by the virtual row; the surface it returns here is discarded, only
/// the layer entries `more::menu` pushes matter. Only one row menu can be
/// open, and its surface is anchored to its trigger by key, so the view
/// builds it into the real layer while the virtual rows build their
/// triggers; a layout-time build cannot reach the layer, so it uses a
/// scratch layer that is discarded.
fn row_surface(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) {
    let Some(id) = s
        .more_menu
        .as_deref()
        .and_then(|menu| menu.strip_prefix("more-row-"))
    else {
        return;
    };
    if let Some(m) = s.meetings.iter().find(|m| m.id == id) {
        let _ = super::more::menu(s, k, m, "row", p, layer);
    }
}

/// The home page: saved and pending meetings, newest day first, with the Ask bar floating over
/// it. Ask here covers all of them. The day label sits in the gutter beside
/// its day's first row, so flattened rows keep the grouped layout while only
/// rows in the mounted window are built.
pub fn home(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    if s.filter == Filter::Short {
        return short_recordings(s, p, narrow);
    }
    // Bare count `24`, or `shown of total` when filtered or searched (old: `24 meetings`).
    let total = s.list_total_count();
    let shown = s.row_count();
    let filtered = s.filter != Filter::All
        || s.meetings_view != MeetingsView::All
        || s.meetings_facet != MeetingsFacet::Any
        || s.notes_filter.is_active()
        || !s.search.text.trim().is_empty();
    let count = if filtered {
        format!("{shown} of {total}")
    } else {
        format!("{total}")
    };
    let today = chrono::Local::now().date_naive();
    let wide = inspector::wide();
    let detail = wide.then(|| inspector::view(s, p)).flatten();
    let stack_meta = stack_row_meta(wide, detail.is_some());
    let title = row()
        .key("meetings-title-row")
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text_title("Notes", PAGE_TITLE, p))
        .child(roles::meta(count, p))
        .children((wide && detail.is_none()).then(|| {
            let (meetings, minutes, open) = this_week_stats(s, today);
            week_chip(meetings, minutes, open, p)
        }))
        .child(el().grow(1.0))
        .child(new_note_actions(s, k, p, narrow, layer))
        .child(title_more(s, k, p, layer));
    let doc = col()
        .key("home")
        .child(screen_header(title, None, Vec::new(), p))
        .children((s.filter != Filter::All).then(|| {
            link("Show all notes", p)
                .key("filter-clear")
                .self_start()
                .mb(10.0)
                .on_press(|s: &mut State| s.show_all_notes())
        }))
        .children(
            (s.filter == Filter::All && s.search.text.trim().is_empty())
                .then(|| super::ai_notes::setup_card(s, p))
                .flatten(),
        )
        .children(super::project_merge::panel(s, k, p, layer))
        .children(super::area::project_tools(s, k, p, layer))
        .child(toolbar(s, k, p, layer));
    let total = s.row_count();
    let mut list_col = col().w_full().max_w(920.0).min_w(0.0).mt(10.0);
    if total == 0 {
        list_col = list_col.child(list_empty_state(s, p));
    } else {
        let version = (meetings_version(s, narrow, p), wide, stack_meta);
        let kit = k.clone();
        list_col = list_col.child(
            col()
                .key("meetings-rows")
                .w_full()
                .gap(2.0)
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    total,
                    crate::ui::kit::tokens::row_height(crate::ui::kit::tokens::Size::ROW),
                    move |s: &State, i| {
                        flat_item(s, i).map_or_else(
                            || format!("meeting-row-missing-{i}").into(),
                            |(_, item, _, _)| item.outer_row_key(&s.meetings).into(),
                        )
                    },
                    move |s: &State, i| {
                        let Some((group, item, position, first)) = flat_item(s, i) else {
                            return col();
                        };
                        let day_column = if first {
                            let (day, date) = core::day_column(group.date, today);
                            let key = group
                                .date
                                .map_or_else(|| "unknown".into(), |d| d.to_string());
                            col()
                                .key(format!("day-{key}"))
                                // Wide enough for "Wednesday" at the group heading size.
                                .w(DAY_COL_W)
                                .pt(10.0)
                                .child(roles::GROUP.wrap(day, p.ink))
                                .children(
                                    (!date.is_empty()).then(|| roles::META.line(date, p.faint)),
                                )
                        } else {
                            el().w(DAY_COL_W)
                        };
                        let body = match item.kind {
                            ListKind::Meeting { .. } => {
                                let mut scratch = Vec::new();
                                home_row(
                                    s,
                                    &kit,
                                    item,
                                    position,
                                    (narrow, wide, stack_meta),
                                    p,
                                    &mut scratch,
                                )
                            }
                            ListKind::Annotation { .. } => {
                                annotation_row(s, item, position, (narrow, stack_meta), p)
                            }
                        };
                        row()
                            .w_full()
                            .items_start()
                            .gap(crate::ui::kit::tokens::Space::X8)
                            .mt(if first {
                                crate::ui::kit::tokens::Space::X6
                            } else {
                                crate::ui::kit::tokens::Space::X0
                            })
                            .child(day_column)
                            .child(body.grow(1.0).min_w(0.0))
                    },
                )
                .virtual_rows_version(version),
        );
        row_surface(s, k, p, layer);
    }
    let body = doc.child(list_col);
    let content = if wide {
        super::widgets::wide_page_shell(narrow, body, p)
    } else {
        page_shell(body, None, p)
    }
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
    if let Some(note) = &s.notice {
        pane = pane.child(notice_bar(note, p));
    }
    let ask = ask::overlay(s, k, p, "list-scroll", layer);
    let list = pane
        .child(ask::page_scroll(s, content, "list-scroll"))
        .child(ask.pin(Some(0.0), None, Some(0.0), Some(0.0)));
    super::widgets::list_and_panel(list, detail, super::widgets::PANE_WIDTH, false, p)
        .key("notes-split")
}

fn new_note_actions(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let Some(record) = super::screen_recording::entry(s, None, p) else {
        return new_note("notes-new", p, narrow);
    };
    const MENU: &str = "notes-new-actions";
    let open = s.more_menu.as_deref() == Some(MENU);
    if open {
        let start = menu_row("Start a meeting", p, None, None, None)
            .key("notes-new-meeting")
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.more_menu = None;
                super::nav::start_meeting_key(s, tx);
            });
        menu_surface(
            k,
            p,
            layer,
            col().child(start).child(record),
            (MENU, "notes-new", Side::Bottom, Align::End, 240.0),
            |s| s.more_menu = None,
        );
    }
    menu_trigger(new_note_button("notes-new", p, narrow), open, p, |s| {
        s.more_menu = (s.more_menu.as_deref() != Some(MENU)).then(|| MENU.to_owned());
    })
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
/// available), `Deleted notes`, and `Short recordings`.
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
        let mut menu = col().children(mark_screen_row(s, p));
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

/// One toolbar row under the title: the list-local view tabs, the persistent search
/// field, and one Filter button whose popover lists only existing project filters.
fn toolbar(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    row()
        .key("meetings-toolbar")
        .w_full()
        .gap(8.0)
        .items_center()
        .flex_wrap()
        .child(view_tab(
            s,
            "All",
            "meetings-view-all",
            MeetingsView::All,
            p,
        ))
        .child(view_tab(
            s,
            "Mine",
            "meetings-view-mine",
            MeetingsView::Mine,
            p,
        ))
        .child(view_tab(
            s,
            "With others",
            "meetings-view-with-others",
            MeetingsView::WithOthers,
            p,
        ))
        .child(facet_button(
            s,
            "With tasks",
            "meetings-view-with-tasks",
            MeetingsFacet::WithTasks,
            p,
        ))
        .child(facet_button(
            s,
            "With decisions",
            "meetings-view-with-decisions",
            MeetingsFacet::WithDecisions,
            p,
        ))
        .child(el().grow(1.0))
        .child(
            el().w(200.0)
                .child(search_box(s, k, 28.0, "Search notes", p)),
        )
        .child(filter_button(s, k, p, layer))
}

fn facet_button(s: &State, label: &str, key: &str, facet: MeetingsFacet, p: Palette) -> El {
    quiet_button(label, key, p)
        .fill(if s.meetings_facet == facet {
            p.sel
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.meetings_facet = if s.meetings_facet == facet {
                MeetingsFacet::Any
            } else {
                facet
            };
            s.cursor = 0;
            s.refresh_list();
            if !tx.by_keys() {
                tx.blur();
            }
        })
}

fn view_tab(s: &State, label: &str, key: &str, view: MeetingsView, p: Palette) -> El {
    super::widgets::quiet_button(label, key, p)
        .fill(if s.meetings_view == view {
            p.sel
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.set_meetings_view(view);
            // A clicked tab gives focus back to the page, so the arrows and Enter drive the list.
            if !tx.by_keys() {
                tx.blur();
            }
        })
}

fn filter_button(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let open = s.more_menu.as_deref() == Some(FILTER_MENU);
    let mut button = row_button(
        "Filter",
        "meetings-filter",
        super::widgets::ButtonRole::Secondary,
        p,
    );
    if s.filter != Filter::All || s.notes_filter.is_active() {
        button = button.fill(p.sel);
    }
    let trigger = menu_trigger(button, open, p, |s| {
        let same = s.more_menu.as_deref() == Some(FILTER_MENU);
        if !same {
            s.rebuild_notes_filter_people();
        }
        s.more_menu = (!same).then(|| FILTER_MENU.to_string());
    });
    if open {
        let on = s.config.features.projects;
        let mut names: Vec<&String> = s.nav.project_counts.keys().filter(|_| on).collect();
        names.sort();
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
        menu = menu.child(super::widgets::menu_separator(p));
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
    if let Some(note) = &s.notice {
        pane = pane.child(notice_bar(note, p));
    }
    pane.child(scroll(
        col().w_full().items_center().child(doc),
        "list-scroll",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::WIDE_WIDTH;

    fn fixture() -> Meeting {
        Meeting::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tools/ui-fixtures/screens/meetings/1793955600000-1"),
        )
        .unwrap()
    }

    #[test]
    fn meetings_version_changes_with_the_width_class() {
        let state = home_state(solo_meeting());
        let p = super::super::theme::palette(false);
        assert_eq!(
            meetings_version(&state, false, p),
            meetings_version(&state, false, p)
        );
        assert_ne!(
            meetings_version(&state, false, p),
            meetings_version(&state, true, p),
            "resizing across the breakpoint reused the other width's rows"
        );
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
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: title.to_lowercase(),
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
    fn day_column_shows_the_day_beside_the_rows() {
        crate::test_paths::isolate();
        let today = chrono::Local::now().date_naive();
        let mut meetings = trio_meetings();
        for (meeting, offset) in meetings.iter_mut().zip([0, 1, 3]) {
            meeting.started = (today - chrono::Days::new(offset))
                .and_hms_opt(12, 0, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single();
        }
        let keys: Vec<_> = meetings
            .iter()
            .map(|m| {
                (
                    format!("day-{}", m.started.unwrap().date_naive()),
                    format!("meeting-{}", m.id),
                )
            })
            .collect();
        let mut rt = render_home(home_state(meetings), 390.0);
        rt.settle_all();
        rt.frame(0.0);
        for (day, meeting) in keys {
            let (day_x, _) = rt.find(&day).unwrap();
            let (meeting_x, _) = rt.find(&meeting).unwrap();
            assert!(day_x < meeting_x);
        }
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
    fn writing_summary_rows_read_writing_the_summary_now() {
        for raw in [r#"{"state":"running"}"#, r#"{"state":"queued"}"#] {
            let rt = summary_job_home(raw);
            let elements = rt.elements();
            assert!(
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Writing the summary now."))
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

    #[test]
    fn row_metadata_placement_follows_the_list_width() {
        let cases = [
            ("phone", 390.0, false, true, true),
            ("900 non-wide", 900.0, false, true, false),
            ("below wide", WIDE_WIDTH - 1.0, false, true, false),
            ("wide closed", WIDE_WIDTH, false, false, false),
            ("wide open", WIDE_WIDTH, true, true, false),
            (
                "below open threshold",
                INLINE_META_MIN_LIST_W + crate::ui::widgets::PANE_WIDTH - 1.0,
                true,
                true,
                false,
            ),
            (
                "at open threshold",
                INLINE_META_MIN_LIST_W + crate::ui::widgets::PANE_WIDTH,
                true,
                false,
                false,
            ),
        ];
        for (name, width, open_inspector, expect_stacked, expect_action_below) in cases {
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
                state.sidebar_open.set(false);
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
                state.notes_inspector = open_inspector.then(|| id.clone());

                let mut rt = render_home(state, width);
                rt.settle_all();
                rt.frame(0.0);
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
                            project_rect[0] >= title_rect[0] + title_rect[2],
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

    /// A meeting on `date` at noon with recorded `minutes`, so the week chip can count it.
    /// Saved (not "No summary yet"), so its row renders content like a real meeting's.
    fn week_meeting(id: &str, date: chrono::NaiveDate, minutes: Option<u64>) -> Meeting {
        week_meeting_at(id, date, (12, 0), minutes)
    }

    fn week_meeting_at(
        id: &str,
        date: chrono::NaiveDate,
        (hour, min): (u32, u32),
        minutes: Option<u64>,
    ) -> Meeting {
        let mut meeting = synthetic_meeting(id, "Invented standup");
        meeting.summary_raw = "{}".into();
        meeting.started = date
            .and_hms_opt(hour, min, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .single();
        meeting.minutes = minutes;
        meeting
    }

    fn week_task(meeting_id: &str, index: usize, done: bool) -> core::TaskItem {
        core::TaskItem {
            meeting_id: meeting_id.into(),
            meeting_title: "Invented standup".into(),
            meeting_date: None,
            meeting_rank: 1,
            index,
            task: format!("Invented task {index}"),
            stable_id: format!("task-{index}"),
            title: format!("Invented task {index}"),
            description: String::new(),
            status: Default::default(),
            waiting_on: None,
            waiting_label: None,
            subtasks: Vec::new(),
            team: String::new(),
            owner: None,
            due: None,
            due_date: None,
            due_default: false,
            stamp: None,
            project: core::UNSORTED.into(),
            area_id: None,
            mine: None,
            done,
            edited: false,
            manual: false,
        }
    }

    /// Renders the wide list with fixtures built for today's date. Builds again if midnight
    /// passed during the render, so the fixtures and the chip agree on the week.
    fn render_this_week(build: impl Fn(chrono::NaiveDate) -> State) -> rune::Runtime<State> {
        loop {
            let today = chrono::Local::now().date_naive();
            let mut rt = render_home(build(today), 1334.0);
            rt.settle_all();
            rt.frame(0.0);
            if chrono::Local::now().date_naive() == today {
                return rt;
            }
        }
    }

    /// Check each keyed value so swapped stats fail.
    fn assert_stat(rt: &rune::Runtime<State>, key: &str, expected: &str) {
        let elements = rt.elements();
        let stat = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap();
        assert_eq!(stat.text.as_deref(), Some(expected), "{key}");
    }

    #[test]
    fn week_chip_counts_meetings_hours_and_open_tasks() {
        crate::test_paths::isolate();
        let rt = render_this_week(|today| {
            let monday = today.week(chrono::Weekday::Mon).first_day();
            let before = monday - chrono::Days::new(7);
            let mut state = home_state(vec![
                week_meeting("1793955600000-1", monday, Some(60)),
                week_meeting("1793955600000-2", today, Some(30)),
                week_meeting("1793955600000-3", before, Some(600)),
            ]);
            state.tasks.all = vec![
                week_task("1793955600000-1", 0, false),
                week_task("1793955600000-1", 1, false),
                week_task("1793955600000-1", 2, true),
                week_task("1793955600000-2", 0, false),
                week_task("1793955600000-3", 0, false),
                week_task("1793955600000-3", 1, false),
            ];
            state
        });
        let elements = rt.elements();
        let chip = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meetings-week-chip"))
            .expect("weekly stats chip");
        let prefix = format!("{}/", chip.path);
        let texts: Vec<_> = elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text.as_deref())
            .collect();
        assert_eq!(
            texts.join(" "),
            "This week \u{b7} 2 meetings \u{b7} 1.5 h \u{b7} 3 open tasks"
        );
        assert_stat(&rt, "week-meetings", "2 meetings");
        assert_stat(&rt, "week-recorded", "1.5 h");
        assert_stat(&rt, "week-open-tasks", "3 open tasks");
    }

    #[test]
    fn week_chip_excludes_other_weeks_and_done_tasks() {
        crate::test_paths::isolate();
        let rt = render_this_week(|today| {
            let monday = today.week(chrono::Weekday::Mon).first_day();
            let before = monday - chrono::Days::new(1);
            let mut state = home_state(vec![
                week_meeting("1793955600000-1", monday, Some(60)),
                week_meeting("1793955600000-2", before, Some(120)),
            ]);
            state.tasks.all = vec![
                week_task("1793955600000-1", 0, true),
                week_task("1793955600000-2", 0, false),
            ];
            state
        });
        assert_stat(&rt, "week-meetings", "1 meeting");
        assert_stat(&rt, "week-recorded", "1 h");
        assert_stat(&rt, "week-open-tasks", "0 open tasks");
    }

    #[test]
    fn week_stats_run_monday_to_today_and_count_a_copied_meeting_once() {
        crate::test_paths::isolate();
        let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 11, d).unwrap();
        // Wednesday 25 November 2026; the week starts Monday 23.
        let today = day(25);
        let mut state = home_state(vec![
            week_meeting_at("1793955600000-1", day(22), (23, 30), Some(500)),
            week_meeting_at("1793955600000-2", day(23), (0, 0), Some(60)),
            week_meeting_at("1793955600000-2", day(23), (0, 0), Some(60)),
            week_meeting("1793955600000-3", today, Some(30)),
            week_meeting("1793955600000-4", day(26), Some(45)),
            week_meeting("1793955600000-5", today, Some(u64::MAX)),
        ]);
        state.tasks.all = vec![
            week_task("1793955600000-1", 0, false),
            week_task("1793955600000-2", 0, false),
            week_task("1793955600000-2", 0, false),
            week_task("1793955600000-2", 1, true),
            week_task("1793955600000-3", 0, false),
            week_task("1793955600000-4", 0, false),
        ];
        assert_eq!(this_week_stats(&state, today), (3, u64::MAX, 2));
        state.meetings.pop();
        state.refresh_list();
        assert_eq!(this_week_stats(&state, today), (2, 90, 2));
    }

    #[test]
    fn week_chip_hides_below_900px() {
        crate::test_paths::isolate();
        let mut narrow_rt = render_home(home_state(solo_meeting()), 800.0);
        narrow_rt.settle_all();
        narrow_rt.frame(0.0);
        assert!(narrow_rt.find("meetings-week-chip").is_none());
        let wide = home_state(solo_meeting());
        wide.sidebar_open.set(false);
        let mut wide_rt = render_home(wide, 1200.0);
        wide_rt.settle_all();
        wide_rt.frame(0.0);
        assert!(wide_rt.find("meetings-week-chip").is_some());
    }

    #[test]
    fn week_chip_and_notes_header_use_the_shared_page_shell() {
        crate::test_paths::isolate();
        let state = home_state(solo_meeting());
        state.sidebar_open.set(true);
        let mut rt = render_home(state, 1320.0);
        rt.settle_all();
        rt.frame(0.0);
        let rect = |rt: &rune::Runtime<State>, key| rt.presented(key).unwrap().0;
        let frame = rect(&rt, "page-frame");
        let header = rect(&rt, "screen-header");
        assert!(rt.find("meetings-week-rail").is_none());
        let chip = rect(&rt, "meetings-week-chip");
        assert_eq!((header[0] - frame[0], header[2]), (32.0, 976.0));
        assert!(chip[0] + chip[2] <= header[0] + header[2]);
        assert!(chip[1] >= header[1] && chip[1] + chip[3] <= header[1] + header[3]);

        rt.update(|s, _| s.sidebar_open.set(false));
        rt.set_viewport((1032.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let frame = rect(&rt, "page-frame");
        let body = rect(&rt, "home");
        assert_eq!((body[0] - frame[0], body[2]), (16.0, 640.0));
        assert!(rt.find("meetings-week-chip").is_none());

        rt.set_viewport((WIDE_WIDTH, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let body = rect(&rt, "home");
        assert_eq!(body[2], WIDE_WIDTH - 64.0);
        assert!(rt.find("meetings-week-chip").is_some());

        rt.set_viewport((360.0, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let shell = rect(&rt, "page-shell");
        let header = rect(&rt, "screen-header");
        assert_eq!((header[0] - shell[0], header[2]), (16.0, 328.0));
        assert!(rt.find("meetings-week-chip").is_none());
    }

    #[test]
    fn week_chip_hides_just_below_the_breakpoint_at_scaled_widths() {
        crate::test_paths::isolate();
        for (width, scale, docked) in [(1039.5, 2.0, false), (1244.8, 1.25, true)] {
            let state = home_state(solo_meeting());
            state.sidebar_open.set(docked);
            let mut rt = render_home(state, width);
            rt.set_viewport((width, 900.0), scale);
            rt.settle_all();
            rt.frame(0.0);

            assert!(
                rt.find("meetings-week-chip").is_none(),
                "window {width} at scale {scale}"
            );
            let rect = |key| rt.presented(key).unwrap().0;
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
    fn wide_note_selection_previews_then_opens() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 1320.0);
        settle(&mut rt);
        let target = "meeting-1793955600000-2";
        tap(&mut rt, target);
        assert!(rt.state.selected.is_none());
        let drawer = rt.presented("notes-inspector").unwrap().0;
        assert_eq!(drawer[1], rt.presented("meeting-pane").unwrap().0[1]);
        assert!(drawer[0] + drawer[2] <= 1320.5);
        let elements = rt.elements();
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
        };
        assert_eq!(
            find("notes-inspector-title").text.as_deref(),
            Some("Invented clover review")
        );
        let top = find(target).path.rsplit_once('/').unwrap().0;
        let card = top.rsplit_once('/').unwrap().0;
        assert_eq!(
            elements.iter().find(|e| e.path == card).unwrap().fill,
            super::super::theme::palette(true).sel
        );
        tap(&mut rt, "notes-inspector-open");
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
        assert!(rt.state.notes_inspector.is_none());
    }

    #[test]
    fn selecting_a_preview_then_going_home_clears_the_inspector() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 1320.0);
        settle(&mut rt);
        tap(&mut rt, "meeting-1793955600000-2");
        assert!(rt.presented("notes-inspector").is_some());
        rt.update(|s, tx| s.select("1793955600000-2", tx));
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
        assert!(rt.state.notes_inspector.is_none());
        rt.update(|s, _| s.go_home());
        settle(&mut rt);
        assert!(rt.state.page() == super::super::nav::Page::Home);
        assert!(rt.state.notes_inspector.is_none());
        assert!(rt.presented("notes-inspector").is_none());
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
        assert!(rt.state.notes_inspector.is_none());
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
    fn back_to_notes_returns_focus_to_the_opening_row() {
        assert_notes_focus_returns(|rt| tap(rt, "meeting-back"));
    }

    #[test]
    fn wide_row_click_returns_escape_and_enter_to_the_list() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 1320.0);
        settle(&mut rt);
        let target = "meeting-1793955600000-2";
        tap(&mut rt, target);
        assert!(rt.presented("notes-inspector").is_some());
        key(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(rt.presented("notes-inspector").is_none());
        assert!(rt.state.selected.is_none());
        tap(&mut rt, target);
        assert!(rt.presented("notes-inspector").is_some());
        key(&mut rt, Key::Enter);
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-2"));
        assert!(rt.state.notes_inspector.is_none());
    }

    #[test]
    fn note_preview_dismisses_and_tracks_filtered_rows() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 1320.0);
        settle(&mut rt);
        let target = "meeting-1793955600000-1";
        tap(&mut rt, target);
        tap(&mut rt, "notes-inspector-close");
        assert!(rt.presented("notes-inspector").is_none());
        tap(&mut rt, target);
        key(&mut rt, Key::Escape);
        settle(&mut rt);
        assert!(rt.presented("notes-inspector").is_none());
        tap(&mut rt, target);
        tap(&mut rt, "meetings-view-with-tasks");
        assert!(rt.state.notes_inspector.is_none());
        assert!(rt.presented("notes-inspector").is_none());
    }

    #[test]
    fn phone_note_selection_opens_directly() {
        crate::test_paths::isolate();
        let mut rt = render_home(home_state(trio_meetings()), 390.0);
        tap(&mut rt, "meeting-1793955600000-1");
        assert_eq!(rt.state.selected.as_deref(), Some("1793955600000-1"));
        assert!(rt.presented("notes-inspector").is_none());
    }

    fn tap(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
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
    fn title_row_shows_the_inline_count_and_no_short_tab() {
        let elements = title_snapshot(trio_meetings(), "");
        let under = under(&elements);
        assert!(under.iter().any(|e| e.text.as_deref() == Some("Notes")));
        assert!(under.iter().any(|e| e.text.as_deref() == Some("3")));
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
    fn title_count_shows_shown_of_total_when_searched() {
        let elements = title_snapshot(trio_meetings(), "blueberry");
        let under = under(&elements);
        assert!(under.iter().any(|e| e.text.as_deref() == Some("1 of 3")));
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
    fn toolbar_holds_view_tabs_search_and_filter() {
        let state = home_state(vec![synthetic_meeting(
            "1793955600000-1",
            "Invented blueberry standup",
        )]);
        let elements = render_home(state, 1334.0).elements();
        let bar = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("meetings-toolbar"))
            .expect("toolbar row");
        let prefix = format!("{}/", bar.path);
        // The search field is persistent (new): it shows while empty and unfocused.
        for key in [
            "meetings-view-all",
            "meetings-view-mine",
            "meetings-view-with-others",
            "meetings-view-with-tasks",
            "meetings-view-with-decisions",
            "search",
            "meetings-filter",
        ] {
            assert!(
                elements
                    .iter()
                    .filter(|e| e.path.starts_with(&prefix))
                    .any(|e| e.key.as_deref() == Some(key)),
                "{key} is in the toolbar"
            );
        }
    }

    #[test]
    fn toolbar_click_leaves_the_list_keys_live() {
        let mut state = home_state(vec![
            synthetic_meeting("1793955600000-1", "Invented blueberry standup"),
            synthetic_meeting("1793955600000-2", "Invented clover review"),
        ]);
        for meeting in &mut state.meetings {
            meeting.summary.todo.push(core::Todo {
                task: "Invented follow-up".into(),
                ..Default::default()
            });
        }
        let mut rt = render_home(state, 1334.0);
        tap(&mut rt, "meetings-view-with-tasks");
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
    fn new_note_fits_and_invokes_ctrl_n_without_a_menu() {
        crate::test_paths::isolate();
        for width in [1320.0, 390.0] {
            let mut rt = render_home(blocked_listener_state(), width);
            settle(&mut rt);
            let [x, y, w, h] = rt.presented("notes-new").unwrap().0;
            let [left, top, span, height] = rt.presented("meetings-title-row").unwrap().0;
            assert!(w > 0.0 && h > 0.0 && x >= left && y >= top);
            assert!(x + w <= (left + span).min(width) + 0.5 && y + h <= top + height + 0.5);
            assert!(x + w <= rt.presented("meetings-title-more").unwrap().0[0]);
            tap(&mut rt, "notes-new");
            assert!(rt.state.more_menu.is_none());
            assert!(rt.find("notes-new-actions-menu").is_none());
            assert_eq!(
                rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
                Some("Checking the meeting listener")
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
        assert!(rt.find("notice-dismiss").is_some());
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
    fn new_note_reports_the_same_listener_block_as_ctrl_n() {
        crate::test_paths::isolate();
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
        let mut rt = render_home(state, 1320.0);
        tap(&mut rt, "notes-new");
        assert!(rt.state.more_menu.is_none());
        assert_eq!(
            rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
            Some("Checking the meeting listener")
        );
        assert!(!rt.state.hex_record_busy() && !rt.state.on_live());
    }

    #[test]
    fn new_note_clears_open_menus_and_reports_block() {
        crate::test_paths::isolate();
        for (trigger, menu) in [
            ("meetings-title-more", TITLE_MENU),
            ("meetings-filter", FILTER_MENU),
        ] {
            let mut rt = render_home(blocked_listener_state(), 1320.0);
            tap(&mut rt, trigger);
            assert_eq!(rt.state.more_menu.as_deref(), Some(menu));
            assert!(rt.find(&format!("{menu}-menu")).is_some());
            tap(&mut rt, "notes-new");
            if rt.state.toast.is_none() {
                tap(&mut rt, "notes-new");
            }
            assert!(rt.state.more_menu.is_none());
            assert!(rt.find(&format!("{menu}-menu")).is_none());
            assert_eq!(
                rt.state.toast.as_ref().map(|(text, _)| text.as_str()),
                Some("Checking the meeting listener")
            );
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

    #[test]
    fn kept_week_stats_follow_the_list_the_tasks_and_the_day() {
        let today = chrono::Local::now().date_naive();
        let mut state = home_state(vec![week_meeting("a", today, Some(30))]);
        state.tasks.all = vec![week_task("a", 0, false)];
        state.tasks.items_changed();
        assert_eq!(this_week_stats(&state, today), (1, 30, 1));

        state.meetings.push(week_meeting("b", today, Some(15)));
        state.refresh_list();
        assert_eq!(this_week_stats(&state, today), (2, 45, 1));

        state.tasks.all[0].done = true;
        state.tasks.items_changed();
        assert_eq!(this_week_stats(&state, today), (2, 45, 0));

        let later = today + chrono::TimeDelta::days(14);
        assert_eq!(this_week_stats(&state, later), (0, 0, 0));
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
    fn ctrl_shift_c_copies_the_open_note_or_the_row_under_the_cursor() {
        let copied = |rt: &rune::Runtime<State>| rt.state.toast.clone().map(|(text, _)| text);
        let mut rt = render_home(home_state(solo_meeting()), 1334.0);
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
        let (mut rt, clipboard) = list_with_clipboard(home_state(trio_meetings()));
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
        tap(&mut rt, "meetings-view-with-tasks");
        assert_eq!(rt.state.row_count(), 1);
        assert!(rt.find("meeting-1793955600000-1").is_some());
        rt.update(|s, _| {
            s.search.text = "juniper".into();
            s.refresh_list();
        });
        assert_eq!(rt.state.row_count(), 0);
        settle(&mut rt);
        tap(&mut rt, "meetings-view-with-tasks");
        assert!(rt.state.meetings_facet == MeetingsFacet::Any);
        assert_eq!(rt.state.row_count(), 1);
        assert!(rt.find("meeting-1793955600000-3").is_some());
    }

    #[test]
    fn with_empty_view_offers_all_and_go_meetings_resets_the_view() {
        let mut rt = render_home(home_state(solo_meeting()), 1334.0);
        tap(&mut rt, "meetings-view-with-decisions");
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
        tap(&mut rt, "meetings-view-with-decisions");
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
        tap(&mut rt, "meetings-view-with-tasks");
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
        tap(&mut rt, "meetings-view-with-decisions");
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
        let last_key = format!("meeting-{}", state.meetings[last].id);
        let mut rt = rune::Runtime::new(
            state,
            super::super::view,
            (390.0, 900.0),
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
        assert!(picture_count(0, p).is_none());
        assert!(picture_count(1, p).is_some());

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
}
