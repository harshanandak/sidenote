use super::*;

fn next_recovery_event(state: &mut State, until: Instant) -> Result<Event, RecvTimeoutError> {
    loop {
        let event = state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))?;
        match event {
            // State::new launches these refreshes before the test starts the watcher.
            Event::Area { refresh: true, .. } | Event::MemoryRefreshed { .. } => {
                eprintln!("recovery fixture handled {}", event_description(&event));
                state.apply_event(event);
            }
            _ => return Ok(event),
        }
    }
}

fn event_description(event: &Event) -> String {
    match event {
        Event::Area { refresh, .. } => format!("Area(refresh={refresh})"),
        Event::MemoryRefreshed { .. } => "MemoryRefreshed".into(),
        Event::Hex(Msg::RecoveryStatus((_, result))) => format!("Hex::RecoveryStatus({result:?})"),
        Event::Hex(Msg::ObservedStatus((_, result))) => format!("Hex::ObservedStatus({result:?})"),
        Event::Hex(Msg::WatcherStopped) => "Hex::WatcherStopped".into(),
        Event::Hex(Msg::Caps(..)) => "Hex::Caps".into(),
        Event::Hex(msg) => format!("Hex message {:?}", std::mem::discriminant(msg)),
        other => format!("Event {:?}", std::mem::discriminant(other)),
    }
}

fn expire_status(state: &mut State) {
    let (_, status) = command_status_sample(state);
    state.apply_event(Event::Hex(Msg::ObservedStatus((
        Instant::now() - Duration::from_secs(11),
        status,
    ))));
    assert!(state.hex_status_unknown());
}

