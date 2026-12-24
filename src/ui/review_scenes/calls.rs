//! The questions about calls, and the settings that turn them on, for an invented Teams call.
//! The questions come from the detection rules fed with made-up scans: no scanner starts and no
//! sound is read.
use super::Scene;
use crate::ui::{
    ALL_AGENTS, State,
    call_detection::{NubPrompt, PromptState},
    call_question,
    hex::{self, settings},
    scene_agents, scene_live_dock,
};
use sidenote_recorder::{
    RecordingId,
    call_apps::CallApp,
    detection::{CallDetector, CallEnd, Change, EndChange, Sighting},
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("call-question-offer", |s| {
        hex::scene(s, false);
        scene_agents(s, ALL_AGENTS);
        s.go_home();
        ask(s, offer(PromptState::Open));
    }),
    ("call-question-ended", |s| {
        scene_live_dock(s, "recording", false);
        ask(s, call_over(PromptState::Open));
    }),
    ("recording-new-switches", |s| {
        settings::scene(s, "settings-recording");
        s.config.offer_to_record_calls = true;
        s.config.ask_to_stop_when_call_ends = true;
    }),
];

fn ask(s: &mut State, prompt: NubPrompt) {
    s.call_question.scene = true;
    s.call_detection.prompt = Some(prompt);
    if let Some(id) = call_question::unseen(s) {
        call_question::seen(s, id);
    }
}

fn teams() -> CallApp {
    CallApp::from_executable("ms-teams.exe").expect("Teams is a known call app")
}

/// "Record this Teams call?", after Teams has held the microphone for a few seconds.
pub(in crate::ui) fn offer(state: PromptState) -> NubPrompt {
    let (begun, mut calls) = (Instant::now(), CallDetector::default());
    let asked = (0..10).find_map(|second| {
        let now = begun + Duration::from_secs(second);
        calls.observe(now, Some(&[teams()]), &BTreeMap::new())
    });
    let Some(Change::Offer { id, call, app }) = asked else {
        panic!("Teams was not offered");
    };
    NubPrompt::Offer {
        id,
        call,
        app: app.name(),
        state,
    }
}

/// "Call ended?", after Teams has been silent for long enough in a recorded call.
pub(in crate::ui) fn call_over(state: PromptState) -> NubPrompt {
    let (NubPrompt::Offer { call, app, .. } | NubPrompt::CallOver { call, app, .. }) =
        offer(PromptState::Open);
    let recording = RecordingId::new("1765262400000-7").expect("a valid recording ID");
    let (begun, mut end) = (Instant::now(), CallEnd::new(recording, teams()));
    end.observe(begun, Some(Sighting::OnMicrophone));
    let asked = (1..60).find_map(|second| {
        let now = begun + Duration::from_secs(second);
        end.observe(now, Some(Sighting::Absent))
    });
    let Some(EndChange::Ask { id }) = asked else {
        panic!("The end of the call was not asked about");
    };
    NubPrompt::CallOver {
        id,
        call,
        app,
        state,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::ui::{isolated_process, poll, spec, theme, view};
    use rune::{ElementInfo, Env, Runtime, text::TextSystem};
    use std::path::Path;

    pub(in crate::ui::review_scenes) fn seed(state: &Path) {
        let fixture = include_str!("../../../tools/ui-fixtures/hex.json");
        std::fs::write(state.join("hex-fixture.json"), fixture).unwrap();
    }

    /// The named scene after a poll, as the picture tool draws it.
    pub(in crate::ui::review_scenes) fn drawn(name: &str, dark: bool) -> Vec<ElementInfo> {
        let mut scenes = spec().scenes.iter();
        let found = scenes.find(|(known, _)| *known == name);
        let (_, scene) = found.unwrap_or_else(|| panic!("{name} is not registered"));
        let mut s = State::new();
        scene(&mut s);
        let mut rt = Runtime::with_text(
            s,
            view,
            (1280.0, 1200.0),
            Env::new(dark, 1.0),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        rt.update_if(|s, tx| {
            let changed = poll(s, 0.0, tx);
            assert!(s.call_detection.scanner.is_none());
            changed
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.duplicate_keys().is_empty(), "{name}");
        let elements = rt.elements().into_iter();
        elements.filter(|element| !element.exiting).collect()
    }

    fn count(elements: &[ElementInfo], words: &str) -> usize {
        let shown = elements.iter();
        shown
            .filter(|element| element.text.as_deref() == Some(words))
            .count()
    }

    #[test]
    fn new_screen_scenes_are_registered_and_draw() {
        const TEST: &str =
            "ui::review_scenes::calls::tests::new_screen_scenes_are_registered_and_draw";
        if isolated_process::run("SIDENOTE_NEW_SCREEN_SCENES_TEST", TEST, seed) {
            return;
        }
        for (name, keys) in [
            ("nub-states", ["meeting-nub", "meeting-nub-menu"]),
            ("nub-questions", ["meeting-nub", "call-question"]),
            ("call-question-offer", ["call-question-bar", "call-record"]),
            ("call-question-ended", ["call-question-bar", "call-stop"]),
            (
                "recording-new-switches",
                ["call-end-toggle", "live-transcript-agents-toggle"],
            ),
        ] {
            for dark in [true, false] {
                let elements = drawn(name, dark);
                for key in keys {
                    let mut shown = elements.iter();
                    assert!(
                        shown.any(|element| element.key.as_deref() == Some(key)),
                        "{name} has no {key}, dark={dark}"
                    );
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn nub_sheets_show_every_state() {
        const TEST: &str = "ui::review_scenes::calls::tests::nub_sheets_show_every_state";
        if isolated_process::run("SIDENOTE_NUB_SHEETS_TEST", TEST, seed) {
            return;
        }
        let states = drawn("nub-states", true);
        for words in [
            "Mic is silent",
            "Screen 0:42",
            "Saving\u{2026}",
            "Highlighted",
            "Couldn\u{2019}t pause",
            "Couldn\u{2019}t pause. Try again.",
            "Ask live",
            "Share live with an agent",
        ] {
            assert_eq!(count(&states, words), 1, "{words}");
        }
        for label in ["Recording, 12:34", "Paused, 12:34", "Meeting controls"] {
            let mut shown = states.iter();
            assert!(
                shown.any(|element| element.label.as_deref() == Some(label)),
                "{label}"
            );
        }
        let questions = drawn("nub-questions", true);
        for (words, times) in [
            ("Record this Teams call?", 2),
            ("Starting the recording\u{2026}", 2),
            ("Couldn\u{2019}t record this Teams call", 2),
            ("Call ended?", 1),
        ] {
            assert_eq!(count(&questions, words), times, "{words}");
        }
        isolated_process::acknowledge_pass();
    }
}
