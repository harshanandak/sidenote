//! Finished meetings default to Reading, with a tabbed main column and an independent action rail.
use super::{
    State, ask, icons,
    kit::tokens::{Radius, Size, Space, corner},
    list::{flat, text_title},
    more, project, roles,
    theme::{self, Palette},
    todo,
    widgets::{
        COLUMN as READING_COLUMN, RAIL, RAIL_GAP, SIDE_GUTTER, WIDE_GUTTER, WIDE_WIDTH, chip,
        hairline, heading, notice_bar, page_notices, page_shell, panel_top, point_row, pressable,
        quiet_button, screen_header, scroll, spaced_caps,
    },
};
use crate::ui::kit::line_input::LineInput;
use rune::{El, GrowthSpec, Key, Span, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};
use sidenote::core::{self, Meeting, Point};
use std::{borrow::Cow, ops::Range, rc::Rc, sync::Arc};
pub(super) mod note_frame;
pub(super) mod paragraphs;
pub(in crate::ui) mod partial;
pub(super) mod personal;
pub(super) mod reading;
mod sections;
pub(super) mod speaker_names;
pub(super) mod to_close;
pub(super) mod transcribe_again;

struct CachedSavedParts {
    editable: bool,
    state_dir: std::path::PathBuf,
    meeting_id: String,
    lines: std::sync::Weak<[core::Line]>,
    mutation_generation: u64,
    parts: Arc<[core::meeting_parts::Part]>,
}

pub struct ReadingUi {
    pub custom: bool,
    pub instructions_pending: bool,
    summary_template_standard: Option<(String, bool)>,
    pub tabs: bool,
    pub(super) side_panel_open: bool,
    pub time_open: bool,
    pub status_open: bool,
    pub(super) rail: reading::RailVisit,
    sections: std::cell::RefCell<sections::Visit>,
    transcript: std::cell::RefCell<paragraphs::ParagraphCache>,
    transcript_window: std::cell::RefCell<Option<Rc<TranscriptWindow>>>,
    saved_parts: std::cell::RefCell<Option<Box<CachedSavedParts>>>,
    transcript_anchor: Option<(String, bool, String)>,
    pub(super) suggestions: speaker_names::Suggestions,
    naming: Option<speaker_names::Naming>,
    pub(in crate::ui) memory_warning: Option<String>,
    pub(in crate::ui) partial: partial::Preview,
    pub window_h: std::cell::Cell<f32>,
}
impl ReadingUi {
    pub fn new(root: &std::path::Path) -> Self {
        let custom = sidenote::core::agent_instructions::load(root)
            .ok()
            .is_some_and(|s| {
                s.get(sidenote::core::agent_instructions::Agent::Notes)
                    .is_some()
            });
        let side_panel_open = core::UiPrefs::load(root).meeting_side_panel_open;
        Self {
            custom,
            instructions_pending: false,
            ..Self::preview(side_panel_open)
        }
    }

    pub(super) fn preview(side_panel_open: bool) -> Self {
        Self {
            custom: false,
            instructions_pending: true,
            summary_template_standard: None,
            tabs: false,
            side_panel_open,
            time_open: false,
            status_open: false,
            rail: reading::RailVisit::default(),
            sections: Default::default(),
            transcript: Default::default(),
            transcript_window: Default::default(),
            saved_parts: Default::default(),
            transcript_anchor: None,
            suggestions: Default::default(),
            naming: None,
            memory_warning: None,
            partial: partial::Preview::default(),
            window_h: std::cell::Cell::new(800.0),
        }
    }

    /// Reads the highlights again when the saved transcript is next drawn.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(in crate::ui) fn highlights_changed(&self) {
        self.transcript_window.replace(None);
    }

    pub(in crate::ui) fn refresh_summary_template(
        &mut self,
        root: &std::path::Path,
        meeting_id: &str,
    ) {
        let standard = core::UiPrefs::load(root)
            .meeting_summary_templates
            .get(meeting_id)
            .is_some_and(|choice| choice == "standard");
        self.summary_template_standard = Some((meeting_id.to_owned(), standard));
    }

    pub(super) fn summary_template_is_standard(&self, meeting_id: &str) -> bool {
        if let Some((cached_id, standard)) = &self.summary_template_standard
            && cached_id == meeting_id
        {
            return *standard || !self.custom;
        }
        !self.custom
    }

    fn cached_saved_parts(
        &self,
        meeting_id: &str,
        lines: &Arc<[core::Line]>,
    ) -> Arc<[core::meeting_parts::Part]> {
        let state_dir = core::state_dir();
        let mutation_generation = core::mutation_generation();
        let lines = Arc::downgrade(lines);
        let mut slot = self.saved_parts.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.meeting_id == meeting_id
            && cached.state_dir == state_dir
            && cached.mutation_generation == mutation_generation
            && cached.lines.ptr_eq(&lines)
        {
            return Arc::clone(&cached.parts);
        }
        let record = core::meeting_parts::read(&state_dir, meeting_id);
        let editable = record
            .as_ref()
            .is_ok_and(|m| personal::finished(m.as_ref()));
        let saved = record.ok().flatten();
        let parts: Arc<[core::meeting_parts::Part]> =
            saved.map_or_else(Vec::new, |session| session.parts).into();
        *slot = Some(Box::new(CachedSavedParts {
            editable,
            state_dir,
            meeting_id: meeting_id.to_owned(),
            lines,
            mutation_generation,
            parts: Arc::clone(&parts),
        }));
        parts
    }
}

/// The main column's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Summary,
    Steps,
    Notes,
    Transcript,
}

/// The saved page's views. Indices 0..3 stay pinned to Summary / Your notes / Transcript for
/// existing tests; index 3 is Steps, rendered between Summary and Your notes when present.
pub(super) const MEETING_TAB_LABELS: [&str; 4] = ["Summary", "Your notes", "Transcript", "Steps"];
/// Element keys for the reading switch, in the same order as [`MEETING_TAB_LABELS`].
pub(super) const READING_TAB_KEYS: [&str; 4] = [
    "segment0",
    "segment1",
    "meeting-transcript",
    "meeting-steps",
];
/// Element keys for the legacy tab row, in the same order as [`MEETING_TAB_LABELS`].
pub(super) const LEGACY_TAB_KEYS: [&str; 4] =
    ["tab-summary", "tab-notes", "tab-transcript", "tab-steps"];

/// Shared width for the Ask stack and the live page.
pub const COLUMN: f32 = 620.0;
/// The widest the other reading pages get; lines stay near 80 characters.
pub const PAGE_COLUMN: f32 = 760.0;

/// Use the phone layout below this page width.
pub const PHONE: f32 = 600.0;
/// The phone layout's page gutter.
pub const PHONE_SIDE: f32 = SIDE_GUTTER;

/// The width the meeting page has beside the sidebar.
fn page_w(s: &State) -> f32 {
    s.app_w.get() - super::nav::width(s)
}

/// Below the desktop grid and its gutters, tasks sit under the notes.
pub fn wide(s: &State) -> bool {
    page_w(s) >= WIDE_WIDTH
}

/// Show desktop section marks when the wide gutter fits on both sides of the reading column.
pub fn strip(s: &State) -> bool {
    page_w(s) >= READING_COLUMN + 2.0 * WIDE_GUTTER
}

pub fn phone(s: &State) -> bool {
    page_w(s) < PHONE
}

/// Inner padding for the fluid column. The fixed grid gets its margins from centering.
pub fn gutter(s: &State) -> f32 {
    if strip(s) {
        0.0
    } else {
        SIDE_GUTTER.max((page_w(s) - READING_COLUMN) / 2.0)
    }
}

/// The one page frame shared by the live and saved meeting pages.
#[derive(Clone, Copy)]
pub(in crate::ui) struct MeetingFrame {
    pub(in crate::ui) wide: bool,
    pub(in crate::ui) strip: bool,
    pub(in crate::ui) phone: bool,
    pub(in crate::ui) side: f32,
    pub(in crate::ui) back_overhang: Option<f32>,
}

impl MeetingFrame {
    pub(in crate::ui) fn new(s: &State) -> Self {
        let wide = wide(s);
        let strip = strip(s);
        let phone = phone(s);
        let side = gutter(s);
        let back_overhang = (!phone && (strip || side >= 30.0)).then_some(if wide {
            ((page_w(s) - WIDE_WIDTH) / 2.0 + WIDE_GUTTER).min(38.0)
        } else if strip {
            ((page_w(s) - READING_COLUMN) / 2.0).min(38.0)
        } else {
            side.min(38.0)
        });
        Self {
            wide,
            strip,
            phone,
            side,
            back_overhang,
        }
    }

    /// The rail slot reserved on wide panes when the right panel is open.
    pub(super) fn rail_slot(&self, rail_open: bool) -> f32 {
        if self.wide && rail_open {
            RAIL_GAP + RAIL
        } else {
            0.0
        }
    }

    /// How far the strip body reaches past the wide gutter for the back button.
    pub(super) fn strip_extra(&self) -> f32 {
        self.back_overhang
            .map_or(0.0, |overhang| (overhang - WIDE_GUTTER).max(0.0))
    }

    /// The body column width: the reading column on strip panes, the fluid width otherwise.
    pub(super) fn column_w(&self, s: &State) -> f32 {
        if self.strip {
            READING_COLUMN
        } else {
            (page_w(s) - 2.0 * self.side).max(0.0)
        }
    }

    /// The strip notes column width, including the section-marks gutter.
    pub(super) fn strip_notes_w(&self) -> f32 {
        WIDE_GUTTER + READING_COLUMN + self.strip_extra()
    }

    /// The strip body width, including the wide rail slot only when the panel is open.
    pub(super) fn strip_body_w(&self, rail_open: bool) -> f32 {
        self.strip_notes_w() + self.rail_slot(rail_open)
    }

    /// Centre `content` on the body column, with the marks gutter around it.
    /// Its box also holds the back button's overhang, as padding.
    pub(super) fn wrap(&self, content: El, key: &'static str) -> El {
        let overhang = self.back_overhang.unwrap_or(0.0);
        let content = content.pl(overhang);
        if self.strip {
            let extra = self.strip_extra();
            let notes_w = self.strip_notes_w();
            let body_w = self.strip_body_w(false);
            row().w_full().justify_center().child(
                row()
                    .key(key)
                    .w(body_w)
                    .min_w(body_w)
                    .max_w(body_w)
                    .ml(-WIDE_GUTTER / 2.0 - extra)
                    .mr(WIDE_GUTTER / 2.0)
                    .child(
                        col()
                            .w(notes_w)
                            .min_w(notes_w)
                            .max_w(notes_w)
                            .pl((WIDE_GUTTER - overhang).max(0.0))
                            .child(content.w(READING_COLUMN + overhang)),
                    ),
            )
        } else {
            col()
                .w_full()
                .pl(self.side - overhang)
                .pr(self.side)
                .child(content)
        }
    }
}

fn chips(s: &State, k: &Kit, m: &Meeting, p: Palette, layer: &mut Vec<El>) -> El {
    let mut r = row().flex_wrap().items_center().gaps(6.0, 6.0);
    let when = m
        .started
        .map(|t| t.format("%a %-d %b %Y, %H:%M").to_string());
    let people = match m.summary.people.len() {
        0 => None,
        1..=3 => Some(m.summary.people.join(", ")),
        n => Some(format!(
            "{}, {} and {} more",
            m.summary.people[0],
            m.summary.people[1],
            n - 2
        )),
    };
    for c in [
        when,
        m.minutes.map(|n| {
            if n >= 60 && n % 60 == 0 {
                format!("{} h", n / 60)
            } else if n >= 60 {
                format!("{} h {} min", n / 60, n % 60)
            } else {
                format!("{n} min")
            }
        }),
        Some(m.summary.kind.clone()),
        people,
        m.device.as_ref().map(|device| format!("from {device}")),
    ]
    .into_iter()
    .flatten()
    .filter(|c| !c.is_empty())
    {
        r = r.child(chip(c, p));
    }
    if let Some(c) = project::chip(s, k, &m.id, p, layer) {
        r = r.child(c);
    }
    r
}

