use super::*;
use sidenote::hex_engine::{StartFailure, StartOutcome};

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
            if let Event::Hex(Msg::StartDone(outcome)) = &event {
                let actual = match outcome {
                    StartOutcome::Accepted => Ok(true),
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
        if !rt.state.hex.start_retirements.is_empty() {
            finish_start_retirement(&mut rt);
        }
    }
}
