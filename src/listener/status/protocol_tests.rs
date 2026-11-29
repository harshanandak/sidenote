use super::{MeetingSignal, Transitions};
use crate::hex_engine::{HexEngine, HexError, listener_status};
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
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "listener::status::protocol_tests::ui_and_listener_status_require_protocol_6",
            ])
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
            (6, "idle", "idle", None),
            (4, "idle", "idle", None),
            (7, "idle", "idle", None),
            (6, "recording", "recording", None),
            (7, "idle", "idle", None),
            (6, "idle", "idle", None),
            (6, "idle", "idle", Some("synthetic")),
        ] {
            let (stream, _) = server.accept().unwrap();
            serve_status(
                stream,
                json!({
                    "version":version, "status":"status", "app_version":"test",
                    "capture":{"state":capture},
                    "meeting":{"state":meeting},
                    "model":{"preparing":preparing}
                }),
            );
        }
    });

    let engine = HexEngine::new();
    assert_eq!(engine.status().expect("protocol 6 should work").protocol, 6);
    for _ in 0..2 {
        assert!(matches!(engine.status(), Err(HexError::Unsupported)));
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
    assert_eq!(request, json!({"version":6,"command":"status"}));
    let reply = reply.to_string();
    write!(
        stream.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )
    .unwrap();
}
