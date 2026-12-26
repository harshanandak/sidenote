use super::*;
use crate::ui::{
    State,
    call_detection::{NubPrompt, PromptState},
    hex::{self, Capabilities, Feature, HexState, InstallState, Installation, Msg, Support},
    theme,
};
use sidenote::hex_engine::sample_status;
use sidenote_recorder::capture::app_sessions::{AudioSessions, Flow, RunningProcess};
use sidenote_recorder::detection::{CallScanner, EndId, OfferId};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

struct FakeControl {
    replies: VecDeque<Result<EngineState, HexError>>,
    now: Instant,
}
impl FakeControl {
    fn poll(&mut self, state: &mut State) {
        // Use a fake clock for freshness and expiry checks.
        state.hex_status_at(self.replies.pop_front().unwrap(), self.now);
        self.now += Duration::from_secs(2);
    }
}
fn setup(
    errors: impl IntoIterator<Item = Result<EngineState, HexError>>,
    recording: bool,
) -> (State, FakeControl) {
    let mut state = State::new();
    hex::notes_stop_tests::set_listener_ready(&mut state, true);
    state.hex.installation = Installation::Incomplete;
    state.hex.caps_version = Some("test".into());
    state.hex.caps = Some(Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
    ]));
    let good = EngineState {
        running: true,
        version: "test".into(),
        protocol: sidenote::hex_engine::PROTOCOL,
        recording: recording.then_some(Recording {
            id: Some("100-1".into()),
            title: None,
            since: None,
            elapsed_seconds: Some(1),
            started_at_ms: None,
        }),
        meeting_state: "recording".into(),
        dictating: Some(false),
        capture_state: "idle".into(),
        model: hex::ModelState {
            id: None,
            name: None,
            language: None,
            installed: None,
            preparing: None,
            downloaded_bytes: None,
        },
        labs: Default::default(),
    };
    let replies = std::iter::once(Ok(good)).chain(errors).collect();
    (
        state,
        FakeControl {
            replies,
            // Keep real scheduling delays out of the fake clock.
            now: Instant::now() + Duration::from_secs(3600),
        },
    )
}

#[test]
fn startup_skips_install_detection_and_setup_by_default() {
    let state = State::new();
    assert_eq!(state.hex.installation, Installation::Incomplete);
    assert!(!state.hex.install_check_pending);
    assert!(!state.on_hex());
    assert!(state.has_agent());
    for runner in &state.runners {
        assert_eq!(
            state.runner_found.contains(&runner.name),
            runner.program == "codex"
        );
    }
}

#[test]
fn startup_can_opt_into_install_detection() {
    let state = hex::with_install_detection(State::new);
    assert_eq!(state.hex.installation, Installation::Checking);
    assert_eq!(HexState::default().installation, Installation::Incomplete);
}

#[test]
fn default_test_state_starts_no_installation_check() {
    let mut state = State::new();
    assert_eq!(state.hex.installation, Installation::Incomplete);
    assert!(!state.hex.install_check_pending);
    state.hex_refresh_installation();
    assert!(!state.hex.install_check_pending);
}

#[test]
fn startup_verifier_does_not_block_construction_and_publishes_to_ui() {
    hex::with_install_detection(verify_startup);
}

fn verify_startup() {
    use crate::ui::Event::Hex;
    use Installation::Missing;
    use std::sync::mpsc::{self, TryRecvError::Empty};

    let root = tempfile::tempdir().unwrap();
    let mut state = State::new();
    state.hex.settings_status_pending = true;
    let wait = Duration::from_secs(2);
    (state.events_tx, state.events_rx) = mpsc::channel();
    let (entered, wait_for_entry) = mpsc::channel();
    let (release, wait_for_release) = mpsc::channel();
    assert_eq!(state.hex.installation, Installation::Checking);

    state.hex_check_installation(|| panic!("synthetic verifier failure"));
    state.apply_event(state.events_rx.recv_timeout(wait).unwrap());
    assert!(!state.hex.install_busy() && state.hex.installation_blocker().is_some());
    state.hex.install = InstallState::Idle;

    state.hex_check_installation(move || {
        entered.send(()).unwrap();
        wait_for_release.recv_timeout(wait).unwrap();
        assert!(!root.path().join("current-version").exists());
        (Installation::Missing, None)
    });
    wait_for_entry.recv_timeout(wait).unwrap();
    assert_eq!(HexState::default().installation, Installation::Checking);
    assert_eq!(state.hex.installation, Installation::Checking);
    assert!(state.hex.install_busy());
    assert!(!state.hex_needs_install());
    assert!(matches!(state.events_rx.try_recv(), Err(Empty)));

    release.send(()).unwrap();
    let event = state.events_rx.recv_timeout(wait).unwrap();
    assert!(matches!(event, Hex(Msg::Installation(Missing, None))));
    state.apply_event(event);
    assert_eq!(state.hex.installation, Installation::Missing);
    assert!(!state.hex.install_busy());
    assert!(state.on_hex() && state.hex.section == hex::Section::Dictation);
}

#[test]
fn pending_install_checks_publish_only_one_fresh_result() {
    let mut state = State::new();
    (state.events_tx, state.events_rx) = mpsc::channel();
    state.hex.settings_status_pending = true;
    let wait = Duration::from_secs(2);
    state.hex.installation = Installation::Checking;
    state.hex_check_installation(|| (Installation::Missing, None));
    let stale = state.events_rx.recv_timeout(wait).unwrap();
    let (called, calls) = mpsc::channel();
    for index in 0..5 {
        let called = called.clone();
        state.hex_check_installation(move || {
            called.send(index).unwrap();
            (Installation::Incomplete, None)
        });
    }
    state.apply_event(stale);
    assert_eq!(state.hex.installation, Installation::Checking);
    assert!(state.hex.install_busy());
    assert!(!state.on_hex());
    state.apply_event(state.events_rx.recv_timeout(wait).unwrap());
    assert_eq!(state.hex.installation, Installation::Incomplete);
    assert!(!state.hex.install_busy());
    drop(called);
    assert_eq!(calls.try_iter().collect::<Vec<_>>(), [4]);
}

#[test]
fn repeated_status_does_not_queue_another_install_check() {
    let (mut state, mut control) = setup([], false);
    let mut sample = control.replies.pop_front().unwrap();
    state.hex.status = Some(sample.clone());
    assert!(state.hex.needs_install_sample(&sample));
    state.hex.install_check_pending = true;
    assert!(!state.hex.needs_install_sample(&sample));
    sample.as_mut().unwrap().version = "next".into();
    assert!(state.hex.needs_install_sample(&sample));
    assert!(
        state
            .hex
            .needs_install_sample(&Err(HexError::HexNotRunning))
    );
}

#[test]
fn unresolved_and_resolved_hex_keep_their_action_guards() {
    use super::super::{CHECKING, recorder_start_block_reason};

    let (mut state, mut control) = setup([], false);
    state.hex.parts_restore_checked = true;
    assert!(
        state.live.is_none(),
        "fixture starts with no restored live meeting"
    );
    control.poll(&mut state);
    let running = state.hex.status.clone().unwrap();
    let baseline = recorder_start_block_reason(&state);
    state.hex.installation = Installation::Checking;
    assert_eq!(recorder_start_block_reason(&state), baseline);
    assert_eq!(state.install_blocker(), Some(CHECKING));
    assert!(!state.hex.install.begin(&state.hex.installation));

    state.hex_apply(Msg::Installation(Installation::Incomplete, None));
    assert_eq!(recorder_start_block_reason(&state), baseline);
    assert!(!state.hex.install.begin(&state.hex.installation));

    control.replies.push_back(Err(HexError::HexNotRunning));
    control.poll(&mut state);
    assert_eq!(recorder_start_block_reason(&state), baseline);
    state.hex_apply(Msg::Installation(Installation::Missing, None));
    assert_eq!(recorder_start_block_reason(&state), baseline);
    assert!(state.hex.install.begin(&state.hex.installation));
    assert!(state.hex.install_busy());
    assert!(!state.hex.install.begin(&state.hex.installation));

    state.hex.install = InstallState::Idle;
    state.hex_apply(Msg::Installation(
        Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        },
        None,
    ));
    assert_eq!(recorder_start_block_reason(&state), baseline);
    assert!(!state.hex.install.begin(&state.hex.installation));
    control.replies.push_back(running);
    control.poll(&mut state);
    assert_eq!(recorder_start_block_reason(&state), baseline);
}
#[test]
fn timeout_and_transport_keep_recording_until_recovery() {
    for failure in [
        HexError::Timeout,
        HexError::Failed {
            code: None,
            stderr_summary: "synthetic",
        },
    ] {
        let (mut state, mut client) = setup([Err(failure)], true);
        client.poll(&mut state);
        let good = state.hex.status.as_ref().unwrap().as_ref().unwrap().clone();
        assert!(state.hex_running());
        assert!(state.hex_recording());
        client.poll(&mut state);
        assert!(state.hex_running());
        assert!(state.hex_recording());
        assert!(state.hex_status_unknown());
        assert_eq!(hex::stop_blocked(&state), None);
        assert_eq!(
            super::super::recorder_start_block_reason(&state),
            super::super::native_start_block_reason(
                &state,
                sidenote::recorder::native_availability()
            )
        );
        assert!(
            hex::indicator(&state, theme::palette(false))
                .1
                .starts_with(SLOW)
        );
        client.replies.push_back(Ok(good));
        client.poll(&mut state);
        assert!(state.hex_running());
        assert!(state.hex_recording());
        assert!(
            !hex::indicator(&state, theme::palette(false))
                .1
                .contains(SLOW)
        );
        let mut idle = state.hex.status.as_ref().unwrap().as_ref().unwrap().clone();
        idle.recording = None;
        client.replies.push_back(Ok(idle));
        client.poll(&mut state);
        assert!(
            !state.hex_recording(),
            "a fresh idle answer clears the recording"
        );
    }
}