#[test]
fn recovery_retries_expired_status_through_tick() {
    if isolated_api_test("recovery::recovery_retries_expired_status_through_tick") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    state.waker = Some(std::sync::Arc::new(|| {}));
    let (commands, _watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    let mut tx = Tx::default();
    state.hex_connection_tick(&mut tx);
    assert!(!state.hex.connection.recovering, "the watcher is healthy");

    expire_status(&mut state);
    let window = WindowShown::new(false);
    state.hex_visibility(false);
    state.hex_connection_tick(&mut tx);
    assert!(!state.hex.connection.recovering, "the window is hidden");

    window.set(true);
    state.hex_visibility(true);
    api.data.lock().unwrap().status_timeout = true;
    state.hex_connection_tick(&mut tx);
    state.hex_connection_tick(&mut tx);
    let event = next_recovery_event(&mut state, Instant::now() + Duration::from_secs(2)).unwrap();
    assert!(
        matches!(
            &event,
            Event::Hex(Msg::RecoveryStatus((_, Err(HexError::Timeout))))
        ),
        "expected a recovery timeout, got {}",
        event_description(&event)
    );
    match next_recovery_event(&mut state, Instant::now() + Duration::from_millis(250)) {
        Err(RecvTimeoutError::Timeout) => {}
        Err(error) => panic!("checking for a duplicate recovery reply: {error}"),
        Ok(event) => panic!("unexpected extra event: {}", event_description(&event)),
    }
    state.apply_event(event);
    assert!(state.hex_status_unknown());
    assert_eq!(state.hex.connection.recovery_delay, Duration::from_secs(1));
    state.hex_connection_tick(&mut tx);
    assert!(!state.hex.connection.recovering, "backoff still applies");

    // Move the retry deadline forward without waiting on a wall-clock timer.
    state.hex.connection.recovery_at = Some(Instant::now());
    {
        let mut data = api.data.lock().unwrap();
        data.status_timeout = false;
        data.id = Some("200-2");
    }
    state.hex_connection_tick(&mut tx);
    let event = next_recovery_event(&mut state, Instant::now() + Duration::from_secs(2)).unwrap();
    assert!(
        matches!(&event, Event::Hex(Msg::RecoveryStatus((_, Ok(_))))),
        "expected a successful recovery reply, got {}",
        event_description(&event)
    );
    state.apply_event(event);
    state.hex_connection_tick(&mut tx);
    assert_eq!(recording_id(&state).as_deref(), Some("200-2"));
    assert!(!state.hex_status_unknown());
    assert_eq!(state.hex.connection.recovery_delay, Duration::ZERO);
}

#[test]
fn recovery_restarts_stopped_watcher_and_rejects_an_older_reply() {
    if isolated_api_test("recovery::recovery_restarts_stopped_watcher_and_rejects_an_older_reply") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let fresh = command_status_sample(&state);
    state.apply_event(Event::Hex(Msg::ObservedStatus(fresh)));
    state.waker = Some(std::sync::Arc::new(|| {}));
    let (commands, _watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    state.apply_event(Event::Hex(Msg::WatcherStopped));
    assert!(state.hex.visibility.is_none());

    // A dead watcher needs replacing even while its last sample is fresh.
    assert!(!state.hex_status_unknown());
    state.hex_connection_tick(&mut Tx::default());
    assert!(state.hex.visibility.is_some());
    let mut recovery = None;
    let mut observed = false;
    let until = Instant::now() + Duration::from_secs(2);
    while recovery.is_none() || !observed {
        let event = next_recovery_event(&mut state, until).unwrap();
        match event {
            Event::Hex(Msg::RecoveryStatus((_, Ok(_)))) => recovery = Some(event),
            Event::Hex(Msg::ObservedStatus((_, Ok(_)))) => {
                state.apply_event(event);
                observed = true;
            }
            other => panic!(
                "expected a successful sample from the restarted watcher or recovery, got {}",
                event_description(&other)
            ),
        }
    }
    api.data.lock().unwrap().id = None;
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    state.apply_event(recovery.unwrap());
    assert!(!state.hex_recording());
    assert!(!state.ask_live_meeting());
    assert!(!state.hex_status_unknown());
}

/// Answers `window_shown` for one test and puts the real query back afterwards.
struct WindowShown(Option<bool>);
impl WindowShown {
    fn new(shown: bool) -> Self {
        Self(crate::ui::hex::TEST_WINDOW_SHOWN.replace(Some(shown)))
    }
    fn set(&self, shown: bool) {
        crate::ui::hex::TEST_WINDOW_SHOWN.set(Some(shown));
    }
}
impl Drop for WindowShown {
    fn drop(&mut self) {
        crate::ui::hex::TEST_WINDOW_SHOWN.set(self.0);
    }
}

#[test]
fn a_pre_show_sample_pauses_the_watcher_and_the_clock() {
    if isolated_api_test("recovery::a_pre_show_sample_pauses_the_watcher_and_the_clock") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let window = WindowShown::new(true);
    state.hex_visibility(false);
    let (commands, watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    assert_eq!(watcher.try_recv(), Ok(true));
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));

    window.set(false);
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    assert!(!state.hex.visible, "a pre-show sample pauses the watcher");
    assert_eq!(watcher.try_recv(), Ok(false));
    state.hex.connection.expire_for_tests();
    state
        .hex
        .connection
        .hide_for_tests(super::super::STALE_LIMIT + Duration::from_secs(1));
    assert!(
        !state.hex.connection.expired(),
        "and freezes the clock with it, however old the sample is"
    );

    window.set(true);
    state.hex_connection_tick(&mut Tx::default());
    assert!(state.hex.visible, "the frame tick resumes the watcher");
    assert_eq!(
        watcher.try_recv(),
        Ok(true),
        "a resume asks for one sample at once"
    );
    assert!(
        !state.hex.connection.expired(),
        "the pause cannot expire the connection before the next sample"
    );
}

#[test]
fn a_pause_moves_the_clock_so_the_resume_does_not_expire() {
    if isolated_api_test("recovery::a_pause_moves_the_clock_so_the_resume_does_not_expire") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let (commands, _watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));

    state.hex_visibility(false);
    state.hex.connection.expire_for_tests();
    state
        .hex
        .connection
        .hide_for_tests(super::super::STALE_LIMIT + Duration::from_secs(1));
    assert!(
        !state.hex.connection.expired(),
        "a paused watcher never expires the connection"
    );
    assert!(
        state.hex.connection.age() <= super::super::STALE_LIMIT,
        "the ages are frozen at the pause, not the wall clock"
    );

    state.hex_visibility(true);
    assert!(
        !state.hex.connection.expired(),
        "the resume hands back the time the pause froze"
    );
}

