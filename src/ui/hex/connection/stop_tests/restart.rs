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

restart_test!(a_part_left_open_by_a_killed_app_closes_and_makes_notes, {
    use sidenote_recorder::folder::MeetingManifest;
    let (_api, mut state) = restart_fixture();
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
            wav.write_sample(7_i16).unwrap();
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

    state.live_sync();
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Paused);
    assert_eq!(live.session.as_ref().unwrap().parts[0].duration_ms, 3_000);
    let manifest: MeetingManifest =
        serde_json::from_slice(&fs::read(folder.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest.duration_ms, Some(3_000));
    assert_eq!(manifest.microphone.samples, 32_000);
    let wav = hound::WavReader::open(folder.join("system.wav")).unwrap();
    assert_eq!(wav.duration(), 48_000);
    let words = fs::read_to_string(folder.join("transcript.ndjson")).unwrap();
    assert_eq!(words.lines().count(), 1);

    state.meeting_generate();
    assert_eq!(state.hex.error, None);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
});
