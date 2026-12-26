use super::*;
use crate::hex_labs::{LabAvailability, Snapshot};

const SIX_PR_PIN: &str = "cf880cfd52dbbfab8a06407f37b6d2dae463b88f";
const BEFORE_RECORDER_FIX: &str = "912edffc0302bb66b0586d3e9161f62504b08adc";
const NATIVE: [Feature; 6] = [
    Feature::ConfirmedStartId,
    Feature::RecorderScopedStop,
    Feature::LifecycleEvents,
    Feature::MeetingLevels,
    Feature::FinalPassProgress,
    Feature::AnnotateJson,
];

fn expects_pin(source: Option<&str>, support: Support) {
    let caps = native_capabilities(source);
    for feature in NATIVE {
        assert_eq!(caps.get(&feature), Some(&support), "{feature:?}");
    }
}

#[test]
fn old_pin() {
    let manifest: Value = serde_json::from_str(crate::hex_dependency::PACKAGED).unwrap();
    assert_eq!(manifest["version"].as_str(), Some("0.0.0-dev-1770"));
    assert!(supports_protocol(&manifest["protocol"]));
    expects_pin(manifest["source_commit"].as_str(), Support::Unsupported);
}

#[test]
fn six_pr_pin() {
    expects_pin(Some(SIX_PR_PIN), Support::Supported);
}

#[test]
fn unknown_pin() {
    expects_pin(None, Support::Unknown);
    expects_pin(
        Some("0123456789012345678901234567890123456789"),
        Support::Unknown,
    );
}

#[test]
fn endpoint_replacement() {
    let engine = HexEngine::new();
    let status = json!({"version": PROTOCOL, "status": "status", "app_version": "fixture",
                        "pid": 42, "meeting": {"state": "idle"}, "model": {}});
    let endpoint = |port, token: &str| Discovery {
        port,
        token: token.into(),
    };
    let apply = |reply: &Value, server: &Discovery, at| {
        engine
            .parse_status(reply.clone(), Some((server, at)))
            .unwrap();
    };
    let original = endpoint(1234, "synthetic-a");
    let at = Instant::now();
    apply(&status, &original, at);
    let seed = || engine.cache.lock().unwrap().capabilities = Some(Capabilities::new());
    let cached = || engine.cache.lock().unwrap().capabilities.is_some();
    seed();
    apply(&status, &original, at);
    assert!(cached(), "same server and version preserve the cache");
    let replaced = endpoint(1235, "synthetic-b");
    for replacement in [&endpoint(1234, "synthetic-b"), &replaced] {
        apply(&status, replacement, at + Duration::from_secs(1));
        assert!(!cached(), "a new endpoint invalidates same-version results");
        seed();
    }
    apply(&status, &original, at);
    assert!(
        cached(),
        "an older reply must not restore the superseded lease"
    );
    let mut changed = status;
    for (field, value) in [
        ("pid", json!(43)),
        ("app_version", json!("fixture-next")),
        ("capabilities", json!({"meetings": false})),
    ] {
        changed[field] = value;
        apply(&changed, &replaced, at + Duration::from_secs(2));
        assert!(!cached(), "changed {field} invalidates the cache");
        seed();
    }
}

