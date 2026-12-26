use super::super::*;
use serde_json::json;
use sidenote::hex_engine::CompatibilityReason;
mod api;
mod external_end;
mod finishing;
mod native_pause;
mod pause_navigation;
#[cfg(windows)]
mod recovery;
mod restart;
mod retry_same_note;
mod start_resolution;
#[cfg(windows)]
mod summary_admission;
mod timing;
use api::Fixture;
#[cfg(all(windows, feature = "recorder-ready-proof"))]
mod readiness;
use std::sync::atomic::Ordering;

fn command_status_sample(state: &State) -> StatusSample {
    sample_status(|| Ok(state.hex.engine.status_for_command().unwrap()))
}

fn attach_owned_recording(state: &mut State, id: &str) {
    let folder = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    std::fs::write(folder.join("transcript.ndjson"), "").unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(state)));
    let meeting = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .expect("owned meeting session");
    assert_eq!(meeting.parts.last().map(|part| part.id.as_str()), Some(id));
}

fn isolated_api_test(name: &str) -> bool {
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    let suffix = test
        .strip_prefix("ui::hex::connection::stop_tests::")
        .unwrap_or(test);
    assert_eq!(
        name, suffix,
        "isolated Hex API test name does not match the running test"
    );
    if std::env::var("SIDENOTE_HEX_API_TEST").as_deref() == Ok(name) {
        return false;
    }
    let root = tempfile::Builder::new()
        .prefix("live-replacement-")
        .tempdir_in(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("artifacts"))
        .unwrap();
    let mut exe = std::env::current_exe().unwrap();
    if name
        == "recorder_ready_installed_preparation_disables_the_real_control_until_validation_finishes"
    {
        std::fs::create_dir_all(root.path().join("data")).unwrap();
        let current = root.path().join("current");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(root.path().join("Update.exe"), []).unwrap();
        std::fs::write(current.join("sq.version"), "<package><metadata><id>Fixture</id><version>1.0.0</version><mainExe>proof.exe</mainExe></metadata></package>").unwrap();
        let copied = current.join("proof.exe");
        std::fs::copy(exe, &copied).unwrap();
        exe = copied;
    }
    let mut command = std::process::Command::new(exe);
    command
        .args([
            "--exact",
            &format!("ui::hex::connection::stop_tests::{name}"),
            "--nocapture",
        ])
        .env("SIDENOTE_HEX_API_TEST", name)
        .env("SIDENOTE_DATA_DIR", root.path().join("data"))
        .env("SIDENOTE_STATE_DIR", root.path().join("state"))
        .env("SIDENOTE_HEX_DIR", root.path().join("hex"))
        .env("SIDENOTE_PEERS_DIR", root.path().join("peers"));
    if name
        == "recorder_ready_installed_preparation_disables_the_real_control_until_validation_finishes"
    {
        command
            .env("SIDENOTE_RECORDER_READY_TEST", root.path())
            .env(
                "SIDENOTE_LISTENER_TASK",
                "Sidenote recorder readiness fixture",
            );
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    assert!(
        command.status().unwrap().success(),
        "isolated Hex API test failed"
    );
    true
}

fn finish_part_recovery(state: &mut State) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("part recovery reply");
        if let Event::Hex(
            Msg::RecordingRecovered { worker, .. } | Msg::PendingStartsRecovered { worker, .. },
        ) = &event
        {
            assert_ne!(*worker, std::thread::current().id());
            state.apply_event(event);
            return;
        }
        state.apply_event(event);
    }
}

#[test]
fn restored_resume_waits_for_terminal_status_sampled_after_its_window() {
    if isolated_api_test("restored_resume_waits_for_terminal_status_sampled_after_its_window") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (_api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let folder = core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":100,"duration_ms":1000}"#,
    )
    .unwrap();
    let mut meeting = meeting_parts::Meeting::begin(&root, "100-1", 100).unwrap();
    meeting.pause(&root).unwrap();
    let idle = state.hex.engine.status_for_command().unwrap();
    let sent = Instant::now() - Duration::from_secs(4);
    let pending = Some(chrono::Utc::now().timestamp_millis() - 26_000);
    meeting.pending_start_ms = pending;
    meeting.save(&root).unwrap();
    state.hex.parts_restore_checked = false;

    let saved = || meeting_parts::read(&root, &meeting.id).unwrap().unwrap();
    state.hex_apply(Msg::ObservedStatus((sent, Ok(idle))));
    assert_eq!(saved().pending_start_ms, pending);
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    finish_part_recovery(&mut state);
    assert_eq!(saved().pending_start_ms, None);
    assert_eq!(saved().phase, meeting_parts::Phase::Paused);
}

#[test]
fn restored_initial_start_retires_and_preserves_draft() {
    if isolated_api_test("restored_initial_start_retires_and_preserves_draft") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let idle = state.hex.engine.status_for_command().unwrap();
    let sent = Instant::now() - Duration::from_secs(5);
    let since = chrono::Utc::now().timestamp_millis() - 26_000;
    let pending = meeting_parts::Meeting::pending(&root, since).unwrap();
    let folder = meeting_parts::inputs(&root).join(&pending.id);
    let draft = "Synthetic draft from before restart";
    core::live::write_notes(&folder, draft).unwrap();
    state.hex.parts_restore_checked = false;

    state.hex_apply(Msg::ObservedStatus((sent, Ok(idle))));
    assert!(state.pending_recording_start());
    assert_eq!(state.live_notes.text, draft);
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    finish_part_recovery(&mut state);
    assert!(state.live.is_none());
    assert!(!state.pending_recording_start());
    let saved = meeting_parts::read(&root, &pending.id).unwrap().unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Ended);
    assert_eq!(saved.pending_start_ms, None);
    assert!(saved.parts.is_empty());
    assert_eq!(
        std::fs::read_to_string(folder.join(core::live::NOTES_FILE)).unwrap(),
        draft
    );
    assert_eq!(api.data.lock().unwrap().starts, 0);
}

#[test]
fn restored_empty_start_is_removed_and_admits_new_meeting() {
    if isolated_api_test("restored_empty_start_is_removed_and_admits_new_meeting") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let pending =
        meeting_parts::Meeting::pending(&root, chrono::Utc::now().timestamp_millis() - 26_000)
            .unwrap();
    let folder = meeting_parts::inputs(&root).join(&pending.id);
    assert!(folder.join("manifest.json").is_file());
    state.hex.parts_restore_checked = false;

    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    finish_part_recovery(&mut state);
    assert!(state.live.is_none());
    assert!(!state.pending_recording_start());
    assert!(meeting_parts::read(&root, &pending.id).unwrap().is_none());
    assert!(!folder.exists());
    assert_eq!(api.data.lock().unwrap().starts, 0);

    #[cfg(windows)]
    {
        crate::ui::updates::settings_fixture(&mut state);
        state.listener_probed(
            Some(sidenote::updates::ListenerStatus {
                ready: true,
                ..Default::default()
            }),
            None,
        );
        let fake = Fixture::use_fake_native(&mut state);
        state.new_meeting();
        Fixture::finish(&mut state);
        assert_eq!(fake.starts(), 1);
        assert_eq!(api.data.lock().unwrap().starts, 0);
        let live = state.live.as_ref().unwrap().session.as_ref().unwrap();
        assert_ne!(live.id, pending.id);
    }
}

#[test]
fn restored_initial_start_adopts_a_part_from_its_window() {
    if isolated_api_test("restored_initial_start_adopts_a_part_from_its_window") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let since = chrono::Utc::now().timestamp_millis() - 26_000;
    let pending = meeting_parts::Meeting::pending(&root, since).unwrap();
    let folder = core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        json!({"status":"complete","created_at_ms":since + 1000,"duration_ms":1000}).to_string(),
    )
    .unwrap();
    state.hex.parts_restore_checked = false;

    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    finish_part_recovery(&mut state);
    let saved = meeting_parts::read(&root, &pending.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.phase, meeting_parts::Phase::Paused);
    assert_eq!(saved.parts.len(), 1);
    assert_eq!(saved.parts[0].id, "100-1");
    assert_eq!(api.data.lock().unwrap().starts, 0);
}

#[test]
fn busy_candidate_is_retried_quietly_and_not_remembered() {
    if isolated_api_test("busy_candidate_is_retried_quietly_and_not_remembered") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (_api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let busy = meeting_parts::Meeting::begin(&root, "100-1", 100).unwrap();
    let busy_hex = core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&busy_hex).unwrap();
    std::fs::write(
        busy_hex.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":100,"duration_ms":1000}"#,
    )
    .unwrap();
    // A directory at the record's lock path fails the lock without unreadable data.
    let lock = root
        .join("local/meeting-parts")
        .join(format!("{}.lock", busy.id));
    let _ = std::fs::remove_file(&lock);
    std::fs::create_dir_all(&lock).unwrap();
    state.hex.parts_restore_checked = false;
    state.parts_sync();
    assert!(state.hex.error.is_none());
    assert!(!state.hex.parts_restore_checked);
    assert!(!meeting_parts::restore_skips(&root).contains(&busy.id));

    std::fs::remove_dir(&lock).unwrap();
    state.parts_sync();
    assert!(state.hex.error.is_none());
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        busy.id
    );
}

#[test]
fn unrestorable_candidate_is_skipped_once_and_good_one_restores() {
    if isolated_api_test("unrestorable_candidate_is_skipped_once_and_good_one_restores") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (_api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let hex = core::meetings_dir();
    let good = meeting_parts::Meeting::begin(&root, "200-2", 100).unwrap();
    let bad = meeting_parts::Meeting::begin(&root, "100-1", 200).unwrap();
    let good_hex = hex.join("200-2");
    std::fs::create_dir_all(&good_hex).unwrap();
    std::fs::write(
        good_hex.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":100,"duration_ms":1000}"#,
    )
    .unwrap();
    let bad_hex = hex.join("100-1");
    std::fs::create_dir_all(&bad_hex).unwrap();
    std::fs::write(bad_hex.join("manifest.json"), b"{").unwrap();
    let record = root
        .join("local/meeting-parts")
        .join(format!("{}.json", bad.id));
    let before_len = std::fs::metadata(&record).unwrap().len();
    state.hex.parts_restore_checked = false;
    state.parts_sync();
    assert_eq!(
        state.hex.error,
        Some("Could not restore the paused meeting.")
    );
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        good.id
    );
    assert!(meeting_parts::restore_skips(&root).contains(&bad.id));
    assert!(meeting_parts::read(&root, &bad.id).unwrap().is_some());
    assert_eq!(std::fs::metadata(&record).unwrap().len(), before_len);
    assert!(
        std::fs::metadata(bad_hex.join("manifest.json"))
            .unwrap()
            .is_file()
    );
    assert!(state.hex.parts_restore_checked);

    let mut second = State::new();
    second.hex.parts_restore_checked = false;
    second.parts_sync();
    assert!(second.hex.error.is_none());
    assert_eq!(
        second.live.as_ref().unwrap().session.as_ref().unwrap().id,
        good.id
    );
    assert!(meeting_parts::restore_skips(&root).contains(&bad.id));
    assert!(meeting_parts::read(&root, &bad.id).unwrap().is_some());
    assert_eq!(std::fs::metadata(&record).unwrap().len(), before_len);
}

#[test]
fn malformed_hex_status_preserves_stop_and_in_flight_recording() {
    if isolated_api_test("malformed_hex_status_preserves_stop_and_in_flight_recording") {
        return;
    }
    let (api, mut state, now) = Fixture::start();
    state.hex_apply(Msg::ObservedStatus((now, state.hex.engine.status())));
    let pending = command_status_sample(&state).1;
    api.data.lock().unwrap().status_reply =
        Some(json!({"version":sidenote::hex_engine::PROTOCOL,"status":"status","model":{}}));
    state.hex_apply(Msg::ObservedStatus((
        now + Duration::from_secs(11),
        state.hex.engine.status(),
    )));
    assert_eq!(stop_blocked(&state), None, "malformed status lost Stop");
    assert_eq!(state.hex.recording().unwrap().id.as_deref(), Some("100-1"));
    assert!(matches!(
        state.hex.status,
        Some(Err(HexError::Failed { .. }))
    ));
    assert!(!state.hex.running());
    state.hex_apply(Msg::ObservedStatus((now + Duration::from_secs(1), pending)));
    assert!(state.hex.running(), "earlier good status was discarded");
}

