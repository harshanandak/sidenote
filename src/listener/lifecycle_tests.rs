use super::*;
use std::{net::TcpListener, thread, time::Instant};

const LIFECYCLE: &str = "/meetings/events?events=lifecycle";
const FINISHED: &str = "/meetings/events";
const WAIT: Duration = Duration::from_secs(3);

enum Reply<'a> {
    Status(u16),
    Chunked(&'a [&'a str]),
    Disconnect(&'a str),
    Stall,
}

fn http_error(result: Result<(), Problem>, status: u16) -> bool {
    matches!(result, Err(Problem::Http(code)) if code == status)
}

struct Fake {
    config: Discovery,
    server: thread::JoinHandle<(TcpListener, Vec<String>)>,
}

impl Fake {
    fn start(replies: Vec<Reply<'static>>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let config = Discovery {
            port: listener.local_addr().unwrap().port(),
            token: "fixture".into(),
        };
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let deadline = Instant::now() + WAIT;
                let (socket, _) = loop {
                    match listener.accept() {
                        Ok(accepted) => break accepted,
                        Err(error)
                            if error.kind() == io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("waiting for an SSE request: {error}"),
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
                assert!(headers.contains("\r\nAuthorization: Bearer fixture\r\n"));
                requests.push(headers.split_whitespace().nth(1).unwrap().to_owned());
                let socket = stream.get_mut();
                match reply {
                    Reply::Status(status) => {
                        let response =
                            format!("HTTP/1.1 {status} Error\r\nContent-Length: 0\r\n\r\n");
                        socket.write_all(response.as_bytes()).unwrap();
                        assert_eq!(stream.read(&mut [0]).unwrap(), 0, "release rejected socket");
                    }
                    Reply::Chunked(chunks) => {
                        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
                        for chunk in chunks {
                            write!(socket, "{:x}\r\n{chunk}\r\n", chunk.len()).unwrap();
                        }
                        socket.write_all(b"0\r\n\r\n").unwrap();
                    }
                    Reply::Disconnect(body) => {
                        write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{body}"
                        )
                        .unwrap();
                    }
                    Reply::Stall => assert_eq!(stream.read(&mut [0]).unwrap(), 0),
                }
            }
            (listener, requests)
        });
        Self { config, server }
    }

    fn check_requests(self, expected: &[&str]) {
        let (listener, requests) = self.server.join().unwrap();
        assert_eq!(requests, expected);
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
    }
}

#[derive(Default)]
struct Observed {
    connected: usize,
    wakes: usize,
    catch_ups: usize,
    finished: Vec<String>,
}

impl Observed {
    fn listen(&mut self, fake: &Fake, timeout: Duration) -> Result<(), Problem> {
        listen_events(
            &fake.config,
            timeout,
            || false,
            || self.connected += 1,
            || self.wakes += 1,
            |id| self.finished.push(id.to_owned()),
            || self.catch_ups += 1,
        )
    }
}

#[test]
fn lifecycle_reuses_subscription() {
    let fake = Fake::start(vec![Reply::Chunked(&[
        ": keep-alive\n\ndata: {\"type\":\"meeting.st",
        "arting\"}\n\ndata: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n",
    ])]);
    let mut observed = Observed::default();
    assert!(observed.listen(&fake, WAIT).is_ok());
    fake.check_requests(&[LIFECYCLE]);
    assert_eq!((observed.connected, observed.wakes), (1, 2));
    assert_eq!(observed.finished, ["123-4"]);
}

#[test]
fn disabled_lifecycle_falls_back_once() {
    for status in [403, 400, 404] {
        let fake = Fake::start(vec![
            Reply::Status(status),
            Reply::Disconnect("data: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n"),
            Reply::Disconnect("data: {\"type\":\"meeting.starting\"}\n\n"),
        ]);
        let mut observed = Observed::default();
        assert!(observed.listen(&fake, WAIT).is_ok());
        assert!(observed.listen(&fake, WAIT).is_ok());
        fake.check_requests(&[LIFECYCLE, FINISHED, LIFECYCLE]);
        assert_eq!(observed.connected, 2);
        assert_eq!(observed.finished, ["123-4"]);
    }
    let fake = Fake::start(vec![Reply::Status(403), Reply::Status(404)]);
    let mut observed = Observed::default();
    assert!(http_error(observed.listen(&fake, WAIT), 404));
    fake.check_requests(&[LIFECYCLE, FINISHED]);
}

#[test]
fn disconnect_and_busy_keep_catch_up() {
    let fake = Fake::start(vec![Reply::Status(409), Reply::Disconnect("")]);
    let mut observed = Observed::default();
    assert!(http_error(observed.listen(&fake, WAIT), 409));
    assert_eq!(observed.catch_ups, 1);
    assert!(observed.listen(&fake, WAIT).is_ok());
    fake.check_requests(&[LIFECYCLE, LIFECYCLE]);
    assert_eq!(observed.connected, 1);
    assert_eq!(observed.catch_ups, 3);

    let fake = Fake::start(vec![Reply::Status(401)]);
    let mut observed = Observed::default();
    assert!(http_error(observed.listen(&fake, WAIT), 401));
    fake.check_requests(&[LIFECYCLE]);

    let fake = Fake::start(vec![Reply::Stall]);
    assert!(matches!(
        observed.listen(&fake, Duration::from_millis(200)),
        Err(Problem::Io(
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ))
    ));
    fake.check_requests(&[LIFECYCLE]);
    assert_eq!(observed.catch_ups, 0);
}

#[test]
fn only_finished_enters_completion_delivery() {
    let fake = Fake::start(vec![
        Reply::Disconnect(concat!(
            "data: {\"type\":\"meeting.starting\"}\n\n",
            "data: {\"type\":\"meeting.failed\"}\n\n",
            "data: {\"type\":\"meeting.transcribing\",\"id\":\"100-1\"}\n\n",
            "data: {\"type\":\"meeting.finished\",\"id\":null}\n\n",
            "data: {\"type\":\"meeting.finished\",\"id\":\"--\"}\n\n",
            "data: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n",
            "data: {\"type\":\"meeting.finished\",\"id\":\"123-4\"}\n\n",
            "data: {\"type\":\"meeting.finished\",\"id\":\"200-2\"}\n",
        )),
        Reply::Disconnect("data: {\"type\":\"meeting.finished\",\"id\":\"300-3\"\n\n"),
    ]);
    let mut observed = Observed::default();
    assert!(matches!(
        observed.listen(&fake, WAIT),
        Err(Problem::Io(io::ErrorKind::UnexpectedEof))
    ));
    assert!(matches!(observed.listen(&fake, WAIT), Err(Problem::Value)));
    fake.check_requests(&[LIFECYCLE, LIFECYCLE]);
    assert_eq!(observed.wakes, 7);
    assert_eq!(observed.finished, ["123-4", "123-4"]);
}
