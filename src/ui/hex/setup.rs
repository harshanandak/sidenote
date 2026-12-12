use super::*;
use crate::ui::widgets::{ButtonRole, button};
use sidenote::hex_install;

const CHECK_FAILED: &str =
    "Could not check Hex. Open Settings > Hex and dictation and check again.";
const OPEN_HEX_SPAWN_FAILED: &str = "Could not open Hex. Open it from the Start menu.";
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

    fn recheck_hex_meetings(&mut self) {
        if super::super::isolated() || self.hex.busy_keys.contains("meetings.enabled") {
            return;
        }
        self.hex.data_dirty = true;
        self.hex_refresh_if_due();
        self.hex_spawn(|engine| Msg::ObservedStatus(sample_status(|| engine.status())));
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
        if !self.hex.install_busy() {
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
        let changed = std::mem::take(&mut self.hex.install_check_pending)
            || self.hex.installation != installation
            || error.is_some();
        self.hex.installation = installation;
        if let Some(error) = error {
            self.hex.install = InstallState::Failed(error);
            if error == OPEN_HEX_SPAWN_FAILED {
                self.hex.launch_failed = true;
            }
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

    fn install_hex(&mut self) {
        if install_scene() || self.hex.running() || self.hex.install_busy() {
            return;
        }
        if !self.hex.install.begin(&self.hex.installation) {
            return;
        }
        let events = self.events_tx.clone();
        let waker = self.waker.clone();
        if thread::Builder::new()
            .name("hex-install".into())
            .spawn(move || {
                hex_install::install_after_click(|state| {
                    let installation = (!state.busy()).then(hex_install::detect);
                    let _ = events.send(Event::Hex(Msg::Install(state, installation)));
                    if let Some(waker) = &waker {
                        waker();
                    }
                });
            })
            .is_err()
        {
            self.hex.install = InstallState::Failed("Could not start Hex setup. Try again.");
        }
    }

    #[cfg(windows)]
    pub(in crate::ui) fn open_installed_hex(&mut self) {
        // Tests never launch a process: the policy is tested on its own, as on Linux.
        if cfg!(test)
            || install_scene()
            || !matches!(self.hex.installation, Installation::Installed { .. })
        {
            return;
        }
        self.hex_check_installation(|| {
            use std::{
                os::windows::process::CommandExt,
                process::{Command, Stdio},
            };
            let installation = hex_install::detect();
            let failed = matches!(&installation, Installation::Installed { exe, .. }
                if Command::new(exe)
                    .arg("app")
                    .creation_flags(0x08000000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .is_err());
            let error = failed.then_some(OPEN_HEX_SPAWN_FAILED);
            (installation, error)
        });
    }

    #[cfg(windows)]
    fn hex_download_page(&mut self) {
        if super::super::isolated() {
            return;
        }
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let url: Vec<u16> = hex_install::DOWNLOAD_PAGE
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
        // SAFETY: both strings are NUL-terminated and live through this call; URL is constant.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                url.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            self.hex.install = InstallState::Failed(
                "Could not open the download page. Visit github.com/anomalyco/hex/releases.",
            );
        }
    }
    #[cfg(not(windows))]
    pub(in crate::ui) fn open_installed_hex(&mut self) {}
    #[cfg(not(windows))]
    fn hex_download_page(&mut self) {
        self.hex.install = InstallState::Failed("Hex installation is unavailable on Linux.");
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

fn meetings_card(s: &State, p: Palette) -> Option<El> {
    if meetings_auto_pending(s) {
        return None;
    }
    let can_enable = meetings_step(&s.hex)?;
    let busy = s.hex.busy_keys.contains("meetings.enabled");
    let mut actions = row().w_full().flex_wrap().gap(8.0);
    if can_enable {
        actions = actions.child(
            button(
                super::RecorderState::NeedsAttention(super::RecorderAction::TurnOn)
                    .action_label()
                    .expect("turn-on state has an action"),
                "hex-meetings-enable",
                ButtonRole::Primary,
                p,
            )
            .disabled(busy)
            .on_press(|s: &mut State| {
                s.enable_hex_meetings();
            }),
        );
    }
    actions = actions.child(
        button(
            "Check again",
            "hex-meetings-recheck",
            ButtonRole::Secondary,
            p,
        )
        .disabled(busy)
        .on_press(|s: &mut State| s.recheck_hex_meetings()),
    );
    Some(col().key("hex-meetings-setup").w_full().px(20.0).py(20.0).mt(16.0).mb(16.0).gap(12.0)
        .fill(p.card).border(1.0, p.line).radius(10.0)
        .child(roles::SECTION.wrap(super::RecorderState::NeedsAttention(super::RecorderAction::TurnOn).label(), p.ink))
        .child(roles::SMALL.wrap("Meeting recording is off. Turn it on so Sidenote can record and transcribe meetings.", p.soft))
        .child(roles::SMALL.wrap(if can_enable { "Turn it on, then check again." } else { "In Hex, open Settings > Labs > Meetings and turn it on, then check again." }, p.soft).key("hex-meetings-instructions"))
        .children(busy.then(|| roles::SMALL.wrap("Turning on meeting recording and checking again.", p.soft).role("status")))
        .children(s.hex.row_errors.get("meetings.enabled").map(|error| roles::SMALL.wrap(error, p.warn).role("alert")))
        .child(actions))
}

pub(super) fn card(s: &State, p: Palette) -> Option<El> {
    let h = &s.hex;
    if cfg!(target_os = "linux") && !h.running() {
        return Some(col().w_full().gap(12.0).key("hex-setup-unavailable")
            .child(roles::SECTION.wrap("Hex on Linux", p.ink))
            .child(roles::SMALL.wrap("Hex installation and recording control are unavailable in this Linux desktop launch layer.", p.soft)));
    }
    if h.running() && h.installation_blocker().is_none() && !h.install.busy() {
        return meetings_card(s, p);
    }
    // Without a fresh answer Hex may well be running; the page note says so instead.
    if !h.stopped()
        && matches!(h.install, InstallState::Idle)
        && matches!(h.installation, Installation::Installed { .. })
    {
        return None;
    }
    if super::auto_launch_failed_copy(h) {
        let retry = button("Try again", "hex-setup-retry", ButtonRole::Primary, p)
            .disabled(h.install.busy())
            .on_press(|s: &mut State| {
                super::relaunch_recorder(s);
            });
        return Some(
            col()
                .key("hex-setup")
                .w_full()
                .px(20.0)
                .py(20.0)
                .mt(16.0)
                .mb(16.0)
                .gap(12.0)
                .fill(p.card)
                .border(1.0, p.line)
                .radius(10.0)
                .child(roles::SECTION.wrap("Hex did not open", p.ink))
                .child(
                    roles::SMALL
                        .wrap(
                            format!(
                                "{} Try again, or open Hex yourself.",
                                super::RECORDER_DID_NOT_START
                            ),
                            p.warn,
                        )
                        .key("hex-install-progress")
                        .role("alert"),
                )
                .child(row().w_full().flex_wrap().gap(8.0).child(retry)),
        );
    }
    if super::auto_launch_starting(h) {
        return Some(
            col()
                .key("hex-setup")
                .w_full()
                .px(20.0)
                .py(20.0)
                .mt(16.0)
                .mb(16.0)
                .gap(12.0)
                .fill(p.card)
                .border(1.0, p.line)
                .radius(10.0)
                .child(roles::SECTION.wrap("Opening Hex", p.ink))
                .child(
                    roles::SMALL
                        .wrap(
                            format!("{} This takes a few seconds.", super::STARTING_RECORDER),
                            p.soft,
                        )
                        .key("hex-install-progress")
                        .role("status"),
                ),
        );
    }
    let (title, message) = match (&h.install, &h.installation) {
        (InstallState::Idle, Installation::Checking) => (
            super::RecorderState::SettingUp.label(),
            CHECKING.into(),
        ),
        (InstallState::Idle, Installation::Installed { version, .. }) => (
            "Open Hex", format!("Hex {version} is installed. Open Hex to record and transcribe."),
        ),
        (InstallState::Idle, Installation::Incomplete) => (
            "Check the Hex installation", "Sidenote found Hex files but could not read a working installation. Use the download page to repair it, then check again.".into(),
        ),
        (InstallState::Complete, _) => ("Hex is installed", h.install.message()),
        (InstallState::Failed(_), _) => (
            super::RecorderState::NeedsAttention(super::RecorderAction::Repair).label(),
            h.install.message(),
        ),
        _ => ("Set up recording", h.install.message()),
    };
    let mut actions = row().w_full().flex_wrap().gap(8.0);
    if matches!(h.installation, Installation::Installed { .. }) && h.stopped() {
        actions = actions.child(
            button("Open Hex", "hex-setup-open", ButtonRole::Primary, p)
                .disabled(h.install.busy())
                .on_press(|s: &mut State| s.open_installed_hex()),
        );
    } else {
        actions = actions
            .children(
                (h.installation == Installation::Missing && !h.running()).then(|| {
                    button(
                        if matches!(h.install, InstallState::Failed(_)) {
                            "Try again"
                        } else {
                            super::RecorderState::NeedsAttention(super::RecorderAction::Repair)
                                .action_label()
                                .expect("repair state has an action")
                        },
                        "hex-install",
                        ButtonRole::Primary,
                        p,
                    )
                    .disabled(h.install.busy())
                    .on_press(|s: &mut State| s.install_hex())
                }),
            )
            .child(
                button(
                    "Download page",
                    "hex-download-page",
                    ButtonRole::Secondary,
                    p,
                )
                .on_press(|s: &mut State| s.hex_download_page()),
            )
            .child(
                button("Check again", "hex-install-recheck", ButtonRole::Ghost, p)
                    .disabled(h.install_busy())
                    .on_press(|s: &mut State| {
                        if install_scene() || s.hex.install_busy() {
                            return;
                        }
                        s.hex.install = InstallState::Idle;
                        s.hex_check_installation(|| {
                            (sidenote::desktop::detect_hex_installation(), None)
                        });
                    }),
            );
    }
    Some(col().key("hex-setup").w_full().px(20.0).py(20.0).mt(16.0).mb(16.0).gap(12.0)
        .fill(p.card).border(1.0, p.line).radius(10.0)
        .child(roles::SECTION.wrap(title, p.ink))
        .child(roles::SMALL.wrap(message, if matches!(h.install, InstallState::Failed(_)) { p.warn } else { p.soft })
            .key("hex-install-progress").role(if matches!(h.install, InstallState::Failed(_)) { "alert" } else { "status" }))
        .children((h.install == InstallState::Idle && h.installation == Installation::Missing).then(||
            roles::META.wrap("Downloads the pinned Windows installer from Hex. Checks its SHA-256 and publisher before installing. No administrator access. Hex may download a speech model when you open it.", p.faint)))
        .child(actions))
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

    fn native_missing_state() -> super::super::RecorderState {
        if cfg!(target_os = "linux") {
            super::super::RecorderState::NeedsAttention(super::super::RecorderAction::Unavailable)
        } else {
            super::super::RecorderState::NeedsAttention(super::super::RecorderAction::Fix)
        }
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
        state.hex.installation = hex_install::Installation::Incomplete;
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
        assert_eq!(words, native_missing_state().label());
        assert!(!words.contains("Hex"));
        assert_eq!(
            super::super::recorder_start_block_reason(&state),
            Some(native_missing_state().label())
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
        assert_eq!(words, native_missing_state().label());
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
    fn auto_pending_false_during_recordings_and_manual_card_shows() {
        let palette = crate::ui::theme::palette(false);
        let mut active = auto_state();
        active.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(true)))));
        assert!(!active.hex.busy_keys.contains("meetings.enabled"));
        assert!(!meetings_auto_pending(&active));
        assert_no_auto_call(&mut active);
        assert!(meetings_card(&active, palette).is_some());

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
        assert!(meetings_card(&pending, palette).is_some());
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
        assert_eq!(words, native_missing_state().label());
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
            Some(native_missing_state().label())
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

    fn launch_state() -> State {
        crate::test_paths::isolate();
        let mut state = State::new();
        (state.events_tx, state.events_rx) = std::sync::mpsc::channel();
        set_listener_ready(&mut state, true);
        state.hex.installation = Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        };
        state.hex.install = InstallState::Idle;
        state
    }

    fn observe_not_running(state: &mut State) {
        state.hex_apply(Msg::ObservedStatus(sample_status(|| {
            Err(HexError::HexNotRunning)
        })));
    }

    #[test]
    fn first_not_running_sample_launches_once_then_cooldown_holds() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        assert_eq!(state.hex.launch_attempts, 1);
        assert!(state.hex.launch_last_at.is_some());
        observe_not_running(&mut state);
        assert_eq!(
            state.hex.launch_attempts, 1,
            "repeat inside cooldown must not"
        );
    }

    #[test]
    fn cooldown_expiry_retries_until_the_cap() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        assert_eq!(state.hex.launch_attempts, 1);
        for expected in 2..=super::super::AUTO_LAUNCH_MAX {
            state.hex.launch_last_at = Some(
                std::time::Instant::now()
                    - super::super::AUTO_LAUNCH_COOLDOWN
                    - std::time::Duration::from_secs(1),
            );
            observe_not_running(&mut state);
            assert_eq!(state.hex.launch_attempts, expected);
        }
        state.hex.launch_last_at = Some(
            std::time::Instant::now()
                - super::super::AUTO_LAUNCH_COOLDOWN
                - std::time::Duration::from_secs(1),
        );
        observe_not_running(&mut state);
        assert_eq!(state.hex.launch_attempts, super::super::AUTO_LAUNCH_MAX);
        assert!(super::super::auto_launch_failed(&state.hex));
    }

    #[test]
    fn running_sample_resets_the_attempt_count() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        assert_eq!(state.hex.launch_attempts, 1);
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        assert_eq!(state.hex.launch_attempts, 0);
        assert!(!super::super::auto_launch_failed(&state.hex));
        assert!(
            state.hex.launch_last_at.is_some(),
            "the cooldown survives a run"
        );
    }

    #[test]
    fn recorder_that_starts_and_dies_relaunches_once_per_cooldown() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        state.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(off(false)))));
        observe_not_running(&mut state);
        assert_eq!(
            state.hex.launch_attempts, 0,
            "a crash inside the cooldown must not relaunch"
        );
    }

    #[test]
    fn complete_install_without_a_detected_build_does_not_launch() {
        let mut state = launch_state();
        state.hex.installation = Installation::Checking;
        state.hex.install = InstallState::Complete;
        observe_not_running(&mut state);
        assert_eq!(state.hex.launch_attempts, 0);
        assert!(!super::super::auto_launch_starting(&state.hex));
    }

    #[test]
    fn the_launch_installation_check_keeps_the_starting_copy() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        // On Windows the launch runs an installation check; Open Hex must not return.
        state.hex.install_check_pending = true;
        assert!(super::super::auto_launch_starting(&state.hex));
        assert!(!super::super::should_auto_launch_on_user(&state.hex));
    }

    #[test]
    fn in_flight_and_failed_copy_appear_without_hex() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        assert!(super::super::auto_launch_starting(&state.hex));
        assert_eq!(
            super::super::recorder_start_block_reason(&state),
            Some(native_missing_state().label())
        );
        assert!(!super::super::STARTING_RECORDER.contains("Hex"));
        state.hex.launch_attempts = super::super::AUTO_LAUNCH_MAX;
        assert!(super::super::auto_launch_failed_copy(&state.hex));
        assert_eq!(
            super::super::recorder_start_block_reason(&state),
            Some(native_missing_state().label())
        );
        assert!(!super::super::RECORDER_DID_NOT_START.contains("Hex"));
    }

    #[test]
    fn try_again_resets_the_cap_and_launches() {
        let mut state = launch_state();
        observe_not_running(&mut state);
        state.hex.launch_attempts = super::super::AUTO_LAUNCH_MAX;
        assert!(super::super::auto_launch_failed_copy(&state.hex));
        super::super::reset_auto_launch(&mut state.hex);
        assert_eq!(state.hex.launch_attempts, 0);
        assert!(super::super::should_auto_launch_on_user(&state.hex));
        super::super::record_auto_launch(&mut state.hex, std::time::Instant::now());
        assert_eq!(state.hex.launch_attempts, 1);
        assert!(super::super::auto_launch_starting(&state.hex));
    }

    /// A retired start with Hex installed but closed, rendered for a real press.
    fn retry_runtime(failure: &'static str, attempts: u32) -> rune::Runtime<State> {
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
        state.hex.launch_attempts = attempts;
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
    fn error_bar_retry_launches_hex_and_leaves_the_derived_copy() {
        let mut rt = retry_runtime("Hex didn't start recording.", 0);
        tap(&mut rt, "hex-start-retry");
        assert_eq!(
            rt.state.hex.launch_attempts, 1,
            "the press records exactly one attempt"
        );
        assert!(
            rt.find("hex-error").is_none(),
            "no bar: the press stores no copy"
        );
        assert_eq!(
            super::super::recorder_start_block_reason(&rt.state),
            Some(native_missing_state().label())
        );
        while let Ok(event) = rt.state.events_rx.try_recv() {
            rt.update(|s, _| s.apply_event(event));
        }
        // Hex comes up idle through the normal message path: the derived
        // reason clears and nothing latched.
        rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(sample_status(|| Ok(on())))));
        rt.frame(0.2);
        assert_eq!(
            super::super::recorder_start_block_reason(&rt.state),
            Some(native_missing_state().label())
        );
        assert!(
            rt.find("hex-error").is_none(),
            "no latched bar after Hex is up"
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

    #[test]
    fn error_bar_retry_at_cap_launches_nothing() {
        let mut rt = retry_runtime("Hex didn't start recording.", super::super::AUTO_LAUNCH_MAX);
        tap(&mut rt, "hex-start-retry");
        while let Ok(event) = rt.state.events_rx.try_recv() {
            rt.update(|s, _| s.apply_event(event));
        }
        rt.frame(0.2);
        assert_eq!(
            rt.state.hex.launch_attempts,
            super::super::AUTO_LAUNCH_MAX,
            "the press at the cap records no new attempt"
        );
        assert!(
            rt.state.hex.launch_last_at.is_none(),
            "the press at the cap records no launch"
        );
    }
}
