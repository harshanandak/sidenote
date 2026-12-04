use super::*;
use crate::ui::{
    self,
    live::{Phase, RecordingStatus},
};
use sidenote::core::{
    self,
    meeting_parts::{self, Phase as SessionPhase, TerminalReason},
};
use std::fs;

struct Poll {
    pill: String,
    status: RecordingStatus,
    live: Option<Phase>,
    session: Option<SessionPhase>,
}

fn is_parent() -> bool {
    let thread = thread::current();
    isolated_api_test(thread.name().unwrap().split_once("stop_tests::").unwrap().1)
}

fn script(
    api: &Fixture,
    state: &mut State,
    steps: &[(&'static str, u64, Option<&'static str>)],
) -> Vec<Poll> {
    steps
        .iter()
        .map(|&(phase, elapsed_s, id)| {
            {
                let mut data = api.data.lock().unwrap();
                data.meeting_state = Some(phase);
                data.elapsed_seconds = elapsed_s;
                data.id = id;
                data.omit_id = id.is_none();
            }
            let sample = sample_status(|| state.hex.engine.status());
            assert!(sample.1.is_ok(), "scripted Hex status failed");
            state.hex_apply(Msg::ObservedStatus(sample));
            let live = state.live.as_ref();
            Poll {
                pill: ui::nav::recording_words(state, false),
                status: RecordingStatus::for_live(state, live),
                live: live.map(|live| live.phase),
                session: live.and_then(|live| live.session.as_ref()).map(|m| m.phase),
            }
        })
        .collect()
}

// Step 1 is the first delivered sample.
fn polls_until(polls: &[Poll], pred: impl FnMut(&Poll) -> bool) -> Option<usize> {
    polls.iter().position(pred).map(|index| index + 1)
}

#[test]
fn hex_started_recording_shows_recording_on_first_sample() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let polls = script(
        &api,
        &mut state,
        &[("idle", 0, None), ("recording", 1, None)],
    );
    assert_eq!(
        polls_until(&polls, |poll| {
            poll.live == Some(Phase::Recording)
                && poll.status == RecordingStatus::Recording
                && poll.pill.starts_with("Recording ")
        }),
        Some(2)
    );
}

fn retired_start_waiting_for_reply(state: &mut State) -> u64 {
    let sequence = 1;
    state.hex.start_command = Some(StartCommand {
        sequence,
        action: None,
        recording: None,
        meeting: None,
        retired: true,
    });
    state.hex_retire_start(START_CONFIRMATION_MISSING);
    sequence
}

#[test]
fn retired_start_does_not_block_next_recording_after_idle() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let sequence = retired_start_waiting_for_reply(&mut state);
    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));
    assert!(state.hex.start_command.is_none());
    assert!(state.hex_start_needs_recheck());

    let polls = script(
        &api,
        &mut state,
        &[("idle", 0, None), ("recording", 1, None)],
    );
    assert_eq!(
        polls_until(&polls, |poll| {
            poll.live == Some(Phase::Recording)
                && poll.status == RecordingStatus::Recording
                && poll.pill.starts_with("Recording ")
        }),
        Some(2)
    );
    assert!(!state.hex_start_needs_recheck());
}

#[test]
fn retired_start_late_recording_is_not_adopted_before_idle() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let sequence = retired_start_waiting_for_reply(&mut state);
    script(&api, &mut state, &[("idle", 0, None)]);
    assert!(state.hex_start_needs_recheck());
    let early_idle = command_status_sample(&state);
    let sent = early_idle.0;
    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Accepted));
    state.hex_apply(Msg::ObservedStatus(early_idle));
    assert_eq!(state.hex.last_status_request, Some(sent));
    assert!(state.hex_start_needs_recheck());

    state.hex.pending_recovery_in_flight = true;
    script(&api, &mut state, &[("idle", 0, None)]);
    assert!(state.hex_start_needs_recheck());
    state.hex.pending_recovery_in_flight = false;

    let polls = script(
        &api,
        &mut state,
        &[("transcribing", 0, None), ("recording", 1, None)],
    );
    assert!(state.hex_fresh_recording());
    assert!(state.hex_start_needs_recheck());
    assert!(polls.iter().all(|poll| poll.live.is_none()));
}

#[test]
fn hex_stop_ends_owned_part_on_first_stopping_sample() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let id = "100-1";
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        json!({
            "status": "recording",
            "created_at_ms": chrono::Utc::now().timestamp_millis() - 1000,
            "duration_ms": 1000,
        })
        .to_string(),
    )
    .unwrap();
    let polls = script(
        &api,
        &mut state,
        &[
            ("recording", 1, Some(id)),
            ("recording", 1, Some(id)),
            ("recording", 2, None),
            ("stopping", 3, None),
        ],
    );
    assert_eq!(polls[2].session, Some(SessionPhase::Recording));
    assert_eq!(
        polls_until(&polls, |poll| poll.session == Some(SessionPhase::Ended)),
        Some(4)
    );
    assert_eq!(polls[3].live, Some(Phase::Paused));
    let saved = meeting_parts::read(&core::state_dir(), id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.terminal_reason, Some(TerminalReason::EndedInHex));
    api.assert_stops(0);
}

