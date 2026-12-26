use super::*;
use crate::ui::live::{Phase, RecordingStatus};
use sidenote::core::{self, meeting_parts as parts};
use std::{fs, time::SystemTime};

const ACTIVE: &str = "100000-1";
const START: i64 = 100_000;

fn restart_fixture() -> (Fixture, State) {
    let (api, mut state, _) = Fixture::start_idle();
    state.hex.parts_restore_checked = false;
    (api, state)
}

fn manifest(id: &str, at: i64, status: &str) {
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        json!({"id":id,"created_at_ms":at,"status":status}).to_string(),
    )
    .unwrap();
}

fn owned() -> parts::Meeting {
    manifest(ACTIVE, START, "recording");
    parts::Meeting::begin_from_hex(&core::state_dir(), &core::meetings_dir(), ACTIVE, START)
        .unwrap()
        .unwrap()
}

fn status(
    api: &Fixture,
    state: &mut State,
    phase: &'static str,
    id: Option<&'static str>,
    at: i64,
) {
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some(phase);
        data.id = id;
    }
    let mut reply = state.hex.engine.status_for_command().unwrap();
    if let Some(recording) = &mut reply.recording {
        recording.since = Some(SystemTime::UNIX_EPOCH + Duration::from_millis(at as u64));
    }
    state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(reply))));
    state.parts_sync();
}

fn saved(id: &str) -> parts::Meeting {
    parts::read(&core::state_dir(), id).unwrap().unwrap()
}

fn audio(size: usize) {
    fs::write(
        core::meetings_dir().join(ACTIVE).join("system.wav"),
        vec![0; size],
    )
    .unwrap();
}

fn growing_status(api: &Fixture, state: &mut State, id: Option<&'static str>, at: i64) {
    audio(44);
    status(api, state, "recording", id, at);
    audio(48);
    status(api, state, "recording", id, at);
}

fn assert_recovered(state: &mut State, id: &str) {
    finish_part_recovery(state);
    assert_recording(state, id);
}

fn assert_recording(state: &State, id: &str) {
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().id, id);
    assert_eq!(live.phase, Phase::Recording);
    assert_eq!(saved(id).phase, parts::Phase::Recording);
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn expired_start_ms() -> i64 {
    now_ms() - crate::ui::live::START_WAIT.as_millis() as i64 - 5_000
}

fn paused_meeting(id: &str, at: i64) -> parts::Meeting {
    manifest(id, at, "complete");
    let mut meeting = parts::Meeting::begin(&core::state_dir(), id, at).unwrap();
    meeting.pause(&core::state_dir()).unwrap();
    meeting
}

struct NativeStatusStub {
    status: Option<sidenote_recorder::RecorderStatus>,
    paused: bool,
}

impl sidenote_recorder::RecorderBackend for NativeStatusStub {
    fn kind(&self) -> sidenote_recorder::BackendKind {
        sidenote_recorder::BackendKind::Native
    }

    fn availability(&self) -> sidenote_recorder::Availability {
        sidenote_recorder::Availability::Ready
    }

    fn start(
        &self,
        _request: &sidenote_recorder::StartRequest,
    ) -> Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError> {
        Err(sidenote_recorder::RecorderError::Busy)
    }

    fn stop(
        &self,
        _id: &sidenote_recorder::RecordingId,
    ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError> {
        Err(sidenote_recorder::RecorderError::NotRecording)
    }

    fn is_paused(&self, _id: &sidenote_recorder::RecordingId) -> bool {
        self.paused
    }

    fn status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        self.status.clone().ok_or_else(|| {
            sidenote_recorder::RecorderError::Other("native status unavailable".into())
        })
    }

    fn levels(
        &self,
    ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
        Ok(None)
    }
}

fn native_test_id() -> sidenote_recorder::RecordingId {
    sidenote_recorder::RecordingId::new("1765262400000-7").unwrap()
}

fn native_status(
    state: &mut State,
    status: Option<sidenote_recorder::RecorderStatus>,
    paused: bool,
) {
    state.hex.native_recorder = Some(std::sync::Arc::new(NativeStatusStub { status, paused }));
    state.hex.native_live = None;
}

fn native_idle(state: &mut State) {
    native_status(state, Some(sidenote_recorder::RecorderStatus::Idle), false);
}

fn apply_status_without_recovery_trigger(state: &mut State, sample: StatusSample) {
    state.hex.pending_recovery_in_flight = true;
    state.hex_apply(Msg::ObservedStatus(sample));
    state.hex.pending_recovery_in_flight = false;
}

fn hex_not_running(state: &mut State) {
    apply_status_without_recovery_trigger(state, sample_status(|| Err(HexError::HexNotRunning)));
}

fn finish_interrupted_start_recovery(state: &mut State) {
    assert!(
        state.hex.pending_recovery_in_flight,
        "an expired restored start did not begin recovery"
    );
    finish_part_recovery(state);
}

fn finish_interrupted_start_recovery_through_tick(state: &mut State) {
    state.hex_connection_tick(&mut Tx::default());
    finish_interrupted_start_recovery(state);
}

fn clear_hex_status(state: &mut State) {
    state.hex.status = None;
    state.hex.last_status_request = None;
    state.hex.connection = Default::default();
}

fn shown_pending_start(state: &mut State, since: i64) -> parts::Meeting {
    let pending = parts::Meeting::pending(&core::state_dir(), since).unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        pending.id
    );
    pending
}

fn hidden_pending_start(state: &mut State, since: i64) -> parts::Meeting {
    let paused = paused_meeting(ACTIVE, START);
    let pending = parts::Meeting::pending(&core::state_dir(), since).unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        paused.id
    );
    assert!(
        state
            .hex
            .restored_pending_starts
            .iter()
            .any(|(id, _)| id == &pending.id)
    );
    pending
}

fn hex_failed(state: &mut State) {
    apply_status_without_recovery_trigger(
        state,
        sample_status(|| {
            Err(HexError::Failed {
                code: None,
                stderr_summary: "synthetic status failure",
            })
        }),
    );
}

fn hex_timeout(state: &mut State) {
    apply_status_without_recovery_trigger(state, sample_status(|| Err(HexError::Timeout)));
}

fn scheduled_wakes(tx: &Tx) -> Vec<f64> {
    let debug = format!("{tx:?}");
    let (_, after) = debug.split_once("wakes: [").expect("Tx debug wake list");
    let list = after.split_once(']').unwrap().0;
    if list.is_empty() {
        return Vec::new();
    }
    list.split(", ")
        .map(|wake| {
            if let Some(ms) = wake.strip_suffix("ms") {
                ms.parse::<f64>().unwrap() / 1_000.0
            } else {
                wake.strip_suffix("s").unwrap().parse().unwrap()
            }
        })
        .collect()
}

macro_rules! restart_test {
    ($name:ident, $body:block) => {
        #[test]
        fn $name() {
            if !isolated_api_test(concat!("restart::", stringify!($name))) {
                $body
            }
        }
    };
}

