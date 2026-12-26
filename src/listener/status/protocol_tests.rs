use super::{MeetingSignal, Transitions};
use crate::hex_engine::{
    CompatibilityReason, Feature, HexEngine, HexError, PROTOCOL, Support, listener_status,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Command,
    thread,
    time::Duration,
};

#[test]
fn ui_and_listener_status_require_protocol_6() {
    const CHILD: &str = "SIDENOTE_HEX_PROTOCOL_TEST";
    if std::env::var_os(CHILD).is_none() {
        let root = tempfile::tempdir().unwrap();
        let thread = std::thread::current();
        let test = thread.name().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", test])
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

    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    fs::write(
        crate::test_home().join("local-api.json"),
        json!({"port":server.local_addr().unwrap().port(),"token":"synthetic"}).to_string(),
    )
    .unwrap();
    let worker = thread::spawn(move || {
        for (version, meeting, capture, preparing) in [
            (PROTOCOL, "idle", "idle", None),
            (4, "idle", "idle", None),
            (7, "idle", "idle", None),
            (PROTOCOL, "recording", "recording", None),
            (7, "idle", "idle", None),
            (PROTOCOL, "idle", "idle", None),
            (PROTOCOL, "idle", "idle", Some("synthetic")),
        ] {
            let (stream, _) = server.accept().unwrap();
            serve_status(
                stream,
                json!({
                    "version":version, "status":"status",
                    "app_version":if version == PROTOCOL {"test"} else {"0.0.0-dev-1705"},
                    "capture":{"state":capture},
                    "meeting":{"state":meeting},
                    "model":{"preparing":preparing}
                }),
            );
        }
        for reply in [
            Value::Null,
            json!({"status":"error","code":"unknown-command","version":PROTOCOL}),
            json!({"status":"error","code":"unsupported","version":PROTOCOL}),
            json!({"status":"error","code":"version-mismatch","version":PROTOCOL,
                "app_version":"9.8.7-synthetic-marker","message":"synthetic-marker",
                "settings":{"token":"synthetic-marker"},"meeting":{"title":"synthetic-marker"}}),
            json!({"version":PROTOCOL,"status":"status","app_version":"0.0.0-dev-1770","model":{},"capabilities":{"meetings":false}}),
        ] {
            serve_status(server.accept().unwrap().0, reply);
        }
        for _ in 0..2 {
            let idle = json!({"version":PROTOCOL,"status":"status","meeting":{"state":"idle"}});
            serve_status(server.accept().unwrap().0, idle);
        }
    });

    let engine = HexEngine::new();
    assert_eq!(
        engine
            .status()
            .expect("current protocol should work")
            .protocol,
        PROTOCOL
    );
    for (protocol, build) in [(4, "0.0.0-dev-1705"), (7, "unknown")] {
        let Err(HexError::Unsupported(detail)) = engine.status() else {
            panic!("unexpected success for protocol {protocol}");
        };
        assert_eq!(detail.reason, CompatibilityReason::ResponseVersion);
        let message = detail.message();
        assert!(message.contains(&format!("Sidenote supports protocol {PROTOCOL}")));
        assert!(message.contains(&format!("reported protocol {protocol}")));
        assert!(message.contains(&format!("Hex build {build}")));
    }
    let mut transitions = Transitions::default();
    let (recording, signal) = transitions
        .accept_status(listener_status().unwrap())
        .unwrap();
    assert_eq!(signal, Some(MeetingSignal::Started));
    assert_eq!(recording["can_process"], false);

    let unknown = listener_status().unwrap();
    assert_eq!(unknown["protocol"], 7);
    assert_eq!(unknown["can_process"], false);
    assert!(transitions.accept_status(unknown).is_none());

    let (idle, signal) = transitions
        .accept_status(listener_status().unwrap())
        .unwrap();
    assert_eq!(signal, Some(MeetingSignal::Stopped));
    assert_eq!(idle["can_process"], true);

    let preparing = listener_status().unwrap();
    assert_eq!(preparing["can_process"], false);
    use CompatibilityReason::*;
    for (reason, protocol) in [
        (Http404, None),
        (ServerUnknownCommand, Some(PROTOCOL)),
        (ServerUnsupported, Some(PROTOCOL)),
        (ServerVersionMismatch, Some(PROTOCOL)),
    ] {
        let Err(error) = engine.status() else {
            panic!("status must refuse");
        };
        assert!(!error.to_string().contains("synthetic-marker"));
        let HexError::Unsupported(detail) = error else {
            panic!("expected {reason:?}")
        };
        assert_eq!(detail.reason, reason);
        assert_eq!(json!(detail)["reported_protocol"], json!(protocol));
        assert!(!json!(detail).to_string().contains("synthetic-marker"));
        if reason == ServerVersionMismatch {
            assert!(detail.message().contains("Hex build unknown"));
        }
    }
    let caps = engine.capabilities().unwrap();
    assert_eq!(caps[&Feature::RecordStart], Support::Unsupported);
    assert_eq!(caps[&Feature::SettingsGet], Support::Unknown);
    crate::core::assert_delete_refusal_log_with_idle_fixture();
    worker.join().unwrap();
}

fn serve_status(stream: TcpStream, reply: Value) {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut stream = BufReader::new(stream);
    let mut first_line = String::new();
    stream.read_line(&mut first_line).unwrap();
    assert_eq!(first_line, "POST /control HTTP/1.1\r\n");
    let mut length = None;
    loop {
        let mut header = String::new();
        assert_ne!(stream.read_line(&mut header).unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        if let Some(value) = header.strip_prefix("Content-Length: ") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    stream.read_exact(&mut body).unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(request, json!({"version":PROTOCOL,"command":"status"}));
    if reply.is_null() {
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        return;
    }
    let reply = reply.to_string();
    write!(
        stream.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )
    .unwrap();
}
