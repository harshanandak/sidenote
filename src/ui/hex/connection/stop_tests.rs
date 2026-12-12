use super::super::*;
use serde_json::json;
use sidenote::hex_engine::CompatibilityReason;
mod api;
mod external_end;
mod finishing;
#[cfg(windows)]
mod recovery;
mod restart;
#[cfg(windows)]
mod start;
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
        state.new_meeting();
        Fixture::finish(&mut state);
        assert_eq!(api.data.lock().unwrap().starts, 1);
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
    api.data.lock().unwrap().status_reply = Some(json!({"version":6,"status":"status","model":{}}));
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

#[test]
fn long_hex_build_wraps_in_narrow_settings() {
    if isolated_api_test("long_hex_build_wraps_in_narrow_settings") {
        return;
    }
    let (api, mut state, now) = Fixture::start();
    let build = format!("1.2.3-{}", "W".repeat(74));
    api.data.lock().unwrap().status_reply =
        Some(json!({"version":4,"status":"status","app_version":build}));
    state.hex_apply(Msg::ObservedStatus((now, state.hex.engine.status())));
    state.hex_open = true;
    settings::navigate(&mut state, settings::Page::Hex, 0);
    let rt = settings::tests::settings_runtime(state, (360.0, 900.0));
    let reason = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("hex-unavailable-reason"))
        .unwrap();
    assert!(reason.text.as_deref().unwrap().contains(&build));
    let [x, y, w, h] = reason.rect;
    let mut count = 0;
    for glyph in &rt.instances {
        let [gx, gy, gw, _] = glyph.rect;
        if glyph.params[1] == rune::render::KIND_GLYPH && gx >= x - 1.0 && (y..y + h).contains(&gy)
        {
            assert!(
                gx + gw <= (x + w).min(344.0) + 1.0,
                "build label crossed the Settings column"
            );
            count += 1;
        }
    }
    assert!(count >= 80, "expected the long label to be rendered");
}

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

fn active_recheck(state: &mut State) {
    // Linux can read this status. The New meeting action itself remains unavailable.
    #[cfg(target_os = "linux")]
    state.hex_recheck_start();
    #[cfg(not(target_os = "linux"))]
    state.new_meeting();
    Fixture::finish(state);
}

#[test]
fn active_recheck_preserves_pending_notes() {
    if isolated_api_test("active_recheck_preserves_pending_notes") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let old = pending_notes(&mut state, &api, "Synthetic notes inside autosave delay");
    active_recheck(&mut state);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    let recovery = sidenote::core::state_dir().join("unsaved-notes");
    let files: Vec<_> = std::fs::read_dir(recovery)
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(
        std::fs::read_to_string(files[0].path()).unwrap(),
        "Synthetic notes inside autosave delay"
    );
    assert_ne!(state.live.as_ref().unwrap().recording_id, old);
    assert_eq!(
        state.live.as_ref().unwrap().phase,
        crate::ui::live::Phase::Recording
    );
    assert!(
        state
            .hex
            .error
            .unwrap()
            .contains("No new meeting was started")
    );
}

#[test]
fn active_recheck_failed_save_keeps_pending_notes() {
    if isolated_api_test("active_recheck_failed_save_keeps_pending_notes") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let old = pending_notes(&mut state, &api, "Synthetic notes on failed save");
    let recovery = sidenote::core::state_dir().join("unsaved-notes");
    std::fs::create_dir_all(recovery.parent().unwrap()).unwrap();
    std::fs::write(&recovery, "synthetic blocker").unwrap();
    active_recheck(&mut state);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.recording_id, old);
    assert_eq!(live.phase, crate::ui::live::Phase::Making);
    assert_eq!(state.live_notes.text, "Synthetic notes on failed save");
    assert!(live.close_failed);
    assert!(matches!(live.saving, crate::ui::live::Saving::Failed(_)));
    assert!(state.on_live());
}

#[test]
fn active_recheck_replaces_empty_page() {
    if isolated_api_test("active_recheck_replaces_empty_page") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let old = pending_notes(&mut state, &api, "");
    active_recheck(&mut state);
    assert_eq!(api.data.lock().unwrap().starts, 0);
    assert_ne!(state.live.as_ref().unwrap().recording_id, old);
    assert_eq!(
        state.live.as_ref().unwrap().phase,
        crate::ui::live::Phase::Recording
    );
    assert!(!state.live.as_ref().unwrap().close_failed);
}

