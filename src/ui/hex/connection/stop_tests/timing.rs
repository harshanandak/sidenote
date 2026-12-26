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
    let steps = [("idle", 0, None), ("recording", 1, None)];
    let polls = script(&api, &mut state, &steps);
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
    assert!(state.hex.start_recheck_after.is_some());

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
    assert!(!state.hex.start_recheck_after.is_some());
}

#[test]
fn retired_start_late_recording_is_not_adopted_before_idle() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let sequence = retired_start_waiting_for_reply(&mut state);
    script(&api, &mut state, &[("idle", 0, None)]);
    assert!(state.hex.start_recheck_after.is_some());
    let early_idle = command_status_sample(&state);
    let sent = early_idle.0;
    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Accepted));
    state.hex_apply(Msg::ObservedStatus(early_idle));
    assert_eq!(state.hex.last_status_request, Some(sent));
    assert!(state.hex.start_recheck_after.is_some());

    state.hex.pending_recovery_in_flight = true;
    script(&api, &mut state, &[("idle", 0, None)]);
    assert!(state.hex.start_recheck_after.is_some());
    state.hex.pending_recovery_in_flight = false;

    let polls = script(
        &api,
        &mut state,
        &[("transcribing", 0, None), ("recording", 1, None)],
    );
    assert!(state.hex_fresh_recording());
    assert!(state.hex.start_recheck_after.is_some());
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
    let steps = [
        ("recording", 1, Some(id)),
        ("recording", 1, Some(id)),
        ("recording", 2, None),
        ("stopping", 3, None),
    ];
    let mut polls = script(&api, &mut state, &steps[..2]);
    state.live.as_mut().unwrap().began -=
        crate::ui::live::START_WAIT + std::time::Duration::from_secs(1);
    polls.extend(script(&api, &mut state, &steps[2..]));
    assert_eq!(polls[2].session, Some(SessionPhase::Recording));
    let ended = polls_until(&polls, |poll| poll.session == Some(SessionPhase::Ended));
    assert_eq!(ended, Some(4));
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
    let steps = [("recording", 1, None), ("idle", 0, None)];
    let polls = script(&api, &mut state, &steps);
    assert_eq!(polls[0].live, Some(Phase::Recording));
    assert_eq!(polls[0].session, None);
    let making = polls_until(&polls, |poll| poll.live == Some(Phase::Making));
    assert_eq!(making, Some(2));
    assert_eq!(polls[1].session, None);
}

const PREVIOUS: &str = "100-1";
const NEXT: &str = "200-2";

fn part_manifest(id: &str, started_ms: i64, phase: &str) {
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        json!({"id": id, "created_at_ms": started_ms, "status": phase, "duration_ms": 1000})
            .to_string(),
    )
    .unwrap();
}

fn assert_status(poll: &Poll, label: &str, pill: &str) {
    assert_eq!(poll.status.label(), label);
    assert_eq!(poll.pill, pill);
}

fn assert_adopted(polls: &[Poll], first_recording_poll: usize) {
    assert_eq!(
        polls_until(polls, |poll| {
            poll.live == Some(Phase::Recording)
                && poll.status.label() == "Recording"
                && poll.pill.starts_with("Recording ")
        }),
        Some(first_recording_poll)
    );
}

fn save_paused(started_ms: i64) -> meeting_parts::Meeting {
    let root = core::state_dir();
    part_manifest(PREVIOUS, started_ms, "complete");
    let mut meeting = meeting_parts::Meeting::begin(&root, PREVIOUS, started_ms).unwrap();
    meeting.pause(&root).unwrap();
    meeting
}

fn restore_fixture() -> (Fixture, State) {
    let (api, mut state, _) = Fixture::start_idle();
    // The API fixture already delivered its startup status before the test writes a meeting.
    state.hex.parts_restore_checked = false;
    (api, state)
}