/// "6 decisions · 9 to do · 3 still open", each part a jump to its section.
fn counts(m: &Meeting, p: Palette) -> El {
    let decided = m.points().filter(|pt| pt.kind == "decided").count();
    let parts = [
        (
            decided,
            if decided == 1 {
                "decision"
            } else {
                "decisions"
            },
            p.ok,
            "sec-decisions",
        ),
        (m.summary.todo.len(), "tasks", p.ink, "sec-todo"),
        (
            m.summary.to_settle.len(),
            "still open",
            p.open,
            "sec-settle",
        ),
    ];
    let mut r = row().flex_wrap().items_center().gaps(4.0, 4.0).mt(14.0);
    for (i, (n, name, ink, target)) in parts.into_iter().enumerate() {
        if i > 0 {
            r = r.child(roles::SMALL.wrap("\u{b7}", p.faint));
        }
        let content = format!("{n} {name}");
        let number_end = n.to_string().len();
        let body = text(content.clone())
            .font(roles::SMALL.style())
            .color(p.soft)
            .spans(vec![
                Span::new(0, number_end)
                    .weight(600.0)
                    .color(if n == 0 { p.faint } else { ink }),
            ]);
        // A zero has no section to jump to, so it stays plain text.
        let part = if n == 0 {
            body.key(format!("card-{target}")).px(4.0)
        } else {
            pressable(body)
                .key(format!("card-{target}"))
                .label(content)
                .px(4.0)
                .radius(corner(5.0))
                .hover(p.chip)
                .on_press(move |_s: &mut State, tx: &mut rune::Tx| tx.scroll_key_to(target, 12.0))
        };
        r = r.child(part);
    }
    r
}

fn plain_point(kind: &str, text: &str, who: Option<String>) -> Point {
    Point {
        kind: kind.into(),
        text: text.into(),
        who,
        at: Vec::new(),
    }
}

fn points(rows: Vec<El>) -> El {
    col().w_full().gap(2.0).children(rows)
}

fn topic(s: &State, ti: usize, title: &str, pts: &[Point], p: Palette) -> El {
    let mut c = col()
        .key(format!("topic-{}", ti + 1))
        .w_full()
        .gap(2.0)
        .child(roles::TITLE.wrap(title, p.ink).mt(24.0).mb(4.0));
    for (pi, pt) in pts.iter().enumerate() {
        let key = format!("pt-{ti}-{pi}");
        let from = s.back.as_deref() == Some(key.as_str());
        c = c.child(point_row(pt, key, None, from, p));
    }
    c
}

impl State {
    /// Opens the Transcript tab when this meeting has a transcript.
    pub fn toggle_transcript(&mut self) {
        self.set_meeting_tab(Tab::Transcript);
    }

    pub(super) fn toggle_meeting_side_panel(&mut self, tx: &mut Tx) {
        let next = !self.meeting_ui.side_panel_open;
        self.meeting_ui.side_panel_open = next;
        let _ = core::UiPrefs::save_meeting_side_panel_open(&self.store.root, next);
        tx.focus("meeting-side-panel-toggle", tx.focus_visible());
    }

    /// Picks the tab that shows in the main column.
    pub fn set_meeting_tab(&mut self, tab: Tab) {
        self.meeting_ui.status_open = false;
        if tab == Tab::Steps
            && self
                .current()
                .is_none_or(|m| self.meeting_pictures(&m.id).is_empty())
        {
            return;
        }
        if tab == Tab::Notes && self.current().is_none_or(|m| m.notes.is_empty()) {
            return;
        }
        if tab == Tab::Transcript
            && self
                .current()
                .is_none_or(|m| !transcript_available(self, m))
        {
            return;
        }
        if self.meeting_tab == Tab::Steps && tab != Tab::Steps {
            self.cancel_annotation_note();
            self.clear_embedded_step_state();
        }
        if self.meeting_tab == Tab::Transcript
            && tab != Tab::Transcript
            && self
                .back
                .as_deref()
                .is_some_and(|origin| origin.starts_with("pt-") || origin.starts_with("todo-"))
        {
            self.back = self.citation_returns.last().map(|(key, _)| key.clone());
        }
        let timing = if self.meeting_tab != tab {
            super::Operation::new(super::TimedAction::Tab)
        } else {
            super::Operation::default()
        };
        if tab != Tab::Transcript {
            self.dismiss_transcript_time();
        }
        self.meeting_tab = tab;
        if tab == Tab::Steps {
            self.sync_meeting_step_selection();
        }
        if tab == Tab::Transcript
            && let Some((id, original, key)) = &self.meeting_ui.transcript_anchor
            && self.transcript_original == *original
            && self.selected.as_ref() == Some(id)
        {
            self.pending_scroll = Some(super::PendingScroll {
                key: key.clone(),
                center: false,
                left: 0,
            });
        }
        self.acknowledge_floating_draft();
        timing.ready();
    }

    pub(super) fn dismiss_transcript_time(&mut self) {
        if self.meeting_ui.time_open {
            self.meeting_ui.time_open = false;
            if self.notice.as_deref() == Some(JUMP_NOTICE) {
                self.notice = None;
            }
            self.transcript_jump.focused = false;
        }
    }

    fn close_transcript_time(&mut self, tx: &mut Tx) {
        if self.meeting_ui.time_open {
            self.dismiss_transcript_time();
            if let Some(id) = &self.selected {
                tx.focus(format!("more-meeting-{id}-button"), true);
            }
        }
    }

    /// The "Go to" box: lands on the line for a time such as 14:22 or 1:02:30.
    pub fn jump_to_typed(&mut self, tx: &mut Tx) {
        let typed = self.transcript_jump.text.trim().to_string();
        if typed.is_empty() {
            return;
        }
        let Some(line) = self
            .current()
            .and_then(|m| transcript_jump_target(m, &typed, self.transcript_original))
        else {
            self.notice = Some(JUMP_NOTICE.into());
            self.highlight = None;
            self.pending_scroll = None;
            return;
        };
        self.close_transcript_time(tx);
        self.notice = None;
        self.transcript_filter = TextEdit::new("");
        self.highlight = Some(line);
        self.pending_scroll = Some(super::PendingScroll {
            key: format!("line-{line}"),
            center: true,
            left: 3,
        });
        self.scroll_to_centered_target(format!("line-{line}"), tx);
    }
}

const JUMP_NOTICE: &str = "Try a time that is in the meeting, such as 14:22.";

/// The line a typed time goes to, or `None` past the end. The end is the later of the last line
/// and the saved length, which is rounded to a whole minute, so up to 30 seconds more still
/// counts as inside the meeting. A typed whole second stands for all of it, so typing the time
/// shown on a line highlights the first line that starts in that second. A time before the first
/// line goes to the first line, and a quiet moment between two lines goes to the one before it.
fn transcript_jump_target(m: &Meeting, typed: &str, original: bool) -> Option<usize> {
    let target = sidenote::core::seconds(typed)?;
    let saved_end = m
        .minutes
        .map_or(0, |minutes| minutes.saturating_mul(60).saturating_add(30));
    if original && let Some(routed) = &m.routed {
        let target_f = target as f64;
        let spans: Vec<(usize, f64, f64)> = routed
            .segments
            .iter()
            .enumerate()
            .flat_map(|(i, segment)| {
                let own = (segment.end > segment.start).then_some((segment.start, segment.end));
                let sources = segment
                    .sources
                    .iter()
                    .map(|source| (source.chunk.start, source.chunk.end));
                own.into_iter()
                    .chain(sources)
                    .map(move |(start, end)| (i, start, end))
            })
            .collect();
        let first = spans.iter().min_by(|a, b| a.1.total_cmp(&b.1))?;
        let last_end = spans
            .iter()
            .map(|span| span.1.max(span.2))
            .max_by(f64::total_cmp)?;
        if target_f > last_end.max(saved_end as f64) {
            return None;
        }
        if let Some(line) = routed.segments.iter().position(|segment| {
            let start = if segment.end > segment.start {
                Some(segment.start)
            } else if let [source] = segment.sources.as_slice() {
                Some(source.chunk.start)
            } else {
                None
            };
            start.is_some_and(|s| s as u64 == target)
        }) {
            return Some(line);
        }
        let started = || spans.iter().filter(|span| span.1 <= target_f);
        return started()
            .find(|span| target_f < span.2)
            .or_else(|| started().max_by(|a, b| a.1.total_cmp(&b.1)))
            .or(Some(first))
            .map(|span| span.0);
    }
    let timed = || {
        let lines = m.lines.iter().enumerate();
        lines.filter_map(|(i, line)| Some((line.seconds?, i)))
    };
    let (last, _) = timed().max()?;
    if target > last.max(saved_end) {
        return None;
    }
    m.lines
        .iter()
        .position(|line| line.seconds == Some(target) && !typed.contains('.'))
        .or_else(|| m.target(typed))
        .or_else(|| timed().min().map(|(_, i)| i))
}

fn transcript_available(s: &State, m: &Meeting) -> bool {
    !m.lines.is_empty() || transcribe_again::missing_reason(s, m).is_some()
}

/// The tab that shows in the main column: Steps and Your notes only while present.
pub(super) fn main_tab(s: &State, m: &Meeting) -> Tab {
    match s.meeting_tab {
        Tab::Steps if !s.meeting_pictures(&m.id).is_empty() => Tab::Steps,
        Tab::Notes if !m.notes.is_empty() => Tab::Notes,
        Tab::Transcript if transcript_available(s, m) => Tab::Transcript,
        _ => Tab::Summary,
    }
}

/// One tab: its name, an optional quiet count, and a 2-point line under the one that is open.
fn tab_button(key: &str, name: &str, count: Option<usize>, open: bool, p: Palette) -> El {
    let ink = if open { p.ink } else { p.soft };
    let mut head = row()
        .gap(6.0)
        .items_center()
        .px(8.0)
        .py(3.0)
        .radius(corner(6.0))
        .child(
            if open {
                roles::CONTROL.bold()
            } else {
                roles::CONTROL
            }
            .wrap(name, ink),
        );
    if let Some(n) = count {
        head = head.child(roles::count(n, p));
    }
    pressable(
        col()
            .gap(5.0)
            .child(head)
            .child(el().w_full().h(2.0).radius(1.0).fill(if open {
                p.ink
            } else {
                p.bg.alpha(0.0)
            })),
    )
    .key(key.to_string())
    .label(name.to_string())
    .hover(p.chip)
    .radius(corner(6.0))
}

/// Summary, Your notes and Transcript, then the "..." menu at the far end.
fn tab_row(s: &State, k: &Kit, m: &Meeting, p: Palette, layer: &mut Vec<El>) -> El {
    let tab = main_tab(s, m);
    let mut tabs = row().gap(14.0).items_end().min_w(0.0).child(
        tab_button(
            LEGACY_TAB_KEYS[0],
            MEETING_TAB_LABELS[0],
            None,
            tab == Tab::Summary,
            p,
        )
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.set_meeting_tab(Tab::Summary);
            tx.blur();
        }),
    );
    let step_count = s.meeting_pictures(&m.id).len();
    if step_count > 0 {
        tabs = tabs.child(
            tab_button(
                LEGACY_TAB_KEYS[3],
                MEETING_TAB_LABELS[3],
                Some(step_count),
                tab == Tab::Steps,
                p,
            )
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.set_meeting_tab(Tab::Steps);
                tx.blur();
            }),
        );
    }
    if !m.notes.is_empty() {
        tabs = tabs.child(
            tab_button(
                LEGACY_TAB_KEYS[1],
                MEETING_TAB_LABELS[1],
                None,
                tab == Tab::Notes,
                p,
            )
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.set_meeting_tab(Tab::Notes);
                tx.blur();
            }),
        );
    }
    if transcript_available(s, m) {
        tabs = tabs.child(
            tab_button(
                LEGACY_TAB_KEYS[2],
                MEETING_TAB_LABELS[2],
                None,
                tab == Tab::Transcript,
                p,
            )
            .help("Open the transcript (T)")
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.set_meeting_tab(Tab::Transcript);
                tx.blur();
            }),
        );
    }
    col()
        .w_full()
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_end()
                .gap(12.0)
                .child(tabs)
                .child(el().grow(1.0))
                .child(more::menu(s, k, m, "meeting", p, layer).pb(2.0)),
        )
        .children(reading::status_chip(s, k, m, p, layer))
        .child(hairline(p))
}

