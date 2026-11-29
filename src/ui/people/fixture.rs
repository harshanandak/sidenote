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