#[cfg(target_os = "linux")]
fn pending_notes(state: &mut State, api: &Fixture, text: &str) -> u64 {
    use crate::ui::live::Phase;
    state.live.as_mut().unwrap().phase = Phase::Making;
    api.data.lock().unwrap().id = None;
    let idle = state.hex.engine.status_for_command().unwrap();
    state.hex_status_at(Ok(idle), Instant::now() - Duration::from_secs(11));
    assert!(state.hex_status_unknown());
    state.live_notes = rune::TextEdit::new(text);
    state.live_tick();
    if !text.is_empty() {
        assert_eq!(
            state.live.as_ref().unwrap().saving,
            crate::ui::live::Saving::Pending
        );
    }
    api.data.lock().unwrap().id = Some("200-2");
    state.live.as_ref().unwrap().recording_id
}

#[cfg(windows)]
#[test]
fn failed_resume_keeps_the_recorded_part_paused() {
    if isolated_api_test("failed_resume_keeps_the_recorded_part_paused") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (api, mut state, _) = Fixture::start_idle();
    api.data.lock().unwrap().start_failure = true;
    let part = core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&part).unwrap();
    std::fs::write(part.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
    let root = core::state_dir();
    meeting_parts::Meeting::begin(&root, "100-1", 100)
        .unwrap()
        .pause(&root)
        .unwrap();
    state.hex.parts_restore_checked = false;
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    state.meeting_resume();
    Fixture::finish(&mut state);
    assert!(state.hex.error.is_some());
    assert_eq!(api.data.lock().unwrap().starts, 0);
    assert_eq!(
        state.live.as_ref().unwrap().phase,
        crate::ui::live::Phase::Paused
    );
    let record = meeting_parts::read(&root, "100-1").unwrap().unwrap();
    assert_eq!(record.phase, meeting_parts::Phase::Paused);
    assert!(record.pending_start_ms.is_none());
    assert_eq!(record.parts.len(), 1);
}

#[test]
fn refused_close_save_failure_log_contains_only_route_and_kind() {
    if isolated_api_test("refused_close_save_failure_log_contains_only_route_and_kind") {
        return;
    }
    crate::test_paths::isolate();
    let root = sidenote::core::state_dir();
    let meeting = root.join("synthetic-private-meeting-123");
    let recovery = root.join("synthetic-blocked-recovery");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(&recovery, "synthetic blocker").unwrap();
    let kind = std::fs::create_dir_all(&recovery).unwrap_err().kind();

    assert!(
        sidenote::core::live::preserve_notes(
            Some(meeting),
            "Synthetic private draft",
            &recovery.join("draft.md"),
        )
        .is_err()
    );
    let log = std::fs::read_to_string(sidenote::core::log_path()).unwrap_or_default();
    let messages: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once(" listener: ").map(|(_, message)| message))
        .collect();
    assert_eq!(
        messages,
        [
            "live notes save failed route=meeting_folder kind=NotFound".to_owned(),
            format!("live notes save failed route=recovery_copy kind={kind:?}"),
        ]
    );
}

fn no_id_stop(phase: &'static str) {
    use crate::ui::live::Phase;

    let (api, mut state, now) = Fixture::start();
    {
        let mut data = api.data.lock().unwrap();
        data.omit_id = true;
        data.meeting_state = Some(phase);
    }
    let status = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(status));
    assert_eq!(recording_id(&state), None);
    {
        let mut data = api.data.lock().unwrap();
        data.commands.clear();
        data.delay = Duration::from_millis(1000);
    }
    state.stop_during_feed_read();
    Fixture::finish(&mut state);
    {
        let mut data = api.data.lock().unwrap();
        assert_eq!(data.stops, 1, "no-ID {phase} must send exactly one Stop");
        assert!(
            data.commands
                .starts_with(&["status".into(), "meeting-stop".into()])
        );
        assert_eq!(data.id, None);
        data.delay = Duration::ZERO;
    }
    Fixture::stop_status(&mut state);
    if state.hex_stop_pending() {
        let idle = command_status_sample(&state);
        state.hex_apply(Msg::ObservedStatus(idle));
        Fixture::stop_status(&mut state);
    }
    assert!(state.hex.error.is_none());
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    state.hex_status_at(Err(HexError::Timeout), now + Duration::from_secs(11));
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);

    state.hex_check_settings();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let event = state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("Settings status after Stop");
        if let Event::Hex(msg @ Msg::SettingsStatus(_)) = event {
            state.hex_apply(msg);
            break;
        }
    }
    assert!(matches!(&state.hex.status, Some(Ok(status)) if status.meeting_state == "idle"));
    assert!(!state.hex_recording());
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
}

#[test]
fn dock_pause_stops_hex_when_meeting_parts_cannot_be_saved() {
    if isolated_api_test("dock_pause_stops_hex_when_meeting_parts_cannot_be_saved") {
        return;
    }
    let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
    let (api, mut state, _) = Fixture::start();
    crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
    crate::ui::scene_agents(&mut state, &["codex"]);

    let id = recording_id(&state).unwrap();
    let folder = sidenote::core::meetings_dir().join(&id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    let local = sidenote::core::state_dir().join("local");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("meeting-parts"), []).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    state.parts_sync();
    assert!(state.live.as_ref().unwrap().session.is_none());
    assert_eq!(
        state.hex.error,
        Some("Could not save meeting parts. Pause is unavailable.")
    );

    state.open_live();
    let mut ui = rune::Runtime::with_text(
        state,
        crate::ui::view,
        (1100.0, 800.0),
        rune::Env::default(),
        rune::text::TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        ),
    );
    ui.frame(0.0);
    let (x, y) = ui.find("meeting-pause").expect("dock Pause");
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
    ui.frame(0.2);
    ui.update(|state, _| Fixture::finish(state));

    let data = api.data.lock().unwrap();
    assert_eq!(data.stops, 1, "dock Pause must stop Hex recording {id}");
    assert!(data.id.is_none(), "Hex recording {id} is still active");
}

#[test]
fn first_part_waits_for_confirmed_hex_recording() {
    use crate::ui::live::Phase;
    use sidenote::core::{self, meeting_parts};

    if isolated_api_test("first_part_waits_for_confirmed_hex_recording") {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    crate::ui::updates::settings_fixture(&mut state);
    let id = "100-1";
    let root = core::state_dir();
    let folder = core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    api.data.lock().unwrap().id = Some(id);

    let observe = |state: &mut State, phase| {
        api.data.lock().unwrap().meeting_state = Some(phase);
        let sample = command_status_sample(state);
        state
            .events_tx
            .send(Event::Hex(Msg::ObservedStatus(sample)))
            .unwrap();
        crate::ui::poll(state, 0.0, &mut Tx::default());
    };
    // Once the page exists, the next poll could otherwise attach the starting part to it.
    for _ in 0..2 {
        observe(&mut state, "starting");
        assert!(state.hex_has_starting_target());
        assert!(state.live.as_ref().unwrap().session.is_none());
        assert!(meeting_parts::read(&root, id).unwrap().is_none());
    }
    assert!(!meeting_parts::inputs(&root).join(id).exists());

    observe(&mut state, "recording");
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Recording);
    assert_eq!(live.session.as_ref().unwrap().id, id);
    let saved = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Recording);
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.parts.len(), 1);
    assert_eq!(saved.parts[0].id, id);
    assert!(meeting_parts::inputs(&root).join(id).is_dir());
}

#[test]
fn no_id_hex_stops_after_confirming_recording_through_ui_and_engine() {
    if isolated_api_test("no_id_hex_stops_after_confirming_recording_through_ui_and_engine") {
        return;
    }
    no_id_stop("recording");
}

#[test]
fn no_id_hex_stops_after_confirming_starting_through_ui_and_engine() {
    if isolated_api_test("no_id_hex_stops_after_confirming_starting_through_ui_and_engine") {
        return;
    }
    no_id_stop("starting");
}

#[test]
fn no_id_hex_idle_or_transcribing_does_not_stop_through_ui_and_engine() {
    if isolated_api_test("no_id_hex_idle_or_transcribing_does_not_stop_through_ui_and_engine") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    api.data.lock().unwrap().omit_id = true;
    for phase in ["idle", "transcribing"] {
        api.data.lock().unwrap().meeting_state = Some("recording");
        let status = command_status_sample(&state);
        state.hex_apply(Msg::ObservedStatus(status));
        api.data.lock().unwrap().meeting_state = Some(phase);
        Fixture::stop(&mut state);
        assert_eq!(api.data.lock().unwrap().stops, 0);
        let message = state.hex.error.unwrap();
        if phase == "idle" {
            assert_eq!(message, "The recording already ended in Hex.");
        } else {
            assert_eq!(message, "Finishing the transcript\u{2026}");
            assert!(!message.contains("Hex"));
            state.hex_status_at(
                Err(HexError::Timeout),
                Instant::now() + Duration::from_secs(11),
            );
            assert!(state.hex_status_unknown());
            Fixture::stop_status(&mut state);
            assert!(!state.hex_status_unknown());
        }
    }
    api.data.lock().unwrap().meeting_state = Some("idle");
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    Fixture::stop_status(&mut state);
    Fixture::stop(&mut state);
    assert_eq!(api.data.lock().unwrap().stops, 0);
    assert_eq!(
        state.hex.error,
        Some(match recorder_state(&state) {
            RecorderState::Ready => "No meeting is recording, so there is nothing to stop.",
            other => other.guidance(),
        })
    );
}

#[test]
fn unchanged_stop_reply_shows_hex_idle_message_through_ui_and_engine() {
    if isolated_api_test("unchanged_stop_reply_shows_hex_idle_message_through_ui_and_engine") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    api.data.lock().unwrap().stop_changed = false;
    Fixture::stop(&mut state);
    assert_eq!(api.data.lock().unwrap().stops, 1);
    assert_eq!(state.hex.error, Some("Hex says no meeting is recording."));
}

#[test]
fn stale_stop_refuses_replacement_recording_through_ui_and_engine() {
    if isolated_api_test("stale_stop_refuses_replacement_recording_through_ui_and_engine") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    api.data.lock().unwrap().id = Some("200-2");
    Fixture::stop(&mut state);
    let (stops, id) = {
        let data = api.data.lock().unwrap();
        (data.stops, data.id)
    };
    assert_eq!(stops, 0, "must not send generic Stop for replacement B");
    assert_eq!(id, Some("200-2"), "B must keep recording");
    let message = state.hex.error.unwrap();
    assert!(message.contains("recording a different meeting"));
    assert!(message.contains("Stop it from Hex"));
}

#[test]
fn restored_stop_refuses_a_new_recording_with_the_same_id() {
    if isolated_api_test("restored_stop_refuses_a_new_recording_with_the_same_id") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    attach_owned_recording(&mut state, "100-1");
    let live = state.live.as_mut().unwrap();
    live.phase = crate::ui::live::Phase::Paused;
    live.session
        .as_mut()
        .unwrap()
        .parts
        .last_mut()
        .unwrap()
        .started_ms = 100_000;
    api.data.lock().unwrap().commands.clear();
    Fixture::stop(&mut state);
    api.assert_stops(0);
    assert!(
        state
            .hex
            .error
            .unwrap()
            .contains("recording a different meeting")
    );
}

#[test]
fn restored_scoped_preflight_failure_releases_the_stop_wait() {
    if isolated_api_test("restored_scoped_preflight_failure_releases_the_stop_wait") {
        return;
    }
    let (api, mut state, _) = Fixture::start_scoped();
    attach_owned_recording(&mut state, "100-1");
    state.live.as_mut().unwrap().phase = crate::ui::live::Phase::Paused;
    {
        let mut data = api.data.lock().unwrap();
        data.commands.clear();
        data.status_reply =
            Some(json!({"version":sidenote::hex_engine::PROTOCOL,"status":"status","meeting":{}}));
    }
    Fixture::stop(&mut state);
    api.assert_stops(0);
    assert_eq!(api.data.lock().unwrap().commands, ["status"]);
    assert!(!state.hex_stop_pending());
    assert!(!state.hex_record_busy());
    assert!(state.hex.error.unwrap().contains("Stop was not sent"));
}

#[test]
fn restored_scoped_stop_checks_the_start_before_sending_the_id() {
    if isolated_api_test("restored_scoped_stop_checks_the_start_before_sending_the_id") {
        return;
    }
    let (api, state, _) = Fixture::start_scoped();
    {
        let mut data = api.data.lock().unwrap();
        data.commands.clear();
        data.status_reply = Some(json!({
            "version":sidenote::hex_engine::PROTOCOL,"status":"status","app_version":"test","model":{},
            "capture":{"state":"idle"},"capabilities":{"meetings":true},
            "features":{"meetings":true},
            "meeting":{"state":"recording","id":"100-1","started_at_ms":130_000}
        }));
    }
    let stop = |start| {
        state
            .hex
            .engine
            .record_stop_restored("100-1", &api::scoped_caps(), start)
            .1
    };
    assert!(stop(100_000).is_err());
    api.assert_stops(0);
    stop(130_000).unwrap();
    let data = api.data.lock().unwrap();
    assert_eq!(data.commands, ["status", "status", "meeting-stop"]);
    assert_eq!(data.stop_requests[0]["id"], "100-1");
}

