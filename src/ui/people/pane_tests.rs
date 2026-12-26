use super::super::fixture::{fixture, focused, tap};
use crate::ui::{self, State, isolated_process};
use rune::{ElementInfo, Key, Runtime, TextEdit};
use serde_json::json;
use sidenote::core::{self, companies::Companies};

fn date(day: i64) -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp_millis(1_795_953_600_000 - day * 86_400_000)
        .unwrap()
        .into()
}

fn seed(s: &mut State, name: &str, label: &str, titles: &[&str], email: &str) {
    let prototype = s.meetings[0].clone();
    s.meetings.clear();
    let tasks = json!([
        {"id":"draft","task":"Draft copy","owner":"P Nair","status":"review","due":"2026-12-01"},
        {"id":"invite","task":"Send agenda","owner":name,"status":"waiting"},
        {"id":"notes","task":"Share notes","owner":name},
        {"id":"closed","task":"Finish sketch","owner":name,"status":"done"},
        {"id":"other","task":"Confirm venue","owner":"Meetings-4"}
    ]);
    for day in [3, -1, 0, 4, 1, 2] {
        let summary = if day < 0 {
            json!({"title":"Unrelated","people":["Meetings-4"]})
        } else {
            let todo = if day == 0 { tasks.clone() } else { json!([]) };
            json!({"title":titles[day as usize],"people":[name,"P Nair"],"todo":todo})
        };
        let mut meeting = prototype.clone();
        meeting.id = format!("{}-1", date(day).timestamp_millis());
        meeting.started = Some(date(day));
        meeting.summary = serde_json::from_value(summary).unwrap();
        meeting.title = meeting.summary.title.clone();
        meeting.diary_title = meeting.title.clone();
        s.meetings.push(meeting);
    }
    s.people.prefs.people_existing_meetings = Some(Default::default());
    s.people.prefs.people_since_ms = Some(0);
    s.tasks.teams = serde_json::from_value(json!({"teams":[
        {"id":"design","name":label,"members":[name,"Meetings-4"],"aliases":{"P Nair":name}}
    ]}))
    .unwrap();
    let meetings = &s.meetings;
    let t = &mut s.tasks;
    t.all = core::build_tasks(meetings, &t.pipeline, &t.projects, &t.overrides, &t.checked);
    s.companies.data = Companies::link(
        &s.store.root,
        "P Nair",
        core::companies::LinkIntent::Keep,
        Some(email.into()),
    )
    .unwrap();
    s.go_home();
}

fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn pane(rt: &Runtime<State>) -> Vec<ElementInfo> {
    rt.elements()
        .into_iter()
        .filter(|el| el.path.contains("/person-card/"))
        .collect()
}

