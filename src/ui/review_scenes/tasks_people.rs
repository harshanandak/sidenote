use super::Scene;
use crate::ui::{
    State, hex::settings, people::Grouping, scene_live, scene_tasks, tasks_v2_teams_scene,
};

fn directory(s: &mut State, grouping: Grouping) {
    tasks_v2_teams_scene(s);
    settings::scene(s, "people-our-team");
    s.open_people_tab(3);
    s.people.grouping = grouping;
}

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("people-person-pane", |s| {
        directory(s, Grouping::Team);
        s.scene_person_detail();
    }),
    ("people-group-team", |s| directory(s, Grouping::Team)),
    ("people-group-organization", |s| {
        directory(s, Grouping::Organization)
    }),
    ("people-group-lastseen", |s| {
        directory(s, Grouping::LastSeen)
    }),
    ("people-group-tasks", |s| directory(s, Grouping::Tasks)),
    ("people-group-meetings", |s| {
        directory(s, Grouping::Meetings)
    }),
    ("people-group-none", |s| directory(s, Grouping::None)),
    ("live-page-strip", |s| {
        scene_live(s, "", &[]);
        s.notice = Some("The example was not saved.".into());
    }),
    ("tasks-page-strip", |s| {
        scene_tasks(s);
        s.tasks.notice = Some("The example was not saved.".into());
    }),
];