// ---- the transcript panel ----------------------------------------------------------------

pub(in crate::ui) fn transcript_intro(
    (words, speakers, minutes): (usize, usize, Option<u64>),
    p: Palette,
) -> El {
    let counts = transcript_counts((words, speakers, minutes), p);
    col().key("transcript-intro").gap(4.0).child(counts)
}

fn transcript_counts((words, speakers, minutes): (usize, usize, Option<u64>), p: Palette) -> El {
    let mut counts = vec![format!("{words} words")];
    if speakers > 0 {
        counts.push(format!(
            "{speakers} {}",
            if speakers == 1 { "speaker" } else { "speakers" }
        ));
    }
    if let Some(minutes) = minutes {
        counts.push(format!("{minutes} min"));
    }
    roles::meta(counts.join(" \u{b7} "), p)
}

fn reading_counts(speakers: usize, minutes: Option<u64>) -> String {
    let mut parts = Vec::with_capacity(2);
    if speakers > 0 {
        parts.push(format!(
            "{speakers} {}",
            if speakers == 1 { "person" } else { "people" }
        ));
    }
    if let Some(minutes) = minutes {
        parts.push(format!("{minutes} min"));
    }
    parts.join(" \u{b7} ")
}

fn reading_intro(window: &TranscriptWindow, minutes: Option<u64>, tools: El, p: Palette) -> El {
    let summary = reading_counts(window.speakers, minutes);
    let mut bar = row()
        .key("transcript-footer")
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(Space::X8);
    let summary_empty = summary.is_empty();
    if !summary_empty {
        bar = bar.child(roles::meta(summary, p).key("transcript-counts"));
    }
    col()
        .key("transcript-intro")
        .w_full()
        .child(bar.child(tools))
        .pb(if summary_empty { 0.0 } else { 10.0 })
}

/// Where `needle` (already lower case) occurs in `text`, as byte ranges that are safe to
/// highlight. Case folding can change a text's length; then nothing is highlighted, though the
/// line still matches.
fn find_all(text_: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    let lower = text_.to_lowercase();
    if lower.len() != text_.len() {
        return Vec::new();
    }
    lower
        .match_indices(needle)
        .map(|(i, found)| i..i + found.len())
        .filter(|r| text_.is_char_boundary(r.start) && text_.is_char_boundary(r.end))
        .collect()
}

const TURN_AVATAR_SIZE: f32 = 24.0;
const TURN_BODY: roles::Role = roles::Role {
    lh: 21.0,
    ..roles::READ
};
const TURN_TIME_SIZE: f32 = 11.0;

fn is_unnamed_speaker(normalized: &str) -> bool {
    normalized.is_empty()
        || matches!(normalized, "unknown" | "speaker")
        || (normalized.starts_with("speaker ") && numbered_voice(normalized).is_none())
        || normalized.starts_with("them-")
}

/// The number in a label such as "speaker 2", which voice separation gives one voice.
fn numbered_voice(normalized: &str) -> Option<usize> {
    let number = normalized.rsplit([' ', '_']).next()?;
    core::is_number_label(normalized)
        .then(|| number.parse().ok())
        .flatten()
}

/// Stable colour per person across meetings, derived from `people::key`.
fn person_color(who: &str, p: Palette) -> rune::Color {
    let normalized = core::people::key(who);
    if normalized == "you" || normalized == "me" {
        return p.people[5];
    }
    if normalized == "them" {
        return p.people[4];
    }
    if is_unnamed_speaker(&normalized) {
        return p.soft;
    }
    if let Some(number) = numbered_voice(&normalized) {
        return p.people[number.saturating_sub(1) % p.people.len()];
    }
    let mut hash = theme::Fnv::new();
    hash.text(&normalized);
    p.people[(hash.finish() as usize) % p.people.len()]
}

const AVATAR_TINT: f32 = 0.14;

fn mix_over(base: rune::Color, top: rune::Color, alpha: f32) -> rune::Color {
    rune::Color {
        r: base.r * (1.0 - alpha) + top.r * alpha,
        g: base.g * (1.0 - alpha) + top.g * alpha,
        b: base.b * (1.0 - alpha) + top.b * alpha,
        a: 1.0,
    }
}

fn turn_avatar_colors(who: &str, ink: rune::Color, p: Palette) -> (rune::Color, rune::Color) {
    if is_unnamed_speaker(&core::people::key(who)) {
        (p.chip, ink)
    } else {
        (mix_over(p.bg, ink, AVATAR_TINT), p.ink)
    }
}

fn turn_avatar(who: &str, ink: rune::Color, p: Palette) -> El {
    let initial = who
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let (fill, text_color) = turn_avatar_colors(who, ink, p);
    row()
        .size(TURN_AVATAR_SIZE, TURN_AVATAR_SIZE)
        .radius(Radius::PILL)
        .fill(fill)
        .items_center()
        .justify_center()
        .mt(Space::X1)
        .key("transcript-avatar")
        .child(
            text(initial)
                .font(rune::TextStyle::new(TURN_TIME_SIZE, 600.0).lh(TURN_TIME_SIZE))
                .color(text_color),
        )
}

fn reading_time_style() -> rune::TextStyle {
    roles::text_style(
        rune::TextStyle::new(TURN_TIME_SIZE, 400.0)
            .lh(roles::COMPACT_SECTION.lh)
            .features("'tnum' 1"),
    )
}

struct TurnDisplay {
    original: bool,
    show_time: bool,
    has_speaker: bool,
    continued: bool,
    nameable: bool,
}

const SPEAKER_KEY: &str = "transcript-speaker";
const NAME_LINE_KEY: &str = "transcript-name-line";

fn reading_transcript_row(
    turn: TurnDisplay,
    line: &core::Line,
    words: &str,
    named: impl Fn(El) -> El,
    p: Palette,
) -> El {
    let has_name = !turn.continued && !line.who.is_empty();
    let person_ink = has_name.then(|| person_color(&line.who, p));
    let time = (turn.show_time && !line.at.is_empty()).then(|| {
        text(super::widgets::recording_time(&line.at))
            .font(reading_time_style())
            .color(p.faint)
            .key("transcript-time")
    });
    let speaker = person_ink.map(|ink| {
        named(
            roles::COMPACT_SECTION
                .line(&line.who, ink)
                .help_when_truncated(&line.who),
        )
        .shrink()
        .min_w(0.0)
        .key(SPEAKER_KEY)
    });
    let body = text(words)
        .font(TURN_BODY.style())
        .color(p.body)
        .wrap_anywhere()
        .selectable(true)
        .w_full()
        .min_w(0.0)
        .key("transcript-words");
    let language = (turn.original && !line.language.is_empty()).then(|| {
        roles::META
            .wrap(&line.language, p.faint)
            .w_full()
            .min_w(0.0)
    });
    let header = (speaker.is_some() || time.is_some()).then(|| {
        row()
            .w_full()
            .min_w(0.0)
            .gap(Space::X8)
            .items_baseline()
            .children(speaker)
            .children(time)
    });
    let content = col()
        .grow(1.0)
        .min_w(0.0)
        .children(header)
        .child(body)
        .children(language);
    if !turn.has_speaker {
        return content
            .w_full()
            .py(if turn.continued { Space::X2 } else { Space::X7 });
    }
    let lead = match person_ink {
        Some(ink) => turn_avatar(&line.who, ink, p),
        None if turn.continued && turn.nameable => {
            named(turn_avatar(&line.who, person_color(&line.who, p), p))
                .key(NAME_LINE_KEY)
                .group_opacity(0.0, 1.0)
        }
        None => el().w(TURN_AVATAR_SIZE),
    };
    row()
        .hover_group()
        .w_full()
        .gap(Space::X12)
        .items_start()
        .py(if turn.continued { Space::X2 } else { Space::X7 })
        .child(lead)
        .child(content)
}

#[cfg(test)]
mod paragraph_cache_tests;
#[cfg(test)]
mod transcript_layout_tests;
#[cfg(test)]
mod transcript_row_tests;
#[cfg(test)]
mod transcript_tools_tests;
#[cfg(test)]
mod virtual_transcript_tests;

struct TranscriptWindow {
    prepared: Arc<paragraphs::PreparedTranscript>,
    rows: Vec<(usize, bool)>,
    row_keys: Vec<String>,
    continuation: Vec<bool>,
    /// Whether each paragraph was highlighted while the meeting ran.
    marked: Vec<bool>,
    shown: usize,
    speakers: usize,
    filter: String,
    has_time: bool,
    /// Speakers can be named only where the meeting's files are.
    local: bool,
}

impl TranscriptWindow {
    fn new(
        prepared: Arc<paragraphs::PreparedTranscript>,
        m: &Meeting,
        filter: String,
        highlights: &[u64],
    ) -> Self {
        let starts = prepared.lines.iter().map(|line| line.seconds);
        let lines = core::highlights::marked(highlights, starts);
        let holds = |para: &paragraphs::Paragraph| lines.range(para.first..=para.last).count() > 0;
        let marked = prepared.paragraphs.iter().map(holds).collect();
        let mut rows = Vec::with_capacity(prepared.paragraphs.len());
        let mut row_keys = Vec::with_capacity(prepared.paragraphs.len());
        let mut continuation = Vec::with_capacity(prepared.paragraphs.len());
        let mut prev_speaker: Option<String> = None;
        let mut shown = 0;
        for (index, para) in prepared.paragraphs.iter().enumerate() {
            if para.resumed {
                rows.push((index, true));
                row_keys.push(format!("gap-{}", para.first));
                continuation.push(false);
                prev_speaker = None;
            }
            if para.matches_filter {
                let who = core::people::key(&para.line(&prepared.lines).who);
                let continued = !who.is_empty() && prev_speaker.as_deref() == Some(who.as_str());
                prev_speaker = (!who.is_empty()).then_some(who);
                rows.push((index, false));
                row_keys.push(format!("line-{}", para.first));
                continuation.push(continued);
                shown += para.last - para.first + 1;
            }
        }
        let mut names = std::collections::HashSet::new();
        for line in prepared.lines.iter() {
            names.insert(line.who.trim());
        }
        let mut people: std::collections::HashSet<_> =
            names.into_iter().map(core::people::key).collect();
        people.remove("");
        let speakers = people.len();
        Self {
            prepared,
            rows,
            row_keys,
            continuation,
            marked,
            shown,
            speakers,
            filter,
            has_time: m.timed(),
            local: m.device.is_none(),
        }
    }

    fn row_key(&self, i: usize) -> &str {
        &self.row_keys[i]
    }
}