restart_test!(tick_n1_hex_not_running_clears_shown_start, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let pending = parts::Meeting::pending(&root, since).unwrap();
    let folder = parts::inputs(&root).join(&pending.id);
    fs::write(folder.join("notes.md"), "typed draft").unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        pending.id
    );

    assert!(state.hex.native_recorder.is_none());
    assert!(state.hex.native_live.is_none());
    hex_not_running(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    let retired = saved(&pending.id);
    assert_eq!(retired.pending_start_ms, None);
    assert_eq!(retired.phase, parts::Phase::Ended);
    assert_eq!(
        fs::read_to_string(folder.join("notes.md")).unwrap(),
        "typed draft"
    );
    assert!(!state.pending_recording_start());
});

restart_test!(tick_n1_hex_not_running_clears_hidden_start, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let paused = paused_meeting(ACTIVE, START);
    let abandoned = parts::Meeting::pending(&root, expired_start_ms()).unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        paused.id
    );
    assert!(
        state
            .hex
            .restored_pending_starts
            .iter()
            .any(|(id, _)| id == &abandoned.id)
    );

    native_idle(&mut state);
    hex_not_running(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    assert!(parts::read(&root, &abandoned.id).unwrap().is_none());
    assert_eq!(saved(&paused.id).phase, parts::Phase::Paused);
    assert!(!state.pending_recording_start());
});

restart_test!(hex_not_running_retires_a_shown_interrupted_resume, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let mut resume = paused_meeting(ACTIVE, START);
    resume.pending_start_ms = Some(since);
    resume.save(&root).unwrap();
    state.parts_sync();
    assert_eq!(
        state
            .live
            .as_ref()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .pending_start_ms,
        Some(since)
    );

    native_idle(&mut state);
    hex_not_running(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    let retired = saved(&resume.id);
    assert_eq!(retired.pending_start_ms, None);
    assert_eq!(retired.phase, parts::Phase::Paused);
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert!(!state.pending_recording_start());
});

restart_test!(hex_not_running_retires_an_unshown_interrupted_resume, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let mut older = paused_meeting("10000-2", 10_000);
    older.pending_start_ms = Some(since);
    older.save(&root).unwrap();
    let mut newer = paused_meeting("60000-3", 60_000);
    newer.pending_start_ms = Some(since + 1_000);
    newer.save(&root).unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        newer.id
    );
    assert!(
        state
            .hex
            .restored_pending_starts
            .iter()
            .any(|(id, _)| id == &older.id)
    );

    native_idle(&mut state);
    hex_not_running(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    assert_eq!(saved(&older.id).pending_start_ms, None);
    assert_eq!(saved(&older.id).phase, parts::Phase::Paused);
    assert_eq!(saved(&newer.id).pending_start_ms, None);
    assert!(!state.pending_recording_start());
});

restart_test!(tick_n5_saved_recording_is_adopted_without_hex_status, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let pending = parts::Meeting::pending(&root, since).unwrap();
    let folder = parts::inputs(&root).join(&pending.id);
    fs::write(folder.join("notes.md"), "typed draft").unwrap();
    let part_at = since + 500;
    let part = format!("{part_at}-2");
    manifest(&part, part_at, "complete");
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        pending.id
    );

    clear_hex_status(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    let adopted = saved(&pending.id);
    assert_eq!(adopted.pending_start_ms, None);
    assert_eq!(adopted.parts.len(), 1);
    assert_eq!(adopted.parts[0].id, part);
    assert_eq!(
        fs::read_to_string(folder.join("notes.md")).unwrap(),
        "typed draft"
    );
});

restart_test!(ambiguous_scan_does_not_retire_an_interrupted_start, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let pending = parts::Meeting::pending(&root, since).unwrap();
    for offset in [500, 1_000] {
        let at = since + offset;
        manifest(&format!("{at}-2"), at, "complete");
    }
    state.parts_sync();

    native_idle(&mut state);
    hex_not_running(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
});