fn rows(pane: &[ElementInfo], section: &str) -> Vec<String> {
    let prefix = format!("people-pane-more-{section}-");
    pane.iter()
        .filter(|el| el.key.as_ref().is_some_and(|key| key.starts_with(&prefix)))
        .map(|row| {
            let prefix = format!("{}/", row.path);
            pane.iter()
                .filter(|el| el.path.starts_with(&prefix))
                .filter_map(|el| el.text.as_deref())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn person_pane_orders_open_tasks_before_meetings_and_hides_empty_sections() {
    let mut rt = fixture(1320.0, 820.0);
    let name = "Priya Nair";
    let titles = ["Kickoff", "Kickoff", "Review", "Kickoff", "Kickoff"];
    rt.update(|s, _| seed(s, name, "Design", &titles, "priya@brightside.example"));
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    if !rt.state.sidebar_is_open() {
        tap(&mut rt, "sidebar-toggle");
    }
    tap(&mut rt, "nav-people");
    tap(&mut rt, "person-open-priya nair");
    settle(&mut rt);
    let card = pane(&rt);
    let root = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("person-card"))
        .unwrap();
    for section in [
        "person-header",
        "person-properties",
        "person-history-tasks",
        "person-history-meetings",
    ] {
        assert!(
            card.iter()
                .any(|el| el.path == format!("{}/{section}", root.path)),
            "expected {section} directly on the person surface"
        );
    }
    let y = |text: &str| {
        card.iter()
            .find(|el| el.text.as_deref() == Some(text))
            .unwrap_or_else(|| panic!("missing {text}"))
            .rect[1]
    };
    assert!(y("OPEN TASKS") < y("RECENT MEETINGS"));
    assert!(!rows(&card, "tasks").is_empty());
    assert!(!rows(&card, "meetings").is_empty());
    assert!(rt.find("person-ask-priya nair").is_some());
    tap(&mut rt, "person-prompt-what am i waiting on from priya?");
    settle(&mut rt);
    assert_eq!(rt.state.question.text, "What am I waiting on from Priya?");
    assert!(rt.state.question.focused);
    rt.update(|s, _| s.question = TextEdit::new("my draft"));
    tap(&mut rt, "person-prompt-prep my next meeting with priya");
    assert_eq!(rt.state.question.text, "my draft");
    rt.update(|s, _| s.config.features.tasks = false);
    settle(&mut rt);
    assert!(rows(&pane(&rt), "tasks").is_empty());
    rt.update(|s, _| s.config.features.tasks = true);
    settle(&mut rt);
    assert!(!rows(&pane(&rt), "tasks").is_empty());
    rt.update(|s, _| s.tasks.all.clear());
    settle(&mut rt);
    let card = pane(&rt);
    assert!(
        !card
            .iter()
            .any(|el| el.text.as_deref() == Some("OPEN TASKS"))
    );
    assert!(
        card.iter()
            .any(|el| el.text.as_deref() == Some("RECENT MEETINGS"))
    );
    assert!(rows(&card, "tasks").is_empty());
}

#[test]
fn person_pane_knowledge_base_alias_lists_all_meetings_and_tasks() {
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| {
        let prototype = s.meetings[0].clone();
        s.meetings.clear();
        for (day, person, title, task) in [
            (0, "Avery Reed", "Canonical sync", "Canonical follow-up"),
            (1, "Avery R", "Alias sync", "Alias follow-up"),
        ] {
            let mut meeting = prototype.clone();
            meeting.id = format!("{}-1", date(day).timestamp_millis());
            meeting.started = Some(date(day));
            meeting.summary = serde_json::from_value(json!({
                "title":title,
                "people":[person],
                "todo":[{"id":format!("followup-{day}"),"task":task,"owner":person}]
            }))
            .unwrap();
            meeting.title = meeting.summary.title.clone();
            meeting.diary_title = meeting.title.clone();
            s.meetings.push(meeting);
        }
        s.people.prefs.people_existing_meetings = Some(Default::default());
        s.people.prefs.people_since_ms = Some(0);
        s.tasks.teams = core::Teams::default();
        s.people.affiliations = core::people::Affiliations::with_roster(
            &s.config,
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        let meetings = &s.meetings;
        let t = &mut s.tasks;
        t.all = core::build_tasks(meetings, &t.pipeline, &t.projects, &t.overrides, &t.checked);
        s.go_home();
    });
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    if !rt.state.sidebar_is_open() {
        tap(&mut rt, "sidebar-toggle");
    }
    tap(&mut rt, "nav-people");
    tap(&mut rt, "person-open-avery reed");
    settle(&mut rt);
    let state = &rt.state;
    let person = core::people::roster_with_domains(
        &state.meetings,
        &state.tasks.teams,
        &state.tasks.all,
        &state.people.prefs,
        &state.people.affiliations,
        &[],
        |_| Vec::new(),
    )
    .into_iter()
    .find(|person| person.name == "Avery Reed")
    .unwrap();
    assert_eq!((person.meetings, person.open), (2, 2));
    let card = pane(&rt);
    let task_rows = rows(&card, "tasks");
    assert_eq!(task_rows.len(), person.open);
    assert!(
        task_rows
            .iter()
            .any(|row| row.contains("Canonical follow-up"))
    );
    assert!(task_rows.iter().any(|row| row.contains("Alias follow-up")));
    let meeting_rows = rows(&card, "meetings");
    assert_eq!(meeting_rows.len(), person.meetings);
    assert!(
        meeting_rows
            .iter()
            .any(|row| row.contains("Canonical sync"))
    );
    assert!(meeting_rows.iter().any(|row| row.contains("Alias sync")));
}

#[test]
fn person_pane_alias_email_respects_canonical_clear_and_alias_conflicts() {
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| {
        let prototype = s.meetings[0].clone();
        s.meetings.clear();
        let mut meeting = prototype;
        meeting.id = format!("{}-1", date(0).timestamp_millis());
        meeting.started = Some(date(0));
        meeting.summary = serde_json::from_value(json!({
            "title":"Alias email sync",
            "people":["Avery Reed"],
            "todo":[]
        }))
        .unwrap();
        meeting.title = meeting.summary.title.clone();
        meeting.diary_title = meeting.title.clone();
        s.meetings.push(meeting);
        s.people.prefs.people_existing_meetings = Some(Default::default());
        s.people.prefs.people_since_ms = Some(0);
        s.tasks.teams = core::Teams::default();
        s.people.affiliations = core::people::Affiliations::with_roster(
            &s.config,
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
        );
        s.companies.data.catalog.people.insert(
            core::people::key("Avery R"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("  avery@north.example  ".into()),
            },
        );
        s.go_home();
    });
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    if !rt.state.sidebar_is_open() {
        tap(&mut rt, "sidebar-toggle");
    }
    tap(&mut rt, "nav-people");
    tap(&mut rt, "person-open-avery reed");
    settle(&mut rt);
    let shown = pane(&rt)
        .into_iter()
        .find(|el| el.key.as_deref() == Some("person-email-address"))
        .and_then(|el| el.text);
    assert_eq!(shown.as_deref(), Some("avery@north.example"));

    rt.update(|s, _| {
        s.companies.data.catalog.people.insert(
            core::people::key("A. Reed"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("other@north.example".into()),
            },
        );
    });
    settle(&mut rt);
    assert!(
        pane(&rt)
            .iter()
            .all(|el| el.key.as_deref() != Some("person-email-address"))
    );

    rt.update(|s, _| {
        s.companies.data.catalog.people.remove("a. reed");
        s.companies.data.catalog.people.insert(
            core::people::key("Avery Reed"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("   ".into()),
            },
        );
    });
    settle(&mut rt);
    assert!(
        pane(&rt)
            .iter()
            .all(|el| el.key.as_deref() != Some("person-email-address"))
    );
}

#[test]
fn person_history() {
    let name = "ui::people::pane::tests::person_history";
    if isolated_process::run("SIDENOTE_PEOPLE_HISTORY_TEST", name, |_| {}) {
        return;
    }
    let name = format!("Priya {}", "N".repeat(100));
    let team = "D".repeat(100);
    let review = "R".repeat(100);
    let email = format!("{}@brightside.example", "e".repeat(64));
    let r = review.as_str();
    let titles = [r, r, "Usability study", r, &"W".repeat(5000)];
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| seed(s, &name, &team, &titles, &email));
    rt.on_key = Some(ui::on_key);
    let today = chrono::Local::now().date_naive();
    let meetings: Vec<_> = titles
        .iter()
        .enumerate()
        .map(|(day, title)| {
            format!(
                "{} {title}",
                super::short_day(date(day as i64).date_naive(), today)
            )
        })
        .collect();
    let tasks = [
        format!("Draft copy In review · Due Tue 1 Dec · {review}"),
        format!("Send agenda Waiting on · {review}"),
        format!("Share notes To do · {review}"),
    ];
    for (width, height) in [(1320.0, 820.0), (390.0, 844.0)] {
        rt.set_viewport((width, height), 1.0);
        settle(&mut rt);
        if !rt.state.sidebar_is_open() {
            tap(&mut rt, "sidebar-toggle");
        }
        tap(&mut rt, "nav-people");
        if width == 390.0 {
            rt.set_full_keyboard_access(false);
            rt.set_tab_visits_controls(false);
            tap(&mut rt, "people-search");
            for key in [Key::Text("Priya".into()), Key::Tab, Key::Tab] {
                rt.key(key.into());
                settle(&mut rt);
            }
            assert!(focused(
                &rt,
                &format!("person-open-{}", name.to_lowercase())
            ));
            rt.key(Key::Enter.into());
            settle(&mut rt);
        } else {
            assert!(rt.find("person-more-meetings-4").is_some());
            tap(&mut rt, &format!("person-open-{}", name.to_lowercase()));
        }
        let [x, y, w, h] = rt.presented("people-panel").unwrap().0;
        let [ax, ay, aw, _] = rt.presented("ask-wrap").unwrap().0;
        assert_eq!(w, if width == 390.0 { width } else { 372.0 });
        let [left, _, list_width, _] = rt.presented("people-primary").unwrap().0;
        if width == 390.0 {
            assert_eq!((left, list_width), (x, w));
            assert!(rt.presented("people-panel-back").is_some());
        } else {
            assert_eq!(left + list_width, x);
            assert_eq!(list_width, width - left - 372.0);
            assert!(rt.presented("people-panel-back").is_none());
        }
        assert!(y + h <= ay + 0.5 || ax + aw <= x + 0.5);
        let initial = pane(&rt);
        let last = format!(
            "5, last seen {}",
            super::short_day(date(0).date_naive(), today)
        );
        let chip = format!("{review} +2");
        let texts: Vec<_> = initial.iter().filter_map(|el| el.text.as_deref()).collect();
        for text in [
            &name,
            &email,
            &team,
            "Our team",
            &chip,
            &last,
            "OPEN TASKS",
            "3",
            "RECENT MEETINGS",
            "5",
        ] {
            assert!(texts.contains(&text), "{text}");
        }
        for el in initial.iter().filter(|el| el.text.is_some()) {
            let [left, _, width, _] = el.rect;
            assert!(left >= x && left + width <= x + w + 0.5, "{:?}", el.text);
        }
        for (section, expected, batch) in [
            ("tasks", tasks.as_slice(), 2),
            ("meetings", meetings.as_slice(), 4),
        ] {
            assert_eq!(rows(&pane(&rt), section), expected[..batch]);
            let control = format!("people-pane-more-{section}");
            let more_label = match section {
                "tasks" => "Show 1 more task",
                "meetings" => "Show 1 more meeting",
                _ => unreachable!(),
            };
            assert_eq!(
                rt.elements()
                    .iter()
                    .find(|el| el.key.as_deref() == Some(control.as_str()))
                    .and_then(|el| el.label.as_deref()),
                Some(more_label)
            );
            rt.update(|_, tx| tx.scroll_into_view_in("people-detail-scroll", &control));
            settle(&mut rt);
            tap(&mut rt, &control);
            settle(&mut rt);
            let expanded = pane(&rt);
            assert_eq!(rows(&expanded, section), expected);
            let first_new = format!("{control}-{batch}");
            let focused = |el: &ElementInfo| el.focused && el.key.as_ref() == Some(&first_new);
            assert!(expanded.iter().any(focused));
        }
        let viewport = rt.presented("people-detail-scroll").unwrap().0;
        let is_row = |el: &ElementInfo| el.key.as_deref() == Some("people-pane-more-meetings-4");
        let row = pane(&rt).into_iter().find(is_row).unwrap().rect;
        assert!(
            (row[3] - 30.0).abs() <= 0.5,
            "meeting row height {}",
            row[3]
        );
        assert!(
            row[1] >= viewport[1] - 0.5 && row[1] + row[3] <= viewport[1] + viewport[3] + 0.5,
            "newly shown row is out of view: {row:?} in {viewport:?}"
        );
        let heading = pane(&rt)
            .into_iter()
            .find(|el| el.text.as_deref() == Some("RECENT MEETINGS"))
            .unwrap()
            .rect;
        assert_eq!(row[0], heading[0] - 10.0);
        assert!(
            row[0] + row[2] > x + w - 28.0,
            "row stops short of the pane edge: {row:?}"
        );
    }
    rt.update(|s, _| {
        s.companies.data = Companies::link(
            &s.store.root,
            &name,
            core::companies::LinkIntent::Keep,
            Some("".into()),
        )
        .unwrap();
        s.tasks.all.clear();
    });
    settle(&mut rt);
    let empty = pane(&rt);
    let extra = |el: &ElementInfo| {
        let text = el.text.as_deref().unwrap_or_default();
        el.key.as_deref() == Some("person-email-address") || text.starts_with("OPEN TASKS")
    };
    assert!(rows(&empty, "tasks").is_empty() && !empty.iter().any(extra));
    rt.update(|s, _| s.meetings.clear());
    settle(&mut rt);
    assert!(rt.presented("people-panel").is_none());
    isolated_process::acknowledge_pass();
}

