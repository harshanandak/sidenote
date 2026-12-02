use crate::ui::State;
use serde_json::json;
use sidenote::core;
use std::fs;

pub(super) fn fixture(width: f32, height: f32) -> rune::Runtime<State> {
    crate::test_paths::isolate();
    let root = tempfile::tempdir().unwrap();
    let mut state = State::new();
    state.config.features.people = true;
    state.sidebar_open.set(false);
    let mut people = vec!["Tamsin Vale".to_string(), "Grove Short".into()];
    for (i, label) in [
        "Design", "Delivery", "Field", "Planning", "Studio", "Support",
    ]
    .into_iter()
    .enumerate()
    {
        let members = (0..if i == 0 { 31 } else { 2 })
            .map(|j| format!("{label} Person {j:02}"))
            .collect::<Vec<_>>();
        people.extend(members.iter().cloned());
        state.tasks.teams.teams.push(core::Team {
            id: if i == 5 { String::new() } else { i.to_string() },
            name: label.into(),
            aliases: if i == 0 {
                [("Grove Short".into(), members[0].clone())].into()
            } else {
                Default::default()
            },
            members,
        });
    }
    for (i, names) in [vec!["Grove Short".into(), "Earlier Only".into()], people]
        .into_iter()
        .enumerate()
    {
        let folder = root.path().join(format!("180000000000{i}-1"));
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("english-summary.json"),
            json!({"title":"Practice meeting", "people":names}).to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("manifest.json"),
            json!({"created_at_ms":1800000000000_i64 + i as i64}).to_string(),
        )
        .unwrap();
    }
    state.meetings = core::scan_in(root.path()).0;
    assert_eq!(state.meetings.len(), 2);
    state.people.prefs.people_existing_meetings = Some(["local/1800000000000-1".into()].into());
    state.people.prefs.people_since_ms = Some(1800000000001);
    state.open_people_tab(0);
    let mut rt = rune::Runtime::with_text(
        state,
        crate::ui::view,
        (width, height),
        rune::Env::default(),
        rune::text::TextSystem::new(crate::ui::theme::fonts(), (crate::ui::theme::SANS, "Inter")),
    );
    rt.settle_all();
    rt.frame(0.0);
    rt
}

pub(super) fn tap(rt: &mut rune::Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.settle_all();
    rt.frame(0.2);
}

#[test]
fn people_fixture_projects_team_and_unassigned() {
    let mut rt = fixture(1320.0, 900.0);
    let s = &rt.state;
    let people = core::people::roster(
        &s.meetings,
        &s.tasks.teams,
        &s.tasks.all,
        &s.people.prefs,
        &s.people.affiliations,
    );
    assert_eq!(people.len(), 42);
    let team = people[0].team.as_ref().unwrap();
    assert_eq!((team.id.as_str(), team.name.as_str()), ("1", "Delivery"));
    assert!(people.last().unwrap().team.is_none());
    assert!(rt.find("person-design person 00").is_some());
    tap(&mut rt, "settings-tab-1");
    assert!(rt.find("person-tamsin vale").is_some());
}

#[test]
fn person_detail_docks_beside_ask_and_covers_the_list_on_phone() {
    let mut rt = fixture(1320.0, 900.0);
    rt.on_key = Some(crate::ui::on_key);
    let opener = "person-open-delivery person 00";
    tap(&mut rt, "person-delivery person 00");

    for (width, detail_w, ask_w) in [
        (1320.0, 372.0, 480.0),
        (820.0, 372.0, 416.0),
        (360.0, 360.0, 328.0),
    ] {
        rt.set_viewport((width, 900.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let rect = |key| rt.presented(key).unwrap().0;
        let [x, y, w, h] = rect("people-panel");
        let [ask_x, ask_y, ask_width, _] = rect("ask-wrap");
        let list = rt
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("people-scroll"))
            .unwrap();
        assert_eq!((w, x + w, ask_width), (detail_w, width, ask_w));
        let column = if width > 360.0 {
            assert_eq!(rect("detail-pane-edge"), [x, y, 1.0, h]);
            assert_eq!(list.rect[0] + list.rect[2], x);
            assert!(!list.inert);
            list.rect
        } else {
            assert!(list.inert && list.opacity == 0.0);
            assert!(rt.presented("detail-pane-edge").is_none());
            assert!(y + h <= ask_y);
            rect("people-panel")
        };
        assert_eq!(ask_x + ask_width / 2.0, column[0] + column[2] / 2.0);
    }

    tap(&mut rt, "people-panel-close");
    assert!(rt.find("people-panel").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.focused && el.key.as_deref() == Some(opener))
    );

    rt.key(rune::Key::Text(" ".into()).into());
    rt.settle_all();
    rt.frame(0.0);
    let [_, y, _, h] = rt.presented("people-panel-close").unwrap().0;
    let y = y + h / 2.0;
    rt.pointer_down(350.0, y);
    rt.pointer_up(350.0, y);
    rt.frame(0.0);
    assert!(!rt.elements().iter().any(|el| el.focused));
    rt.key(rune::Key::Escape.into());
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.page() == crate::ui::nav::Page::People);
    assert!(rt.find("people-panel").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.focused && el.key.as_deref() == Some(opener))
    );
    rt.key(rune::Key::Escape.into());
    rt.frame(0.0);
    assert!(rt.state.page() == crate::ui::nav::Page::Meetings);
}

