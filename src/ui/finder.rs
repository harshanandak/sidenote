//! The Ctrl+K palette: one box that jumps to a meeting, a page or an action.
//!
//! An empty box lists the actions, the pages and the newest meetings. Typing narrows all three:
//! meetings by the same search the Home list uses, pages and actions by name. Tab hands the query
//! to the Ask bar. A feature that is switched off in Settings never appears here.
use super::{
    State, hex,
    kit::motion,
    list::{flat, people_line, snippet},
    nav::Page,
    roles,
    tasks::View,
    theme::Palette,
    widgets::{ButtonRole, button, hairline, keycap, pressable},
};
use crate::ui::kit::line_input::LineInput;
use rune::{Align, El, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, row};
use rune_kit::{Kit, TextInput};
use sidenote::core::{self, SearchHit};

/// How many meetings a typed query lists.
const MEETING_ROWS: usize = 6;
/// How many of the newest meetings an empty box lists.
const RECENT_ROWS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Meeting(String),
    Company(Option<String>),
    Meetings,
    Tasks,
    People,
    Memory,
    Check,
    Settings(Option<hex::Section>),
    NewMeeting,
    Ask,
    Area(String),
    Project(String),
    Areas,
}

pub struct Entry {
    section: &'static str,
    title: String,
    detail: String,
    hit: Option<SearchHit>,
    target: Target,
}

pub struct Finder {
    entries: Vec<Entry>,
    cursor: usize,
}

fn contains(haystack: &str, needle: &str) -> bool {
    core::normalize_search_text(haystack).contains(needle)
}