#[test]
fn not_running_clears_immediately_and_initial_timeout_never_says_open_hex() {
    let (mut state, mut client) = setup([Err(HexError::HexNotRunning)], true);
    client.poll(&mut state);
    client.poll(&mut state);
    assert!(!state.hex_running());
    assert!(!state.hex_recording());
    // Exercise the ordinary installed case independently of this laptop's installation.
    state.hex.installation = sidenote::hex_install::Installation::Incomplete;
    assert_eq!(
        super::super::recorder_start_block_reason(&state),
        super::super::native_start_block_reason(&state, sidenote::recorder::native_availability())
    );
    state.hex_apply(Msg::ObservedStatus(sample_status(|| {
        Err(HexError::Timeout)
    })));
    assert_eq!(
        super::super::recorder_start_block_reason(&state),
        super::super::native_start_block_reason(&state, sidenote::recorder::native_availability())
    );
    assert_eq!(hex::indicator(&state, theme::palette(false)).1, SLOW);
}

#[test]
fn stale_bound_expires_availability_but_keeps_stop() {
    let (mut state, mut client) = setup(
        [
            Err(HexError::Timeout),
            Err(HexError::Timeout),
            Err(HexError::HexNotRunning),
        ],
        true,
    );
    client.poll(&mut state);
    client.now += STALE_LIMIT - Duration::from_secs(2);
    client.poll(&mut state);
    assert!(state.hex_running(), "last good is valid at the bound");
    client.poll(&mut state);
    assert!(
        !state.hex_running(),
        "expired status must not claim availability"
    );
    assert_eq!(
        super::super::recorder_start_block_reason(&state),
        super::super::native_start_block_reason(&state, sidenote::recorder::native_availability())
    );
    state.hex.connection.exhaust_recovery_for_tests();
    assert_eq!(
        hex::indicator(&state, theme::palette(false)).1,
        hex::recorder_state(&state).label()
    );
    assert_eq!(hex::stop_blocked(&state), None);
    client.poll(&mut state);
    assert!(!state.hex_recording());
    assert!(hex::stop_blocked(&state).is_some());
}

#[test]
fn an_accepted_sample_resets_the_recovery_count() {
    let (_, mut client) = setup([], false);
    let Some(Ok(good)) = client.replies.pop_front() else {
        unreachable!("setup queues one good reply first")
    };
    let now = Instant::now();
    let mut connection = Connection::default();
    connection.apply(&None, &Err(HexError::Timeout), now);
    for _ in 0..RECOVERY_ATTEMPTS {
        connection.finish_recovery(now);
    }
    assert_eq!(connection.recovery_attempts, RECOVERY_ATTEMPTS);
    connection.apply(&None, &Ok(good), now);
    assert_eq!(connection.recovery_attempts, 0);
}

#[test]
fn an_accepted_sample_clears_recovery_window_exhaustion() {
    let (_, mut client) = setup([], false);
    let Some(Ok(good)) = client.replies.pop_front() else {
        unreachable!("setup queues one good reply first")
    };
    let start = Instant::now() - STALE_LIMIT - Duration::from_secs(62);
    let mut connection = Connection::default();
    connection.apply(&None, &Ok(good.clone()), start);
    connection.apply(
        &Some(Ok(good.clone())),
        &Err(HexError::Timeout),
        start + Duration::from_secs(1),
    );
    assert!(connection.expired());
    assert_eq!(connection.recovery_attempts, 0);
    connection.apply(&None, &Ok(good), Instant::now());
    assert_eq!(connection.recovery_attempts, 0);
    assert!(!connection.expired());
}

#[test]
fn a_backoff_reset_clears_the_recovery_count() {
    let mut connection = Connection::default();
    let now = Instant::now();
    for _ in 0..RECOVERY_ATTEMPTS {
        connection.finish_recovery(now);
    }
    assert_eq!(connection.recovery_attempts, RECOVERY_ATTEMPTS);
    connection.reset_recovery_backoff();
    assert_eq!(connection.recovery_attempts, 0);
}

#[test]
fn a_timeout_while_paused_cannot_expire_the_frozen_clock() {
    let (_, mut client) = setup([], false);
    let Some(Ok(good)) = client.replies.pop_front() else {
        unreachable!("setup queues one good reply first")
    };
    let start = Instant::now() - STALE_LIMIT - Duration::from_secs(2);
    let mut connection = Connection::default();
    connection.apply(&None, &Ok(good.clone()), start);
    connection.set_paused(true, start + Duration::from_secs(1));
    connection.apply(
        &Some(Ok(good)),
        &Err(HexError::Timeout),
        start + STALE_LIMIT + Duration::from_secs(1),
    );
    assert_eq!(
        connection.phase, "stale",
        "a sample after the pause must not age the answer past the frozen clock"
    );
    assert!(!connection.expired());
    connection.set_paused(false, start + STALE_LIMIT + Duration::from_secs(2));
    assert!(
        connection.state().is_some(),
        "the last good answer is usable again after the resume"
    );
}

#[test]
fn an_answer_already_expired_at_pause_stays_expired_after_resume() {
    let (_, mut client) = setup([], false);
    let Some(Ok(good)) = client.replies.pop_front() else {
        unreachable!("setup queues one good reply first")
    };
    let start = Instant::now() - STALE_LIMIT - Duration::from_secs(30);
    let mut connection = Connection::default();
    connection.apply(&None, &Ok(good), start);
    connection.set_paused(true, start + Duration::from_secs(12));
    assert!(
        connection.limit_age().is_some_and(|age| age > STALE_LIMIT),
        "the answer was already past the limit when the pause began, at {}s",
        connection.limit_age().unwrap().as_secs()
    );
    assert!(
        !connection.expired(),
        "only the paused gate in expired() hides that while paused"
    );
    assert_eq!(
        connection.age(),
        Duration::from_secs(12),
        "while paused the age is frozen at the age when the pause began"
    );
    connection.set_paused(false, start + Duration::from_secs(40));
    assert!(
        connection.age() >= Duration::from_secs(12) && connection.age() < Duration::from_secs(13),
        "the resume adds no time: the age restarts from the age at pause, got {:?}",
        connection.age()
    );
    assert!(
        connection.expired(),
        "and an answer expired at pause is expired again the moment it resumes"
    );
}

#[test]
fn a_paused_tick_schedules_a_window_recheck() {
    let mut connection = Connection::default();
    let now = Instant::now();
    connection.set_paused(true, now);
    let wakes = |connection: &mut Connection, at: Duration| {
        let mut tx = Tx::default();
        assert!(
            !connection.tick(&mut tx, now + at),
            "a paused tick reports no expiry flip"
        );
        format!("{tx:?}")
    };
    let after = |wait: Option<Duration>| {
        let mut tx = Tx::default();
        if let Some(wait) = wait {
            tx.wake_after(wait);
        }
        format!("{tx:?}")
    };
    assert_eq!(
        wakes(&mut connection, Duration::ZERO),
        after(Some(Duration::from_secs(1))),
        "a paused tick schedules only the 1s window recheck wake"
    );
    assert_eq!(
        wakes(&mut connection, Duration::from_millis(400)),
        after(Some(Duration::from_millis(600))),
        "a tick woken by anything else keeps the same deadline, not a second 1s chain"
    );
    assert_eq!(
        wakes(&mut connection, Duration::from_millis(29_500)),
        after(Some(Duration::from_millis(500))),
        "the last recheck lands at the end of the window"
    );
    assert_eq!(
        wakes(&mut connection, Duration::from_secs(30)),
        after(None),
        "a window hidden past the recheck window takes no more wakes"
    );
    connection.set_paused(false, now + Duration::from_secs(31));
    let mut tx = Tx::default();
    connection.tick(&mut tx, now + Duration::from_secs(31));
    assert_eq!(
        format!("{tx:?}"),
        format!("{:?}", Tx::default()),
        "an unpaused tick with no sample schedules nothing"
    );
}

#[test]
fn focus_trigger_requests_an_immediate_probe_while_not_running() {
    crate::test_paths::isolate();
    let (mut state, mut client) = setup([Err(HexError::HexNotRunning)], false);
    client.poll(&mut state);
    client.poll(&mut state);
    assert!(state.hex.stopped(), "fixture is in the not-running state");
    let now = Instant::now();
    assert!(
        state.hex_trigger_probe_at(now),
        "a focus trigger requests a probe at once, without waiting out the retry interval"
    );
    assert_eq!(state.hex.connection.trigger_probe_at(), Some(now));
}