restart_test!(tick_n1_no_status_clears_shown_start, {
    let (_api, mut state) = restart_fixture();
    let since = expired_start_ms();
    let pending = shown_pending_start(&mut state, since);
    clear_hex_status(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert!(
        parts::read(&core::state_dir(), &pending.id)
            .unwrap()
            .is_none()
    );
    assert!(!state.pending_recording_start());
    assert!(
        !state
            .hex
            .restored_pending_starts
            .contains(&(pending.id.clone(), since))
    );
});

restart_test!(tick_n1_no_status_clears_hidden_start, {
    let (_api, mut state) = restart_fixture();
    let pending = hidden_pending_start(&mut state, expired_start_ms());
    clear_hex_status(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert!(
        parts::read(&core::state_dir(), &pending.id)
            .unwrap()
            .is_none()
    );
});

restart_test!(tick_n1_timeout_clears_shown_start, {
    let (_api, mut state) = restart_fixture();
    let since = expired_start_ms();
    let pending = shown_pending_start(&mut state, since);
    hex_timeout(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert!(
        parts::read(&core::state_dir(), &pending.id)
            .unwrap()
            .is_none()
    );
    assert!(!state.pending_recording_start());
    assert!(
        !state
            .hex
            .restored_pending_starts
            .contains(&(pending.id.clone(), since))
    );
});

restart_test!(tick_n1_timeout_clears_hidden_start, {
    let (_api, mut state) = restart_fixture();
    let pending = hidden_pending_start(&mut state, expired_start_ms());
    hex_timeout(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert!(
        parts::read(&core::state_dir(), &pending.id)
            .unwrap()
            .is_none()
    );
});

restart_test!(tick_n1_failed_clears_shown_start, {
    let (_api, mut state) = restart_fixture();
    let since = expired_start_ms();
    let pending = shown_pending_start(&mut state, since);
    hex_failed(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert!(
        parts::read(&core::state_dir(), &pending.id)
            .unwrap()
            .is_none()
    );
    assert!(!state.pending_recording_start());
    assert!(
        !state
            .hex
            .restored_pending_starts
            .contains(&(pending.id.clone(), since))
    );
});

restart_test!(tick_n1_failed_clears_hidden_start, {
    let (_api, mut state) = restart_fixture();
    let pending = hidden_pending_start(&mut state, expired_start_ms());
    hex_failed(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert!(
        parts::read(&core::state_dir(), &pending.id)
            .unwrap()
            .is_none()
    );
});

restart_test!(tick_n2_young_start_waits_for_one_wake, {
    let (_api, mut state) = restart_fixture();
    let wait = crate::ui::live::START_WAIT.as_millis() as i64;
    let since = now_ms() - wait + 10_000;
    let _pending = hidden_pending_start(&mut state, since);
    clear_hex_status(&mut state);
    let mut tx = Tx::default();
    state.hex_connection_tick(&mut tx);
    assert!(
        !state.hex.pending_recovery_in_flight,
        "a young restored start began recovery before START_WAIT"
    );
    let wakes = scheduled_wakes(&tx);
    assert_eq!(
        wakes.len(),
        1,
        "a young restored start did not schedule exactly one wake"
    );
    assert!(
        wakes[0] > 0.0 && wakes[0] <= 10.0,
        "the young-start wake was {:?}, not the time left",
        wakes[0]
    );
});

restart_test!(tick_n3_ambiguous_scan_retries_once_after_thirty_seconds, {
    let (_api, mut state) = restart_fixture();
    let since = expired_start_ms();
    let pending = shown_pending_start(&mut state, since);
    for offset in [500, 1_000] {
        let at = since + offset;
        manifest(&format!("{at}-2"), at, "complete");
    }
    clear_hex_status(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);
    assert_eq!(saved(&pending.id).pending_start_ms, Some(since));

    clear_hex_status(&mut state);
    let mut tx = Tx::default();
    state.hex_connection_tick(&mut tx);
    assert!(
        !state.hex.pending_recovery_in_flight,
        "an ambiguous restored start retried before thirty seconds"
    );
    let wakes = scheduled_wakes(&tx);
    assert_eq!(
        wakes.len(),
        1,
        "the ambiguous-scan retry did not schedule exactly one wake"
    );
    assert!(
        wakes[0] > 29.0,
        "the ambiguous-scan retry wake was {:?}, not about thirty seconds",
        wakes[0]
    );

    state.hex.restored_start_retry_at = Some(Instant::now());
    state.hex_connection_tick(&mut Tx::default());
    finish_interrupted_start_recovery(&mut state);
    assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
});

restart_test!(stale_shown_start_key_is_dropped_without_retiring, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let pending = shown_pending_start(&mut state, since);
    let key = (pending.id.clone(), since);

    let mut cleared = saved(&pending.id);
    cleared.pending_start_ms = None;
    cleared.save(&root).unwrap();
    state
        .live
        .as_mut()
        .unwrap()
        .session
        .as_mut()
        .unwrap()
        .pending_start_ms = None;
    state.parts_sync();
    assert!(state.hex.restored_pending_starts.contains(&key));

    clear_hex_status(&mut state);
    finish_interrupted_start_recovery_through_tick(&mut state);

    assert!(!state.hex.restored_pending_starts.contains(&key));
    let unchanged = saved(&pending.id);
    assert_eq!(unchanged.pending_start_ms, None);
    assert!(unchanged.parts.is_empty());
    assert_eq!(unchanged.phase, parts::Phase::Paused);
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        pending.id
    );
    clear_hex_status(&mut state);
    let mut tx = Tx::default();
    state.hex_connection_tick(&mut tx);
    assert!(
        scheduled_wakes(&tx).is_empty(),
        "a dropped stale start key still scheduled a wake"
    );
});

restart_test!(
    tick_n4_hex_live_recording_blocks_interrupted_start_recovery,
    {
        let (api, mut state) = restart_fixture();
        let since = expired_start_ms();
        let pending = shown_pending_start(&mut state, since);
        state.hex.pending_recovery_in_flight = true;
        status(&api, &mut state, "recording", Some("999-9"), START);
        state.hex.pending_recovery_in_flight = false;

        state.hex_connection_tick(&mut Tx::default());

        assert!(
            !state.hex.pending_recovery_in_flight,
            "recovery started while Hex positively reported a live recording"
        );
        assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
    }
);

restart_test!(
    tick_n4_hex_live_recording_blocks_hidden_interrupted_start,
    {
        let (api, mut state) = restart_fixture();
        let since = expired_start_ms();
        let pending = hidden_pending_start(&mut state, since);
        let key = (pending.id.clone(), since);
        state.hex.pending_recovery_in_flight = true;
        status(&api, &mut state, "recording", Some("999-9"), START);
        state.hex.pending_recovery_in_flight = false;

        state.hex_connection_tick(&mut Tx::default());

        assert!(
            !state.hex.pending_recovery_in_flight,
            "hidden-start recovery started while Hex positively reported a live recording"
        );
        assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
        assert!(state.hex.restored_pending_starts.contains(&key));
    }
);

restart_test!(busy_native_recorder_does_not_retire_an_interrupted_start, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let since = expired_start_ms();
    let pending = parts::Meeting::pending(&root, since).unwrap();
    state.parts_sync();
    let cases = [
        (
            sidenote_recorder::RecorderStatus::Starting(native_test_id()),
            false,
            "starting",
        ),
        (
            sidenote_recorder::RecorderStatus::Recording {
                id: native_test_id(),
                started_at_ms: 1_765_262_400_000,
            },
            false,
            "recording",
        ),
        (
            sidenote_recorder::RecorderStatus::Recording {
                id: native_test_id(),
                started_at_ms: 1_765_262_400_000,
            },
            true,
            "paused",
        ),
        (
            sidenote_recorder::RecorderStatus::Finishing(native_test_id()),
            false,
            "finishing",
        ),
    ];
    for (live, paused, name) in cases {
        native_status(&mut state, Some(live), paused);
        state.hex_connection_tick(&mut Tx::default());
        assert!(
            !state.hex.pending_recovery_in_flight,
            "recovery started while the built-in recorder was {name}"
        );
        assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
    }
});

restart_test!(
    unreadable_native_status_does_not_retire_an_interrupted_start,
    {
        let (_api, mut state) = restart_fixture();
        let root = core::state_dir();
        let since = expired_start_ms();
        let pending = parts::Meeting::pending(&root, since).unwrap();
        state.parts_sync();

        native_status(&mut state, None, false);
        state.hex_connection_tick(&mut Tx::default());

        assert!(!state.hex.pending_recovery_in_flight);
        assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
    }
);

restart_test!(
    start_waiting_for_its_reply_does_not_retire_an_interrupted_start,
    {
        let (_api, mut state) = restart_fixture();
        let root = core::state_dir();
        let since = expired_start_ms();
        let pending = parts::Meeting::pending(&root, since).unwrap();
        state.parts_sync();

        native_idle(&mut state);
        state.hex.start_observation = Some(StartObservation {
            requested_at: Instant::now(),
            recording_seen: false,
            resolved: None,
        });
        state.hex.start_command = Some(StartCommand {
            resume: false,
            sequence: 1,
            action: None,
            recording: None,
            meeting: None,
            retired: false,
        });
        state.hex.record_busy = true;
        state.hex_connection_tick(&mut Tx::default());

        assert!(!state.hex.pending_recovery_in_flight);
        assert_eq!(saved(&pending.id).pending_start_ms, Some(since));
    }
);

restart_test!(different_start_cannot_revive_a_stale_part, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    audio(44);
    for offset in [1_000, 30_000] {
        for _ in 0..2 {
            status(&api, &mut state, "recording", None, START + offset);
            assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
            let live = state.live.as_ref().unwrap();
            if offset == 1_000 {
                assert_eq!(live.phase, Phase::Paused);
                assert_eq!(live.session.as_ref().unwrap().id, meeting.id);
            } else {
                assert_eq!(live.phase, Phase::Recording);
                assert!(live.session.is_none());
            }
        }
        status(&api, &mut state, "idle", None, 0);
        assert_eq!(saved(&meeting.id).terminal_reason, None);
        assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    }
});

restart_test!(owned_audio_growth_needs_fresh_unambiguous_samples, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    let other = "101000-2";
    audio(44);
    status(&api, &mut state, "recording", None, START);
    audio(48);
    state.parts_sync();
    assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    manifest(other, START + 1_000, "complete");
    status(&api, &mut state, "recording", None, START);
    assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    fs::remove_dir_all(core::meetings_dir().join(other)).unwrap();
    audio(52);
    status(&api, &mut state, "recording", None, START);
    assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    audio(56);
    status(&api, &mut state, "recording", None, START);
    assert_recovered(&mut state, &meeting.id);
});

restart_test!(resumed_owner_replaces_the_newer_paused_fallback, {
    let (api, mut state) = restart_fixture();
    let root = core::state_dir();
    let mut owner = parts::Meeting::begin(&root, "10000-2", 10_000).unwrap();
    manifest("10000-2", 10_000, "complete");
    owner.pause(&root).unwrap();
    manifest(ACTIVE, START, "recording");
    owner.resume(&root, ACTIVE, START).unwrap();
    let mut other = parts::Meeting::begin(&root, "60000-3", 60_000).unwrap();
    manifest("60000-3", 60_000, "complete");
    other.pause(&root).unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        other.id
    );
    growing_status(&api, &mut state, None, START);
    assert_recovered(&mut state, &owner.id);
    assert_eq!(saved(&other.id).phase, parts::Phase::Paused);
});