/// Narrow port of hex b78afe524 (#3480): a recording status carries
/// started_at_ms when Hex reports it, and older replies without the field
/// still parse with None (serde default on Recording).
#[test]
fn a_recording_status_carries_started_at_ms_when_reported() {
    let engine = HexEngine::new();
    let status = |meeting: Value| {
        json!({"version": PROTOCOL, "status": "status", "app_version": "fixture",
               "meeting": meeting, "capture": {"state": "idle"}, "model": {}})
    };
    let with_start = status(json!({"state": "recording", "id": "1700000000000",
        "title": "Sync", "elapsed_seconds": 42, "started_at_ms": 1_700_000_000_000_u64}));
    let state = engine.parse_status(with_start, None).unwrap();
    let recording = state.recording.expect("recording meeting");
    assert_eq!(recording.started_at_ms, Some(1_700_000_000_000));
    assert_eq!(recording.elapsed_seconds, Some(42));

    let without_start = status(json!({"state": "recording", "id": "1700000000000",
        "title": "Sync", "elapsed_seconds": 42}));
    let state = engine.parse_status(without_start, None).unwrap();
    assert_eq!(
        state.recording.expect("recording meeting").started_at_ms,
        None
    );

    let old: Recording =
        serde_json::from_str(r#"{"id":"1","title":null,"since":null,"elapsed_seconds":3}"#)
            .unwrap();
    assert_eq!(old.started_at_ms, None);
    let new: Recording = serde_json::from_str(
        r#"{"id":"1","title":null,"since":null,"elapsed_seconds":3,"started_at_ms":1700000000000}"#,
    )
    .unwrap();
    assert_eq!(new.started_at_ms, Some(1_700_000_000_000));
}

#[test]
fn labs_off() {
    let labs = Snapshot::list(
        "meeting-lifecycle-events off (hex settings labs.meeting_lifecycle_events)\n\
         meeting-api-status off (hex settings labs.meeting_api_status)\n\
         annotate-agent-tools off (hex settings labs.annotate_agent_tools)",
    );
    let on = Snapshot::status(&json!({"labs": [
        "meeting-lifecycle-events", "meeting-api-status", "annotate-agent-tools"
    ]}));
    let binary = native_capabilities(Some(SIX_PR_PIN));
    let unknown = Snapshot::default();
    for feature in [
        Feature::LifecycleEvents,
        Feature::MeetingLevels,
        Feature::FinalPassProgress,
        Feature::AnnotateJson,
    ] {
        assert_eq!(labs.availability_for(feature), LabAvailability::Off);
        assert_eq!(on.availability_for(feature), LabAvailability::On);
        assert_eq!(unknown.availability_for(feature), LabAvailability::Unknown);
        assert_eq!(binary[&feature], Support::Supported);
    }
    for feature in [Feature::ConfirmedStartId, Feature::RecorderScopedStop] {
        assert_eq!(labs.availability_for(feature), LabAvailability::NotRequired);
    }
}

#[test]
fn protocol_6_without_recorder_fix() {
    let helps = BTreeMap::from([("meetings", Some("hex meetings stop --id <id>".into()))]);
    let reported = BTreeMap::from([("meetings".into(), true), ("meeting_stop_id".into(), true)]);
    assert!(supports_protocol(&json!(6)));
    let live = HexEngine::capabilities_from_help(&helps, &reported);
    assert_eq!(live[&Feature::RecordStop], Support::Supported);
    assert_eq!(
        live.get(&Feature::RecorderScopedStop),
        Some(&Support::Unknown),
        "protocol, advertised capabilities and help are not source provenance"
    );

    let caps = native_capabilities(Some(BEFORE_RECORDER_FIX));
    assert_eq!(caps[&Feature::RecorderScopedStop], Support::Unsupported);
    assert_eq!(caps[&Feature::LifecycleEvents], Support::Supported);
}

#[test]
fn raw_control_reads_replies_up_to_the_callers_limit() {
    use std::{io::Read as _, net::TcpListener};
    // A 2 MiB reply: over the engine's 1 MiB limit, under the probe's 4 MiB.
    let body = json!({"status": "ok", "pad": "x".repeat(2 * 1024 * 1024)}).to_string();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !(request.windows(4).any(|w| w == b"\r\n\r\n") && request.ends_with(b"}")) {
                let n = socket.read(&mut buffer).unwrap();
                assert!(n > 0, "request closed early");
                request.extend_from_slice(&buffer[..n]);
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            // The over-limit read stops early, so its writes may fail.
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(body.as_bytes());
        }
    });
    let d = Discovery {
        port,
        token: "synthetic".into(),
    };
    let request = || json!({"command": "list"});
    let timeout = Duration::from_secs(10);
    assert_eq!(
        raw_control(&d, request(), timeout, LIMIT),
        Err("control failed")
    );
    let reply = raw_control(&d, request(), timeout, 4 * 1024 * 1024).unwrap();
    assert_eq!(reply["status"], "ok");
    server.join().unwrap();
}