#[test]
fn capable_stop_sends_scoped_id_without_preflight_and_acknowledges_owned_part() {
    if isolated_api_test(
        "capable_stop_sends_scoped_id_without_preflight_and_acknowledges_owned_part",
    ) {
        return;
    }
    use sidenote::core::{
        self,
        meeting_completion::{self, Wait},
    };

    let (api, mut state, _) = Fixture::start_scoped();
    let id = "100-1";
    attach_owned_recording(&mut state, id);
    api.data.lock().unwrap().commands.clear();
    state.hex_record_stop(recording_id(&state));
    Fixture::finish(&mut state);
    Fixture::stop_status(&mut state);

    let data = api.data.lock().unwrap();
    assert_eq!(data.commands, ["meeting-stop", "status"]);
    assert_eq!(
        data.stop_requests,
        vec![json!({"command":"meeting-stop","id":id,"version":sidenote::hex_engine::PROTOCOL})]
    );
    drop(data);
    let saved = meeting_completion::reopen(&core::state_dir(), id, id)
        .unwrap()
        .expect("acknowledged scoped Stop receipt");
    assert_eq!(saved.wait, Wait::Completed);
}

#[test]
fn capable_stop_replies_confirm_only_changed() {
    if isolated_api_test("capable_stop_replies_confirm_only_changed") {
        return;
    }
    let (api, state, _) = Fixture::start_scoped();
    let engine = state.hex.engine.clone();
    let caps = api::scoped_caps();
    let reset = || {
        let mut data = api.data.lock().unwrap();
        data.id = Some("100-1");
        data.meeting_state = None;
        data.stop_changed = true;
        data.stop_busy = false;
        data.stop_reply = None;
        data.commands.clear();
        data.stop_requests.clear();
    };

    reset();
    let (sample, result) = engine.record_stop("100-1", &caps);
    assert!(sample.is_none(), "a capable Stop needs no status preflight");
    assert!(result.is_ok(), "changed Stop was refused: {result:?}");
    assert_eq!(api.data.lock().unwrap().commands, ["meeting-stop"]);

    reset();
    api.data.lock().unwrap().stop_changed = false;
    let (_, result) = engine.record_stop("100-1", &caps);
    let code = match result {
        Err(HexError::Failed { code, .. }) => code,
        other => panic!("unchanged Stop must be refused: {other:?}"),
    };
    assert_eq!(code.as_deref(), Some("not-recording"));
    assert_eq!(api.data.lock().unwrap().id, Some("100-1"));
    assert_eq!(api.data.lock().unwrap().commands, ["meeting-stop"]);

    for body in [
        json!({"version": sidenote::hex_engine::PROTOCOL, "status": "done"}),
        json!({"version": sidenote::hex_engine::PROTOCOL, "status": "done", "changed": "true"}),
    ] {
        reset();
        api.data.lock().unwrap().stop_reply = Some((200, body.to_string()));
        let (_, result) = engine.record_stop("100-1", &caps);
        assert!(
            result.is_err(),
            "Stop without changed: true was accepted: {body}"
        );
    }

    reset();
    api.data.lock().unwrap().stop_busy = true;
    let (_, result) = engine.record_stop("100-1", &caps);
    let code = match result {
        Err(HexError::Failed { code, .. }) => code,
        other => panic!("busy Stop must be refused: {other:?}"),
    };
    assert_eq!(code.as_deref(), Some("busy"));
    assert_eq!(api.data.lock().unwrap().id, Some("100-1"));
    assert_eq!(api.data.lock().unwrap().commands, ["meeting-stop"]);

    reset();
    api.data.lock().unwrap().id = Some("200-2");
    let (_, result) = engine.record_stop("100-1", &caps);
    let code = match result {
        Err(HexError::Failed { code, .. }) => code,
        other => panic!("mismatched Stop must be refused: {other:?}"),
    };
    assert_eq!(code.as_deref(), Some("meeting-mismatch"));
    assert_eq!(api.data.lock().unwrap().id, Some("200-2"));
    assert_eq!(api.data.lock().unwrap().commands, ["meeting-stop"]);
}

#[test]
fn scoped_stop_race_does_not_acknowledge_or_stop_replacement() {
    if isolated_api_test("scoped_stop_race_does_not_acknowledge_or_stop_replacement") {
        return;
    }
    use sidenote::core::{self, meeting_completion};

    let (api, mut state, _) = Fixture::start_scoped();
    let id = "100-1";
    attach_owned_recording(&mut state, id);
    let displayed = recording_id(&state);
    api.data.lock().unwrap().commands.clear();
    let (arrived, release) = api.hold_stop();
    state.hex_record_stop(displayed);
    arrived.recv_timeout(Duration::from_secs(5)).unwrap();
    api.data.lock().unwrap().id = Some("200-2");
    release.send(()).unwrap();
    Fixture::finish(&mut state);

    let data = api.data.lock().unwrap();
    assert_eq!(data.commands, ["meeting-stop"]);
    assert_eq!(
        data.stop_requests,
        vec![json!({"command":"meeting-stop","id":id,"version":sidenote::hex_engine::PROTOCOL})]
    );
    assert_eq!(data.id, Some("200-2"), "replacement B must keep recording");
    drop(data);
    assert!(!state.hex_stop_pending());
    assert!(state.hex.finishing_stops.is_empty());
    assert!(state.hex.pending_stop_receipts.is_empty());
    assert!(
        meeting_completion::reopen(&core::state_dir(), id, id)
            .unwrap()
            .is_none(),
        "meeting-mismatch acknowledged the owned Stop"
    );
}

#[test]
fn scoped_stop_timeout_stays_unconfirmed_without_acknowledging() {
    if isolated_api_test("scoped_stop_timeout_stays_unconfirmed_without_acknowledging") {
        return;
    }
    use sidenote::core::{self, meeting_completion};

    let (api, mut state, _) = Fixture::start_scoped();
    let id = "100-1";
    attach_owned_recording(&mut state, id);
    {
        let mut data = api.data.lock().unwrap();
        data.stop_reply = Some((504, String::new()));
        data.commands.clear();
    }
    state.hex_record_stop(recording_id(&state));
    Fixture::finish(&mut state);
    Fixture::stop_status(&mut state);

    let data = api.data.lock().unwrap();
    assert_eq!(data.commands, ["meeting-stop", "status"]);
    assert_eq!(data.id, Some(id), "the timed-out Stop may still be live");
    drop(data);
    assert!(state.hex_stop_pending());
    assert!(state.hex.finishing_stops.is_empty());
    assert!(state.hex.pending_stop_receipts.is_empty());
    assert!(
        meeting_completion::reopen(&core::state_dir(), id, id)
            .unwrap()
            .is_none(),
        "a timed-out Stop acknowledged the owned Stop"
    );
}

#[test]
fn old_pin_stop_keeps_unscoped_preflight() {
    if isolated_api_test("old_pin_stop_keeps_unscoped_preflight") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    api.data.lock().unwrap().commands.clear();
    state.hex_record_stop(recording_id(&state));
    Fixture::finish(&mut state);
    Fixture::stop_status(&mut state);

    let data = api.data.lock().unwrap();
    assert_eq!(data.commands, ["status", "meeting-stop", "status"]);
    assert_eq!(
        data.stop_requests,
        vec![json!({"command":"meeting-stop","version":sidenote::hex_engine::PROTOCOL})]
    );
}

#[test]
fn scoped_capable_idless_stop_sends_unscoped_and_completes() {
    if isolated_api_test("scoped_capable_idless_stop_sends_unscoped_and_completes") {
        return;
    }
    let (api, mut state, _) = Fixture::start_scoped();
    {
        let mut data = api.data.lock().unwrap();
        data.id = None;
        data.meeting_state = Some("recording");
        data.commands.clear();
    }
    let sample = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(sample));
    assert_eq!(recording_id(&state), None);
    assert!(state.hex_recording());
    {
        let mut data = api.data.lock().unwrap();
        data.commands.clear();
        data.stop_requests.clear();
    }
    state.hex_record_stop(recording_id(&state));
    Fixture::finish(&mut state);
    Fixture::stop_status(&mut state);

    let data = api.data.lock().unwrap();
    assert_eq!(data.stops, 1, "id-less Stop on a scoped pin must send once");
    assert_eq!(data.commands, ["status", "meeting-stop", "status"]);
    assert_eq!(
        data.stop_requests,
        vec![json!({"command":"meeting-stop","version":sidenote::hex_engine::PROTOCOL})]
    );
    drop(data);
    assert!(!state.hex_stop_pending());
    assert!(state.hex.error.is_none());
}

#[test]
fn scoped_capable_idless_refusal_clears_pending_stop() {
    if isolated_api_test("scoped_capable_idless_refusal_clears_pending_stop") {
        return;
    }
    let (api, mut state, _) = Fixture::start_scoped();
    {
        let mut data = api.data.lock().unwrap();
        data.id = None;
        data.meeting_state = Some("recording");
        data.stop_changed = false;
        data.commands.clear();
    }
    let sample = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(sample));
    assert_eq!(recording_id(&state), None);
    assert!(state.hex_recording());
    {
        let mut data = api.data.lock().unwrap();
        data.commands.clear();
        data.stop_requests.clear();
    }
    state.hex_record_stop(recording_id(&state));
    Fixture::finish(&mut state);
    {
        let data = api.data.lock().unwrap();
        assert_eq!(
            data.stops, 1,
            "refused id-less Stop must still send unscoped"
        );
        assert!(
            data.stop_requests
                .iter()
                .all(|request| request.get("id").is_none()),
            "id-less Stop must not send an id: {:?}",
            data.stop_requests
        );
    }
    assert!(
        !state.hex_stop_pending(),
        "refused Stop must not stay pending"
    );
    assert_eq!(state.hex.error, Some("Hex says no meeting is recording."));
    state.hex_record_stop(recording_id(&state));
    Fixture::finish(&mut state);
    assert_eq!(
        api.data.lock().unwrap().stops,
        2,
        "second Stop must send after the refusal cleared pending"
    );
    assert!(!state.hex_stop_pending());
}

fn header(state: &State, _: &mut rune::Cx<State>) -> rune::El {
    let control = crate::ui::live::parts_control(state, crate::ui::theme::palette(false));
    rune_kit::root(rune::row().children(control), Vec::new())
}

#[test]
fn owned_ask_pill_pause_dispatches_the_stop_for_the_active_part() {
    use crate::ui::live::{Live, Phase};
    use sidenote::core::meeting_parts::{Meeting, Part, Phase as SavedPhase};

    if isolated_api_test("owned_ask_pill_pause_dispatches_the_stop_for_the_active_part") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let mut live = Live::scene(Phase::Recording, None);
    live.session = Some(Meeting {
        id: "100-1".into(),
        phase: SavedPhase::Recording,
        parts: vec![Part {
            id: "100-1".into(),
            started_ms: 100,
            duration_ms: 1000,
        }],
        ..Default::default()
    });
    state.live = Some(live);
    state.live_open = false;
    let mut ui = rune::Runtime::new(state, header, (600.0, 160.0), rune::Env::default());
    let pause = |ui: &rune::Runtime<State>| {
        ui.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("meeting-pause"))
            .expect("away-page Pause")
    };
    ui.update(|state, _| state.hex.record_busy = true);
    ui.frame(0.0);
    let disabled = pause(&ui);
    assert_eq!(disabled.label.as_deref(), Some("Pause recording"));
    assert_eq!(
        disabled.help.as_deref().and_then(|h| h.lines().next()),
        Some("Pause")
    );
    assert!(!disabled.focusable);

    let [x, y, width, height] = disabled.rect;
    assert_eq!((width, height), (32.0, 32.0));
    let (x, y) = (x + width / 2.0, y + height / 2.0);
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
    ui.frame(0.0);
    assert!(!ui.state.hex_stop_pending());
    assert_eq!(api.data.lock().unwrap().stops, 0);

    ui.update(|state, _| state.hex.record_busy = false);
    ui.frame(0.0);
    let enabled = pause(&ui);
    assert_eq!(enabled.label.as_deref(), Some("Pause recording"));
    assert_eq!(enabled.help.as_deref(), Some("Pause"));
    assert!(enabled.focusable);
    assert!(ui.find("hex-stop").is_none());
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
    ui.frame(0.0);
    assert!(ui.state.hex_stop_pending());
    ui.update(|state, _| Fixture::finish(state));
    assert_eq!(api.data.lock().unwrap().stops, 1);
    assert_eq!(api.data.lock().unwrap().id, None);
}