restart_test!(wire_start_estimate_can_follow_the_manifest, {
    let (api, mut state) = restart_fixture();
    manifest(ACTIVE, START, "recording");
    let meeting = parts::Meeting::begin_from_hex(
        &core::state_dir(),
        &core::meetings_dir(),
        ACTIVE,
        START + 500,
    )
    .unwrap()
    .unwrap();
    assert_eq!(meeting.parts[0].started_ms, START + 500);
    growing_status(&api, &mut state, None, START + 500);
    assert_recovered(&mut state, &meeting.id);
});

restart_test!(owned_audio_growth_survives_whole_second_window_jitter, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    audio(44);
    status(&api, &mut state, "recording", None, START + 2_800);
    assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    audio(48);
    status(&api, &mut state, "recording", None, START + 3_200);
    assert_recovered(&mut state, &meeting.id);
    assert!(state.on_live());
    assert_eq!(
        crate::ui::nav::recording_status(&state),
        RecordingStatus::Recording
    );
});

restart_test!(idless_polls_keep_the_adopted_and_recovered_clock, {
    let (api, mut state) = restart_fixture();
    let root = core::state_dir();
    let mut meeting = parts::Meeting::begin(&root, "10000-2", 10_000).unwrap();
    manifest("10000-2", 10_000, "complete");
    meeting.parts[0].duration_ms = 724_000;
    meeting.pause(&root).unwrap();
    let active_start = i64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
        - 65_000;
    let active = format!("{active_start}-1");
    let active_origin = SystemTime::UNIX_EPOCH + Duration::from_millis(active_start as u64);
    manifest(&active, active_start, "recording");
    meeting.resume(&root, &active, active_start).unwrap();
    let id = meeting.id.clone();
    state.parts_sync();
    state.live.as_mut().unwrap().phase = Phase::Recording;
    for restart in [false, true] {
        if restart {
            state.live = None;
            state.hex.parts_restore_checked = false;
            let wav = core::meetings_dir().join(&active).join("system.wav");
            fs::write(&wav, vec![0; 44]).unwrap();
            status(&api, &mut state, "recording", None, active_start);
            fs::write(&wav, vec![0; 48]).unwrap();
            status(&api, &mut state, "recording", None, active_start);
            assert_recovered(&mut state, &id);
        }
        for elapsed in if restart { 4..6 } else { 2..4 } {
            api.data.lock().unwrap().elapsed_seconds = elapsed;
            let before_secs = SystemTime::now()
                .duration_since(active_origin)
                .unwrap()
                .as_secs();
            status(&api, &mut state, "recording", None, active_start);
            let after_secs = SystemTime::now()
                .duration_since(active_origin)
                .unwrap()
                .as_secs();
            assert!(state.on_live());
            let words = crate::ui::nav::recording_words(&state, false);
            let clock = words
                .strip_prefix("Recording ")
                .unwrap_or_else(|| panic!("expected Recording clock, got {words:?}"));
            let (mins, secs) = clock
                .split_once(':')
                .unwrap_or_else(|| panic!("expected mm:ss clock, got {words:?}"));
            let shown_secs = mins.parse::<u64>().unwrap() * 60 + secs.parse::<u64>().unwrap();
            let min_expected = 724 + before_secs;
            let max_expected = 724 + after_secs + 5;
            assert!(
                (min_expected..=max_expected).contains(&shown_secs),
                "expected clock in {min_expected}..={max_expected}s, got {words} ({shown_secs}s)"
            );
        }
    }
});

restart_test!(old_incomplete_directories_do_not_block_recovery, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    let hex = core::meetings_dir();
    fs::create_dir_all(hex.join("1000-2")).unwrap();
    fs::create_dir_all(hex.join("2000-3")).unwrap();
    fs::write(hex.join("2000-3/manifest.json"), r#"{"status":"complete"}"#).unwrap();
    growing_status(&api, &mut state, None, START);
    assert_recovered(&mut state, &meeting.id);
});

#[cfg(windows)]
#[test]
fn saved_meeting_is_readable_while_the_publisher_flushes() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::DELETE;

    let _scoped = crate::test_paths::scoped();
    let meeting = owned();
    let record = core::state_dir()
        .join("local/meeting-parts")
        .join(format!("{}.json", meeting.id));
    let _publisher = fs::OpenOptions::new()
        .access_mode(DELETE | GENERIC_WRITE)
        .open(record)
        .unwrap();
    assert_eq!(saved(&meeting.id).parts, meeting.parts);
}

restart_test!(ended_meeting_restores_an_in_flight_resume, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    manifest(ACTIVE, START, "complete");
    let root = core::state_dir();
    let mut ended = parts::end_in_hex(&root, &meeting.id, ACTIVE)
        .unwrap()
        .unwrap();
    let resumed = "160000-2";
    ended.pending_start_ms = Some(159_000);
    ended.save(&root).unwrap();
    assert_eq!(saved(&meeting.id).phase, parts::Phase::Ended);
    manifest(resumed, 160_000, "recording");
    status(&api, &mut state, "recording", Some(resumed), 160_000);
    assert_recording(&state, &meeting.id);
    let resumed = saved(&meeting.id);
    assert_eq!(resumed.parts[1].id, "160000-2");
    assert_eq!(resumed.pending_start_ms, None);
    assert_eq!(resumed.terminal_reason, None);
    api.assert_stops(0);
});

