use super::*;
use crate::ui::live::{self, Phase};

fn report(
    api: &Fixture,
    state: &mut State,
    phase: &'static str,
    id: Option<&'static str>,
) -> StatusSample {
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some(phase);
        data.id = id;
    }
    sample_status(|| state.hex.engine.status_for_command())
}

fn pending_start(state: &mut State) -> (u64, String) {
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.hex.start_command = Some(StartCommand {
        sequence: 0,
        action: None,
        recording: None,
        meeting: None,
        retired: false,
    });
    state.new_meeting();
    sidenote::recorder::set_native_ready_for_tests(None);
    let live = state.live.as_ref().expect("pending start live page");
    assert_eq!(live.phase, Phase::Starting);
    let meeting = live.session.as_ref().expect("pending start meeting");
    (live.recording_id, meeting.id.clone())
}

#[test]
fn accepted_start_does_not_count_in_flight_idle_as_terminal() {
    if isolated_api_test(
        "start_resolution::accepted_start_does_not_count_in_flight_idle_as_terminal",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let (recording, meeting) = pending_start(&mut state);
    let requested_at = Instant::now() - Duration::from_millis(1);
    state.hex.start_observation = Some(StartObservation {
        requested_at,
        recording_seen: false,
        resolved: None,
    });
    state.hex.start_command = Some(StartCommand {
        sequence: 1,
        action: None,
        recording: Some(recording),
        meeting: Some(meeting),
        retired: false,
    });
    state.hex.record_busy = true;

    let in_flight_idle = report(&api, &mut state, "idle", None);
    let idle_sent = in_flight_idle.0;
    assert!(state.hex.start_command.is_some());

    thread::sleep(Duration::from_millis(2));
    state.hex_apply(Msg::StartDone(1, StartOutcome::Accepted));
    assert!(state.hex.start_command.is_none());
    let start = state.hex.start_observation.as_ref().unwrap();
    let resolved_at = start.resolved.unwrap().0;
    assert!(idle_sent > requested_at);
    assert!(idle_sent < resolved_at);
    state.hex_apply(Msg::ObservedStatus(in_flight_idle));
    assert!(!state.hex_expire_start());

    state.live.as_mut().unwrap().began -= live::START_WAIT + Duration::from_secs(1);
    assert!(state.hex_expire_start());
    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
}