#[test]
fn a_second_trigger_within_one_second_requests_no_further_probe() {
    crate::test_paths::isolate();
    let (mut state, mut client) = setup([Err(HexError::HexNotRunning)], false);
    client.poll(&mut state);
    client.poll(&mut state);
    let now = Instant::now();
    assert!(state.hex_trigger_probe_at(now));
    assert!(
        !state.hex_trigger_probe_at(now + Duration::from_millis(500)),
        "a second trigger inside the debounce window requests no probe"
    );
    assert_eq!(
        state.hex.connection.trigger_probe_at(),
        Some(now),
        "the debounced trigger leaves the first probe time untouched"
    );
    assert!(
        state.hex_trigger_probe_at(now + TRIGGER_PROBE_DEBOUNCE),
        "a trigger once the debounce window passes requests a probe again"
    );
}

#[test]
fn no_trigger_requests_a_probe_while_connected_or_recording() {
    crate::test_paths::isolate();
    let now = Instant::now();
    let (mut idle, mut idle_client) = setup([], false);
    idle_client.poll(&mut idle);
    assert!(idle.hex_running() && !idle.hex_recording());
    assert!(
        !idle.hex_trigger_probe_at(now),
        "a connected state requests no probe"
    );
    assert_eq!(idle.hex.connection.trigger_probe_at(), None);

    let (mut recording, mut recording_client) = setup([], true);
    recording_client.poll(&mut recording);
    assert!(recording.hex_recording());
    assert!(
        !recording.hex_trigger_probe_at(now),
        "a recording state requests no probe"
    );
    assert_eq!(recording.hex.connection.trigger_probe_at(), None);
}

#[test]
fn recorder_ready_duplicate_entry_keeps_the_pending_action_sequence() {
    crate::test_paths::isolate();
    let mut connection = Connection::default();
    assert!(connection.begin_action());
    let pending = connection.action;
    assert!(!connection.begin_action());
    assert_eq!(connection.action, pending);
    connection.finish_action();
    assert!(connection.begin_action());
    assert_ne!(connection.action, pending);
    connection.finish_action();
}

/// A backend stub reporting one fixed status, for native routing tests.
struct StubBackend {
    status: sidenote_recorder::RecorderStatus,
}

impl sidenote_recorder::RecorderBackend for StubBackend {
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

    fn status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        Ok(self.status.clone())
    }

    fn levels(
        &self,
    ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
        Ok(None)
    }
}

fn native_id() -> sidenote_recorder::RecordingId {
    sidenote_recorder::RecordingId::new("1765262400000-7").unwrap()
}

#[test]
fn native_start_gate_ignores_hex_and_keys_off_availability() {
    let (mut state, mut client) = setup([], false);
    client.poll(&mut state);
    state.hex.caps = Some(Capabilities::default());
    state.hex.installation = Installation::Missing;
    state.hex.status = Some(Err(HexError::HexNotRunning));
    assert_eq!(
        super::super::native_start_block_reason(&state, sidenote_recorder::Availability::Ready),
        None,
        "a ready native backend starts with Hex down and no capabilities"
    );
    assert_eq!(
        super::super::native_start_block_reason(
            &state,
            sidenote_recorder::Availability::Unavailable("no worker".into())
        ),
        Some(super::super::NATIVE_UNAVAILABLE)
    );
    assert_ne!(
        super::super::recorder_start_block_reason(&state),
        Some(super::super::CHECKING),
        "Hex status gates must not leak into the native reason"
    );
}

struct StartRecordingStub {
    status: std::sync::Mutex<sidenote_recorder::RecorderStatus>,
    starts: std::sync::Mutex<Vec<String>>,
}

impl sidenote_recorder::RecorderBackend for StartRecordingStub {
    fn kind(&self) -> sidenote_recorder::BackendKind {
        sidenote_recorder::BackendKind::Native
    }

    fn availability(&self) -> sidenote_recorder::Availability {
        sidenote_recorder::Availability::Ready
    }

    fn start(
        &self,
        request: &sidenote_recorder::StartRequest,
    ) -> Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError> {
        self.starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(format!(
                "{}:{}",
                request.microphone.as_deref().unwrap_or("default"),
                request.system_audio
            ));
        let id = native_id();
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            sidenote_recorder::RecorderStatus::Recording {
                id: id.clone(),
                started_at_ms: 1_765_262_400_000,
            };
        Ok(id)
    }

    fn stop(
        &self,
        _id: &sidenote_recorder::RecordingId,
    ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError> {
        Err(sidenote_recorder::RecorderError::NotRecording)
    }

    fn status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        Ok(self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone())
    }

    fn levels(
        &self,
    ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
        Ok(None)
    }
}

#[test]
fn start_uses_the_native_backend() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let stub = std::sync::Arc::new(StartRecordingStub {
        status: std::sync::Mutex::new(sidenote_recorder::RecorderStatus::Idle),
        starts: std::sync::Mutex::new(Vec::new()),
    });
    state.hex.native_recorder = Some(stub.clone());
    state.live = Some(crate::ui::live::Live::scene(
        crate::ui::live::Phase::Starting,
        None,
    ));
    state.hex_record_start();
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.hex_record_busy() {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "native start never completed");
        let event = state.events_rx.recv_timeout(left).unwrap();
        state.apply_event(event);
    }
    assert_eq!(
        stub.starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        1,
        "start must reach the retained native backend, not Hex"
    );
    assert_eq!(
        state.recorder_backend().kind(),
        sidenote_recorder::BackendKind::Native
    );
    state.release_native_recorder();
}

#[test]
fn native_stop_and_status_route_to_the_backend_owning_the_recording() {
    let (mut state, mut client) = setup([], false);
    client.poll(&mut state);
    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Recording {
            id: native_id(),
            started_at_ms: 1_765_262_400_000,
        },
    }));
    assert_eq!(hex::stop_blocked(&state), None);
    assert!(matches!(
        state.recorder_status(),
        Ok(sidenote_recorder::RecorderStatus::Recording { .. })
    ));
    assert!(state.native_confirmed_recording());
    assert_eq!(
        super::super::native_start_block_reason(&state, sidenote_recorder::Availability::Ready),
        Some("Already recording")
    );

    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Idle,
    }));
    assert_eq!(
        hex::stop_blocked(&state),
        Some("No built-in recording is active.")
    );
}

#[test]
fn native_confirmed_start_binds_without_the_hex_cap() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, mut client) = setup([], false);
    client.poll(&mut state);
    state.hex.caps = Some(Capabilities::default());
    assert!(!state.hex.can(Feature::ConfirmedStartId));
    let root = sidenote::core::state_dir();
    let meeting = sidenote::core::meeting_parts::Meeting::pending(
        &root,
        chrono::Utc::now().timestamp_millis(),
    )
    .unwrap();
    let meeting_id = meeting.id.clone();
    let mut live = crate::ui::live::Live::scene(crate::ui::live::Phase::Starting, None);
    live.session = Some(meeting);
    let recording = live.recording_id;
    state.live = Some(live);
    let command = super::super::StartCommand {
        resume: false,
        sequence: 1,
        action: None,
        recording: Some(recording),
        meeting: Some(meeting_id.clone()),
        retired: false,
    };
    state.hex_bind_confirmed_start(&command, "1765262400000-7");
    let session = state.live.as_ref().unwrap().session.as_ref().unwrap();
    assert_eq!(
        session.pending_start_id.as_deref(),
        Some("1765262400000-7"),
        "a native AcceptedConfirmed id binds without the Hex cap"
    );
    let record_dir = root.join("local/meeting-parts");
    let _ = std::fs::remove_file(record_dir.join(format!("{meeting_id}.json")));
    let _ = std::fs::remove_file(record_dir.join(format!("{meeting_id}.lock")));
    let _ = std::fs::remove_dir_all(root.join("local/meeting-inputs").join(&meeting_id));
}

fn write_recording_manifest(id: &str, created_at_ms: i64) {
    let folder = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        serde_json::json!({
            "id": id,
            "created_at_ms": created_at_ms,
            "status": "recording",
            "duration_ms": 1000,
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn native_confirmed_start_binds_only_the_requesting_attempt() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let (_recording, _meeting) = state.test_pending_start();
    let pending = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .and_then(|session| session.pending_start_ms)
        .unwrap();
    let id = native_id();
    write_recording_manifest(id.as_str(), pending);
    let stub = std::sync::Arc::new(StartRecordingStub {
        status: std::sync::Mutex::new(sidenote_recorder::RecorderStatus::Idle),
        starts: std::sync::Mutex::new(Vec::new()),
    });
    state.hex.native_recorder = Some(stub.clone());
    state.hex_record_start();
    let sequence = state
        .hex
        .start_command
        .as_ref()
        .map(|command| command.sequence)
        .unwrap();

    state.apply_event(crate::ui::Event::Hex(Msg::StartDone(
        sequence + 1,
        super::super::map_native_start(Ok(id.clone())),
    )));
    assert!(state.hex.start_command.is_some());
    assert!(state.hex.record_busy);
    let session = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .unwrap();
    assert!(session.pending_start_ms.is_some());
    assert_eq!(session.pending_start_id, None);
    assert!(session.parts.is_empty());

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "native start never completed");
        let event = state.events_rx.recv_timeout(left).unwrap();
        let done = matches!(&event, crate::ui::Event::Hex(Msg::StartDone(..)));
        state.apply_event(event);
        if done {
            break;
        }
    }

    assert!(state.hex.start_command.is_none());
    assert!(!state.hex.record_busy);
    assert_eq!(
        stub.starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        1
    );
    let live = state.live.as_ref().unwrap();
    let session = live.session.as_ref().unwrap();
    assert_eq!(session.pending_start_ms, None);
    assert_eq!(session.pending_start_id, None);
    assert_eq!(session.parts.len(), 1);
    assert_eq!(session.parts[0].id, id.as_str());
    assert_eq!(session.parts[0].started_ms, pending);
    assert_eq!(live.phase, crate::ui::live::Phase::Recording);

    state.parts_sync();
    let session = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .unwrap();
    assert_eq!(session.parts.len(), 1);
    assert_eq!(session.parts[0].id, id.as_str());
    state.release_native_recorder();
}