#[test]
fn sessionless_live_reaches_making_on_first_idle_sample() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let polls = script(
        &api,
        &mut state,
        &[("recording", 1, None), ("idle", 0, None)],
    );
    assert_eq!(polls[0].live, Some(Phase::Recording));
    assert_eq!(polls[0].session, None);
    assert_eq!(
        polls_until(&polls, |poll| poll.live == Some(Phase::Making)),
        Some(2)
    );
    assert_eq!(polls[1].session, None);
}

#[test]
fn timing_lines_carry_no_title_id_or_path() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let title = "Synthetic private meeting title";
    let id = "1781111111111-123";
    let path = "/synthetic/private/meeting";
    let mut sent = Instant::now() - Duration::from_millis(600);
    let mut deliver = |state: &mut State, phase: &str, elapsed_s, id| {
        api.data.lock().unwrap().status_reply = Some(json!({
            "version": 6, "status": "status", "app_version": "test", "model": {},
            "meeting": {"state": phase, "elapsed_seconds": elapsed_s, "id": id, "title": title, "path": path},
        }));
        sent += Duration::from_millis(100);
        let sample = (sent, state.hex.engine.status());
        assert!(sample.1.is_ok(), "scripted Hex status failed");
        let message = if elapsed_s == 15 {
            Msg::SettingsStatus(sample)
        } else {
            Msg::ObservedStatus(sample)
        };
        state.events_tx.send(Event::Hex(message)).unwrap();
        ui::apply_pending(state, false, &mut Tx::default());
    };
    deliver(&mut state, "recording", 12, Some(id));
    state.live_open = true;
    deliver(&mut state, "recording", 13, Some(id));
    deliver(&mut state, "recording", 14, None);
    deliver(&mut state, "recording", 15, None);
    deliver(&mut state, "stopping", 16, None);
    deliver(&mut state, path, 17, Some(id));

    let log_path = core::log_path();
    assert!(log_path.starts_with(std::env::var_os("SIDENOTE_DATA_DIR").unwrap()));
    let log = fs::read_to_string(log_path).unwrap();
    let timing: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once(" listener: timing "))
        .map(|(_, line)| line)
        .collect();
    assert_eq!(timing.len(), 7, "{timing:#?}");
    for (line, pattern) in timing.iter().zip([
        r"^ui at_ms=\d+ mono_ms=\d+ shown=none live=none session=none visible=true$",
        r"^hex at_ms=\d+ mono_ms=\d+ sent_ms=-?\d+ state=recording has_id=true elapsed_s=12 visible=true prev_sent_ms=none prev_state=none$",
        r"^ui at_ms=\d+ mono_ms=\d+ shown=Recording live=Recording session=none visible=true$",
        r"^hex at_ms=\d+ mono_ms=\d+ sent_ms=-?\d+ state=recording has_id=false elapsed_s=14 visible=true prev_sent_ms=-?\d+ prev_state=recording$",
        r"^hex at_ms=\d+ mono_ms=\d+ sent_ms=-?\d+ state=stopping has_id=false elapsed_s=0 visible=true prev_sent_ms=-?\d+ prev_state=recording$",
        r"^ui at_ms=\d+ mono_ms=\d+ shown=Stopped live=Making session=none visible=true$",
        r"^hex at_ms=\d+ mono_ms=\d+ sent_ms=-?\d+ state=unknown has_id=false elapsed_s=0 visible=true prev_sent_ms=-?\d+ prev_state=stopping$",
    ]) {
        assert!(regex::Regex::new(pattern).unwrap().is_match(line), "{line}");
        assert!(
            !line.contains(title) && !line.contains(id) && !line.contains(path),
            "{line}"
        );
    }
    let times =
        regex::Regex::new(r" sent_ms=(\S+) .* prev_sent_ms=(\S+) prev_state=recording$").unwrap();
    let recording = times.captures(timing[3]).unwrap();
    let stop = times.captures(timing[4]).unwrap();
    let prev_sent_ms: i64 = stop[2].parse().unwrap();
    assert_eq!(prev_sent_ms, recording[1].parse::<i64>().unwrap() + 100);
    assert!(
        recording[1].parse::<i64>().unwrap() < prev_sent_ms
            && prev_sent_ms < stop[1].parse().unwrap(),
        "the stop line must bracket the change using the intervening recording sample"
    );
}

#[test]
fn timing_ui_follows_controls_without_status_events() {
    if is_parent() {
        return;
    }
    let mut state = State::new();
    state.hex.status = Some(Ok(ui::ask_switch_tests::hex_engine_recording()));
    let mut live = ui::live::Live::scene(Phase::Recording, None);
    live.session = Some(meeting_parts::Meeting {
        phase: SessionPhase::Recording,
        parts: vec![meeting_parts::Part {
            id: "100-1".into(),
            started_ms: 0,
            duration_ms: 1000,
        }],
        ..Default::default()
    });
    state.live = Some(live);
    state.live_open = true;
    ui::poll(&mut state, 0.0, &mut Tx::default());
    state.live.as_mut().unwrap().session.as_mut().unwrap().phase = SessionPhase::Ended;
    ui::poll(&mut state, 0.0, &mut Tx::default());
    state.hex.status = None;
    state.live.as_mut().unwrap().start_failed = true;
    ui::poll(&mut state, 0.0, &mut Tx::default());
    let log = fs::read_to_string(core::log_path()).unwrap();
    assert!(log.contains("shown=Unknown live=Recording session=Recording"));
    assert!(log.contains("shown=Recording live=Recording session=Ended"));
    assert!(log.contains("shown=StartFailed live=Recording session=Ended"));
}