#[test]
fn capture_list_reads_only_bundle_paths() {
    let reply = json!({"version": PROTOCOL, "status": "scrawl-captures", "captures": [
        {"id": "a.scrawl", "bundle": "/synthetic/a.scrawl", "created_at_ms": 1,
         "transcript": "synthetic words", "note": "synthetic note", "window_title": "synthetic"},
        {"id": "b.hexannotation", "bundle": "/synthetic/b.hexannotation"}]});
    assert_eq!(
        bundles_from_list(reply).unwrap(),
        [
            PathBuf::from("/synthetic/a.scrawl"),
            PathBuf::from("/synthetic/b.hexannotation"),
        ]
    );
    for bad in [
        json!({"status": "done"}),
        json!({"status": "scrawl-captures"}),
        json!({"status": "scrawl-captures", "captures": [{"id": "x"}]}),
    ] {
        assert!(bundles_from_list(bad).is_err());
    }
}

#[test]
fn check_control_error_validates_protocol_before_code() {
    for reply in [
        json!({"version": 7, "status": "error", "code": "not-running", "app_version": "9.9.9-synthetic"}),
        json!({"status": "error", "code": "not-running", "app_version": "9.9.9-synthetic"}),
        json!({"version": 4, "status": "error", "code": "not-running", "app_version": "0.0.0-dev-1705"}),
    ] {
        let Err(HexError::Unsupported(detail)) = check_control_error(&reply) else {
            panic!("unreviewed error envelope must be rejected as Unsupported: {reply}");
        };
        assert_eq!(detail.reason, CompatibilityReason::ResponseVersion);
        let serialized = json!(detail);
        assert!(serialized["app_version"].is_null());
        assert_eq!(serialized["reported_protocol"], reply["version"]);
    }
    let valid = json!({"version": PROTOCOL, "status": "error", "code": "not-running"});
    assert_eq!(check_control_error(&valid), Err(HexError::HexNotRunning));
}