#[test]
fn refused_native_start_does_not_claim_a_recording() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let (_recording, meeting) = state.test_pending_start();
    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Idle,
    }));

    state.hex_record_start();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "native start failure never completed");
        let event = state.events_rx.recv_timeout(left).unwrap();
        let done = matches!(&event, crate::ui::Event::Hex(Msg::StartDone(..)));
        state.apply_event(event);
        if done {
            break;
        }
    }

    assert!(state.hex.start_command.is_none());
    assert!(!state.hex_record_busy());
    assert_eq!(state.hex.error, Some("A recording is already active."));
    let live = state.live.as_ref().unwrap();
    assert!(live.start_failed);
    let session = live.session.as_ref().unwrap();
    assert_eq!(session.pending_start_ms, None);
    assert_eq!(session.pending_start_id, None);
    assert!(session.parts.is_empty());
    let saved = sidenote::core::meeting_parts::read(&sidenote::core::state_dir(), &meeting)
        .unwrap()
        .unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.pending_start_id, None);
    assert!(saved.parts.is_empty());
}

#[test]
fn native_confirmed_start_ignores_a_different_active_recording() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let (_recording, _meeting) = state.test_pending_start();
    let confirmed = native_id();
    state.parts_confirm_start(confirmed.as_str());
    let pending = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .and_then(|session| session.pending_start_ms)
        .unwrap();
    write_recording_manifest(confirmed.as_str(), pending);
    let other = sidenote_recorder::RecordingId::new("1765262400001-8").unwrap();
    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Recording {
            id: other,
            started_at_ms: 1_765_262_400_000,
        },
    }));

    state.parts_sync();

    let session = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .unwrap();
    assert!(session.pending_start_ms.is_some());
    assert!(session.parts.is_empty());
    assert_eq!(
        session.pending_start_id.as_deref(),
        Some(confirmed.as_str())
    );
    state.release_native_recorder();
}

#[test]
fn confirmed_native_stop_targets_the_pending_part_before_its_manifest() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let confirmed = native_id();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: confirmed.clone(),
        started_at_ms: 1_765_262_400_000,
    });
    state.hex.native_recorder = Some(stub.clone());
    let (_recording, _meeting) = state.test_pending_start();
    state.parts_confirm_start(confirmed.as_str());
    state
        .hex
        .caps
        .as_mut()
        .unwrap()
        .insert(Feature::RecorderScopedStop, Support::Supported);
    assert!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|session| session.parts.is_empty())
    );

    state.meeting_generate();
    while stub.stop_calls().is_empty() {
        let event = state.events_rx.recv_timeout(Duration::from_secs(5));
        event.expect("the stop never ran");
    }

    assert_eq!(stub.stop_calls(), vec![confirmed.as_str().to_owned()]);
    let session = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .unwrap();
    assert!(session.pending_start_ms.is_some());
    assert!(session.parts.is_empty());
    state.release_native_recorder();
}

#[test]
fn native_stop_completion_releases_the_recorder_only_when_applied() {
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Recording {
            id: native_id(),
            started_at_ms: 1_765_262_400_000,
        },
    }));
    let started = Instant::now();
    state.hex_begin_stop(0, started, true);
    assert!(
        state.hex.native_recorder.is_some(),
        "queueing a stop must not release the retained recorder"
    );
    state.hex_done(
        super::super::Action::Stop(0, super::super::StopReply::boxed(started, None)),
        Ok(()),
    );
    assert!(
        state.hex.native_recorder.is_none(),
        "an applied successful stop releases the retained recorder"
    );
}

#[test]
fn native_failed_stop_retains_the_recorder_for_a_retry() {
    crate::test_paths::isolate();
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Finishing(native_id()),
    }));
    let started = Instant::now();
    state.hex_begin_stop(0, started, true);
    state.hex_done(
        super::super::Action::Stop(0, super::super::StopReply::boxed(started, None)),
        Err(HexError::Failed {
            code: Some("native-unavailable".into()),
            stderr_summary: "Built-in recorder could not stop.",
        }),
    );
    assert!(
        state.hex.native_recorder.is_some(),
        "a failed stop against a still-finishing backend keeps the same recorder for retry"
    );
}

#[test]
fn native_recording_confirms_the_live_start_without_hex_status() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(std::sync::Arc::new(StubBackend {
        status: sidenote_recorder::RecorderStatus::Recording {
            id: native_id(),
            started_at_ms: 1_765_262_400_000,
        },
    }));
    state.live = Some(crate::ui::live::Live::scene(
        crate::ui::live::Phase::Starting,
        None,
    ));
    state.live_sync();
    assert_eq!(
        state.live.as_ref().unwrap().phase,
        crate::ui::live::Phase::Recording,
        "backend RecorderStatus::Recording counts as start confirmation"
    );
}

/// A native backend stub whose pause and resume are scoped to the active id,
/// recording every call so the UI wiring can prove the id it sent.
struct NativeControlStub {
    resume_error: Mutex<Option<sidenote_recorder::RecorderError>>,
    status: std::sync::Mutex<sidenote_recorder::RecorderStatus>,
    paused: std::sync::Mutex<bool>,
    calls: std::sync::Mutex<Vec<(bool, String)>>,
    stop_calls: std::sync::Mutex<Vec<String>>,
}

impl NativeControlStub {
    fn active_id(&self) -> Option<String> {
        match &*self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            sidenote_recorder::RecorderStatus::Starting(id)
            | sidenote_recorder::RecorderStatus::Finishing(id) => Some(id.as_str().to_owned()),
            sidenote_recorder::RecorderStatus::Recording { id, .. } => Some(id.as_str().to_owned()),
            sidenote_recorder::RecorderStatus::Idle => None,
        }
    }

    fn set_status(&self, status: sidenote_recorder::RecorderStatus) {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = status;
    }

    fn calls(&self) -> Vec<(bool, String)> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn stop_calls(&self) -> Vec<String> {
        self.stop_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl sidenote_recorder::RecorderBackend for NativeControlStub {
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
        id: &sidenote_recorder::RecordingId,
    ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError> {
        self.stop_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(id.as_str().to_owned());
        Err(sidenote_recorder::RecorderError::NotRecording)
    }

    fn pause(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<(), sidenote_recorder::RecorderError> {
        if self.active_id().as_deref() != Some(id.as_str()) {
            return Err(sidenote_recorder::RecorderError::NotRecording);
        }
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((true, id.as_str().to_owned()));
        *self
            .paused
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = true;
        Ok(())
    }

    fn resume(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<(), sidenote_recorder::RecorderError> {
        if self.active_id().as_deref() != Some(id.as_str()) {
            return Err(sidenote_recorder::RecorderError::NotRecording);
        }
        if let Some(error) = self.resume_error.lock().unwrap().take() {
            return Err(error);
        }
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((false, id.as_str().to_owned()));
        *self
            .paused
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = false;
        Ok(())
    }

    fn is_paused(&self, id: &sidenote_recorder::RecordingId) -> bool {
        self.active_id().as_deref() == Some(id.as_str())
            && *self
                .paused
                .lock()
                .unwrap_or_else(|error| error.into_inner())
    }

    fn status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        Ok(self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone())
    }

    fn levels(
        &self,
    ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
        Ok(Some(sidenote_recorder::Levels {
            microphone: 0.5,
            system: 0.25,
        }))
    }
}

fn native_control_stub(
    status: sidenote_recorder::RecorderStatus,
) -> std::sync::Arc<NativeControlStub> {
    std::sync::Arc::new(NativeControlStub {
        resume_error: Mutex::new(None),
        status: std::sync::Mutex::new(status),
        paused: std::sync::Mutex::new(false),
        calls: std::sync::Mutex::new(Vec::new()),
        stop_calls: std::sync::Mutex::new(Vec::new()),
    })
}

#[test]
fn native_watcher_publishes_live_status_without_hex() {
    use sidenote_recorder::watcher::LiveStatus;
    crate::test_paths::isolate();
    let started_at_ms = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        - 65_000) as u64;
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms,
    });
    let (mut state, _client) = setup([], false);
    state.hex.status = Some(Err(HexError::HexNotRunning));
    state.hex.native_recorder = Some(stub.clone());
    state.live = Some(crate::ui::live::Live::scene(
        crate::ui::live::Phase::Starting,
        None,
    ));
    state.start_native_watcher();
    assert!(
        state.hex.native_watcher.is_some(),
        "starting a native recording starts its watcher"
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if matches!(
            state.native_live_snapshot().map(|live| live.live),
            Some(LiveStatus::Recording { .. })
        ) {
            break;
        }
        if let Ok(event) = state.events_rx.recv_timeout(Duration::from_millis(100)) {
            state.apply_event(event);
        }
    }
    let snapshot = state.native_live_snapshot().expect("watcher snapshot");
    assert!(matches!(snapshot.live, LiveStatus::Recording { .. }));
    assert_eq!(
        hex::recording_id(&state).as_deref(),
        Some("1765262400000-7")
    );
    let clock = hex::recording_clock(&state).expect("native recording clock");
    assert!(
        clock == "1:05" || clock == "1:04",
        "the clock reads the backend start, got {clock}"
    );
    assert_eq!(
        snapshot.levels,
        Some(sidenote_recorder::Levels {
            microphone: 0.5,
            system: 0.25,
        })
    );
    assert!(
        hex::short_status(&state, theme::palette(false))
            .1
            .contains("Recording 1:0"),
        "the indicator shows the native recording"
    );

    stub.set_status(sidenote_recorder::RecorderStatus::Finishing(native_id()));
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if matches!(
            state.native_live_snapshot().map(|live| live.live),
            Some(LiveStatus::Transcribing)
        ) {
            break;
        }
        if let Ok(event) = state.events_rx.recv_timeout(Duration::from_millis(100)) {
            state.apply_event(event);
        }
    }
    assert!(matches!(
        state.native_live_snapshot().map(|live| live.live),
        Some(LiveStatus::Transcribing)
    ));
    assert_eq!(
        hex::short_status(&state, theme::palette(false)).1,
        "Transcribing"
    );

    stub.set_status(sidenote_recorder::RecorderStatus::Idle);
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline
        && !matches!(
            state.hex.native_live.as_ref().map(|live| &live.live),
            Some(LiveStatus::Idle)
        )
    {
        if let Ok(event) = state.events_rx.recv_timeout(Duration::from_millis(100)) {
            state.apply_event(event);
        }
    }
    assert!(
        matches!(
            state.hex.native_live.as_ref().map(|live| &live.live),
            Some(LiveStatus::Idle)
        ),
        "the watcher publishes the idle transition through the UI event channel"
    );
    state.release_native_recorder();
    assert!(
        state.hex.native_watcher.is_none() && state.hex.native_recorder.is_none(),
        "release stops and joins the watcher, leaving no thread behind"
    );
}

