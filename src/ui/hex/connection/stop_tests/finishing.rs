use super::*;
use sidenote::core::{
    self,
    meeting_completion::{self, NotesIntent, Wait, reopen},
    meeting_parts, notes,
};

#[test]
fn acknowledged_stop_saves_the_original_part_and_intent() {
    if isolated_api_test("finishing::acknowledged_stop_saves_the_original_part_and_intent") {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let hex = core::meetings_dir();
    let start_ms = chrono::Utc::now().timestamp_millis() - 1000;
    let aggregate = "90-1";
    let active: &'static str = format!("{start_ms}-1").leak();
    for id in [aggregate, active] {
        let folder = hex.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
        std::fs::write(folder.join("transcript.ndjson"), "").unwrap();
    }
    let mut meeting = meeting_parts::Meeting::begin(&root, aggregate, 90).unwrap();
    meeting.resume(&root, active, start_ms).unwrap();
    meeting.pause(&root).unwrap();
    state.selected = Some(aggregate.into());
    assert!(state.parts_select());
    let manifest = hex.join(active).join("manifest.json");
    let receipt_path = meeting_parts::inputs(&root)
        .join(aggregate)
        .join(format!("completion-{active}.json"));
    let backup = receipt_path.with_extension("bak");
    let future_generation = 1 << 62;

    let receipt = || meeting_completion::reopen(&root, aggregate, active).unwrap();
    let mut previous_reply = None;
    for (notes, watcher_first, omit_id) in [
        (NotesIntent::Pause, false, true),
        (NotesIntent::Pause, true, false),
        (NotesIntent::Generate, false, false),
    ] {
        let generate = notes == NotesIntent::Generate;
        if generate {
            let mut earlier = receipt().unwrap();
            earlier.stop.generation = future_generation;
            meeting_completion::record_stop(
                &root,
                earlier.stop,
                NotesIntent::Pause,
                earlier.deadline_unix_ms,
            )
            .unwrap()
            .unwrap();
        }
        let previous = receipt();
        std::fs::write(
            &manifest,
            json!({"status":"recording","id":active,"created_at_ms":start_ms}).to_string(),
        )
        .unwrap();
        {
            let mut data = api.data.lock().unwrap();
            data.id = Some(active);
            data.omit_id = false;
            data.meeting_state = None;
            data.stop_state = Some("transcribing");
        }
        state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
        api.data.lock().unwrap().omit_id = omit_id;
        let (arrived, release) = api.hold_stop();
        if generate {
            std::fs::rename(&receipt_path, &backup).unwrap();
            std::fs::create_dir(&receipt_path).unwrap();
            assert!(meeting_completion::reopen(&root, aggregate, active).is_err());
            state.meeting_generate();
        } else {
            state.meeting_pause();
        }
        arrived.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(state.hex.record_busy && state.hex_stop_pending());
        if let Some((recording, started, finished)) = previous_reply {
            state.hex_apply(Msg::Done(
                Action::Stop(
                    recording,
                    Box::new(StopReply {
                        capture_interrupted: false,
                        capture_unclosed: false,
                        no_speech: false,
                        started,
                        finished,
                        sample: None,
                    }),
                ),
                Ok(()),
            ));
            assert!(state.hex.record_busy && state.hex_stop_pending());
        }
        let expired_at = Instant::now() + Duration::from_secs(31);
        if generate {
            assert!(state.hex_stop_tick(expired_at, &mut Tx::default()));
        } else {
            assert_eq!(receipt(), previous);
        }
        let before_ack = watcher_first.then(|| command_status_sample(&state));
        if let Some(sample) = &before_ack {
            state.hex_apply(Msg::ObservedStatus(sample.clone()));
            assert!(state.hex.record_busy && state.hex_stop_pending());
        }
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        let (recording, started, finished) = loop {
            let event = state
                .events_rx
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .expect("Stop acknowledgement");
            if let Event::Hex(msg @ Msg::Done(Action::Stop(..), _)) = event {
                let Msg::Done(Action::Stop(recording, reply), Ok(())) = &msg else {
                    panic!("Stop was not acknowledged");
                };
                let key = (*recording, reply.started, reply.finished);
                state.hex_apply(msg);
                break key;
            }
        };
        previous_reply = Some((recording, started, finished));
        if let Some(sample) = before_ack {
            state.hex_apply(Msg::ObservedStatus(sample));
            assert!(!state.hex.record_busy && state.hex_stop_pending());
        }
        let failed = generate.then(|| {
            assert!(state.hex_receipt_error().is_some());
            state.hex.pending_stop_receipts[0].clone()
        });
        if !watcher_first {
            state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
        }
        if let Some(failed) = &failed {
            assert!(state.hex_receipt_error().is_some());
            assert_eq!(
                state.hex.pending_stop_receipts.as_slice(),
                std::slice::from_ref(failed),
            );
            std::fs::remove_dir(&receipt_path).unwrap();
            std::fs::rename(&backup, &receipt_path).unwrap();
            state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
            assert!(state.hex_receipt_error().is_none());
            let mut recovered = failed.record.clone();
            recovered.stop.generation = future_generation + 1;
            assert_eq!(receipt(), Some(recovered));
            state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
        } else {
            Fixture::stop_status(&mut state);
        }
        assert!(!state.hex.record_busy);
        assert_eq!(state.hex_stop_pending(), omit_id);
        assert_eq!(
            recorder_start_block_reason(&state),
            if omit_id {
                Some(WAIT_FOR_STOP)
            } else {
                native_start_block_reason(&state, sidenote::recorder::native_availability())
            }
        );
        let saved = receipt();
        if omit_id {
            assert!(saved.is_none());
        } else {
            let saved = saved.as_ref().expect("acknowledged Stop receipt");
            assert_eq!(saved.notes, notes);
            assert_eq!(saved.stop.aggregate_id, aggregate);
            assert_eq!(saved.stop.part_id, active);
            let wait = if generate {
                Wait::TimedOut
            } else {
                Wait::Completed
            };
            assert_eq!(saved.wait, wait);
            assert!(previous.is_none_or(|earlier| saved.stop.generation > earlier.stop.generation));
        }
        assert!(
            meeting_completion::reopen(&root, active, active)
                .unwrap()
                .is_none()
        );
        state.hex_apply(Msg::Done(
            Action::Stop(
                recording,
                Box::new(StopReply {
                    capture_interrupted: false,
                    capture_unclosed: false,
                    no_speech: false,
                    started,
                    finished,
                    sample: None,
                }),
            ),
            Ok(()),
        ));
        assert_eq!(receipt(), saved);

        if notes == NotesIntent::Pause {
            std::fs::write(&manifest, r#"{"status":"complete"}"#).unwrap();
            api.data.lock().unwrap().meeting_state = None;
            state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
            if omit_id {
                Fixture::stop_status(&mut state);
            }
            assert!(!state.hex_stop_pending());
            assert_eq!(
                receipt().map(|r| r.wait),
                (!omit_id).then_some(Wait::Completed)
            );
            assert!(state.pending_notes_submissions.is_empty());
        } else {
            assert!(!state.hex_stop_tick(expired_at, &mut Tx::default()));
            state.hex_recheck_stop();
            let rechecked_at = Instant::now() + Duration::from_secs(31);
            assert!(!state.hex_stop_tick(rechecked_at, &mut Tx::default()));
            assert_eq!(receipt(), saved);
            assert!(!state.hex_stop_pending());
        }
    }
    api.assert_stops(3);
}

#[test]
fn newer_generate_wins_after_the_pre_ack_retry_of_an_unresolved_pause() {
    if isolated_api_test(
        "finishing::newer_generate_wins_after_the_pre_ack_retry_of_an_unresolved_pause",
    ) {
        return;
    }
    use std::fs;
    let (api, mut state, _) = Fixture::start();
    let root = core::state_dir();
    let id = "100-1";
    let input = core::meetings_dir().join(id);
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    let generation = 1 << 62;
    meeting_completion::record_stop(
        &root,
        meeting_completion::Stop {
            aggregate_id: id.into(),
            part_id: id.into(),
            generation,
        },
        NotesIntent::Pause,
        1,
    )
    .unwrap()
    .unwrap();
    let path = meeting_parts::inputs(&root)
        .join(id)
        .join(format!("completion-{id}.json"));
    let backup = path.with_extension("bak");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();

    for generate in [false, true] {
        api.data.lock().unwrap().id = Some(id);
        state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
        if generate {
            assert_eq!(state.hex.pending_stop_receipts.len(), 1);
            fs::remove_dir(&path).unwrap();
            fs::rename(&backup, &path).unwrap();
            state.meeting_generate();
        } else {
            state.meeting_pause();
        }
        assert!(state.hex.record_busy);
        let until = Instant::now() + Duration::from_secs(2);
        while state.hex.record_busy {
            let event = state
                .events_rx
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Event::Hex(msg) = event {
                state.hex_apply(msg);
            }
        }
        Fixture::stop_status(&mut state);
        assert!(!state.hex_stop_pending());
    }
    let saved = meeting_completion::reopen(&root, id, id).unwrap().unwrap();
    assert_eq!(saved.notes, NotesIntent::Generate);
    assert_eq!(saved.stop.generation, generation + 2);
    assert!(state.hex.pending_stop_receipts.is_empty());
    api.assert_stops(2);
}

#[test]
fn terminal_pause_status_replaces_the_transcribing_warning() {
    if isolated_api_test("finishing::terminal_pause_status_replaces_the_transcribing_warning") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let id = "100-1";
    let input = core::meetings_dir().join(id);
    std::fs::create_dir_all(&input).unwrap();
    let manifest = input.join("manifest.json");
    std::fs::write(&manifest, r#"{"status":"recording"}"#).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    api.data.lock().unwrap().stop_state = Some("transcribing");
    state.meeting_pause();
    Fixture::finish(&mut state);
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(!state.hex_stop_pending() && state.hex_has_finishing(id));

    let meeting_error = "Could not save the notes for this meeting.";
    state.selected = Some(id.into());
    state.hex.summary_refusal = Some((id.into(), meeting_error));
    let mut rt = rune::Runtime::new(
        state,
        |s, _| {
            let p = crate::ui::theme::palette(false);
            rune_kit::root(
                rune::col()
                    .children(crate::ui::live::parts_status(s, p))
                    .children(error_bar(s, p)),
                Vec::new(),
            )
        },
        (900.0, 160.0),
        rune::Env::default(),
    );
    let shows = |rt: &rune::Runtime<State>, text| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(text))
    };
    rt.settle_all();
    rt.frame(0.0);
    assert!(shows(&rt, stop::FINISHING));
    assert!(!stop::FINISHING.contains("Hex"));
    assert!(rt.find("hex-error").is_none());
    assert!(!shows(&rt, meeting_error));

    std::fs::write(&manifest, r#"{"status":"complete"}"#).unwrap();
    std::fs::write(input.join("transcript.ndjson"), "").unwrap();
    api.data.lock().unwrap().meeting_state = Some("idle");
    rt.update(|s, _| s.hex_apply(Msg::ObservedStatus(command_status_sample(s))));
    rt.settle_all();
    rt.frame(0.0);
    assert!(!shows(&rt, stop::FINISHING));
    assert!(shows(&rt, meeting_error));
    assert!(rt.state.hex.error.is_none());
    assert!(!rt.state.hex_has_finishing(id));

    let connection_error = "Something else went wrong with Hex.";
    rt.update(|s, _| {
        s.hex.error = Some(connection_error);
        s.hex_apply(Msg::ObservedStatus(command_status_sample(s)));
    });
    assert_eq!(rt.state.hex.error, Some(connection_error));
    api.assert_stops(1);
}

#[test]
fn stored_generate_waits_for_the_old_part_after_live_is_replaced() {
    detached_stop(
        "stored_generate_waits_for_the_old_part_after_live_is_replaced",
        NotesIntent::Generate,
    );
}

#[test]
fn stored_pause_finishes_only_the_original_part() {
    let test = "stored_pause_finishes_only_the_original_part";
    detached_stop(test, NotesIntent::Pause);
}

fn detached_stop(name: &str, intent: NotesIntent) {
    if isolated_api_test(&format!("finishing::{name}")) {
        return;
    }
    use std::fs;
    let generate = intent == NotesIntent::Generate;
    let (api, mut state, _) = Fixture::start();
    let (root, hex) = (core::state_dir(), core::meetings_dir());
    let (old, new) = ("100-1", "200-2");
    let input = hex.join(old);
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    api.data.lock().unwrap().stop_state = Some("transcribing");
    let (arrived, release) = api.hold_stop();
    if generate {
        state.meeting_generate();
    } else {
        state.meeting_pause();
    }
    arrived.recv_timeout(Duration::from_secs(2)).unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    release.send(()).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while state.hex.record_busy {
        let event = state
            .events_rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("Stop acknowledgement");
        if let Event::Hex(msg) = event {
            state.hex_apply(msg);
        }
    }
    assert!(state.hex_stop_pending());
    let receipt = || reopen(&root, old, old).unwrap().unwrap();
    assert_eq!(receipt().notes, intent);
    let path = meeting_parts::inputs(&root)
        .join(old)
        .join(format!("completion-{old}.json"));
    let backup = path.with_extension("bak");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();

    let mut unrelated = meeting_parts::Meeting::begin(&root, new, 200).unwrap();
    unrelated.pause(&root).unwrap();
    state.selected = Some(new.into());
    assert!(state.parts_select());
    let token = state.live.as_ref().unwrap().recording_id;
    state.live_notes = TextEdit::new("Other meeting notes");
    let work = state.capture_live_work();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(!state.hex_stop_pending());
    assert!(state.hex_has_finishing(old));
    assert!(state.hex_receipt_error().is_some());
    assert!(work.try_recv().is_err());

    fs::remove_dir(&path).unwrap();
    fs::rename(&backup, &path).unwrap();
    {
        let mut data = api.data.lock().unwrap();
        data.id = Some(new);
        data.meeting_state = None;
        data.omit_elapsed = true;
    }
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert_eq!(receipt().wait, Wait::Completed);
    assert!(work.try_recv().is_err());
    assert_eq!(
        meeting_parts::read(&root, old).unwrap().unwrap().phase,
        meeting_parts::Phase::Recording
    );
    let warning = state.hex.notes_error.as_ref().map(|(id, _)| id.as_str());
    assert_eq!(warning, Some(old), "missing original input warning");
    if generate {
        let reason = start_blocked(&state).expect("Resume admission is blocked");
        assert!(!state.hex_status_unknown());
        state.selected = Some(old.into());
        state.meeting_resume();
        assert_eq!(state.hex.error, Some(reason));
        assert_eq!(api.data.lock().unwrap().starts, 0);
        state.selected = Some(new.into());
    }
    fs::write(
        input.join("manifest.json"),
        r#"{"status":"complete","duration_ms":1000}"#,
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(work.try_recv().is_err());
    assert_eq!(
        meeting_parts::read(&root, old).unwrap().unwrap().phase,
        meeting_parts::Phase::Recording,
        "manifest alone does not provide a transcript"
    );

    fs::write(
        input.join("transcript.ndjson"),
        r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic old part","source":"microphone"}"#,
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    if generate {
        work.try_recv().expect("one Generate for the original")();
        assert_eq!(notes::status(old), Some(notes::JobState::Queued));
    } else {
        assert_eq!(
            meeting_parts::read(&root, old).unwrap().unwrap().phase,
            meeting_parts::Phase::Paused
        );
        assert_eq!(notes::status(old), None);
    }
    state.hex_apply(Msg::ObservedStatus(command_status_sample(&state)));
    assert!(work.try_recv().is_err());
    assert_eq!(notes::status(new), None);
    assert_eq!(state.selected.as_deref(), Some(new));
    assert_eq!(state.live.as_ref().unwrap().recording_id, token);
    assert_eq!(state.live_notes.text, "Other meeting notes");
    assert_eq!(
        serde_json::to_value(meeting_parts::read(&root, new).unwrap().unwrap()).unwrap(),
        serde_json::to_value(unrelated).unwrap()
    );
    api.assert_stops(1);
}

#[test]
fn finishing_interval_grows_from_two_seconds_to_one_minute() {
    assert_eq!(
        stop::finishing_interval(Duration::ZERO),
        stop::FINISHING_RECHECK
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(9)),
        stop::FINISHING_RECHECK
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(10)),
        Duration::from_secs(5)
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(59)),
        Duration::from_secs(5)
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(60)),
        Duration::from_secs(15)
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(299)),
        Duration::from_secs(15)
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(300)),
        Duration::from_secs(30)
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(899)),
        Duration::from_secs(30)
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(900)),
        stop::FINISHING_RECHECK_MAX
    );
    assert_eq!(
        stop::finishing_interval(Duration::from_secs(3600)),
        stop::FINISHING_RECHECK_MAX
    );
}