restart_test!(resume_never_takes_the_next_recording_started_in_hex, {
    let (api, mut state) = restart_fixture();
    let root = core::state_dir();
    let (running, next) = ("150000-9", "160000-9");
    let mut resume = paused_meeting(ACTIVE, START);
    let before = resume.parts.clone();
    resume.pending_start_ms = Some(159_000);
    resume.save(&root).unwrap();
    assert!(
        resume
            .record_pending_start_pid(&root, 159_000, std::process::id())
            .unwrap()
    );
    manifest(running, 150_000, "recording");
    status(&api, &mut state, "recording", Some(running), 150_000);
    manifest(running, 150_000, "complete");
    manifest(next, 160_000, "recording");
    for id in [Some(next), None] {
        status(&api, &mut state, "recording", id, 160_000);
        let waiting = saved(&resume.id);
        assert_eq!(waiting.parts, before);
        assert_eq!(waiting.pending_start_ms, Some(159_000));
        assert!(parts::owner(&root, next).unwrap().is_none());
    }

    manifest(next, 160_000, "complete");
    status(&api, &mut state, "idle", None, 0);
    finish_part_recovery(&mut state);
    let expired = saved(&resume.id);
    assert_eq!(expired.parts, before);
    assert_eq!(expired.pending_start_ms, None);
    assert!(parts::owner(&root, next).unwrap().is_none());
    assert!(!state.pending_recording_start());
    api.assert_stops(0);
});

restart_test!(fresh_idle_retires_an_unshown_interrupted_start, {
    let (api, mut state) = restart_fixture();
    let mut paused = owned();
    manifest(ACTIVE, START, "complete");
    let root = core::state_dir();
    paused.pause(&root).unwrap();
    let abandoned = parts::Meeting::pending(&root, 160_000).unwrap();
    state.parts_sync();
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        paused.id
    );
    assert_eq!(saved(&abandoned.id).pending_start_ms, Some(160_000));
    status(&api, &mut state, "unknown", None, 0);
    assert_eq!(saved(&abandoned.id).pending_start_ms, Some(160_000));
    status(&api, &mut state, "idle", None, 0);
    finish_part_recovery(&mut state);
    assert!(parts::read(&root, &abandoned.id).unwrap().is_none());
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        paused.id
    );
});

restart_test!(pending_start_recovery_does_not_read_on_the_caller, {
    let (_api, mut state) = restart_fixture();
    let pending = parts::Meeting::pending(&core::state_dir(), 160_000).unwrap();
    manifest("160500-2", 160_500, "complete");
    state.parts_sync();
    let scope = core::file_reads::Scope::begin();
    state.parts_recover_interrupted_starts(Instant::now());
    assert_eq!(scope.stats().reads, 0);
    assert_eq!(scope.stats().entries, 0);
    drop(scope);
    finish_part_recovery(&mut state);
    assert_eq!(saved(&pending.id).parts[0].id, "160500-2");
});

restart_test!(transient_status_and_an_empty_wire_id_allow_recovery, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    for phase in ["starting", "unknown"] {
        status(&api, &mut state, phase, None, START);
        assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    }
    growing_status(&api, &mut state, Some(""), START);
    assert_recovered(&mut state, &meeting.id);
});

restart_test!(retired_initial_start_releases_the_shown_session, {
    let (_api, mut state) = restart_fixture();
    let root = core::state_dir();
    let pending = parts::Meeting::pending(&root, 200_000).unwrap();
    state.parts_sync();
    let live = state.live.as_mut().unwrap();
    assert_eq!(live.session.as_ref().unwrap().id, pending.id);
    live.phase = Phase::Starting;
    assert!(state.live_install_blocker().is_some());

    manifest("200500-2", 200_500, "complete");
    manifest("201000-3", 201_000, "complete");
    assert!(!parts::held_in(&root, &core::meetings_dir(), "200500-2").unwrap());
    state.parts_sync();
    assert!(state.live.is_none());
    assert!(!state.live_open);
    assert!(!state.pending_recording_start());
    assert!(state.live_install_blocker().is_none());
    assert!(parts::read(&root, &pending.id).unwrap().is_none());
});

restart_test!(retired_resume_releases_the_shown_session, {
    let (_api, mut state) = restart_fixture();
    let meeting = owned();
    let root = core::state_dir();
    let mut resume = saved(&meeting.id);
    resume.pause(&root).unwrap();
    resume.pending_start_ms = Some(200_000);
    resume.save(&root).unwrap();
    state.parts_sync();
    assert_eq!(
        state
            .live
            .as_ref()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .pending_start_ms,
        Some(200_000)
    );
    manifest("200500-2", 200_500, "complete");
    manifest("201000-3", 201_000, "complete");
    assert!(!parts::held_in(&root, &core::meetings_dir(), "200500-2").unwrap());
    assert_eq!(saved(&meeting.id).pending_start_ms, None);

    state.parts_sync();
    let live = state.live.as_ref().unwrap();
    let shown = live.session.as_ref().unwrap();
    assert_eq!(shown.id, meeting.id);
    assert_eq!(shown.pending_start_ms, None);
    assert_eq!(live.phase, Phase::Paused);
    assert!(!state.pending_recording_start());
});

restart_test!(failed_save_keeps_both_phases_paused_and_allows_retry, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    state.parts_sync();
    let lock = core::state_dir()
        .join("local/meeting-parts")
        .join(format!("{}.lock", meeting.id));
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    growing_status(&api, &mut state, None, START);
    finish_part_recovery(&mut state);
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert_eq!(live.session.as_ref().unwrap().phase, parts::Phase::Paused);
    fs::remove_dir(lock).unwrap();
    assert_eq!(saved(&meeting.id).phase, parts::Phase::Paused);
    audio(52);
    status(&api, &mut state, "recording", None, START);
    assert_recovered(&mut state, &meeting.id);
});

restart_test!(recording_recovery_runs_off_the_status_thread, {
    let (api, mut state) = restart_fixture();
    let meeting = owned();
    growing_status(&api, &mut state, None, START);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
    assert_recovered(&mut state, &meeting.id);
});

fn killed_part() -> std::path::PathBuf {
    const NO_SUCH_PROCESS: u32 = 2_000_000_000;
    let id = &format!("100000-{NO_SUCH_PROCESS}");
    let folder = core::meetings_dir().join(id);
    fs::create_dir_all(&folder).unwrap();
    let track = |file| json!({"file":file,"sample_rate":null,"samples":0,"dropped_packets":0});
    fs::write(
        folder.join("manifest.json"),
        json!({
            "schema_version":1,"id":id,"title":"Invented","status":"recording",
            "created_at_ms":START,"ended_at_ms":null,"duration_ms":null,
            "system":track("system.wav"),"microphone":track("microphone.wav"),
        })
        .to_string(),
    )
    .unwrap();
    for (name, seconds) in [("system.wav", 3), ("microphone.wav", 2)] {
        let path = folder.join(name);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..seconds * 16_000 {
            wav.write_sample(7000_i16).unwrap();
        }
        wav.finalize().unwrap();
        let mut unfinalised = fs::read(&path).unwrap();
        unfinalised[4..8].fill(0);
        unfinalised[40..44].fill(0);
        fs::write(&path, unfinalised).unwrap();
    }
    let mut live = concat!(
        r#"{"source":"system","start_ms":0,"end_ms":900,"text":"Invented words"}"#,
        "\n",
        r#"{"source":"system","start_ms":900,"end_ms":990,"text":"é"#,
    )
    .as_bytes()
    .to_vec();
    live.pop();
    fs::write(folder.join("transcript.rolling.ndjson"), live).unwrap();
    parts::Meeting::begin(&core::state_dir(), id, START).unwrap();

    folder
}

