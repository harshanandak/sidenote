use super::Scene;
use crate::ui::{State, notes_scene, notes_status::Job};
use sidenote::core::notes::queue::{ABANDONED, CHECK_RECOVERY};

pub(in crate::ui) const SCENES: &[Scene] = &[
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