#[test]
fn expired_stop_reconciles_each_hex_outcome() {
    if isolated_api_test("expired_stop_reconciles_each_hex_outcome") {
        return;
    }
    for phase in ["idle", "transcribing", "recording", "timeout"] {
        let (api, mut state, now) = Fixture::start();
        state.hex_status_at(Err(HexError::Timeout), now + Duration::from_secs(11));
        state.live_open = false;
        {
            let mut data = api.data.lock().unwrap();
            data.meeting_state = Some(phase);
            data.id = (phase == "recording").then_some("200-2");
            data.status_timeout = phase == "timeout";
        }
        assert_eq!(
            crate::ui::nav::recording_words(&state, false),
            "Checking the recording\u{2026}"
        );
        state.hex_stop_observed(
            recording_id(&state),
            crate::ui::hex::recording_start_ms(&state),
        );
        assert!(state.hex.record_busy, "{phase}");
        Fixture::finish(&mut state);
        let unknown = phase == "timeout";
        let active = unknown || phase == "recording";
        assert_eq!(state.hex.connection.expired(), unknown, "{phase}");
        let words = crate::ui::nav::recording_words(&state, false);
        assert_eq!(
            words == "Checking the recording\u{2026}",
            unknown,
            "{phase}"
        );
        assert_eq!(state.ask_live_meeting(), active, "{phase}");
        assert_eq!(state.hex_stop_pending(), phase == "transcribing");
        assert_eq!(api.data.lock().unwrap().stops, 0, "{phase}");
        if phase == "recording" {
            assert_eq!(recording_id(&state).as_deref(), Some("200-2"));
            assert!(words.starts_with("Recording "));
        }
    }
}

#[test]
fn stale_stop_uses_command_budget_with_cached_capabilities() {
    if isolated_api_test("stale_stop_uses_command_budget_with_cached_capabilities") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    api.data.lock().unwrap().delay = Duration::from_millis(1000);
    Fixture::stop(&mut state);
    let (stops, id) = {
        let data = api.data.lock().unwrap();
        (data.stops, data.id)
    };
    assert_eq!(stops, 1, "Stop must survive a status slower than 750 ms");
    assert_eq!(id, None);
    assert!(state.hex.error.is_none());
}

#[cfg(windows)]
#[test]
fn shutdown_after_expired_stop_releases_controls_and_preserves_recovery() {
    use crate::ui::live::Phase;
    use sidenote::core::{self, meeting_parts, notes};
    use std::fs;

    if isolated_api_test("shutdown_after_expired_stop_releases_controls_and_preserves_recovery") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let root = core::state_dir();
    let id = "100-1";
    let part = core::meetings_dir().join(id);
    fs::create_dir_all(&part).unwrap();
    let manifest = part.join("manifest.json");
    fs::write(&manifest, r#"{"status":"recording","duration_ms":1000}"#).unwrap();
    let transcript = part.join("transcript.ndjson");
    let row = r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#;
    fs::write(&transcript, row).unwrap();
    fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
    )
    .unwrap();
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    assert_eq!(
        state.live.as_ref().unwrap().session.as_ref().unwrap().id,
        id
    );

    let stale_shutdown = sample_status(|| Err(HexError::HexNotRunning));
    api.data.lock().unwrap().stop_state = Some("transcribing");
    let (arrived, release) = api.hold_stop();
    let personal_notes = "Synthetic personal notes before shutdown";
    state.live_notes = rune::TextEdit::new(personal_notes);
    state.meeting_generate();
    assert!(state.hex.record_busy && state.hex_stop_pending());
    arrived.recv_timeout(Duration::from_secs(2)).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    release.send(()).unwrap();
    Fixture::finish(&mut state);
    state.live_tick();
    api.assert_stops(1);
    assert_eq!(state.hex.state().unwrap().meeting_state, "transcribing");
    fs::write(&manifest, r#"{"status":"transcribing","duration_ms":1000}"#).unwrap();
    assert!(state.hex_stop_tick(Instant::now() + Duration::from_secs(31), &mut Tx::default()));
    Fixture::stop_status(&mut state);
    assert!(state.hex_stop_unconfirmed());
    assert_eq!(
        state.install_blocker(),
        Some("Waiting for the recording command.")
    );

    for (case, sample) in [
        ("stale shutdown", stale_shutdown),
        ("timeout", sample_status(|| Err(HexError::Timeout))),
        (
            "generic failure",
            sample_status(|| {
                Err(HexError::Failed {
                    code: None,
                    stderr_summary: "fixture transport failure",
                })
            }),
        ),
        (
            "unsupported",
            sample_status(|| Err(HexError::unsupported(CompatibilityReason::ResponseVersion))),
        ),
    ] {
        state.apply_event(Event::Hex(Msg::ObservedStatus(sample)));
        assert!(state.hex_stop_unconfirmed(), "{case}");
    }
    state.apply_event(Event::Hex(Msg::WatcherStopped));
    assert!(state.hex_stop_unconfirmed());

    state.hex_recheck_stop();
    assert!(state.hex_stop_pending() && !state.hex_stop_unconfirmed());
    state.apply_event(shutdown_event(Instant::now()));
    assert!(!state.hex_stop_pending());
    Fixture::stop_status(&mut state);
    assert!(state.hex.stopped());
    assert_ne!(
        state.install_blocker(),
        Some("Waiting for the recording command.")
    );
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert!(live.generate_after_pause);
    let saved = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Paused);
    assert_eq!(saved.parts[0].id, id);
    assert_eq!(saved.requested_parts, 0);
    assert_eq!(notes::status(id), None);
    let prepared = meeting_parts::inputs(&root).join(id);
    assert_eq!(
        fs::read_to_string(prepared.join("notes.md")).unwrap(),
        personal_notes
    );
    assert_eq!(fs::read_to_string(&transcript).unwrap(), row);

    fs::write(&manifest, r#"{"status":"complete","duration_ms":1000}"#).unwrap();
    let work = state.capture_live_work();
    state.live_sync();
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Making);
    assert!(!live.generate_after_pause);
    assert_eq!(
        meeting_parts::read(&root, id)
            .unwrap()
            .unwrap()
            .requested_parts,
        1
    );
    assert!(
        fs::read_to_string(prepared.join("transcript.ndjson"))
            .unwrap()
            .contains("Synthetic part")
    );
    work.try_recv().expect("deferred notes submission")();
    let event = state
        .events_rx
        .try_iter()
        .find(|event| matches!(event, Event::Hex(Msg::NotesRequested { .. })))
        .expect("notes submission result");
    assert!(matches!(
        &event,
        Event::Hex(Msg::NotesRequested {
            result: Ok(Some(_)),
            ..
        })
    ));
    state.apply_event(event);
    assert_eq!(notes::status(id), Some(notes::JobState::Queued));
    drop(work);
    state.live_writer = None;

    api.data.lock().unwrap().meeting_state = Some("idle");
    let idle = command_status_sample(&state);
    state.apply_event(Event::Hex(Msg::ObservedStatus(idle)));
    assert_eq!(
        start_blocked(&state),
        native_start_block_reason(&state, sidenote::recorder::native_availability())
    );
    assert_eq!(api.data.lock().unwrap().starts, 0);
}

#[cfg(windows)]
fn summary_fixture() -> (Fixture, State) {
    use sidenote::core::recording_guard::{MIN_DURATION_MS, MIN_WORDS};
    use sidenote::core::{self, meeting_parts};
    use std::fs;

    let (api, mut state, _) = Fixture::start_idle();
    state.config.features.annotations = false;
    let root = core::state_dir();
    let hex = core::meetings_dir();
    for id in ["100-1", "101-1", "200-2", "201-2"] {
        let folder = hex.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            json!({"status":"complete","duration_ms":MIN_DURATION_MS}).to_string(),
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            json!({"start_ms":0,"end_ms":MIN_DURATION_MS,"text":"Synthetic ".repeat(MIN_WORDS),"source":"microphone"}).to_string(),
        )
        .unwrap();
    }
    for (id, part, started) in [("100-1", "101-1", 100), ("200-2", "201-2", 200)] {
        let mut session = meeting_parts::Meeting::begin(&root, id, started).unwrap();
        session.resume(&root, part, started + 1).unwrap();
        session.pause(&root).unwrap();
        state
            .meetings
            .push(core::Meeting::load_pending(&meeting_parts::inputs(&root).join(id)).unwrap());
    }
    fs::write(
        root.join("config.json"),
        r#"{"version":1,"notes":{"engine":"off","auto":false}}"#,
    )
    .unwrap();

    (api, state)
}

#[cfg(windows)]
fn capture_summary(state: &mut State, id: &str) -> Box<dyn FnOnce() + Send> {
    use crate::ui::live::Phase;

    state.select(id, &mut Tx::default());
    assert!(state.parts_select());
    let work = state.capture_live_work();
    state.meeting_generate();
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    let submit = work.try_recv().expect("summary submission");
    state.live_writer = None;
    submit
}

#[cfg(windows)]
fn receive_summary_failure(state: &State, expected: &str) -> Event {
    let event = state
        .events_rx
        .try_iter()
        .find(|event| matches!(event, Event::Hex(Msg::NotesRequested { .. })))
        .expect("summary submission result");
    assert!(matches!(
        &event,
        Event::Hex(Msg::NotesRequested { id, result: Err(HexError::Unsupported(detail)), .. })
            if id == expected && detail.reason == CompatibilityReason::NotesRequestUnavailable
    ));
    event
}

#[cfg(windows)]
#[test]
fn late_summary_failure_only_changes_its_meeting_and_request() {
    use crate::ui::live::Phase;
    use sidenote::core::{self, meeting_parts, meeting_parts::Phase as SavedPhase};

    if isolated_api_test("late_summary_failure_only_changes_its_meeting_and_request") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    let root = core::state_dir();
    let (alpha, beta) = ("100-1", "200-2");
    let saved_phase = |id| meeting_parts::read(&root, id).unwrap().unwrap().phase;

    let submit_alpha = capture_summary(&mut state, alpha);
    let submit_beta = capture_summary(&mut state, beta);
    submit_beta();
    let beta_failure = receive_summary_failure(&state, beta);
    assert_eq!(
        state.install_blocker(),
        Some("Waiting to queue the meeting summary.")
    );
    submit_alpha();
    assert_eq!(state.install_blocker(), None);

    state.apply_event(receive_summary_failure(&state, alpha));
    let live = state.live.as_ref().unwrap();
    assert_eq!(state.selected.as_deref(), Some(beta));
    assert_eq!(live.session.as_ref().unwrap().id, beta);
    assert_eq!(live.phase, Phase::Making);
    assert_eq!(saved_phase(beta), SavedPhase::Ended);
    assert!(error_bar(&state, crate::ui::theme::palette(false)).is_none());
    assert_eq!(saved_phase(alpha), SavedPhase::Paused);
    state.apply_event(beta_failure);
    assert_eq!(saved_phase(beta), SavedPhase::Paused);

    let submit_old = capture_summary(&mut state, alpha);
    submit_old();
    let stale_failure = receive_summary_failure(&state, alpha);
    // A confirmed Pause allows another Generate before the old event is consumed.
    state.parts_paused();
    let submit_new = capture_summary(&mut state, alpha);
    state.apply_event(stale_failure);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    assert_eq!(saved_phase(alpha), SavedPhase::Ended);
    assert!(error_bar(&state, crate::ui::theme::palette(false)).is_none());
    assert_eq!(
        state.install_blocker(),
        Some("Waiting to queue the meeting summary.")
    );
    submit_new();
    state.apply_event(receive_summary_failure(&state, alpha));
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
    assert_eq!(saved_phase(alpha), SavedPhase::Paused);
    assert!(error_bar(&state, crate::ui::theme::palette(false)).is_some());
}

#[cfg(windows)]
#[test]
fn switching_meetings_hides_the_previous_summary_failure() {
    if isolated_api_test("switching_meetings_hides_the_previous_summary_failure") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    let (alpha, beta) = ("100-1", "200-2");
    let submit = capture_summary(&mut state, alpha);
    let mut tx = Tx::default();
    state.select(beta, &mut tx);
    state.select(alpha, &mut tx);
    submit();
    state.apply_event(receive_summary_failure(&state, alpha));
    let palette = crate::ui::theme::palette(false);
    assert!(error_bar(&state, palette).is_some());
    state.select(beta, &mut tx);
    assert!(error_bar(&state, palette).is_none());
    state.select(alpha, &mut tx);
    assert!(error_bar(&state, palette).is_some());
}