/// What the palette lists for `query`. Pages and actions come after the meetings when there is
/// a query, and before them when the box is empty.
fn entries(s: &State, query: &str) -> Vec<Entry> {
    let q = core::normalize_search_text(query);
    let typed = !q.is_empty();
    let f = &s.config.features;

    let mut actions = Vec::new();
    if hex::start_blocked(s).is_none() {
        actions.push(Entry {
            section: "Actions",
            title: "New note".into(),
            detail: "Start recording".into(),
            hit: None,
            target: Target::NewMeeting,
        });
    }
    if s.has_agent() {
        actions.push(Entry {
            section: "Actions",
            title: "Ask".into(),
            detail: if s.selected.is_some() {
                "Ask your agent about this meeting".into()
            } else {
                "Ask your agent about your meetings".into()
            },
            hit: None,
            target: Target::Ask,
        });
    }
    actions.retain(|e| {
        !typed
            || contains(&e.title, &q)
            || contains(&e.detail, &q)
            || (matches!(&e.target, Target::NewMeeting) && contains("meeting", &q))
    });

    let page = |title: &str, detail: &str, target: Target| Entry {
        section: "Pages",
        title: title.into(),
        detail: detail.into(),
        hit: None,
        target,
    };
    let mut pages = vec![page("Notes", "Every meeting", Target::Meetings)];
    if f.tasks {
        pages.push(page("Tasks", "Tasks from your meetings", Target::Tasks));
    }
    if f.people {
        pages.push(page(
            "People",
            "Our team and external contacts",
            Target::People,
        ));
    }
    if f.memory {
        pages.push(page(
            "Memory",
            "What your meetings taught it",
            Target::Memory,
        ));
    }
    if f.daily_check && f.memory {
        pages.push(page("Diary", "Your days, newest first", Target::Check));
    }
    pages.push(page(
        "Settings",
        "Recording, models and this app",
        Target::Settings(None),
    ));
    if typed {
        // The Settings tabs are listed by name only when the query asks for one of them.
        for section in hex::Section::ALL
            .into_iter()
            .filter(|section| hex::settings::section_visible(s, *section))
        {
            pages.push(page(
                &format!("Settings \u{b7} {}", section.name()),
                section.blurb(),
                Target::Settings(Some(section)),
            ));
        }
        pages.retain(|e| contains(&e.title, &q) || contains(&e.detail, &q));
    }

    if f.people && (!typed || contains("All companies company records people", &q)) {
        pages.push(page(
            "Companies",
            "All companies and records",
            Target::Company(None),
        ));
    }
    if f.people {
        for (id, name) in super::companies::person_company_choices(s) {
            if !typed
                || contains(&name, &q)
                || (!s.orgs.orgs.contains_key(&id)
                    && s.companies.data.catalog.records.get(&id).is_some_and(|c| {
                        c.domain
                            .iter()
                            .chain(&c.aliases)
                            .any(|value| contains(value, &q))
                    }))
                || s.orgs
                    .effective_domains(&id)
                    .iter()
                    .any(|d| contains(d, &q))
                || s.orgs
                    .effective_aliases(&id)
                    .iter()
                    .any(|a| contains(a, &q))
            {
                pages.push(page(&name, "Company", Target::Company(Some(id))));
            }
        }
    }
    let mut meetings = Vec::new();
    if f.projects && typed {
        if contains("Areas project migration", &q) {
            pages.push(page(
                "Areas",
                "All areas and project migration",
                Target::Areas,
            ));
        }
        for area in s
            .areas
            .catalog
            .areas
            .values()
            .filter(|a| contains(&a.name, &q) || a.aliases.iter().any(|n| contains(n, &q)))
        {
            pages.push(page(&area.name, "Area", Target::Area(area.id.clone())));
        }
        for project in s
            .areas
            .catalog
            .projects
            .values()
            .filter(|p| p.converted_to.is_none() && contains(&p.name, &q))
        {
            pages.push(page(
                &project.name,
                "Project",
                Target::Project(project.name.clone()),
            ));
        }
    }
    if typed {
        for hit in core::search_first(&s.meetings, query.trim(), MEETING_ROWS) {
            if let Some(m) = s.meetings.iter().find(|m| m.id == hit.meeting_id) {
                meetings.push(Entry {
                    section: "Meetings",
                    title: m.title.clone(),
                    detail: meeting_detail(m),
                    hit: Some(hit),
                    target: Target::Meeting(m.id.clone()),
                });
            }
        }
    } else {
        for index in core::group_by_day(&s.meetings)
            .into_iter()
            .flat_map(|g| g.meeting_indices)
            .take(RECENT_ROWS)
        {
            let m = &s.meetings[index];
            meetings.push(Entry {
                section: "Recent meetings",
                title: m.title.clone(),
                detail: meeting_detail(m),
                hit: None,
                target: Target::Meeting(m.id.clone()),
            });
        }
    }

    let mut out = Vec::new();
    if typed {
        out.extend(meetings);
        out.extend(pages);
        out.extend(actions);
    } else {
        out.extend(actions);
        out.extend(pages);
        out.extend(meetings);
    }
    out
}

/// "Mon 3 Nov, Maya, Priya and 1 more".
fn meeting_detail(m: &core::Meeting) -> String {
    let when = m
        .started
        .map(|t| t.format("%a %-d %b").to_string())
        .unwrap_or_default();
    let who = people_line(m);
    if when.is_empty() {
        who
    } else {
        format!("{when} \u{b7} {who}")
    }
}

impl State {
    pub fn open_finder(&mut self) {
        let timing = super::Operation::new(super::TimedAction::Finder);
        self.updates.listener_open.set(None);
        if self.config.features.people {
            self.load_missing_orgs();
        }
        self.finder_query = TextEdit::new("");
        self.finder_query.focused = true;
        self.finder = Some(Finder {
            entries: entries(self, ""),
            cursor: 0,
        });
        timing.ready();
    }

    pub fn close_finder(&mut self) {
        self.finder = None;
        self.finder_query = TextEdit::new("");
    }

    pub fn toggle_finder(&mut self) {
        if self.finder.is_some() {
            self.close_finder();
        } else {
            self.open_finder();
        }
    }

