use super::*;
use rune::TextEdit;
use std::collections::BTreeSet;
use std::fs;
use tear_pbt::prelude::*;

#[derive(Clone, Copy, Debug)]
enum Act {
    Select(u32),
    SwitchTab(u32),
    SetSearch(u32),
    Close,
    OpenPeople,
}

struct Fx {
    _root: tempfile::TempDir,
    s: State,
}

fn fx() -> Fx {
    crate::test_paths::isolate();
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("1800000000000-1");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Practice meeting","people":["Ada Lovelace","Grace Hopper","Lin Torres"]}"#,
    )
    .unwrap();
    fs::write(
        folder.join("manifest.json"),
        r#"{"created_at_ms":1800000000000}"#,
    )
    .unwrap();
    let mut s = State::new();
    s.config.features.people = true;
    s.store.root = root.path().to_path_buf();
    s.meetings = core::scan_in(root.path()).0;
    prop_assert_eq!(s.meetings.len(), 1, "fixture-meetings");
    s.people.prefs.people_existing_meetings = Some(BTreeSet::new());
    s.people.prefs.people_since_ms = Some(0);
    s.people
        .prefs
        .people_sides
        .insert("ada lovelace".into(), Side::OurTeam);
    s.people
        .prefs
        .people_sides
        .insert("grace hopper".into(), Side::External);
    s.open_people_tab(EVERYONE);
    Fx { _root: root, s }
}

fn visible_ids(s: &State) -> Vec<String> {
    roster(s)
        .iter()
        .filter(|person| on_tab(person, s.people.tab, s.config.ask_when_unsure))
        .map(|person| core::people::key(&person.name))
        .collect()
}

fn query_visible_ids(s: &State) -> Vec<String> {
    let query = s.people.search.text.to_lowercase();
    roster(s)
        .iter()
        .filter(|person| on_tab(person, s.people.tab, s.config.ask_when_unsure))
        .filter(|person| query.is_empty() || person.name.to_lowercase().contains(&query))
        .map(|person| core::people::key(&person.name))
        .collect()
}

fn apply(fx: &mut Fx, act: Act, step: usize) {
    match act {
        Act::Select(i) => {
            let people = roster(&fx.s);
            if !people.is_empty() {
                let name = people[i as usize % people.len()].name.clone();
                let id = core::people::key(&name);
                let before = fx.s.people.detail.clone();
                if visible_ids(&fx.s).contains(&id) && query_visible_ids(&fx.s).contains(&id) {
                    fx.s.people.detail = Some(id.clone());
                    prop_assert_eq!(
                        fx.s.people.detail.as_deref(),
                        Some(id.as_str()),
                        "select-visible step {step}"
                    );
                } else {
                    prop_assert_eq!(
                        fx.s.people.detail,
                        before,
                        "select-hidden-ignored step {step}"
                    );
                }
            }
        }
        Act::SwitchTab(tab) => {
            fx.s.open_people_tab(tab as usize);
            prop_assert_eq!(fx.s.people.detail, None, "tab-switch-clears step {step}");
        }
        Act::SetSearch(i) => {
            let queries = ["", "ada", "grace", "zzz-nomatch"];
            fx.s.people.search = TextEdit::new(queries[i as usize % queries.len()]);
        }
        Act::Close => {
            fx.s.people.detail = None;
            prop_assert_eq!(fx.s.people.detail, None, "close-clears step {step}");
        }
        Act::OpenPeople => {
            fx.s.open_people();
            prop_assert_eq!(fx.s.people.detail, None, "open-clears step {step}");
        }
    }
}

fn check(fx: &Fx, step: usize) {
    let s = &fx.s;
    prop_assert!(
        matches!(s.people.tab, 0 | 1 | EVERYONE | TO_CONFIRM),
        "tab-valid step {step}: {}",
        s.people.tab
    );
    let people = roster(s);
    let mut ids: Vec<String> = people
        .iter()
        .map(|person| core::people::key(&person.name))
        .collect();
    ids.sort();
    prop_assert_eq!(
        ids,
        vec![
            "ada lovelace".to_string(),
            "grace hopper".to_string(),
            "lin torres".to_string()
        ],
        "roster-ids step {step}"
    );
    if let Some(detail) = &s.people.detail {
        prop_assert!(
            ids.contains(detail),
            "detail-in-roster step {step}: {detail}"
        );
    }
    let mut on_tab_ids = visible_ids(s);
    on_tab_ids.sort();
    let mut side_ids: Vec<String> = people
        .iter()
        .filter(|person| match s.people.tab {
            EVERYONE => true,
            TO_CONFIRM => person.suggested,
            0 => person.side == Some(Side::OurTeam),
            1 => person.side == Some(Side::External),
            _ => unreachable!(),
        })
        .map(|person| core::people::key(&person.name))
        .collect();
    side_ids.sort();
    prop_assert_eq!(on_tab_ids, side_ids, "tab-membership step {step}");
    prop_assert!(
        !query_visible_ids(s).is_empty()
            || !s.people.search.text.is_empty()
            || people.is_empty()
            || (s.people.tab == 1
                && people
                    .iter()
                    .all(|person| person.side != Some(Side::External)))
            || (s.people.tab == TO_CONFIRM && people.iter().all(|person| !person.suggested)),
        "way-forward step {step}"
    );
}

#[test]
fn people_screen_tear_model() {
    let act = r#gen::one_of([
        r#gen::u32_range(0..=2).map(Act::Select),
        r#gen::u32_range(0..=4).map(Act::SwitchTab),
        r#gen::u32_range(0..=3).map(Act::SetSearch),
        r#gen::constant(Act::Close),
        r#gen::constant(Act::OpenPeople),
    ]);
    let sequences = r#gen::vec(act, 0..=12);
    property(sequences, |cx, acts| {
        cx.collect(match acts.len() {
            0..=4 => "short",
            5..=9 => "medium",
            _ => "long",
        });
        let mut fx = fx();
        check(&fx, 0);
        for (index, act) in acts.iter().enumerate() {
            apply(&mut fx, *act, index + 1);
            check(&fx, index + 1);
        }
    })
    .seed(42)
    .runs(48)
    .max_shrink_trials(400)
    .check();
}