#[test]
fn start_after_hex_ended_meeting_adopts_next_recording_within_one_poll() {
    if is_parent() {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let started_ms = chrono::Utc::now().timestamp_millis() - 1_000;
    part_manifest(PREVIOUS, started_ms, "recording");
    script(
        &api,
        &mut state,
        &[
            ("recording", 1, Some(PREVIOUS)),
            ("recording", 1, Some(PREVIOUS)),
        ],
    );
    state.open_live();
    state.live.as_mut().unwrap().began -=
        crate::ui::live::START_WAIT + std::time::Duration::from_secs(1);
    let old_live = state.live.as_ref().unwrap().recording_id;
    let root = core::state_dir();
    let part = "300-3";
    part_manifest(NEXT, started_ms - 10_000, "complete");
    part_manifest(part, started_ms, "recording");
    let mut joined = meeting_parts::Meeting::begin(&root, NEXT, started_ms - 10_000).unwrap();
    joined.resume(&root, part, started_ms).unwrap();
    core::live::write_notes(&meeting_parts::inputs(&root).join(NEXT), "Existing draft").unwrap();
    let polls = script(
        &api,
        &mut state,
        &[("stopping", 1, None), ("recording", 1, Some(part))],
    );
    assert_eq!(polls[0].session, Some(SessionPhase::Ended));
    assert_status(&polls[0], "Ended", "Ended");
    assert_adopted(&polls, 2);
    let live = state.live.as_ref().unwrap();
    assert_ne!(live.recording_id, old_live);
    assert_eq!(live.session.as_ref().unwrap().id, NEXT);
    assert_eq!(state.live_notes.text, "Existing draft");
    let saved = meeting_parts::read(&root, PREVIOUS).unwrap().unwrap();
    assert_eq!(saved.terminal_reason, Some(TerminalReason::EndedInHex));
    api.assert_stops(0);
}

#[test]
fn start_while_meeting_paused_adopts_new_recording_within_one_poll() {
    if is_parent() {
        return;
    }
    let (api, mut state) = restore_fixture();
    let meeting = save_paused(chrono::Utc::now().timestamp_millis() - 30_000);
    let notes = "Draft from the previous meeting";
    let folder = meeting_parts::inputs(&core::state_dir()).join(&meeting.id);
    let idle = script(&api, &mut state, &[("idle", 0, None)]);
    assert_eq!(idle[0].session, Some(SessionPhase::Paused));
    assert_status(&idle[0], "Paused", "Paused");
    state.live_notes.text = notes.into();
    let old_live = state.live.as_ref().unwrap().recording_id;

    let polls = script(
        &api,
        &mut state,
        &[("recording", 30, None), ("recording", 1, None)],
    );
    assert_eq!(polls[0].session, Some(SessionPhase::Paused));
    assert_status(&polls[0], "Paused", "Paused");
    assert_adopted(&polls, 2);
    assert_ne!(state.live.as_ref().unwrap().recording_id, old_live);
    assert!(state.live.as_ref().unwrap().session.is_none());
    assert!(state.live_notes.text.is_empty());
    assert_eq!(
        fs::read_to_string(folder.join(core::live::NOTES_FILE)).unwrap(),
        notes
    );
    let saved = meeting_parts::read(&core::state_dir(), &meeting.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.phase, SessionPhase::Paused);
    assert_eq!(saved.parts.len(), 1);
    part_manifest(PREVIOUS, meeting.parts[0].started_ms, "recording");
    state.live_notes.text = "New draft".into();
    assert!(state.live_close());
    assert!(core::live::read_notes(&core::meetings_dir().join(PREVIOUS)).is_empty());
}

#[test]
fn restored_paused_meeting_does_not_hide_new_recording() {
    if is_parent() {
        return;
    }
    let (api, mut state) = restore_fixture();
    let meeting = save_paused(chrono::Utc::now().timestamp_millis() - 30_000);
    let polls = script(&api, &mut state, &[("recording", 1, None)]);
    assert_adopted(&polls, 1);
    assert!(state.on_live(), "restore should open the Live page");
    assert!(state.live.as_ref().unwrap().session.is_none());
    let saved = meeting_parts::read(&core::state_dir(), &meeting.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.phase, SessionPhase::Paused);
    assert_eq!(saved.parts.len(), 1);
    let started_ms = ui::hex::recording_start_ms(&state).unwrap();
    let id = format!("{started_ms}-1");
    part_manifest(&id, started_ms, "recording");
    meeting_parts::Meeting::begin(&core::state_dir(), &id, started_ms).unwrap();
    let audio = core::meetings_dir().join(&id).join("system.wav");
    fs::write(&audio, [0; 44]).unwrap();
    script(&api, &mut state, &[("recording", 1, None)]);
    fs::write(audio, [0; 48]).unwrap();
    script(&api, &mut state, &[("recording", 1, None)]);
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().id, id);
    finish_part_recovery(&mut state);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Recording);
    api.assert_stops(0);
}

