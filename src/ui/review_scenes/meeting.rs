use super::Scene;
use crate::ui::{ALL_AGENTS, State, hex, meeting, scene_agents, sync_scene};
use sidenote::core::{Meeting, Summary};

const NAME: &str = "saved-meeting-baseline";
const NO_TASKS_NAME: &str = "saved-meeting-without-tasks";
const STREAMING_NAME: &str = "streaming-summary";
const ID: &str = "1793955600000-666";
const SUMMARY: &str = r#"{
    "schema": 2,
    "title": "Planning the bibliothèque open house: volunteer shifts, route maps and the welcome desk for our neighborhood partners",
    "people": ["Noé Vale", "Mira Sen"],
    "context": ["Review the route maps and the café welcome desk before the open house. स्वागत!"],
    "topics": [{"title": "Route maps", "points": [{"text": "Print the revised map for both entrances."}]}],
    "todo": [{"id": "map-copy", "task": "Share the revised map", "owner": "Mira Sen"}]
}"#;

const NO_TASKS_SUMMARY: &str = r#"{
    "schema": 2,
    "title": "Planning the bibliothèque open house: volunteer shifts, route maps and the welcome desk for our neighborhood partners",
    "people": ["Noé Vale", "Mira Sen"],
    "context": ["Review the route maps and the café welcome desk before the open house. स्वागत!"],
    "topics": [{"title": "Route maps", "points": [{"text": "Print the revised map for both entrances."}]}]
}"#;

pub(in crate::ui) const SCENES: &[Scene] = &[
    (NAME, baseline),
    (NO_TASKS_NAME, without_tasks),
    (STREAMING_NAME, streaming_summary),
];

fn baseline(s: &mut State) {
    saved_meeting(s, SUMMARY);
}

fn without_tasks(s: &mut State) {
    saved_meeting(s, NO_TASKS_SUMMARY);
}

fn streaming_summary(s: &mut State) {
    saved_meeting(s, "{}");
    if let Some(m) = s.meetings.iter_mut().find(|m| m.id == ID) {
        m.title = "Meeting at 14:30".into();
        m.summary = Summary::default();
        m.summary_raw.clear();
    }
    s.ai_notes.jobs.insert(
        ID.into(),
        crate::ui::notes_status::Job {
            state: sidenote::core::notes::JobState::Running,
            ..crate::ui::notes_status::Job::queued()
        },
    );
    let preview: sidenote::core::notes::partial::Text = serde_json::from_str(
        r#"{"title":"Open house volunteer briefing","context":["Coordinators reviewed entrance staffing and route maps for Saturday."],"topics":[{"title":"Welcome desk","points":[{"type":"decided","text":"Print two waterproof route maps for each entrance."},{"type":"fact","text":"Morning shift volunteers arrive twenty minutes early."}]}]}"#,
    )
    .unwrap();
    s.meeting_ui.partial.set_scene(ID.into(), preview);
}