fn resume_stages() -> Vec<String> {
    super::stop_tests::log_messages()
        .iter()
        .filter_map(|line| line.strip_prefix("recorder resume stage="))
        .map(str::to_owned)
        .collect()
}

#[test]
fn resume_logs_one_content_free_result_per_command() {
    use super::super::{RecordCommand, StartCommand, StartFailure, StartOutcome};
    let _scoped = crate::test_paths::scoped();
    let (mut state, _) = setup([], false);
    let private = "/private/Maple/Linden notes";
    let mut expected = Vec::new();
    for (outcome, stage) in [
        (Some(StartOutcome::Accepted), "command_accepted"),
        (
            Some(StartOutcome::AcceptedConfirmed(private.into())),
            "command_accepted",
        ),
        (Some(StartOutcome::Unchanged), "command_unchanged"),
        (
            Some(StartOutcome::Failed {
                kind: StartFailure::Busy,
                error: HexError::Failed {
                    code: Some(private.into()),
                    stderr_summary: private,
                },
            }),
            "command_refused:busy",
        ),
        (
            Some(StartOutcome::Failed {
                kind: StartFailure::Timeout,
                error: HexError::Timeout,
            }),
            "command_failed:timeout",
        ),
        (None, "command_failed:dispatch"),
    ] {
        let sequence = expected.len() as u64 + 1;
        state.hex.start_command = Some(StartCommand {
            resume: true,
            sequence,
            action: None,
            recording: Some(7),
            meeting: Some(private.into()),
            retired: false,
        });
        state.hex_apply(match outcome {
            Some(outcome) => Msg::StartDone(sequence, outcome),
            None => Msg::RecordDispatchFailed(RecordCommand::Start(sequence)),
        });
        state.hex_apply(Msg::StartDone(sequence, StartOutcome::Accepted));
        expected.push(stage);
        assert_eq!(resume_stages(), expected);
    }
    let live = crate::ui::live::Live::scene(crate::ui::live::Phase::Starting, None);
    state.hex.start_command = Some(StartCommand {
        resume: true,
        sequence: 10,
        action: None,
        recording: Some(live.recording_id),
        meeting: Some(private.into()),
        retired: false,
    });
    state.live = Some(live);
    state.hex_detach_start_command();
    state.hex_apply(Msg::StartDone(10, StartOutcome::Accepted));
    expected.push("command_failed:no_reply");
    assert_eq!(resume_stages(), expected);
    assert!(
        super::stop_tests::log_messages()
            .iter()
            .all(|line| !line.contains(private))
    );
}

#[test]
fn native_resume_logs_only_the_failure_category() {
    use sidenote_recorder::RecorderError;
    let _scoped = crate::test_paths::scoped();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    let (mut state, _) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());
    state.native_pause_recording();
    *stub.resume_error.lock().unwrap() = Some(RecorderError::Unsupported);
    state.native_resume_recording();
    *stub.resume_error.lock().unwrap() =
        Some(RecorderError::Device("/private/Maple/Linden notes".into()));
    state.native_resume_recording();
    assert_eq!(
        resume_stages(),
        ["command_refused:unsupported", "command_failed:device"]
    );
    assert!(state.native_paused());
}

#[test]
fn native_pause_and_resume_are_scoped_to_the_recording_id() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());
    state.live = Some(crate::ui::live::Live::scene(
        crate::ui::live::Phase::Recording,
        None,
    ));

    state.native_pause_recording();
    assert_eq!(stub.calls(), vec![(true, "1765262400000-7".to_owned())]);
    assert!(state.native_paused());
    assert_eq!(
        crate::ui::live::RecordingStatus::for_live(&state, state.live.as_ref()),
        crate::ui::live::RecordingStatus::Paused,
        "a backend-paused capture shows Paused without Hex"
    );

    use sidenote_recorder::RecorderBackend as _;
    let other = sidenote_recorder::RecordingId::new("1765262400000-9").unwrap();
    assert!(matches!(
        stub.pause(&other),
        Err(sidenote_recorder::RecorderError::NotRecording)
    ));
    assert_eq!(stub.calls().len(), 1, "the wrong id reached no pause");

    state.meeting_resume();
    assert_eq!(resume_stages(), ["command_accepted"]);
    assert_eq!(
        stub.calls(),
        vec![
            (true, "1765262400000-7".to_owned()),
            (false, "1765262400000-7".to_owned()),
        ]
    );
    assert!(!state.native_paused());

    state.meeting_pause();
    assert_eq!(
        stub.calls().last(),
        Some(&(true, "1765262400000-7".to_owned())),
        "the Pause button pauses capture instead of stopping the part"
    );

    state.release_native_recorder();
    assert!(state.hex.native_recorder.is_none());
    assert!(
        state.hex.native_watcher.is_none(),
        "no watcher outlives the released recorder"
    );
    assert!(
        !state.native_recording_active() && !state.native_confirmed_recording(),
        "a stale snapshot after release does not count as an active recording"
    );
}

#[test]
fn native_parts_sync_retries_adoption_once_the_manifest_lands() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(native_control_stub(
        sidenote_recorder::RecorderStatus::Recording {
            id: native_id(),
            started_at_ms: 1_765_262_400_000,
        },
    ));
    let root = sidenote::core::state_dir();
    let hex_dir = sidenote::core::meetings_dir();
    let meeting =
        sidenote::core::meeting_parts::Meeting::pending(&root, 1_765_262_400_000).unwrap();
    let meeting_id = meeting.id.clone();
    state.selected = Some(meeting_id.clone());
    assert!(state.parts_select());
    state.parts_confirm_start("1765262400000-7");
    let session = state.live.as_ref().unwrap().session.as_ref().unwrap();
    assert!(
        session.pending_start_ms.is_some(),
        "the immediate adoption misses before the manifest lands"
    );
    assert_eq!(session.pending_start_id.as_deref(), Some("1765262400000-7"));

    let part_dir = hex_dir.join("1765262400000-7");
    std::fs::create_dir_all(&part_dir).unwrap();
    std::fs::write(
        part_dir.join("manifest.json"),
        r#"{"id":"1765262400000-7","created_at_ms":1765262400000,"status":"recording","duration_ms":0}"#,
    )
    .unwrap();
    state.parts_sync();

    let live = state.live.as_ref().unwrap();
    let session = live.session.as_ref().unwrap();
    let rejection =
        session.adoption_rejection_reason(&root, &hex_dir, Some("1765262400000-7"), true);
    let adopted = (
        session.pending_start_ms,
        session.parts.last().map(|part| part.id.clone()),
        live.phase,
    );
    let record_dir = root.join("local/meeting-parts");
    let _ = std::fs::remove_file(record_dir.join(format!("{meeting_id}.json")));
    let _ = std::fs::remove_file(record_dir.join(format!("{meeting_id}.lock")));
    let _ = std::fs::remove_dir_all(root.join("local/meeting-inputs").join(&meeting_id));
    let _ = std::fs::remove_dir_all(&part_dir);
    assert_eq!(
        adopted.0, None,
        "adoption after the manifest lands was rejected: {rejection:?}"
    );
    assert_eq!(adopted.1.as_deref(), Some("1765262400000-7"));
    assert_eq!(adopted.2, crate::ui::live::Phase::Recording);
}