#[test]
fn idless_unowned_recording_over_paused_meeting_saves_to_new_part() {
    if is_parent() {
        return;
    }
    let (api, mut state) = restore_fixture();
    let meeting = save_paused(chrono::Utc::now().timestamp_millis() - 30_000);
    let previous_folder = meeting_parts::inputs(&core::state_dir()).join(&meeting.id);
    let paused_draft = "Draft from the paused meeting";
    core::live::write_notes(&previous_folder, paused_draft).unwrap();
    let polls = script(&api, &mut state, &[("recording", 1, None)]);
    assert_adopted(&polls, 1);
    assert!(state.on_live());

    let started_ms = ui::hex::recording_start_ms(&state).unwrap();
    let id = format!("{started_ms}-1");
    part_manifest(&id, started_ms, "recording");
    let folder = core::meetings_dir().join(&id);
    let audio = folder.join("system.wav");
    fs::write(&audio, [0; 44]).unwrap();
    script(&api, &mut state, &[("recording", 1, None)]);
    state.live_tick();
    assert!(!state.live.as_ref().unwrap().watching_transcript());
    let draft = "Draft from the new recording";
    state.live_notes.text = draft.into();

    fs::write(audio, [0; 48]).unwrap();
    script(&api, &mut state, &[("recording", 1, None)]);
    state.live_tick();
    let live = state.live.as_ref().unwrap();
    assert!(live.session.is_none());
    assert!(live.watching_transcript());

    let work = state.capture_live_work();
    state.live_flush();
    work.try_recv().expect("new recording draft save")();
    state.live_tick();
    assert_eq!(state.live.as_ref().unwrap().saving, ui::live::Saving::Saved);
    assert_eq!(core::live::read_notes(&folder), draft);
    assert_eq!(core::live::read_notes(&previous_folder), paused_draft);
    api.assert_stops(0);
}

#[test]
fn idless_growing_part_waits_for_a_pending_start_owner() {
    if is_parent() {
        return;
    }
    let (api, mut state) = restore_fixture();
    save_paused(chrono::Utc::now().timestamp_millis() - 30_000);
    let polls = script(&api, &mut state, &[("recording", 1, None)]);
    assert_adopted(&polls, 1);
    assert!(state.on_live());
    let started_ms = ui::hex::recording_start_ms(&state).unwrap();
    let id = format!("{started_ms}-1");
    let root = core::state_dir();
    meeting_parts::Meeting::pending(&root, started_ms).unwrap();
    part_manifest(&id, started_ms, "recording");
    let audio = core::meetings_dir().join(&id).join("system.wav");
    fs::write(&audio, [0; 44]).unwrap();
    script(&api, &mut state, &[("recording", 1, None)]);
    fs::write(audio, [0; 48]).unwrap();
    script(&api, &mut state, &[("recording", 1, None)]);

    state.live_tick();
    assert!(!state.live.as_ref().unwrap().watching_transcript());
    assert!(meeting_parts::owner(&root, &id).unwrap().is_none());
}

