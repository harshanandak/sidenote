use super::{
    State, ask, cards, roles,
    theme::Palette,
    widgets::{home_page_shell, home_screen_header, notice_bar, state::empty_state},
};
use chrono::{Local, NaiveDate, Timelike};
use rune::{Color, El, col, row, text};
use rune_kit::Kit;
use sidenote::core::{Meeting, TaskItem, TaskStatus, Teams, is_cleared, people};
use std::collections::HashSet;

fn greeting(hour: u32, owner: &str) -> String {
    let hello = match hour {
        0..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    };
    match owner.split_whitespace().next() {
        Some(first) => format!("{hello}, {first}"),
        None => hello.into(),
    }
}

fn recent_meetings(meetings: &[Meeting], today: NaiveDate) -> impl Iterator<Item = &Meeting> {
    let yesterday = today.pred_opt().unwrap_or(today);
    meetings
        .iter()
        .filter(move |m| m.started.is_some_and(|at| at.date_naive() >= yesterday))
}

fn needs_you(task: &TaskItem, owner: &str, teams: &Teams) -> bool {
    let owned = |name| !owner.is_empty() && people::key(&teams.owner_name(name)) == owner;
    !task.done
        && task.status != TaskStatus::Waiting
        && (task.mine == Some(true) || task.owner.as_deref().is_some_and(owned))
}

// The profile name the sidebar shows; engine_settings.owner_name is only a legacy import snapshot.
fn your_name(s: &State) -> &str {
    s.ai_notes
        .settings
        .as_ref()
        .map_or("", |n| n.your_name.trim())
}

fn late_tasks(needs: &[&TaskItem], today: NaiveDate) -> (usize, String) {
    let mut dates = needs
        .iter()
        .filter_map(|task| task.due_date)
        .filter(|&d| d < today);
    let first = dates.next();
    let late = usize::from(first.is_some()) + dates.count();
    let label = match (late, first) {
        (1, Some(date)) => {
            let days = (today - date).num_days();
            let unit = if days == 1 { "day" } else { "days" };
            format!("1 is {days} {unit} late")
        }
        _ => format!("{late} late"),
    };
    (late, label)
}

fn meetings_label(n: usize) -> String {
    format!("{n} meetings since yesterday")
}

fn tile(
    key: &str,
    count: usize,
    [singular, plural]: [&str; 2],
    subline: String,
    sub_ink: Color,
    p: Palette,
) -> El {
    let label = if count == 1 { singular } else { plural };
    cards::panel(p)
        .key(key)
        .px(16.0)
        .py(12.0)
        .gap(1.0)
        .child(
            row()
                .items_end()
                .gap(8.0)
                .child(roles::METRIC.wrap(count.to_string(), p.ink))
                .child(roles::SMALL.medium().wrap(label, p.ink).mb(roles::META_GAP)),
        )
        .child(roles::META.line(subline, sub_ink))
}

fn brief_rows<'a>(rows: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    rows.map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|text| !text.is_empty() && seen.insert(text.clone()))
        .collect()
}

fn brief_group(label: &str, empty: &str, rows: Vec<String>, p: Palette) -> El {
    col()
        .gap(4.0)
        .child(roles::GROUP.wrap(label, p.soft))
        .children(rows.is_empty().then(|| roles::SMALL.wrap(empty, p.soft)))
        .children(rows.into_iter().map(|text| roles::READ.wrap(text, p.ink)))
}

fn recent_brief_rows(meetings: &[&Meeting]) -> (Vec<String>, Vec<String>) {
    let points = |kind: &'static str| {
        meetings
            .iter()
            .flat_map(|meeting| meeting.points())
            .filter(move |point| point.kind == kind)
            .map(|point| point.text.as_str())
    };
    let questions = meetings
        .iter()
        .flat_map(|meeting| &meeting.summary.to_settle)
        .map(|item| item.question.as_str());
    (
        brief_rows(points("decided")),
        brief_rows(points("open").chain(questions)),
    )
}

