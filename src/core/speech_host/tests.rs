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

fn accept(listener: TcpListener) -> std::net::TcpStream {
    let start = Instant::now();
    let (socket, _) = loop {
        match listener.accept() {
            Ok(connection) => break connection,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && start.elapsed() < WAIT => {
                thread::sleep(Duration::from_millis(1));
            }
            _ => panic!("Fake host did not accept a request"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    socket.set_write_timeout(Some(WAIT)).unwrap();
    socket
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
            let mut socket = accept(listener);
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

#[cfg(windows)]
mod put {
    use super::*;
    use std::io::Read;

    #[test]
    fn short_writes_resume_at_the_first_unwritten_byte_across_chunks() {
        let body: Vec<_> = (0..UPLOAD_CHUNK + 17).map(|i| (i % 251) as u8).collect();
        let mut script = [
            (UPLOAD_CHUNK, 13),
            (UPLOAD_CHUNK - 13, 7),
            (UPLOAD_CHUNK - 20, UPLOAD_CHUNK - 20),
            (17, 5),
            (12, 12),
        ]
        .into_iter();
        let mut accepted = Vec::new();
        let result = write_upload(
            &body,
            10_000,
            request_timeout(105_000, &|| 0),
            |chunk, ms| {
                let (offered, written) = script.next().unwrap();
                assert_eq!(ms, 10_000);
                assert_eq!(chunk.len(), offered);
                accepted.extend_from_slice(&chunk[..written]);
                Some(written)
            },
        );
        assert_eq!(result, Some(()));
        assert_eq!(script.next(), None);
        assert_eq!(accepted, body);
    }

    #[test]
    fn zero_progress_fails_without_another_write() {
        let mut writes = [1, 0].into_iter();
        let result = write_upload(b"abc", 10_000, request_timeout(105_000, &|| 0), |_, _| {
            Some(writes.next().unwrap())
        });
        assert_eq!(result, None);
        assert_eq!(writes.next(), None);
    }

    #[test]
    fn short_write_retries_use_only_the_remaining_budget() {
        let now = std::cell::Cell::new(0);
        let mut attempts = Vec::new();
        let result = write_upload(
            b"abc",
            10_000,
            request_timeout(1500, &|| now.get()),
            |chunk, ms| {
                attempts.push((chunk[0], ms));
                now.set(now.get() + 750);
                Some(1)
            },
        );
        assert_eq!(result, None);
        assert_eq!(attempts, [(b'a', 1500), (b'b', 750)]);
    }

    fn upload(
        body: &[u8],
        stall_ms: i64,
        budget_ms: i64,
        moving: bool,
    ) -> (Option<u32>, Duration, UploadTiming) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        thread::scope(|scope| {
            let (done, stop) = mpsc::channel();
            let peer = scope.spawn(move || {
                let mut input = BufReader::new(accept(listener));
                let accepted = Instant::now();
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert!(line.starts_with("PUT / HTTP/"));
                let mut length = None;
                loop {
                    line.clear();
                    assert!(input.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    assert!(!name.eq_ignore_ascii_case("transfer-encoding"));
                    if name.eq_ignore_ascii_case("content-length") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                assert_eq!(length, Some(body.len()));
                if !moving {
                    input.read_exact(&mut [0; 1]).unwrap();
                    let first_byte = Instant::now();
                    let stopped = stop.recv_timeout(Duration::from_secs(8));
                    return Some((accepted, first_byte, stopped));
                }
                let mut buffer = [0; 64 * 1024];
                for expected in body.chunks(buffer.len()) {
                    let bytes = &mut buffer[..expected.len()];
                    input.read_exact(bytes).unwrap();
                    assert!(bytes == expected);
                    thread::sleep(Duration::from_millis(25));
                }
                input
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
                None
            });
            let mut timing = UploadTiming::default();
            let start = Instant::now();
            let call = Request {
                method: "PUT",
                path: "/",
                headers: "",
                body,
                deadline: Some(Deadline::new(budget_ms, 0, start)),
            };
            let status = request_with_upload_limit(
                &url,
                TOKEN,
                call,
                &|| start.elapsed().as_millis() as i64,
                stall_ms,
                (!moving).then_some(&mut timing),
                |_, _| true,
            );
            let elapsed = start.elapsed();
            let _ = done.send(());
            if let Some((accepted, first_byte, stopped)) = peer.join().unwrap() {
                timing.accepted = Some(accepted.duration_since(start));
                timing.first_body_byte = Some(first_byte.duration_since(start));
                stopped.unwrap_or_else(|err| {
                    panic!("peer wait failed ({err}), returned at {elapsed:?}, {timing:?}")
                });
            }
            (status, elapsed, timing)
        })
    }

    #[test]
    fn stalled_writer_stops_before_total_budget() {
        for sample in 1..=2 {
            let (status, elapsed, timing) = upload(&vec![0; 32 * 1024 * 1024], 1500, 15_000, false);
            let _ = writeln!(
                std::io::stderr(),
                "stalled_writer_stops_before_total_budget sample={sample} returned at {elapsed:?}, {timing:?}"
            );
            assert_eq!(status, None, "returned at {elapsed:?}, {timing:?}");
            assert!(
                (Duration::from_millis(1200)..Duration::from_secs(5)).contains(&elapsed),
                "returned at {elapsed:?}, {timing:?}"
            );
        }
    }

    #[test]
    fn earlier_deadline_bounds_a_stalled_write() {
        let (status, elapsed, timing) = upload(&vec![0; 32 * 1024 * 1024], 10_000, 1500, false);
        assert_eq!(status, None, "returned at {elapsed:?}, {timing:?}");
        assert!(
            (Duration::from_millis(1200)..Duration::from_secs(5)).contains(&elapsed),
            "returned at {elapsed:?}, {timing:?}"
        );
    }

    #[test]
    fn moving_upload_outlasts_stall_limit_and_preserves_every_byte() {
        let body: Vec<_> = (0..=250u8).cycle().take(8 * 1024 * 1024 + 17).collect();
        let (status, elapsed, _) = upload(&body, 1500, 20_000, true);
        assert_eq!(status, Some(201));
        assert!(elapsed > Duration::from_millis(1500));
    }

    fn put(url: &url::Url, body: &[u8], stall_ms: i64) -> (Option<u32>, Duration, UploadTiming) {
        let mut timing = UploadTiming::default();
        let start = Instant::now();
        let call = Request {
            method: "PUT",
            path: "/",
            headers: "",
            body,
            deadline: Some(Deadline::new(15_000, 0, start)),
        };
        let status = request_with_upload_limit(
            url,
            TOKEN,
            call,
            &|| start.elapsed().as_millis() as i64,
            stall_ms,
            Some(&mut timing),
            |_, _| true,
        );
        (status, start.elapsed(), timing)
    }

    /// The peer keeps its socket open, since closing it would end the upload for another reason.
    #[test]
    fn late_stall_stops_at_the_limit_after_the_last_progress() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        thread::scope(|scope| {
            let (done, stop) = mpsc::channel::<()>();
            scope.spawn(move || {
                let mut socket = accept(listener);
                let accepted = Instant::now();
                let mut buffer = [0; 64 * 1024];
                while accepted.elapsed() < Duration::from_secs(2) {
                    assert!(socket.read(&mut buffer).unwrap() > 0);
                    thread::sleep(Duration::from_millis(25));
                }
                let _ = stop.recv_timeout(Duration::from_secs(20));
            });
            let (status, elapsed, timing) = put(&url, &vec![0; 32 * 1024 * 1024], 1500);
            drop(done);
            assert_eq!(status, None, "returned at {elapsed:?}, {timing:?}");
            let last = Duration::from_millis(timing.last_progress_ms.unwrap() as u64);
            assert!(
                last >= Duration::from_millis(1500),
                "returned at {elapsed:?}, {timing:?}"
            );
            assert!(
                (Duration::from_millis(1200)..Duration::from_secs(5)).contains(&(elapsed - last)),
                "returned at {elapsed:?}, {timing:?}"
            );
            assert_eq!(timing.closings.load(Ordering::SeqCst), 1);
        });
    }

    /// No send ever starts, so only the context option can bring HANDLE_CLOSING back.
    #[test]
    fn request_that_fails_at_once_still_reaches_handle_closing() {
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let closings = Arc::new(AtomicUsize::new(0));
            // SAFETY: the handles drop in reverse order and no buffer is given to WinHTTP.
            unsafe {
                let session = Handle::new(WinHttpOpen(
                    w!("Sidenote"),
                    WINHTTP_ACCESS_TYPE_NO_PROXY,
                    ptr::null(),
                    ptr::null(),
                    WINHTTP_FLAG_ASYNC,
                ))
                .unwrap();
                let connection =
                    Handle::new(WinHttpConnect(session.0.as_ptr(), w!("127.0.0.1"), 9, 0)).unwrap();
                let handle = Handle::new(WinHttpOpenRequest(
                    connection.0.as_ptr(),
                    w!("PUT"),
                    w!("/"),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    0,
                ))
                .unwrap();
                let exchange = Exchange {
                    closings: closings.clone(),
                    ..Exchange::default()
                };
                let request = AsyncRequest::new(handle, exchange).unwrap();
                let sent = request.run(WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE, 100, |_| 0);
                assert_eq!(sent, None);
                drop(request);
            }
            done.send(closings.load(Ordering::SeqCst)).unwrap();
        });
        assert_eq!(finished.recv_timeout(Duration::from_secs(10)), Ok(1));
    }

    /// Nothing accepts: Windows connects from the backlog, then its buffers fill and writes stall.
    #[test]
    fn repeated_cancels_each_reach_handle_closing() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let body = vec![0u8; 32 * 1024 * 1024];
        for sample in 1..=20 {
            let (status, elapsed, timing) = put(&url, &body, 100);
            let context = format!("sample={sample} returned at {elapsed:?}, {timing:?}");
            assert_eq!(status, None, "{context}");
            let waited = timing.last_write_end_ms.unwrap() - timing.last_write_start_ms.unwrap();
            assert!(waited >= 80, "write did not stall: {context}");
            assert!(elapsed < Duration::from_secs(5), "{context}");
            assert_eq!(timing.closings.load(Ordering::SeqCst), 1, "{context}");
        }
    }
}