/// Compares right edges, because the Edit button grows leftwards when it turns into Close.
#[test]
fn opening_and_closing_the_team_pane_moves_nothing_on_the_page() {
    for width in [1536.0, 1320.0] {
        let mut rt = fixture(width, 900.0);
        crate::ui::people::tap_menu_item(&mut rt, "people-teams");
        settle(&mut rt);
        let place = |rt: &Runtime<State>| {
            [
                "team-edit-0",
                "people-title",
                "people-meta",
                "settings-tabs",
                "people-search",
                "people-grouping",
            ]
            .map(|key| {
                let [x, y, w, _] = rt
                    .presented(key)
                    .unwrap_or_else(|| panic!("missing {key} at {width}"))
                    .0;
                [(x + w).round(), y.round()]
            })
        };
        let before = place(&rt);
        let press = |rt: &mut Runtime<State>, key: &str, step: &str| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for frame in 0..30 {
                rt.frame(if frame == 0 { 0.0 } else { 1.0 / 30.0 });
                assert_eq!(place(rt), before, "{step} frame {frame} at {width}");
            }
        };
        press(&mut rt, "team-edit-0", "opening");
        settle(&mut rt);
        assert_eq!(place(&rt), before, "open at {width}");
        let panel = rt.presented("people-panel").unwrap().0;
        for rect in before {
            assert!(rect[0] <= panel[0], "{rect:?} under {panel:?}");
        }
        press(&mut rt, "people-panel-close", "closing");
        settle(&mut rt);
        assert!(rt.presented("people-panel").is_none());
        assert_eq!(place(&rt), before, "closed at {width}");
    }
}

/// The pane opens beside the list from an 820 px window, and with the sidebar open from 780 px of
/// page. Below that it covers the list.
#[test]
fn the_people_header_keeps_its_place_at_medium_widths() {
    for (page_w, sidebar, beside) in [
        (819.0, false, false),
        (820.0, false, true),
        (1070.0, false, true),
        (779.0, true, false),
        (780.0, true, true),
        (900.0, true, true),
    ] {
        let mut rt = fixture(1320.0, 900.0);
        rt.state.sidebar_open.set(sidebar);
        let nav_w = ui::nav::width(&rt.state);
        rt.set_viewport((page_w + nav_w, 900.0), 1.0);
        settle(&mut rt);
        assert_eq!(rt.state.app_w.get() - ui::nav::width(&rt.state), page_w);
        crate::ui::people::tap_menu_item(&mut rt, "people-teams");
        settle(&mut rt);
        let place = |rt: &Runtime<State>| {
            [
                "people-title",
                "people-meta",
                ui::nav::TITLEBAR_NEW_MEETING,
                "settings-tab-0",
            ]
            .map(|key| {
                let [x, y, ..] = rt
                    .presented(key)
                    .unwrap_or_else(|| panic!("missing {key} at {page_w}"))
                    .0;
                [x.round(), y.round()]
            })
        };
        let before = place(&rt);
        tap(&mut rt, "team-edit-0");
        settle(&mut rt);
        let panel = rt.presented("people-panel").unwrap().0;
        assert_eq!(rt.state.people.covering.get(), !beside, "at {page_w}");
        if beside {
            assert_eq!(place(&rt), before, "open at {page_w}");
            let search = rt.presented("people-search").unwrap().0;
            assert!(
                search[0] + search[2] <= panel[0],
                "{search:?} under {panel:?}"
            );
        }
        tap(&mut rt, "people-panel-close");
        settle(&mut rt);
        assert!(rt.presented("people-panel").is_none());
        assert_eq!(place(&rt), before, "closed at {page_w}");
    }
}

#[test]
fn team_editor_advanced_toggle_keeps_name_focus_and_text() {
    let mut rt = fixture(1320.0, 900.0);
    crate::ui::people::tap_menu_item(&mut rt, "people-teams");
    tap(&mut rt, "team-edit-0");
    rt.update(|s, tx| {
        s.tasks.team_name = TextEdit::new("Draft team");
        tx.focus("team-name", true);
    });
    settle(&mut rt);
    assert!(focused(&rt, "team-name"));
    tap(&mut rt, "people-grouping");
    assert!(rt.find("people-teams").is_some());
    assert_eq!(rt.state.tasks.team_name.text, "Draft team");
    rt.key(Key::Escape.into());
    settle(&mut rt);
    assert!(rt.find("people-teams").is_none());
    assert_eq!(rt.state.tasks.team_name.text, "Draft team");
    tap(&mut rt, "team-name");
    assert!(focused(&rt, "team-name"));
    for advanced in [true, false] {
        rt.update(|s, _| {
            if let Some(editor) = &mut s.people.team_editor {
                editor.advanced = advanced;
            }
        });
        settle(&mut rt);
        assert_eq!(rt.state.tasks.team_name.text, "Draft team");
        assert!(focused(&rt, "team-name"), "advanced={advanced}");
    }
}

#[test]
fn team_editor_footer_buttons_are_natural_width_inside_panel() {
    let mut rt = fixture(1320.0, 900.0);
    crate::ui::people::tap_menu_item(&mut rt, "people-teams");
    tap(&mut rt, "team-edit-0");
    rt.update(|s, _| {
        if let Some(editor) = &mut s.people.team_editor {
            editor.advanced = true;
        }
    });
    let mut fills = Vec::new();
    for width in [1320.0, 360.0] {
        rt.set_viewport((width, 900.0), 1.0);
        settle(&mut rt);
        let panel = rt.presented("people-panel").unwrap().0;
        fills.push(
            rt.elements()
                .iter()
                .find(|el| el.key.as_deref() == Some("people-panel"))
                .unwrap()
                .fill,
        );
        for key in ["team-save", "team-cancel", "team-remove"] {
            let rect = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key} at {width}"))
                .0;
            assert!(
                rect[0] >= panel[0] + 14.0 - 0.5
                    && rect[0] + rect[2] <= panel[0] + panel[2] - 14.0 + 0.5,
                "{key} at {width}: {rect:?} panel {panel:?}"
            );
            assert!(
                rect[2] > 0.0 && rect[2] < (panel[2] - 28.0) / 2.0,
                "{key} at {width}: {rect:?} panel {panel:?}"
            );
        }
    }
    assert_eq!(fills[0], fills[1]);
}

#[test]
fn short_day_boundaries() {
    use chrono::NaiveDate;
    let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    let days_ago = |days: i64| today - chrono::Duration::days(days);
    assert_eq!(super::short_day(days_ago(0), today), "Today");
    assert_eq!(super::short_day(days_ago(1), today), "Yesterday");
    assert_eq!(super::short_day(days_ago(2), today), "Sun 13 Dec");
    assert_eq!(super::short_day(days_ago(7), today), "Tue 8 Dec");
    let feb = super::short_day(
        NaiveDate::from_ymd_opt(2027, 2, 1).unwrap(),
        NaiveDate::from_ymd_opt(2027, 2, 4).unwrap(),
    );
    let mar = super::short_day(
        NaiveDate::from_ymd_opt(2027, 3, 1).unwrap(),
        NaiveDate::from_ymd_opt(2027, 3, 4).unwrap(),
    );
    assert_eq!(feb, "Mon 1 Feb");
    assert_eq!(mar, "Mon 1 Mar");
    assert_ne!(feb, mar);
    assert_eq!(super::short_day(days_ago(8), today), "7 Dec");
    assert_eq!(
        super::short_day(NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(), today),
        "23 Nov"
    );
    assert_eq!(
        super::short_day(NaiveDate::from_ymd_opt(2025, 11, 23).unwrap(), today),
        "23 Nov 2025"
    );
}