#[cfg(windows)]
fn saved_removal_notes(text: &str) {
    let recovery = sidenote::core::state_dir().join("unsaved-notes");
    assert!(
        std::fs::read_dir(recovery)
            .unwrap()
            .any(|entry| { std::fs::read_to_string(entry.unwrap().path()).unwrap() == text }),
        "latest notes must be durable before removing or leaving the page"
    );
}

#[cfg(windows)]
fn assert_recovery_close(api: &Fixture, state: &mut State, id: &str, text: &str) {
    use sidenote::core::{self, meeting_parts};
    assert!(state.live_close());
    assert!(!state.on_live(), "restored storage must permit navigation");
    let root = core::state_dir();
    let record = meeting_parts::read(&root, id).unwrap().unwrap();
    assert_eq!(record.phase, meeting_parts::Phase::Ended);
    assert!(record.pending_start_ms.is_none() && record.parts.is_empty());
    let notes = meeting_parts::inputs(&root)
        .join(id)
        .join(core::live::NOTES_FILE);
    assert!(notes.is_dir());
    saved_removal_notes(text);
    assert!(!state.pending_recording_start());
    let mut restarted = State::new();
    let idle = command_status_sample(state);
    restarted.hex_apply(Msg::ObservedStatus(idle));
    assert!(restarted.live.is_none());
    assert!(!restarted.pending_recording_start());
    assert_eq!(api.data.lock().unwrap().starts, 1);

    // Refuse the new command after admission so it cannot leave another pending fixture.
    api.data.lock().unwrap().start_reply = Some((
        200,
        json!({"version":6,"status":"error","code":"unavailable"}).to_string(),
    ));
    state.new_meeting();
    Fixture::finish(state);
    assert_eq!(api.data.lock().unwrap().starts, 2);
    assert!(!state.pending_recording_start());
}