fn daily_brief(
    meeting_count: usize,
    summary: Option<&str>,
    decisions: Vec<String>,
    questions: Vec<String>,
    p: Palette,
) -> El {
    cards::panel(p).key("home-daily-brief").child(
        col()
            .padding(16.0)
            .gap(12.0)
            .child(roles::SECTION.wrap(summary.unwrap_or("What changed since yesterday"), p.ink))
            .child(brief_group("Decided", "No decisions", decisions, p))
            .child(brief_group("Still open", "No open questions", questions, p))
            .child(roles::META.wrap(format!("From {}", meetings_label(meeting_count)), p.soft)),
    )
}

fn task_sections<'a>(
    tasks: &'a [TaskItem],
    owner: &str,
    teams: &Teams,
    cutoff: Option<NaiveDate>,
    today: NaiveDate,
) -> (Vec<&'a TaskItem>, Vec<&'a TaskItem>) {
    let owner = people::key(&teams.owner_name(owner));
    let mut needs = Vec::new();
    let mut waiting = Vec::new();
    // Tasks the user cleared on the Tasks page stay cleared here.
    for task in tasks
        .iter()
        .filter(|task| !task.done && !is_cleared(task, cutoff))
    {
        let mine = needs_you(task, &owner, teams);
        // Status, not waiting_on: a finished blocker turns the task back to Todo but keeps the link.
        if task.status == TaskStatus::Waiting || (!mine && task.owner.is_some()) {
            waiting.push(task);
        } else if mine {
            needs.push(task);
        }
    }
    needs.sort_by_key(|task| {
        if task.is_overdue(today) {
            0
        } else if task.due_date == Some(today) {
            1
        } else {
            2
        }
    });
    (needs, waiting)
}

fn task_card(key: &str, title: &str, tasks: &[&TaskItem], today: NaiveDate, p: Palette) -> El {
    let rows = tasks.iter().map(|task| {
        let due = task.due_date.map(|date| {
            let label = if task.is_overdue(today) {
                "Late"
            } else {
                "Due"
            };
            format!("{label} {}", date.format("%-d %b"))
        });
        let waiting = task.waiting_label.as_deref().or_else(|| {
            task.waiting_on
                .as_ref()
                .and_then(|value| value.text.as_deref())
        });
        let meta = [
            task.owner.as_deref(),
            due.as_deref().or(task.due.as_deref()),
            waiting,
            Some(task.meeting_title.as_str()),
        ]
        .into_iter()
        .flatten()
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        col()
            .gap(2.0)
            .child(roles::TITLE.wrap(&task.title, p.ink))
            .child(roles::META.wrap(meta, p.soft))
    });
    cards::panel(p).key(key).child(
        col()
            .padding(16.0)
            .gap(12.0)
            .child(roles::SECTION.wrap(title, p.ink))
            .children(
                tasks
                    .is_empty()
                    .then(|| roles::SMALL.wrap("No tasks", p.soft)),
            )
            .children(rows),
    )
}

fn document(s: &State, p: Palette, narrow: bool, today: NaiveDate, hour: u32) -> El {
    home_page_shell(narrow, |wide| content(s, p, wide, today, hour), p)
}