#[cfg(windows)]
const SUMMARY_APP_CONFIG: &str = r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","helper":"claude","auto":false,"enabled_at_ms":1}}"#;

#[cfg(windows)]
#[test]
fn pending_generate_refuses_summary_writes_until_its_reply() {
    use crate::ui::{ai_notes::SUMMARY_STARTING, live::Phase, notes_status::Job};
    use sidenote::core::{self, meeting_parts, notes, notes::Request};
    use std::fs;

    if isolated_api_test("pending_generate_refuses_summary_writes_until_its_reply") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    let root = core::state_dir();
    let config = root.join("config.json");
    let off = fs::read(&config).unwrap();
    let id = "100-1";
    let submit = capture_summary(&mut state, id);
    fs::write(&config, SUMMARY_APP_CONFIG).unwrap();
    state.ai_notes.settings = Some(notes::settings().unwrap());
    state.ai_notes.found = vec![(notes::Helper::Codex, true)];
    let previous = Job {
        state: notes::JobState::HelperLimit { exit: Some(1) },
        helper: Some(notes::Helper::Claude),
        request: Some(Request::FirstPart),
        ..Job::queued()
    };
    let retry = previous.retry_request();
    assert_eq!(retry, Request::FirstPart);
    state.ai_notes.jobs.insert(id.into(), previous);
    let generation = state.ai_notes.generation;
    let palette = crate::ui::theme::palette(false);
    let assert_refused = |state: &State| {
        assert_eq!(
            state.hex.summary_refusal,
            Some((id.into(), SUMMARY_STARTING))
        );
        assert!(error_bar(state, palette).is_some());
        assert_eq!(state.ai_notes.generation, generation);
        assert!(state.ai_notes.pending.is_none());
        assert!(state.ai_notes.retry_after_save.is_none());
        assert_eq!(notes::status(id), None);
        assert_eq!(fs::read_to_string(&config).unwrap(), SUMMARY_APP_CONFIG);
    };

    for mode in [Request::MakeNotes, Request::TryAgain, retry] {
        state.hex.summary_refusal = None;
        state.request_notes(id.into(), mode);
        assert_refused(&state);
    }
    state.hex.summary_refusal = None;
    state.use_codex_for_summary(id.into());
    assert_refused(&state);

    fs::write(&config, off).unwrap();
    submit();
    fs::write(&config, SUMMARY_APP_CONFIG).unwrap();
    state.hex.summary_refusal = None;
    state.request_notes(id.into(), Request::MakeNotes);
    assert_refused(&state);

    state.apply_event(receive_summary_failure(&state, id));
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
    let saved = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Paused);
    assert_eq!(
        state.hex.notes_error.get(id).copied(),
        Some("Notes could not start. Check the notes engine and try Generate notes again.")
    );
    assert_eq!(notes::status(id), None);

    let work = state.capture_live_work();
    state.request_notes(id.into(), Request::MakeNotes);
    work.try_recv()
        .expect("Write summary is accepted after Generate resolves")();
    assert_eq!(notes::status(id), Some(notes::JobState::Queued));
}

#[cfg(windows)]
#[test]
fn pending_generate_allows_other_meetings_and_task_only_requests() {
    use crate::ui::ai_notes::Completion;
    use sidenote::core::{self, meeting_parts, notes, notes::Request};
    use std::fs;

    if isolated_api_test("pending_generate_allows_other_meetings_and_task_only_requests") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    let (alpha, beta) = ("100-1", "200-2");
    let _generate = capture_summary(&mut state, alpha);
    let root = core::state_dir();
    fs::write(root.join("config.json"), SUMMARY_APP_CONFIG).unwrap();
    state.ai_notes.settings = Some(notes::settings().unwrap());
    let mut other = meeting_parts::read(&root, beta).unwrap().unwrap();
    other.prepare_notes(&root, &core::meetings_dir()).unwrap();
    let folder = meeting_parts::inputs(&root).join(alpha);
    fs::write(
        folder.join("english-summary.json"),
        r#"{"context":["Fixture summary"]}"#,
    )
    .unwrap();

    for (id, mode) in [(beta, Request::MakeNotes), (alpha, Request::RedoTasks)] {
        state.select(id, &mut Tx::default());
        state.request_notes(id.into(), mode);
        assert!(state.ai_notes.pending.is_some());
        let deadline = Instant::now() + Duration::from_secs(2);
        let reply = loop {
            let event = state
                .events_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for {mode:?} for {id}: {error}"));
            match event {
                // State::new starts these refreshes on the same event channel.
                Event::Area { refresh: true, .. } | Event::MemoryRefreshed { .. } => {
                    state.apply_event(event);
                }
                _ => break event,
            }
        };
        match &reply {
            Event::AiNotes {
                result: Ok(Completion::Requested(meeting, _)),
                ..
            } => assert_eq!(meeting, id, "wrong meeting in {mode:?} reply"),
            Event::AiNotes {
                result: Err(error), ..
            } => panic!("{mode:?} for {id} failed: {error}"),
            _ => panic!(
                "expected {mode:?} reply for {id}, got event {:?}",
                std::mem::discriminant(&reply)
            ),
        }
        state.apply_event(reply);
        assert_eq!(notes::status(id), Some(notes::JobState::Queued));
        assert!(state.pending_notes_submissions.contains_key(alpha));
        assert!(state.hex.notes_error.is_empty());
    }
}

#[cfg(windows)]
#[test]
fn refused_summary_preserves_another_meetings_error() {
    use sidenote::core::{self, notes::Request};
    if isolated_api_test("refused_summary_preserves_another_meetings_error") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    let (alpha, beta) = ("100-1", "200-2");
    let submit_alpha = capture_summary(&mut state, alpha);
    capture_summary(&mut state, beta)();
    state.apply_event(receive_summary_failure(&state, beta));
    let failure = "Notes could not start. Check the notes engine and try Generate notes again.";
    let expected = std::collections::HashMap::from([(beta.into(), failure)]);
    assert_eq!(state.hex.notes_error, expected);

    state.select(alpha, &mut Tx::default());
    state.request_notes(alpha.into(), Request::FirstPart);
    assert!(state.hex.summary_refusal.is_some());
    assert_eq!(state.hex.notes_error, expected);
    std::fs::write(core::state_dir().join("config.json"), SUMMARY_APP_CONFIG).unwrap();
    // Put a refresh ahead of the reply regardless of when the startup worker finishes.
    state
        .events_tx
        .send(Event::Area {
            generation: 0,
            refresh: true,
            worker: std::thread::current().id(),
            result: Err("synthetic startup refresh".into()),
        })
        .unwrap();
    submit_alpha();
    let reply = state
        .events_rx
        .try_iter()
        .find(|event| {
            !matches!(
                event,
                Event::Area { refresh: true, .. } | Event::MemoryRefreshed { .. }
            )
        })
        .expect("Alpha Generate reply");
    assert!(
        matches!(&reply, Event::Hex(Msg::NotesRequested { id, result: Ok(Some(_)), .. }) if id == alpha),
        "expected successful Alpha Generate reply, got {}",
        match &reply {
            Event::Hex(Msg::NotesRequested { id, result, .. }) => {
                format!("NotesRequested for {id}: {result:?}")
            }
            Event::Hex(msg) => format!("Hex({:?})", std::mem::discriminant(msg)),
            Event::Area { refresh, .. } => format!("Area {{ refresh: {refresh}, .. }}"),
            Event::MemoryRefreshed { .. } => "MemoryRefreshed".into(),
            _ => format!("{:?}", std::mem::discriminant(&reply)),
        }
    );
    state.apply_event(reply);
    assert!(state.hex.summary_refusal.is_none());
    assert_eq!(state.hex.notes_error, expected);
    state.select(beta, &mut Tx::default());
    assert_eq!(state.hex.notes_error, expected);
    assert!(error_bar(&state, crate::ui::theme::palette(false)).is_some());
}

#[cfg(windows)]
fn shutdown_event(sent: Instant) -> Event {
    Event::Hex(Msg::ObservedStatus((sent, Err(HexError::HexNotRunning))))
}

#[cfg(windows)]
#[test]
fn pre_stop_shutdown_is_newer_than_the_last_accepted_status() {
    if isolated_api_test("pre_stop_shutdown_is_newer_than_the_last_accepted_status") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let initial = command_status_sample(&state);
    let last = initial.0;
    state.apply_event(Event::Hex(Msg::ObservedStatus(initial)));
    let stale = last + Duration::from_millis(1);
    let started = last + Duration::from_millis(2);
    state.hex_begin_stop(0, started, true);
    assert!(state.hex_stop_command_finished(0, started, started + Duration::from_millis(1)));
    assert!(state.hex_stop_tick(started + Duration::from_secs(31), &mut Tx::default()));
    state.apply_event(shutdown_event(stale));
    assert_eq!(state.hex.last_status_request, Some(stale));
    assert!(state.hex_stop_unconfirmed());
}

#[cfg(windows)]
#[test]
fn plain_pause_retries_its_save_after_shutdown() {
    use crate::ui::live::Phase;
    use sidenote::core::{self, meeting_parts};
    use std::fs;

    if isolated_api_test("plain_pause_retries_its_save_after_shutdown") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let id = "100-1";
    let part = core::meetings_dir().join(id);
    fs::create_dir_all(&part).unwrap();
    let manifest = part.join("manifest.json");
    fs::write(&manifest, r#"{"status":"recording","duration_ms":1000}"#).unwrap();
    fs::write(part.join("transcript.ndjson"), "").unwrap();
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));

    let (arrived, release) = api.hold_stop();
    state.meeting_pause();
    arrived.recv_timeout(Duration::from_secs(5)).unwrap();
    let during = Instant::now();
    assert!(state.hex_stop_tick(Instant::now() + Duration::from_secs(31), &mut Tx::default()));
    release.send(()).unwrap();
    Fixture::finish(&mut state);
    api.assert_stops(1);
    state.apply_event(shutdown_event(during));
    assert_eq!(state.hex.last_status_request, Some(during));
    assert!(state.hex_stop_unconfirmed());

    let root = core::state_dir();
    let record = root.join("local/meeting-parts/100-1.json");
    let backup = record.with_extension("bak");
    fs::rename(&record, &backup).unwrap();
    fs::create_dir(&record).unwrap();
    state.apply_event(shutdown_event(Instant::now()));
    assert!(!state.hex_stop_pending());
    assert_eq!(state.hex.error, Some("Could not save paused meeting."));
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Recording);

    fs::remove_dir(&record).unwrap();
    fs::rename(backup, record).unwrap();
    fs::write(manifest, r#"{"status":"complete","duration_ms":1000}"#).unwrap();
    state.apply_event(shutdown_event(Instant::now()));
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
    let saved = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Paused);
    assert_eq!(saved.requested_parts, 0);
}

#[test]
fn stop_keeps_the_identity_captured_by_the_rendered_button() {
    if isolated_api_test("stop_keeps_the_identity_captured_by_the_rendered_button") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let displayed = recording_id(&state);
    api.data.lock().unwrap().id = Some("200-2");
    let newer = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(newer));
    state.hex_record_stop(displayed);
    let (stops, id) = {
        let data = api.data.lock().unwrap();
        (data.stops, data.id)
    };
    assert_eq!(stops, 0);
    assert_eq!(id, Some("200-2"));
    assert!(state.hex.error.unwrap().contains("changed before Stop"));
    assert!(state.hex.error.unwrap().contains("Stop it from Hex"));
}

#[test]
fn newer_watcher_status_supersedes_delayed_stop_snapshots() {
    if isolated_api_test("newer_watcher_status_supersedes_delayed_stop_snapshots") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let old = sample_status(|| state.hex.engine.status());
    api.data.lock().unwrap().meeting_state = Some("transcribing");
    let started = Instant::now();
    state.hex_begin_stop(0, started, true);
    let deadline = state.hex.stop.as_ref().unwrap().deadline.unwrap();
    state.hex_apply(Msg::ObservedStatus(sample_status(|| {
        state.hex.engine.status()
    })));
    for stale in [
        Msg::Done(
            Action::Stop(0, StopReply::boxed(started, Some(old.clone()))),
            Err(HexError::Timeout),
        ),
        Msg::StopStatus(deadline, old),
    ] {
        state.hex_apply(stale);
        assert!(!state.hex_recording());
        assert!(!state.ask_live_meeting());
    }
}

