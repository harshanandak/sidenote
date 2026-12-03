use super::super::fixture::tap;
use crate::ui::{self, State, isolated_process, nav, theme};
use rune::{ElementInfo, Env, Key, Runtime, text::TextSystem};
use serde_json::json;
use sidenote::core::{self, companies::PersonLink};
use std::fs;

const REVIEW: &str = "Weekly design review";
const EMAIL: &str = "priya@brightside.example";

fn fixture() -> State {
    crate::test_paths::isolate();
    let mut s = State::new();
    let todos = json!([
        {"id":"draft","task":"Draft the consent copy","owner":"P Nair","status":"review","due":"2026-12-01"},
        {"id":"invite","task":"Send the agenda","owner":"Priya Nair","status":"waiting"},
        {"id":"notes","task":"Share research notes","owner":"Priya Nair"},
        {"id":"closed","task":"Finish the sketch","owner":"Priya Nair","status":"done"},
        {"id":"other","task":"Confirm the venue","owner":"Another Person"}
    ]);
    for (index, (title, people)) in [
        (REVIEW, json!(["Priya Nair", "P Nair"])),
        (REVIEW, json!(["Priya Nair"])),
        ("Usability study", json!(["Priya Nair"])),
        (REVIEW, json!(["P Nair"])),
        ("Earlier design handoff", json!(["P Nair"])),
    ]
    .into_iter()
    .enumerate()
    {
        let time = 1_795_953_600_000 - index as i64 * 86_400_000;
        let folder = core::meetings_dir().join(format!("{time}-1"));
        fs::create_dir_all(&folder).unwrap();
        let todo = if index == 0 { todos.clone() } else { json!([]) };
        let summary = json!({"title":title,"people":people,"todo":todo});
        fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
        let mut meeting = core::Meeting::load(&folder).unwrap();
        meeting.started = chrono::DateTime::from_timestamp_millis(time).map(Into::into);
        s.meetings.push(meeting);
    }
    let oldest = s.meetings.last().unwrap();
    s.people.prefs.people_existing_meetings = Some([format!("local/{}", oldest.id)].into());
    s.people.prefs.people_since_ms = Some(oldest.started.unwrap().timestamp_millis() + 1);
    s.tasks.teams = serde_json::from_value(json!({"teams": [
        {"id":"design","name":"Design","members":["Priya Nair"],"aliases":{"P Nair":"Priya Nair"}}
    ]}))
    .unwrap();
    s.tasks.all = core::build_tasks(
        &s.meetings,
        &s.tasks.pipeline,
        &s.tasks.projects,
        &s.tasks.overrides,
        &s.tasks.checked,
    );
    let link = PersonLink {
        email: Some(EMAIL.into()),
        ..Default::default()
    };
    s.companies.data.catalog.people = [("priya nair".into(), link)].into();
    s.config.features.people = true;
    s.go_home();
    s
}

fn settle(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(key.into());
    settle(rt);
}

fn pane_elements(rt: &Runtime<State>) -> Vec<ElementInfo> {
    let elements = rt.elements();
    let card = |el: &&ElementInfo| el.key.as_deref() == Some("person-card");
    let prefix = format!("{}/", elements.iter().find(card).unwrap().path);
    elements
        .into_iter()
        .filter(|el| el.path.starts_with(&prefix))
        .collect()
}

fn focused(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|el| el.focused && el.key.as_deref() == Some(key))
}

fn visible_text(elements: &[ElementInfo], value: &str) {
    let el = elements
        .iter()
        .find(|el| el.text.as_deref() == Some(value))
        .unwrap_or_else(|| panic!("missing pane text {value}"));
    assert!(el.rect[2] > 0.0 && el.rect[3] > 0.0 && !el.inert);
    for (actual, expected) in el.visible.into_iter().zip(el.rect) {
        assert!((actual - expected).abs() < 0.5, "clipped pane text {value}");
    }
}

#[test]
fn person_history_from_sidebar_at_desktop_and_phone_widths() {
    if isolated_process::run(
        "SIDENOTE_PEOPLE_HISTORY_TEST",
        "ui::people::pane::tests::person_history_from_sidebar_at_desktop_and_phone_widths",
        |_| {},
    ) {
        return;
    }
    let mut rt = Runtime::with_text(
        fixture(),
        ui::view,
        (1320.0, 820.0),
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
    );
    rt.on_key = Some(ui::on_key);
    for (width, height) in [(1320.0, 820.0), (390.0, 844.0)] {
        rt.set_viewport((width, height), 1.0);
        settle(&mut rt);
        if !rt.state.sidebar_is_open() {
            tap(&mut rt, "sidebar-toggle");
        }
        tap(&mut rt, "nav-people");
        assert!(rt.state.page() == nav::Page::People);
        let opener = "person-open-priya nair";
        if width == 390.0 {
            rt.set_full_keyboard_access(false);
            rt.set_tab_visits_controls(false);
            tap(&mut rt, "people-search");
            key(&mut rt, Key::Tab);
            assert!(focused(&rt, opener));
            key(&mut rt, Key::Enter);
        } else {
            tap(&mut rt, opener);
        }
        let [x, y, w, h] = rt.presented("people-panel").unwrap().0;
        let [ax, ay, aw, _] = rt.presented("ask-wrap").unwrap().0;
        assert_eq!(w, if width == 390.0 { width } else { 372.0 });
        assert!(y + h <= ay + 0.5 || ax + aw <= x + 0.5);
        let pane = pane_elements(&rt);
        let date = rt.state.meetings[0].started.unwrap();
        let day = date.format("%a %-d").to_string();
        let draft = "Draft the consent copy";
        for value in [
            "Priya Nair",
            EMAIL,
            "Design",
            "Our team",
            "Weekly design review +2",
            "Meetings",
            &format!("5, last on {day}"),
            "Open tasks",
            "3",
            draft,
            "Open tasks 3",
            "In review · Due Tue 1 Dec · Weekly design review",
            "Send the agenda",
            "Waiting on · Weekly design review",
            "Recent meetings 5",
            &day,
            REVIEW,
            "Usability study",
        ] {
            visible_text(&pane, value);
        }
        for (section, revealed, first) in [
            ("tasks", "Share research notes", draft),
            ("meetings", "Earlier design handoff", REVIEW),
        ] {
            let control = &format!("person-more-{section}");
            assert!(!pane.iter().any(|el| el.text.as_deref() == Some(revealed)));
            tap(&mut rt, control);
            settle(&mut rt);
            assert!(focused(&rt, control));
            let expanded = pane_elements(&rt);
            visible_text(&expanded, revealed);
            assert!(expanded.iter().any(|el| el.text.as_deref() == Some(first)));
        }
        let closed = "Finish the sketch";
        assert!(!pane.iter().any(|el| el.text.as_deref() == Some(closed)));
    }
    rt.update(|s, _| {
        s.companies.data.catalog.people.clear();
        s.tasks.all.clear();
    });
    settle(&mut rt);
    let pane = pane_elements(&rt);
    visible_text(&pane, "0");
    assert!(
        !pane
            .iter()
            .any(|el| matches!(el.text.as_deref(), Some(EMAIL | "Open tasks 3")))
    );
    rt.update(|s, _| s.meetings.clear());
    settle(&mut rt);
    assert!(rt.presented("people-panel").is_none());
    isolated_process::acknowledge_pass();
}