#[cfg(windows)]
fn start_removal_cases(failed_start: bool) {
    use crate::ui::live::{Phase, Saving};
    use sidenote::core::{self, meeting_parts};
    for (text, fail_save) in [
        ("Synthetic pending Start notes", true),
        ("Synthetic pending Start notes", false),
        ("", false),
    ] {
        let (api, mut state, _) = Fixture::start();
        let (release, wait) = std::sync::mpsc::channel();
        {
            let mut data = api.data.lock().unwrap();
            data.id = None;
            data.start_failure = failed_start;
            data.start_records = false;
            data.start_release = Some(wait);
        }
        let idle = command_status_sample(&state);
        state.hex_apply(Msg::ObservedStatus(idle));
        state.new_meeting();
        assert!(state.hex.record_busy);
        let live = state.live.as_ref().unwrap();
        assert_eq!(live.phase, Phase::Starting);
        let page = live.recording_id;
        let id = live.session.as_ref().unwrap().id.clone();
        let root = core::state_dir();
        let folder = meeting_parts::inputs(&root).join(&id);
        let notes = folder.join("notes.md");
        if !failed_start {
            release.send(()).unwrap();
            Fixture::finish(&mut state);
            assert!(state.hex.error.is_none());
            assert!(
                state.live.is_some(),
                "idle before START_WAIT must keep the page"
            );
            state.live.as_mut().unwrap().age_past_start_timeout();
        }
        state.live_notes = rune::TextEdit::new(text);
        state.live_tick();
        if !text.is_empty() {
            assert_eq!(state.live.as_ref().unwrap().saving, Saving::Pending);
        }
        assert!(!notes.exists());
        let recovery = root.join("unsaved-notes");
        if fail_save {
            std::fs::create_dir(&notes).unwrap();
            std::fs::create_dir_all(recovery.parent().unwrap()).unwrap();
            std::fs::write(&recovery, "synthetic recovery blocker").unwrap();
        }
        let (saved, wake) = std::sync::mpsc::channel();
        state.waker = Some(std::sync::Arc::new(move || {
            let _ = saved.send(());
        }));
        let (scan, dirty) = crate::ui::refresh::observing_handle();
        state.scan_tx = Some(scan);
        if failed_start {
            release.send(()).unwrap();
            Fixture::finish(&mut state);
            assert!(
                state.hex.error.is_some(),
                "apply the real failed Start reply"
            );
        } else {
            let idle = command_status_sample(&state);
            assert!(idle.1.as_ref().unwrap().recording.is_none());
            state.hex_apply(Msg::ObservedStatus(idle));
        }
        let save_waker = state.waker.take();
        if !text.is_empty() {
            wake.recv_timeout(Duration::from_secs(2)).unwrap();
            state.live_tick();
        }
        assert_eq!(api.data.lock().unwrap().starts, 1);
        if fail_save {
            let live = state.live.as_ref().expect("failed save must keep the page");
            assert_eq!(live.recording_id, page);
            assert_eq!(live.phase, Phase::Starting);
            assert_eq!(state.live_notes.text, text);
            assert!(matches!(live.saving, Saving::Failed(_)));
            assert!(state.on_live());
            assert_eq!(live.session.as_ref().unwrap().id, id);
            assert!(notes.is_dir());
            assert!(meeting_parts::read(&root, &id).unwrap().is_some());
            assert!(!state.live_close(), "blocked storage must refuse close");
            std::fs::remove_file(&recovery).unwrap();
            let edited = "Synthetic notes edited after storage recovery";
            state.live_notes = rune::TextEdit::new(edited);
            state.waker = save_waker;
            state.live_flush();
            wake.recv_timeout(Duration::from_secs(2)).unwrap();
            state.waker = None;
            state.live_tick();
            assert!(state.on_live() && notes.is_dir());
            saved_removal_notes(edited);
            assert_recovery_close(&api, &mut state, &id, edited);
        } else {
            assert!(state.live.is_none(), "saved or empty page may be removed");
            assert!(!state.on_live());
            if !text.is_empty() {
                assert_eq!(std::fs::read_to_string(notes).unwrap(), text);
                let record = meeting_parts::read(&root, &id).unwrap().unwrap();
                assert_eq!(record.phase, meeting_parts::Phase::Ended);
                assert!(record.pending_start_ms.is_none() && record.parts.is_empty());
                assert!(dirty.load(Ordering::Acquire));
                let mut restarted = State::new();
                let idle = command_status_sample(&state);
                restarted.hex_apply(Msg::ObservedStatus(idle));
                assert!(restarted.live.is_none());
                let listed = restarted.meetings.iter().find(|m| m.id == id).unwrap();
                assert_eq!(listed.notes, text);
                assert!(crate::ui::notes_status::job(&restarted, listed).is_none());
            } else {
                assert!(meeting_parts::read(&root, &id).unwrap().is_none());
                assert!(!folder.exists());
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn start_timeout_preserves_pending_notes_before_removal() {
    if isolated_api_test("start_timeout_preserves_pending_notes_before_removal") {
        return;
    }
    start_removal_cases(false);
}

#[cfg(windows)]
fn refused_start_timeout(name: &str, restore_primary: bool) {
    if isolated_api_test(name) {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    api.data.lock().unwrap().start_records = false;
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    state.new_meeting();
    assert!(state.hex.record_busy);
    Fixture::finish(&mut state);
    assert!(state.hex.error.is_none());
    let live = state.live.as_mut().unwrap();
    assert_eq!(live.phase, crate::ui::live::Phase::Starting);
    live.age_past_start_timeout();
    let page = live.recording_id;
    let id = live.session.as_ref().unwrap().id.clone();

    let root = sidenote::core::state_dir();
    let notes = sidenote::core::meeting_parts::inputs(&root)
        .join(&id)
        .join(sidenote::core::live::NOTES_FILE);
    let recovery = root.join("unsaved-notes");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(&recovery, "synthetic recovery blocker").unwrap();
    let text = "Synthetic notes after a refused close";
    state.live_notes = rune::TextEdit::new(text);
    assert!(!state.live_close(), "both note destinations are blocked");

    let idle = command_status_sample(&state);
    assert!(idle.1.as_ref().unwrap().recording.is_none());
    state.hex_apply(Msg::ObservedStatus(idle));
    let live = state.live.as_ref().expect("failed save must keep the page");
    assert_eq!(live.recording_id, page);
    assert!(live.close_failed);
    assert_eq!(state.live_notes.text, text);

    std::fs::remove_file(&recovery).unwrap();
    if restore_primary {
        std::fs::remove_dir(&notes).unwrap();
    }
    let (saved, wake) = std::sync::mpsc::channel();
    state.waker = Some(std::sync::Arc::new(move || {
        let _ = saved.send(());
    }));
    state.live_flush();
    wake.recv_timeout(Duration::from_secs(2)).unwrap();
    state.waker = None;
    state.live_tick();
    if restore_primary {
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), text);
    } else {
        saved_removal_notes(text);
    }

    let idle = command_status_sample(&state);
    assert!(idle.1.as_ref().unwrap().recording.is_none());
    state.hex_apply(Msg::ObservedStatus(idle));
    if !restore_primary {
        let live = state.live.as_ref().unwrap();
        assert_eq!(live.session.as_ref().unwrap().id, id);
        assert!(state.on_live() && notes.is_dir());
        assert_recovery_close(&api, &mut state, &id, text);
        return;
    }
    assert!(
        state.live.is_none(),
        "durable notes must let the timeout finish"
    );
    if let Ok(preserved) = std::fs::read_to_string(&notes) {
        assert_eq!(preserved, text);
    } else {
        saved_removal_notes(text);
    }
    if restore_primary {
        let mut restarted = State::new();
        let idle = command_status_sample(&state);
        restarted.hex_apply(Msg::ObservedStatus(idle));
        assert!(
            restarted.live.is_none(),
            "a finished draft must not reopen on restart"
        );
        let listed = restarted
            .meetings
            .iter()
            .find(|meeting| meeting.id == id)
            .expect("saved draft must be discoverable in the meeting list");
        assert_eq!(listed.notes, text);
        assert!(crate::ui::notes_status::job(&restarted, listed).is_none());
        assert!(crate::ui::notes_status::read(&root, std::slice::from_ref(listed)).is_empty());
        restarted.select(&id, &mut rune::Tx::default());
        assert!(matches!(
            restarted.meeting_tab,
            crate::ui::meeting::Tab::Notes
        ));
        let mut view = rune::Runtime::new(
            restarted,
            crate::ui::view,
            (960.0, 720.0),
            rune::Env::default(),
        );
        view.frame(0.0);
        let elements = view.elements();
        assert!(
            elements
                .iter()
                .any(|element| element.text.as_deref() == Some(text))
        );
        assert!(!elements.iter().any(|element| matches!(
            element.key.as_deref(),
            Some("meeting-resume" | "meeting-generate")
        )));
    }
}

#[cfg(windows)]
#[test]
fn failed_start_close_keeps_autosaved_primary_and_newer_recovery() {
    if isolated_api_test("failed_start_close_keeps_autosaved_primary_and_newer_recovery") {
        return;
    }
    use sidenote::core::{self, meeting_parts};
    let (api, mut state, _) = Fixture::start_idle();
    let (release, wait) = std::sync::mpsc::channel();
    {
        let mut data = api.data.lock().unwrap();
        data.start_failure = true;
        data.start_release = Some(wait);
    }
    let idle = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(idle));
    state.new_meeting();
    assert!(state.hex.record_busy);
    let primary = "Earlier synthetic notes";
    let newer = "Newer synthetic notes\nKeep every line";
    state.live_notes = rune::TextEdit::new(primary);
    state.live_tick();
    let live = state.live.as_mut().unwrap();
    live.age_past_notes_autosave();
    let id = live.session.as_ref().unwrap().id.clone();
    let root = core::state_dir();
    let notes = meeting_parts::inputs(&root).join(&id).join("notes.md");
    let (saved, wake) = std::sync::mpsc::channel();
    state.waker = Some(std::sync::Arc::new(move || {
        let _ = saved.send(());
    }));
    state.live_tick();
    wake.recv_timeout(Duration::from_secs(2)).unwrap();
    state.live_tick();
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), primary);

    let permissions = std::fs::metadata(&notes).unwrap().permissions();
    let mut read_only = permissions.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&notes, read_only).unwrap();
    state.live_notes = rune::TextEdit::new(newer);
    release.send(()).unwrap();
    Fixture::finish(&mut state);
    assert!(state.hex.error.is_some());
    wake.recv_timeout(Duration::from_secs(2)).unwrap();
    state.waker = None;
    state.live_tick();
    assert!(state.on_live());
    saved_removal_notes(newer);
    let closed = state.live_close();
    std::fs::set_permissions(&notes, permissions).unwrap();
    assert!(closed);
    assert!(!state.on_live());
    let record = meeting_parts::read(&root, &id).unwrap().unwrap();
    assert_eq!(record.phase, meeting_parts::Phase::Ended);
    assert!(record.pending_start_ms.is_none() && record.parts.is_empty());

    let mut restarted = State::new();
    let idle = command_status_sample(&state);
    restarted.hex_apply(Msg::ObservedStatus(idle));
    assert!(restarted.live.is_none());
    let listed = restarted.meetings.iter().find(|m| m.id == id).unwrap();
    assert_eq!(listed.notes, primary);
    assert!(crate::ui::notes_status::job(&restarted, listed).is_none());
    restarted.select(&id, &mut rune::Tx::default());
    let mut view = rune::Runtime::new(
        restarted,
        crate::ui::view,
        (960.0, 720.0),
        rune::Env::default(),
    );
    view.frame(0.0);
    assert!(!view.elements().iter().any(|element| matches!(
        element.key.as_deref(),
        Some("meeting-resume" | "meeting-generate")
    )));
    saved_removal_notes(newer);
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
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(
        state.live.as_ref().unwrap().phase,
        crate::ui::live::Phase::Paused
    );
    let record = meeting_parts::read(&root, "100-1").unwrap().unwrap();
    assert_eq!(record.phase, meeting_parts::Phase::Paused);
    assert!(record.pending_start_ms.is_none());
    assert_eq!(record.parts.len(), 1);
}