/// A mounted row rebuilds only when something it reads changes: the prepared
/// window it came from, its spot in it, the search highlight, the layout
/// switches, the measured time column, the palette and fonts.
fn transcript_rows(s: &State, m: &Meeting, p: Palette) -> (El, Rc<TranscriptWindow>) {
    let filter = if s.meeting_ui.tabs {
        s.transcript_filter.text.trim().to_lowercase()
    } else {
        String::new()
    };
    let original = s.transcript_original;
    let saved_parts;
    let parts = match s
        .live
        .as_ref()
        .and_then(|l| l.session.as_ref())
        .filter(|session| session.id == m.id)
    {
        Some(session) => Cow::Borrowed(session.parts.as_slice()),
        None => {
            saved_parts = s.meeting_ui.cached_saved_parts(&m.id, &m.lines);
            Cow::Borrowed(saved_parts.as_ref())
        }
    };
    let prepared = s.meeting_ui.transcript.borrow_mut().prepare(
        m.routed.as_ref(),
        paragraphs::TranscriptInput {
            id: Cow::Borrowed(&m.id),
            routed_revision: Cow::Borrowed(&m.routed_revision),
            lines: Arc::clone(&m.lines),
            parts: parts.clone(),
            original,
            filter: Cow::Borrowed(&filter),
            cited_line: s.highlight,
        },
    );
    let mut cached = s.meeting_ui.transcript_window.borrow_mut();
    if cached
        .as_ref()
        .is_none_or(|window| !Arc::ptr_eq(&window.prepared, &prepared))
    {
        let saved = match m.device {
            None => core::highlights::read(&core::state_dir(), &m.id),
            Some(_) => Vec::new(),
        };
        let highlights = core::highlights::times(&saved, &parts);
        let window = TranscriptWindow::new(prepared, m, filter, &highlights);
        *cached = Some(Rc::new(window));
    }
    let window = Rc::clone(cached.as_ref().unwrap());
    let mut out = if s.meeting_ui.tabs {
        col().w_full().px(6.0).pb(16.0)
    } else {
        col().w_full().pb(s.overlay_h.get() + 24.0)
    };
    let (tabs, has_routed, highlight) = (s.meeting_ui.tabs, m.routed.is_some(), s.highlight);
    let has_time = window.has_time;
    let epoch = rune::text::font_epoch();
    if !window.rows.is_empty() {
        let keys = Rc::clone(&window);
        let data = Rc::clone(&window);
        let anchor = Rc::clone(&window);
        let id = m.id.clone();
        out = out.child(
            col()
                .key("transcript-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    window.rows.len(),
                    if tabs {
                        52.0
                    } else {
                        roles::COMPACT_SECTION.style().line_height
                            + TURN_BODY.style().line_height
                            + 2.0 * Space::X7
                    },
                    move |_: &State, i| {
                        #[cfg(test)]
                        virtual_transcript_tests::KEYS.with(|n| n.set(n.get() + 1));
                        keys.row_key(i).to_owned().into()
                    },
                    move |_: &State, i| {
                        #[cfg(test)]
                        virtual_transcript_tests::BUILDS.with(|n| n.set(n.get() + 1));
                        let (index, gap) = data.rows[i];
                        let continued = data.continuation[i];
                        let para = &data.prepared.paragraphs[index];
                        let hit = highlight.is_some_and(|h| (para.first..=para.last).contains(&h));
                        let near = tabs
                            && highlight.is_some_and(|h| h + 1 == para.first || para.last + 1 == h);
                        rune::memo::memo(
                            data.row_key(i),
                            (
                                (
                                    Rc::as_ptr(&data) as usize,
                                    index,
                                    gap,
                                    continued,
                                    hit,
                                    near,
                                    original,
                                    tabs,
                                ),
                                (has_time, has_routed, epoch, super::theme::palette_epoch(&p)),
                            ),
                            || {
                                let builder = TranscriptRowBuilder {
                                    lines: &data.prepared.lines,
                                    filter: &data.filter,
                                    original,
                                    tabs,
                                    has_time,
                                    has_routed,
                                    local: data.local,
                                    highlight,
                                    has_speaker: data.prepared.has_speaker,
                                    palette: p,
                                };
                                let [marker, line] = builder.build(para, gap, !gap, continued);
                                let shown = marker.or(line).unwrap();
                                if gap || !data.marked[index] {
                                    return shown;
                                }
                                let mark = icons::draw(icons::HIGHLIGHT, icons::INLINE, p.warn)
                                    .key("transcript-highlight")
                                    .role("img")
                                    .label("Highlighted");
                                row()
                                    .w_full()
                                    .gap(Space::X8)
                                    .items_start()
                                    .child(shown.grow(1.0).min_w(0.0))
                                    .child(mark)
                            },
                        )
                    },
                )
                .virtual_rows_version((
                    Rc::as_ptr(&window),
                    tabs,
                    page_w(s).to_bits(),
                    epoch,
                    super::theme::palette_epoch(&p),
                ))
                .virtual_fill(rune::VirtualFill::Eager)
                .on_visible_rows(move |s: &mut State, visible| {
                    if !visible.is_empty() {
                        let next_key = anchor.row_key(visible.start);
                        let unchanged = s.meeting_ui.transcript_anchor.as_ref().is_some_and(
                            |(aid, aorig, akey)| {
                                aid == &id && *aorig == original && akey == next_key
                            },
                        );
                        if !unchanged {
                            s.meeting_ui.transcript_anchor =
                                Some((id.clone(), original, next_key.to_owned()));
                        }
                    }
                    false
                }),
        );
    }
    if window.shown == 0 {
        out = out.child(
            roles::SMALL
                .wrap(
                    if window.prepared.lines.is_empty() {
                        "No transcript for this meeting."
                    } else {
                        "No transcript lines match."
                    },
                    p.soft,
                )
                .px(10.0)
                .py(8.0),
        );
    }
    (out, window)
}

// The row-tree test renders the transcript without the rest of the meeting panel.
#[cfg(test)]
fn transcript_lines(s: &State, m: &Meeting, p: Palette) -> (El, usize, Arc<[core::Line]>) {
    let (rows, w) = transcript_rows(s, m, p);
    (
        scroll(rows, "test-scroll"),
        w.shown,
        Arc::clone(&w.prepared.lines),
    )
}

// The gap and paragraph are siblings. Filtering can hide the paragraph without hiding its gap.
struct TranscriptRowBuilder<'a> {
    lines: &'a [core::Line],
    filter: &'a str,
    original: bool,
    tabs: bool,
    has_time: bool,
    has_routed: bool,
    local: bool,
    has_speaker: bool,
    highlight: Option<usize>,
    palette: Palette,
}

impl<'a> TranscriptRowBuilder<'a> {
    #[cfg(test)]
    fn new(
        s: &State,
        m: &'a Meeting,
        lines: &'a [core::Line],
        filter: &'a str,
        has_time: bool,
        has_speaker: bool,
        palette: Palette,
    ) -> Self {
        Self {
            lines,
            filter,
            original: s.transcript_original,
            tabs: s.meeting_ui.tabs,
            has_time,
            has_routed: m.routed.is_some(),
            local: m.device.is_none(),
            has_speaker,
            highlight: s.highlight,
            palette,
        }
    }

    #[cfg(test)]
    fn paragraph(&self, para: &paragraphs::Paragraph) -> [Option<El>; 2] {
        self.build(para, para.resumed, para.matches_filter, false)
    }

    fn build(
        &self,
        para: &paragraphs::Paragraph,
        gap: bool,
        line: bool,
        continued: bool,
    ) -> [Option<El>; 2] {
        let p = self.palette;
        let gap = gap.then(|| {
            row().w_full().justify_center().py(8.0).child(
                roles::META
                    .line("Recording resumed", p.faint)
                    .key(format!("meeting-gap-{}", para.first)),
            )
        });
        if !line {
            return [gap, None];
        }
        let line = para.line(self.lines);
        let hit = self
            .highlight
            .is_some_and(|h| (para.first..=para.last).contains(&h));
        let show_time = self.has_time && (!self.original || line.seconds.is_some());
        let key = format!("line-{}", para.first);
        let target = self
            .local
            .then(|| speaker_names::target(self.lines, para, self.original && self.has_routed))
            .flatten();
        let named = |name: El| match &target {
            Some(target) => {
                speaker_names::pressable_name(name, &line.who, key.clone(), target.clone(), p)
            }
            None => name,
        };
        if !self.tabs {
            let row = reading_transcript_row(
                TurnDisplay {
                    original: self.original,
                    show_time,
                    has_speaker: self.has_speaker,
                    continued,
                    nameable: target.is_some(),
                },
                line,
                &para.text,
                named,
                p,
            );
            let row = if hit { row.fill(p.hit) } else { row };
            return [gap, Some(row.key(key))];
        }
        let near = self
            .highlight
            .is_some_and(|h| h + 1 == para.first || para.last + 1 == h);
        let mut meta = row().gap(10.0).items_center();
        if show_time {
            meta = meta.child(
                text(super::widgets::recording_time(&line.at))
                    .font(roles::TIME.style())
                    .color(p.faint),
            );
        }
        if !line.who.is_empty() {
            meta = meta.child(named(
                text(line.who.clone())
                    .font(roles::GROUP.style())
                    .color(person_color(&line.who, p))
                    .truncate()
                    .min_w(0.0)
                    .key(SPEAKER_KEY),
            ));
        }
        let spans: Vec<Span> = find_all(&para.text, self.filter)
            .into_iter()
            .map(|r| Span::new(r.start, r.end).weight(600.0).bg(p.hit, 1.5))
            .collect();
        let role = roles::Role {
            lh: 22.0,
            ..roles::SMALL
        };
        let body = role
            .wrap(&para.text, p.ink)
            .spans(spans)
            .selectable(true)
            .w_full()
            .min_w(0.0);
        let mut item = col()
            .key(key)
            .w_full()
            .gap(2.0)
            .px(10.0)
            .py(7.0)
            .radius(corner(8.0))
            .fill(if hit {
                p.hit
            } else if near {
                p.chip
            } else {
                p.card
            });
        if show_time || !line.who.is_empty() {
            item = item.child(meta);
        }
        if self.original && self.has_routed && !line.language.is_empty() {
            item = item.child(
                roles::META
                    .wrap(&line.language, p.faint)
                    .w_full()
                    .min_w(0.0),
            );
        }
        [gap, Some(item.child(body))]
    }
}

fn transcript_key(_s: &mut State, e: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if e.key != Key::Escape {
        return false;
    }
    tx.blur();
    true
}

