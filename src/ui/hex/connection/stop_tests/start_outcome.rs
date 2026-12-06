use super::*;
use crate::ui::live::Phase;
use sidenote::hex_engine::{Capabilities, Feature, StartFailure, StartOutcome, Support};

fn confirmed_caps() -> Capabilities {
    Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
        (Feature::ConfirmedStartId, Support::Supported),
    ])
}

fn recording_manifest(id: &str, at: i64) {
    let folder = sidenote::core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let manifest =
        serde_json::json!({"status":"recording","id":id,"created_at_ms":at,"duration_ms":1000});
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
}

fn take_start_done(rt: &mut Runtime<State>) -> Event {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let event = rt
            .state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("Start result");
        if matches!(&event, Event::Hex(Msg::StartDone(..))) {
            return event;
        }
        rt.update(|state, _| state.apply_event(event));
    }
}

fn start_with_reply(
    api: &Fixture,
    rt: &mut Runtime<State>,
    reply: String,
) -> (u64, StartOutcome, i64) {
    let release = hold_start(api, false, false, "idle");
    {
        let mut data = api.data.lock().unwrap();
        data.start_reply = Some((200, reply));
    }
    click_new(rt);
    wait_starts(api, 1);
    let pending = session(rt).pending_start_ms.expect("pending start");
    recording_manifest("300-3", pending);
    release.send(()).expect("release the Start reply");
    match take_start_done(rt) {
        Event::Hex(Msg::StartDone(sequence, outcome)) => (sequence, outcome, pending),
        _ => panic!("expected StartDone"),
    }
}

fn apply_start_done(rt: &mut Runtime<State>, sequence: u64, outcome: StartOutcome) {
    rt.update(|state, _| state.apply_event(Event::Hex(Msg::StartDone(sequence, outcome))));
}

#[test]
fn confirmed_start_id_binds_the_requesting_attempt() {
    if isolated_api_test("start::start_outcome::confirmed_start_id_binds_the_requesting_attempt") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_caps()))));
    let reply = serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true,"id":"300-3"}).to_string();
    let (sequence, outcome, pending) = start_with_reply(&api, &mut rt, reply);
    // A late reply for another sequence claims nothing.
    apply_start_done(
        &mut rt,
        sequence + 1,
        StartOutcome::AcceptedConfirmed("300-3".into()),
    );
    assert!(rt.state.hex.start_command.is_some());
    assert!(session(&rt).pending_start_ms.is_some());
    assert!(session(&rt).parts.is_empty());
    assert!(matches!(outcome, StartOutcome::AcceptedConfirmed(ref id) if id == "300-3"));
    apply_start_done(&mut rt, sequence, outcome);
    let after = session(&rt);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(after.parts[0].id, "300-3");
    assert_eq!(after.parts[0].started_ms, pending);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
    // A later status poll for the bound recording must not claim it a second time.
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("300-3");
    }
    deliver_status(&mut rt);
    let after = session(&rt);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(after.parts[0].id, "300-3");
}