fn content(s: &State, p: Palette, wide: bool, today: NaiveDate, hour: u32) -> El {
    let owner = your_name(s);
    let summary = s.check.day_summaries.get(&today).or_else(|| {
        today
            .pred_opt()
            .and_then(|day| s.check.day_summaries.get(&day))
    });
    let hello = text(greeting(hour, owner)).key("home-greeting");
    let date = roles::SMALL
        .wrap(
            format!("{} · All teams", today.format("%A, %-d %B")),
            p.soft,
        )
        .key("home-date");
    // Task tiles and cards follow the Tasks feature switch, like the sidebar row.
    let on = s.config.features.tasks;
    let t = &s.tasks;
    let cards = if s.scan_errors.is_empty()
        && s.meetings.is_empty()
        && (!on || t.all.is_empty())
        && summary.is_none()
    {
        empty_state(
            "No meetings yet",
            "Summaries and follow-ups from your meetings will appear here.",
            None,
            p,
        )
    } else {
        let recent: Vec<_> = recent_meetings(&s.meetings, today).collect();
        let (decisions, questions) = recent_brief_rows(&recent);
        let mut seen = HashSet::new();
        let projects: Vec<_> = recent
            .iter()
            .filter_map(|meeting| s.nav.meeting_project.get(&meeting.id).map(String::as_str))
            .filter(|&name| seen.insert(name))
            .collect();
        let (needs, waiting) = task_sections(&t.all, owner, &t.teams, t.cutoff, today);
        let tiles = if wide {
            col().equal_columns(2 + usize::from(on))
        } else {
            col()
        };
        let tasks = on.then(|| {
            let (late, subline) = late_tasks(&needs, today);
            tile(
                "home-tasks-tile",
                needs.len(),
                ["task needs you", "tasks need you"],
                subline,
                if late == 0 { p.faint } else { p.warn },
                p,
            )
        });
        let decision_count = decisions.len();
        let question_count = questions.len();
        let decision_suffix = if decision_count == 1 { "" } else { "s" };
        let question_suffix = if question_count == 1 { "" } else { "s" };
        col()
            .gap(16.0)
            .child(
                tiles
                    .key("home-tiles")
                    .w_full()
                    .gap(16.0)
                    .children(tasks)
                    .child(tile(
                        "home-projects-tile",
                        projects.len(),
                        ["project moved", "projects moved"],
                        projects.join(", "),
                        p.faint,
                        p,
                    ))
                    .child(tile(
                        "home-meetings-tile",
                        recent.len(),
                        ["meeting since yesterday", "meetings since yesterday"],
                        format!(
                            "{decision_count} decision{decision_suffix} · {question_count} open question{question_suffix}"
                        ),
                        p.faint,
                        p,
                    )),
            )
            .child(daily_brief(
                recent.len(),
                summary.map(String::as_str),
                decisions,
                questions,
                p,
            ))
            .children(on.then(|| task_card("home-needs-you", "Needs you", &needs, today, p)))
            .children(
                on.then(|| task_card("home-waiting", "Waiting on others", &waiting, today, p)),
            )
    };
    col()
        .pt(24.0)
        .pb(ask::FADE_CLEAR)
        .child(home_screen_header(hello, date, p))
        .child(cards)
}

pub(super) fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let now = Local::now();
    let body = document(s, p, narrow, now.date_naive(), now.hour());
    col()
        .key("meeting-pane")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .children(s.notice.as_deref().map(|note| notice_bar(note, p)))
        .child(ask::page_scroll(s, body, "home-scroll"))
        .child(ask::overlay(s, k, p, "home-scroll", layer))
}

#[cfg(test)]
mod tests {
    use super::super::{isolated_process, nav::Page, theme};
    use super::*;

    fn in_parent(name: &str) -> bool {
        if isolated_process::run(
            "SIDENOTE_HOME_TEST",
            &format!("ui::home::tests::{name}"),
            |_| {},
        ) {
            return true;
        }
        crate::test_paths::isolate();
        false
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        rt.settle_all();
        rt.frame(0.0);
    }

    fn profile(name: &str) -> sidenote::core::notes::NotesSettings {
        sidenote::core::notes::NotesSettings {
            your_name: name.into(),
            ..Default::default()
        }
    }

    const TODAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();