#[test]
fn stop_and_error_envelopes_preserve_recovery_and_protocol_gate() {
    const CHILD: &str = "SIDENOTE_HEX_REPLY_TEST";
    if std::env::var_os(CHILD).is_none() {
        let thread = std::thread::current();
        let test_name = thread.name().expect("test thread name");
        let root = tempfile::tempdir().unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test_name])
            .env(CHILD, "1")
            .env("SIDENOTE_DATA_DIR", root.path());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        assert!(command.status().unwrap().success());
        return;
    }

    use std::net::TcpListener;
    let idle_status = json!({
        "version": PROTOCOL,
        "status": "status",
        "app_version": "fixture",
        "meeting": {"state": "idle"},
        "capture": {"state": "idle"},
        "model": {}
    });
    let recording_status = json!({
        "version": PROTOCOL,
        "status": "status",
        "app_version": "fixture",
        "meeting": {"state": "recording", "id": "100-1"},
        "capture": {"state": "idle"},
        "model": {}
    });
    let unreviewed_not_running = json!({
        "version": 7,
        "status": "error",
        "code": "not-running",
        "app_version": "0.0.0-dev-9999"
    });
    let ambiguous_stop_replies = [
        json!({"version": 7, "status": "done", "changed": true}),
        json!({"version": 7, "status": "error", "code": "not-running"}),
        json!({"version": PROTOCOL, "status": "done"}),
        json!({"version": PROTOCOL, "status": "done", "changed": "true"}),
    ];
    let v6_stop_refusals = [
        ("unsupported", CompatibilityReason::ServerUnsupported),
        ("unknown-command", CompatibilityReason::ServerUnknownCommand),
        (
            "version-mismatch",
            CompatibilityReason::ServerVersionMismatch,
        ),
    ];
    let legacy_ambiguous_replies = [
        json!({"version": PROTOCOL, "status": "done"}),
        json!({"version": PROTOCOL, "status": "done", "changed": "true"}),
    ];
    let mut planned = vec![
        unreviewed_not_running.clone(),
        unreviewed_not_running.clone(),
    ];
    for reply in &ambiguous_stop_replies {
        planned.push(reply.clone());
        planned.push(idle_status.clone());
    }
    for (code, _) in &v6_stop_refusals {
        planned.push(json!({"version": PROTOCOL, "status": "error", "code": code}));
    }
    for reply in &legacy_ambiguous_replies {
        planned.push(recording_status.clone());
        planned.push(reply.clone());
        planned.push(idle_status.clone());
    }
    planned.push(recording_status.clone());
    planned.push(json!({"version": PROTOCOL, "status": "done", "changed": true}));
    planned.push(recording_status);
    planned.push(json!({"version": PROTOCOL, "status": "done", "changed": false}));
    planned.push(unreviewed_not_running);

    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    fs::write(
        crate::test_home().join("local-api.json"),
        json!({"port": server.local_addr().unwrap().port(), "token": "synthetic"}).to_string(),
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let mut commands = Vec::with_capacity(planned.len());
        for reply in planned {
            let (stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut first_line = String::new();
            reader.read_line(&mut first_line).unwrap();
            let mut length = None;
            loop {
                let mut header = String::new();
                assert_ne!(reader.read_line(&mut header).unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                if let Some((key, value)) = header.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut body = vec![0; length.unwrap()];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            commands.push(request["command"].as_str().unwrap().to_owned());
            let body = reply.to_string();
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        commands
    });

    let engine = HexEngine::new();
    let Err(HexError::Unsupported(detail)) = engine.status() else {
        panic!("protocol 7 error envelope must not become HexNotRunning");
    };
    assert_eq!(detail.reason, CompatibilityReason::ResponseVersion);
    assert_eq!(json!(detail)["reported_protocol"], 7);
    assert!(json!(detail)["app_version"].is_null());

    let Err(HexError::Unsupported(listener_detail)) = listener_status() else {
        panic!("protocol 7 error envelope must not become HexNotRunning in listener");
    };
    assert_eq!(listener_detail.reason, CompatibilityReason::ResponseVersion);

    let scoped_caps = Capabilities::from([
        (Feature::RecordStop, Support::Supported),
        (Feature::RecorderScopedStop, Support::Supported),
    ]);
    for reply in &ambiguous_stop_replies {
        let (_, result) = engine.record_stop("100-1", &scoped_caps);
        assert!(
            matches!(
                result,
                Err(HexError::Failed {
                    code: Some(ref code),
                    ..
                }) if code == "stop-unconfirmed"
            ),
            "ambiguous post-dispatch Stop reply must stay stop-unconfirmed for {reply}: {result:?}"
        );
        let recovered = engine.status().expect("status reconciles pending Stop");
        assert_eq!(recovered.meeting_state, "idle");
    }

    for (code, expected_reason) in &v6_stop_refusals {
        let (_, result) = engine.record_stop("100-1", &scoped_caps);
        let Err(HexError::Unsupported(detail)) = result else {
            panic!("version 6 refusal {code} must stay Unsupported: {result:?}");
        };
        assert_eq!(detail.reason, *expected_reason);
    }

    let legacy_caps = Capabilities::from([(Feature::RecordStop, Support::Supported)]);
    for reply in &legacy_ambiguous_replies {
        let (_, result) = engine.record_stop("100-1", &legacy_caps);
        assert!(
            matches!(
                result,
                Err(HexError::Failed {
                    code: Some(ref code),
                    ..
                }) if code == "stop-unconfirmed"
            ),
            "ambiguous legacy Stop reply must stay stop-unconfirmed for {reply}: {result:?}"
        );
        let recovered = engine.status().expect("status reconciles legacy Stop");
        assert_eq!(recovered.meeting_state, "idle");
    }

    let (_, legacy_ok) = engine.record_stop("100-1", &legacy_caps);
    assert!(
        legacy_ok.is_ok(),
        "legacy Stop with changed: true must succeed: {legacy_ok:?}"
    );
    let (_, legacy_unchanged) = engine.record_stop("100-1", &legacy_caps);
    assert!(matches!(
        legacy_unchanged,
        Err(HexError::Failed {
            code: Some(ref code),
            ..
        }) if code == "not-recording"
    ));

    let (_, preflight_err) = engine.record_stop("100-1", &legacy_caps);
    assert!(matches!(
        preflight_err,
        Err(HexError::Failed {
            code: Some(ref code),
            ..
        }) if code == "stop-unconfirmed"
    ));

    let commands = worker.join().unwrap();
    let mut expected = vec!["status", "status"];
    for _ in &ambiguous_stop_replies {
        expected.extend(["meeting-stop", "status"]);
    }
    expected.extend(std::iter::repeat_n("meeting-stop", v6_stop_refusals.len()));
    for _ in &legacy_ambiguous_replies {
        expected.extend(["status", "meeting-stop", "status"]);
    }
    expected.extend(["status", "meeting-stop"]);
    expected.extend(["status", "meeting-stop"]);
    expected.push("status");
    assert_eq!(commands, expected);

    assert!(matches!(engine.status(), Err(HexError::HexNotRunning)));
}