restart_test!(startup_audio_precedes_live_repair, {
    let _scoped = crate::test_paths::scoped();
    use sidenote_recorder::{Chunk, LanguageHint, TranscribeError, Transcriber, Transcript};
    struct Speech;
    impl Transcriber for Speech {
        fn id(&self) -> &str {
            "fake"
        }
        fn supports(&self, _: &str) -> bool {
            true
        }
        fn transcribe(
            &mut self,
            _: &Chunk<'_>,
            _: &LanguageHint,
        ) -> Result<Transcript, TranscribeError> {
            Ok(Transcript {
                text: "Full saved speech".into(),
                ..Transcript::default()
            })
        }
    }
    let (_api, mut state) = restart_fixture();
    let folder = killed_part();
    let pass = sidenote::recorder::RecoveryPass::begin();
    state.live_sync();
    assert!(!folder.join("transcript.ndjson").exists());
    sidenote_recorder::session::recovery::recover(
        &core::meetings_dir(),
        || Ok(Box::new(Speech)),
        |_| {},
    );
    let recovered = |state: &State| {
        state
            .events_rx
            .try_iter()
            .find(|event| matches!(event, crate::ui::Event::RecordingsRecovered))
    };
    assert!(recovered(&state).is_none());
    drop(pass);
    let event = recovered(&state).expect("the end of recovery wakes the app");
    state.apply_event(event);
    assert!(!state.hex.repair_deferred);
    assert_eq!(
        core::retranscribe::live_only_audio(folder.file_name().unwrap().to_str().unwrap()),
        None
    );
    assert!(
        fs::read_to_string(folder.join("transcript.ndjson"))
            .unwrap()
            .contains("Full saved speech")
    );
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().parts[0].duration_ms, 3_000);
});

restart_test!(locked_part_and_failed_recovery_preserve_live_words, {
    let _scoped = crate::test_paths::scoped();
    let (_api, mut state) = restart_fixture();
    let folder = killed_part();
    let held = sidenote_recorder::folder::MeetingFolder::claim(folder.clone()).unwrap();
    let snapshot = || {
        fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| !p.ends_with("active.lock"))
            .map(|p| (p.clone(), fs::read(p).unwrap()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = snapshot();
    state.live_sync();
    assert_eq!(before, snapshot());
    drop(held);
    let fail = || {
        sidenote_recorder::session::recovery::recover(
            &core::meetings_dir(),
            || {
                Err(sidenote_recorder::backend::RecorderError::Unavailable(
                    "fake".into(),
                ))
            },
            |_| {},
        )
    };
    fail();
    state.hex.repair_deferred = true;
    state.live_sync();
    assert!(
        fs::read_to_string(folder.join("transcript.ndjson"))
            .unwrap()
            .contains("Invented words")
    );
    let m: serde_json::Value =
        serde_json::from_slice(&fs::read(folder.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["status"], "interrupted");
});

restart_test!(
    live_words_replace_a_missing_transcript_but_not_an_empty_one,
    {
        let _scoped = crate::test_paths::scoped();
        let (_api, mut state) = restart_fixture();
        let folder = killed_part();
        let path = folder.join("manifest.json");
        let mut m: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        m["status"] = json!("interrupted");
        m["sidenote_recovery_attempts"] = json!(2);
        fs::write(&path, m.to_string()).unwrap();
        let transcript = folder.join("transcript.ndjson");
        fs::write(&transcript, "").unwrap();
        state.live_sync();
        assert_eq!(fs::read_to_string(&transcript).unwrap(), "");
        fs::remove_file(&transcript).unwrap();
        state.hex.repair_deferred = true;
        state.live_sync();
        let words = fs::read_to_string(&transcript).unwrap();
        assert!(words.contains("Invented words"));
    }
);

restart_test!(a_part_left_open_by_a_killed_app_closes_and_makes_notes, {
    use sidenote_recorder::folder::MeetingManifest;
    let (_api, mut state) = restart_fixture();
    let folder = killed_part();
    state.live_sync();
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert_eq!(live.session.as_ref().unwrap().parts[0].duration_ms, 3_000);
    let manifest: MeetingManifest =
        serde_json::from_slice(&fs::read(folder.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest.duration_ms, Some(3_000));
    assert_eq!(
        core::retranscribe::live_only_audio(&manifest.id),
        Some(true)
    );
    assert_eq!(manifest.microphone.samples, 32_000);
    let wav = hound::WavReader::open(folder.join("system.wav")).unwrap();
    assert_eq!(wav.duration(), 48_000);
    let words = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
    assert_eq!(words.lines().count(), 1);

    state.meeting_generate();
    assert_eq!(state.hex.error, None);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
});

restart_test!(
    hex_record_start_saves_current_process_id_on_pending_session,
    {
        let (_api, mut state) = restart_fixture();
        crate::ui::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: true,
                ..Default::default()
            }),
            None,
        );
        native_idle(&mut state);
        let (_recording, meeting_id) = state.test_pending_start();
        assert_eq!(saved(&meeting_id).pending_start_pid, None);

        state.hex_record_start();

        let expected = Some(std::process::id());
        assert_eq!(
            state
                .live
                .as_ref()
                .unwrap()
                .session
                .as_ref()
                .unwrap()
                .pending_start_pid,
            expected
        );
        assert_eq!(saved(&meeting_id).pending_start_pid, expected);
        Fixture::finish(&mut state);
    }
);

fn write_app_notes_config(root: &std::path::Path) {
    fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
    )
    .unwrap();
}

