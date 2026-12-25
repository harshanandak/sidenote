use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
};

const TOKEN: &[u8] = b"synthetic-speech-host-test-value";
const REPLY: &str = r#"{"api":1,"asr":{"languages":[],"models":[],"reason":null,"runtime_version":"1.28.2","state":"ready"},"limits":{"max_piece_bytes":10000000},"role":"server","speech_jobs":false}"#;
const WAIT: Duration = Duration::from_secs(3);

fn contains_token(bytes: &[u8]) -> bool {
    bytes.windows(TOKEN.len()).any(|window| window == TOKEN)
}

fn fake_probe(host: &Host, status: u16, body: &str) -> Option<Status> {
    fake_response(host, status, body, "")
}
fn fake_response(host: &Host, status: u16, body: &str, extra: &str) -> Option<Status> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    thread::scope(|scope| {
        let server = scope.spawn(move || {
            let start = Instant::now();
            let (mut socket, _) = loop {
                match listener.accept() {
                    Ok(connection) => break connection,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock && start.elapsed() < WAIT => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    _ => panic!("Fake host did not accept a probe"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket.set_read_timeout(Some(WAIT)).unwrap();
            socket.set_write_timeout(Some(WAIT)).unwrap();
            let mut input = BufReader::new(&mut socket);
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /v1/host HTTP/"));
            let mut authorization = 0;
            let mut right_host = false;
            loop {
                line.clear();
                assert!(input.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.trim_end().split_once(": ").unwrap();
                if name.eq_ignore_ascii_case("authorization") {
                    assert!(
                        value
                            .strip_prefix("Bearer ")
                            .is_some_and(|v| v.as_bytes() == TOKEN)
                    );
                    authorization += 1;
                }
                if name.eq_ignore_ascii_case("host") {
                    right_host = value == address.to_string();
                }
                assert!(!name.eq_ignore_ascii_case("origin"));
            }
            assert!(right_host && authorization == 1);
            write!(
                socket,
                "HTTP/1.1 {status} Fake\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let loopback = Host {
            endpoint: url::Url::parse(&format!("http://{address}/v1/host")).unwrap(),
            token: host.token.clone(),
            upload_since: None,
        };
        let result = loopback.probe();
        server.join().unwrap();
        result
    })
}

fn consented(path: &Path) -> Host {
    Host::save_and_consent(path, "https://host.example", TOKEN).unwrap()
}

#[test]
fn rejects_http_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host.dpapi");
    let result = Host::save_and_consent(&path, "http://localhost", TOKEN);
    assert_eq!(
        result.err().as_deref(),
        Some("The speech host URL must use HTTPS.")
    );
    assert!(!path.exists());
}

#[test]
fn host_record_protects_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host.dpapi");
    consented(&path);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(
        !contains_token(&fs::read(&path).unwrap()),
        "protected file contained plaintext"
    );
    let loaded = Host::load(&path).unwrap().unwrap();
    assert_eq!(loaded.recipient(), "https://host.example");
    assert!(loaded.token.as_slice() == TOKEN);
}

#[test]
fn does_not_follow_redirect() {
    let dir = tempfile::tempdir().unwrap();
    let other = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    other.set_nonblocking(true).unwrap();
    let location = format!(
        "Location: http://{}/elsewhere\r\n",
        other.local_addr().unwrap()
    );
    let host = consented(&dir.path().join("host.dpapi"));
    assert!(fake_response(&host, 302, "", &location).is_none());
    assert!(matches!(other.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
}

#[test]
fn needs_download_runtime_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let host = consented(&dir.path().join("host.dpapi"));
    let reply = r#"{"api":1,"role":"server","asr":{"state":"needs-download","reason":"runtime-needs-download","loaded":false,"runtime_version":null,"languages":[],"models":[]}}"#;
    assert_eq!(fake_probe(&host, 200, reply), Some(Status::Unavailable));
}

#[test]
fn ready_status_says_only_what_the_host_reported() {
    let dir = tempfile::tempdir().unwrap();
    let host = consented(&dir.path().join("host.dpapi"));
    for (state, extra, expected) in [
        ("ready", "", Status::Ready),
        ("ready", r#","loaded":false"#, Status::Ready),
        ("ready", r#","loaded":true"#, Status::Loaded),
        (
            "ready",
            r#","loaded":true,"language_detection_model":true"#,
            Status::Loaded,
        ),
        (
            "ready",
            r#","loaded":false,"language_detection_model":false"#,
            Status::NoLanguageModel,
        ),
        (
            "unavailable",
            r#","language_detection_model":false"#,
            Status::Unavailable,
        ),
    ] {
        let reply = format!(r#"{{"api":1,"role":"server","asr":{{"state":"{state}"{extra}}}}}"#);
        assert_eq!(fake_probe(&host, 200, &reply), Some(expected), "{reply}");
    }
}

#[test]
fn rejects_unknown_runtime_state() {
    let dir = tempfile::tempdir().unwrap();
    let host = consented(&dir.path().join("host.dpapi"));
    let reply = r#"{"api":1,"role":"server","asr":{"state":"loading"}}"#;
    assert!(fake_probe(&host, 200, reply).is_none());
}

#[test]
fn denied_credentials_are_reported() {
    for status in [401, 403] {
        observe(vec![(status, ""), (status, "")], &[Status::Rejected]);
    }
}

fn observe(responses: Vec<(u16, &'static str)>, expected: &[Status]) {
    let dir = tempfile::tempdir().unwrap();
    let host = consented(&dir.path().join("host.dpapi"));
    let mut responses = responses.into_iter();
    let monitor = Monitor::start(
        Duration::from_millis(10),
        move || {
            responses
                .next()
                .and_then(|(status, reply)| fake_probe(&host, status, reply))
        },
        || {},
    )
    .unwrap();
    for state in expected {
        assert_eq!(monitor.updates.recv_timeout(WAIT), Ok(*state));
    }
}

#[test]
fn first_miss_is_amber() {
    observe(vec![(503, "")], &[Status::Amber]);
}

#[test]
fn second_miss_is_away() {
    observe(vec![(503, ""), (200, "{}")], &[Status::Amber, Status::Away]);
}

#[test]
fn ready_after_recovery() {
    observe(
        vec![(503, ""), (200, "{}"), (200, REPLY)],
        &[Status::Amber, Status::Away, Status::Ready],
    );
}

#[test]
fn clearing_stops_probes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host.dpapi");
    let host = consented(&path);
    let (alive, stopped) = mpsc::channel::<()>();
    let mut monitor = Some(
        Monitor::start(
            INTERVAL,
            move || fake_probe(&host, 200, REPLY),
            move || {
                let _keep_until_worker_exits = &alive;
            },
        )
        .unwrap(),
    );
    assert_eq!(
        monitor.as_ref().unwrap().updates.recv_timeout(WAIT),
        Ok(Status::Ready)
    );
    clear(&path, &mut monitor).unwrap();
    assert_eq!(
        stopped.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(Host::load(&path).unwrap().is_none());
}