#[cfg(windows)]
#[test]
fn refused_close_resumes_start_timeout_after_notes_recovery() {
    refused_start_timeout(
        "refused_close_resumes_start_timeout_after_notes_recovery",
        false,
    );
}

#[cfg(windows)]
#[test]
fn refused_close_resumes_start_timeout_after_primary_save() {
    refused_start_timeout(
        "refused_close_resumes_start_timeout_after_primary_save",
        true,
    );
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

#[cfg(windows)]
#[test]
fn failed_start_preserves_pending_notes_before_removal() {
    if isolated_api_test("failed_start_preserves_pending_notes_before_removal") {
        return;
    }
    start_removal_cases(true);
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
    // Keep the first poll from starting a separate Labs settings request.
    state.hex.shell.labs_loading = true;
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
    let want = if cfg!(target_os = "linux") {
        "Recording is not available on Linux yet."
    } else {
        "Use recording settings to fix the problem."
    };
    assert_eq!(state.hex.error, Some(want));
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
        vec![json!({"command":"meeting-stop","id":id,"version":6})]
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
        r#"{"version":6,"status":"done"}"#,
        r#"{"version":6,"status":"done","changed":"true"}"#,
    ] {
        reset();
        api.data.lock().unwrap().stop_reply = Some((200, body.into()));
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
        vec![json!({"command":"meeting-stop","id":id,"version":6})]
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
        vec![json!({"command":"meeting-stop","version":6})]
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
        vec![json!({"command":"meeting-stop","version":6})]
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
    let (pill, action) = crate::ui::nav::actions(state, crate::ui::theme::palette(false), false);
    rune_kit::root(rune::row().children(pill).children(action), Vec::new())
}

#[test]
fn owned_header_pause_dispatches_the_stop_for_the_active_part() {
    use crate::ui::live::{Live, Phase};
    use sidenote::core::meeting_parts::{Meeting, Part, Phase as SavedPhase};

    if isolated_api_test("owned_header_pause_dispatches_the_stop_for_the_active_part") {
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
            .find(|e| e.key.as_deref() == Some("hex-pause"))
            .expect("away-page Pause")
    };
    ui.update(|state, _| state.hex.record_busy = true);
    ui.frame(0.0);
    let disabled = pause(&ui);
    let reason = "Stop is already in progress.";
    assert_eq!(disabled.label, Some(format!("Pause ({reason})")));
    assert_eq!(disabled.help.as_deref(), Some(reason));
    assert!(!disabled.focusable);

    let [x, y, width, height] = disabled.rect;
    assert_eq!((width, height), (24.0, 24.0));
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
    assert_eq!(enabled.help.as_deref(), Some("Pause recording"));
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
fn expired_header_stop_reconciles_each_hex_outcome() {
    if isolated_api_test("expired_header_stop_reconciles_each_hex_outcome") {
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
        let mut ui = rune::Runtime::new(state, header, (600.0, 160.0), rune::Env::default());
        ui.frame(0.0);
        assert!(ui.find("hex-pause").is_none(), "Hex-only recording");
        let stop = ui
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("hex-stop"))
            .unwrap();
        let [x, y, w, h] = stop.rect;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        assert_eq!(
            crate::ui::nav::recording_words(&ui.state, false),
            "Checking the recording\u{2026}"
        );
        ui.pointer_move(x, y);
        ui.pointer_down(x, y);
        ui.pointer_up(x, y);
        ui.frame(0.0);
        assert!(ui.state.hex.record_busy, "{phase}");
        ui.update(|state, _| Fixture::finish(state));
        ui.frame(0.0);
        let state = &ui.state;
        let unknown = phase == "timeout";
        let active = unknown || phase == "recording";
        assert_eq!(state.hex.connection.expired(), unknown, "{phase}");
        let words = crate::ui::nav::recording_words(state, false);
        assert_eq!(
            words == "Checking the recording\u{2026}",
            unknown,
            "{phase}"
        );
        assert_eq!(state.ask_live_meeting(), active, "{phase}");
        assert_eq!(state.hex_stop_pending(), phase == "transcribing");
        assert_eq!(
            ui.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("hex-stop") && e.focusable),
            active,
            "{phase}"
        );
        assert_eq!(api.data.lock().unwrap().stops, 0, "{phase}");
        if phase == "recording" {
            assert_eq!(recording_id(state).as_deref(), Some("200-2"));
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
    assert_eq!(start_blocked(&state), None);
    api.data.lock().unwrap().meeting_state = None;
    state.new_meeting();
    assert!(state.hex.record_busy);
    Fixture::finish(&mut state);
    assert_eq!(api.data.lock().unwrap().starts, 1);
}

#[cfg(windows)]
fn summary_fixture() -> (Fixture, State) {
    use sidenote::core::{self, meeting_parts};
    use std::fs;

    let (api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let hex = core::meetings_dir();
    for id in ["100-1", "101-1", "200-2", "201-2"] {
        let folder = hex.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            r#"{"status":"complete","duration_ms":1000}"#,
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic part","source":"microphone"}"#,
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
        state.hex.notes_error.as_ref().map(|(_, msg)| *msg),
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
        assert!(state.hex.notes_error.is_none());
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
    let expected = Some((beta.into(), failure));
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

#[cfg(windows)]
#[test]
fn expired_recording_is_unknown_and_new_meeting_rechecks_then_starts() {
    if isolated_api_test("expired_recording_is_unknown_and_new_meeting_rechecks_then_starts") {
        return;
    }
    let (api, mut state, now) = Fixture::start();
    state.hex_status_at(Err(HexError::Timeout), now + Duration::from_secs(11));
    assert_eq!(
        crate::ui::nav::recording_words(&state, false),
        "Checking the recording\u{2026}"
    );
    assert_eq!(
        indicator(&state, crate::ui::theme::palette(false)).1,
        "Recording needs attention",
        "an expiry under the recovery cap no longer reads as setting up; \
         recorder state keys off built-in readiness only"
    );
    assert_eq!(
        start_blocked(&state),
        None,
        "stale observations must not permanently block New meeting"
    );
    assert_eq!(stop_blocked(&state), None);
    {
        let mut data = api.data.lock().unwrap();
        data.id = None;
        data.delay = Duration::from_millis(1000);
    }
    state.new_meeting();
    Fixture::finish(&mut state);
    let starts = api.data.lock().unwrap().starts;
    assert_eq!(
        starts, 1,
        "New meeting must recheck, then send Start after a confirmed idle reply"
    );
    assert!(state.hex.error.is_none());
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
    assert_eq!(recorder_start_block_reason(&state), None);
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

    let refusal = "Recording is not available on Linux yet.";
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
    state.meeting_resume();
    let since = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref()?.pending_start_ms)
        .unwrap();
    std::fs::write(
        hex.join("300-3/manifest.json"),
        serde_json::json!({"status":"recording","created_at_ms":since,"duration_ms":30_000})
            .to_string(),
    )
    .unwrap();
    Fixture::finish(&mut state);
    let recording = command_status_sample(&state);
    state.hex_apply(Msg::ObservedStatus(recording));
    let session = state.live.as_ref().unwrap().session.as_ref().unwrap();
    assert_eq!(session.id, "100-1");
    assert!(session.stale());
    assert_eq!(
        session
            .parts
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["100-1", "300-3"]
    );
    assert_eq!(api.data.lock().unwrap().starts, 1);
    assert_eq!(
        api.data.lock().unwrap().stops,
        1,
        "restored pause stopped the resumed part"
    );
    assert!(
        !sidenote::core::state_dir()
            .join("local/notes-jobs")
            .exists()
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
    assert_eq!(button.label, Some(format!("New meeting ({reason})")));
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

#[cfg(windows)]
#[test]
fn recorder_ready_new_meeting_logs_one_correlated_action_through_recheck() {
    if isolated_api_test("recorder_ready_new_meeting_logs_one_correlated_action_through_recheck") {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let idle = state.hex.engine.status_for_command().unwrap();
    state.hex_status_at(Ok(idle), Instant::now() - Duration::from_secs(11));
    let (release, wait) = std::sync::mpsc::channel();
    api.data.lock().unwrap().start_release = Some(wait);
    state.new_meeting();
    let mut runtime =
        rune::Runtime::new(state, crate::ui::view, (500.0, 160.0), rune::Env::default());
    assert_blocked_record_row(&mut runtime, "Setting up recording\u{2026}");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let event = runtime
            .state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        let rechecked = matches!(&event, Event::Hex(Msg::RecheckStart(_)));
        runtime.update(|state, _| state.apply_event(event));
        if rechecked {
            break;
        }
    }
    assert!(runtime.state.on_live());
    runtime.frame(0.0);
    assert!(runtime.find(crate::ui::nav::TITLEBAR_NEW_MEETING).is_none());
    runtime.update(|state, _| state.go_meetings());
    assert_blocked_record_row(&mut runtime, "Working");
    release.send(()).unwrap();
    Fixture::finish(&mut runtime.state);
    assert_eq!(api.data.lock().unwrap().starts, 1);
    let log = std::fs::read_to_string(sidenote::core::log_path()).unwrap();
    let actions: Vec<_> = log
        .lines()
        .filter(|line| line.contains("hex new_meeting action "))
        .collect();
    assert_eq!(actions.len(), 4, "{actions:?}");
    let accepted = "command_accepted protocol=6 app_version=unknown";
    for (line, stage) in actions
        .iter()
        .zip(["entry", "recheck_done", "request_sent", accepted])
    {
        assert!(
            line.ends_with(&format!(
                "seq=1 stage={stage} role=ui pid={}",
                std::process::id()
            )),
            "{line}"
        );
    }
    assert!(log.contains("hex new_meeting availability reason="));
    assert!(!log.contains("hex new_meeting blocked"));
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
    assert_eq!(control(&rt).label.as_deref(), Some("New meeting"));
    assert_eq!(control(&rt).help.as_deref(), Some("New meeting"));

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
fn titlebar_notice_clears_on_ready_and_stays_closed_on_next_block() {
    let Some((api, mut rt)) =
        titlebar_notice_fixture("titlebar_notice_clears_on_ready_and_stays_closed_on_next_block")
    else {
        return;
    };
    let notice = "titlebar-listener-error-popover-content";
    rt.update(|s, _| s.hex.caps_loading = true);
    rt.frame(0.0);
    press_titlebar_new(&mut rt);
    assert!(rt.find(notice).is_some());
    rt.update(|s, _| s.hex.caps_loading = false);
    rt.frame(0.0);
    assert!(rt.find(notice).is_none());
    rt.update(|s, tx| assert!(!crate::ui::on_key(s, &rune::Key::Escape.into(), tx)));
    rt.update(|s, _| s.hex.caps_loading = true);
    rt.frame(0.0);
    assert!(rt.find(notice).is_none());
    rt.update(|s, _| {
        s.hex.caps_loading = false;
        s.listener_finished(Err("Synthetic listener error".into()));
    });
    rt.frame(0.0);
    press_titlebar_new(&mut rt);
    assert!(rt.find("listener-retry").is_some());
    rt.update(|s, _| s.listener_finished(Ok(())));
    rt.frame(0.0);
    assert!(rt.find(notice).is_none());
    assert_eq!(api.data.lock().unwrap().starts, 0);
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
    assert_eq!(start_blocked(&state), None);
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
        assert_eq!(keyed("live-recording-fact").text.as_deref(), Some("Paused"));
        assert_eq!(
            keyed("live-recorded-duration").text.as_deref(),
            Some("12:34 recorded")
        );
        assert_eq!(
            keyed("transcript-ask-hint").text.as_deref(),
            Some("To search this transcript, ask below.")
        );
        assert!(keyed("live-tx-scroll").visible[3] > 0.0);
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("live-panel-hide"))
        );
        ui.update(|s, _| s.go_meetings());
        assert_blocked_record_row(&mut ui, "Finish the paused meeting first");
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
    assert_eq!(
        api.data.lock().unwrap().commands.clone(),
        ["meeting-record"]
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