#[test]
fn native_resume_for_another_meeting_does_not_resume_the_active_recording() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    *stub
        .paused
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = true;
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());
    let root = sidenote::core::state_dir();
    let other = sidenote::core::meeting_parts::Meeting {
        id: "1765262402000-8".to_owned(),
        phase: sidenote::core::meeting_parts::Phase::Paused,
        parts: vec![sidenote::core::meeting_parts::Part {
            id: "1765262401000-8".to_owned(),
            started_ms: 1_765_262_401_000,
            duration_ms: 1_000,
        }],
        ..Default::default()
    };
    other.save(&root).unwrap();
    let active = sidenote::core::meeting_parts::Meeting {
        id: "1765262400000-10".to_owned(),
        phase: sidenote::core::meeting_parts::Phase::Recording,
        parts: vec![sidenote::core::meeting_parts::Part {
            id: "1765262400000-7".to_owned(),
            started_ms: 1_765_262_400_000,
            duration_ms: 1_000,
        }],
        ..Default::default()
    };
    let mut live = crate::ui::live::Live::scene(crate::ui::live::Phase::Paused, None);
    live.session = Some(active);
    state.live = Some(live);
    state.selected = Some(other.id.clone());

    state.meeting_resume();

    assert!(
        stub.calls().is_empty(),
        "resuming the saved meeting must not resume the active recording"
    );
    assert_eq!(state.hex.error, Some("Already recording"));
    assert!(
        *stub
            .paused
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    );

    let record_dir = root.join("local/meeting-parts");
    let _ = std::fs::remove_file(record_dir.join(format!("{}.json", other.id)));
    let _ = std::fs::remove_file(record_dir.join(format!("{}.lock", other.id)));
    let _ = std::fs::remove_dir_all(root.join("local/meeting-inputs").join(&other.id));
}

#[test]
fn native_generate_for_another_meeting_does_not_stop_the_active_recording() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());
    let other = sidenote::core::meeting_parts::Meeting {
        id: "1765262403000-9".to_owned(),
        phase: sidenote::core::meeting_parts::Phase::Paused,
        parts: vec![sidenote::core::meeting_parts::Part {
            id: "1765262401000-8".to_owned(),
            started_ms: 1_765_262_401_000,
            duration_ms: 1_000,
        }],
        ..Default::default()
    };
    let mut live = crate::ui::live::Live::scene(crate::ui::live::Phase::Paused, None);
    live.session = Some(other.clone());
    state.live = Some(live);
    state.selected = Some(other.id.clone());

    state.meeting_generate();

    assert!(
        stub.stop_calls().is_empty(),
        "generating notes for the saved meeting must not stop the active recording"
    );
    assert!(!state.hex_record_busy());
    assert_eq!(
        state.hex.error,
        Some("Wait for the recorder to finish all parts, then Generate notes again.")
    );

    let root = sidenote::core::state_dir();
    let record_dir = root.join("local/meeting-parts");
    let _ = std::fs::remove_file(record_dir.join(format!("{}.json", other.id)));
    let _ = std::fs::remove_file(record_dir.join(format!("{}.lock", other.id)));
    let _ = std::fs::remove_dir_all(root.join("local/meeting-inputs").join(&other.id));
}

#[test]
fn failed_stop_dispatch_keeps_recorder_for_retry() {
    crate::test_paths::isolate();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());

    state.apply_event(crate::ui::Event::Hex(Msg::RecordDispatchFailed(
        hex::RecordCommand::Stop(7),
    )));

    assert!(
        state.hex.native_recorder.is_some() && state.native_recording_active(),
        "a failed Stop dispatch must not release a running native recorder"
    );
    let _ = state.recorder_backend().stop(&native_id());
    assert_eq!(
        stub.stop_calls(),
        vec!["1765262400000-7".to_owned()],
        "the retry reaches the same retained backend"
    );
}

#[test]
fn stale_native_generation_after_release_is_ignored() {
    crate::test_paths::isolate();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());
    state.live = Some(crate::ui::live::Live::scene(
        crate::ui::live::Phase::Starting,
        None,
    ));
    state.start_native_watcher();
    let generation = state.hex.native_watcher_generation;
    assert_ne!(generation, 0, "starting a watcher bumps its generation");
    let mut stale = state.native_live_snapshot().expect("native snapshot");
    stale.generation = generation;

    state.release_native_recorder();
    assert!(state.hex.native_recorder.is_none());
    state.apply_native_live(stale.clone());
    assert!(
        state.hex.native_live.is_none(),
        "a snapshot from before release is ignored"
    );

    state.hex.native_recorder = Some(stub.clone());
    state.start_native_watcher();
    assert_ne!(state.hex.native_watcher_generation, generation);
    state.apply_native_live(stale);
    assert!(
        state.hex.native_live.is_none(),
        "a snapshot from an old generation is ignored under a new watcher"
    );
    state.release_native_recorder();
}

#[test]
fn resumed_pending_start_routes_pause_and_resume_to_native_backend() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let stub = native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id: native_id(),
        started_at_ms: 1_765_262_400_000,
    });
    *stub
        .paused
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = true;
    let (mut state, _client) = setup([], false);
    state.hex.native_recorder = Some(stub.clone());
    let meeting = sidenote::core::meeting_parts::Meeting {
        id: "1765262400000-10".to_owned(),
        phase: sidenote::core::meeting_parts::Phase::Paused,
        parts: vec![sidenote::core::meeting_parts::Part {
            id: "1765262399000-1".to_owned(),
            started_ms: 1_765_262_399_000,
            duration_ms: 1_000,
        }],
        pending_start_ms: Some(1_765_262_401_000),
        pending_start_id: Some("1765262400000-7".to_owned()),
        ..Default::default()
    };
    let meeting_id = meeting.id.clone();
    let mut live = crate::ui::live::Live::scene(crate::ui::live::Phase::Paused, None);
    live.session = Some(meeting);
    state.live = Some(live);
    state.selected = Some(meeting_id);

    state.meeting_resume();
    assert_eq!(
        stub.calls(),
        vec![(false, "1765262400000-7".to_owned())],
        "resume targets the confirmed pending part, not the last saved part"
    );

    state.meeting_pause();
    assert_eq!(
        stub.calls().last(),
        Some(&(true, "1765262400000-7".to_owned())),
        "pause targets the confirmed pending part, not the last saved part"
    );
    state.release_native_recorder();
}

#[test]
fn resume_starts_built_in_recording_with_hex_absent() {
    crate::test_paths::isolate();
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let stub = std::sync::Arc::new(StartRecordingStub {
        status: std::sync::Mutex::new(sidenote_recorder::RecorderStatus::Idle),
        starts: std::sync::Mutex::new(Vec::new()),
    });
    state.hex.native_recorder = Some(stub.clone());
    state.hex.status = Some(Err(HexError::HexNotRunning));
    state.hex.connection.expire_for_tests();
    let root = sidenote::core::state_dir();
    let mut meeting =
        sidenote::core::meeting_parts::Meeting::begin(&root, "1765262400000-11", 1_765_262_400_000)
            .unwrap();
    meeting.pause(&root).unwrap();
    let meeting_id = meeting.id.clone();
    let mut live = crate::ui::live::Live::scene(crate::ui::live::Phase::Paused, None);
    live.session = Some(meeting);
    state.live = Some(live);
    state.selected = Some(meeting_id);
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.meeting_resume();
    sidenote::recorder::set_native_ready_for_tests(None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.hex_record_busy() {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "resume start never completed");
        let event = state.events_rx.recv_timeout(left).unwrap();
        state.apply_event(event);
    }
    assert_eq!(resume_stages(), ["command_accepted"]);
    assert_eq!(
        stub.starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        1,
        "resume must start the built-in recorder with Hex absent"
    );
    assert!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|session| session.pending_start_ms.is_some()),
        "resume must admit the pending start"
    );
    state.release_native_recorder();
}

#[test]
fn live_output_is_unchanged_without_a_native_recording() {
    let (mut state, mut client) = setup([], true);
    client.poll(&mut state);
    assert!(state.native_live_snapshot().is_none());
    assert!(state.hex.native_watcher.is_none());
    let palette = theme::palette(false);
    assert_eq!(
        (
            hex::recording_id(&state),
            hex::recording_clock(&state),
            hex::recording_start_ms(&state),
            hex::part_elapsed_ms(&state),
            hex::short_status(&state, palette),
            hex::stop_blocked(&state),
            state.hex_status_unknown(),
            state.hex_recording(),
            crate::ui::live::RecordingStatus::for_live(&state, None),
        ),
        (
            Some("100-1".to_owned()),
            Some("0:01".to_owned()),
            None,
            Some(1000),
            (palette.warn, "Recording 0:01".to_owned()),
            None,
            false,
            true,
            crate::ui::live::RecordingStatus::Recording,
        )
    );
}

/// Zoom's microphone, with no sound playing. Each look takes ten seconds of the
/// scanner's clock, the most it accepts between two scans.
#[derive(Clone, Default)]
struct CallSounds {
    in_call: Arc<AtomicBool>,
    seconds: Arc<AtomicU64>,
    /// While a test holds this, a scan is stuck.
    stuck: Arc<Mutex<()>>,
}

impl AudioSessions for CallSounds {
    fn active_pids(&self, flow: Flow) -> Result<Vec<u32>, String> {
        drop(self.stuck.lock());
        if flow == Flow::Playback {
            return Ok(Vec::new());
        }
        self.seconds.fetch_add(10, Ordering::Relaxed);
        let in_call = self.in_call.load(Ordering::Relaxed);
        Ok(if in_call { vec![10] } else { Vec::new() })
    }

