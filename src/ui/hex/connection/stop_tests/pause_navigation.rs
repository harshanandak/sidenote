//! Pause keeps a meeting Paused and resumable from any page: leaving the live page
//! while recording, and coming back, never ends the meeting. Only Generate notes does,
//! and starting a new meeting generates the paused one's notes first.
use super::*;
#[cfg(windows)]
use crate::ui::live::Phase;
use crate::ui::live::{Control, MeetingState, controls, derive};
use sidenote::core::{self, meeting_parts};

const PART: &str = "100-1";
const OTHER: &str = "999-9";

fn saved() -> meeting_parts::Meeting {
    meeting_parts::read(&core::state_dir(), PART)
        .unwrap()
        .expect("saved meeting")
}

/// A recording whose part Hex already finished, so Pause and Generate can complete.
fn complete_part() {
    let folder = core::meetings_dir().join(PART);
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":100,"duration_ms":1000}"#,
    )
    .unwrap();
    std::fs::write(
        folder.join("transcript.ndjson"),
        json!({"start_ms":0,"end_ms":1000,"text":"Synthetic meeting part","source":"microphone"})
            .to_string(),
    )
    .unwrap();
}

/// The live meeting, owning the active Hex recording, with the user on another page.
fn recording_elsewhere() -> (Fixture, State) {
    let (api, mut state, _) = Fixture::start_scoped();
    attach_owned_recording(&mut state, PART);
    complete_part();
    go_elsewhere(&mut state);
    (api, state)
}

fn go_elsewhere(state: &mut State) {
    let mut tx = rune::Tx::default();
    state.select(OTHER, &mut tx);
    assert!(!state.on_live());
}

fn come_back(state: &mut State) {
    let mut tx = rune::Tx::default();
    state.select(PART, &mut tx);
    state.open_live();
}

fn pause_from_here(state: &mut State) {
    let (wire, start) = (
        recording_id(state),
        crate::ui::hex::recording_start_ms(state),
    );
    state.meeting_pause_for(Some(PART), wire, start);
    assert!(state.hex_stop_pending());
    Fixture::finish(state);
    let until = Instant::now() + Duration::from_secs(5);
    while state.hex_stop_pending() && Instant::now() < until {
        if let Ok(Event::Hex(msg)) = state.events_rx.recv_timeout(Duration::from_millis(100)) {
            state.hex_apply(msg);
        }
    }
    assert!(!state.hex_stop_pending(), "Pause never completed");
    state.hex_apply(Msg::ObservedStatus(command_status_sample(state)));
}

fn assert_paused_and_resumable(state: &State) {
    assert_eq!(saved().phase, meeting_parts::Phase::Paused);
    let view = derive(state, Some(PART));
    assert_eq!(view.state, MeetingState::Paused);
    let offered = controls(&view, None);
    assert!(
        offered.contains(&Control::Resume(PART.into())),
        "{offered:?}"
    );
    assert!(
        offered.contains(&Control::Generate(PART.into())),
        "{offered:?}"
    );
}

#[test]
fn pausing_from_another_page_leaves_the_meeting_paused_not_ended() {
    if isolated_api_test(
        "pause_navigation::pausing_from_another_page_leaves_the_meeting_paused_not_ended",
    ) {
        return;
    }
    let (api, mut state) = recording_elsewhere();
    pause_from_here(&mut state);
    api.assert_stops(1);
    assert_paused_and_resumable(&state);
}

#[test]
fn a_paused_meeting_stays_paused_across_navigation_and_resumes() {
    if isolated_api_test(
        "pause_navigation::a_paused_meeting_stays_paused_across_navigation_and_resumes",
    ) {
        return;
    }
    let (_api, mut state) = recording_elsewhere();
    pause_from_here(&mut state);
    come_back(&mut state);
    go_elsewhere(&mut state);
    come_back(&mut state);
    assert_paused_and_resumable(&state);
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.meeting_resume_for(Some(PART));
    sidenote::recorder::set_native_ready_for_tests(None);
    assert_eq!(state.hex.error, None);
    let resumed = saved();
    assert_ne!(resumed.phase, meeting_parts::Phase::Ended);
    assert!(resumed.pending_start_ms.is_some(), "Resume did not start");
}

#[test]
fn generate_notes_is_what_ends_a_paused_meeting() {
    if isolated_api_test("pause_navigation::generate_notes_is_what_ends_a_paused_meeting") {
        return;
    }
    let (_api, mut state) = recording_elsewhere();
    pause_from_here(&mut state);
    go_elsewhere(&mut state);
    assert_paused_and_resumable(&state);
    let notes_work = state.capture_live_work();
    state.meeting_generate_for(PART);
    assert!(state.pending_notes_submissions.contains_key(PART));
    assert_eq!(saved().phase, meeting_parts::Phase::Ended);
    let _submission = notes_work.try_recv().expect("notes submission");
}

#[cfg(windows)]
#[test]
fn new_meeting_generates_the_paused_meetings_notes_then_starts() {
    if isolated_api_test(
        "pause_navigation::new_meeting_generates_the_paused_meetings_notes_then_starts",
    ) {
        return;
    }
    let (_api, mut state) = recording_elsewhere();
    pause_from_here(&mut state);
    let fake = Fixture::use_fake_native(&mut state);
    assert_eq!(crate::ui::nav::start_meeting_block(&state), None);
    let notes_work = state.capture_live_work();
    state.new_meeting();
    assert!(state.pending_notes_submissions.contains_key(PART));
    assert_eq!(saved().phase, meeting_parts::Phase::Ended);
    let _submission = notes_work.try_recv().expect("notes submission");
    let started_by = Instant::now() + Duration::from_secs(5);
    while fake.starts() == 0 && Instant::now() < started_by {
        let _ = state.events_rx.recv_timeout(Duration::from_millis(100));
    }
    assert_eq!(fake.starts(), 1, "{:?}", state.hex.error);
    let live = state.live.as_ref().unwrap();
    assert_ne!(live.session.as_ref().unwrap().id, PART);
    assert_eq!(live.phase, Phase::Starting);
}

/// The built-in recorder still holds the live meeting while the user is on another
/// meeting's page: that page's controls must not swap the live session away.
#[cfg(windows)]
#[test]
fn native_recorder_keeps_its_meeting_when_another_meeting_is_selected() {
    if isolated_api_test(
        "pause_navigation::native_recorder_keeps_its_meeting_when_another_meeting_is_selected",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let fake = Fixture::use_fake_native(&mut state);
    *fake.status.lock().unwrap() = sidenote_recorder::RecorderStatus::Recording {
        id: sidenote_recorder::RecordingId::new(PART).unwrap(),
        started_at_ms: 1_700_000_000_000,
    };
    let root = core::state_dir();
    let mut live_meeting = meeting_parts::Meeting::pending(&root, 100).unwrap();
    live_meeting.pending_start_ms = None;
    live_meeting.parts.push(meeting_parts::Part {
        id: PART.into(),
        started_ms: 100,
        duration_ms: 1000,
    });
    let live_id = live_meeting.id.clone();
    let mut live = crate::ui::live::Live::scene(Phase::Recording, None);
    live.session = Some(live_meeting);
    state.live = Some(live);
    let mut other = meeting_parts::Meeting::begin(&root, "200-2", 200).unwrap();
    other.pause(&root).unwrap();
    state.selected = Some(other.id.clone());
    assert!(state.native_recording_active());
    assert!(!state.parts_select());
    assert_eq!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .map(|m| m.id.clone()),
        Some(live_id)
    );
    assert!(crate::ui::nav::start_meeting_block(&state).is_some());
}
