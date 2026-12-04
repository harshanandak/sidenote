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
                status: RecordingStatus::for_phase(state, live.map(|live| live.phase)),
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
    let deliver = |state: &mut State, phase: &str, elapsed_s, id| {
        api.data.lock().unwrap().status_reply = Some(json!({
            "version": 6, "status": "status", "app_version": "test", "model": {},
            "meeting": {"state": phase, "elapsed_seconds": elapsed_s, "id": id, "title": title, "path": path},
        }));
        let sample = sample_status(|| state.hex.engine.status());
        assert!(sample.1.is_ok(), "scripted Hex status failed");
        state
            .events_tx
            .send(Event::Hex(Msg::ObservedStatus(sample)))
            .unwrap();
        ui::apply_pending(state, false, &mut Tx::default());
    };
    deliver(&mut state, "recording", 12, Some(id));
    deliver(&mut state, "recording", 13, Some(id));
    deliver(&mut state, "recording", 14, None);
    deliver(&mut state, path, 15, Some(id));

    let log_path = core::log_path();
    assert!(log_path.starts_with(std::env::var_os("SIDENOTE_DATA_DIR").unwrap()));
    let log = fs::read_to_string(log_path).unwrap();
    let timing: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once(" listener: timing "))
        .map(|(_, line)| line)
        .collect();
    assert_eq!(timing.len(), 5);
    for (line, pattern) in timing.iter().zip([
        r"^hex at_ms=\d+ sent_ms=\d+ state=recording has_id=true elapsed_s=12 visible=true$",
        r"^ui at_ms=\d+ shown=Recording live=Recording session=none visible=true$",
        r"^hex at_ms=\d+ sent_ms=\d+ state=recording has_id=false elapsed_s=14 visible=true$",
        r"^hex at_ms=\d+ sent_ms=\d+ state=unknown has_id=false elapsed_s=0 visible=true$",
        r"^ui at_ms=\d+ shown=Making live=Making session=none visible=true$",
    ]) {
        assert!(regex::Regex::new(pattern).unwrap().is_match(line), "{line}");
        assert!(
            !line.contains(title) && !line.contains(id) && !line.contains(path),
            "{line}"
        );
    }
}
