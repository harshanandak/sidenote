use self::Reply::{Chunked, Disconnect, Reject, Stall, TruncatedStatus};
use super::*;
use io::ErrorKind::{InvalidData, TimedOut, UnexpectedEof, WouldBlock};
use std::{net::TcpListener, sync::OnceLock, thread};

const LIFECYCLE: &str = "/meetings/events?events=lifecycle";
const FINISHED: &str = "/meetings/events";
const WAIT: Duration = Duration::from_secs(3);
const STREAM: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n";

enum Reply {
    Reject(u16, &'static str),
    Chunked(&'static [&'static str]),
    Disconnect(&'static str),
    TruncatedStatus,
    Stall,
}
const DENIED: Reply = Reject(403, "");
const ABSENT: Reply = Reject(404, "");

#[derive(Default)]
struct Observed {
    recoveries: Vec<bool>,
    wakes: usize,
    finished: Vec<String>,
}

type Outcome = (Result<(), Problem>, Observed);
fn run<const N: usize>(paths: &[&str], replies: Vec<Reply>, waits: [Duration; N]) -> [Outcome; N] {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Discovery {
        port: listener.local_addr().unwrap().port(),
        token: "fixture".into(),
    };
    assert_eq!(paths.len(), replies.len());
    let client = thread::spawn(move || {
        waits.map(|timeout| {
            let mut seen = Observed::default();
            let result = listen_events(
                &config,
                timeout,
                || false,
                || seen.wakes += 1,
                |id| seen.finished.push(id.to_owned()),
                |connected| seen.recoveries.push(connected),
            );
            (result, seen)
        })
    });
    for (&path, reply) in paths.iter().zip(replies) {
        let (socket, _) = loop {
            match listener.accept() {
                Err(error) if error.kind() == WouldBlock => {
                    assert!(!client.is_finished(), "waiting for {path}");
                    thread::sleep(Duration::from_millis(5));
                }
                accepted => break accepted.unwrap(),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        socket.set_write_timeout(Some(WAIT)).unwrap();
        let mut stream = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(stream.read_line(&mut headers).unwrap(), 0);
        }
        assert_eq!(headers.split_whitespace().nth(1), Some(path));
        assert!(headers.contains("\r\nAuthorization: Bearer fixture\r\n"));
        let socket = stream.get_mut();
        match reply {
            Reject(status, body) => {
                let len = body.len();
                let wire =
                    format!("HTTP/1.1 {status} Error\r\nContent-Length: {len}\r\n\r\n{body}");
                socket.write_all(wire.as_bytes()).unwrap();
                assert_eq!(stream.read(&mut [0]).unwrap(), 0, "release rejected socket");
            }
            Chunked(chunks) => {
                write!(socket, "{STREAM}Transfer-Encoding: chunked\r\n\r\n").unwrap();
                for chunk in chunks {
                    write!(socket, "{:x}\r\n{chunk}\r\n", chunk.len()).unwrap();
                }
                socket.write_all(b"0\r\n\r\n").unwrap();
            }
            Disconnect(body) => write!(socket, "{STREAM}\r\n{body}").unwrap(),
            TruncatedStatus => socket.write_all(b"HTTP/1.1 400").unwrap(),
            Stall => assert_eq!(stream.read(&mut [0]).unwrap(), 0),
        }
    }
    let attempts = client.join().unwrap();
    assert!(matches!(listener.accept(), Err(error) if error.kind() == WouldBlock));
    attempts
}

#[test]
fn lifecycle_reuses_subscription() {
    let [(result, seen)] = run(
        &[LIFECYCLE],
        vec![Chunked(&[
            ": keep-alive\n\ndata: {\"type\":\"meeting.st",
            "arting\"}\n\ndata: {\"type\":\"meeting.finished\",\ndata: \"id\":\"123-4\"}\n\n",
        ])],
        [WAIT],
    );
    assert!(result.is_ok());
    assert_eq!(seen.recoveries, [true, false]);
    assert_eq!(seen.wakes, 2);
    assert_eq!(seen.finished, ["123-4"]);
}

#[test]
fn disabled_lifecycle_falls_back_once() {
    for reply in [DENIED, Reject(400, r#"{"code":"invalid-request"}"#), ABSENT] {
        let [(fallback, seen), (retry, retried)] = run(
            &[LIFECYCLE, FINISHED, LIFECYCLE],
            vec![
                reply,
                Disconnect("data: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n"),
                Disconnect("data: {\"type\":\"meeting.starting\"}\n\n"),
            ],
            [WAIT; 2],
        );
        assert!(fallback.is_ok() && retry.is_ok());
        assert_eq!(seen.recoveries, [true, false]);
        assert_eq!(retried.recoveries, [true, false]);
        assert_eq!(seen.finished, ["123-4"]);
    }
    let [(result, _)] = run(&[LIFECYCLE, FINISHED], vec![DENIED, ABSENT], [WAIT]);
    assert!(matches!(result, Err(Problem::Http(404))));
}

#[test]
fn generic_400_does_not_downgrade() {
    for reply in [Reject(400, ""), Reject(400, "{}"), TruncatedStatus] {
        let [(result, _)] = run(&[LIFECYCLE], vec![reply], [WAIT]);
        assert!(matches!(result, Err(Problem::Http(400) | Problem::Value)));
    }
}

#[test]
fn disconnect_and_busy_keep_catch_up() {
    let [(busy, held), (ok, link), (auth, denied), (stall, idle)] = run(
        &[LIFECYCLE; 4],
        vec![Reject(409, ""), Disconnect(""), Reject(401, ""), Stall],
        [WAIT, WAIT, WAIT, Duration::from_millis(200)],
    );
    assert!(matches!(busy, Err(Problem::Http(409))));
    assert!(ok.is_ok());
    assert_eq!(held.recoveries, [false]);
    assert_eq!(link.recoveries, [true, false]);
    assert!(matches!(auth, Err(Problem::Http(401))));
    assert!(matches!(stall, Err(Problem::Io(TimedOut | WouldBlock))));
    assert!(denied.recoveries.is_empty() && idle.recoveries.is_empty());
}

#[test]
fn oversized_sse_recovers_without_delivery() {
    static BODIES: OnceLock<[String; 2]> = OnceLock::new();
    let cap = MAX_SSE_FRAME as usize;
    for body in BODIES.get_or_init(|| ["data: x\n", "x"].map(|s| s.repeat(cap / s.len() + 1))) {
        let [(result, seen)] = run(&[LIFECYCLE], vec![Disconnect(body)], [WAIT]);
        assert!(matches!(result, Err(Problem::Io(InvalidData))));
        assert_eq!(seen.recoveries, [true, false]);
        assert!(seen.wakes == 0 && seen.finished.is_empty());
    }
}

#[test]
fn only_finished_enters_completion_delivery() {
    let [(truncated, seen), (malformed, rejected)] = run(
        &[LIFECYCLE; 2],
        vec![
            Disconnect(concat!(
                "data: {\"type\":\"meeting.starting\"}\n\n",
                "data: {\"type\":\"meeting.failed\"}\n\n",
                "data: {\"type\":\"meeting.transcribing\",\"id\":\"100-1\"}\n\n",
                "data: {\"type\":\"meeting.finished\",\"id\":null}\n\n",
                "data: {\"type\":\"meeting.finished\",\"id\":\"--\"}\n\n",
                "data: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n",
                "data: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n",
                "data: {\"type\":\"meeting.finished\",\"id\":\"200-2\"}\n",
            )),
            Disconnect("data: {\"type\":\"meeting.finished\",\"id\":\"3\ndata: 4\"}\n\n"),
        ],
        [WAIT; 2],
    );
    assert!(matches!(truncated, Err(Problem::Io(UnexpectedEof))));
    assert!(matches!(malformed, Err(Problem::Value)));
    assert_eq!((seen.wakes, rejected.wakes), (7, 0));
    assert_eq!(seen.finished, ["123-4", "123-4"]);
    assert!(rejected.finished.is_empty());
}