    #[test]
    fn first_run_shows_one_empty_state() {
        if in_parent("first_run_shows_one_empty_state") {
            return;
        }
        let mut state = State::new();
        state.go_home();
        state.meetings.clear();
        state.tasks.all.clear();
        state.scan_errors = vec!["Synthetic catalog read error".into()];
        state.config.features.tasks = true;
        let mut rt = rune::Runtime::with_text(
            state,
            super::super::view,
            (1320.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
        );
        settle(&mut rt);
        let first_run_titles = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .filter(|el| el.text.as_deref() == Some("No meetings yet"))
                .count()
        };
        assert!(rt.find("refresh-notice").is_some());
        assert_eq!(first_run_titles(&rt), 0);
        rt.update(|s, _| s.scan_errors.clear());
        settle(&mut rt);
        assert!(rt.find("refresh-notice").is_none());
        assert_eq!(first_run_titles(&rt), 1);
        for key in [
            "home-tasks-tile",
            "home-meetings-tile",
            "home-daily-brief",
            "home-needs-you",
            "home-waiting",
        ] {
            assert!(rt.find(key).is_none(), "{key} shown on first run");
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn home_uses_the_page_shell() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("home_uses_the_page_shell") {
            return;
        }
        for (width, frame_width, column_width) in [(1500.0, 1000.0, 936.0), (360.0, 360.0, 328.0)] {
            let root = tempfile::tempdir().unwrap();
            let today = Local::now().date_naive();
            let mut state = State::new();
            state.config.features.people = true;
            state.open_people();
            state.ai_notes.settings = Some(profile("Casey Morgan"));
            let summary = r#"{"title":"Workshop","topics":[{"points":[
                {"type":"decided","text":"Ship the sample."}
            ]}],"to_settle":[{"question":"Which room hosts it?"}],"todo":[
                {"task":"Draft agenda","owner":"Casey Morgan"}
            ]}"#;
            state.meetings = [0, 1, 3]
                .map(|days| {
                    let summary = if days == 0 {
                        summary
                    } else {
                        r#"{"title":"Planning"}"#
                    };
                    meeting(root.path(), today - chrono::Days::new(days), summary)
                })
                .into();
            for (meeting, name) in
                state
                    .meetings
                    .iter()
                    .zip(["Vendor pilot", "Design", "Old project"])
            {
                state
                    .nav
                    .meeting_project
                    .insert(meeting.id.clone(), name.into());
            }
            let tasks = &mut state.tasks;
            tasks.all = sidenote::core::build_tasks(
                &state.meetings,
                &tasks.pipeline,
                &tasks.projects,
                &Default::default(),
                &Default::default(),
            );
            state.sidebar_open.set(true);
            state.config.features.tasks = true;
            let mut rt = Runtime::with_text(
                state,
                super::super::view,
                (width, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
            );
            settle(&mut rt);
            if width > 360.0 {
                assert_eq!(rt.presented("people-title").unwrap().0[2], 640.0);
                let (x, y) = rt.find("nav-home").unwrap();
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            } else {
                rt.update(|state, _| state.go_home());
            }
            settle(&mut rt);
            let rect = |key| rt.presented(key).unwrap().0;
            let shell = rect("page-shell");
            let header = rect("screen-header");
            let greeting = rect("home-greeting");
            let date = rect("home-date");
            let tile = rect("home-tasks-tile");
            let projects = rect("home-projects-tile");
            let meetings = rect("home-meetings-tile");
            assert_eq!(header[0], shell[0] + (shell[2] - column_width) / 2.0);
            assert_eq!((header[0], header[2]), (greeting[0], column_width));
            assert_eq!(greeting[2], column_width);
            assert_eq!(date[1] - (greeting[1] + greeting[3]), 2.0);
            assert_eq!(tile[1] - (date[1] + date[3]), 16.0);
            assert_eq!(rect("page-frame")[2], frame_width);
            assert_eq!(rect("home-tiles")[2], column_width);
            if width == 360.0 {
                assert_eq!(projects[1], tile[1] + tile[3] + 16.0);
                assert_eq!(meetings[1], projects[1] + projects[3] + 16.0);
            } else {
                assert_eq!([tile[1], projects[1], meetings[1]], [tile[1]; 3]);
            }
            let elements = rt.elements();
            let texts = |[left, top, width, height]: [f32; 4]| {
                elements
                    .iter()
                    .filter(|e| {
                        let [x, y, _, _] = e.rect;
                        x >= left && x < left + width && y >= top && y < top + height
                    })
                    .filter_map(|e| e.text.as_deref())
                    .collect::<Vec<_>>()
            };
            assert_eq!(texts(tile), ["1", "task needs you", "0 late"]);
            assert_eq!(
                texts(projects),
                ["2", "projects moved", "Vendor pilot, Design"]
            );
            assert_eq!(
                texts(meetings),
                [
                    "2",
                    "meetings since yesterday",
                    "1 decision · 1 open question"
                ]
            );
            assert_eq!(
                elements
                    .iter()
                    .filter_map(|e| e.key.as_deref())
                    .filter(|key| key.starts_with("home-") && key.ends_with("-tile"))
                    .count(),
                3
            );
            let date_text = format!("{} · All teams", today.format("%A, %-d %B"));
            assert_eq!(texts(date), [date_text]);
        }
        isolated_process::acknowledge_pass();
    }

    fn meeting(root: &std::path::Path, date: NaiveDate, summary: &str) -> Meeting {
        let dir = root.join(date.to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("english-summary.json"), summary).unwrap();
        let mut meeting = Meeting::load(&dir).unwrap();
        let noon = date.and_hms_opt(12, 0, 0).unwrap();
        meeting.started = noon.and_local_timezone(Local).single();
        assert!(meeting.started.is_some());
        meeting
    }

    #[test]
    fn tiles_count_recent_meetings_and_open_tasks_that_need_you() {
        if in_parent("tiles_count_recent_meetings_and_open_tasks_that_need_you") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let summary = r#"{"title":"Workshop","todo":[
            {"task":"Draft notes","due":"2026-11-24"},
            {"task":"Send agenda","owner":"CASEY MORGAN","due":"2026-11-25"},
            {"task":"File notes","owner":"Casey Morgan","due":"2026-11-24"},
            {"task":"Print agendas","owner":"Lee","due":"2026-11-24"},
            {"task":"Reserve room","owner":"Casey Morgan"}
        ]}"#;
        let meetings =
            [0, 1, 2].map(|days| meeting(root.path(), TODAY - chrono::Days::new(days), summary));
        assert_eq!(
            meetings_label(recent_meetings(&meetings, TODAY).count()),
            "2 meetings since yesterday"
        );
        let mut tasks = sidenote::core::build_tasks(
            &meetings[..1],
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        tasks[0].mine = Some(true);
        tasks[1].mine = Some(false);
        tasks[2].done = true;
        let mut s = State::new();
        s.ai_notes.settings = Some(profile("Casey Morgan"));
        s.tasks.all = tasks;
        assert!(s.tasks.items.is_empty());
        let counts = |s: &State| {
            let (needs, _) = task_sections(
                &s.tasks.all,
                your_name(s),
                &s.tasks.teams,
                s.tasks.cutoff,
                TODAY,
            );
            (needs.len(), late_tasks(&needs, TODAY).0)
        };
        assert_eq!(counts(&s), (3, 1));
        // Clearing tasks from before tomorrow on the Tasks page clears them here too.
        s.tasks.cutoff = TODAY.succ_opt();
        assert_eq!(counts(&s), (0, 0));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn helpers_opened_from_home_offer_summary_setup() {
        if in_parent("helpers_opened_from_home_offer_summary_setup") {
            return;
        }
        let mut s = State::new();
        s.ai_notes.scene = true;
        s.ai_notes.settings = Some(Default::default());
        s.open_ai_notes();
        assert!(super::super::ai_notes::setup_card(&s, theme::palette(false)).is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn brief_and_tasks_use_recent_meetings_and_order_work_that_needs_you() {
        use rune::{Env, Runtime, text::TextSystem};

        if in_parent("brief_and_tasks_use_recent_meetings_and_order_work_that_needs_you") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let today = TODAY;
        let mut state = State::new();
        state.ai_notes.settings = Some(profile("Casey Morgan"));
        state.meetings = vec![
            meeting(
                root.path(),
                today,
                r#"{"title":"Workshop","topics":[{"points":[
                {"type":"decided","text":"Ship the sample."},
                {"type":"open","text":"Who reviews the sample?"}
            ]}],"to_settle":[{"question":"Who reviews  the sample?"},{"question":"Which room hosts it?"}]}"#,
            ),
            meeting(
                root.path(),
                today - chrono::Days::new(1),
                r#"{"title":"Planning","topics":[{"points":[
                {"type":"decided","text":"Ship the sample."}
            ]}]}"#,
            ),
            meeting(
                root.path(),
                today - chrono::Days::new(2),
                r#"{"title":"Archive","topics":[{"points":[
                {"type":"decided","text":"Use the old sample."}
            ]}]}"#,
            ),
        ];
        state.meetings[0].summary.todo = serde_json::from_str(
            r#"[
            {"task":"Future sample task","owner":"Casey Morgan"},
            {"task":"External sample task","owner":"Lee"},
            {"task":"Today sample task","owner":"Casey Morgan"},
            {"task":"Late sample task","owner":"Casey Morgan"},
            {"task":"Waiting sample task","owner":"Casey Morgan","status":"waiting","waiting_on":{"text":"Sign-off"}},
            {"task":"Released sample task","owner":"Casey Morgan","waiting_on":{"text":"Done blocker"}}
        ]"#,
        )
        .unwrap();
        state.tasks.all = sidenote::core::build_tasks(
            &state.meetings,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        state.tasks.all[2].due_date = Some(today);
        state.tasks.all[3].due_date = today.pred_opt();

        let mut rt = Runtime::with_text(
            state,
            |s, _| document(s, theme::palette(false), false, TODAY, 9),
            (1200.0, 1200.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
        );
        settle(&mut rt);
        let elements = rt.elements();
        let text: Vec<_> = elements
            .iter()
            .filter_map(|el| el.text.as_deref())
            .collect();
        for row in [
            "4",
            "tasks need you",
            "1 is 1 day late",
            "Which room hosts it?",
            "Decided",
            "Ship the sample.",
            "Still open",
            "Who reviews the sample?",
            "What changed since yesterday",
            "From 2 meetings since yesterday",
        ] {
            assert_eq!(
                text.iter().filter(|&&value| value == row).count(),
                1,
                "{row}"
            );
        }
        for excluded in ["Changed", "Conflict", "Use the old sample."] {
            assert!(!text.contains(&excluded), "{excluded}");
        }
        let position = |value| text.iter().position(|&text| text == value).unwrap();
        let order = [
            "Needs you",
            "Late sample task",
            "Today sample task",
            "Future sample task",
            "Released sample task",
            "Waiting on others",
            "External sample task",
            "Waiting sample task",
        ];
        assert!(
            order
                .windows(2)
                .all(|pair| position(pair[0]) < position(pair[1]))
        );

        rt.update(|state, _| {
            state
                .check
                .day_summaries
                .insert(today.pred_opt().unwrap(), "Saved sample brief".into());
        });
        settle(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Saved sample brief"))
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn startup_home_and_meeting_breadcrumb_route() {
        use super::super::{nav::Filter, tasks::View, view};
        use rune::{Env, Runtime, text::TextSystem};
        if in_parent("startup_home_and_meeting_breadcrumb_route") {
            return;
        }
        let mut s = State::new();
        // Without Hex (as on Windows CI) startup opens Hex setup over the Home default.
        s.hex_open = false;
        assert!(s.page() == Page::Home);
        s.sidebar_open.set(true);
        let root = tempfile::tempdir().unwrap();
        let sample = meeting(root.path(), TODAY, r#"{"title":"Workshop"}"#);
        let id = sample.id.clone();
        s.meetings.push(sample);
        let mut rt = Runtime::with_text(
            s,
            view,
            (1200.0, 900.0),
            Env::new(false, 1.0),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
        );
        rt.update(|s, _| s.notice = Some("Recover synthetic settled changes".into()));
        rt.settle_all();
        rt.frame(0.0);
        let home = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("nav-home"))
            .unwrap();
        assert_eq!(
            home.fill,
            theme::sidebar_palette(false, theme::palette(false)).sel
        );
        assert!(rt.find("notice-dismiss").is_some());
        for key in ["home-greeting", "home-tasks-tile", "home-meetings-tile"] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        rt.update(|s, _| s.config.features.tasks = false);
        rt.settle_all();
        rt.frame(0.0);
        for key in ["home-tasks-tile", "home-needs-you", "home-waiting"] {
            assert!(rt.find(key).is_none(), "{key} shown with Tasks off");
        }
        assert!(rt.find("home-meetings-tile").is_some());
        rt.update(|s, _| s.config.features.tasks = true);

        rt.update(|s, tx| {
            s.go_meetings();
            assert!(s.page() == Page::Meetings);
            for origin in [View::Home, View::Meetings] {
                s.view = origin;
                s.open_citation(&id, "sample-answer".into(), tx);
                s.go_back(tx);
                assert_eq!(s.view, origin);
                assert_eq!(s.pending_thread.as_ref().unwrap().key, "sample-answer");
            }
            s.filter = Filter::Peers;
            s.select(&id, tx);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-breadcrumb-parent").is_none());
        rt.on_key = Some(crate::ui::on_key);
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.2);
        assert!(rt.state.filter == Filter::Peers);
        assert!(rt.state.page() == Page::Meetings);
        assert!(rt.state.selected.is_none());
        isolated_process::acknowledge_pass();
    }
}
