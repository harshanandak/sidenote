use super::*;

pub(super) type InstallVerifier = Box<dyn FnOnce() -> (Installation, Option<&'static str>) + Send>;

const CHECK_FAILED: &str = "Could not check Hex. Open Settings > Recording and check again.";
pub(super) fn install_scene() -> bool {
    rune::tooling::headless_run().is_some()
}

impl State {
    pub(in crate::ui) fn enable_hex_meetings(&mut self) -> bool {
        if super::super::isolated()
            || !meetings_can_try(&self.hex)
            || self.hex.busy_keys.contains("meetings.enabled")
        {
            return false;
        }
        self.hex.busy_keys.insert("meetings.enabled".into());
        self.hex.row_errors.remove("meetings.enabled");
        self.hex_spawn(|engine| Msg::Meetings(engine.enable_meetings()));
        true
    }

    pub fn hex_needs_install(&self) -> bool {
        self.hex.installation == Installation::Missing
    }

    pub(super) fn hex_refresh_installation(&mut self) {
        if !cfg!(test) && !install_scene() && self.hex.install != InstallState::Failed(CHECK_FAILED)
        {
            self.hex_check_installation(|| (sidenote::desktop::detect_hex_installation(), None));
        }
    }

    pub(super) fn hex_check_installation(
        &mut self,
        verify: impl FnOnce() -> (Installation, Option<&'static str>) + Send + 'static,
    ) {
        if self.hex.install_check_pending {
            self.hex.install_recheck = Some(Box::new(verify));
        } else if !self.hex.install_busy() {
            let failure = (Installation::Checking, Some(CHECK_FAILED));
            self.hex.install_check_pending = self.hex_spawn(move |_| {
                let (installation, error) =
                    catch_unwind(AssertUnwindSafe(verify)).unwrap_or(failure);
                Msg::Installation(installation, error)
            });
            if !self.hex.install_check_pending {
                self.hex_installation_checked(Installation::Checking, Some(CHECK_FAILED));
            }
        }
    }
    pub(in crate::ui) fn hex_installation_checked(
        &mut self,
        installation: Installation,
        error: Option<&'static str>,
    ) -> bool {
        let pending = std::mem::take(&mut self.hex.install_check_pending);
        if let Some(verify) = self.hex.install_recheck.take() {
            self.hex_check_installation(verify);
            return true;
        }
        let changed = pending || self.hex.installation != installation || error.is_some();
        self.hex.installation = installation;
        if let Some(error) = error {
            self.hex.install = InstallState::Failed(error);
        }
        if self.hex.installation != Installation::Checking
            && std::mem::take(&mut self.hex.setup_on_missing)
            && self.hex_needs_install()
            && self.page() == super::super::nav::Page::Home
        {
            self.open_hex();
            self.hex.section = Section::Dictation;
        }
        let loading = self.hex.data_loading;
        self.hex_refresh_if_due();
        changed || loading != self.hex.data_loading
    }
}

/// None means no step, false means manual instructions, true allows an explicit supported write.
pub(super) fn meetings_step(h: &HexState) -> Option<bool> {
    (h.state()?.labs.state("meetings") == Some(false)).then(|| {
        h.can(Feature::SettingsGet)
            && h.can(Feature::SettingsSet)
            && sidenote::hex_labs::meetings_setting_can_enable(&h.settings)
    })
}

/// Meetings is off and the write may work; `enable_meetings` checks an unloaded settings list.
pub(super) fn meetings_can_try(h: &HexState) -> bool {
    match meetings_step(h) {
        Some(true) => true,
        Some(false) => {
            h.settings.is_empty() && h.can(Feature::SettingsGet) && h.can(Feature::SettingsSet)
        }
        None => false,
    }
}

/// A recording or a start getting underway blocks the automatic Meetings enable.
pub(super) fn meetings_auto_start_blocked(s: &State) -> bool {
    s.hex_recording()
        || s.pending_recording_start()
        || s.hex.record_busy
        || s.hex.start_command.is_some()
        || s.hex.start_observation.is_some()
        || s.hex_stop_pending()
}

/// The manual steps stay hidden while Sidenote may still turn Meetings on: an enable is in
/// flight, or this lease has a try left and no backoff, unsupported write, failed lookup or
/// recording/start block.
pub(super) fn meetings_auto_pending(s: &State) -> bool {
    let h = &s.hex;
    if h.busy_keys.contains("meetings.enabled") {
        return true;
    }
    if meetings_auto_start_blocked(s) {
        return false;
    }
    let backoff = h.meetings_auto_retry_at > Some(Instant::now());
    let unknown = h.caps_loading || h.caps.is_none() && h.caps_retry_at.is_none();
    h.meetings_auto_failures < 2
        && !backoff
        && h.meetings_auto_lease != Some(h.meetings_auto_lease_id())
        && (meetings_can_try(h) || unknown)
}

#[cfg(test)]
mod tests {
    use super::super::notes_stop_tests::set_listener_ready;
    use super::*;

    #[test]
    fn meetings_off_requires_setup_and_only_offers_a_supported_writable_command() {
        let fixture: Fixture =
            serde_json::from_str(include_str!("../../../tools/ui-fixtures/hex.json")).unwrap();
        let mut hex = HexState {
            status: Some(Ok(EngineState {
                running: true,
                version: "3.4.0".into(),
                protocol: sidenote::hex_engine::PROTOCOL,
                recording: None,
                meeting_state: "idle".into(),
                dictating: Some(false),
                capture_state: "idle".into(),
                model: fixture.model,
                labs: Box::new(sidenote::hex_labs::Snapshot::status(&serde_json::json!({
                    "features": {"meetings": false}, "labs": []
                }))),
            })),
            ..HexState::default()
        };
        assert_eq!(meetings_step(&hex), Some(false));
        hex.caps = Some(
            [
                (Feature::SettingsGet, Support::Supported),
                (Feature::SettingsSet, Support::Supported),
            ]
            .into(),
        );
        assert_eq!(meetings_step(&hex), Some(false));
        hex.settings = vec![serde_json::from_value(serde_json::json!({
            "key": "meetings.enabled", "value": false, "kind": "bool", "writable": true, "available": true
        })).unwrap()];
        assert_eq!(meetings_step(&hex), Some(true));
        for support in [Support::Unsupported, Support::Unknown] {
            hex.caps
                .as_mut()
                .unwrap()
                .insert(Feature::SettingsSet, support);
            assert_eq!(meetings_step(&hex), Some(false));
        }
        hex.caps
            .as_mut()
            .unwrap()
            .insert(Feature::SettingsSet, Support::Supported);
        hex.settings[0].writable = false;
        assert_eq!(meetings_step(&hex), Some(false));
        hex.settings[0].writable = true;
        hex.settings[0].available = Some(false);
        assert_eq!(meetings_step(&hex), Some(false));
        hex.status
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .labs
            .states
            .insert("meetings".into(), Some(true));
        assert_eq!(meetings_step(&hex), None);
        hex.status
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .labs
            .states
            .clear();
        assert_eq!(meetings_step(&hex), None);
        hex.status = Some(Err(HexError::HexNotRunning));
        assert_eq!(meetings_step(&hex), None);
    }

    fn auto_state() -> State {
        crate::test_paths::isolate();
        let mut state = State::new();
        (state.events_tx, state.events_rx) = std::sync::mpsc::channel();
        set_listener_ready(&mut state, true);
        state.hex.caps = Some(
            [
                (Feature::SettingsGet, Support::Supported),
                (Feature::SettingsSet, Support::Supported),
            ]
            .into(),
        );
        state.hex.caps_version = Some("test".into());
        state.hex.installation = Installation::Incomplete;
        state.hex.settings = vec![
            serde_json::from_value(serde_json::json!({
                "key": "meetings.enabled", "value": false,
                "kind": "bool", "writable": true, "available": true
            }))
            .unwrap(),
        ];
        state
    }

    fn off(recording: bool) -> EngineState {
        EngineState {
            running: true,
            version: "test".into(),
            protocol: sidenote::hex_engine::PROTOCOL,
            recording: recording.then(|| Recording {
                id: Some("100-1".into()),
                title: None,
                since: None,
                elapsed_seconds: Some(1),
                started_at_ms: None,
            }),
            meeting_state: if recording { "recording" } else { "idle" }.into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: serde_json::from_str("{}").unwrap(),
            labs: Box::new(sidenote::hex_labs::Snapshot::status(&serde_json::json!({
                "features": {"meetings": false}, "labs": []
            }))),
        }
    }

    fn on() -> EngineState {
        let mut state = off(false);
        state.labs = Box::new(sidenote::hex_labs::Snapshot::status(&serde_json::json!({
            "features": {"meetings": true}, "labs": []
        })));
        state
    }

    /// Waits for the spawned enable call's result; other Hex calls may post events too.
    fn discard_auto_call(state: &mut State) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let event = state.events_rx.recv_timeout(left).unwrap();
            if matches!(event, Event::Hex(Msg::Meetings(_))) {
                return;
            }
        }
    }

    /// No enable call started: busy is set synchronously when one does, and none is queued.
    fn assert_no_auto_call(state: &mut State) {
        assert!(!state.hex.busy_keys.contains("meetings.enabled"));
        while let Ok(event) = state.events_rx.try_recv() {
            assert!(!matches!(event, Event::Hex(Msg::Meetings(_))));
        }
    }

    #[test]
    fn auto_enable_turns_meetings_off_into_on_with_one_call() {
        let mut state = auto_state();
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(state.hex.busy_keys.contains("meetings.enabled"));
        assert!(state.hex.meetings_auto_lease.is_some());
        let (_, words) = super::super::indicator(&state, crate::ui::theme::palette(false));
        assert_eq!(words, super::super::recorder_state(&state).label());
        assert!(!words.contains("Hex"));
        assert_eq!(
            super::super::recorder_start_block_reason(&state),
            super::super::native_start_block_reason(
                &state,
                sidenote::recorder::native_availability()
            )
        );
        discard_auto_call(&mut state);
        state.hex_apply(Msg::Meetings(Ok((std::time::Instant::now(), on()))));
        assert!(!state.hex.busy_keys.contains("meetings.enabled"));
        assert_eq!(state.hex.meetings_auto_failures, 0);
        assert!(!state.hex.row_errors.contains_key("meetings.enabled"));
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(!state.hex.busy_keys.contains("meetings.enabled"));
        // Turned off again on the same lease: no second call, and no false "getting ready".
        assert_no_auto_call(&mut state);
        assert!(!meetings_auto_pending(&state));
        let (_, words) = super::super::indicator(&state, crate::ui::theme::palette(false));
        assert_eq!(words, super::super::recorder_state(&state).label());
    }

    #[test]
    fn auto_runs_before_the_settings_list_loads() {
        let mut state = auto_state();
        state.hex.settings.clear();
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(state.hex.busy_keys.contains("meetings.enabled"));
        assert!(meetings_auto_pending(&state));
        discard_auto_call(&mut state);
        state.hex_apply(Msg::Meetings(Err(HexError::unsupported(
            sidenote::hex_engine::CompatibilityReason::MeetingsSetupUnavailable,
        ))));
        assert_eq!(state.hex.meetings_auto_failures, 2);
        assert!(!meetings_auto_pending(&state));
    }

    #[test]
    fn auto_failure_is_plain_and_backs_off_until_retry_ends() {
        let mut state = auto_state();
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(state.hex.busy_keys.contains("meetings.enabled"));
        discard_auto_call(&mut state);
        state.hex_apply(Msg::Meetings(Err(HexError::Failed {
            code: None,
            stderr_summary: "synthetic",
        })));
        assert_eq!(state.hex.meetings_auto_failures, 1);
        assert_eq!(
            state.hex.row_errors["meetings.enabled"],
            "Hex could not do that."
        );
        assert!(state.hex.meetings_auto_retry_at.is_some());
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(!state.hex.busy_keys.contains("meetings.enabled"));
        assert_no_auto_call(&mut state);
        assert!(!meetings_auto_pending(&state));
        assert!(!state.hex.meetings_setup_checked);
        state.hex.meetings_auto_retry_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(state.hex.busy_keys.contains("meetings.enabled"));
    }

    #[test]
    fn auto_skips_active_and_pending_recordings() {
        let mut active = auto_state();
        active.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(true)))));
        assert!(!active.hex.busy_keys.contains("meetings.enabled"));
        assert!(active.hex.meetings_auto_lease.is_none());

        let mut pending = auto_state();
        pending.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Starting,
            None,
        ));
        pending.live.as_mut().unwrap().session = Some(sidenote::core::meeting_parts::Meeting {
            id: "100-1".into(),
            pending_start_ms: Some(1),
            ..Default::default()
        });
        assert!(pending.pending_recording_start());
        pending.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(!pending.hex.busy_keys.contains("meetings.enabled"));
        assert!(pending.hex.meetings_auto_lease.is_none());
    }

    #[test]
    fn auto_pending_false_during_recordings() {
        let mut active = auto_state();
        active.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(true)))));
        assert!(!active.hex.busy_keys.contains("meetings.enabled"));
        assert!(!meetings_auto_pending(&active));
        assert_no_auto_call(&mut active);

        let mut pending = auto_state();
        pending.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Starting,
            None,
        ));
        pending.live.as_mut().unwrap().session = Some(sidenote::core::meeting_parts::Meeting {
            id: "100-1".into(),
            pending_start_ms: Some(1),
            ..Default::default()
        });
        assert!(pending.pending_recording_start());
        pending.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(!pending.hex.busy_keys.contains("meetings.enabled"));
        assert!(!meetings_auto_pending(&pending));
        assert_no_auto_call(&mut pending);
    }

    #[test]
    fn auto_failures_reset_on_new_lease() {
        let mut state = auto_state();
        for attempt in 1..=2 {
            state.hex.meetings_auto_retry_at =
                Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
            state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
            assert!(
                state.hex.busy_keys.contains("meetings.enabled"),
                "attempt {attempt}"
            );
            discard_auto_call(&mut state);
            state.hex_apply(Msg::Meetings(Err(HexError::Failed {
                code: None,
                stderr_summary: "synthetic",
            })));
        }
        assert_eq!(state.hex.meetings_auto_failures, 2);
        assert!(!meetings_auto_pending(&state));
        // A restart changes the lease without a stopped sample in between.
        let mut next = off(false);
        next.version = "test-2".into();
        state.hex.caps_version = Some("test-2".into());
        assert!(state.hex.meetings_auto_retry_at.is_some());
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(next))));
        assert_eq!(state.hex.meetings_auto_failures, 0);
        assert!(state.hex.meetings_auto_retry_at.is_none());
        assert!(state.hex.busy_keys.contains("meetings.enabled"));
        assert!(meetings_auto_pending(&state));
        discard_auto_call(&mut state);
    }

    #[test]
    fn second_auto_failure_stops_retrying_and_shows_manual_setup() {
        let mut state = auto_state();
        for attempt in 1..=2 {
            state.hex.meetings_auto_retry_at =
                Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
            state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
            assert!(
                state.hex.busy_keys.contains("meetings.enabled"),
                "attempt {attempt}"
            );
            discard_auto_call(&mut state);
            state.hex_apply(Msg::Meetings(Err(HexError::Failed {
                code: None,
                stderr_summary: "synthetic",
            })));
        }
        assert_eq!(state.hex.meetings_auto_failures, 2);
        state.hex.meetings_auto_retry_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(!state.hex.busy_keys.contains("meetings.enabled"));
        assert_no_auto_call(&mut state);
        assert!(!meetings_auto_pending(&state));
        let (_, words) = super::super::indicator(&state, crate::ui::theme::palette(false));
        assert_eq!(words, super::super::recorder_state(&state).label());
    }

    #[test]
    fn manual_only_hex_never_claims_to_get_ready() {
        let mut state = auto_state();
        state.hex.caps = Some([(Feature::SettingsGet, Support::Supported)].into());
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(!state.hex.busy_keys.contains("meetings.enabled"));
        assert!(!meetings_auto_pending(&state));
        assert_eq!(
            super::super::recorder_start_block_reason(&state),
            super::super::native_start_block_reason(
                &state,
                sidenote::recorder::native_availability()
            )
        );
        state.hex.caps = None;
        state.hex.caps_retry_at = Some(std::time::Instant::now());
        assert!(!meetings_auto_pending(&state));
    }

    #[test]
    fn auto_runs_at_most_once_per_lease() {
        let mut state = auto_state();
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert!(state.hex.busy_keys.contains("meetings.enabled"));
        discard_auto_call(&mut state);
        // Even with the first call's result lost, the same lease never gets a second call.
        state.hex.busy_keys.remove("meetings.enabled");
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert_no_auto_call(&mut state);
    }

    /// A retired start with Hex installed but closed, rendered for a real press.
    fn retry_runtime(failure: &'static str) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        (state.events_tx, state.events_rx) = std::sync::mpsc::channel();
        set_listener_ready(&mut state, true);
        state.hex.installation = Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        };
        state.hex.install = InstallState::Idle;
        state.hex.caps = Some(
            [
                (Feature::RecordStart, Support::Supported),
                (Feature::SettingsGet, Support::Supported),
                (Feature::SettingsSet, Support::Supported),
            ]
            .into(),
        );
        state.hex.caps_version = Some("test".into());
        state.hex.start_recheck_after = Some(std::time::Instant::now());
        state.hex.retry_start = Some(failure);
        state.hex.error = Some(failure);
        state.hex.status = Some(Err(HexError::HexNotRunning));
        let mut rt =
            rune::Runtime::new(state, crate::ui::view, (960.0, 720.0), rune::Env::default());
        rt.frame(0.0);
        assert!(
            rt.find("hex-start-retry").is_some(),
            "the retired start must offer Retry"
        );
        rt
    }

    fn tap(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
    }

    #[test]
    fn error_bar_retry_starts_a_new_meeting() {
        let mut rt = retry_runtime("The recording did not start.");
        tap(&mut rt, "hex-start-retry");
        assert_eq!(
            super::super::recorder_start_block_reason(&rt.state),
            super::super::native_start_block_reason(
                &rt.state,
                sidenote::recorder::native_availability()
            )
        );
        while let Ok(event) = rt.state.events_rx.try_recv() {
            rt.update(|s, _| s.apply_event(event));
        }
        rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(on())))));
        rt.frame(0.2);
        assert_eq!(
            super::super::recorder_start_block_reason(&rt.state),
            super::super::native_start_block_reason(
                &rt.state,
                sidenote::recorder::native_availability()
            ),
            "Hex coming up changes nothing"
        );
        let texts: Vec<String> = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect();
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("Could not check Hex")),
            "the press never reports a failed check"
        );
    }
}