/// The transcript: a search box, a "go to" time, the lines with each match marked, and Copy.
fn transcript_panel(s: &State, k: &Kit, m: &Meeting, overlay: bool, p: Palette) -> El {
    let (lines, window) = transcript_rows(s, m, p);
    let focused = s.transcript_filter.focused;
    let search = TextInput::new(&s.transcript_filter)
        .plain()
        .placeholder("Search the transcript")
        .label("Search the transcript")
        .height(Size::CONTROL)
        .on_line_edit(|s: &mut State| &mut s.transcript_filter)
        .on_key(transcript_key)
        .build(k)
        .key("transcript-filter")
        .border(1.0, if focused { p.accent } else { p.line })
        .radius(corner(10.0))
        .fill(p.bg)
        .grow(1.0)
        .min_w(0.0);
    let tabs = s.meeting_ui.tabs;
    let control_h = Size::CONTROL;
    let mut tools = row()
        .key("transcript-toolbar")
        .items_center()
        .flex_wrap()
        .gaps(8.0, 4.0);
    if tabs {
        tools = tools.w_full().pb(8.0).child(search.min_w(124.0));
    }
    if m.routed.is_some() {
        tools = tools.child(
            quiet_button(
                if s.transcript_original {
                    "English view"
                } else {
                    "Original view"
                },
                "transcript-language-view",
                p,
            )
            .h(control_h)
            .on_press(|s: &mut State| {
                s.transcript_original = !s.transcript_original;
                s.highlight = None;
                s.pending_scroll = None;
            }),
        );
    }
    if window.has_time && (s.meeting_ui.tabs || s.meeting_ui.time_open) {
        tools = tools.child(
            TextInput::new(&s.transcript_jump)
                .plain()
                .placeholder("Go to 14:22")
                .label("Go to a time")
                .height(control_h)
                .width(Some(104.0))
                .on_edit(|s: &mut State| &mut s.transcript_jump)
                .on_submit(|s: &mut State, tx| s.jump_to_typed(tx))
                .on_key(|s: &mut State, e: &rune::KeyEvent, tx: &mut Tx| {
                    if e.key == Key::Escape && s.meeting_ui.time_open {
                        s.close_transcript_time(tx);
                        return true;
                    }
                    transcript_key(s, e, tx)
                })
                .build(k)
                .key("transcript-jump")
                .border(
                    1.0,
                    if s.transcript_jump.focused {
                        p.accent
                    } else {
                        p.line
                    },
                )
                .radius(corner(10.0))
                .fill(p.bg),
        );
    }
    let total = window.prepared.lines.len();
    let mut frame = col().h_full().min_w(0.0).min_h(0.0);
    // A source jump keeps its return link above the transcript.
    if !s.meeting_ui.tabs {
        let back = s.back.as_ref().map(|_| {
            quiet_button(
                if s.memory_back {
                    "Back to Memory"
                } else if s.returns_to_answer() {
                    "Back to your answer"
                } else {
                    "Back to the summary point"
                },
                "back-to-summary",
                p,
            )
            .on_press(|s: &mut State, tx: &mut rune::Tx| s.go_back(tx))
        });
        if let Some(back) = back {
            frame = frame.child(
                row()
                    .key("transcript-header")
                    .w_full()
                    .items_center()
                    .pb(8.0)
                    .child(back),
            );
        }
        if total != 0 {
            frame = frame.child(reading_intro(&window, m.minutes, tools, p));
        }
        let viewport = scroll(lines, reading::transcript_line_scroll(s));
        return frame.key("transcript-panel").fill(p.bg).child(viewport);
    }
    if !overlay {
        frame = frame.child(panel_top(
            "Transcript",
            "Summary",
            false,
            |s: &mut State| s.set_meeting_tab(Tab::Summary),
            p,
        ));
    }
    let shown = window.shown;
    let id = m.id.clone();
    let foot = row()
        .key("transcript-footer")
        .w_full()
        .items_center()
        .gap(8.0)
        .px(10.0)
        .py(8.0)
        .child(
            quiet_button("Copy transcript", "transcript-copy", p)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| s.copy_transcript(&id, tx)),
        )
        .child(el().grow(1.0))
        .child({
            let count = if s.transcript_filter.text.trim().is_empty() {
                format!("{total} lines")
            } else {
                format!("{shown} of {total} lines match")
            };
            roles::meta(count, p).px(4.0)
        });
    let viewport = scroll(lines, "transcript-scroll");
    frame = frame.child(tools).child(viewport).child(foot);
    if overlay {
        frame = frame.child(el().h(s.overlay_h.get()));
    }
    col()
        .key("transcript-panel")
        .w_full()
        .min_h(0.0)
        .px(SIDE_GUTTER)
        .items_center()
        .child(
            frame
                .key("meeting-transcript-column")
                .w_full()
                .max_w(READING_COLUMN)
                .grow(1.0),
        )
}

// ---- the page ----------------------------------------------------------------------------

pub(super) fn draft_summary(m: &Meeting) -> Option<core::Summary> {
    if m.has_summary() {
        None
    } else {
        serde_json::from_str(&m.draft_raw).ok()
    }
}

const DRAFT_NOTICE: &str = "Draft notes";

/// Everything the pure summary content renders, hashed: the meeting id, both
/// raw payloads and the parsed summary in full (context, topics and points,
/// todos, open questions, verify lines), so an edited summary rebuilds
/// however the edit arrived -- there is no summary revision counter to key on.
fn summary_fingerprint(m: &Meeting, summary: &core::Summary) -> u64 {
    use super::theme::Fnv;
    let mut hash = Fnv::new();
    hash.text(&m.id);
    hash.text(&m.summary_raw);
    hash.text(&m.draft_raw);
    hash.value(u64::from(summary.schema));
    hash.text(&summary.title);
    hash.text(&summary.kind);
    for person in &summary.people {
        hash.text(person);
    }
    for line in &summary.context {
        hash.text(line);
    }
    for topic in &summary.topics {
        hash.text(&topic.title);
        for point in &topic.points {
            hash.text(&point.kind);
            hash.text(&point.text);
            hash.text(point.who.as_deref().unwrap_or_default());
            for at in &point.at {
                hash.text(at);
            }
        }
    }
    for todo in &summary.todo {
        for span in &todo.span {
            hash.text(span);
        }
        hash.text(&todo.task);
        hash.text(&todo.id);
        hash.text(&todo.title);
        hash.text(&todo.description);
        hash.text(&todo.status);
        match &todo.waiting_on {
            Some(waiting) => {
                hash.value(1);
                hash.text(waiting.task_id.as_deref().unwrap_or_default());
                hash.text(waiting.text.as_deref().unwrap_or_default());
            }
            None => hash.value(0),
        }
        for subtask in &todo.subtasks {
            hash.text(&subtask.id);
            hash.text(&subtask.title);
            hash.value(u64::from(subtask.done));
        }
        hash.text(todo.team.as_deref().unwrap_or_default());
        hash.text(todo.owner.as_deref().unwrap_or_default());
        hash.text(todo.due.as_deref().unwrap_or_default());
        hash.value(u64::from(todo.due_default));
        for at in &todo.at {
            hash.text(at);
        }
    }
    for settle in &summary.to_settle {
        hash.text(&settle.question);
        hash.text(settle.waits_on.as_deref().unwrap_or_default());
    }
    for line in &summary.verify {
        hash.text(line);
    }
    hash.finish()
}

fn summary_sections(s: &State, m: &Meeting, p: Palette, mut body: El) -> El {
    let live = partial::shown(s, m);
    let draft = live.map(partial::as_summary).or_else(|| draft_summary(m));
    let is_draft = draft.is_some();
    let summary = draft.as_ref().unwrap_or(&m.summary);
    if is_draft {
        let (notice, key) = if live.is_some() {
            (partial::UNFINISHED_NOTICE, "partial-summary-notice")
        } else {
            (DRAFT_NOTICE, "draft-summary-notice")
        };
        body = body.child(roles::META.wrap(notice, p.soft).key(key).mt(Space::X16));
    }
    if !m.has_summary() && !is_draft {
        if !m.lines.is_empty() {
            body = body.child(
                super::widgets::link("Open the Transcript tab", p)
                    .key("notes-read-transcript")
                    .self_start()
                    .mt(24.0)
                    .on_press(|s: &mut State| s.toggle_transcript()),
            );
        }
        return body;
    }

    let key = (
        summary_fingerprint(m, summary),
        s.back.as_deref(),
        super::theme::palette_epoch(&p),
        rune::text::font_epoch(),
        is_draft,
    );
    let before = rune::memo::memo(format!("summary-before-{}", m.id), key, || {
        let mut a = col().w_full();
        let decided: Vec<&Point> = summary
            .topics
            .iter()
            .flat_map(|t| &t.points)
            .filter(|pt| pt.kind == "decided")
            .collect();
        if !is_draft {
            a = a.child(counts(m, p));
        }
        if !summary.context.is_empty() {
            a = a.child(heading("Context", None, "sec-context", p));
            a = a.child(points(
                summary
                    .context
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        point_row(
                            &plain_point("fact", c, None),
                            format!("ctx-{i}"),
                            None,
                            false,
                            p,
                        )
                    })
                    .collect(),
            ));
        }
        if !decided.is_empty() {
            a = a.child(heading(
                "Decisions",
                Some(decided.len()),
                "sec-decisions",
                p,
            ));
            a = a.child(points(
                decided
                    .iter()
                    .enumerate()
                    .map(|(i, pt)| {
                        let key = format!("dec-{i}");
                        let from = s.back.as_deref() == Some(key.as_str());
                        point_row(pt, key, Some(i + 1), from, p)
                    })
                    .collect(),
            ));
        }
        a
    });
    body = body.child(before);

    if !is_draft && !summary.todo.is_empty() {
        body = body
            .child(heading("Tasks", Some(summary.todo.len()), "sec-todo", p))
            .children(super::notes_status::tasks_notice(s, m, p))
            .child(todo::section(s, m, p));
    } else if !is_draft && let Some(notice) = super::notes_status::tasks_notice(s, m, p) {
        // The notice needs its subject: a bare "Not added to projects yet." has no heading above.
        body = body
            .child(heading("Tasks", None, "sec-todo", p))
            .child(notice);
    }

    let after = rune::memo::memo(format!("summary-after-{}", m.id), key, || {
        let mut b = col().w_full();
        if !summary.to_settle.is_empty() {
            b = b.child(heading(
                "Still to settle",
                Some(summary.to_settle.len()),
                "sec-settle",
                p,
            ));
            b = b.child(points(
                summary
                    .to_settle
                    .iter()
                    .enumerate()
                    .map(|(i, q)| {
                        let pt = plain_point(
                            "open",
                            &q.question,
                            q.waits_on.as_ref().map(|w| format!("Waiting on: {w}")),
                        );
                        point_row(&pt, format!("settle-{i}"), None, false, p)
                    })
                    .collect(),
            ));
        }
        if !summary.topics.is_empty() {
            b = b.child(spaced_caps("Discussion", p).key("sec-discussion").mt(40.0));
        }
        for (ti, t) in summary.topics.iter().enumerate() {
            b = b.child(topic(s, ti, &t.title, &t.points, p));
        }
        if !summary.verify.is_empty() {
            b = b.child(heading("Check before acting", None, "sec-verify", p));
            b = b.child(points(
                summary
                    .verify
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        point_row(
                            &plain_point("concern", v, None),
                            format!("verify-{i}"),
                            None,
                            false,
                            p,
                        )
                    })
                    .collect(),
            ));
        }
        b
    });
    body = body.child(after);
    if is_draft {
        body
    } else {
        body.child(super::memory::settled::meeting_footer(s, m, p))
    }
}

fn document(
    s: &State,
    k: &Kit,
    m: &Meeting,
    narrow: bool,
    floating_ask: bool,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    let mut body = col()
        .key("summary-top")
        .w_full()
        .pt(if narrow { 8.0 } else { 18.0 })
        // Room under the last line for the floating Ask bar.
        .pb(if floating_ask {
            s.overlay_h.get() + 32.0
        } else {
            32.0
        });
    body = body
        .child(screen_header(text(flat(&m.title)), None, Vec::new(), p).pb(16.0))
        .child(chips(s, k, m, p, layer));
    if let Some(form) = project::form(s, k, &m.id, p) {
        body = body.child(form);
    }
    body = body.children(
        super::notes_status::meeting_banner(s, m, p).map(|banner| banner.element.mt(20.0)),
    );
    body = body.child(tab_row(s, k, m, p, layer).mt(20.0));
    match main_tab(s, m) {
        Tab::Summary => {
            let body = summary_sections(s, m, p, body);
            body.children(super::notes_status::provenance(m, p))
        }
        Tab::Steps => {
            let pictures = s.meeting_pictures(&m.id);
            let width = (page_w(s) - 2.0 * SIDE_GUTTER).clamp(1.0, READING_COLUMN);
            let selected = super::annotations::selected_capture_for(s, &pictures);
            let picker = super::annotations::capture_picker(s, &pictures, p);
            let switch = selected.map(|c| {
                super::annotations::view_switch_for(s, &super::annotations::capture_key_of(c), p)
            });
            body.children(picker.map(|el| el.mt(Space::X16)))
                .children(switch.map(|el| row().w_full().justify_end().mt(Space::X16).child(el)))
                .children(selected.map(|c| {
                    col()
                        .w_full()
                        .mt(Space::X14)
                        .child(super::annotations::steps_view(s, c, width, p, true))
                }))
        }
        Tab::Transcript => body,
        Tab::Notes => body
            .child(
                super::live::your_notes(&m.notes, p)
                    .key("sec-your-notes")
                    .mt(24.0),
            )
            .child(
                roles::meta(
                    "Typed during the meeting. The summary used these notes first.",
                    p,
                )
                .mt(10.0)
                .px(4.0),
            ),
    }
}

pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    if !s.meeting_ui.tabs {
        return reading::pane(s, k, p, layer);
    }
    let mut pane = col()
        .key("meeting-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg);
    let Some(m) = s.current() else {
        return pane;
    };
    pane = pane.children(page_notices(
        s.notice.as_ref().map(|note| notice_bar(note, p)),
    ));
    let panel_on = main_tab(s, m) == Tab::Transcript && !m.lines.is_empty();
    let ask = |layer: &mut Vec<El>| {
        ask::reading_overlay(
            s,
            k,
            p,
            layer,
            super::live::parts_control(s, p),
            ask::ReadingPlacement {
                gutter: SIDE_GUTTER,
                yield_thread: false,
            },
        )
    };
    if panel_on {
        return pane
            .child(
                col()
                    .w_full()
                    .px(if narrow { 20.0 } else { 40.0 })
                    .pt(if narrow { 8.0 } else { 18.0 })
                    .child(text_title(&flat(&m.title), 24.0, p).mb(12.0))
                    .child(tab_row(s, k, m, p, layer)),
            )
            .child(
                transcript_panel(s, k, m, true, p)
                    .pt(if narrow { 8.0 } else { 18.0 })
                    .grow(1.0),
            )
            .child(ask(layer));
    }
    let doc = page_shell(document(s, k, m, narrow, true, p, layer), None, p);
    pane.child(
        col()
            .key("meeting-summary-body")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(scroll(doc, "meeting-scroll").w_full())
            .child(ask(layer)),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{hex, theme};
    use super::core::{Summary, Topic};
    use super::{
        Meeting, Point, State, Tab, find_all, pane, person_color, summary_sections,
        turn_avatar_colors,
    };
    use rune::{Env, Runtime, text::TextSystem};

    fn meeting_fixture(topics: usize) -> Meeting {
        Meeting {
            source_device_id: None,
            folder: std::path::PathBuf::from("synthetic/meeting-scroll"),
            device: None,
            id: "1800000000107-1".into(),
            title: "Workshop".into(),
            diary_title: String::new(),
            summary: Summary {
                title: "Workshop".into(),
                kind: "Planning".into(),
                context: vec!["The team met to plan the beta launch.".into()],
                topics: (0..topics)
                    .map(|topic| Topic {
                        title: format!("Launch workstream {topic}"),
                        points: (0..4)
                            .map(|point| Point {
                                kind: "decided".into(),
                                text: format!(
                                    "Launch decision {topic}-{point} with enough detail to wrap in the reading column."
                                ),
                                who: None,
                                at: Vec::new(),
                            })
                            .collect(),
                    })
                    .collect(),
                ..Default::default()
            },
            summary_raw: "{}".into(),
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
            search: "workshop".into(),
        }
    }

    fn meeting_page(
        width: f32,
        height: f32,
        meeting: Meeting,
        setup: impl FnOnce(&mut State),
    ) -> Runtime<State> {
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(None, false);
        hex::SKIP_INSTALL_DETECT.set(detect);
        state.meeting_ui.side_panel_open = false;
        state.sidebar_open.set(false);
        state.sidebar_sized.set(true);
        state.app_w.set(width);
        state.pane_h.set(height);
        state.meeting_ui.window_h.set(height);
        state.selected = Some(meeting.id.clone());
        state.meetings = vec![meeting];
        setup(&mut state);
        let mut rt = Runtime::with_text(
            state,
            |s, _| {
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (width, height),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn reading_summary(width: f32, height: f32, meeting: Meeting) -> Runtime<State> {
        let rt = meeting_page(width, height, meeting, |s| {
            s.meetings[0].lines = vec![goto_line(4, "Avery", "Welcome to the workshop.")].into();
        });
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        let context = goto_element(&rt, "meeting-main/ctx-0");
        assert_eq!(
            context.text.as_deref(),
            Some("The team met to plan the beta launch.")
        );
        assert!(context.visible[2] > 0.0 && context.visible[3] > 0.0);
        rt
    }

    // At 1200 px Reading confines meeting-scroll to the centered column. Keep this
    // full-pane regression until the outer gutter also routes wheels to the summary.
    #[test]
    fn tabbed_meeting_wheel_over_the_side_gutter_scrolls_the_summary() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = meeting_page(1200.0, 500.0, meeting_fixture(12), |s| {
            s.meeting_ui.tabs = true;
        });
        rt.set_wheel_glide(false);
        let before = goto_element(&rt, "summary-top").rect[1];
        let pane = goto_element(&rt, "meeting-pane").rect;
        rt.wheel(pane[0] + pane[2] - 8.0, 250.0, -240.0);
        rt.settle_all();
        rt.frame(0.0);
        let after = goto_element(&rt, "summary-top").rect[1];
        assert!(
            after < before - 100.0,
            "wheel over the side gutter: summary y before={before}, after={after}"
        );
    }

    #[test]
    fn reading_meeting_wheel_over_the_side_gutter_scrolls_the_summary() {
        let _scoped = crate::test_paths::scoped();
        // In the fluid layout, the side gutters are inside the scroll viewport.
        let mut rt = reading_summary(680.0, 500.0, meeting_fixture(12));
        rt.set_wheel_glide(false);
        let [left, _, width, _] = goto_element(&rt, "meeting-pane").rect;
        let [scroll_x, top, scroll_w, height] = goto_element(&rt, "meeting-scroll").visible;
        let point = goto_element(&rt, "meeting-point-pt-0-0");
        let [point_x, before, point_w, _] = point.rect;
        assert!(point.visible[3] > 0.0);
        let x = left + width - 8.0;
        assert!(
            x > point_x + point_w && x >= scroll_x && x < scroll_x + scroll_w,
            "wheel must hit the right gutter"
        );
        rt.wheel(x, top + height / 2.0, -240.0);
        rt.wheel_ended();
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.scroll_offset_f64("meeting-scroll").unwrap().1 > 0.0);
        let after = goto_element(&rt, "meeting-point-pt-0-0").rect[1];
        assert!(
            after < before - 100.0,
            "wheel over the side gutter: point y before={before}, after={after}"
        );
    }

    #[test]
    fn reading_meeting_notice_keeps_scroll_position() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = reading_summary(1200.0, 500.0, meeting_fixture(12));
        let settle = |rt: &mut Runtime<State>| {
            for _ in 0..4 {
                rt.frame(0.2);
            }
            rt.settle_all();
            rt.frame(0.0);
        };
        let notice_shown = |rt: &Runtime<State>| {
            rt.elements().iter().any(|e| {
                !e.exiting && e.key.as_deref() == Some(super::super::widgets::PAGE_NOTICES)
            })
        };
        rt.update(|_, tx| tx.scroll_to_instant("meeting-scroll", 0.0, 240.0));
        settle(&mut rt);
        let scrolled = rt.scroll_offset_f64("meeting-scroll").unwrap().1;
        assert!(scrolled > 0.0, "meeting summary did not scroll");

        rt.update(|s, _| s.notice = Some("Synthetic meeting notice.".into()));
        settle(&mut rt);
        assert!(notice_shown(&rt));
        assert!(goto_element(&rt, "meeting-reading-notice").visible[3] > 0.0);
        assert_eq!(
            rt.scroll_offset_f64("meeting-scroll").unwrap().1,
            scrolled,
            "showing a notice changed the meeting scroll"
        );

        let (x, y) = rt.find("notice-dismiss").expect("notice-dismiss");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.state.notice.is_none());
        assert!(!notice_shown(&rt));
        assert_eq!(
            rt.scroll_offset_f64("meeting-scroll").unwrap().1,
            scrolled,
            "dismissing a notice changed the meeting scroll"
        );
    }

    #[test]
    fn reading_meeting_summary_x_is_continuous_across_widths() {
        let _scoped = crate::test_paths::scoped();
        let breakpoint = super::super::widgets::WIDE_WIDTH;
        for (before_width, after_width) in [(breakpoint - 1.0, breakpoint), (1079.0, 1080.0)] {
            let before = reading_summary(before_width, 800.0, meeting_fixture(1));
            let after = reading_summary(after_width, 800.0, meeting_fixture(1));
            let before_x = goto_element(&before, "ctx-0").rect[0];
            let after_x = goto_element(&after, "ctx-0").rect[0];
            assert!(
                (after_x - before_x).abs() <= 1.0,
                "summary x at {before_width}={before_x}, at {after_width}={after_x}"
            );
        }
    }

    #[test]
    fn summary_sections_rebuild_when_the_summary_is_edited() {
        crate::test_paths::isolate();
        let meeting = |text: &str| Meeting {
            source_device_id: None,
            folder: std::path::PathBuf::from("synthetic/perf-summary"),
            device: None,
            id: "1800000000000-1".into(),
            title: "Workshop".into(),
            diary_title: String::new(),
            summary: Summary {
                title: "Workshop".into(),
                topics: vec![Topic {
                    title: "Plan".into(),
                    points: vec![Point {
                        kind: "decided".into(),
                        text: text.into(),
                        who: None,
                        at: vec!["12:34".into()],
                    }],
                }],
                ..Default::default()
            },
            summary_raw: "{}".into(),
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
            search: "workshop".into(),
        };
        let mut state = State::new();
        state.meetings = vec![meeting("Ship the beta on Friday.")];
        state.selected = Some("1800000000000-1".into());
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let m = s.current().expect("selected meeting");
                let p = super::super::theme::palette(false);
                summary_sections(s, m, p, rune::el().w_full())
            },
            (900.0, 800.0),
            Env::default(),
        );
        rt.settle_all();
        rt.frame(0.0);
        let shown = |rt: &Runtime<State>, text: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(text))
        };
        assert!(
            shown(&rt, "Ship the beta on Friday."),
            "decided point shown"
        );
        rt.update(|s, _| {
            s.meetings[0].summary.topics[0].points[0].text = "Ship the beta on Monday!".into();
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            shown(&rt, "Ship the beta on Monday!"),
            "edited decided point replaces the memoized one"
        );
        assert!(
            !shown(&rt, "Ship the beta on Friday."),
            "the stale memoized point is gone"
        );
    }

    #[test]
    fn matches_ignore_case_and_return_byte_ranges() {
        assert_eq!(find_all("Launch the launch", "launch"), vec![0..6, 11..17]);
        assert!(find_all("Launch", "").is_empty());
        assert!(find_all("Launch", "zebra").is_empty());
    }

    #[test]
    fn a_text_whose_case_folding_changes_length_gets_no_marks() {
        // U+0130 lowercases to two characters, so byte ranges would not line up.
        assert!(find_all("\u{130}stanbul launch", "launch").is_empty());
    }

    #[test]
    fn matches_never_split_a_character() {
        let text = "caf\u{e9} CAF\u{c9} caf\u{e9}";
        for r in find_all(text, "caf\u{e9}") {
            assert!(text.is_char_boundary(r.start));
            assert!(text.is_char_boundary(r.end));
        }
    }

    #[test]
    fn turn_avatar_keeps_four_and_a_half_to_one_in_every_theme() {
        use sidenote::core::ThemePreset;
        for dark in [false, true] {
            let mut palettes = vec![("Classic", theme::classic_palette(dark))];
            for (name, preset) in [
                ("Olive", ThemePreset::Olive),
                ("Lime", ThemePreset::Lime),
                ("Rose Clay", ThemePreset::RoseClay),
            ] {
                palettes.push((name, theme::preset_palettes(preset, None, dark).page));
            }
            for (name, p) in palettes {
                for who in ["You", "Me", "Them", "Speaker 1"] {
                    let (fill, fg) = turn_avatar_colors(who, person_color(who, p), p);
                    let ratio = theme::contrast_ratio(fill, fg);
                    assert!(
                        ratio >= theme::MIN_READABLE_ACCENT_CONTRAST,
                        "{name} dark={dark} {who} avatar contrast {ratio:.2}:1"
                    );
                }
                for (i, ink) in p.people.into_iter().enumerate() {
                    let (fill, fg) = turn_avatar_colors("Alex", ink, p);
                    let ratio = theme::contrast_ratio(fill, fg);
                    assert!(
                        ratio >= theme::MIN_READABLE_ACCENT_CONTRAST,
                        "{name} dark={dark} person[{i}] avatar contrast {ratio:.2}:1"
                    );
                }
            }
        }
    }

    fn isolated_goto() -> bool {
        if super::super::isolated_process::run(
            "SIDENOTE_TRANSCRIPT_GOTO_TEST",
            std::thread::current().name().unwrap(),
            |_| {},
        ) {
            return true;
        }
        crate::test_paths::isolate();
        false
    }

    fn goto_line(seconds: u64, who: &str, words: &str) -> super::core::Line {
        super::core::Line {
            at: format!("{}:{:02}", seconds / 60, seconds % 60),
            seconds: Some(seconds),
            who: who.into(),
            language: "English".into(),
            text: words.into(),
        }
    }

    fn goto_page(lines: Vec<super::core::Line>, minutes: Option<u64>) -> Runtime<State> {
        goto_page_with(lines, String::new(), minutes)
    }

    fn goto_page_with(
        lines: Vec<super::core::Line>,
        transcript_raw: String,
        minutes: Option<u64>,
    ) -> Runtime<State> {
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(None, false);
        hex::SKIP_INSTALL_DETECT.set(detect);
        state.meeting_ui.tabs = false;
        state.sidebar_open.set(true);
        state.theme_mode = super::core::ThemeMode::System;
        super::super::scene_agents(&mut state, &["codex"]);
        let id = "1800000000144-943";
        state.meetings = vec![Meeting {
            source_device_id: None,
            id: id.into(),
            folder: super::core::meetings_dir().join(id),
            title: "Harbor survey".into(),
            diary_title: "Harbor survey".into(),
            device: None,
            summary: Summary::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw,
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: lines.into(),
            started: None,
            minutes,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }];
        state.selected = Some(id.into());
        state.load_saved();
        state.toggle_transcript();
        let mut rt = Runtime::with_text(
            state,
            super::super::view,
            (1320.0, 480.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        rt.set_system_dark(false);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    /// What is on the page now, without parts still fading out.
    fn goto_elements(rt: &Runtime<State>) -> impl Iterator<Item = rune::ElementInfo> {
        rt.elements().into_iter().filter(|e| !e.exiting)
    }

    fn goto_element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        let (ancestor, key) = key.split_once('/').unwrap_or(("", key));
        goto_elements(rt)
            .find(|e| {
                e.key.as_deref() == Some(key)
                    && (ancestor.is_empty() || e.path.split('/').any(|part| part == ancestor))
            })
            .unwrap_or_else(|| panic!("missing {key} under {ancestor:?}"))
    }

    fn goto_press(rt: &mut Runtime<State>, key: &str) {
        let [x, y, w, h] = goto_element(rt, key).visible;
        assert!(w > 0.0 && h > 0.0, "{key} must be visible");
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.pointer_move(x, y);
        rt.frame(0.2);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn goto_key(rt: &mut Runtime<State>, key: rune::Key) {
        rt.key(key.into());
        rt.settle_all();
        rt.frame(0.0);
    }

    fn goto_submit(rt: &mut Runtime<State>, stamp: &str) {
        if !rt.state.meeting_ui.time_open {
            let id = rt.state.selected.clone().unwrap();
            let menu = format!("more-meeting-{id}");
            goto_press(rt, &format!("{menu}-button"));
            assert_eq!(rt.state.more_menu.as_deref(), Some(menu.as_str()));
            goto_press(rt, "transcript-time-toggle");
            assert!(rt.state.transcript_jump.focused);
        }
        if !rt.state.transcript_jump.focused {
            goto_press(rt, "transcript-jump");
        }
        assert!(rt.state.transcript_jump.focused);
        goto_key(rt, rune::Key::End);
        for _ in 0..rt.state.transcript_jump.text.chars().count() {
            goto_key(rt, rune::Key::Backspace);
        }
        assert!(rt.state.transcript_jump.text.is_empty());
        for ch in stamp.chars() {
            goto_key(rt, rune::Key::Text(ch.to_string()));
        }
        assert_eq!(rt.state.transcript_jump.text, stamp);
        goto_key(rt, rune::Key::Enter);
        goto_land(rt);
    }

    /// Lets a closing notice leave, then centres the line again as `poll` does after a jump.
    fn goto_land(rt: &mut Runtime<State>) {
        for _ in 0..3 {
            rt.frame(0.2);
        }
        rt.update(|s, tx| {
            if let Some(pending) = s.pending_scroll.take() {
                s.scroll_to_centered_target(pending.key, tx);
            }
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    fn goto_scroll_y(rt: &Runtime<State>) -> f32 {
        goto_element(rt, "transcript-rows").scrolled[1]
    }

    fn goto_highlighted(rt: &Runtime<State>) -> Vec<String> {
        let hit = theme::palette(false).hit;
        let mut keys: Vec<String> = goto_elements(rt)
            .filter(|e| e.fill == hit)
            .filter_map(|e| e.key)
            .filter(|key| {
                key.strip_prefix("line-")
                    .is_some_and(|index| index.parse::<usize>().is_ok())
            })
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn goto_notice_shown(rt: &Runtime<State>) -> bool {
        goto_elements(rt).any(|e| {
            e.text.as_deref() == Some(super::JUMP_NOTICE)
                && e.path
                    .split('/')
                    .any(|part| part == "meeting-reading-notice")
        })
    }

    fn sample_transcript() -> Vec<super::core::Line> {
        (0..30)
            .map(|i| {
                let speaker = if i % 2 == 0 { "Guide" } else { "Mapper" };
                goto_line(7 + i * 10, speaker, &format!("Harbor survey line {i}."))
            })
            .collect()
    }

    #[test]
    fn transcript_goto_closes_when_switching_meetings() {
        if isolated_goto() {
            return;
        }
        let mut rt = goto_page(sample_transcript(), Some(28));
        goto_submit(&mut rt, "99:59");
        assert!(rt.state.meeting_ui.time_open);
        let id = "1800000000145-944";
        rt.update(|s, tx| {
            let mut other = s.meetings[0].clone();
            other.id = id.into();
            other.folder = super::core::meetings_dir().join(id);
            s.meetings.push(other);
            s.select(id, tx);
        });
        assert_eq!(rt.state.selected.as_deref(), Some(id));
        assert!(!rt.state.meeting_ui.time_open);
        super::super::isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_goto_enforces_meeting_bounds_and_first_line() {
        if isolated_goto() {
            return;
        }
        let mut rt = goto_page(sample_transcript(), Some(28));
        assert_eq!(goto_scroll_y(&rt), 0.0);

        for past in ["28:31", "5:00:00"] {
            goto_submit(&mut rt, past);
            assert_eq!(rt.state.highlight, None, "past end {past}");
            assert!(goto_highlighted(&rt).is_empty(), "past end {past}");
            assert_eq!(rt.state.notice.as_deref(), Some(super::JUMP_NOTICE));
            assert!(goto_notice_shown(&rt), "notice missing for {past}");
            assert_eq!(goto_scroll_y(&rt), 0.0, "scrolled on {past}");
        }
        goto_key(&mut rt, rune::Key::Escape);
        assert!(!rt.state.meeting_ui.time_open);
        assert_eq!(rt.state.notice, None);
        assert!(!goto_notice_shown(&rt));
        goto_land(&mut rt);

        goto_submit(&mut rt, "2:30");
        assert_eq!(rt.state.highlight, Some(14));
        assert_eq!(goto_highlighted(&rt), ["line-14"]);
        assert_eq!(rt.state.notice, None);
        assert!(!goto_notice_shown(&rt));
        let mid_scroll = goto_scroll_y(&rt);
        assert!(mid_scroll > 0.0, "middle jump did not scroll");
        let mid_words = goto_element(&rt, "line-14/transcript-words");
        assert_eq!(mid_words.visible, mid_words.rect);

        goto_submit(&mut rt, "99:59");
        assert_eq!(rt.state.highlight, None);
        assert!(goto_highlighted(&rt).is_empty());
        assert_eq!(rt.state.notice.as_deref(), Some(super::JUMP_NOTICE));
        assert!(goto_notice_shown(&rt));
        assert_eq!(goto_scroll_y(&rt), mid_scroll);

        goto_submit(&mut rt, "28:30");
        assert_eq!(rt.state.highlight, Some(29));
        goto_submit(&mut rt, "28:00");
        assert_eq!(rt.state.highlight, Some(29));
        assert_eq!(goto_highlighted(&rt), ["line-29"]);
        assert_eq!(rt.state.notice, None);
        assert!(!goto_notice_shown(&rt));
        let end_scroll = goto_scroll_y(&rt);
        assert!(end_scroll > mid_scroll, "exact end did not scroll to last");
        let end_words = goto_element(&rt, "line-29/transcript-words");
        assert_eq!(end_words.visible, end_words.rect);

        goto_submit(&mut rt, "0:00");
        assert_eq!(rt.state.highlight, Some(0));
        assert_eq!(goto_highlighted(&rt), ["line-0"]);
        assert_eq!(rt.state.notice, None);
        assert!(!goto_notice_shown(&rt));
        assert_eq!(goto_scroll_y(&rt), 0.0);
        let first_words = goto_element(&rt, "line-0/transcript-words");
        assert_eq!(first_words.visible, first_words.rect);

        goto_submit(&mut rt, "2:30");
        assert!(goto_scroll_y(&rt) > 0.0);

        goto_submit(&mut rt, "0:06");
        assert_eq!(rt.state.highlight, Some(0));
        assert_eq!(goto_highlighted(&rt), ["line-0"]);
        assert_eq!(rt.state.notice, None);
        assert!(!goto_notice_shown(&rt));
        assert_eq!(goto_scroll_y(&rt), 0.0);
        let first_words = goto_element(&rt, "line-0/transcript-words");
        assert_eq!(first_words.visible, first_words.rect);

        super::super::isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_goto_original_view_lands_on_a_line_anywhere_in_the_meeting() {
        let segment = |start: f64, end: f64| {
            serde_json::json!({
                "start": start, "end": end, "route": "en", "lang": "en",
                "text_original": "Harbor survey", "english_reading": "Harbor survey",
                "provider": "fixture", "model": "fixture", "status": "checked",
                "sources": [], "translate": false
            })
        };
        let mut m = meeting_fixture(1);
        m.minutes = Some(1);
        m.routed = Some(
            serde_json::from_value(serde_json::json!({
                "schema": "test", "experimental": false, "input_checksum": "test",
                "segments": [segment(7.0, 17.0), segment(27.0, 37.0)],
                "english_reading": "", "wall_seconds": 0.0, "warnings": []
            }))
            .unwrap(),
        );
        for (typed, line) in [
            ("0:00", Some(0)),
            ("0:10", Some(0)),
            ("0:20", Some(0)),
            ("0:27", Some(1)),
            ("0:37", Some(1)),
            ("1:30", Some(1)),
            ("1:31", None),
        ] {
            assert_eq!(
                super::transcript_jump_target(&m, typed, true),
                line,
                "{typed}"
            );
        }
    }

    #[test]
    fn leaving_transcript_dismisses_only_the_time_notice() {
        if isolated_goto() {
            return;
        }
        for tab in [super::Tab::Summary, super::Tab::Notes] {
            for other in [None, Some("Notes saved")] {
                let mut rt = goto_page(sample_transcript(), Some(28));
                rt.update(|s, _| s.meetings[0].notes = "Agenda".into());
                goto_submit(&mut rt, "99:99");
                assert_eq!(rt.state.notice.as_deref(), Some(super::JUMP_NOTICE));
                rt.update(|s, _| {
                    if let Some(message) = other {
                        s.notice = Some(message.into());
                    }
                    s.set_meeting_tab(tab);
                });
                assert_eq!(rt.state.meeting_tab, tab);
                assert!(!rt.state.meeting_ui.time_open);
                assert!(!rt.state.transcript_jump.focused);
                assert_eq!(rt.state.notice.as_deref(), other);
            }
        }
        super::super::isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_goto_uses_last_line_when_saved_length_is_missing_zero_or_short() {
        if isolated_goto() {
            return;
        }
        for minutes in [None, Some(0), Some(1)] {
            let mut rt = goto_page(sample_transcript(), minutes);
            assert_eq!(goto_scroll_y(&rt), 0.0);

            goto_submit(&mut rt, "4:58");
            assert_eq!(rt.state.highlight, None, "minutes={minutes:?}");
            assert!(goto_highlighted(&rt).is_empty(), "minutes={minutes:?}");
            assert_eq!(rt.state.notice.as_deref(), Some(super::JUMP_NOTICE));
            assert!(goto_notice_shown(&rt), "minutes={minutes:?}");
            assert_eq!(goto_scroll_y(&rt), 0.0, "minutes={minutes:?}");

            goto_submit(&mut rt, "4:57");
            assert_eq!(rt.state.highlight, Some(29), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-29"]);
            assert_eq!(rt.state.notice, None);
            assert!(!goto_notice_shown(&rt));
            let end_scroll = goto_scroll_y(&rt);
            assert!(end_scroll > 0.0, "minutes={minutes:?}");
            let end_words = goto_element(&rt, "line-29/transcript-words");
            assert_eq!(end_words.visible, end_words.rect);

            goto_submit(&mut rt, "4:58");
            assert_eq!(rt.state.highlight, None, "minutes={minutes:?}");
            assert!(goto_highlighted(&rt).is_empty(), "minutes={minutes:?}");
            assert_eq!(rt.state.notice.as_deref(), Some(super::JUMP_NOTICE));
            assert!(goto_notice_shown(&rt), "minutes={minutes:?}");
            assert_eq!(goto_scroll_y(&rt), end_scroll, "minutes={minutes:?}");

            goto_submit(&mut rt, "0:00");
            assert_eq!(rt.state.highlight, Some(0), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-0"]);
            assert_eq!(rt.state.notice, None);
            assert!(!goto_notice_shown(&rt));
            assert_eq!(goto_scroll_y(&rt), 0.0, "minutes={minutes:?}");
            let first_words = goto_element(&rt, "line-0/transcript-words");
            assert_eq!(first_words.visible, first_words.rect);
        }

        super::super::isolated_process::acknowledge_pass();
    }

    fn fractional_sample_transcript() -> String {
        let mut rows = vec![
            "[00:00:04.400] Guide (English): Opening harbor check.".to_string(),
            "[00:00:18.200] Mapper (English): First note in second eighteen.".to_string(),
            "[00:00:18.800] Guide (English): Second note in second eighteen.".to_string(),
            "[00:00:25.600] Mapper (English): Later deck tally.".to_string(),
        ];
        for i in 4usize..29 {
            let sec = 30 + (i - 3) * 10;
            let speaker = if i % 2 == 0 { "Guide" } else { "Mapper" };
            rows.push(format!(
                "[00:{:02}:{:02}.400] {speaker} (English): Harbor survey line {i}.",
                sec / 60,
                sec % 60,
            ));
        }
        rows.push("[00:04:57.600] Mapper (English): Final harbor note.".to_string());
        rows.join("\n")
    }

    #[test]
    fn transcript_goto_highlights_a_line_for_its_own_shown_second() {
        if isolated_goto() {
            return;
        }
        let raw = fractional_sample_transcript();
        let lines = super::core::parse_transcript(&raw);
        assert_eq!(lines.len(), 30);

        for minutes in [None, Some(0), Some(1)] {
            let mut rt = goto_page_with(lines.clone(), raw.clone(), minutes);
            assert_eq!(
                goto_element(&rt, "line-0/transcript-time").text.as_deref(),
                Some("0:04"),
                "minutes={minutes:?}"
            );
            assert_eq!(
                goto_element(&rt, "line-1/transcript-time").text.as_deref(),
                Some("0:18"),
                "minutes={minutes:?}"
            );

            assert_eq!(rt.state.meetings[0].target("0:18"), Some(0));
            assert_eq!(rt.state.meetings[0].target("0:18.100"), Some(0));
            assert_eq!(rt.state.meetings[0].target("0:18.200"), Some(1));
            assert_eq!(rt.state.meetings[0].target("0:18.800"), Some(2));
            assert_eq!(rt.state.meetings[0].target("0:25"), Some(2));
            assert_eq!(rt.state.meetings[0].target("0:25.600"), Some(3));

            goto_submit(&mut rt, "0:18");
            assert_eq!(rt.state.highlight, Some(1), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-1"]);
            assert_eq!(rt.state.notice, None);
            assert!(!goto_notice_shown(&rt));

            goto_submit(&mut rt, "0:25");
            assert_eq!(rt.state.highlight, Some(3), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-3"]);
            assert_eq!(rt.state.notice, None);
            assert!(!goto_notice_shown(&rt));

            goto_submit(&mut rt, "0:12");
            assert_eq!(rt.state.highlight, Some(0), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-0"]);

            goto_submit(&mut rt, "0:20");
            assert_eq!(rt.state.highlight, Some(2), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-2"]);

            for (typed, line) in [("0:18.200", 1), ("0:18.800", 2)] {
                goto_submit(&mut rt, typed);
                assert_eq!(rt.state.highlight, Some(line), "{typed}");
            }

            goto_submit(&mut rt, "4:58");
            assert_eq!(rt.state.highlight, None, "minutes={minutes:?}");
            assert!(goto_highlighted(&rt).is_empty(), "minutes={minutes:?}");
            assert_eq!(rt.state.notice.as_deref(), Some(super::JUMP_NOTICE));
            assert!(goto_notice_shown(&rt), "minutes={minutes:?}");

            goto_submit(&mut rt, "4:57");
            assert_eq!(rt.state.highlight, Some(29), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-29"]);
            assert_eq!(rt.state.notice, None);
            assert!(!goto_notice_shown(&rt));
            assert!(goto_scroll_y(&rt) > 0.0, "minutes={minutes:?}");
            assert_eq!(
                goto_element(&rt, "line-29/transcript-time").text.as_deref(),
                Some("4:57"),
                "minutes={minutes:?}"
            );
            let end_words = goto_element(&rt, "line-29/transcript-words");
            assert_eq!(end_words.visible, end_words.rect);

            goto_submit(&mut rt, "0:04");
            assert_eq!(rt.state.highlight, Some(0), "minutes={minutes:?}");
            assert_eq!(goto_highlighted(&rt), ["line-0"]);
            assert_eq!(rt.state.notice, None);
            assert!(!goto_notice_shown(&rt));
            assert_eq!(goto_scroll_y(&rt), 0.0, "minutes={minutes:?}");
            let first_words = goto_element(&rt, "line-0/transcript-words");
            assert_eq!(first_words.visible, first_words.rect);

            rt.update(|s, tx| s.jump("0:18.100", "pt-0-0".into(), tx));
            assert_eq!(rt.state.highlight, Some(0), "minutes={minutes:?}");
            rt.update(|s, tx| s.jump("0:18.800", "pt-0-0".into(), tx));
            assert_eq!(rt.state.highlight, Some(2), "minutes={minutes:?}");
        }

        super::super::isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_goto_original_view_matches_fractional_line_starts() {
        let segment = |start: f64, end: f64| {
            serde_json::json!({
                "start": start, "end": end, "route": "en", "lang": "en",
                "text_original": "Harbor survey", "english_reading": "Harbor survey",
                "provider": "fixture", "model": "fixture", "status": "checked",
                "sources": [], "translate": false
            })
        };
        let mut m = meeting_fixture(1);
        m.routed = Some(
            serde_json::from_value(serde_json::json!({
                "schema": "test", "experimental": false, "input_checksum": "test",
                "segments": [
                    segment(4.4, 18.2),
                    segment(18.2, 18.6),
                    segment(18.7, 24.0),
                    segment(30.6, 36.0),
                    segment(297.6, 297.9)
                ],
                "english_reading": "", "wall_seconds": 0.0, "warnings": []
            }))
            .unwrap(),
        );
        let shown: Vec<Option<u64>> = m
            .routed
            .as_ref()
            .unwrap()
            .original_lines()
            .into_iter()
            .map(|line| line.seconds)
            .collect();
        assert_eq!(shown, [Some(4), Some(18), Some(18), Some(30), Some(297)]);

        for minutes in [None, Some(0), Some(1)] {
            m.minutes = minutes;
            for (typed, line) in [
                ("0:00", Some(0)),
                ("0:04", Some(0)),
                ("0:12", Some(0)),
                ("0:18", Some(1)),
                ("0:20", Some(2)),
                ("0:27", Some(2)),
                ("0:30", Some(3)),
                ("4:57", Some(4)),
                ("4:58", None),
            ] {
                assert_eq!(
                    super::transcript_jump_target(&m, typed, true),
                    line,
                    "minutes={minutes:?} {typed}"
                );
            }
        }

        m.minutes = None;
        m.routed = Some(
            serde_json::from_value(serde_json::json!({
                "schema": "test", "experimental": false, "input_checksum": "test",
                "segments": [
                    segment(4.4, 12.0),
                    {
                        "start": 0.0, "end": 0.0, "route": "en", "lang": "en",
                        "text_original": "Dock tally", "english_reading": "Dock tally",
                        "provider": "fixture", "model": "fixture", "status": "checked",
                        "sources": [{
                            "chunk": { "id": "chunk-1", "start": 18.6, "end": 22.0 },
                            "joined_start": 0.0, "joined_end": 3.4, "scores": null
                        }],
                        "translate": false
                    }
                ],
                "english_reading": "", "wall_seconds": 0.0, "warnings": []
            }))
            .unwrap(),
        );
        assert_eq!(super::transcript_jump_target(&m, "0:18", true), Some(1));
        assert_eq!(super::transcript_jump_target(&m, "0:15", true), Some(0));
        assert_eq!(super::transcript_jump_target(&m, "0:23", true), None);

        m.minutes = Some(1);
        m.routed = Some(
            serde_json::from_value(serde_json::json!({
                "schema": "test", "experimental": false, "input_checksum": "test",
                "segments": [segment(10.0, 40.0), segment(20.4, 25.0)],
                "english_reading": "", "wall_seconds": 0.0, "warnings": []
            }))
            .unwrap(),
        );
        assert_eq!(super::transcript_jump_target(&m, "0:45", true), Some(1));
    }

    #[test]
    fn reading_summary_and_transcript_header_put_the_title_on_one_line() {
        let _scoped = crate::test_paths::scoped();
        for raw in crate::ui::list::BROKEN_TITLES {
            let mut meeting = meeting_fixture(1);
            meeting.title = raw.into();
            meeting.diary_title = raw.into();
            let mut rt = reading_summary(900.0, 2000.0, meeting);
            for tab in [Tab::Summary, Tab::Transcript] {
                if tab == Tab::Transcript {
                    goto_press(&mut rt, "meeting-transcript");
                    let words = goto_element(&rt, "line-0/transcript-words");
                    assert_eq!(words.text.as_deref(), Some("Welcome to the workshop."));
                    assert!(words.visible[2] > 0.0 && words.visible[3] > 0.0);
                }
                assert_eq!(rt.state.meeting_tab, tab);
                let title = goto_element(&rt, "meeting-header/meeting-title");
                assert_eq!(title.text.as_deref(), Some("Supplier catch up"));
                assert_eq!(title.label.as_deref(), Some("Supplier catch up"));
                assert_eq!(title.help.as_deref(), Some("Supplier catch up"));
                assert_eq!(title.rect[3], 31.0, "{tab:?} title must occupy one line");
                assert_eq!(title.visible, title.rect);
                for text in goto_elements(&rt)
                    .flat_map(|e| [e.text, e.label, e.help, e.accessible_name])
                    .flatten()
                {
                    assert!(!text.contains(['\n', '\r']), "{tab:?} drew {text:?}");
                }
                assert_eq!(rt.state.meetings[0].title, raw);
            }
        }
    }
}