#[test]
fn adopts_at_the_exclusive_recovery_boundary() {
    if is_parent() {
        return;
    }
    let (_api, mut state) = restore_fixture();
    let previous_ms = chrono::Utc::now().timestamp_millis() - 10_000;
    save_paused(previous_ms);
    part_manifest(&format!("{previous_ms}-1"), previous_ms, "recording");
    let start = previous_ms + core::live::RECOVERY_START_TOLERANCE_MS as i64;
    let id = format!("{start}-1");
    part_manifest(&id, start, "recording");
    let mut status = ui::ask_switch_tests::hex_engine_recording();
    let recording = status.recording.as_mut().unwrap();
    recording.id = None;
    recording.since = Some(std::time::UNIX_EPOCH + Duration::from_millis(start as u64));
    state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(status))));
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Recording);
    let recovered = core::live::recovery_part(&core::meetings_dir(), start).unwrap();
    assert_eq!(recovered.0, id);
}

#[test]
fn restored_recording_part_still_recovers_by_audio_growth() {
    if is_parent() {
        return;
    }
    let (api, mut state) = restore_fixture();
    let started_ms = chrono::Utc::now().timestamp_millis() - 10_000;
    let id = format!("{started_ms}-1");
    part_manifest(&id, started_ms, "recording");
    let root = core::state_dir();
    let meeting = meeting_parts::Meeting::begin(&root, &id, started_ms).unwrap();
    let audio = core::meetings_dir().join(&id).join("system.wav");
    fs::write(&audio, [0; 44]).unwrap();
    let first = script(&api, &mut state, &[("recording", 10, None)]);
    assert_eq!(first[0].session, Some(SessionPhase::Paused));
    assert_status(&first[0], "Paused", "Paused");
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().id, meeting.id);
    let old_live = live.recording_id;
    fs::write(&audio, [0; 48]).unwrap();
    script(&api, &mut state, &[("recording", 10, None)]);
    finish_part_recovery(&mut state);

    let live = state.live.as_ref().unwrap();
    assert_eq!(live.recording_id, old_live);
    assert_eq!(live.phase, Phase::Recording);
    assert_eq!(live.session.as_ref().unwrap().id, meeting.id);
    assert_eq!(
        RecordingStatus::for_live(&state, Some(live)).label(),
        "Recording"
    );
    assert!(ui::nav::recording_words(&state, false).starts_with("Recording "));
    assert_eq!(
        meeting_parts::read(&root, &meeting.id)
            .unwrap()
            .unwrap()
            .phase,
        SessionPhase::Recording
    );
    api.assert_stops(0);
}

#[test]
fn pending_resume_is_not_taken_by_a_new_live() {
    if is_parent() {
        return;
    }
    let (api, mut state) = restore_fixture();
    let since = chrono::Utc::now().timestamp_millis();
    let mut meeting = save_paused(since - 30_000);
    meeting.pending_start_ms = Some(since);
    meeting.save(&core::state_dir()).unwrap();
    let polls = script(
        &api,
        &mut state,
        &[("recording", 1, None), ("recording", 1, Some(NEXT))],
    );
    for poll in &polls {
        assert_eq!(poll.live, Some(Phase::Paused));
        assert_eq!(poll.session, Some(SessionPhase::Paused));
        assert_status(poll, "Paused", "Paused");
    }
    let live = state.live.as_ref().unwrap().session.as_ref().unwrap();
    assert_eq!(live.id, meeting.id);
    assert_eq!(live.pending_start_ms, Some(since));
    assert_eq!(live.parts.len(), 1);
    api.assert_stops(0);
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
            "version": sidenote::hex_engine::PROTOCOL, "status": "status", "app_version": "test", "model": {},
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
        .skip_while(|line| line.starts_with("ui ") && line.contains(" shown=none live=none "))
        .collect();
    assert_eq!(timing.len(), 6, "{timing:#?}");
    for (line, pattern) in timing.iter().zip([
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
    let recording = times.captures(timing[2]).unwrap();
    let stop = times.captures(timing[3]).unwrap();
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
