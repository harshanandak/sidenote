use super::Scene;
use crate::ui::{State, notes_scene, project::MeetingProject};

pub(in crate::ui) const SCENES: &[Scene] = &[("notes-list-project-names", project_names)];

/// Three meetings whose project names fit, nearly fit and do not fit. The last one is selected,
/// so its More button shows.
fn project_names(s: &mut State) {
    const NAMES: [&str; 3] = [
        "Atlas",
        "Northwind Field Guide",
        "Invented lighthouse research and navigation workshop",
    ];
    notes_scene::list(s);
    s.ai_notes.jobs.clear();
    s.meetings.truncate(NAMES.len());
    s.config.features.projects = true;
    s.areas.meeting_projects = s
        .meetings
        .iter()
        .zip(NAMES)
        .map(|(meeting, name)| {
            let project = MeetingProject {
                name: Some(name.into()),
                confirmed: true,
            };
            (meeting.id.clone(), project)
        })
        .collect();
    s.refresh_list();
    s.cursor = s
        .groups
        .iter()
        .flat_map(|group| &group.items)
        .position(|item| item.index == NAMES.len() - 1)
        .expect("the long name has a row");
    s.keyboard = true;
    s.cursor_gone = false;
}