#[test]
fn finishing_limit_grows_with_short_and_three_hour_recordings() {
    assert_eq!(stop::finishing_limit(None), Duration::from_secs(600));
    assert_eq!(stop::finishing_limit(Some(0)), Duration::from_secs(600));
    assert_eq!(
        stop::finishing_limit(Some(30_000)),
        Duration::from_secs(600 + 30 * 6)
    );
    assert_eq!(
        stop::finishing_limit(Some(10_800_000)),
        Duration::from_secs(600 + 10_800 * 6)
    );
    assert_eq!(
        stop::finishing_limit(Some(u64::MAX)),
        Duration::from_secs(600 + 24 * 60 * 60 * 6)
    );
}

fn start_finishing(
    api: &Fixture,
    state: &mut State,
    id: &'static str,
    generate: bool,
) -> std::path::PathBuf {
    let input = core::meetings_dir().join(id);
    std::fs::create_dir_all(&input).unwrap();
    std::fs::write(input.join("manifest.json"), r#"{"status":"recording"}"#).unwrap();
    {
        let mut data = api.data.lock().unwrap();
        data.id = Some(id);
        data.meeting_state = Some("recording");
        data.stop_state = Some("transcribing");
    }
    state.hex_apply(Msg::ObservedStatus(command_status_sample(state)));
    if generate {
        state.meeting_generate();
    } else {
        state.meeting_pause();
    }
    Fixture::finish(state);
    std::fs::write(
        input.join("manifest.json"),
        r#"{"status":"transcribing","duration_ms":0}"#,
    )
    .unwrap();
    state.hex_apply(Msg::ObservedStatus(command_status_sample(state)));
    assert!(!state.hex_stop_pending() && state.hex_has_finishing(id));
    input
}

#[test]
fn requested_stop_keeps_one_interrupted_part_and_its_audio_length() {
    let _scoped = crate::test_paths::scoped();
    if isolated_api_test(
        "finishing::requested_stop_keeps_one_interrupted_part_and_its_audio_length",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let root = core::state_dir();
    std::fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
    )
    .unwrap();
    let id = "100-1";
    let input = start_finishing(&api, &mut state, id, true);
    let work = state.capture_live_work();
    std::fs::write(input.join("manifest.json"), r#"{"status":"interrupted","duration_ms":91000,"system":{"samples":320000,"sample_rate":16000}}"#).unwrap();
    std::fs::write(
        input.join("transcript.ndjson"),
        r#"{"start_ms":0,"end_ms":1000,"text":"Saved words","source":"system"}"#,
    )
    .unwrap();
    state.hex_finish_stops();
    work.try_recv().expect("summary requested at Stop")();
    assert_eq!(notes::status(id), Some(notes::JobState::Queued));
    let joined = meeting_parts::inputs(&root).join(id);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(joined.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["status"], "interrupted");
    assert_eq!(manifest["duration_ms"], 20000);
    assert!(core::Meeting::load_pending(&joined).unwrap().interrupted);
    assert!(!state.hex_has_finishing(id));
}

#[test]
fn requested_stop_without_words_pauses_and_says_why() {
    let _scoped = crate::test_paths::scoped();
    if isolated_api_test("finishing::requested_stop_without_words_pauses_and_says_why") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let id = "100-1";
    let input = start_finishing(&api, &mut state, id, true);
    std::fs::write(input.join("manifest.json"), r#"{"status":"interrupted"}"#).unwrap();
    state.hex_finish_stops();
    assert_eq!(
        state.hex.notes_error.as_ref().map(|(_, message)| *message),
        Some(notes::queue::MISSING_AUDIO)
    );
    let saved = meeting_parts::read(&core::state_dir(), id).unwrap();
    assert_eq!(saved.unwrap().phase, meeting_parts::Phase::Paused);
    assert_eq!(notes::status(id), None);
    assert!(!state.hex_has_finishing(id));
}

#[test]
fn sleep_jump_does_not_end_finishing_check_early() {
    if isolated_api_test("finishing::sleep_jump_does_not_end_finishing_check_early") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let id = "100-1";
    start_finishing(&api, &mut state, id, false);
    let mut at = Instant::now();
    state.hex.finishing_check = Some(at);
    let mut tx = Tx::default();
    state.hex_finishing_tick(at, &mut tx);
    assert!(!state.hex_finishing_failed(id));
    assert!(state.hex.finishing_check.is_some());
    at += Duration::from_secs(3600);
    state.hex_finishing_tick(at, &mut Tx::default());
    assert!(!state.hex_finishing_failed(id));
    assert!(state.hex_finishing_transcript(id));
    assert!(state.hex.finishing_check.is_some());
}

#[test]
fn final_state_and_deleted_meeting_stop_finishing_check() {
    if isolated_api_test("finishing::final_state_and_deleted_meeting_stop_finishing_check") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let id = "100-1";
    let input = start_finishing(&api, &mut state, id, false);
    std::fs::write(input.join("manifest.json"), r#"{"status":"failed"}"#).unwrap();
    let at = Instant::now();
    state.hex.finishing_check = Some(at);
    state.hex_finishing_tick(at, &mut Tx::default());
    assert!(state.hex.finishing_check.is_none());
    assert!(!state.hex_finishing_failed(id));

    let deleted = "200-2";
    let input = start_finishing(&api, &mut state, deleted, false);
    let mut at = Instant::now();
    state.hex.finishing_check = Some(at);
    state.hex_finishing_tick(at, &mut Tx::default());
    assert!(state.hex.finishing_check.is_some());
    std::fs::remove_dir_all(&input).unwrap();
    at += Duration::from_secs(3);
    state.hex_finishing_tick(at, &mut Tx::default());
    assert!(state.hex.finishing_check.is_none());
    assert!(!state.hex_finishing_failed(deleted));
}

#[test]
fn limit_marks_failed_keeps_transcript_and_starts_notes_once_after_repair() {
    if isolated_api_test(
        "finishing::limit_marks_failed_keeps_transcript_and_starts_notes_once_after_repair",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let root = core::state_dir();
    std::fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","auto":false}}"#,
    )
    .unwrap();
    let id = "100-1";
    let input = start_finishing(&api, &mut state, id, true);
    let transcript =
        r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic kept transcript","source":"microphone"}"#;
    std::fs::write(input.join("transcript.ndjson"), transcript).unwrap();
    let work = state.capture_live_work();
    let mut at = Instant::now();
    state.hex.finishing_check = Some(at);
    for step in 0..10 {
        state.hex_finishing_tick(at, &mut Tx::default());
        assert!(
            !state.hex_finishing_failed(id),
            "must not time out before 600s active watch (step {step})"
        );
        assert!(state.hex.finishing_check.is_some());
        assert!(work.try_recv().is_err());
        at += Duration::from_secs(60);
    }
    state.hex_finishing_tick(at, &mut Tx::default());
    assert!(state.hex_finishing_failed(id));
    assert!(!state.hex_finishing_transcript(id));
    assert!(state.hex.finishing_check.is_none());
    assert!(work.try_recv().is_err());
    assert_eq!(
        std::fs::read_to_string(input.join("transcript.ndjson")).unwrap(),
        transcript
    );

    std::fs::write(
        input.join("manifest.json"),
        r#"{"status":"complete","duration_ms":1000}"#,
    )
    .unwrap();
    state.hex_finish_stops();
    work.try_recv().expect("one notes run after repair")();
    assert_eq!(notes::status(id), Some(notes::JobState::Queued));
    assert!(!state.hex_finishing_failed(id));
    assert!(!state.hex_has_finishing(id));

    state.hex_finish_stops();
    assert!(work.try_recv().is_err());
}

#[test]
fn pause_intent_never_starts_notes_after_limit_and_repair() {
    if isolated_api_test("finishing::pause_intent_never_starts_notes_after_limit_and_repair") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let root = core::state_dir();
    let id = "100-1";
    let input = start_finishing(&api, &mut state, id, false);
    std::fs::write(
        input.join("transcript.ndjson"),
        r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic pause transcript","source":"microphone"}"#,
    )
    .unwrap();
    let work = state.capture_live_work();
    let mut at = Instant::now();
    state.hex.finishing_check = Some(at);
    for _ in 0..=10 {
        state.hex_finishing_tick(at, &mut Tx::default());
        at += Duration::from_secs(60);
    }
    assert!(state.hex_finishing_failed(id));
    assert!(state.hex.finishing_check.is_none());
    assert!(work.try_recv().is_err());

    std::fs::write(
        input.join("manifest.json"),
        r#"{"status":"complete","duration_ms":1000}"#,
    )
    .unwrap();
    state.hex_finish_stops();
    assert_eq!(
        meeting_parts::read(&root, id).unwrap().unwrap().phase,
        meeting_parts::Phase::Paused
    );
    assert_eq!(notes::status(id), None);
    assert!(work.try_recv().is_err());
}

#[test]
fn two_recordings_watch_and_time_out_independently() {
    if isolated_api_test("finishing::two_recordings_watch_and_time_out_independently") {
        return;
    }
    let (api, mut state, _) = Fixture::start();
    let first = "100-1";
    let second = "200-2";
    start_finishing(&api, &mut state, first, false);
    let mut at = Instant::now();
    state.hex.finishing_check = Some(at);
    for _ in 0..10 {
        state.hex_finishing_tick(at, &mut Tx::default());
        assert!(!state.hex_finishing_failed(first));
        at += Duration::from_secs(60);
    }
    let second_input = start_finishing(&api, &mut state, second, false);
    state.hex.finishing_check = Some(at);
    state.hex_finishing_tick(at, &mut Tx::default());
    assert!(state.hex_finishing_failed(first));
    assert!(!state.hex_finishing_failed(second));
    assert!(state.hex_finishing_transcript(second));
    assert!(state.hex.finishing_check.is_some());

    std::fs::write(
        second_input.join("manifest.json"),
        r#"{"status":"complete","duration_ms":1000}"#,
    )
    .unwrap();
    std::fs::write(
        second_input.join("transcript.ndjson"),
        r#"{"start_ms":0,"end_ms":1000,"text":"Synthetic second","source":"microphone"}"#,
    )
    .unwrap();
    state.hex_finish_stops();
    assert!(!state.hex_has_finishing(second));
    assert!(state.hex_finishing_failed(first));
}