#[test]
fn record_start_delivers_and_logs_the_typed_http_outcome() {
    if isolated_api_test(
        "start::start_outcome::record_start_delivers_and_logs_the_typed_http_outcome",
    ) {
        return;
    }
    use StartFailure::*;
    let done = |changed, stage| {
        let reply = json!({
            "version": 6, "status": "done", "message": "Synthetic title", "changed": changed
        });
        (200, reply.to_string(), Ok(changed), stage)
    };
    let refused = |code, kind, stage| {
        let reply = json!({"version": 6, "status": "error", "code": code});
        (200, reply.to_string(), Err(kind), stage)
    };
    let failed = |status, reply: &str, kind, stage| (status, reply.to_owned(), Err(kind), stage);
    let cases = [
        done(true, "command_accepted"),
        done(false, "command_unchanged"),
        refused("busy", Busy, "command_refused:busy"),
        refused("feature-off", FeatureOff, "command_refused:feature-off"),
        refused("unavailable", Unavailable, "command_refused:unavailable"),
        refused(
            "synthetic-private-code",
            OtherRefusal,
            "command_refused:other",
        ),
        failed(
            200,
            r#"{"version":5,"status":"done","changed":true}"#,
            ProtocolMismatch,
            "command_failed:protocol_mismatch",
        ),
        failed(404, "", Http(404), "command_failed:http_status"),
        failed(503, "", Http(503), "command_failed:http_status"),
        failed(504, "", Timeout, "command_failed:timeout"),
        failed(200, "invalid json", Malformed, "command_failed:malformed"),
        failed(
            200,
            r#"{"version":6,"status":"done"}"#,
            Malformed,
            "command_failed:malformed",
        ),
    ];

    let path = sidenote::core::log_path();
    for (http, reply, expected, stage) in cases {
        let (api, mut rt) = fixture_runtime();
        let version = "0.0.0-dev.1779";
        {
            let mut data = api.data.lock().unwrap();
            data.start_reply = Some((http, reply));
            data.status_reply = Some(json!({
                "version": 6, "status": "status", "app_version": version,
                "model": {}, "capture": {"state": "idle"}, "features": {"meetings": true},
                "meeting": {"state": "idle", "title": null, "elapsed_seconds": 0}
            }));
        }
        rt.update(|state, _| {
            state.hex.caps_version = Some(version.into());
            state.hex_apply(Msg::ObservedStatus(command_status_sample(state)));
        });
        rt.frame(0.2);
        let before = std::fs::read_to_string(&path).map_or(0, |log| log.len());
        click_new(&mut rt);
        let deadline = Instant::now() + Duration::from_secs(2);
        let (event, actual) = loop {
            let event = rt
                .state
                .events_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("Start result");
            if let Event::Hex(Msg::StartDone(_, outcome)) = &event {
                let actual = match outcome {
                    StartOutcome::Accepted | StartOutcome::AcceptedConfirmed(_) => Ok(true),
                    StartOutcome::Unchanged => Ok(false),
                    StartOutcome::Failed { kind, .. } => Err(*kind),
                };
                break (event, actual);
            }
            rt.update(|state, _| state.apply_event(event));
        };
        assert_eq!(actual, expected);
        rt.update(|state, _| state.apply_event(event));
        assert!(!rt.state.hex_recording());
        assert_eq!(api.data.lock().unwrap().starts, 1);

        let log = std::fs::read_to_string(&path).unwrap();
        let log = &log[before..];
        let request = log
            .lines()
            .find(|line| line.contains("stage=request_sent"))
            .unwrap();
        let sequence = request
            .split_whitespace()
            .find(|field| field.starts_with("seq="))
            .unwrap();
        let protocol = if expected == Err(ProtocolMismatch) {
            5
        } else {
            6
        };
        assert!(log.contains(&format!(
            "{sequence} stage={stage} protocol={protocol} app_version={version}"
        )));
        assert!(!log.contains(&format!("{sequence} stage=completed")));
        assert!(!log.contains("Synthetic title") && !log.contains("synthetic-private-code"));
        rt.update(|state, _| state.parts_start_failed());
    }
}