restart_test!(stop_summary_request_survives_restart_and_queues_once, {
    use sidenote::core::{
        meeting_completion::{self, NotesIntent},
        notes,
    };

    let (api, mut state) = restart_fixture();
    let root = core::state_dir();
    write_app_notes_config(&root);
    let input = core::meetings_dir().join(ACTIVE);
    fs::create_dir_all(&input).unwrap();
    fs::write(
        input.join("manifest.json"),
        json!({"id":ACTIVE,"created_at_ms":START,"status":"recording"}).to_string(),
    )
    .unwrap();
    {
        let mut data = api.data.lock().unwrap();
        data.id = Some(ACTIVE);
        data.meeting_state = Some("recording");
        data.stop_state = Some("transcribing");
    }
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    state.meeting_generate();
    Fixture::finish(&mut state);
    fs::write(
        input.join("manifest.json"),
        json!({"id":ACTIVE,"created_at_ms":START,"status":"transcribing","duration_ms":0})
            .to_string(),
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    let saved_stop = meeting_completion::reopen(&root, ACTIVE, ACTIVE)
        .unwrap()
        .expect("saved Stop receipt");
    assert_eq!(saved_stop.notes, NotesIntent::Generate);
    assert!(saved_stop.summary_pending);
    assert_eq!(notes::status(ACTIVE), None);
    drop(state);

    let mut restarted = State::new();
    let work = restarted.capture_live_work();
    restarted.live_sync();
    assert!(restarted.hex_has_finishing(ACTIVE));
    assert!(restarted.pending_notes_submissions.is_empty());
    assert_eq!(notes::status(ACTIVE), None);

    fs::write(
        input.join("manifest.json"),
        json!({"id":ACTIVE,"created_at_ms":START,"status":"complete","duration_ms":1000})
            .to_string(),
    )
    .unwrap();
    fs::write(
        input.join("transcript.ndjson"),
        r#"{"start_ms":0,"end_ms":1000,"text":"Northwind budget review","source":"microphone"}"#,
    )
    .unwrap();
    restarted.hex.finishing_check = Some(Instant::now());
    restarted.hex_connection_tick(&mut Tx::default());
    assert!(restarted.pending_notes_submissions.contains_key(ACTIVE));
    assert_eq!(restarted.pending_notes_submissions.len(), 1);
    work.try_iter().for_each(|job| job());
    assert_eq!(notes::status(ACTIVE), Some(notes::JobState::Queued));
    assert!(!restarted.hex_has_finishing(ACTIVE));
    assert_eq!(saved(ACTIVE).phase, parts::Phase::Ended);
    assert!(
        !meeting_completion::reopen(&root, ACTIVE, ACTIVE)
            .unwrap()
            .unwrap()
            .summary_pending
    );

    let mut second_restart = State::new();
    let _second_work = second_restart.capture_live_work();
    second_restart.live_sync();
    assert!(second_restart.pending_notes_submissions.is_empty());
    assert!(!second_restart.hex_has_finishing(ACTIVE));
});

restart_test!(
    startup_recovery_skips_unrequested_old_cancelled_and_existing_summaries,
    {
        use sidenote::core::{
            meeting_completion::{self, NotesIntent, Stop, Wait},
            notes,
        };

        let (_api, _seed) = restart_fixture();
        let root = core::state_dir();
        let hex = core::meetings_dir();
        write_app_notes_config(&root);
        let setup_complete = |id: &str, at: i64| {
            let folder = hex.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                json!({"id":id,"created_at_ms":at,"status":"complete","duration_ms":1000})
                    .to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("transcript.ndjson"),
                r#"{"start_ms":0,"end_ms":1000,"text":"Contoso quarterly sync","source":"microphone"}"#,
            )
            .unwrap();
            parts::Meeting::begin(&root, id, at).unwrap()
        };

        let paused_id = "100000-1";
        setup_complete(paused_id, 100_000);
        meeting_completion::record_stop(
            &root,
            Stop {
                aggregate_id: paused_id.into(),
                part_id: paused_id.into(),
                generation: 1,
            },
            NotesIntent::Pause,
            130_000,
        )
        .unwrap();

        let no_stop_id = "200000-2";
        setup_complete(no_stop_id, 200_000);

        let legacy_id = "300000-3";
        setup_complete(legacy_id, 300_000);
        fs::write(
            parts::inputs(&root)
                .join(legacy_id)
                .join(format!("completion-{legacy_id}.json")),
            json!({
                "stop": {
                    "aggregate_id": legacy_id,
                    "part_id": legacy_id,
                    "generation": 1
                },
                "notes": "Generate",
                "deadline_unix_ms": 330_000,
                "wait": "Waiting"
            })
            .to_string(),
        )
        .unwrap();

        let cancelled_id = "400000-4";
        setup_complete(cancelled_id, 400_000);
        let cancelled_stop = Stop {
            aggregate_id: cancelled_id.into(),
            part_id: cancelled_id.into(),
            generation: 1,
        };
        meeting_completion::record_stop(
            &root,
            cancelled_stop.clone(),
            NotesIntent::Generate,
            430_000,
        )
        .unwrap();
        meeting_completion::set_wait(&root, &cancelled_stop, Wait::Cancelled).unwrap();

        let existing_id = "500000-5";
        setup_complete(existing_id, 500_000);
        meeting_completion::record_stop(
            &root,
            Stop {
                aggregate_id: existing_id.into(),
                part_id: existing_id.into(),
                generation: 1,
            },
            NotesIntent::Generate,
            530_000,
        )
        .unwrap();
        let existing_summary = r#"{"title":"Fabrikam existing summary","context":[],"topics":[],"todo":[],"to_settle":[]}"#;
        let summary_path = parts::inputs(&root)
            .join(existing_id)
            .join("english-summary.json");
        fs::write(&summary_path, existing_summary).unwrap();

        let mut restarted = State::new();
        let _work = restarted.capture_live_work();
        restarted.live_sync();
        assert!(restarted.pending_notes_submissions.is_empty());
        for id in [paused_id, no_stop_id, legacy_id, cancelled_id, existing_id] {
            assert_eq!(notes::status(id), None, "unexpected job for {id}");
            assert!(!restarted.hex_has_finishing(id));
        }
        assert_eq!(fs::read_to_string(&summary_path).unwrap(), existing_summary);
        assert!(
            !meeting_completion::reopen(&root, existing_id, existing_id)
                .unwrap()
                .unwrap()
                .summary_pending
        );
    }
);