#[test]
fn superseded_stop_refusal_keeps_transcribing_meeting_pending() {
    if isolated_api_test("superseded_stop_refusal_keeps_transcribing_meeting_pending") {
        return;
    }
    use crate::ui::live::Phase;

    let (api, mut state, _) = Fixture::start();
    let part = sidenote::core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&part).unwrap();
    std::fs::write(part.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(state.live.as_ref().unwrap().session.is_some());
    {
        let mut data = api.data.lock().unwrap();
        data.id = None;
        data.meeting_state = Some("transcribing");
    }
    state.meeting_pause();
    assert!(state.hex_stop_pending());

    // Hold the real Stop reply until a later watcher observation has been applied.
    let deadline = Instant::now() + Duration::from_secs(2);
    let refusal = loop {
        let event = state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("Stop refusal");
        if let Event::Hex(msg @ Msg::Done(Action::Stop(..), _)) = event {
            break msg;
        }
    };
    let Msg::Done(Action::Stop(_, reply), Err(HexError::Failed { code, .. })) = &refusal else {
        panic!("expected Stop refusal with a preflight status");
    };
    let preflight = reply.sample.as_ref().expect("Stop preflight status");
    assert_eq!(code.as_deref(), Some("recording-changed"));
    assert_eq!(preflight.1.as_ref().unwrap().meeting_state, "transcribing");
    let watcher = sample_status(|| state.hex.engine.status());
    assert!(watcher.0 > preflight.0);
    let watcher_sent = watcher.0;
    state.hex_apply(Msg::ObservedStatus(watcher));
    assert_eq!(state.hex.last_status_request, Some(watcher_sent));
    assert_eq!(state.hex.state().unwrap().meeting_state, "transcribing");
    state.hex_apply(refusal);

    assert!(state.hex_stop_pending());
    assert_eq!(
        recorder_start_block_reason(&state),
        Some("Check that the built-in recorder has finished the previous recording.")
    );
    state.meeting_resume();
    state.new_meeting();
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Recording);
    assert!(live.session.as_ref().unwrap().pending_start_ms.is_none());
    assert!(!state.hex.record_busy);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    Fixture::stop_status(&mut state);
    assert!(state.hex_stop_pending());
}

#[test]
fn late_status_replies_do_not_renew_recording_freshness() {
    if isolated_api_test("late_status_replies_do_not_renew_recording_freshness") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    assert!(state.hex_running());
    let status = state.hex.engine.status_for_command().unwrap();
    let late = (Instant::now() - Duration::from_secs(11), Ok(status));
    let started = Instant::now();
    state.hex_begin_stop(0, started, true);
    let deadline = state.hex.stop.as_ref().unwrap().deadline.unwrap();

    for (source, msg) in [
        ("watcher", Msg::ObservedStatus(late.clone())),
        ("Stop completion", Msg::StopStatus(deadline, late.clone())),
        (
            "Stop preflight",
            Msg::Done(
                Action::Stop(0, StopReply::boxed(started, Some(late))),
                Err(HexError::unsupported(
                    CompatibilityReason::RecordStopCapability,
                )),
            ),
        ),
    ] {
        state.hex_apply(msg);
        assert!(
            state.hex.status.as_ref().is_some_and(Result::is_ok),
            "{source}"
        );
        assert!(state.hex_status_unknown(), "{source}");
        assert!(!state.hex_running(), "{source}");
        state.hex_apply(Msg::ObservedStatus(sample_status(|| {
            Err(HexError::Timeout)
        })));
        assert!(state.hex_status_unknown(), "{source} after timeout");
        assert_eq!(recording_id(&state).as_deref(), Some("100-1"), "{source}");
    }
}

fn control(pause: bool, state: &mut State) {
    if pause {
        state.meeting_pause();
    } else {
        state.hex_record_stop(recording_id(state));
    }
}

fn finish_control(state: &mut State) {
    Fixture::finish(state);
    Fixture::stop_status(state);
    assert!(!state.hex_stop_pending());
    assert!(!state.hex_recording());
}

#[test]
fn stop_and_pause_reach_hex_when_session_save_failed() {
    if isolated_api_test("stop_and_pause_reach_hex_when_session_save_failed") {
        return;
    }
    use sidenote::core;
    for pause in [false, true] {
        let (api, mut state, _) = Fixture::start();
        let part = core::meetings_dir().join("100-1");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
        let local = core::state_dir().join("local");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("meeting-parts"), []).unwrap();
        state.open_live();
        state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
        state.parts_sync();
        assert!(state.live.as_ref().unwrap().session.is_none());
        assert_eq!(
            state.hex.error,
            Some("Could not save meeting parts. Pause is unavailable.")
        );

        control(pause, &mut state);
        finish_control(&mut state);
        api.assert_stops(1);
    }
}