fn saved_meeting(s: &mut State, raw: &'static str) {
    assert!(
        crate::ui::isolated(),
        "the Saved Meeting scene requires isolated state"
    );
    let summary: Summary = serde_json::from_str(raw).unwrap();
    s.meetings.push(Meeting {
        source_device_id: None,
        folder: s.store.root.join("review-saved-meeting").join(ID),
        device: None,
        id: ID.into(),
        title: summary.title.clone(),
        diary_title: summary.title.clone(),
        summary,
        summary_raw: raw.into(),
        draft_raw: String::new(),
        transcript_raw: String::new(),
        routed: None,
        routed_revision: String::new(),
        summary_language: None,
        interrupted: false,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines: Default::default(),
        started: chrono::DateTime::from_timestamp_millis(1_793_955_600_000)
            .map(|date| date.with_timezone(&chrono::Local)),
        minutes: Some(22),
        export_path: None,
        tags: Vec::new(),
        search: Default::default(),
    });
    hex::scene(s, false);
    scene_agents(s, ALL_AGENTS);
    s.config.features.tasks = true;
    s.config.features.projects = false;
    s.config.features.memory = false;
    s.go_meetings();
    s.selected = Some(ID.into());
    s.meeting_tab = meeting::Tab::Summary;
    s.meeting_ui.tabs = false;
    s.meeting_ui.side_panel_open = true;
    s.sidebar_open.set(true);
    s.sidebar_sized.set(false);
    s.refresh_areas();
    sync_scene::settle(s);
    s.load_saved();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{isolated_process, poll, spec, theme, view};
    use rune::{Env, Runtime, text::TextSystem};
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    #[test]
    fn saved_meeting_baseline_uses_the_composed_scene() {
        let scene = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == NAME)
            .expect("saved-meeting-baseline is not registered")
            .1;
        const TEST: &str =
            "ui::review_scenes::meeting::tests::saved_meeting_baseline_uses_the_composed_scene";
        if isolated_process::run("SIDENOTE_SAVED_MEETING_BASELINE_TEST", TEST, |_| {}) {
            return;
        }
        let contract: Value = serde_json::from_str(include_str!(
            "../../../tools/frame-contracts/saved-meeting.json"
        ))
        .unwrap();
        assert_eq!(
            contract["scene_summary_sha256"],
            ::hex::encode(Sha256::digest(SUMMARY))
        );
        let cases = contract["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 8);
        for case in cases {
            assert_eq!(case["scene"], NAME);
            let point = |v: &Value| v.as_f64().unwrap() as f32;
            let width = point(&case["size"][0]);
            let height = point(&case["size"][1]);
            let desktop = width == 1320.0;
            let mut s = State::new();
            scene(&mut s);
            let mut rt = Runtime::with_text(
                s,
                view,
                (width, height),
                Env::new(case["theme"] == "dark", point(&case["scale"])),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.set_system_reduced_motion(true);
            let settle = |rt: &mut Runtime<State>| {
                rt.update_if(|s, tx| poll(s, 0.0, tx));
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
            };
            settle(&mut rt);
            let expected = case["expected"].as_array().unwrap();
            let elements = rt.elements();
            let shown = |key: &str| {
                elements.iter().any(|e| {
                    let [x, y, w, h] = e.visible;
                    e.key.as_deref() == Some(key)
                        && e.opacity > 0.0
                        && !e.exiting
                        && x.max(0.0) < (x + w).min(width)
                        && y.max(0.0) < (y + h).min(height)
                })
            };
            for e in expected {
                let key = e["key"].as_str().unwrap();
                assert!(shown(key), "{key} must be visible at {width}");
            }
            assert!(
                !shown("meeting-duration"),
                "meeting-duration must be absent at {width}"
            );
            assert!(shown("meeting-sections") != desktop);
            assert!(shown("sidebar-divider") == desktop);
            assert!(shown("meeting-rail-scroll") == desktop);
            assert!(!shown("ask-thread") && !shown("thread-scroll"));
            let field = &expected.iter().find(|e| e["key"] == "ask-field").unwrap()["layout_rect"];
            let focus = &contract["focused_ask_wrap"][if desktop { "1320" } else { "390" }];
            let rect = |value: &Value| std::array::from_fn(|index| point(&value[index]));
            let (field, focus): ([f32; 4], [f32; 4]) = (rect(field), rect(focus));
            let main_left = rt.presented("meeting-main").expect("meeting-main").0[0];
            let wrap_lead = field[0] - focus[0];
            let field = [
                if desktop { main_left } else { field[0] },
                field[1],
                field[2],
                field[3],
            ];
            let focus = [
                if desktop {
                    main_left - wrap_lead
                } else {
                    focus[0]
                },
                focus[1],
                focus[2],
                focus[3],
            ];
            assert_eq!(height - field[1] - field[3], 20.0);
            assert_eq!(height - focus[1] - focus[3], 20.0);
            let bounds = |rt: &Runtime<State>, key, expect: [f32; 4]| {
                let actual = rt
                    .presented(key)
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .0;
                assert!(
                    actual.iter().zip(expect).all(|(a, b)| (a - b).abs() <= 1.0),
                    "{key} at {width}: expected {expect:?}, got {actual:?}"
                );
            };
            for tabs in [false, true] {
                rt.update(|s, tx| {
                    tx.blur();
                    s.meeting_ui.tabs = tabs;
                });
                settle(&mut rt);
                let (mut field, mut focus) = (field, focus);
                if tabs {
                    let pane = rt.presented("meeting-pane").expect("meeting-pane").0;
                    field[0] = pane[0] + (pane[2] - field[2]) / 2.0;
                    focus[0] = field[0] - wrap_lead;
                }
                bounds(&rt, "ask-field", field);
                let (x, y) = rt.find("ask-input").unwrap();
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.2);
                settle(&mut rt);
                bounds(&rt, "ask-field", field);
                bounds(&rt, "ask-wrap", focus);
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn saved_meeting_without_tasks_centres_the_reading_column() {
        const TEST: &str = "ui::review_scenes::meeting::tests::saved_meeting_without_tasks_centres_the_reading_column";
        if isolated_process::run("SIDENOTE_SAVED_MEETING_WITHOUT_TASKS_TEST", TEST, |_| {}) {
            return;
        }
        let scene = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == NO_TASKS_NAME)
            .expect("saved-meeting-without-tasks is not registered")
            .1;
        let mut s = State::new();
        scene(&mut s);
        let mut rt = Runtime::with_text(
            s,
            view,
            (1320.0, 820.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-tasks-column").is_some());
        let people_toggle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("meeting-people-toggle"))
            .expect("meeting-people-toggle");
        assert_eq!(people_toggle.label.as_deref(), Some("People"));
        assert_eq!(people_toggle.expanded, Some(false));
        let mut people = Vec::new();
        rt.update(|s, _| people = std::mem::take(&mut s.meetings[0].summary.people));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-tasks-column").is_none());
        let rect = |key| {
            rt.presented(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .0
        };
        let (pane, grid) = (rect("meeting-pane"), rect("meeting-grid"));
        assert_eq!(grid[2], 678.0);
        let (left, right) = (
            grid[0] + 38.0 - pane[0],
            pane[0] + pane[2] - grid[0] - grid[2],
        );
        assert!(
            (left - right).abs() <= 1.0,
            "pane margins {left} and {right}"
        );
        rt.update(|s, _| {
            s.meetings[0]
                .summary
                .to_settle
                .push(sidenote::core::Unsettled {
                    question: "Invented open question.".into(),
                    waits_on: None,
                });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("sec-open-questions"))
        );
        assert!(rt.find("meeting-tasks-column").is_none());
        rt.update(|s, _| s.meetings[0].summary.people = people);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-tasks-column").is_some());
        assert_eq!(rt.presented("meeting-grid").unwrap().0[2], 1014.0);
        isolated_process::acknowledge_pass();
    }
}
