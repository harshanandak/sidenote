//! A project's Meetings tab, with and without the error a refused Unlink leaves above the Ask bar.
use super::Scene;
use crate::ui::{
    ALL_AGENTS, State, hex, isolated, perf_meeting, project_workspace::ProjectTab, scene_agents,
    sync_scene,
};
use sidenote::core::{self, Message, Summary};

/// About the longest title that fits one line at 360 points. The page does not wrap it, and the
/// render tool refuses a page with text past its box.
const PROJECT: &str = "Lantern Trail Exhibition";
const OTHER_PROJECT: &str = "Riverside Community Garden Volunteers";
/// The meeting that has since been linked to `OTHER_PROJECT`.
const MOVED: &str = "1794000000000-90";
const NEWEST_MS: i64 = 1_794_000_000_000;
const DAY_MS: i64 = 86_400_000;

/// Title and first summary line of each linked meeting, newest first. Nine is the most the tab
/// row has room to count at 360 points.
const MEETINGS: [(&str, &str); 9] = [
    (
        "Trail map review",
        "Both entrances get the revised map, and the river loop is marked as step-free.",
    ),
    (
        "Lantern workshop planning",
        "Two evening workshops, with paper and frames ready a week before.",
    ),
    (
        "Volunteer rota",
        "Weekend shifts are covered. Friday evening still needs two people.",
    ),
    (
        "Signs and wayfinding",
        "Large print on every sign, and one sign at each fork in the path.",
    ),
    (
        "Opening night run-through",
        "Lights go on at dusk, and the short welcome follows at the bridge.",
    ),
    (
        "Print deadlines",
        "The leaflet goes to print first, then the posters.",
    ),
    (
        "Path lighting check",
        "The lower path needs three more lanterns near the steps.",
    ),
    (
        "Budget check-in",
        "The frames cost less than planned, so the spare amount covers batteries.",
    ),
    (
        "First ideas",
        "A walk of twelve stops, with one story told at each stop.",
    ),
];

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("project-error-none", meetings_tab),
    ("project-error", refused_unlink),
    ("project-error-ask", refused_unlink_with_answer),
];

fn meetings_tab(s: &mut State) {
    assert!(isolated(), "the project scenes require isolated state");
    hex::scene(s, false);
    scene_agents(s, ALL_AGENTS);
    s.config.features.projects = true;
    for name in [PROJECT, OTHER_PROJECT] {
        s.tasks
            .store
            .add_project(name)
            .expect("the scene's project is saved");
    }
    let linked = MEETINGS
        .iter()
        .enumerate()
        .map(|(n, (title, line))| (format!("1794000000000-{}", n + 1), *title, *line, PROJECT));
    let moved = (
        MOVED.to_string(),
        "Shared tool shed",
        "The garden keeps the tools, and the trail borrows them for setup.",
        OTHER_PROJECT,
    );
    for (days, (id, title, line, project)) in (0..).zip(linked.chain([moved])) {
        s.tasks.projects = s
            .tasks
            .store
            .assign_meeting(&id, project)
            .expect("the scene's meeting is linked");
        let started = chrono::DateTime::from_timestamp_millis(NEWEST_MS - days * DAY_MS)
            .expect("the scene's date is valid")
            .with_timezone(&chrono::Local);
        let summary = Summary {
            title: title.into(),
            context: vec![line.into()],
            ..Default::default()
        };
        s.meetings
            .push(perf_meeting(id, title.into(), started, summary));
    }
    s.refresh_areas();
    sync_scene::settle(s);
    s.open_project_detail(Some(core::areas::project_id(PROJECT)));
    s.project_workspace.tab = ProjectTab::Meetings;
}

/// Unlink pressed on a row whose meeting was linked to the other project in the meantime.
fn refused_unlink(s: &mut State) {
    meetings_tab(s);
    s.request_unlink_meeting(MOVED, PROJECT);
    assert!(
        s.project_workspace.action_error.is_some(),
        "the unlink must be refused"
    );
}

fn refused_unlink_with_answer(s: &mut State) {
    refused_unlink(s);
    s.saved.messages = vec![
        Message {
            role: "user".into(),
            text: "What is still open before opening night?".into(),
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "Friday evening needs two more volunteers, and the lower path needs three more \
                   lanterns near the steps."
                .into(),
            ..Default::default()
        },
    ];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{isolated_process, poll, theme, view};
    use rune::{Env, Runtime, text::TextSystem};

    fn page(scene: fn(&mut State), width: f32) -> Runtime<State> {
        let mut s = State::new();
        scene(&mut s);
        let mut rt = Runtime::with_text(
            s,
            view,
            (width, 900.0),
            Env::new(true, 1.0),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.set_system_reduced_motion(true);
        for _ in 0..2 {
            rt.update_if(|s, tx| poll(s, 0.0, tx));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        }
        rt
    }

    #[test]
    fn project_error_scenes_differ_only_by_the_error() {
        const TEST: &str =
            "ui::review_scenes::project::tests::project_error_scenes_differ_only_by_the_error";
        if isolated_process::run("SIDENOTE_PROJECT_ERROR_SCENES_TEST", TEST, |_| {}) {
            return;
        }
        for width in [1320.0, 360.0] {
            let pages = [meetings_tab, refused_unlink, refused_unlink_with_answer]
                .map(|scene| page(scene, width));
            let rows = |rt: &Runtime<State>| {
                (1..=MEETINGS.len())
                    .map(|n| {
                        rt.presented(&format!("project-meeting-row-1794000000000-{n}"))
                            .map(|(rect, _)| rect)
                    })
                    .collect::<Vec<_>>()
            };
            let before = rows(&pages[0]);
            assert!(before[0].is_some(), "no meeting row at {width}");
            for (index, rt) in pages.iter().enumerate() {
                assert_eq!(rows(rt), before, "page {index} at {width}");
                assert_eq!(rt.presented("project-action-error").is_some(), index > 0);
                assert_eq!(rt.presented("ask-thread").is_some(), index == 2);
                let warnings = rt.overflow_warnings();
                assert!(
                    warnings.is_empty(),
                    "page {index} at {width}: {:?}",
                    warnings.iter().map(|w| &w.message).collect::<Vec<_>>()
                );
            }
            assert_eq!(
                pages[1].state.project_workspace.action_error.as_deref(),
                Some(
                    "That meeting is now linked to Riverside Community Garden Volunteers, not \
                     Lantern Trail Exhibition."
                )
            );
        }
        isolated_process::acknowledge_pass();
    }
}