restart_test!(
    native_stop_summary_request_survives_close_before_stop_returns,
    {
        use sidenote::core::{
            meeting_completion::{self, NotesIntent},
            notes,
        };
        use std::sync::{Arc, Mutex, mpsc};

        struct BlockingNativeStop {
            id: sidenote_recorder::RecordingId,
            arrived: Mutex<Option<mpsc::Sender<()>>>,
            release: Mutex<Option<mpsc::Receiver<()>>>,
        }

        impl sidenote_recorder::RecorderBackend for BlockingNativeStop {
            fn kind(&self) -> sidenote_recorder::BackendKind {
                sidenote_recorder::BackendKind::Native
            }

            fn availability(&self) -> sidenote_recorder::Availability {
                sidenote_recorder::Availability::Ready
            }

            fn start(
                &self,
                _request: &sidenote_recorder::StartRequest,
            ) -> Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError>
            {
                Err(sidenote_recorder::RecorderError::Busy)
            }

            fn stop(
                &self,
                id: &sidenote_recorder::RecordingId,
            ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError>
            {
                if let Some(tx) = self.arrived.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
                Ok(sidenote_recorder::StopReport {
                    id: id.clone(),
                    duration_ms: Some(1_000),
                    capture_interrupted: false,
                    capture_unclosed: false,
                    no_speech: false,
                })
            }

            fn status(
                &self,
            ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError>
            {
                Ok(sidenote_recorder::RecorderStatus::Recording {
                    id: self.id.clone(),
                    started_at_ms: START as u64,
                })
            }

            fn levels(
                &self,
            ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError>
            {
                Ok(None)
            }
        }

        let (_api, mut state) = restart_fixture();
        let root = core::state_dir();
        let hex = core::meetings_dir();
        write_app_notes_config(&root);
        let input = hex.join(ACTIVE);
        fs::create_dir_all(&input).unwrap();
        fs::write(
            input.join("manifest.json"),
            json!({"id":ACTIVE,"created_at_ms":START,"status":"recording"}).to_string(),
        )
        .unwrap();
        parts::Meeting::begin(&root, ACTIVE, START).unwrap();
        state.selected = Some(ACTIVE.into());
        assert!(state.parts_select());
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        state.hex.native_recorder = Some(Arc::new(BlockingNativeStop {
            id: sidenote_recorder::RecordingId::new(ACTIVE).unwrap(),
            arrived: Mutex::new(Some(arrived_tx)),
            release: Mutex::new(Some(release_rx)),
        }));

        state.meeting_generate();
        arrived_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let saved_stop = meeting_completion::reopen(&root, ACTIVE, ACTIVE)
            .unwrap()
            .expect("native Stop saved before backend.stop returned");
        assert_eq!(saved_stop.notes, NotesIntent::Generate);
        assert!(saved_stop.summary_pending);
        let _ = release_tx.send(());
        drop(state);

        fs::write(
            input.join("manifest.json"),
            json!({"id":ACTIVE,"created_at_ms":START,"status":"complete","duration_ms":1000})
                .to_string(),
        )
        .unwrap();
        fs::write(
            input.join("transcript.ndjson"),
            r#"{"start_ms":0,"end_ms":1000,"text":"Fabrikam launch plan","source":"microphone"}"#,
        )
        .unwrap();

        let mut restarted = State::new();
        let work = restarted.capture_live_work();
        restarted.live_sync();
        work.try_recv()
            .expect("one queued summary after native mid-Stop restart")();
        assert!(work.try_recv().is_err());
        assert_eq!(notes::status(ACTIVE), Some(notes::JobState::Queued));
        assert!(
            !meeting_completion::reopen(&root, ACTIVE, ACTIVE)
                .unwrap()
                .unwrap()
                .summary_pending
        );
    }
);

restart_test!(
    restored_stop_updates_notes_that_cover_only_the_parts_before_a_resume,
    {
        use sidenote::core::{
            meeting_completion::{self, NotesIntent, Stop},
            notes,
            recording_guard::{MIN_DURATION_MS, MIN_WORDS},
        };

        let (_api, _seed) = restart_fixture();
        let root = core::state_dir();
        let hex = core::meetings_dir();
        write_app_notes_config(&root);
        let (first, second) = ("600000-6", "700000-7");
        for (id, at, text) in [
            (first, 600_000, "Northwind budget review"),
            (second, 700_000, "Northwind hiring plan"),
        ] {
            let folder = hex.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("manifest.json"),
                json!({"id":id,"created_at_ms":at,"status":"complete","duration_ms":MIN_DURATION_MS})
                    .to_string(),
            )
            .unwrap();
            let text = format!("{text} ").repeat(MIN_WORDS);
            fs::write(
                folder.join("transcript.ndjson"),
                json!({"start_ms":0,"end_ms":MIN_DURATION_MS,"text":text,"source":"microphone"})
                    .to_string(),
            )
            .unwrap();
        }
        let mut meeting = parts::Meeting::begin(&root, first, 600_000).unwrap();
        let input = meeting.prepare_notes(&root, &hex).unwrap();
        fs::write(
            input.join("english-summary.json"),
            r#"{"title":"Northwind budget","context":[],"topics":[],"todo":[],"to_settle":[]}"#,
        )
        .unwrap();
        meeting.resume(&root, second, 700_000).unwrap();
        assert_eq!(saved(first).requested_parts, 1);
        meeting_completion::record_stop(
            &root,
            Stop {
                aggregate_id: first.into(),
                part_id: second.into(),
                generation: 1,
            },
            NotesIntent::Generate,
            730_000,
        )
        .unwrap();

        let mut restarted = State::new();
        let work = restarted.capture_live_work();
        restarted.live_sync();
        work.try_recv()
            .expect("one summary that covers the resumed part")();
        assert!(work.try_recv().is_err());
        assert_eq!(notes::status(first), Some(notes::JobState::Queued));
        assert_eq!(saved(first).requested_parts, 2);
        assert!(
            !meeting_completion::reopen(&root, first, second)
                .unwrap()
                .unwrap()
                .summary_pending
        );
    }
);

fn damaged_record() -> std::path::PathBuf {
    let record = core::state_dir().join("local/meeting-parts/200000-2.json");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(&record, "{").unwrap();
    record
}

restart_test!(
    a_damaged_meeting_does_not_stop_another_summary_after_restart,
    {
        use sidenote::core::meeting_completion::{self, NotesIntent, Stop};

        let (_api, mut state) = restart_fixture();
        let root = core::state_dir();
        write_app_notes_config(&root);
        manifest(ACTIVE, START, "transcribing");
        parts::Meeting::begin(&root, ACTIVE, START).unwrap();
        let stop = Stop {
            aggregate_id: ACTIVE.into(),
            part_id: ACTIVE.into(),
            generation: 1,
        };
        meeting_completion::record_stop(&root, stop, NotesIntent::Generate, START + 30_000)
            .unwrap()
            .unwrap();
        let damaged = damaged_record();

        state.live_sync();

        assert!(state.hex_has_finishing(ACTIVE));
        assert!(!state.hex.stops_restore_failed);
        assert_eq!(fs::read(&damaged).unwrap(), b"{");
    }
);

restart_test!(
    a_damaged_meeting_does_not_stop_another_from_being_restored,
    {
        let (_api, mut state) = restart_fixture();
        let paused = paused_meeting(ACTIVE, START);
        let damaged = damaged_record();

        state.parts_sync();

        let live = state
            .live
            .as_ref()
            .expect("the readable meeting is restored");
        assert_eq!(live.session.as_ref().unwrap().id, paused.id);
        assert!(state.hex.parts_restore_checked);
        assert_eq!(state.hex.error, Some("Could not read meeting parts."));
        assert_eq!(fs::read(&damaged).unwrap(), b"{");
    }
);

restart_test!(
    a_damaged_meeting_does_not_stop_another_from_being_repaired,
    {
        let _scoped = crate::test_paths::scoped();
        let (_api, mut state) = restart_fixture();
        let folder = killed_part();
        let damaged = damaged_record();

        crate::ui::recording_end::close_lost_parts(&mut state);

        assert!(!state.hex.repair_deferred);
        let raw = fs::read(folder.join("manifest.json")).unwrap();
        let repaired: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(repaired["status"], "complete");
        assert_eq!(fs::read(&damaged).unwrap(), b"{");
    }
);
