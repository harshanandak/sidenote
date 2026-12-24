//! The questions about calls, "Record this call?" and "Call ended?", as the meeting nub and the
//! window both ask them. What may be asked, and what an answer does, is decided in
//! [`super::call_detection`].
use super::{
    State,
    call_detection::{NubPrompt, PromptState},
};
use sidenote_recorder::detection::{EndId, OfferId};
use std::time::Instant;

/// What a button answers, for the question it was drawn for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Answer {
    Record(OfferId),
    Decline(OfferId),
    Keep(EndId),
    Stop(EndId),
}

impl Answer {
    pub(super) fn give(self, s: &mut State) {
        match self {
            Self::Record(id) => s.accept_call_offer(id),
            Self::Decline(id) => s.decline_call_offer(id),
            Self::Keep(id) => s.keep_call_recording(id),
            Self::Stop(id) => s.stop_ended_call(id),
        }
    }
}

pub(super) struct Choice {
    pub(super) key: &'static str,
    /// The words on the button; `None` draws a close icon.
    pub(super) text: Option<&'static str>,
    /// What a screen reader says.
    pub(super) label: String,
    pub(super) main: bool,
    pub(super) answer: Answer,
}

pub(super) struct Question {
    pub(super) words: String,
    pub(super) state: PromptState,
    pub(super) choices: Vec<Choice>,
}

impl Question {
    pub(super) fn pending(&self) -> bool {
        self.state == PromptState::Pending
    }

    pub(super) fn failed(&self) -> bool {
        self.state == PromptState::Failed
    }
}

/// The app's name as people say it.
fn spoken(app: &'static str) -> &'static str {
    match app {
        "Microsoft Teams" => "Teams",
        "zoom.us" => "Zoom",
        app => app,
    }
}

/// The words and buttons for `prompt`.
pub(super) fn question(prompt: NubPrompt) -> Question {
    let choice = |key, text, label, main, answer| Choice {
        key,
        text,
        label,
        main,
        answer,
    };
    let (words, state, choices) = match prompt {
        NubPrompt::Offer { id, app, state, .. } => {
            let app = spoken(app);
            let words = match state {
                PromptState::Open => format!("Record this {app} call?"),
                PromptState::Pending => "Starting the recording\u{2026}".into(),
                PromptState::Failed => format!("Couldn\u{2019}t record this {app} call"),
            };
            let record = format!("Record this {app} call");
            let close = match state {
                PromptState::Failed => format!("Close the message about this {app} call"),
                _ => format!("Don\u{2019}t record this {app} call"),
            };
            let mut choices = Vec::new();
            if state != PromptState::Failed {
                let answer = Answer::Record(id);
                choices.push(choice("call-record", Some("Record"), record, true, answer));
            }
            let answer = Answer::Decline(id);
            choices.push(choice("call-close", None, close, false, answer));
            (words, state, choices)
        }
        NubPrompt::CallOver { id, app, state, .. } => {
            let app = spoken(app);
            let words = match state {
                PromptState::Open => "Call ended?",
                PromptState::Pending => "Stopping the recording\u{2026}",
                PromptState::Failed => "Couldn\u{2019}t stop the recording",
            };
            let keep = Answer::Keep(id);
            let choices = if state == PromptState::Failed {
                let close = format!("Close the message about the {app} call");
                vec![choice("call-close", None, close, false, keep)]
            } else {
                let going = format!("Keep recording the {app} call");
                let stop = format!("Stop recording the {app} call");
                vec![
                    choice("call-keep", Some("Keep recording"), going, false, keep),
                    choice("call-stop", Some("Stop"), stop, true, Answer::Stop(id)),
                ]
            };
            (words.into(), state, choices)
        }
    };
    Question {
        words,
        state,
        choices,
    }
}

/// Which of the two places asks, and the offer whose time has started.
#[derive(Default)]
pub(super) struct Place {
    pub(super) on_nub: bool,
    seen: Option<OfferId>,
}

/// The open offer that has not been on screen yet.
pub(super) fn unseen(s: &State) -> Option<OfferId> {
    match s.call_detection.prompt {
        Some(NubPrompt::Offer {
            id,
            state: PromptState::Open,
            ..
        }) if s.call_question.seen != Some(id) => Some(id),
        _ => None,
    }
}

/// The offer is on screen, in either place. The next poll sets the timer that ends it.
pub(super) fn seen(s: &mut State, id: OfferId) {
    if unseen(s) != Some(id) {
        return;
    }
    s.call_question.seen = Some(id);
    s.call_offer_shown(id, Instant::now());
    if let Some(wake) = &s.waker {
        wake();
    }
}