#[test]
fn stop_and_pause_send_no_stop_when_idle() {
    if isolated_api_test("stop_and_pause_send_no_stop_when_idle") {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    for pause in [false, true] {
        control(pause, &mut state);
        assert!(!state.hex_record_busy());
    }
    api.assert_stops(0);
}

#[test]
fn stop_and_pause_each_send_one_stop_while_recording() {
    if isolated_api_test("stop_and_pause_each_send_one_stop_while_recording") {
        return;
    }
    for pause in [false, true] {
        let (api, mut state, _) = Fixture::start();
        assert!(state.hex_recording());
        control(pause, &mut state);
        finish_control(&mut state);
        api.assert_stops(1);
    }
}

#[test]
fn stop_and_pause_reach_hex_while_notes_are_busy() {
    if isolated_api_test("stop_and_pause_reach_hex_while_notes_are_busy") {
        return;
    }
    use sidenote::core::{self, notes};
    for pause in [false, true] {
        let (api, mut state, _) = Fixture::start();
        let jobs = core::state_dir().join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        std::fs::write(
            jobs.join("100-1.json"),
            r#"{"state":"running","attempts":1,"updated_at":0,"model":"","instructions":"default","message":""}"#,
        )
        .unwrap();
        let claim = std::fs::File::create(jobs.join("100-1.lock")).unwrap();
        claim.lock().unwrap();
        assert_eq!(notes::status("100-1"), Some(notes::JobState::Running));
        control(pause, &mut state);
        finish_control(&mut state);
        api.assert_stops(1);
        assert_eq!(notes::status("100-1"), Some(notes::JobState::Running));
    }
}

#[test]
fn pending_stop_coalesces_stop_and_pause() {
    if isolated_api_test("pending_stop_coalesces_stop_and_pause") {
        return;
    }
    for pause in [false, true] {
        let (api, mut state, _) = Fixture::start();
        api.data.lock().unwrap().commands.clear();
        let (arrived, release) = api.hold_stop();
        control(pause, &mut state);
        arrived.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(state.hex_stop_pending());
        control(false, &mut state);
        control(true, &mut state);
        api.assert_stops(1);
        let (drained, read) = std::sync::mpsc::channel();
        assert!(state.live_work(move || drained.send(()).unwrap()));
        release.send(()).unwrap();
        read.recv_timeout(Duration::from_secs(5)).unwrap();
        finish_control(&mut state);
        api.assert_stops(1);
        assert_eq!(
            api.data.lock().unwrap().commands,
            ["status", "meeting-stop", "status"]
        );
    }
}

#[test]
fn refused_stop_allows_retry_without_arming_notes() {
    if isolated_api_test("refused_stop_allows_retry_without_arming_notes") {
        return;
    }
    use sidenote::core::{self, meeting_parts, notes};
    let (api, mut state, _) = Fixture::start();
    let part = core::meetings_dir().join("100-1");
    std::fs::create_dir_all(&part).unwrap();
    let manifest = part.join("manifest.json");
    std::fs::write(&manifest, r#"{"status":"recording","duration_ms":1000}"#).unwrap();
    std::fs::write(
        part.join("transcript.ndjson"),
        r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#,
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(state.live.as_ref().unwrap().session.is_some());
    api.data.lock().unwrap().stop_busy = true;

    for (pause, count) in [(false, 1), (true, 2)] {
        control(pause, &mut state);
        Fixture::finish(&mut state);
        api.assert_stops(count);
        assert!(!state.hex_stop_pending());
        assert!(state.hex_recording());
    }
    state.parts_paused();
    state.meeting_generate();
    Fixture::finish(&mut state);
    api.assert_stops(3);
    assert!(!state.hex_stop_pending());
    assert!(!state.live.as_ref().unwrap().generate_after_pause);

    std::fs::write(&manifest, r#"{"status":"complete","duration_ms":1000}"#).unwrap();
    api.data.lock().unwrap().stop_busy = false;
    state.meeting_pause();
    finish_control(&mut state);
    api.assert_stops(4);
    let saved = meeting_parts::read(&core::state_dir(), "100-1")
        .unwrap()
        .unwrap();
    assert_eq!(saved.requested_parts, 0);
    assert_eq!(notes::status("100-1"), None);
}

#[test]
fn late_stop_reply_preserves_newer_hex_status() {
    if isolated_api_test("late_stop_reply_preserves_newer_hex_status") {
        return;
    }
    for pause in [false, true] {
        let (api, mut state, _) = Fixture::start();
        api.data.lock().unwrap().stop_state = Some("transcribing");
        let (arrived, release) = api.hold_stop();
        control(pause, &mut state);
        arrived.recv_timeout(Duration::from_secs(5)).unwrap();
        let newer = command_status_sample(&state);
        state.hex_apply(Msg::ObservedStatus(newer));
        assert!(!state.hex_recording());
        release.send(()).unwrap();
        Fixture::finish(&mut state);
        assert_eq!(state.hex.state().unwrap().meeting_state, "transcribing");
        Fixture::stop_status(&mut state);
        assert!(state.hex_stop_pending());
        control(false, &mut state);
        control(true, &mut state);
        api.assert_stops(1);

        api.data.lock().unwrap().meeting_state = None;
        state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
        Fixture::stop_status(&mut state);
        assert!(!state.hex_stop_pending());
        api.assert_stops(1);
    }
}

#[test]
fn successful_snapshot_expires_without_another_poll() {
    if isolated_api_test("successful_snapshot_expires_without_another_poll") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    let good = state.hex.engine.status_for_command().unwrap();
    state.hex_status_at(Ok(good), Instant::now() - Duration::from_secs(11));
    assert!(state.hex_status_unknown());
    assert!(!state.hex_running());
    assert_eq!(
        crate::ui::nav::recording_words(&state, false),
        "Checking the recording\u{2026}"
    );
    assert_eq!(
        recorder_start_block_reason(&state),
        native_start_block_reason(&state, sidenote::recorder::native_availability())
    );
    assert_eq!(stop_blocked(&state), None);
}

#[cfg(target_os = "linux")]
#[test]
fn new_meeting_refuses_on_linux_without_rechecking_or_replacing_pending_notes() {
    if isolated_api_test(
        "new_meeting_refuses_on_linux_without_rechecking_or_replacing_pending_notes",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let notes = "Synthetic pending notes on Linux";
    let page = pending_notes(&mut state, &api, notes);
    api.data.lock().unwrap().commands.clear();

    let refusal = NATIVE_UNAVAILABLE;
    assert_eq!(start_blocked(&state), Some(refusal));
    let mut runtime =
        rune::Runtime::new(state, meeting_control, (500.0, 160.0), rune::Env::default());
    runtime.frame(0.0);
    let elements = runtime.elements();
    let control = elements
        .iter()
        .find(|el| el.key.as_deref() == Some(crate::ui::nav::TITLEBAR_NEW_MEETING))
        .unwrap();
    assert_eq!(control.help.as_deref(), Some(refusal));
    assert!(control.focusable);
    assert!(
        !elements
            .iter()
            .any(|el| el.text.as_deref() == Some(refusal))
    );
    press_titlebar_new(&mut runtime);
    assert!(
        runtime
            .elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(refusal))
    );
    runtime.state.new_meeting();
    let state = &runtime.state;
    let live = state.live.as_ref().unwrap();
    assert!(state.hex_status_unknown());
    assert!(!state.hex_record_busy());
    assert_eq!(live.recording_id, page);
    assert_eq!(live.phase, crate::ui::live::Phase::Making);
    assert_eq!(live.saving, crate::ui::live::Saving::Pending);
    assert_eq!(state.live_notes.text, notes);
    assert!(!sidenote::core::state_dir().join("unsaved-notes").exists());
    assert!(api.data.lock().unwrap().commands.is_empty());
}

#[test]
fn settings_check_uses_the_bounded_status_call_without_starting_a_meeting() {
    if isolated_api_test("settings_check_uses_the_bounded_status_call_without_starting_a_meeting") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    state.hex.settings_status_at = None;
    state.hex_check_settings();
    assert!(state.hex.settings_status_pending);
    while state.hex.settings_status_pending {
        if let Event::Hex(msg) = state
            .events_rx
            .recv_timeout(Duration::from_secs(15))
            .unwrap()
        {
            state.hex_apply(msg);
        }
    }
    assert!(state.hex_running());
    assert!(state.hex.settings_status_at.is_some());
    assert_eq!(api.data.lock().unwrap().starts, 0);
}

fn finished_refresh_view(view: &str) {
    use crate::ui::{Event, refresh};
    use sidenote::core;
    let (api, mut state, _) = Fixture::start();
    let root = core::meetings_dir();
    let now = chrono::Utc::now().timestamp_millis();
    let write = |id: &str, title: &str, started: i64, summary: bool| {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.json"), serde_json::json!({"status":"complete","created_at_ms":started,
            "ended_at_ms":started+60_000,"duration_ms":60_000,"title":"Meeting at 15:14","title_source":"default"}).to_string()).unwrap();
        if summary {
            std::fs::write(
                dir.join("english-summary.json"),
                serde_json::json!({"title":title}).to_string(),
            )
            .unwrap();
        }
    };
    write("10-1", "Earlier workshop", now - 68 * 60_000, true);
    let apply = |state: &mut State| {
        let options = state.refresh_options();
        state.apply_event(Event::Refreshed(refresh::Result {
            transcript: None,
            generation: core::mutation_generation(),
            options,
            data: Some(Box::new(refresh::Data::read(options))),
        }));
    };
    apply(&mut state);
    state.live = None;
    state.live_open = false;
    match view {
        "meeting" => state.selected = Some("10-1".into()),
        "memory" => {
            state.config.features.memory = true;
            state.memory_open = true;
        }
        "list" => state.go_meetings(),
        "sidebar" | "home" => state.go_home(),
        _ => panic!("unknown view"),
    }
    assert!(view != "list" || state.page() == crate::ui::nav::Page::Meetings);
    let (handle, dirty) = refresh::observing_handle();
    state.scan_tx = Some(handle);
    write("100-1", "Latest workshop", now - 2 * 60_000, false);
    api.data.lock().unwrap().id = None;
    let idle = command_status_sample(&state);
    state.apply_event(Event::Hex(Msg::ObservedStatus(idle)));
    assert!(
        dirty.load(Ordering::Acquire),
        "meeting-finished observation did not invalidate the catalog in {view}"
    );
    apply(&mut state);
    assert_eq!(state.meetings[0].id, "100-1", "{view}");
    assert!(
        state
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .any(|i| state.meetings[i.index].id == "100-1")
    );
    assert_eq!(
        state
            .ask_settings
            .last_live
            .as_ref()
            .unwrap()
            .hint
            .as_deref(),
        Some("100-1")
    );
    write("100-1", "Latest workshop", now - 2 * 60_000, true);
    apply(&mut state);
    assert_eq!(
        state.meetings[0].title, "Latest workshop",
        "notes did not replace the default title in {view}"
    );
    if view == "meeting" {
        assert_eq!(
            state.current().unwrap().title,
            "Earlier workshop",
            "Do not redirect a reader browsing an older meeting"
        );
    }
}

#[test]
fn finished_event_refreshes_meetings_list() {
    if !isolated_api_test("finished_event_refreshes_meetings_list") {
        finished_refresh_view("list");
    }
}
#[test]
fn finished_event_refreshes_home() {
    if !isolated_api_test("finished_event_refreshes_home") {
        finished_refresh_view("home");
    }
}
#[test]
fn finished_event_refreshes_meeting_catalog_without_redirecting_the_reader() {
    if !isolated_api_test("finished_event_refreshes_meeting_catalog_without_redirecting_the_reader")
    {
        finished_refresh_view("meeting");
    }
}
#[test]
fn finished_event_refreshes_memory_catalog() {
    if !isolated_api_test("finished_event_refreshes_memory_catalog") {
        finished_refresh_view("memory");
    }
}
#[test]
fn finished_event_refreshes_sidebar_catalog() {
    if !isolated_api_test("finished_event_refreshes_sidebar_catalog") {
        finished_refresh_view("sidebar");
    }
}
#[test]
fn page_notice_does_not_follow_navigation_to_memory() {
    if isolated_api_test("page_notice_does_not_follow_navigation_to_memory") {
        return;
    }
    let (_api, mut state, _) = Fixture::start();
    state.config.features.memory = true;
    state.notice = Some("The transcript has no line for that time.".into());
    state.open_memory();
    assert!(state.on_memory());
    assert!(state.notice.is_none());
}

#[test]
fn preview_title_replaces_the_default_heading_without_publishing_a_final_summary() {
    if isolated_api_test(
        "preview_title_replaces_the_default_heading_without_publishing_a_final_summary",
    ) {
        return;
    }
    let (_api, _state, _) = Fixture::start();
    let folder = sidenote::core::meetings_dir().join("200-2");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","title":"Meeting at 15:14","title_source":"default"}"#,
    )
    .unwrap();
    let drafts = sidenote::core::state_dir().join("local/draft-summaries");
    std::fs::create_dir_all(&drafts).unwrap();
    std::fs::write(
        drafts.join("200-2.json"),
        r#"{"title":"Workshop launch plan","context":["Synthetic preview"]}"#,
    )
    .unwrap();
    let meeting = sidenote::core::Meeting::load_pending(&folder).unwrap();
    assert_eq!(meeting.title, "Workshop launch plan");
    assert!(meeting.summary.title.is_empty());
    assert!(!meeting.has_summary());
    std::fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Final workshop decisions"}"#,
    )
    .unwrap();
    assert_eq!(
        sidenote::core::Meeting::load(&folder).unwrap().title,
        "Final workshop decisions"
    );
}
#[cfg(windows)]
#[test]
fn meeting_pause_resume_uses_hex_commands_and_keeps_one_meeting() {
    if isolated_api_test("meeting_pause_resume_uses_hex_commands_and_keeps_one_meeting") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let hex = sidenote::core::meetings_dir();
    for (id, status, duration) in [("100-1", "recording", 60000), ("300-3", "recording", 30000)] {
        let folder = hex.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            serde_json::json!({"status":status,"created_at_ms":100,"duration_ms":duration})
                .to_string(),
        )
        .unwrap();
        std::fs::write(folder.join("transcript.ndjson"),serde_json::json!({"start_ms":0,"end_ms":1000,"text":"Synthetic meeting part","source":"microphone"}).to_string()).unwrap();
    }
    state.live_notes = rune::TextEdit::new("Synthetic personal notes survive Pause.");
    assert!(state.live_close());
    let good = state.hex.engine.status_for_command().unwrap();
    state.hex_status_at(Ok(good), Instant::now());
    state.parts_sync();
    assert_eq!(
        state
            .live
            .as_ref()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .parts
            .len(),
        1
    );
    use crate::ui::live::Phase;
    api.data.lock().unwrap().stop_state = Some("transcribing");
    let (arrived, release) = api.hold_stop();
    state.meeting_pause();
    assert!(state.hex_stop_pending());
    arrived.recv_timeout(Duration::from_secs(2)).unwrap();
    let manifest = hex.join("100-1/manifest.json");
    std::fs::write(
        &manifest,
        r#"{"status":"transcribing","duration_ms":90000}"#,
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    state.live_sync();
    state.parts_sync();
    state.meeting_pause();
    state.meeting_resume();
    state.meeting_generate();
    state.hex_record_stop(None);
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Recording);
    assert_eq!(live.session.as_ref().unwrap().parts[0].duration_ms, 60000);
    release.send(()).unwrap();
    Fixture::finish(&mut state);
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert_eq!(api.data.lock().unwrap().stops, 1);
    assert!(!state.hex_stop_pending());
    assert!(!state.hex_stop_unconfirmed());
    assert!(state.hex_has_finishing("100-1"));
    state.parts_sync();
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.session.as_ref().unwrap().parts[0].duration_ms, 90000);
    api.data.lock().unwrap().meeting_state = None;
    assert!(
        !sidenote::core::state_dir()
            .join("local/notes-jobs")
            .exists()
    );
    std::fs::write(&manifest, r#"{"status":"complete","duration_ms":90000}"#).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(!state.hex_has_finishing("100-1"));
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert_eq!(live.session.as_ref().unwrap().parts[0].duration_ms, 90000);
    let folder = sidenote::core::meeting_parts::inputs(&sidenote::core::state_dir()).join("100-1");
    let paused = sidenote::core::Meeting::load_pending(&folder).unwrap();
    assert!(
        crate::ui::notes_status::job(&state, &paused).is_none(),
        "paused meeting offered a notes job"
    );
    std::fs::write(
        folder.join("english-summary.json"),
        "{\"title\":\"Synthetic existing notes\"}",
    )
    .unwrap();
    {
        let session = state.live.as_mut().unwrap().session.as_mut().unwrap();
        session.notes_parts = 1;
        session.requested_parts = 1;
        session.save(&sidenote::core::state_dir()).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "Synthetic personal notes survive Pause."
    );
    state.live = None;
    state.hex.parts_restore_checked = false;
    let idle = state.hex.engine.status_for_command().unwrap();
    state.hex_status_at(Ok(idle), Instant::now());
    assert_eq!(
        state.live.as_ref().unwrap().phase,
        crate::ui::live::Phase::Paused
    );
}

#[cfg(any(windows, target_os = "linux"))]
fn press_titlebar_new(runtime: &mut rune::Runtime<State>) {
    let (x, y) = runtime.find(crate::ui::nav::TITLEBAR_NEW_MEETING).unwrap();
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    runtime.settle_all();
    runtime.frame(0.0);
}

#[cfg(windows)]
fn assert_blocked_record_row(runtime: &mut rune::Runtime<State>, reason: &str) {
    use crate::ui::nav::{TITLEBAR_LISTENER_POPOVER, TITLEBAR_NEW_MEETING};

    runtime.settle_all();
    runtime.frame(0.0);
    let elements = runtime.elements();
    let button = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(TITLEBAR_NEW_MEETING))
        .unwrap();
    assert!(button.focusable);
    assert_eq!(button.help.as_deref(), Some(reason));
    assert_eq!(button.label, Some(format!("New note ({reason})")));
    let tree = runtime.accessibility_tree();
    let disabled = tree
        .nodes
        .iter()
        .any(|(_, node)| node.author_id() == Some(TITLEBAR_NEW_MEETING) && node.is_disabled());
    assert!(disabled);
    press_titlebar_new(runtime);
    let elements = runtime.elements();
    let key = format!("{TITLEBAR_LISTENER_POPOVER}-content");
    let notice = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()))
        .unwrap();
    assert!(
        elements
            .iter()
            .any(|e| e.path.starts_with(&notice.path) && e.text.as_deref() == Some(reason))
    );
    runtime.on_key = crate::ui::spec().on_key;
    runtime.key(rune::Key::Escape.into());
    runtime.frame(0.0);
    assert!(runtime.find(&key).is_none());
}

#[cfg(any(target_os = "linux", all(windows, feature = "recorder-ready-proof")))]
fn meeting_control(state: &State, _: &mut rune::Cx<State>) -> rune::El {
    let mut layer = Vec::new();
    rune_kit::root(
        crate::ui::nav::titlebar_new_meeting(
            state,
            crate::ui::theme::palette(false),
            false,
            &mut layer,
        ),
        layer,
    )
}

#[cfg(all(windows, feature = "recorder-ready-proof"))]
#[test]
fn recorder_ready_installed_preparation_disables_the_real_control_until_validation_finishes() {
    if isolated_api_test(
        "recorder_ready_installed_preparation_disables_the_real_control_until_validation_finishes",
    ) {
        return;
    }
    readiness::run();
}

