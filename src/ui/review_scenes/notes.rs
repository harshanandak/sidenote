use super::Scene;
use crate::ui::{State, notes_scene, notes_status::Job, project::MeetingProject};
use sidenote::core::notes::queue::{ABANDONED, CHECK_RECOVERY};

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("notes-list-project-names", project_names),
    ("notes-unavailable-details", unavailable_details),
    ("notes-list-waiting", waiting_list),
];

fn unavailable_details(s: &mut State) {
    notes_scene::meeting(s, "backend-manual");
    let id = s.selected.clone().expect("the scene opens a meeting");
    let job = s.ai_notes.jobs.get_mut(&id).expect("the scene has a job");
    job.message = ABANDONED.into();
    s.ai_notes.details.insert(id);
}

/// One queued row and one waiting row, among meetings whose summaries are done.
fn waiting_list(s: &mut State) {
    notes_scene::list(s);
    for (index, meeting) in s.meetings.iter().enumerate() {
        let (state, message) = match index {
            0 => ("queued", ""),
            1 => ("queued", CHECK_RECOVERY),
            _ => ("done", ""),
        };
        s.ai_notes.jobs.insert(
            meeting.id.clone(),
            Job {
                state: notes_scene::state(state),
                message: message.into(),
                ..Job::queued()
            },
        );
    }
    s.refresh_list();
}

/// Three meetings whose project names fit, nearly fit and do not fit. The last one is selected,
/// so its More button shows.
fn project_names(s: &mut State) {
    const NAMES: [&str; 3] = [
        "Contoso",
        "Northwind Field Guide",
        "Fabrikam lighthouse research and navigation workshop",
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
