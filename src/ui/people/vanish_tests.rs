use super::fixture::{fixture, focused, settle, tap};
use crate::ui::{Event, State, isolated_process, refresh};
use rune::Runtime;
use serde_json::json;
use sidenote::core;
use std::{fs, path::PathBuf};

const PERSON: &str = "tamsin vale";
const OPENER: &str = "person-open-tamsin vale";
const ONLY_MEETING: &str = "1800000000003-1";

fn write_meeting(id: &str, people: &[String]) {
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("english-summary.json"),
        json!({"title":"Northwind review", "people":people}).to_string(),
    )
    .unwrap();
    let (created, _) = id.split_once('-').unwrap();
    let created: i64 = created.parse().unwrap();
    fs::write(
        folder.join("manifest.json"),
        json!({"created_at_ms":created}).to_string(),
    )
    .unwrap();
}

fn add_person() {
    write_meeting(ONLY_MEETING, &["Tamsin Vale".into()]);
}

fn remove_person() {
    fs::remove_dir_all(core::meetings_dir().join(ONLY_MEETING)).unwrap();
}

fn hidden_list() -> PathBuf {
    core::state_dir().join("local/deleted-meeting-ids.json")
}

/// Reads the folders as the refresh worker does and delivers the result through the app poll.
fn refresh(rt: &mut Runtime<State>) {
    crate::ui::area_scene::wait(&mut rt.state);
    let options = rt.state.refresh_options();
    let event = Event::Refreshed(refresh::Result {
        generation: core::mutation_generation(),
        options,
        data: Some(Box::new(refresh::Data::read(options))),
    });
    assert!(rt.state.events_tx.send(event).is_ok());
    rt.poll = Some(crate::ui::poll);
    settle(rt);
    rt.poll = None;
}

fn shown(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|el| !el.exiting && el.key.as_deref() == Some(key))
}

fn search_height(rt: &Runtime<State>) -> f32 {
    rt.elements()
        .iter()
        .find(|el| !el.exiting && el.key.as_deref() == Some("people-search"))
        .unwrap()
        .visible[3]
}

/// A roster long enough to scroll the search box away, with one person's card open.
fn open_card() -> Runtime<State> {
    let mut rt = fixture(1320.0, 900.0);
    let mut others: Vec<String> = rt
        .state
        .meetings
        .iter()
        .flat_map(|meeting| meeting.summary.people.clone())
        .collect();
    others.retain(|name| name != "Tamsin Vale");
    write_meeting("1800000000002-1", &others);
    add_person();
    rt.update(|s, _| s.open_people_tab(super::EVERYONE));
    refresh(&mut rt);
    assert_eq!(rt.state.meetings.len(), 2);
    // The list stops at ten people until more are asked for.
    rt.update(|s, _| {
        s.people.grouping = super::Grouping::None;
        s.people.visible_per_team.insert(String::new(), 100);
    });
    settle(&mut rt);
    rt.update(|_, tx| tx.scroll_center_in_instant("people-scroll", OPENER));
    settle(&mut rt);
    tap(&mut rt, OPENER);
    assert_eq!(rt.state.people.detail.as_deref(), Some(PERSON));
    assert!(shown(&rt, "person-card"));
    assert!(focused(&rt, "people-panel-close"));
    assert_eq!(search_height(&rt), 0.0);
    rt
}

#[test]
fn an_untrusted_refresh_keeps_the_open_card() {
    if isolated_process::run(
        "SIDENOTE_PEOPLE_UNTRUSTED_REFRESH_TEST",
        "ui::people::vanish_tests::an_untrusted_refresh_keeps_the_open_card",
        |_| {},
    ) {
        return;
    }
    let mut rt = open_card();
    fs::create_dir_all(hidden_list().parent().unwrap()).unwrap();
    fs::write(hidden_list(), "not json").unwrap();
    for _ in 0..2 {
        refresh(&mut rt);
        assert!(rt.state.meetings.is_empty());
        assert!(shown(&rt, "person-card"));
        assert!(focused(&rt, "people-panel-close"));
    }

    fs::remove_file(hidden_list()).unwrap();
    refresh(&mut rt);
    assert_eq!(rt.state.meetings.len(), 2);
    assert!(shown(&rt, "person-card") && shown(&rt, OPENER));
    assert!(focused(&rt, "people-panel-close"));

    fs::write(hidden_list(), "not json").unwrap();
    refresh(&mut rt);
    assert!(shown(&rt, "person-card"));
    fs::remove_file(hidden_list()).unwrap();
    remove_person();
    refresh(&mut rt);
    assert!(!shown(&rt, "people-panel"));
    assert!(focused(&rt, "people-search"));
    isolated_process::acknowledge_pass();
}

#[test]
fn a_vanished_person_closes_the_card_and_reveals_search_once() {
    if isolated_process::run(
        "SIDENOTE_PEOPLE_VANISHED_TEST",
        "ui::people::vanish_tests::a_vanished_person_closes_the_card_and_reveals_search_once",
        |_| {},
    ) {
        return;
    }
    let mut rt = open_card();
    remove_person();
    refresh(&mut rt);
    assert_eq!(rt.state.meetings.len(), 1);
    assert!(!shown(&rt, "people-panel"));
    assert!(focused(&rt, "people-search"));
    assert!(search_height(&rt) > 0.0);

    rt.update(|_, tx| tx.focus("people-grouping", true));
    settle(&mut rt);
    refresh(&mut rt);
    assert!(focused(&rt, "people-grouping"));

    add_person();
    refresh(&mut rt);
    assert!(shown(&rt, OPENER));
    assert!(!shown(&rt, "people-panel"));
    assert!(focused(&rt, "people-grouping"));
    isolated_process::acknowledge_pass();
}

#[test]
fn a_vanished_person_leaves_focus_in_ask() {
    if isolated_process::run(
        "SIDENOTE_PEOPLE_VANISHED_ASK_TEST",
        "ui::people::vanish_tests::a_vanished_person_leaves_focus_in_ask",
        |_| {},
    ) {
        return;
    }
    let mut rt = open_card();
    rt.update(|_, tx| tx.focus("ask-input", true));
    settle(&mut rt);
    assert!(focused(&rt, "ask-input"));
    remove_person();
    refresh(&mut rt);
    assert_eq!(rt.state.people.detail, None);
    assert!(!shown(&rt, "people-panel"));
    assert!(focused(&rt, "ask-input"));
    isolated_process::acknowledge_pass();
}