#[cfg(windows)]
#[test]
fn titlebar_new_meeting_preserves_listener_recovery_and_start_guards() {
    use crate::ui::{live, nav::TITLEBAR_NEW_MEETING, theme, view};
    use sidenote::updates::ListenerStatus;

    if isolated_api_test("titlebar_new_meeting_preserves_listener_recovery_and_start_guards") {
        return;
    }
    let (api, mut state, now) = Fixture::start_idle();
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    crate::ui::updates::settings_fixture(&mut state);
    state.listener_finished(Ok(()));
    state.hex_status_at(state.hex.engine.status_for_command(), now);
    let mut rt = rune::Runtime::with_text(
        state,
        view,
        (390.0, 540.0),
        rune::Env::default(),
        rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    let control = |rt: &rune::Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(TITLEBAR_NEW_MEETING))
            .unwrap()
    };
    rt.on_key = crate::ui::spec().on_key;
    rt.set_full_keyboard_access(true);
    rt.settle_all();
    rt.frame(0.0);
    assert!(control(&rt).focusable);
    assert_eq!(control(&rt).label.as_deref(), Some("New note"));
    assert_eq!(control(&rt).help.as_deref(), Some("New note (Ctrl+N)"));

    rt.update(|s, _| s.listener_finished(Err("Synthetic listener error".into())));
    rt.frame(0.0);
    let (x, y) = rt.find(TITLEBAR_NEW_MEETING).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    assert_eq!(rt.take_titlebar_action(), None);
    rt.pointer_up(x, y);
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find("listener-retry").expect("listener recovery");
    rt.pointer_move(x, y);
    assert_eq!(rt.cursor(), rune::Cursor::Pointer);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.2);
    assert!(rt.find("listener-retry").is_none());
    assert!(control(&rt).focusable);

    for (phase, reason) in [
        (None, "Checking the meeting listener"),
        (Some(live::Phase::Paused), "Finish the paused meeting first"),
        (
            Some(live::Phase::Recording),
            "A meeting is already in progress",
        ),
    ] {
        rt.update(|s, _| {
            s.listener_probed(
                Some(ListenerStatus {
                    ready: phase.is_some(),
                    preparing: phase.is_none(),
                    error: None,
                }),
                None,
            );
            s.live = phase.map(|phase| live::Live::scene(phase, None));
        });
        assert_blocked_record_row(&mut rt, reason);
        assert!(!rt.state.hex_record_busy(), "{reason}");
    }
    rt.update(|s, _| crate::ui::hex::stop::scene(s, false));
    rt.frame(0.0);
    assert!(rt.state.on_live() && rt.find(TITLEBAR_NEW_MEETING).is_none());
    rt.update(|s, _| s.go_meetings());
    assert_blocked_record_row(&mut rt, WAIT_FOR_STOP);
    assert!(rt.state.hex_stop_pending() && !rt.state.hex.record_busy);
    assert_eq!(api.data.lock().unwrap().starts, 0);
}

#[cfg(windows)]
fn titlebar_notice_fixture(name: &str) -> Option<(Fixture, rune::Runtime<State>)> {
    if isolated_api_test(name) {
        return None;
    }
    let (api, mut state, now) = Fixture::start_idle();
    crate::ui::updates::settings_fixture(&mut state);
    state.listener_finished(Ok(()));
    state.hex_status_at(state.hex.engine.status_for_command(), now);
    let rt = rune::Runtime::new(state, crate::ui::view, (500.0, 540.0), rune::Env::default());
    Some((api, rt))
}

#[cfg(windows)]
#[test]
fn titlebar_pending_stop_notice_survives_healthy_listener_probe() {
    let Some((api, mut rt)) =
        titlebar_notice_fixture("titlebar_pending_stop_notice_survives_healthy_listener_probe")
    else {
        return;
    };
    rt.update(|s, _| {
        crate::ui::hex::stop::scene(s, false);
        s.go_meetings();
    });
    rt.frame(0.0);
    press_titlebar_new(&mut rt);
    assert!(rt.find("titlebar-listener-error-popover-content").is_some());
    let has_reason = |rt: &rune::Runtime<State>| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(WAIT_FOR_STOP))
    };
    assert!(has_reason(&rt));
    rt.update(|s, _| {
        s.apply_event(Event::ListenerProbed(
            Some(sidenote::updates::ListenerStatus {
                ready: true,
                ..Default::default()
            }),
            None,
        ))
    });
    rt.frame(0.0);
    assert!(rt.find("titlebar-listener-error-popover-content").is_some());
    assert!(has_reason(&rt));
    assert!(rt.find("listener-retry").is_none());
    assert_eq!(api.data.lock().unwrap().starts, 0);
}

#[cfg(windows)]
#[test]
fn paused_meeting_keeps_its_status_when_hex_expires() {
    if isolated_api_test("paused_meeting_keeps_its_status_when_hex_expires") {
        return;
    }
    let (_api, mut state, now) = Fixture::start_idle();
    let idle = state.hex.engine.status_for_command().unwrap();
    state.hex_status_at(Ok(idle), now);
    assert_eq!(
        start_blocked(&state),
        native_start_block_reason(&state, sidenote::recorder::native_availability())
    );
    crate::ui::live::parts_scene(&mut state, "paused");
    state.live.as_mut().unwrap().tab = crate::ui::live::LiveTab::Transcript;
    let mut ui = rune::Runtime::with_text(
        state,
        crate::ui::view,
        (390.0, 900.0),
        rune::Env::default(),
        rune::text::TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        ),
    );
    for expired in [false, true] {
        if expired {
            ui.update(|state, _| {
                let (_, status) = command_status_sample(state);
                state.apply_event(Event::Hex(Msg::ObservedStatus((
                    Instant::now() - Duration::from_secs(11),
                    status,
                ))));
            });
        }
        ui.frame(0.0);
        ui.frame(0.0);
        ui.settle_all();
        ui.frame(0.0);
        assert_eq!(ui.state.hex_status_unknown(), expired);
        let elements = ui.elements();
        let keyed = |key| {
            elements
                .iter()
                .find(|element| !element.exiting && element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key} (Hex status expired: {expired})"))
        };
        assert!(
            elements
                .iter()
                .all(|element| element.exiting || element.key.as_deref() != Some("recording-open")),
            "a paused live page keeps no empty titlebar pill (Hex status expired: {expired})"
        );
        assert!(elements.iter().all(
            |element| element.exiting || element.key.as_deref() != Some("live-recording-fact")
        ));
        assert!(
            elements.iter().all(|element| element.exiting
                || element.key.as_deref() != Some("live-recorded-duration"))
        );
        assert_eq!(keyed("recording-pill-time").text.as_deref(), Some("12:34"));
        assert!(
            elements
                .iter()
                .all(|e| e.exiting || e.key.as_deref() != Some("transcript-ask-hint"))
        );
        assert!(keyed("live-tx-scroll").visible[3] > 0.0);
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("live-panel-hide"))
        );
        ui.update(|s, _| s.go_meetings());
        assert_eq!(
            crate::ui::nav::start_meeting_block(&ui.state).map(|(reason, _)| reason),
            start_blocked(&ui.state),
        );
        assert_ne!(
            crate::ui::nav::start_meeting_block(&ui.state).map(|(reason, _)| reason),
            Some("Finish the paused meeting first"),
        );
        ui.update(|s, _| s.open_live());
    }
}

#[cfg(windows)]
#[test]
fn generate_after_stop_ignores_paused_selection() {
    if !isolated_api_test("generate_after_stop_ignores_paused_selection") {
        generate_after_stop_keeps_recording_meeting(false);
    }
}

#[cfg(windows)]
#[test]
fn generate_after_stop_ignores_ended_selection() {
    if !isolated_api_test("generate_after_stop_ignores_ended_selection") {
        generate_after_stop_keeps_recording_meeting(true);
    }
}

#[cfg(windows)]
fn generate_after_stop_keeps_recording_meeting(beta_ended: bool) {
    use sidenote::core::{self, meeting_parts, notes};

    let (api, mut state, _) = Fixture::start();
    let root = core::state_dir();
    let hex = core::meetings_dir();
    let (alpha, beta) = ("100-1", "200-2");
    // These short transcripts can be queued by an explicit request without launching a worker.
    let manifest = |status| serde_json::json!({"status":status,"duration_ms":1000}).to_string();
    for (id, status) in [(alpha, "recording"), (beta, "complete")] {
        let folder = hex.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), manifest(status)).unwrap();
        std::fs::write(
            folder.join("transcript.ndjson"),
            r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#,
        )
        .unwrap();
    }
    let mut other = meeting_parts::Meeting::begin(&root, beta, 200).unwrap();
    other.pause(&root).unwrap();
    if beta_ended {
        other.phase = meeting_parts::Phase::Ended;
        other.save(&root).unwrap();
    }
    std::fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
    )
    .unwrap();
    state
        .meetings
        .push(core::Meeting::load_pending(&meeting_parts::inputs(&root).join(beta)).unwrap());
    state.apply_event(Event::Hex(Msg::ObservedStatus(command_status_sample(
        &state,
    ))));
    state.open_live();
    // The paused control can still request notes while Hex reports an active recording.
    state.parts_paused();
    assert!(state.hex_recording());
    api.data.lock().unwrap().stop_state = Some("transcribing");

    let mut ui = rune::Runtime::with_text(
        state,
        crate::ui::view,
        (1334.0, 900.0),
        rune::Env::default(),
        rune::text::TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        ),
    );
    ui.settle_all();
    ui.frame(0.0);
    let generate = ui
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("meeting-generate"))
        .unwrap();
    let [x, y, w, h] = generate.rect;
    ui.pointer_move(x + w / 2.0, y + h / 2.0);
    ui.pointer_down(x + w / 2.0, y + h / 2.0);
    ui.pointer_up(x + w / 2.0, y + h / 2.0);
    ui.frame(0.0);
    assert!(ui.state.hex_stop_pending());
    Fixture::finish(&mut ui.state);
    Fixture::stop_status(&mut ui.state);
    assert!(!ui.state.hex_stop_pending());
    assert!(ui.state.hex_has_finishing(alpha));
    ui.update(|state, tx| state.select(beta, tx));

    std::fs::write(hex.join(alpha).join("manifest.json"), manifest("complete")).unwrap();
    api.data.lock().unwrap().meeting_state = None;
    ui.update(|state, _| state.hex_apply(Msg::ObservedStatus(command_status_sample(state))));
    assert!(!ui.state.hex_stop_pending());
    assert_eq!(ui.state.selected.as_deref(), Some(beta));
    let saved = meeting_parts::read(&root, alpha).unwrap().unwrap();
    assert_eq!(
        saved.requested_parts, 1,
        "the deferred request must snapshot Alpha"
    );
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let event = ui
            .state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .unwrap();
        if let Event::Hex(Msg::NotesRequested { result, .. }) = event {
            result.unwrap();
            break;
        }
    }
    assert_eq!(notes::status(alpha), Some(notes::JobState::Queued));
    assert!(notes::status(beta).is_none());
    assert_eq!(api.data.lock().unwrap().stops, 1);
}

#[test]
fn record_start_sends_no_settings_calls() {
    if isolated_api_test("record_start_sends_no_settings_calls") {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    crate::ui::updates::settings_fixture(&mut state);
    state.listener_probed(
        Some(sidenote::updates::ListenerStatus {
            ready: true,
            ..Default::default()
        }),
        None,
    );
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    let caps = state.hex.caps.as_mut().expect("fixture caps");
    caps.insert(Feature::SettingsSet, Support::Supported);
    caps.insert(Feature::SettingsGet, Support::Supported);
    api.data.lock().unwrap().commands.clear();
    state.hex_record_start();
    Fixture::finish(&mut state);
    assert!(
        api.data.lock().unwrap().commands.is_empty(),
        "built-in start sends no Hex commands at all"
    );
}

#[test]
fn caps_hide_spawns_once_per_session() {
    if isolated_api_test("caps_hide_spawns_once_per_session") {
        return;
    }
    crate::test_paths::isolate();
    let mut state = State::new();
    (state.events_tx, state.events_rx) = std::sync::mpsc::channel();
    state.hex.indicator_test_armed = true;
    state.hex.installation = sidenote::hex_install::Installation::Incomplete;
    state.hex.status = Some(Ok(crate::ui::hex::notes_stop_tests::status(false)));
    let caps = Capabilities::from([
        (Feature::SettingsSet, Support::Supported),
        (Feature::SettingsGet, Support::Supported),
        (Feature::RecordStart, Support::Supported),
    ]);
    state.hex_apply(Msg::Caps("test".into(), Ok(caps.clone())));
    state.hex_apply(Msg::Caps("test".into(), Ok(caps)));
    let event = state
        .events_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("indicator check");
    assert!(matches!(event, Event::Hex(Msg::IndicatorChecked(_))));
    assert!(state.hex.indicator_checked);
    assert!(
        state
            .events_rx
            .recv_timeout(Duration::from_millis(500))
            .is_err()
    );
    state.config.hex_recording_indicator_hidden = true;
    state.hex.indicator_checked = false;
    state.hex_apply(Msg::Caps(
        "test".into(),
        Ok(Capabilities::from([(
            Feature::SettingsSet,
            Support::Supported,
        )])),
    ));
    assert!(!state.hex.indicator_checked);
    assert!(state.events_rx.try_recv().is_err());
}