    pub(super) fn finder_changed(&mut self) {
        let timing = super::Operation::new(super::TimedAction::FinderQuery);
        let entries = entries(self, &self.finder_query.text);
        if let Some(f) = self.finder.as_mut() {
            f.entries = entries;
            f.cursor = 0;
        }
        timing.ready();
    }

    /// Rebuilds an open palette after background data changes without clearing the query
    /// or losing the highlighted target.
    pub(super) fn finder_refresh(&mut self) {
        if self.finder.is_none() {
            return;
        }
        let entries = entries(self, &self.finder_query.text);
        if let Some(f) = self.finder.as_mut() {
            let selected = f.entries.get(f.cursor).map(|e| &e.target);
            let cursor = selected
                .and_then(|target| entries.iter().position(|e| &e.target == target))
                .unwrap_or_else(|| f.cursor.min(entries.len().saturating_sub(1)));
            f.entries = entries;
            f.cursor = cursor;
        }
    }

    fn finder_move(&mut self, delta: isize, tx: &mut Tx) {
        let Some(f) = self.finder.as_mut() else {
            return;
        };
        let last = f.entries.len().saturating_sub(1) as isize;
        f.cursor = (f.cursor as isize + delta).clamp(0, last) as usize;
        tx.scroll_into_view(format!("finder-row-{}", f.cursor));
    }

    /// Does what the row at `index` says, and closes the palette.
    fn finder_run(&mut self, index: usize, tx: &mut Tx) {
        let Some(target) = self
            .finder
            .as_ref()
            .and_then(|f| f.entries.get(index))
            .map(|e| e.target.clone())
        else {
            return;
        };
        self.close_finder();
        match target {
            Target::Company(id) => self.open_company(id),
            Target::Meeting(id) => self.select(&id, tx),
            Target::Meetings => self.go_meetings(),
            Target::People => self.open_people(),
            Target::Tasks => {
                self.set_view(View::Tasks);
                self.nav_done();
            }
            Target::Memory => {
                self.open_memory();
                self.nav_done();
            }
            Target::Check => {
                self.open_check();
                self.nav_done();
            }
            Target::Settings(section) => {
                self.open_hex();
                if let Some(section) =
                    section.filter(|section| hex::settings::section_visible(self, *section))
                {
                    self.hex.section = section;
                }
                self.nav_done();
            }
            Target::NewMeeting => self.new_meeting(),
            Target::Ask => self.focus_ask(""),
            Target::Area(id) => self.set_filter(super::nav::Filter::Area(id)),
            Target::Project(name) => self.set_filter(super::nav::Filter::Project(name)),
            Target::Areas => self.set_filter(super::nav::Filter::Areas),
        }
    }

    /// Focuses the current Ask bar, falling back to the Meetings list.
    /// An empty `question` keeps the draft and its cursor.
    pub fn focus_ask(&mut self, question: &str) {
        if !matches!(self.page(), Page::Home | Page::Meetings | Page::Companies) || self.on_live() {
            self.go_meetings();
        }
        if !question.trim().is_empty() {
            self.question = TextEdit::new(question);
        }
        self.question.focused = true;
    }

    /// The typed text becomes a question in the Ask bar.
    fn finder_ask_query(&mut self) {
        if !self.has_agent() {
            return;
        }
        let question = self.finder_query.text.trim().to_string();
        self.close_finder();
        self.focus_ask(&question);
    }
}

/// The keys the palette owns: Up and Down, Enter, Tab and Escape. The box and the window both
/// call this, so the keys work whether or not the box still has focus.
pub fn key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.finder.is_none() {
        return false;
    }
    match e.key {
        Key::Escape => s.close_finder(),
        Key::Up => s.finder_move(-1, tx),
        Key::Down => s.finder_move(1, tx),
        Key::Enter => {
            let at = s.finder.as_ref().map_or(0, |f| f.cursor);
            s.finder_run(at, tx);
        }
        Key::Tab => s.finder_ask_query(),
        _ => return false,
    }
    true
}