fn open_priya_pane(rt: &mut Runtime<State>) {
    if !rt.state.sidebar_is_open() {
        tap(rt, "sidebar-toggle");
    }
    tap(rt, "nav-people");
    tap(rt, "person-open-priya nair");
    settle(rt);
}

fn priya_runtime() -> Runtime<State> {
    let titles = ["Kickoff", "Review", "Planning", "Kickoff", "Retro"];
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| {
        seed(
            s,
            "Priya Nair",
            "Design",
            &titles,
            "priya@brightside.example",
        )
    });
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    open_priya_pane(&mut rt);
    rt
}

fn meeting_id(day: i64) -> String {
    format!("{}-1", date(day).timestamp_millis())
}

#[test]
fn person_pane_meeting_row_opens_by_click() {
    let mut rt = priya_runtime();
    rt.update(|_, tx| {
        tx.scroll_into_view_in("people-detail-scroll", "people-pane-more-meetings-0")
    });
    settle(&mut rt);
    tap(&mut rt, "people-pane-more-meetings-0");
    settle(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some(meeting_id(0).as_str()));
}

#[test]
fn person_pane_meeting_row_opens_by_enter() {
    let mut rt = priya_runtime();
    rt.update(|_, tx| {
        tx.scroll_into_view_in("people-detail-scroll", "people-pane-more-meetings-1")
    });
    settle(&mut rt);
    rt.update(|_, tx| tx.focus("people-pane-more-meetings-1", true));
    settle(&mut rt);
    assert!(focused(&rt, "people-pane-more-meetings-1"));
    rt.key(Key::Enter.into());
    settle(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some(meeting_id(1).as_str()));
}

#[test]
fn person_pane_meeting_row_opens_by_space() {
    let mut rt = priya_runtime();
    rt.update(|_, tx| {
        tx.scroll_into_view_in("people-detail-scroll", "people-pane-more-meetings-2")
    });
    settle(&mut rt);
    rt.update(|_, tx| tx.focus("people-pane-more-meetings-2", true));
    settle(&mut rt);
    assert!(focused(&rt, "people-pane-more-meetings-2"));
    rt.key(Key::Text(" ".into()).into());
    settle(&mut rt);
    assert_eq!(rt.state.selected.as_deref(), Some(meeting_id(2).as_str()));
}

#[test]
fn person_pane_alias_row_present_and_absent() {
    let mut rt = priya_runtime();
    let card = pane(&rt);
    let texts: Vec<_> = card.iter().filter_map(|el| el.text.as_deref()).collect();
    assert!(texts.contains(&"Also known as"));
    assert!(texts.contains(&"P Nair"), "{texts:?}");
    rt.update(|s, _| {
        s.tasks.teams = serde_json::from_value(json!({"teams":[{
            "id":"design","name":"Design","members":["Priya Nair","Meetings-4"],"aliases":{}
        }]}))
        .unwrap();
    });
    settle(&mut rt);
    let card = pane(&rt);
    let texts: Vec<_> = card.iter().filter_map(|el| el.text.as_deref()).collect();
    assert!(!texts.contains(&"Also known as"), "{texts:?}");
}

#[test]
fn person_pane_stays_inside_panel_at_360_and_1320() {
    let name = format!("Priya {}", "N".repeat(100));
    let titles = [
        "Review",
        "Review",
        "Usability study",
        "Review",
        &"W".repeat(200),
    ];
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| seed(s, &name, "Design", &titles, "priya@brightside.example"));
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    if !rt.state.sidebar_is_open() {
        tap(&mut rt, "sidebar-toggle");
    }
    tap(&mut rt, "nav-people");
    tap(&mut rt, &format!("person-open-{}", name.to_lowercase()));
    settle(&mut rt);
    for width in [1320.0, 360.0] {
        rt.set_viewport((width, 820.0), 1.0);
        settle(&mut rt);
        let [x, _, w, _] = rt.presented("people-panel").unwrap().0;
        for el in pane(&rt).iter().filter(|el| el.text.is_some()) {
            let [left, _, width, _] = el.rect;
            assert!(
                left >= x && left + width <= x + w + 0.5,
                "{:?} at {width}",
                el.text
            );
        }
    }
}

#[test]
fn person_pane_opens_a_task_the_cutoff_cleared() {
    let mut rt = priya_runtime();
    rt.update(|s, _| {
        s.tasks.items.clear();
        s.tasks.show_cleared = false;
    });
    settle(&mut rt);
    tap(&mut rt, "people-pane-more-tasks-0");
    settle(&mut rt);
    let Some(ui::tasks::Panel::Task((id, index))) = rt.state.tasks.panel.clone() else {
        panic!("the task panel did not open");
    };
    assert!(rt.state.tasks.show_cleared);
    assert!(
        rt.state
            .tasks
            .items
            .iter()
            .any(|t| t.meeting_id == id && t.index == index)
    );
}

#[test]
fn person_pane_more_buttons_do_not_collide_with_roster_names() {
    let mut rt = priya_runtime();
    rt.update(|s, _| {
        let mut extra = s.meetings[0].clone();
        extra.id = format!("{}-extra", date(0).timestamp_millis());
        extra.started = Some(date(0));
        extra.summary = serde_json::from_value(json!({
            "title": "Roster collision check",
            "people": ["Tasks", "Meetings"]
        }))
        .unwrap();
        extra.title = extra.summary.title.clone();
        extra.diary_title = extra.title.clone();
        s.meetings.push(extra);
        s.tasks.teams.teams[0]
            .members
            .extend(["Tasks".to_string(), "Meetings".to_string()]);
    });
    settle(&mut rt);
    assert!(rt.find("person-more-tasks").is_some());
    assert!(rt.find("person-more-meetings").is_some());
    for (section, batch) in [("tasks", 2), ("meetings", 4)] {
        let control = format!("people-pane-more-{section}");
        let first_new = format!("{control}-{batch}");
        let roster_menu = format!("person-more-{section}");
        rt.update(|_, tx| tx.scroll_into_view_in("people-detail-scroll", &control));
        settle(&mut rt);
        tap(&mut rt, &control);
        settle(&mut rt);
        assert!(focused(&rt, &first_new), "{first_new} should receive focus");
        assert!(
            !focused(&rt, &roster_menu),
            "roster menu {roster_menu} must not steal focus from {first_new}"
        );
    }
}

#[test]
fn person_meetings_order_is_stable_across_input_orders() {
    let rt = priya_runtime();
    let base = rt.state.meetings[0].clone();
    let same_time = Some(date(0));
    let make = |id: &str, title: &str| {
        let mut m = base.clone();
        m.id = id.into();
        m.started = same_time;
        m.summary = serde_json::from_value(json!({
            "title": title,
            "people": ["Priya Nair"]
        }))
        .unwrap();
        m.title = title.into();
        m.diary_title = title.into();
        m
    };
    let a = make("2026-12-01-a", "Alpha");
    let b = make("2026-12-01-b", "Beta");
    let c = make("2026-12-01-c", "Alpha");
    let d = make("2026-12-01-d", "Beta");

    let initial = [a.clone(), b.clone(), c.clone(), d.clone()];
    let mut refreshed = [d, b, c, a];
    refreshed.sort_by(core::Meeting::cmp_newest_first);

    let affiliations = core::people::Affiliations::default();
    let teams = core::Teams::default();
    let h_initial = super::person_meetings(&initial, &affiliations, &teams, "priya nair");
    let h_refreshed = super::person_meetings(&refreshed, &affiliations, &teams, "priya nair");

    fn ids<'a>(items: &[&'a core::Meeting]) -> Vec<&'a str> {
        items.iter().map(|m| m.id.as_str()).collect()
    }
    assert_eq!(ids(&h_initial), ids(&h_refreshed));
    assert_eq!(
        ids(&h_initial),
        vec![
            "2026-12-01-d",
            "2026-12-01-c",
            "2026-12-01-b",
            "2026-12-01-a"
        ]
    );
    assert_eq!(
        super::recurring_meeting(&h_initial),
        super::recurring_meeting(&h_refreshed)
    );
    assert_eq!(
        super::recurring_meeting(&h_initial).as_deref(),
        Some("Beta +1")
    );
}