    fn processes(&self) -> Result<Vec<RunningProcess>, String> {
        Ok(vec![RunningProcess {
            pid: 10,
            parent: 4,
            name: "zoom.exe".into(),
            started: Some(1),
        }])
    }

    fn started(&self, _pid: u32) -> Option<u64> {
        None
    }

    fn app_id(&self, _pid: u32) -> Option<String> {
        None
    }

    fn own_pid(&self) -> u32 {
        9_000
    }
}

fn no_scanner() -> Option<(CallScanner, mpsc::Receiver<()>)> {
    panic!("no scanner may start here")
}

struct CallRig {
    sounds: CallSounds,
    wakes: mpsc::Receiver<()>,
}

impl CallRig {
    /// A Zoom call is on, Hex is not installed, and the scanner runs.
    fn new(state: &mut State) -> Self {
        Self::with_hex(state, Installation::Missing)
    }

    fn with_hex(state: &mut State, installation: Installation) -> Self {
        let sounds = CallSounds::default();
        sounds.in_call.store(true, Ordering::Relaxed);
        let (wake, wakes) = mpsc::channel();
        state.waker = Some(Arc::new(move || {
            let _ = wake.send(());
        }));
        state.hex.installation = installation;
        let rig = Self { sounds, wakes };
        state.update_call_detection(true, || rig.scanner(), Instant::now());
        rig
    }

    fn scanner(&self) -> Option<(CallScanner, mpsc::Receiver<()>)> {
        let (base, seconds) = (Instant::now(), self.sounds.seconds.clone());
        let clock = move || base + Duration::from_secs(seconds.load(Ordering::Relaxed));
        CallScanner::start_with(self.sounds.clone(), clock).ok()
    }

    fn seconds(&self) -> u64 {
        self.sounds.seconds.load(Ordering::Relaxed)
    }

    fn woken(&self) {
        let wake = self.wakes.recv_timeout(Duration::from_secs(10));
        wake.expect("a wake");
    }

    fn offer(&self, state: &mut State) -> OfferId {
        loop {
            update_calls(state);
            if let Some(NubPrompt::Offer { id, app, state, .. }) = state.call_detection.prompt {
                assert_eq!((app, state), ("zoom.us", PromptState::Open));
                return id;
            }
            self.woken();
        }
    }

    /// The scanner's offer, which waits for Hex and is not shown.
    fn held_offer(&self, state: &mut State) -> OfferId {
        loop {
            update_calls(state);
            assert_eq!(state.call_detection.prompt, None);
            if let Some(id) = scanned_offer(state) {
                return id;
            }
            self.woken();
        }
    }

    fn question(&self, state: &mut State) -> EndId {
        self.sounds.in_call.store(false, Ordering::Relaxed);
        loop {
            update_calls(state);
            if let Some(NubPrompt::CallOver { id, app, state, .. }) = state.call_detection.prompt {
                assert_eq!((app, state), ("zoom.us", PromptState::Open));
                return id;
            }
            self.woken();
        }
    }
}

fn update_calls(state: &mut State) {
    state.update_call_detection(true, no_scanner, Instant::now());
}

fn scanned_offer(state: &State) -> Option<OfferId> {
    let scanner = state.call_detection.scanner.as_ref()?;
    scanner.prompts().offer.map(|(id, ..)| id)
}

/// Hex's status with its Meetings switch on, off or not reported.
fn hex_status(client: &FakeControl, meetings: Option<bool>) -> EngineState {
    let Some(Ok(status)) = client.replies.front() else {
        panic!("setup queues one good reply first");
    };
    let mut status = status.clone();
    status.meeting_state = "idle".into();
    let answer = serde_json::json!({"features": {"meetings": meetings}, "labs": []});
    *status.labs = sidenote::hex_labs::Snapshot::status(&answer);
    status
}

fn offer_state(state: &State) -> Option<PromptState> {
    match state.call_detection.prompt {
        Some(NubPrompt::Offer { state, .. }) => Some(state),
        _ => None,
    }
}

fn accept_call(state: &mut State, id: OfferId) {
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.accept_call_offer(id);
    sidenote::recorder::set_native_ready_for_tests(None);
}

fn finish_call_start(state: &mut State) {
    loop {
        let event = state.events_rx.recv_timeout(Duration::from_secs(5));
        let event = event.expect("the start never completed");
        let done = matches!(&event, crate::ui::Event::Hex(Msg::StartDone(..)));
        state.apply_event(event);
        if done {
            return;
        }
    }
}

fn start_recording_stub() -> Arc<StartRecordingStub> {
    Arc::new(StartRecordingStub {
        status: Mutex::new(sidenote_recorder::RecorderStatus::Idle),
        starts: Mutex::new(Vec::new()),
    })
}

fn recording_stub(id: sidenote_recorder::RecordingId) -> Arc<NativeControlStub> {
    native_control_stub(sidenote_recorder::RecorderStatus::Recording {
        id,
        started_at_ms: 1_765_262_400_000,
    })
}

#[test]
fn calls_are_looked_for_only_when_asked_and_with_a_window() {
    let (mut state, _client) = setup([], false);
    assert!(!state.may_scan_for_calls(), "offers are off by default");
    state.update_call_detection(false, no_scanner, Instant::now());
    state.config.offer_to_record_calls = true;
    assert!(state.waker.is_none(), "as in a headless scene");
    assert!(!state.may_scan_for_calls());
}

#[test]
fn hex_leaves_calls_only_when_it_is_known_not_to_ask() {
    let (_state, client) = setup([], false);
    let failed = HexError::Failed {
        code: None,
        stderr_summary: "synthetic",
    };
    let answers = [
        (Ok(hex_status(&client, Some(false))), true),
        (Err(HexError::HexNotRunning), true),
        (Ok(hex_status(&client, Some(true))), false),
        (Ok(hex_status(&client, None)), false),
        (Err(HexError::Timeout), false),
        (Err(failed), false),
    ];
    for (case, (status, ours)) in answers.iter().enumerate() {
        assert_eq!(hex::leaves_calls_to_sidenote(status), *ours, "{case}");
    }
}

#[test]
fn an_offer_waits_for_one_fresh_answer_from_hex() {
    for (last_seen, now) in [(true, false), (false, true)] {
        let (mut state, client) = setup([], false);
        let old = Some(Ok(hex_status(&client, Some(last_seen))));
        state.hex.status = old.clone();
        let rig = CallRig::with_hex(&mut state, Installation::Incomplete);
        let id = rig.held_offer(&mut state);
        update_calls(&mut state);
        assert_eq!(state.call_detection.prompt, None);
        loop {
            let event = state.events_rx.recv_timeout(Duration::from_secs(20));
            if let crate::ui::Event::Hex(Msg::CallOffer(asked, _)) = event.expect("a read") {
                assert_eq!(asked, id);
                break;
            }
        }

        state.hex_apply(Msg::CallOffer(id, Ok(hex_status(&client, Some(now)))));
        update_calls(&mut state);
        let shown = (!now).then_some(PromptState::Open);
        assert_eq!(offer_state(&state), shown, "only the new answer counts");
        assert_eq!(scanned_offer(&state).is_some(), !now);
        state.hex_apply(Msg::CallOffer(id, Err(HexError::Timeout)));
        update_calls(&mut state);
        assert_eq!(offer_state(&state), shown, "it was answered already");
        let mut events = state.events_rx.try_iter();
        assert!(!events.any(|event| matches!(event, crate::ui::Event::Hex(Msg::CallOffer(..)))));

        assert!(state.hex.status == old, "the answer is for the offer alone");
        assert!(!state.on_hex() && !state.hex.busy_keys.contains("meetings.enabled"));
    }
}

#[test]
fn hex_is_not_asked_without_an_offer_or_without_hex() {
    let asked = |state: &State| {
        let mut events = state.events_rx.try_iter();
        events.any(|event| matches!(event, crate::ui::Event::Hex(Msg::CallOffer(..))))
    };
    let (mut state, _client) = setup([], false);
    state.hex.installation = Installation::Incomplete;
    state.update_call_detection(false, no_scanner, Instant::now());
    assert!(!asked(&state));
    let rig = CallRig::new(&mut state);
    rig.offer(&mut state);
    assert!(!asked(&state));
}

#[test]
fn the_first_answer_closes_an_offer_everywhere() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    state.decline_call_offer(id);
    assert_eq!(state.call_detection.prompt, None);
    accept_call(&mut state, id);
    update_calls(&mut state);
    assert_eq!(state.call_detection.prompt, None);
    assert!(state.hex.start_command.is_none());
    assert!(state.live.is_none());

    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    state.hex.native_recorder = Some(start_recording_stub());
    accept_call(&mut state, id);
    let sequence = state.hex_start_sequence();
    state.decline_call_offer(id);
    accept_call(&mut state, id);
    assert_eq!(offer_state(&state), Some(PromptState::Pending));
    assert_eq!(state.hex_start_sequence(), sequence);
    finish_call_start(&mut state);
    assert_eq!(state.call_detection.recording, Some(native_id()));
}