fn result_row(i: usize, e: &Entry, active: bool, p: Palette) -> El {
    // A meeting needs two lines and its match; a page or an action reads on one line.
    let single = !matches!(e.target, Target::Meeting(_));
    let title = flat(&e.title);
    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0);
    if single {
        text_col = text_col.child(
            row()
                .gap(10.0)
                .items_center()
                .child(roles::NAME.line(title.as_str(), p.ink))
                .child(roles::META.line(&e.detail, p.faint).grow(1.0)),
        );
    } else {
        text_col = text_col
            .child(roles::NAME.line(title.as_str(), p.ink))
            .child(roles::META.line(&e.detail, p.soft));
    }
    if let Some(hit) = &e.hit {
        text_col = text_col.child(snippet(hit, p));
    }
    let mut r = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .px(12.0)
        .py(if single { 7.0 } else { 8.0 })
        .radius(crate::ui::kit::tokens::corner(8.0))
        .child(text_col);
    if active {
        r = r.fill(p.chip).child(keycap("Enter", p));
    }
    pressable(r)
        .key(format!("finder-row-{i}"))
        .label(title)
        .hover(p.chip)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| s.finder_run(i, tx))
}

fn hint(cap: &str, words: &str, p: Palette) -> El {
    row()
        .gap(6.0)
        .items_center()
        .child(keycap(cap, p))
        .child(roles::meta(words, p))
}