#[test]
fn team_add_reuses_the_editor_inside_the_people_pane() {
    let mut rt = fixture(1320.0, 900.0);
    tap(&mut rt, "people-teams");
    tap(&mut rt, "team-add");
    assert!(focused(&rt, "team-name"));
    let pane = rt.presented("people-panel").unwrap().0;
    let editor = rt.presented("team-editor").unwrap().0;
    assert_eq!(pane[2], 372.0);
    assert_eq!((editor[0], editor[2]), (pane[0], pane[2]));
    rt.update(|_, tx| tx.scroll_into_view_in("people-detail-scroll", "team-cancel"));
    rt.settle_all();
    rt.frame(0.0);
    tap(&mut rt, "team-cancel");
    rt.frame(0.0);
    assert!(rt.find("people-panel").is_none());
    assert!(rt.find("team-add").is_some());
    assert!(focused(&rt, "team-add"));
}

fn focused(rt: &rune::Runtime<State>, key: &str) -> bool {
    let elements = rt.elements();
    let Some(target) = elements.iter().find(|el| el.key.as_deref() == Some(key)) else {
        return false;
    };
    let children = format!("{}/", target.path);
    elements
        .iter()
        .any(|el| el.focused && (el.path == target.path || el.path.starts_with(&children)))
}

#[test]
fn find_reveals_people_search_and_preserves_a_covering_team_draft() {
    let mut rt = fixture(640.0, 900.0);
    rt.on_key = Some(crate::ui::on_key);
    rt.set_full_keyboard_access(false);
    rt.set_tab_visits_controls(false);
    rt.update(|_, tx| tx.focus("people-search", true));
    rt.frame(0.0);
    rt.key(rune::Key::Tab.into());
    rt.frame(0.0);
    assert!(focused(&rt, "person-open-delivery person 00"));
    rt.key(rune::Key::Enter.into());
    rt.frame(0.0);
    assert!(rt.find("person-card").is_some());
    assert!(focused(&rt, "people-panel-close"));
    rt.key(rune::Key::Tab.into());
    rt.frame(0.0);
    assert!(focused(&rt, "person-card-company"));
    rt.key(rune::Key::Enter.into());
    rt.frame(0.0);
    assert!(rt.find("person-company-editor").is_some());

    let find = |rt: &mut rune::Runtime<State>| {
        rt.key(rune::Key::Command('f').into());
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("people-panel").is_none());
        assert!(focused(rt, "people-search"));
    };
    find(&mut rt);
    tap(&mut rt, "people-teams");
    tap(&mut rt, "team-add");
    rt.update(|s, _| s.tasks.team_name = rune::TextEdit::new("Draft team"));
    rt.frame(0.0);
    assert!(rt.find("team-editor").is_some());
    find(&mut rt);
    tap(&mut rt, "team-add");
    assert!(rt.find("team-editor").is_some());
    assert_eq!(rt.state.tasks.team_name.text, "Draft team");
}

#[test]
fn company_save_notice_is_visible_inside_the_covering_person_editor() {
    let mut rt = fixture(360.0, 900.0);
    tap(&mut rt, "person-open-delivery person 00");
    tap(&mut rt, "person-card-company");
    let message = "The fixture could not save the email.";
    rt.update(|s, _| s.companies.notice = Some(message.into()));
    rt.settle_all();
    rt.frame(0.0);
    let elements = rt.elements();
    let pane = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("people-panel"))
        .unwrap();
    let notice = elements
        .iter()
        .find(|e| e.text.as_deref() == Some(message))
        .unwrap();
    assert!(notice.path.starts_with(&format!("{}/", pane.path)));
    assert!(!notice.inert && notice.opacity > 0.0 && notice.visible[3] > 0.0);
}

#[test]
fn people_detail_reconciles_removed_people_and_returns_to_visible_search() {
    let mut rt = fixture(1320.0, 900.0);
    rt.on_key = Some(crate::ui::on_key);
    let opener = "person-open-delivery person 00";
    tap(&mut rt, opener);
    rt.update(|s, _| s.people.search = rune::TextEdit::new("No such fixture person"));
    rt.frame(0.0);
    tap(&mut rt, "people-panel-close");
    assert!(focused(&rt, "people-search"));

    rt.update(|s, _| s.people.search = rune::TextEdit::default());
    rt.frame(0.0);
    tap(&mut rt, opener);
    assert!(focused(&rt, "people-panel-close"));
    let mut meetings = Vec::new();
    rt.update(|s, _| meetings = std::mem::take(&mut s.meetings));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("person-card").is_none());
    assert!(focused(&rt, "people-search"));
    rt.update(|s, tx| {
        s.meetings = meetings;
        tx.blur();
    });
    rt.frame(0.0);
    assert!(rt.find("person-card").is_none());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.0);
    assert!(rt.state.page() == crate::ui::nav::Page::Meetings);
}

#[test]
fn covering_people_list_dismisses_its_row_menu() {
    let mut rt = fixture(1320.0, 900.0);
    tap(&mut rt, "person-open-delivery person 00");
    tap(&mut rt, "person-more-delivery person 00");
    assert_eq!(
        rt.state.more_menu.as_deref(),
        Some("person-menu-delivery person 00")
    );
    assert!(rt.find("person-menu-delivery person 00-menu").is_some());
    rt.set_viewport((640.0, 900.0), 1.0);
    rt.settle_all();
    rt.frame(0.0);
    rt.frame(0.0);
    assert!(rt.state.more_menu.is_none());
    rt.set_viewport((1320.0, 900.0), 1.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("person-menu-delivery person 00-menu").is_none());
}