#[test]
fn unconfirmed_start_replies_do_not_claim_a_recording() {
    if isolated_api_test("start::start_outcome::unconfirmed_start_replies_do_not_claim_a_recording")
    {
        return;
    }
    let replies = [
        (
            serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true}),
            false,
        ),
        (
            serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":false,"id":"300-3"}),
            true,
        ),
    ];
    for (reply, unchanged) in replies {
        let (api, mut rt) = fixture_runtime();
        rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_caps()))));
        let (sequence, outcome, _) = start_with_reply(&api, &mut rt, reply.to_string());
        assert_eq!(matches!(outcome, StartOutcome::Unchanged), unchanged);
        assert!(!matches!(outcome, StartOutcome::AcceptedConfirmed(_)));
        apply_start_done(&mut rt, sequence, outcome);
        assert!(session(&rt).pending_start_ms.is_some());
        assert!(session(&rt).parts.is_empty());
        // The new pin leaves status correlation off, so a later poll adopts nothing.
        {
            let mut data = api.data.lock().unwrap();
            data.meeting_state = Some("recording");
            data.id = Some("300-3");
        }
        deliver_status(&mut rt);
        assert!(session(&rt).pending_start_ms.is_some());
        assert!(session(&rt).parts.is_empty());
        rt.update(|state, _| state.parts_start_failed());
    }
}

#[test]
fn malformed_start_ids_are_rejected() {
    if isolated_api_test("start::start_outcome::malformed_start_ids_are_rejected") {
        return;
    }
    let long = "9".repeat(101);
    for bad in ["", "../300-3", "300/3", "300-3/../4", "bad", long.as_str()] {
        let (api, mut rt) = fixture_runtime();
        rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_caps()))));
        let reply = serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true,"id":bad}).to_string();
        let (sequence, outcome, _) = start_with_reply(&api, &mut rt, reply);
        assert_eq!(outcome, StartOutcome::Accepted, "admitted {bad:?}");
        apply_start_done(&mut rt, sequence, outcome);
        assert!(session(&rt).pending_start_ms.is_some());
        assert!(session(&rt).parts.is_empty());
        rt.update(|state, _| state.parts_start_failed());
    }
}

#[test]
fn refused_start_does_not_claim_a_recording() {
    if isolated_api_test("start::start_outcome::refused_start_does_not_claim_a_recording") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_caps()))));
    let reply = serde_json::json!({"version":6,"status":"error","code":"busy"}).to_string();
    let (sequence, outcome, _) = start_with_reply(&api, &mut rt, reply);
    let meeting = session(&rt).id.clone();
    assert!(
        matches!(
            outcome,
            StartOutcome::Failed {
                kind: StartFailure::Busy,
                ..
            }
        ),
        "unexpected {outcome:?}"
    );
    apply_start_done(&mut rt, sequence, outcome);
    assert!(
        rt.state
            .live
            .as_ref()
            .is_none_or(|live| live.session.as_ref().is_none_or(|m| m.parts.is_empty()))
    );
    let root = sidenote::core::state_dir();
    assert!(
        sidenote::core::meeting_parts::read(&root, &meeting)
            .unwrap()
            .is_none_or(|saved| saved.parts.is_empty())
    );
}

#[test]
fn old_pin_keeps_status_correlation_for_start() {
    if isolated_api_test("start::start_outcome::old_pin_keeps_status_correlation_for_start") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    let reply = serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true,"id":"300-3"}).to_string();
    let (sequence, outcome, pending) = start_with_reply(&api, &mut rt, reply);
    // Without the pin the reply id is ignored, like the old 8 s reply.
    assert_eq!(outcome, StartOutcome::Accepted);
    apply_start_done(&mut rt, sequence, outcome);
    assert!(session(&rt).pending_start_ms.is_some());
    assert!(session(&rt).parts.is_empty());
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("300-3");
    }
    deliver_status(&mut rt);
    let after = session(&rt);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(
        (after.parts[0].id.as_str(), after.parts[0].started_ms),
        ("300-3", pending)
    );
}

fn start_confirmed_without_manifest(
    api: &Fixture,
    rt: &mut Runtime<State>,
    reply: String,
) -> (u64, StartOutcome, i64) {
    let release = hold_start(api, false, false, "idle");
    {
        let mut data = api.data.lock().unwrap();
        data.start_reply = Some((200, reply));
    }
    click_new(rt);
    wait_starts(api, 1);
    let pending = session(rt).pending_start_ms.expect("pending start");
    release.send(()).expect("release the Start reply");
    match take_start_done(rt) {
        Event::Hex(Msg::StartDone(sequence, outcome)) => (sequence, outcome, pending),
        _ => panic!("expected StartDone"),
    }
}