/// The palette over the whole window, or nothing while it is closed.
pub fn overlay(s: &State, k: &Kit, p: Palette, narrow: bool) -> Option<El> {
    let f = s.finder.as_ref()?;
    let has_results = !f.entries.is_empty();
    let has_agent = s.has_agent();
    let input = TextInput::new(&s.finder_query)
        .plain()
        .placeholder("\u{2009}Search or jump to")
        .label("Search notes, pages and actions")
        .height(52.0)
        .on_line_edit(|s: &mut State| &mut s.finder_query)
        .on_change(|s: &mut State, _| s.finder_changed())
        .on_key(key)
        .build(k)
        .key("finder-input")
        .px(8.0)
        .w_full();
    let mut list = col().w_full().px(6.0).pb(8.0);
    let mut section = "";
    for (i, e) in f.entries.iter().enumerate() {
        if e.section != section {
            section = e.section;
            list = list.child(
                roles::META
                    .bold()
                    .wrap(section, p.faint)
                    .px(12.0)
                    .pt(12.0)
                    .pb(4.0),
            );
        }
        list = list.child(result_row(i, e, i == f.cursor, p));
    }
    if !has_results {
        let mut empty = col()
            .px(12.0)
            .py(12.0)
            .gap(8.0)
            .child(roles::SMALL.wrap("Nothing matches.", p.soft));
        if has_agent {
            empty = empty.child(
                button(
                    "Ask your agent",
                    "finder-ask-query",
                    ButtonRole::Secondary,
                    p,
                )
                .self_start()
                .on_press(State::finder_ask_query),
            );
        }
        list = list.child(empty);
    }
    let mut foot = row().w_full().gap(16.0).items_center().px(16.0).py(9.0);
    if has_results {
        foot = foot.child(hint("Enter", "Open", p));
    }
    if has_agent {
        foot = foot.child(hint("Tab", "Ask your agent", p));
    }
    foot = foot.child(hint("Esc", "Close", p));
    let card = col()
        .key("finder-card")
        .w_full()
        .max_w(620.0)
        .radius(crate::ui::kit::tokens::corner(14.0))
        .fill(p.card)
        .border(1.0, p.line)
        .shadow(12.0, 40.0, p.shadow)
        .transition(motion::popover(Side::Bottom, Align::Center))
        .child(input)
        .child(hairline(p))
        .child(
            col()
                .key("finder-scroll")
                .w_full()
                .max_h(if narrow { 360.0 } else { 480.0 })
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        )
        .child(hairline(p))
        .child(foot);
    Some(
        col()
            .key("finder")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .transition(motion::scrim())
            .child(
                el().key("finder-scrim")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(p.scrim)
                    .on_press(|s: &mut State| s.close_finder()),
            )
            .child(
                col()
                    .pin(
                        Some(0.0),
                        Some(if narrow { 56.0 } else { 84.0 }),
                        Some(0.0),
                        None,
                    )
                    .items_center()
                    .px(if narrow { 10.0 } else { 20.0 })
                    .child(card),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_first_rows_match_full_search() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.meetings = ["budgeting", "budegt", "rebudget", "budget"]
            .into_iter()
            .cycle()
            .take(16)
            .enumerate()
            .map(|(i, title)| {
                super::super::perf_meeting(
                    i.to_string(),
                    title.into(),
                    chrono::Local::now(),
                    Default::default(),
                )
            })
            .collect();
        for query in ["budget", "budg", "budegt", "udge", "missing"] {
            let rows: Vec<_> = entries(&state, query)
                .into_iter()
                .filter_map(|entry| entry.hit)
                .collect();
            let expected: Vec<_> = core::search(&state.meetings, query)
                .into_iter()
                .take(MEETING_ROWS)
                .collect();
            assert_eq!(rows, expected);
        }
    }

    #[test]
    fn new_note_action_matches_note_meeting_and_record() {
        crate::test_paths::isolate();
        let mut state = State::new();
        crate::ui::hex::notes_stop_tests::set_listener_ready(&mut state, true);
        struct NativeReady;
        impl Drop for NativeReady {
            fn drop(&mut self) {
                sidenote::recorder::set_native_ready_for_tests(None);
            }
        }
        sidenote::recorder::set_native_ready_for_tests(Some(true));
        let _native_ready = NativeReady;
        for query in ["note", "meeting", "record"] {
            let matches: Vec<_> = entries(&state, query)
                .into_iter()
                .filter(|entry| matches!(&entry.target, Target::NewMeeting))
                .collect();
            assert_eq!(matches.len(), 1, "{query}");
            assert_eq!(matches[0].title, "New note");
        }
    }

    #[test]
    fn legacy_company_is_available_in_picker_and_finder_before_migration() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.orgs = Default::default();
        state.companies.data = Default::default();
        state.companies.data.catalog.records.insert(
            "old".into(),
            core::companies::Company {
                id: "old".into(),
                name: "Cedar".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            crate::ui::companies::person_company_choices(&state),
            vec![("old".to_owned(), "Cedar".to_owned())]
        );
        assert!(
            entries(&state, "cedar")
                .iter()
                .any(|entry| matches!(&entry.target, Target::Company(Some(id)) if id == "old"))
        );
    }

    #[test]
    fn palette_matches_all_companies_and_opens_company_by_name_or_domain() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        let mut orgs = sidenote::core::orgs::OrgsSnapshot::default();
        orgs.orgs.insert(
            "northstar".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                sidenote::core::orgs::Organization {
                    name: "Northstar".into(),
                    domains: vec!["northstar.example".into()],
                    ..Default::default()
                },
            ),
        );
        state.orgs = std::sync::Arc::new(orgs);

        assert!(
            entries(&state, "all companies")
                .iter()
                .any(|entry| matches!(entry.target, Target::Company(None)))
        );
        assert!(
            !entries(&state, "nonexistent")
                .iter()
                .any(|entry| matches!(entry.target, Target::Company(_)))
        );

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
            },
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.on_key = Some(super::super::on_key);
        for query in ["northstar", "northstar.example"] {
            rt.update(|s, _| {
                s.companies.open = false;
                s.companies.selected = None;
                s.open_finder();
                s.finder_query.text = query.into();
                s.finder_changed();
            });
            rt.frame(0.2);
            assert!(matches!(
                rt.state
                    .finder
                    .as_ref()
                    .and_then(|f| f.entries.first())
                    .map(|e| &e.target),
                Some(Target::Company(Some(id))) if id == "northstar"
            ));
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: rune::Mods::default(),
            });
            rt.frame(0.2);
            assert!(rt.state.finder.is_none());
            assert!(rt.state.companies.open);
            assert_eq!(rt.state.companies.selected.as_deref(), Some("northstar"));
        }

        rt.update(|s, _| {
            s.open_finder();
            s.finder_query.text = "nonexistent".into();
            s.finder_changed();
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|node| node.text.as_deref() == Some("Nothing matches."))
        );
    }

    #[test]
    fn open_finder_loads_saved_orgs_when_memory_is_empty() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        let task_store = core::TaskStore::new(root.path().to_path_buf());
        task_store
            .update_org("savedco", |o| {
                o.name = "SavedCo".into();
                o.domains = vec!["savedco.example".into()];
            })
            .unwrap();
        let mut state = State::new();
        state.store = core::StateStore::new(root.path().to_path_buf());
        state.config.features.people = true;
        state.orgs = Default::default();

        state.open_finder();
        assert!(state.orgs.orgs.contains_key("savedco"));
        assert!(
            state
                .finder
                .as_ref()
                .expect("finder open")
                .entries
                .iter()
                .any(|e| matches!(&e.target, Target::Company(Some(id)) if id == "savedco"))
        );
    }

    #[test]
    fn hub_orgs_refresh_rebuilds_open_palette_and_opens_company() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.orgs = Default::default();

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
            },
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.on_key = Some(super::super::on_key);
        rt.update(|s, _| {
            s.open_finder();
            s.finder_query.text = "northstar".into();
            s.finder_changed();
        });
        rt.frame(0.2);
        assert!(
            rt.elements()
                .iter()
                .any(|node| node.text.as_deref() == Some("Nothing matches."))
        );

        let mut orgs = sidenote::core::orgs::OrgsSnapshot::default();
        orgs.orgs.insert(
            "northstar".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                sidenote::core::orgs::Organization {
                    name: "Northstar".into(),
                    domains: vec!["northstar.example".into()],
                    ..Default::default()
                },
            ),
        );
        rt.update(|s, _| {
            let _pin = super::super::pin_mutation_generation();
            let applied = s.apply_hub_result(super::super::refresh::HubResult {
                generation: super::super::mutation_generation(),
                read_seq: sidenote::core::orgs::next_read_seq(),
                options: s.refresh_options(),
                graph: None,
                orgs: Some(std::sync::Arc::new(orgs)),
                chats: None,
            });
            assert!(applied);
            assert_eq!(s.finder_query.text, "northstar");
        });
        rt.frame(0.2);
        assert!(matches!(
            rt.state
                .finder
                .as_ref()
                .and_then(|f| f.entries.first())
                .map(|e| &e.target),
            Some(Target::Company(Some(id))) if id == "northstar"
        ));
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.2);
        assert!(rt.state.finder.is_none());
        assert!(rt.state.companies.open);
        assert_eq!(rt.state.companies.selected.as_deref(), Some("northstar"));
    }

    #[test]
    fn hub_orgs_refresh_preserves_highlighted_target() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        let mut initial = sidenote::core::orgs::OrgsSnapshot::default();
        initial.orgs.insert(
            "zeta".into(),
            meetings_domain::entity::Register::new(
                meetings_domain::PERSONAL_WORKSPACE_ID,
                sidenote::core::orgs::Organization {
                    name: "Zeta".into(),
                    ..Default::default()
                },
            ),
        );
        state.orgs = std::sync::Arc::new(initial);
        state.open_finder();
        let before_index = state
            .finder
            .as_ref()
            .and_then(|f| {
                f.entries
                    .iter()
                    .position(|e| matches!(&e.target, Target::Company(Some(id)) if id == "zeta"))
            })
            .expect("zeta row present");
        state.finder.as_mut().unwrap().cursor = before_index;

        let mut updated = sidenote::core::orgs::OrgsSnapshot::default();
        for (id, name) in [("alpha", "Alpha"), ("zeta", "Zeta")] {
            updated.orgs.insert(
                id.into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    sidenote::core::orgs::Organization {
                        name: name.into(),
                        ..Default::default()
                    },
                ),
            );
        }
        let _pin = super::super::pin_mutation_generation();
        let applied = state.apply_hub_result(super::super::refresh::HubResult {
            generation: super::super::mutation_generation(),
            read_seq: sidenote::core::orgs::next_read_seq(),
            options: state.refresh_options(),
            graph: None,
            orgs: Some(std::sync::Arc::new(updated)),
            chats: None,
        });
        assert!(applied);
        let f = state.finder.as_ref().expect("finder still open");
        assert_eq!(f.cursor, before_index + 1);
        assert_eq!(
            f.entries[f.cursor].target,
            Target::Company(Some("zeta".into()))
        );
    }

    #[test]
    fn finder_lists_only_live_orgs_without_catalog_records() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        let mut orgs = sidenote::core::orgs::OrgsSnapshot::default();
        for (id, archived) in [("relay", false), ("hidden", true)] {
            orgs.orgs.insert(
                id.into(),
                meetings_domain::entity::Register::new(
                    meetings_domain::PERSONAL_WORKSPACE_ID,
                    sidenote::core::orgs::Organization {
                        name: "Cedar".into(),
                        domains: vec!["trees.example".into()],
                        aliases: vec!["Pine".into()],
                        archived,
                        ..Default::default()
                    },
                ),
            );
        }
        state.orgs = std::sync::Arc::new(orgs);
        for query in ["cedar", "trees.example", "pine"] {
            let ids: Vec<_> = entries(&state, query)
                .into_iter()
                .filter_map(|entry| match entry.target {
                    Target::Company(id) => id,
                    _ => None,
                })
                .collect();
            assert_eq!(ids, ["relay"]);
        }
    }

    #[test]
    fn empty_results_offer_ask_by_pointer_or_tab() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.ask_settings.connection.settings.enabled = true;
        state.open_finder();
        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, true).unwrap_or_else(el)
            },
            (390.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        let has_open_hint = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|node| node.text.as_deref() == Some("Open"))
        };
        assert!(has_open_hint(&rt));
        assert!(rt.find("finder-ask-query").is_none());

        const QUERY: &str = "zebra";
        for by_pointer in [true, false] {
            rt.update(|s, _| {
                s.open_finder();
                s.finder_query.text = format!(" {QUERY} ");
                s.finder_changed();
            });
            rt.frame(0.2);
            assert!(!has_open_hint(&rt));
            let (x, y) = rt.find("finder-ask-query").expect("empty-state Ask button");
            if by_pointer {
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            } else {
                rt.key(KeyEvent {
                    key: Key::Tab,
                    mods: rune::Mods::default(),
                });
            }
            rt.frame(0.2);
            assert!(rt.state.finder.is_none());
            assert!(rt.state.page() == Page::Home);
            assert_eq!(rt.state.question.text, QUERY);
            assert!(rt.state.question.focused);
        }
    }

    #[test]
    fn finder_flattens_meeting_titles_labels_and_keeps_match_ranges() {
        crate::test_paths::isolate();
        for raw in ["Supplier\ncatch up", "Supplier\r\ncatch up"] {
            let mut state = State::new();
            state.meetings = vec![super::super::perf_meeting(
                "synthetic-1".into(),
                raw.into(),
                chrono::Local::now(),
                Default::default(),
            )];
            let mut rt = rune::Runtime::with_text(
                state,
                |s: &State, _| {
                    let p = super::super::theme::palette(true);
                    overlay(s, &super::super::theme::kit(&p), p, false).unwrap_or_else(el)
                },
                (1280.0, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(
                    crate::ui::theme::fonts(),
                    (crate::ui::theme::SANS, "Inter Variable"),
                ),
            );
            rt.update(|s, _| s.open_finder());
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let recent_idx = rt
                .state
                .finder
                .as_ref()
                .expect("finder open")
                .entries
                .iter()
                .position(|e| e.target == Target::Meeting("synthetic-1".into()))
                .expect("recent meeting entry");
            let recent_key = format!("finder-row-{recent_idx}");
            let elements = rt.elements();
            let recent_row = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(recent_key.as_str()))
                .unwrap_or_else(|| panic!("missing {recent_key}"));
            assert_eq!(
                recent_row.label.as_deref(),
                Some("Supplier catch up"),
                "recent {raw:?}"
            );
            let recent_text = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&recent_row.path)
                        && e.text.as_deref() == Some("Supplier catch up")
                })
                .unwrap_or_else(|| panic!("missing recent title for {raw:?}"));
            assert!(
                recent_text.rect[3] <= roles::NAME.lh + 1.0,
                "recent {raw:?}: {:?}",
                recent_text.rect
            );

            rt.update(|s, _| {
                s.finder_query.text = "catch".into();
                s.finder_changed();
            });
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);

            let finder = rt.state.finder.as_ref().expect("finder open");
            assert_eq!(
                finder.entries[0].target,
                Target::Meeting("synthetic-1".into())
            );
            let hit = finder.entries[0].hit.as_ref().expect("meeting title hit");
            assert_eq!(hit.source, core::SearchSource::Title);
            let (flat_text, ranges) =
                super::super::list::flat_ranges(&hit.snippet.text, &hit.snippet.matches);
            assert_eq!(flat_text, "Supplier catch up");
            assert_eq!(ranges, vec![9..14]);
            assert_eq!(&flat_text[ranges[0].clone()], "catch");

            let elements = rt.elements();
            let row = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("finder-row-0"))
                .expect("missing finder-row-0");
            assert_eq!(
                row.label.as_deref(),
                Some("Supplier catch up"),
                "search {raw:?}"
            );
            let shown: Vec<_> = elements
                .iter()
                .filter(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref() == Some("Supplier catch up")
                })
                .collect();
            assert_eq!(shown.len(), 2, "expected title and snippet for {raw:?}");
            for node in shown {
                assert!(
                    node.rect[3] <= roles::NAME.lh + 1.0,
                    "search {raw:?}: {:?}",
                    node.rect
                );
            }
            assert!(
                !elements.iter().any(|e| {
                    !e.exiting
                        && e.path.starts_with(&row.path)
                        && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                }),
                "search {raw:?}: raw line break remained"
            );
            assert_eq!(rt.state.meetings[0].title, raw);
        }
    }

    #[test]
    fn finder_finds_a_project_by_the_name_shown() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.projects = true;
        for name in [
            "Contoso\nautumn review",
            "Contoso\r\nautumn review",
            "Contoso  autumn review",
        ] {
            state.areas.catalog.projects.insert(
                "contoso".into(),
                core::areas::Project {
                    schema_version: 1,
                    id: "contoso".into(),
                    name: name.into(),
                    area_id: None,
                    status: core::areas::Status::Active,
                    converted_to: None,
                    extra: Default::default(),
                },
            );
            for typed in ["contoso autumn", "Contoso  autumn"] {
                assert!(
                    entries(&state, typed)
                        .iter()
                        .any(|e| matches!(&e.target, Target::Project(found) if found == name)),
                    "{name:?} {typed:?}"
                );
            }
        }
        let targets = |query: &str| -> Vec<Target> {
            entries(&state, query)
                .into_iter()
                .map(|e| e.target)
                .collect()
        };
        assert_eq!(targets("  "), targets(""));
    }
}