#[test]
fn a_status_read_after_an_accepted_offer_never_opens_the_hex_page() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    state.hex.native_recorder = Some(start_recording_stub());
    accept_call(&mut state, id);
    let off = hex_status(&client, Some(false));
    state.hex_status_at(Ok(off), client.now);
    assert!(!state.hex.meetings_setup_checked);
    assert!(!state.on_hex());
    finish_call_start(&mut state);
}

/// Opens a page other than Home with an unfinished question, or with an
/// annotation note being written.
fn work_elsewhere(state: &mut State, annotation: bool) {
    if annotation {
        let mut other = State::new();
        crate::ui::annotations::scene(&mut other, "annotation-drafting");
        std::mem::swap(&mut state.annotations, &mut other.annotations);
        assert!(state.annotations.open && state.annotations.working());
    } else {
        state.selected = Some("synthetic".into());
    }
    state.question = crate::ui::TextEdit::new("A synthetic question");
    state.drawer_open.set(true);
}

fn assert_work_kept(state: &State, annotation: bool) {
    assert_eq!(state.annotations.open, annotation);
    assert_eq!(state.annotations.working(), annotation);
    assert_eq!(state.selected.is_some(), !annotation);
    assert_eq!(state.question.text, "A synthetic question");
    assert!(state.drawer_open.get());
    assert!(!state.live_open);
}

#[test]
fn an_accepted_offer_records_without_changing_the_page() {
    let _scoped = crate::test_paths::scoped();
    for annotation in [false, true] {
        let (mut state, _client) = setup([], false);
        let rig = CallRig::new(&mut state);
        let id = rig.offer(&mut state);
        let stub = start_recording_stub();
        state.hex.native_recorder = Some(stub.clone());
        work_elsewhere(&mut state, annotation);
        accept_call(&mut state, id);
        assert_eq!(offer_state(&state), Some(PromptState::Pending));
        assert_work_kept(&state, annotation);
        finish_call_start(&mut state);
        assert_work_kept(&state, annotation);
        assert_eq!(state.call_detection.recording, Some(native_id()));
        assert_eq!(stub.starts.lock().unwrap().len(), 1);
    }
}

#[test]
fn new_meeting_shows_the_live_page_while_an_offers_start_waits() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    let stub = start_recording_stub();
    state.hex.native_recorder = Some(stub.clone());
    work_elsewhere(&mut state, false);
    accept_call(&mut state, id);
    assert!(!state.on_live());
    state.new_meeting();
    assert!(state.on_live());
    assert!(!state.drawer_open.get());
    finish_call_start(&mut state);
    assert!(state.on_live());
    assert_eq!(state.call_detection.recording, Some(native_id()));
    assert_eq!(stub.starts.lock().unwrap().len(), 1);
}

#[test]
fn a_waiting_new_meeting_goes_before_an_offer_and_shows_the_live_page() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    let stub = start_recording_stub();
    state.hex.native_recorder = Some(stub.clone());
    work_elsewhere(&mut state, false);
    state.hex.new_meeting_after_generate = true;
    accept_call(&mut state, id);
    assert_eq!(offer_state(&state), Some(PromptState::Failed));
    assert!(state.hex.start_command.is_none());
    assert_work_kept(&state, false);

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.live_sync();
    sidenote::recorder::set_native_ready_for_tests(None);
    assert!(!state.hex.new_meeting_after_generate);
    assert!(state.on_live());
    finish_call_start(&mut state);
    assert_eq!(stub.starts.lock().unwrap().len(), 1);
}

#[test]
fn turning_offers_off_with_one_open_never_waits_for_a_stuck_scan() {
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    let stuck = rig.sounds.stuck.lock().unwrap();
    let before = rig.seconds();
    let (changed, _) = state.update_call_detection(false, no_scanner, Instant::now());
    assert!(changed);
    assert_eq!(state.call_detection.prompt, None);
    assert!(state.call_detection.scanner.is_none());
    accept_call(&mut state, id);
    assert!(state.hex.start_command.is_none());

    let closed = state.call_detection.closed.clone().unwrap();
    drop(stuck);
    while !closed.load(Ordering::Acquire) {
        rig.woken();
    }
    assert!(rig.seconds() <= before + 10, "only the stuck scan ended");
    state.update_call_detection(true, || rig.scanner(), Instant::now());
    assert!(state.call_detection.scanner.is_some());
}

#[test]
fn a_second_scanner_waits_for_the_last_to_end() {
    let (mut state, _client) = setup([], false);
    state.call_detection.closed = Some(Arc::default());
    update_calls(&mut state);
    assert!(state.call_detection.scanner.is_none());
}

#[test]
fn an_offer_runs_out_thirty_seconds_after_it_is_shown() {
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    let shown = Instant::now() + Duration::from_secs(300);
    let after = |seconds| shown + Duration::from_secs(seconds);
    let (_, expires) = state.update_call_detection(true, no_scanner, shown);
    assert_eq!(expires, None, "it was not shown yet");
    state.call_offer_shown(id, shown);
    state.call_offer_shown(id, after(20));
    let (_, expires) = state.update_call_detection(true, no_scanner, after(29));
    assert_eq!(expires, Some(Duration::from_secs(1)));
    assert_eq!(offer_state(&state), Some(PromptState::Open));
    let (changed, _) = state.update_call_detection(true, no_scanner, after(30));
    assert!(changed);
    assert_eq!(state.call_detection.prompt, None);
    accept_call(&mut state, id);
    state.decline_call_offer(id);
    assert!(state.hex.start_command.is_none(), "an old offer is dead");
}

#[test]
fn a_recording_begun_by_hand_withdraws_the_offer_and_outlives_detection() {
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    let stub = recording_stub(native_id());
    state.hex.native_recorder = Some(stub.clone());
    accept_call(&mut state, id);
    assert!(state.hex.start_command.is_none());
    assert_eq!(state.call_detection.recording, Some(native_id()));
    assert_eq!(state.call_detection.prompt, None);

    state.update_call_detection(false, no_scanner, Instant::now());
    assert!(state.native_recording_active());
    assert!(stub.stop_calls().is_empty());
}

#[test]
fn a_refused_start_fails_the_offer_once() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    let refuses = native_control_stub(sidenote_recorder::RecorderStatus::Idle);
    state.hex.native_recorder = Some(refuses);
    accept_call(&mut state, id);
    assert_eq!(offer_state(&state), Some(PromptState::Pending));
    finish_call_start(&mut state);
    update_calls(&mut state);
    assert_eq!(offer_state(&state), Some(PromptState::Failed));
    accept_call(&mut state, id);
    assert!(state.hex.start_command.is_none(), "it is not tried again");
    state.decline_call_offer(id);
    update_calls(&mut state);
    assert_eq!(state.call_detection.prompt, None);
}

#[test]
fn another_recording_is_never_taken_for_the_accepted_one() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    state.hex.native_recorder = Some(start_recording_stub());
    accept_call(&mut state, id);
    let sequence = state.hex_start_sequence().expect("a start");
    let other = sidenote_recorder::RecordingId::new("1765262400000-9").unwrap();
    let calls = &mut state.call_detection;
    calls.start_confirmed(sequence + 1, other.as_str());
    assert_eq!(offer_state(&state), Some(PromptState::Pending));

    state.hex_detach_start_command();
    state.hex.native_recorder = Some(recording_stub(other.clone()));
    update_calls(&mut state);
    assert_eq!(offer_state(&state), Some(PromptState::Failed));
    assert_eq!(state.call_detection.recording, Some(other.clone()));
    finish_call_start(&mut state);
    assert_eq!(state.call_detection.recording, Some(other));
}

#[test]
fn an_ended_call_stops_only_its_own_recording_and_only_if_confirmed() {
    let _scoped = crate::test_paths::scoped();
    let (mut state, _client) = setup([], false);
    let rig = CallRig::new(&mut state);
    let id = rig.offer(&mut state);
    state.hex.native_recorder = Some(start_recording_stub());
    accept_call(&mut state, id);
    finish_call_start(&mut state);
    assert_eq!(state.call_detection.prompt, None);
    assert_eq!(state.call_detection.recording, Some(native_id()));
    let stub = recording_stub(native_id());
    state.hex.native_recorder = Some(stub.clone());
    let begun = rig.seconds();
    while rig.seconds() < begun + 20 {
        std::thread::sleep(Duration::from_millis(5));
    }

    let old = rig.question(&mut state);
    let shown = state.call_detection.prompt;
    rig.sounds.in_call.store(true, Ordering::Relaxed);
    let scanner = state.call_detection.scanner.as_ref().unwrap();
    while scanner.prompts().call_over.is_some() {
        rig.woken();
    }
    assert_eq!(state.call_detection.prompt, shown);
    state.stop_ended_call(old);
    assert!(!state.hex_stop_pending(), "the call came back");

    let new = rig.question(&mut state);
    state.stop_ended_call(old);
    state.keep_call_recording(old);
    assert!(!state.hex_stop_pending());
    state.stop_ended_call(new);
    assert!(state.hex_stop_pending());
    assert!(matches!(
        state.call_detection.prompt,
        Some(NubPrompt::CallOver {
            state: PromptState::Pending,
            ..
        })
    ));
    while stub.stop_calls().is_empty() {
        let event = state.events_rx.recv_timeout(Duration::from_secs(5));
        state.apply_event(event.expect("the stop never ran"));
    }
    assert_eq!(stub.stop_calls(), [native_id().as_str()]);
}