#[test]
fn person_pane_expand_history_keeps_focus_visible() {
    let titles = ["Kickoff", "Review", "Planning", "Sync", "Retro"];
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| {
        seed(
            s,
            "Priya Nair",
            "Design",
            &titles,
            "priya@brightside.example",
        );
        let tall_title = "Follow up on launch checklist ".repeat(80);
        let third = s
            .tasks
            .all
            .iter_mut()
            .find(|task| task.title == "Share notes")
            .expect("third open task");
        third.title = tall_title;
    });
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    open_priya_pane(&mut rt);

    for (section, first_new_index, via_key) in [("tasks", 2, false), ("meetings", 4, true)] {
        let control = format!("people-pane-more-{section}");
        let first_new = format!("{control}-{first_new_index}");
        rt.update(|_, tx| tx.scroll_into_view_in("people-detail-scroll", &control));
        settle(&mut rt);
        if via_key {
            rt.update(|_, tx| tx.focus(&control, true));
            settle(&mut rt);
            rt.key(Key::Enter.into());
        } else {
            tap(&mut rt, &control);
        }
        settle(&mut rt);

        let viewport = rt.presented("people-detail-scroll").unwrap().0;
        let focused_el = pane(&rt)
            .into_iter()
            .find(|el| el.focused)
            .expect("expanded history should keep an element focused");
        assert_eq!(
            focused_el.key.as_deref(),
            Some(first_new.as_str()),
            "{section} expansion should focus the first new row"
        );
        assert!(
            focused_el.rect[1] >= viewport[1] - 0.5
                && focused_el.rect[1] < viewport[1] + viewport[3] - 0.5,
            "focused {section} element {:?} is outside viewport {viewport:?}",
            focused_el.rect
        );
        if via_key {
            assert!(
                focused_el.focus_visible,
                "keyboard expansion should keep focus visible"
            );
        }

        rt.update(|_, tx| tx.scroll_into_view_in("people-detail-scroll", &control));
        settle(&mut rt);
        tap(&mut rt, &control);
        settle(&mut rt);
        let collapsed = pane(&rt);
        let collapse_focus = collapsed
            .iter()
            .find(|el| el.focused)
            .expect("collapsing history should keep toggle focused");
        assert_eq!(collapse_focus.key.as_deref(), Some(control.as_str()));
    }
}

/// Tall enough to show every row, so a tap by position reaches any person.
const WHOLE_LIST_HEIGHT: f32 = 3200.0;

fn open_person(rt: &mut Runtime<State>, id: &str) {
    tap(rt, &format!("person-open-{id}"));
    settle(rt);
    assert_eq!(rt.state.people.detail.as_deref(), Some(id));
}

fn unsure_fixture(width: f32, height: f32) -> (tempfile::TempDir, Runtime<State>) {
    let root = tempfile::tempdir().unwrap();
    let mut rt = fixture(width, height);
    rt.update(|s, _| {
        s.store.root = root.path().into();
        let store_root = s.store.root.clone();
        s.people.prefs.save(&store_root).unwrap();
        s.people.affiliations = core::people::Affiliations::with_roster(
            &s.config,
            "| Person | Role |\n|---|---|\n| Jamie | Designer |",
        );
        for meeting in &mut s.meetings {
            meeting.summary.people.push("Jamie".into());
        }
        s.open_people_tab(3);
    });
    rt.on_key = Some(ui::on_key);
    settle(&mut rt);
    (root, rt)
}

#[test]
fn chooser_names_the_person_and_full_current_company_at_both_widths() {
    let (root, mut rt) = unsure_fixture(1320.0, WHOLE_LIST_HEIGHT);
    open_person(&mut rt, "jamie");
    let long = "Cedar".repeat(32);
    for company in [None, Some("Cedar"), Some(long.as_str())] {
        if let Some(name) = company {
            let store = core::TaskStore::new(root.path().to_path_buf());
            store.update_org("cedar", |o| o.name = name.into()).unwrap();
            rt.update(|s, _| {
                s.orgs = store.orgs_snapshot().unwrap();
                s.companies.data = Companies::link(
                    root.path(),
                    "Jamie",
                    core::companies::LinkIntent::Assign("cedar".into()),
                    None,
                )
                .unwrap();
            });
        }
        let expected = format!(
            "Choose company for Jamie. Current company: {}",
            company.unwrap_or("No company")
        );
        for width in [1320.0, 360.0] {
            rt.set_viewport((width, 820.0), 1.0);
            settle(&mut rt);
            assert_eq!(
                rt.elements()
                    .iter()
                    .find(|el| el.key.as_deref() == Some("person-card-company"))
                    .and_then(|el| el.label.as_deref()),
                Some(expected.as_str()),
                "width {width}"
            );
        }
    }
}

#[test]
fn person_pane_confirm_box_shows_reason_and_is_absent_for_certain_people() {
    let (_root, mut rt) = unsure_fixture(1280.0, WHOLE_LIST_HEIGHT);
    open_person(&mut rt, "jamie");
    let card = pane(&rt);
    assert!(rt.find("people-pane-confirm-box").is_some());
    assert!(rt.find("pane-confirm-our-jamie").is_some());
    assert!(rt.find("pane-confirm-external-jamie").is_some());
    assert!(rt.find("person-side-jamie").is_some());
    for text in ["Our team?", "Team roster lists Jamie by first name only"] {
        assert!(
            card.iter().any(|el| el.text.as_deref() == Some(text)),
            "missing {text}"
        );
    }

    rt.update(|s, _| s.config.ask_when_unsure = false);
    settle(&mut rt);
    assert!(rt.find("people-pane-confirm-box").is_none());
    assert!(rt.find("person-side-jamie").is_some());
    assert!(rt.state.people.prefs.people_sides.is_empty());

    rt.update(|s, _| s.config.ask_when_unsure = true);
    settle(&mut rt);
    open_person(&mut rt, "tamsin vale");
    assert!(rt.find("people-pane-confirm-box").is_none());
    assert!(rt.find("person-side-tamsin vale").is_some());
}

