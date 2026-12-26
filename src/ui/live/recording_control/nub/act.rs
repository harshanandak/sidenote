//! What the nub's buttons do. Each one calls the function the app's own control calls and then
//! looks at the meeting again, so a refusal is never shown as if it had worked.
use super::{
    super::{
        RecordingStatus, State,
        meeting_state::{self, MeetingState},
    },
    Face,
};
use crate::ui::{annotations::MarkScreen, hex};

/// `None` when the meeting had changed and nothing was done; a refusal carries the app's reason.
pub(super) type Answer = Option<Result<(), Option<String>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Pause,
    Resume,
    Stop,
    Mark,
    StopMark,
    Highlight,
}

/// The meeting the app records or holds paused now.
pub(super) fn current(s: &State) -> Option<&str> {
    let live = s.live.as_ref()?;
    live.session.as_ref().map(|meeting| meeting.id.as_str())
}

/// The app's own words for why the last request for this meeting was refused.
fn trouble(s: &State, meeting: &str) -> Option<String> {
    let notes = s.hex.notes_error.get(meeting);
    let parts = s.hex.parts_notice.as_ref().filter(|(id, _)| id == meeting);
    notes
        .map(|text| (*text).to_owned())
        .or_else(|| s.hex.error.map(str::to_owned))
        .or_else(|| parts.map(|(_, text)| text.clone()))
}

impl State {
    pub(in crate::ui) fn shortcut_stop(&mut self, front: bool, tx: &mut rune::Tx) {
        if let Some(face) = super::running(self) {
            if let Some(reason) = face.off {
                hex::StopSource::Shortcut.reject("refused reason=disabled");
                self.shortcut_refused(reason.into(), front, tx);
                return;
            }
            if !face.busy
                && !face.stopping
                && let Some(id) = face.meeting
            {
                match super::send_from(self, Act::Stop, &id, hex::StopSource::Shortcut) {
                    Some(Ok(())) => {
                        self.shortcut_feedback.pending = self
                            .live
                            .as_ref()
                            .map(|live| super::Press::Stop(live.recording_id, id));
                        return;
                    }
                    Some(Err(reason)) => {
                        self.shortcut_refused(
                            reason.unwrap_or_else(|| format!("{}.", Act::Stop.failed(false))),
                            front,
                            tx,
                        );
                        return;
                    }
                    None => {}
                }
            }
        }
        hex::StopSource::Shortcut.reject("refused reason=unavailable");
        self.shortcut_refused("The meeting cannot be stopped yet.".into(), front, tx);
    }
}

impl Act {
    pub(super) fn failed(self, marking: bool) -> &'static str {
        match self {
            Self::Pause => "Couldn\u{2019}t pause",
            Self::Resume => "Couldn\u{2019}t resume",
            Self::Stop => "Couldn\u{2019}t stop",
            Self::Mark => "Couldn\u{2019}t mark the screen",
            Self::StopMark if marking => "Couldn\u{2019}t stop marking",
            Self::StopMark => "Couldn\u{2019}t save the pictures",
            Self::Highlight => "Couldn\u{2019}t save the highlight",
        }
    }

    /// How an accepted press ended, or `None` while its answer is still on the way.
    pub(super) fn outcome(self, face: &Face) -> Option<Result<(), String>> {
        if matches!(self, Self::Mark | Self::StopMark) {
            if let Some(reason) = &face.mark_error {
                return Some(Err(reason.clone()));
            }
            let settled = match self {
                Self::Mark => face.marking().is_some(),
                _ => matches!(face.mark, None | Some(MarkScreen::Start)),
            };
            return settled.then_some(Ok(()));
        }
        if face.busy || face.stopping {
            return None;
        }
        let paused = face.status == RecordingStatus::Paused;
        let undone = match self {
            Self::Pause => !paused,
            Self::Resume => paused,
            _ => true,
        };
        let reason = face.error.filter(|_| undone);
        Some(reason.map_or(Ok(()), |reason| Err(reason.into())))
    }

    /// Runs this act for `meeting`, the one its button was drawn for.
    #[cfg(test)]
    pub(super) fn perform(self, s: &mut State, meeting: &str) -> Answer {
        self.perform_from(s, meeting, hex::StopSource::Pill)
    }

    pub(super) fn perform_from(
        self,
        s: &mut State,
        meeting: &str,
        source: hex::StopSource,
    ) -> Answer {
        if current(s) != Some(meeting) {
            return None;
        }
        if matches!(self, Self::Mark | Self::StopMark) {
            return self.mark(s, meeting);
        }
        if self == Self::Highlight {
            return Some(s.highlight_now().map_err(|reason| Some(reason.into())));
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
                s.live_meeting_resume(meeting);
            }
            Self::Stop => s.meeting_generate_from(meeting, source),
            _ => return None,
        }
        let after = meeting_state::derive(s, Some(meeting));
        let done = s.hex_stop_pending()
            || match self {
                Self::Pause | Self::Resume => after.busy || after.state != before,
                _ => after.state == MeetingState::Generating,
            };
        Some(done.then_some(()).ok_or_else(|| trouble(s, meeting)))
    }

    fn mark(self, s: &mut State, meeting: &str) -> Answer {
        match (self, s.mark_screen()) {
            (Self::Mark, Some(MarkScreen::Start)) => s.start_annotation_for(meeting),
            (Self::StopMark, Some(MarkScreen::Recording(_))) => s.stop_annotation(),
            _ => return None,
        }
        let started = self == Self::StopMark || s.mark_screen() == Some(MarkScreen::Starting);
        Some(started.then_some(()).ok_or(None))
    }
}
