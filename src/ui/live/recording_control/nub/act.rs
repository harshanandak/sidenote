//! What the nub's buttons do. Each one calls the function the app's own control calls and then
//! looks at the meeting again, so a refusal is never shown as if it had worked.
use super::super::{
    RecordingStatus, State,
    meeting_state::{self, MeetingState},
};
use crate::ui::hex;

/// `None` when the meeting had changed and nothing was done; a refusal carries the app's reason.
pub(super) type Answer = Option<Result<(), Option<String>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Pause,
    Resume,
    Stop,
}

/// The meeting the app records or holds paused now.
fn current(s: &State) -> Option<&str> {
    let live = s.live.as_ref()?;
    live.session.as_ref().map(|meeting| meeting.id.as_str())
}

/// The app's own words for why the last request for this meeting was refused.
fn trouble(s: &State, meeting: &str) -> Option<String> {
    let notes = s.hex.notes_error.as_ref().filter(|(id, _)| id == meeting);
    let parts = s.hex.parts_notice.as_ref().filter(|(id, _)| id == meeting);
    notes
        .map(|(_, text)| (*text).to_owned())
        .or_else(|| s.hex.error.map(str::to_owned))
        .or_else(|| parts.map(|(_, text)| text.clone()))
}

impl Act {
    pub(super) fn failed(self) -> &'static str {
        match self {
            Self::Pause => "Couldn\u{2019}t pause",
            Self::Resume => "Couldn\u{2019}t resume",
            Self::Stop => "Couldn\u{2019}t stop",
        }
    }

    /// Whether a meeting shown as `status` has not changed the way this act asked.
    pub(super) fn undone(self, status: RecordingStatus) -> bool {
        match self {
            Self::Pause => status != RecordingStatus::Paused,
            Self::Resume => status == RecordingStatus::Paused,
            Self::Stop => true,
        }
    }

    /// Runs this act for `meeting`, the one its button was drawn for.
    pub(super) fn perform(self, s: &mut State, meeting: &str) -> Answer {
        if current(s) != Some(meeting) {
            return None;
        }
        let before = meeting_state::derive(s, Some(meeting)).state;
        match self {
            Self::Pause if before == MeetingState::Recording => {
                let (wire_id, start_ms) = (hex::recording_id(s), hex::recording_start_ms(s));
                s.meeting_pause_for(Some(meeting), wire_id, start_ms);
            }
            Self::Resume if before == MeetingState::Paused => {
                if let Some(live) = s.live.as_mut() {
                    live.generate_refused = None;
                }
                s.meeting_resume_for(Some(meeting));
            }
            Self::Stop => s.meeting_generate_for(meeting),
            Self::Pause | Self::Resume => return None,
        }
        let after = meeting_state::derive(s, Some(meeting));
        let done = s.hex_stop_pending()
            || match self {
                Self::Pause | Self::Resume => after.busy || after.state != before,
                Self::Stop => after.state == MeetingState::Generating,
            };
        Some(done.then_some(()).ok_or_else(|| trouble(s, meeting)))
    }
}