#[test]
fn person_pane_confirm_answers_by_mouse_enter_o_and_x_save_once() {
    use core::people::Side;

    enum Trigger {
        Mouse(&'static str),
        Enter(&'static str),
        Shortcut(&'static str),
    }

    let cases = [
        (Trigger::Mouse("pane-confirm-our-jamie"), Side::OurTeam, "x"),
        (
            Trigger::Mouse("pane-confirm-external-jamie"),
            Side::External,
            "o",
        ),
        (Trigger::Enter("pane-confirm-our-jamie"), Side::OurTeam, "x"),
        (
            Trigger::Enter("pane-confirm-external-jamie"),
            Side::External,
            "o",
        ),
        (Trigger::Shortcut("o"), Side::OurTeam, "x"),
        (Trigger::Shortcut("x"), Side::External, "o"),
    ];

    for (trigger, expected, opposite_key) in cases {
        let (_root, mut rt) = unsure_fixture(1280.0, WHOLE_LIST_HEIGHT);
        open_person(&mut rt, "jamie");
        match trigger {
            Trigger::Mouse(key) => tap(&mut rt, key),
            Trigger::Enter(key) => {
                rt.update(|_, tx| tx.focus(key, true));
                settle(&mut rt);
                rt.key(Key::Enter.into());
                settle(&mut rt);
            }
            Trigger::Shortcut(key) => {
                rt.update(|_, tx| tx.focus("people-pane-confirm-box", true));
                settle(&mut rt);
                rt.key(rune::KeyEvent {
                    key: Key::Text(key.into()),
                    mods: rune::Mods::default(),
                });
                settle(&mut rt);
            }
        }
        assert_eq!(
            rt.state.people.prefs.people_sides.get("jamie"),
            Some(&expected)
        );
        let saved = core::UiPrefs::load(&rt.state.store.root);
        assert_eq!(saved.people_sides.get("jamie"), Some(&expected));
        assert!(rt.find("people-pane-confirm-box").is_none());
        assert!(focused(&rt, "people-panel-close"));
        assert!(rt.find("person-side-jamie").is_some());

        rt.key(rune::KeyEvent {
            key: Key::Text(opposite_key.into()),
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(
            rt.state.people.prefs.people_sides.get("jamie"),
            Some(&expected)
        );
    }
}

#[test]
fn person_pane_confirm_shortcuts_ignore_pane_text_field() {
    let (_root, mut rt) = unsure_fixture(1280.0, WHOLE_LIST_HEIGHT);
    open_person(&mut rt, "jamie");
    tap(&mut rt, "person-card-company");
    settle(&mut rt);
    rt.update(|_, tx| tx.focus("person-email", true));
    settle(&mut rt);
    for key in ["o", "x"] {
        rt.key(rune::KeyEvent {
            key: Key::Text(key.into()),
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
    }
    assert!(rt.state.people.prefs.people_sides.is_empty());
    assert!(rt.find("people-pane-confirm-box").is_some());
}

#[test]
fn person_pane_confirm_failed_save_keeps_box_and_shows_message() {
    const MESSAGE: &str = "Could not save this person's side. Your previous choice is kept.";
    fn shown(elements: &[ElementInfo]) -> usize {
        elements
            .iter()
            .filter(|e| e.text.as_deref() == Some(MESSAGE))
            .count()
    }

    for width in [390.0, 1280.0] {
        let (root, mut rt) = unsure_fixture(width, WHOLE_LIST_HEIGHT);
        open_person(&mut rt, "jamie");
        let blocked = root.path().join("blocked-store");
        std::fs::write(&blocked, "not a directory").unwrap();
        rt.update(|s, _| s.store.root = blocked);
        settle(&mut rt);
        tap(&mut rt, "pane-confirm-external-jamie");
        settle(&mut rt);
        assert!(!rt.state.people.prefs.people_sides.contains_key("jamie"));
        assert!(rt.find("people-pane-confirm-box").is_some());
        assert_eq!(shown(&pane(&rt)), 1, "in the card at {width}");
        assert_eq!(shown(&rt.elements()), 1, "on the page at {width}");

        rt.update(|s, _| s.people.detail = Some("tamsin vale".into()));
        settle(&mut rt);
        assert!(rt.find("person-side-tamsin vale").is_some());
        assert_eq!(shown(&pane(&rt)), 0, "another person's card at {width}");

        rt.update(|s, _| s.people.detail = None);
        settle(&mut rt);
        assert_eq!(shown(&rt.elements()), 1, "in the list at {width}");
    }
}

#[test]
fn person_pane_confirm_box_fits_at_390_and_1280_in_light_and_dark() {
    let (_root, mut rt) = unsure_fixture(1280.0, WHOLE_LIST_HEIGHT);
    open_person(&mut rt, "jamie");
    for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
        for width in [390.0_f32, 1280.0_f32] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.update(|s, _| {
                s.theme_mode = mode;
                s.narrow.set(width < 600.0);
                s.app_w.set(width);
            });
            settle(&mut rt);
            let warnings = rt.overflow_warnings();
            assert!(warnings.is_empty(), "{mode:?} {width}: {warnings:?}");
            let panel = rt.presented("people-panel").unwrap().0;
            let expected_w = if width == 390.0 { width } else { 372.0 };
            assert_eq!(panel[2], expected_w, "{mode:?} {width}");
            for key in [
                "people-pane-confirm-box",
                "pane-confirm-our-jamie",
                "pane-confirm-external-jamie",
            ] {
                let rect = rt.presented(key).unwrap().0;
                assert!(
                    rect[0] >= panel[0] - 0.5 && rect[0] + rect[2] <= panel[0] + panel[2] + 0.5,
                    "{key} overflows panel at {mode:?} {width}: {rect:?} vs {panel:?}"
                );
            }
        }
    }
}

fn person_proposal(
    id: &str,
    text: &str,
    people: Vec<&str>,
    op: core::memory::ProposalOp,
) -> core::memory::PendingProposal {
    core::memory::PendingProposal {
        proposal: core::memory::MemoryProposal {
            id: id.into(),
            op,
            target_id: None,
            text: text.into(),
            record_type: core::memory::RecordType::Decision,
            project: None,
            people: people.into_iter().map(str::to_owned).collect(),
            sources: vec![core::memory::MemorySource::Meeting {
                reference: "[[1760000000000-1@00:01]]".into(),
            }],
            rationale: "Discussed with this person.".into(),
            target_updated_at: None,
        },
        status: core::memory::ProposalStatus::Pending,
        created_at: "2026-12-01T10:00:00Z".into(),
        decided_at: None,
        comment: None,
        revision: None,
    }
}

fn saved_memory_record(id: &str, text: &str) -> core::memory::MemoryRecord {
    serde_json::from_value(json!({
        "id": id,
        "type": "decision",
        "text": text,
        "project": null,
        "sources": [],
        "first_seen": null,
        "last_confirmed": null,
        "status": "active",
        "basis": "owner_confirmed",
        "supersedes": null,
        "updated_at": "2026-12-01T00:00:00Z",
        "source_fingerprint": "test"
    }))
    .unwrap()
}

fn write_person_memory(
    root: &std::path::Path,
    proposals: Vec<core::memory::PendingProposal>,
    records: Vec<core::memory::MemoryRecord>,
) -> core::memory::MemoryStore {
    let file = core::memory::MemoryFile {
        records,
        proposals,
        events: Vec::new(),
        migration: Some(core::memory::MigrationInfo {
            version: 1,
            source_path: "local/memory/company.legacy.md".into(),
            fingerprint: "test".into(),
            accepted_at: "2026-12-01T00:00:00Z".into(),
        }),
        ..core::memory::MemoryFile::default()
    };
    let path = root.join("memory/records.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
    core::memory::MemoryStore::new(root.to_owned())
}

fn person_to_close_rt(
    root: &std::path::Path,
    proposals: Vec<core::memory::PendingProposal>,
    records: Vec<core::memory::MemoryRecord>,
    size: (f32, f32),
) -> Runtime<State> {
    write_person_memory(root, proposals.clone(), records.clone());
    let seed_meeting = root.join("meetings/1800000000000-1");
    std::fs::create_dir_all(&seed_meeting).unwrap();
    std::fs::write(
        seed_meeting.join("english-summary.json"),
        json!({"title":"Practice meeting", "people":["Priya Nair"]}).to_string(),
    )
    .unwrap();
    std::fs::write(
        seed_meeting.join("manifest.json"),
        json!({"created_at_ms":1_800_000_000_000_i64}).to_string(),
    )
    .unwrap();
    let mut state = State::new_in(Some(core::StateStore::new(root.to_owned())), false);
    ui::area_scene::wait(&mut state);
    state.meetings = core::scan_in(&root.join("meetings")).0;
    state.config.features.people = true;
    state.config.features.memory = true;
    state.sidebar_open.set(false);
    state.memory.migrated = true;
    state.memory.proposals = proposals;
    state.memory.records = records;
    let name = "Priya Nair";
    let titles = ["Kickoff", "Kickoff", "Review", "Kickoff", "Kickoff"];
    seed(
        &mut state,
        name,
        "Design",
        &titles,
        "priya@brightside.example",
    );
    state.open_people_tab(3);
    state.people.detail = Some(core::people::key(name));
    let mut rt = Runtime::with_text(
        state,
        ui::view,
        size,
        rune::Env::default(),
        rune::text::TextSystem::new(ui::theme::fonts(), (ui::theme::SANS, "Inter Variable")),
    );
    rt.on_key = Some(ui::on_key);
    rt.frame(0.0);
    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    rt
}

fn count_visible(rt: &Runtime<State>, key: &str) -> usize {
    rt.elements()
        .into_iter()
        .filter(|el| !el.exiting && el.key.as_deref() == Some(key))
        .count()
}

#[test]
fn person_pane_to_close_filters_by_person_and_alias_and_memory_flag() {
    let root = tempfile::tempdir().unwrap();
    let mut accepted = person_proposal(
        "accepted",
        "Already saved",
        vec!["Priya Nair"],
        core::memory::ProposalOp::Add,
    );
    accepted.status = core::memory::ProposalStatus::Accepted;
    let proposals = vec![
        person_proposal(
            "exact",
            "Confirm launch date",
            vec!["Priya Nair"],
            core::memory::ProposalOp::Add,
        ),
        person_proposal(
            "alias",
            "Share vendor list",
            vec!["P Nair"],
            core::memory::ProposalOp::Add,
        ),
        person_proposal(
            "other",
            "Unrelated person item",
            vec!["Other Person"],
            core::memory::ProposalOp::Add,
        ),
        accepted,
    ];
    let mut rt = person_to_close_rt(root.path(), proposals, Vec::new(), (1280.0, 820.0));
    assert_eq!(count_visible(&rt, "person-to-close"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-exact"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-alias"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-other"), 0);
    assert_eq!(count_visible(&rt, "person-to-close-row-accepted"), 0);

    rt.update(|s, _| s.config.features.memory = false);
    settle(&mut rt);
    assert_eq!(count_visible(&rt, "person-to-close"), 0);
}

#[test]
fn person_pane_to_close_caps_at_three_and_more_filters_memory_and_clears_others() {
    let root = tempfile::tempdir().unwrap();
    let proposals = vec![
        person_proposal(
            "p1",
            "First item",
            vec!["Priya Nair"],
            core::memory::ProposalOp::Add,
        ),
        person_proposal(
            "p2",
            "Second item",
            vec!["Priya Nair"],
            core::memory::ProposalOp::Add,
        ),
        person_proposal(
            "p3",
            "Third item",
            vec!["P Nair"],
            core::memory::ProposalOp::Add,
        ),
        person_proposal(
            "p4",
            "Fourth item",
            vec!["Priya Nair"],
            core::memory::ProposalOp::Add,
        ),
    ];
    let mut rt = person_to_close_rt(root.path(), proposals, Vec::new(), (1280.0, 820.0));
    assert_eq!(count_visible(&rt, "person-to-close-row-p1"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-p3"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-p4"), 0);
    assert_eq!(count_visible(&rt, "person-to-close-more"), 1);

    rt.update(|s, _| {
        s.memory.project = Some("Leftover Project".into());
        s.memory.meeting = Some("1760000000000-9".into());
        s.memory.kind = Some(core::memory::RecordType::Decision);
        s.memory.search = TextEdit::new("stale");
    });
    tap(&mut rt, "person-to-close-more");
    assert!(rt.state.on_memory());
    assert_eq!(rt.state.memory.tab, ui::memory::Tab::Review);
    assert_eq!(rt.state.memory.person.as_deref(), Some("Priya Nair"));
    assert!(rt.state.memory.project.is_none());
    assert!(rt.state.memory.meeting.is_none());
    assert!(rt.state.memory.kind.is_none());
    assert!(rt.state.memory.search.text.is_empty());
}

#[test]
fn person_pane_to_close_accept_dismiss_and_focus() {
    let root = tempfile::tempdir().unwrap();
    let p1 = person_proposal(
        "p1",
        "Lock Q1 scope",
        vec!["Priya Nair"],
        core::memory::ProposalOp::Add,
    );
    let p2 = person_proposal(
        "p2",
        "Drop beta flag",
        vec!["P Nair"],
        core::memory::ProposalOp::Add,
    );
    let store = core::memory::MemoryStore::new(root.path().to_owned());

    let mut rt = person_to_close_rt(root.path(), vec![p1, p2], Vec::new(), (1280.0, 820.0));
    tap(&mut rt, "person-to-close-accept-p1");
    assert!(rt.state.memory.errors.is_empty());
    assert!(focused(&rt, "person-to-close-accept-p2"));
    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    assert_eq!(rt.state.memory.last_decision.len(), 1);
    let after_accept = store.load().unwrap();
    assert!(after_accept.records.iter().any(|r| {
        r.status == core::memory::RecordStatus::Active && r.text.as_deref() == Some("Lock Q1 scope")
    }));
    assert_eq!(count_visible(&rt, "person-to-close-row-p1"), 0);

    rt.update(|s, _| s.memory_undo_last());
    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    assert_eq!(count_visible(&rt, "person-to-close-row-p1"), 1);
    assert_eq!(
        store
            .load()
            .unwrap()
            .proposals
            .iter()
            .find(|p| p.proposal.id == "p1")
            .map(|p| p.status),
        Some(core::memory::ProposalStatus::Pending)
    );

    tap(&mut rt, "person-to-close-dismiss-p2");
    assert!(focused(&rt, "person-to-close-dismiss-p1"));
    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    let after_dismiss = store.load().unwrap();
    assert_eq!(
        after_dismiss
            .proposals
            .iter()
            .find(|p| p.proposal.id == "p2")
            .map(|p| p.status),
        Some(core::memory::ProposalStatus::Rejected)
    );
    tap(&mut rt, "person-to-close-dismiss-p1");
    assert!(focused(&rt, "people-panel-close"));
    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    assert_eq!(count_visible(&rt, "person-to-close"), 0);
}

#[test]
fn person_pane_to_close_failed_save_keeps_row_and_shows_error() {
    let root = tempfile::tempdir().unwrap();
    let mut stale = person_proposal(
        "s1",
        "Confirm deleted fact",
        vec!["Priya Nair"],
        core::memory::ProposalOp::Confirm,
    );
    stale.proposal.target_id = Some("missing-record".into());

    let mut rt = person_to_close_rt(root.path(), vec![stale], Vec::new(), (1280.0, 820.0));
    rt.update(|s, _| {
        s.memory.records = vec![saved_memory_record(
            "missing-record",
            "Confirm deleted fact",
        )];
    });
    tap(&mut rt, "person-to-close-accept-s1");
    assert!(rt.state.memory.errors.contains_key("s1"));
    assert_eq!(count_visible(&rt, "person-to-close-row-s1"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-error-s1"), 1);
}

#[test]
fn person_pane_to_close_unseen_wording_opens_memory_without_writing() {
    let root = tempfile::tempdir().unwrap();
    let mut other = person_proposal(
        "other",
        "Pilot ends in April",
        vec!["Priya Nair"],
        core::memory::ProposalOp::Confirm,
    );
    other.proposal.target_id = Some("saved-record".into());
    let record = saved_memory_record("saved-record", "Pilot ends in March");
    let store = core::memory::MemoryStore::new(root.path().to_owned());

    let mut rt = person_to_close_rt(root.path(), vec![other], vec![record], (1280.0, 820.0));
    tap(&mut rt, "person-to-close-accept-other");
    assert!(rt.state.on_memory());
    assert_eq!(rt.state.memory.cursor.as_deref(), Some("other"));
    ui::memory::wait_for_workers(&mut rt);
    assert_eq!(
        store.load().unwrap().proposals[0].status,
        core::memory::ProposalStatus::Pending
    );
}

#[test]
fn person_pane_shows_failed_memory_export_until_one_works() {
    let root = tempfile::tempdir().unwrap();
    let p1 = person_proposal(
        "p1",
        "Pilot starts in May",
        vec!["Priya Nair"],
        core::memory::ProposalOp::Add,
    );
    let p2 = person_proposal(
        "p2",
        "Vendor demo is on Friday",
        vec!["Priya Nair"],
        core::memory::ProposalOp::Add,
    );
    let store = core::memory::MemoryStore::new(root.path().to_owned());
    let mut rt = person_to_close_rt(root.path(), vec![p1, p2], Vec::new(), (1280.0, 820.0));
    let export = root.path().join("local/memory/company.md");
    let _ = std::fs::remove_file(&export);
    std::fs::create_dir_all(&export).unwrap();
    tap(&mut rt, "person-to-close-accept-p1");
    assert!(
        rt.state
            .notice
            .as_deref()
            .is_some_and(|note| note.contains("export failed")),
        "{:?}",
        rt.state.notice
    );
    assert_eq!(count_visible(&rt, "person-to-close-notice"), 1);

    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    assert_eq!(
        store.load().unwrap().proposals[0].status,
        core::memory::ProposalStatus::Accepted
    );
    rt.update(|s, _| {
        s.memory.notice = None;
        s.memory.comment_for = Some("another-suggestion".into());
    });
    std::fs::remove_dir(&export).unwrap();
    tap(&mut rt, "person-to-close-accept-p2");
    assert!(export.is_file());
    assert_eq!(rt.state.notice, None);
    assert_eq!(rt.state.memory.notice, None);
    assert_eq!(count_visible(&rt, "person-to-close-notice"), 0);

    ui::memory::wait_for_workers(&mut rt);
    settle(&mut rt);
    assert_eq!(
        store.load().unwrap().proposals[1].status,
        core::memory::ProposalStatus::Accepted
    );
}

#[test]
fn person_pane_to_close_sits_after_confirm_box_and_before_properties() {
    let (_root, mut rt) = unsure_fixture(1280.0, WHOLE_LIST_HEIGHT);
    let proposal = person_proposal(
        "p1",
        "Check team side",
        vec!["Jamie"],
        core::memory::ProposalOp::Add,
    );
    rt.update(|s, _| {
        s.config.features.memory = true;
        s.memory.migrated = true;
        s.memory.proposals.push(proposal);
    });
    settle(&mut rt);
    open_person(&mut rt, "jamie");
    let confirm = rt.presented("people-pane-confirm-box").unwrap().0;
    let to_close = rt.presented("person-to-close").unwrap().0;
    let props = rt.presented("person-properties").unwrap().0;
    assert!(
        confirm[1] < to_close[1],
        "confirm={confirm:?} to_close={to_close:?}"
    );
    assert!(
        to_close[1] < props[1],
        "to_close={to_close:?} props={props:?}"
    );
}

#[test]
fn person_pane_to_close_fits_at_390_and_1280_in_light_and_dark() {
    let root = tempfile::tempdir().unwrap();
    let long = "Confirm the extended pilot schedule, courier pickup window, and revised pricing sheet before Friday noon";
    let proposal = person_proposal(
        "l1",
        long,
        vec!["Priya Nair"],
        core::memory::ProposalOp::Add,
    );
    let mut rt = person_to_close_rt(root.path(), vec![proposal], Vec::new(), (1280.0, 900.0));
    for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
        for width in [390.0_f32, 1280.0_f32] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.update(|s, _| {
                s.theme_mode = mode;
                s.narrow.set(width < 600.0);
                s.app_w.set(width);
            });
            settle(&mut rt);
            let warnings = rt.overflow_warnings();
            assert!(warnings.is_empty(), "{mode:?} {width}: {warnings:?}");
            let panel = rt.presented("people-panel").unwrap().0;
            let row_rect = rt.presented("person-to-close-row-l1").unwrap().0;
            assert!(
                row_rect[0] >= panel[0] - 0.5
                    && row_rect[0] + row_rect[2] <= panel[0] + panel[2] + 0.5,
                "row overflows panel at {mode:?} {width}: {row_rect:?} vs {panel:?}"
            );
        }
    }
}

#[test]
fn person_pane_to_close_follows_knowledge_base_aliases_but_not_shared_ones() {
    let root = tempfile::tempdir().unwrap();
    let proposals = ["p1", "p2", "p3", "p4"]
        .map(|id| {
            person_proposal(
                id,
                "Share vendor list",
                vec!["Avery R"],
                core::memory::ProposalOp::Add,
            )
        })
        .to_vec();
    let mut rt = person_to_close_rt(root.path(), proposals, Vec::new(), (1280.0, 820.0));
    let set_roster = |s: &mut State, roster: &str| {
        let affiliations = core::people::Affiliations::with_roster(&s.config, roster);
        s.memory.set_affiliations(affiliations.clone());
        s.people.affiliations = affiliations;
    };
    let unique = "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n| Avery Roe | Designer | A. Roe |";
    let shared = "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n| Avery Roe | Designer | Avery R |";
    rt.update(|s, _| {
        let people = &mut s.meetings[0].summary.people;
        people.extend(["Avery Reed".to_owned(), "Avery Roe".to_owned()]);
        set_roster(s, unique);
        s.people.detail = Some("avery reed".into());
    });
    settle(&mut rt);
    assert_eq!(count_visible(&rt, "person-card"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-p1"), 1);
    assert_eq!(count_visible(&rt, "person-to-close-row-p4"), 0);

    rt.update(|s, _| set_roster(s, shared));
    for id in ["avery reed", "avery roe"] {
        rt.update(|s, _| s.people.detail = Some(id.into()));
        settle(&mut rt);
        assert_eq!(count_visible(&rt, "person-card"), 1, "{id}");
        assert_eq!(count_visible(&rt, "person-to-close"), 0, "{id}");
    }

    rt.update(|s, _| {
        set_roster(s, unique);
        s.people.detail = Some("avery reed".into());
    });
    settle(&mut rt);
    tap(&mut rt, "person-to-close-more");
    assert!(rt.state.on_memory());
    assert_eq!(rt.state.memory.person.as_deref(), Some("Avery Reed"));
    assert!(rt.state.memory.person_matches(&["Avery R".to_owned()]));
}

#[test]
fn person_pane_puts_meeting_titles_on_one_line() {
    ui::list::assert_titles_on_one_line(
        &[
            "Supplier catch up",
            "Open Supplier catch up",
            "Supplier catch up +1",
        ],
        |_| {},
        |s, _| {
            let p = ui::theme::palette(true);
            let meeting = &s.meetings[0];
            let often = super::recurring_meeting(&[meeting, meeting]).unwrap();
            rune::col()
                .child(super::meeting_row(meeting, date(0).date_naive(), p))
                .child(super::task_row(&s.tasks.all[0], p))
                .child(ui::roles::META.wrap(often, p.soft))
        },
    );
}

#[test]
fn roster_reuses_unchanged_inputs_and_tracks_in_place_edits() {
    use super::super::{cached_roster_with, roster};
    let mut rt = fixture(1320.0, 820.0);
    rt.update(|s, _| {
        seed(
            s,
            "Tavi Vale",
            "Studio",
            &["Brief"; 5],
            "tavi@studio.example",
        );
        let builds = std::cell::Cell::new(0);
        let draw = |s: &State| {
            cached_roster_with(s, |s| {
                builds.set(builds.get() + 1);
                roster(s)
            })
        };
        let first = draw(s);
        assert!(!first.is_empty());
        draw(s);
        draw(s);
        assert_eq!(builds.get(), 1);
        let change = |s: &mut State, edit: fn(&mut State)| {
            let before = builds.get();
            edit(s);
            let next = draw(s);
            assert_eq!(builds.get(), before + 1);
            assert!(std::rc::Rc::ptr_eq(&next, &draw(s)));
            next
        };
        let next = change(s, |s| s.meetings[0].summary.people.push("Miro Venn".into()));
        assert!(next.iter().any(|p| p.name == "Miro Venn"));
        change(s, |s| s.meetings[0].id.push('2'));
        change(s, |s| s.meetings[0].device = Some("other".into()));
        change(s, |s| s.meetings[0].started = None);
        change(s, |s| s.tasks.teams.teams[0].name.push('2'));
        change(s, |s| s.tasks.all[0].done = !s.tasks.all[0].done);
        change(s, |s| {
            s.tasks.all.iter_mut().find(|t| !t.done).unwrap().owner = Some("Miro Venn".into())
        });
        change(s, |s| s.people.affiliations.your_name.push('Z'));
        change(s, |s| s.config.team_domains.push("studio.example".into()));
        change(s, |s| s.companies.data.catalog.people.clear());
        change(s, |s| {
            s.people
                .prefs
                .people_sides
                .insert("tavi vale".into(), core::people::Side::External);
        });
        change(s, |s| {
            s.people
                .prefs
                .people_existing_meetings
                .as_mut()
                .unwrap()
                .insert("local/3".into());
        });
        assert!(change(s, |s| s.people.prefs.people_since_ms = None).is_empty());
    });
}