#[test]
fn a_tray_start_leaves_the_watcher_paused() {
    if isolated_api_test("recovery::a_tray_start_leaves_the_watcher_paused") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let _window = WindowShown::new(false);
    state.hex_visibility(false);
    let (commands, watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    assert_eq!(watcher.try_recv(), Ok(true));

    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    assert!(
        !state.hex.visible,
        "the first hidden look pauses the watcher"
    );
    assert_eq!(watcher.try_recv(), Ok(false));
    let mut tx = Tx::default();
    state.hex_connection_tick(&mut tx);
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    state.hex_connection_tick(&mut tx);
    assert!(!state.hex.visible, "a window that never shows stays paused");
    assert_eq!(
        watcher.try_recv(),
        Err(TryRecvError::Empty),
        "nothing resumes a window that is never shown"
    );
    state.hex.connection.expire_for_tests();
    let mut recheck = Tx::default();
    state.hex_connection_tick(&mut recheck);
    assert!(
        !state.hex.visible,
        "a recheck tick does not resume a window that is never shown"
    );
    assert!(
        !state.hex.connection.expired(),
        "only the paused gate hides an answer already past the limit while paused"
    );
    assert!(
        scheduled_a_wake(&recheck),
        "a paused tick schedules the 1s window recheck wake, got {recheck:?}"
    );
}

#[test]
fn a_paused_watcher_resumes_when_its_recheck_finds_the_window_shown() {
    if isolated_api_test(
        "recovery::a_paused_watcher_resumes_when_its_recheck_finds_the_window_shown",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let window = WindowShown::new(false);
    state.hex_visibility(false);
    let (commands, watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    assert_eq!(watcher.try_recv(), Ok(true));
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    assert!(!state.hex.visible, "the hidden look pauses the watcher");
    assert_eq!(watcher.try_recv(), Ok(false));

    let mut tx = Tx::default();
    state.hex_connection_tick(&mut tx);
    assert!(
        scheduled_a_wake(&tx),
        "the paused tick schedules a recheck within about 1s, got {tx:?}"
    );
    assert!(!state.hex.visible, "still hidden, still paused");
    assert_eq!(
        watcher.try_recv(),
        Err(TryRecvError::Empty),
        "the recheck wake makes no Hex call while the window stays hidden"
    );

    window.set(true);
    state.hex_connection_tick(&mut Tx::default());
    assert!(
        state.hex.visible,
        "the recheck tick resumes the watcher once shown, with no focus event and no frame"
    );
    assert_eq!(
        watcher.try_recv(),
        Ok(true),
        "a resume asks for one sample at once"
    );
}

#[test]
fn an_expired_visible_connection_asks_for_a_sample() {
    if isolated_api_test("recovery::an_expired_visible_connection_asks_for_a_sample") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let _window = WindowShown::new(true);
    state.waker = Some(std::sync::Arc::new(|| {}));
    let (commands, _watcher) = mpsc::channel();
    state.hex.visibility = Some(commands);
    state.hex_visibility(true);
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    state.hex.connection.expire_for_tests();
    assert!(state.hex.connection.expired());
    state.hex_connection_tick(&mut Tx::default());
    let event = next_recovery_event(&mut state, Instant::now() + Duration::from_secs(2)).unwrap();
    assert!(
        matches!(&event, Event::Hex(Msg::RecoveryStatus((_, Ok(_))))),
        "expected a fresh sample, got {}",
        event_description(&event)
    );
}

#[test]
fn an_expired_answer_does_not_start_polling_when_no_watcher_ran() {
    if isolated_api_test("recovery::an_expired_answer_does_not_start_polling_when_no_watcher_ran") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let _window = WindowShown::new(true);
    state.waker = Some(std::sync::Arc::new(|| {}));
    state.hex_visibility(true);
    expire_status(&mut state);
    state.hex_connection_tick(&mut Tx::default());
    assert!(state.hex.visibility.is_none());
    assert!(!state.hex.connection.recovering);
}

/// The recheck is anchored to the pause, so its exact wait depends on the real clock here;
/// the anchored durations are pinned in `connection/tests.rs`.
fn scheduled_a_wake(tx: &Tx) -> bool {
    let debug = format!("{tx:?}");
    debug.contains("wakes: [") && !debug.contains("wakes: []")
}
