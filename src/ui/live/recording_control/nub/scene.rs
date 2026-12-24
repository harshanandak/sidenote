//! Picture sheets of the nub in each of its states, drawn by its own view from invented data.
//! They are drawn inert, because a press here would look for the nub's state in the app's window.
use super::{Act, Face, MarkScreen, NubPrompt, PathBuf, RecordingStatus, Space, State, bar::view};
use crate::ui::{
    call_detection::PromptState,
    review_scenes::{Scene, calls, kit},
    roles,
    theme::Palette,
};
use rune::{Cx, El, col, row};

type Sample = (&'static str, super::Nub);

const CELL: f32 = 380.0;

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("nub-states", |s| kit::scene(s, kit::Gallery::Nub(states))),
    ("nub-questions", |s| {
        kit::scene(s, kit::Gallery::Nub(questions));
    }),
];

/// The nub of an invented meeting. It has no file for its spot, so it rests on the right.
fn nub(s: &State, status: RecordingStatus, change: impl FnOnce(&mut super::Nub)) -> super::Nub {
    let face = Face {
        meeting: Some("nub-scene".into()),
        status,
        time: "12:34".into(),
        mark: Some(MarkScreen::Start),
        alone: false,
        shared: true,
        ..Face::alone(s)
    };
    let mut nub = super::Nub::new(face, PathBuf::new());
    change(&mut nub);
    nub
}

fn states(s: &State, cx: &Cx<State>, p: Palette) -> El {
    let recording = |change: fn(&mut super::Nub)| nub(s, RecordingStatus::Recording, change);
    let paused = nub(s, RecordingStatus::Paused, |_| {});
    let samples = vec![
        ("Resting while recording", recording(|_| {})),
        ("Resting while paused", paused),
        ("Pointer on it", recording(|nub| nub.inside = true)),
        (
            "Nothing heard from the microphone",
            recording(|nub| nub.face.silent = true),
        ),
        (
            "Marking the screen",
            recording(|nub| nub.face.mark = Some(MarkScreen::Recording("0:42".into()))),
        ),
        (
            "After marking the screen",
            recording(|nub| nub.face.mark = Some(MarkScreen::Finishing)),
        ),
        ("After Highlight", recording(|nub| nub.done("Highlighted"))),
        (
            "After Pause failed",
            recording(|nub| nub.fail(Act::Pause, None)),
        ),
        (
            "After Pause failed, pointer on it",
            recording(|nub| {
                nub.inside = true;
                nub.fail(Act::Pause, None);
            }),
        ),
        (
            "More pressed",
            recording(|nub| {
                nub.inside = true;
                nub.menu = true;
            }),
        ),
    ];
    sheet("Meeting nub", samples, cx, p)
}

fn questions(s: &State, cx: &Cx<State>, p: Palette) -> El {
    let alone = |state| {
        let face = Face {
            question: Some(calls::offer(state)),
            ..Face::alone(s)
        };
        super::Nub::new(face, PathBuf::new())
    };
    let during = |status, prompt: NubPrompt| nub(s, status, |nub| nub.face.question = Some(prompt));
    let paused = |state| during(RecordingStatus::Paused, calls::offer(state));
    let over = calls::call_over(PromptState::Open);
    let samples = vec![
        ("A call, no meeting", alone(PromptState::Open)),
        ("A call, meeting paused", paused(PromptState::Open)),
        ("Waiting, no meeting", alone(PromptState::Pending)),
        ("Waiting, meeting paused", paused(PromptState::Pending)),
        ("Failed, no meeting", alone(PromptState::Failed)),
        ("Failed, meeting paused", paused(PromptState::Failed)),
        (
            "The recorded call went quiet",
            during(RecordingStatus::Recording, over),
        ),
    ];
    sheet("Meeting nub questions", samples, cx, p)
}

fn sheet(title: &str, samples: Vec<Sample>, cx: &Cx<State>, p: Palette) -> El {
    let cells = samples.into_iter().map(|(caption, nub)| {
        let drawn = view(&nub, &mut cx.retype());
        col()
            .w(CELL)
            .shrink()
            .gap(Space::X8)
            .child(roles::NAV.wrap(caption, p.soft))
            .child(row().items_start().child(drawn.inert()))
    });
    let cells = row().w_full().flex_wrap().gap(Space::X26).children(cells);
    kit::page(title, cells, p)
}