fn confirmed_scoped_caps() -> Capabilities {
    Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
        (Feature::ConfirmedStartId, Support::Supported),
        (Feature::RecorderScopedStop, Support::Supported),
    ])
}

#[test]
fn confirmed_id_adopts_from_status_once_manifest_lands() {
    if isolated_api_test(
        "start::start_outcome::confirmed_id_adopts_from_status_once_manifest_lands",
    ) {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_caps()))));
    let reply = serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true,"id":"300-3"}).to_string();
    let (sequence, outcome, pending) = start_confirmed_without_manifest(&api, &mut rt, reply);
    assert!(matches!(outcome, StartOutcome::AcceptedConfirmed(ref id) if id == "300-3"));
    apply_start_done(&mut rt, sequence, outcome);
    // The manifest lags the reply, so nothing adopts yet but the id is remembered.
    assert!(session(&rt).pending_start_ms.is_some());
    assert!(session(&rt).parts.is_empty());
    assert_eq!(session(&rt).pending_start_id.as_deref(), Some("300-3"));
    recording_manifest("300-3", pending);
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("300-3");
    }
    deliver_status(&mut rt);
    let after = session(&rt);
    assert_eq!(after.pending_start_ms, None);
    assert_eq!(after.parts.len(), 1);
    assert_eq!(after.parts[0].id, "300-3");
    assert_eq!(after.parts[0].started_ms, pending);
    assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
}

#[test]
fn confirmed_id_ignores_status_with_different_id() {
    if isolated_api_test("start::start_outcome::confirmed_id_ignores_status_with_different_id") {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_caps()))));
    let reply = serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true,"id":"300-3"}).to_string();
    let (sequence, outcome, pending) = start_confirmed_without_manifest(&api, &mut rt, reply);
    assert!(matches!(outcome, StartOutcome::AcceptedConfirmed(ref id) if id == "300-3"));
    apply_start_done(&mut rt, sequence, outcome);
    recording_manifest("300-3", pending);
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("400-4");
    }
    deliver_status(&mut rt);
    // A capable pin refuses any id except the remembered confirmed one.
    let after = session(&rt);
    assert!(after.pending_start_ms.is_some());
    assert!(after.parts.is_empty());
    assert_eq!(after.pending_start_id.as_deref(), Some("300-3"));
}

#[test]
fn confirmed_stop_targets_confirmed_part_before_manifest() {
    if isolated_api_test(
        "start::start_outcome::confirmed_stop_targets_confirmed_part_before_manifest",
    ) {
        return;
    }
    let (api, mut rt) = fixture_runtime();
    rt.update(|state, _| state.hex_apply(Msg::Caps("test".into(), Ok(confirmed_scoped_caps()))));
    let reply = serde_json::json!({"version":6,"status":"done","message":"Synthetic title","changed":true,"id":"300-3"}).to_string();
    let (sequence, outcome, _) = start_confirmed_without_manifest(&api, &mut rt, reply);
    assert!(matches!(outcome, StartOutcome::AcceptedConfirmed(ref id) if id == "300-3"));
    apply_start_done(&mut rt, sequence, outcome);
    assert!(session(&rt).parts.is_empty());
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some("recording");
        data.id = Some("300-3");
        data.stop_requests.clear();
        data.commands.clear();
    }
    deliver_status(&mut rt);
    // The manifest still lags, so the pending Start has no part yet.
    assert!(session(&rt).parts.is_empty());
    rt.update(|state, _| state.meeting_pause());
    finish_busy(&mut rt);
    api.assert_stops(1);
    let requests = api.data.lock().unwrap().stop_requests.clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["id"].as_str(), Some("300-3"));
}
