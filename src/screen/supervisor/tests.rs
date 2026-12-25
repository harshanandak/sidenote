use super::*;
use crate::screen::{Destination, Selection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

struct ChannelReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct ChannelWriter {
    tx: Sender<Vec<u8>>,
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct FakeProcess {
    ended: Arc<AtomicBool>,
    stop_tx: Option<Sender<()>>,
}

impl Process for FakeProcess {
    fn end(&mut self) {
        self.ended.store(true, Ordering::SeqCst);
        self.stop_tx.take();
    }
}

impl Drop for FakeProcess {
    fn drop(&mut self) {
        self.end();
    }
}

struct Harness {
    sup: Supervisor,
    ended: Arc<AtomicBool>,
    requests: Incoming<ChannelReader>,
    replies: Outgoing<ChannelWriter>,
    reply_tx: Option<Sender<Vec<u8>>>,
}

fn harness(session: u64, limits: Limits) -> Harness {
    let (req_tx, req_rx) = mpsc::channel();
    let (rep_tx, rep_rx) = mpsc::channel();
    let (stop_tx, _stop_rx) = mpsc::channel();
    let ended = Arc::new(AtomicBool::new(false));
    let ended_child = Arc::clone(&ended);
    let slot = Arc::new(std::sync::Mutex::new(Some((req_tx, rep_rx, stop_tx))));
    let launch: Arc<Launch> = Arc::new(move || {
        let (req_tx, rep_rx, stop_tx) = slot
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| "already launched".to_owned())?;
        Ok(Link {
            input: Box::new(ChannelWriter { tx: req_tx }),
            output: Box::new(ChannelReader {
                rx: rep_rx,
                buf: Vec::new(),
                pos: 0,
            }),
            process: Box::new(FakeProcess {
                ended: Arc::clone(&ended_child),
                stop_tx: Some(stop_tx),
            }),
        })
    });
    let mut sup = Supervisor::with(launch, limits);
    assert!(sup.order(&Order::List(Session(session))));
    let requests = Incoming::new(
        ChannelReader {
            rx: req_rx,
            buf: Vec::new(),
            pos: 0,
        },
        Some(session),
    );
    let replies = Outgoing::new(ChannelWriter { tx: rep_tx.clone() }, session);
    Harness {
        sup,
        ended,
        requests,
        replies,
        reply_tx: Some(rep_tx),
    }
}

fn fast_limits() -> Limits {
    Limits {
        answer: Duration::from_millis(80),
        stop: Duration::from_millis(80),
    }
}

fn long_limits() -> Limits {
    Limits {
        answer: Duration::from_secs(2),
        stop: Duration::from_millis(100),
    }
}

fn next_event(sup: &mut Supervisor) -> Event {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some((_, event)) = sup.poll() {
            return event;
        }
        assert!(Instant::now() < deadline, "timed out waiting for event");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_ended(ended: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !ended.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "child was never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn selection(kind: Kind) -> Selection {
    Selection {
        note: Destination::NewNote,
        source: Source {
            id: SourceId(1),
            kind,
            label: "Display 1".into(),
            bounds: Some(RectPx {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            }),
        },
        mic: false,
    }
}

fn wire_source(id: u64, window: bool, bounds: Option<wire::Bounds>) -> wire::Source {
    wire::Source {
        id,
        window,
        label: "Display 1".into(),
        bounds,
    }
}

fn reach_choosing(h: &mut Harness) {
    assert!(matches!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Hello {
            version: wire::VERSION,
            ..
        })
    ));
    h.replies
        .send(&Reply::Ready {
            version: wire::VERSION,
        })
        .unwrap();
    assert_eq!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::List)
    );
    h.replies
        .send(&Reply::Sources {
            sources: vec![wire_source(
                1,
                false,
                Some(wire::Bounds {
                    x: 0,
                    y: 0,
                    w: 1920,
                    h: 1080,
                }),
            )],
            mic_block: None,
        })
        .unwrap();
    assert!(matches!(next_event(&mut h.sup), Event::Sources { .. }));
}

#[test]
fn slow_start_times_out_and_ends_child() {
    let mut h = harness(1, fast_limits());
    assert!(matches!(
        next_event(&mut h.sup),
        Event::Fault {
            reason,
            kept: Kept::Nothing,
        } if reason == SILENT
    ));
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);
}

#[test]
fn closed_pipe_before_sample_reports_lost_and_ends_child() {
    let mut h = harness(2, long_limits());
    let _ = h.requests.next_message::<Request>().unwrap();
    drop(h.replies);
    h.reply_tx.take();
    assert!(matches!(
        next_event(&mut h.sup),
        Event::Fault {
            reason,
            kept: Kept::Nothing,
        } if reason == LOST
    ));
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);
}

fn assert_recovery_fault(event: Event, expected_reason: &str, session: u64) -> String {
    let Event::Fault {
        reason,
        kept: Kept::Recovery(id),
    } = event
    else {
        panic!("expected fault with recovery id, got {event:?}");
    };
    assert_eq!(reason, expected_reason);
    assert!(crate::screen::bundle::validate_id(&id).is_ok(), "{id}");
    assert!(
        id.ends_with(&format!("-{session}")),
        "expected session suffix -{session} in {id}"
    );
    id
}

#[test]
fn hang_after_first_sample_times_out_with_recovery() {
    let mut h = harness(3, fast_limits());
    reach_choosing(&mut h);
    assert!(
        h.sup
            .order(&Order::Begin(Session(3), selection(Kind::Display)))
    );
    assert_eq!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Begin {
            source: 1,
            mic: false,
        })
    );
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::FirstSample);
    assert_recovery_fault(next_event(&mut h.sup), SILENT, 3);
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);
}

#[test]
fn hang_on_stop_kills_child_and_reports_closed() {
    let mut h = harness(4, long_limits());
    reach_choosing(&mut h);
    assert!(
        h.sup
            .order(&Order::Begin(Session(4), selection(Kind::Display)))
    );
    assert!(matches!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Begin { .. })
    ));
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::FirstSample);
    assert!(h.sup.order(&Order::Stop(Session(4))));
    assert_eq!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Stop)
    );
    assert_recovery_fault(next_event(&mut h.sup), SILENT, 4);
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);
}

#[test]
fn bad_late_and_repeated_messages_end_child() {
    let mut h = harness(5, long_limits());
    let _ = h.requests.next_message::<Request>().unwrap();
    h.replies
        .send(&Reply::Ready {
            version: wire::VERSION + 1,
        })
        .unwrap();
    assert_eq!(
        next_event(&mut h.sup),
        Event::Fault {
            reason: CONFUSED.into(),
            kept: Kept::Nothing,
        }
    );
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);

    let mut h = harness(6, long_limits());
    reach_choosing(&mut h);
    assert!(
        h.sup
            .order(&Order::Begin(Session(6), selection(Kind::Display)))
    );
    assert!(matches!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Begin { .. })
    ));
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::FirstSample);
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_recovery_fault(next_event(&mut h.sup), CONFUSED, 6);
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);
}

#[test]
fn quit_and_drop_always_end_child() {
    let mut h = harness(7, long_limits());
    reach_choosing(&mut h);
    h.sup.close();
    wait_ended(&h.ended);

    let h = harness(8, long_limits());
    let ended = Arc::clone(&h.ended);
    drop(h);
    wait_ended(&ended);
}

#[test]
fn private_worker_text_never_becomes_a_diagnostic() {
    for reply in [
        Reply::Fault("private title".into()),
        Reply::Warning("private path".into()),
    ] {
        let mut h = harness(9, long_limits());
        reach_choosing(&mut h);
        h.sup
            .order(&Order::Begin(Session(9), selection(Kind::Display)));
        assert!(matches!(
            h.requests.next_message::<Request>().unwrap(),
            Some(Request::Begin { .. })
        ));
        h.replies.send(&reply).unwrap();
        assert_eq!(
            next_event(&mut h.sup),
            Event::Fault {
                reason: CONFUSED.into(),
                kept: Kept::Nothing
            }
        );
        assert_eq!(next_event(&mut h.sup), Event::Closed);
        wait_ended(&h.ended);
    }
}

#[test]
fn begin_fault_stops_and_closes_cleanly() {
    for (session, reason) in [(9, wire::NO_CAPTURE), (13, wire::SOURCE_GONE)] {
        let mut h = harness(session, long_limits());
        reach_choosing(&mut h);
        assert!(
            h.sup
                .order(&Order::Begin(Session(session), selection(Kind::Display)))
        );
        assert!(matches!(
            h.requests.next_message::<Request>().unwrap(),
            Some(Request::Begin { .. })
        ));
        h.replies.send(&Reply::Fault(reason.into())).unwrap();
        assert_eq!(
            next_event(&mut h.sup),
            Event::Fault {
                reason: reason.into(),
                kept: Kept::Nothing,
            }
        );
        assert_eq!(
            h.requests.next_message::<Request>().unwrap(),
            Some(Request::Stop)
        );
        h.replies.send(&Reply::Closed).unwrap();
        assert_eq!(next_event(&mut h.sup), Event::Closed);
        wait_ended(&h.ended);
    }
}

#[test]
fn source_gone_after_first_sample_is_confused_with_valid_recovery_id() {
    let mut h = harness(14, long_limits());
    reach_choosing(&mut h);
    assert!(
        h.sup
            .order(&Order::Begin(Session(14), selection(Kind::Display)))
    );
    assert!(matches!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Begin { .. })
    ));
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::FirstSample);
    h.replies
        .send(&Reply::Fault(wire::SOURCE_GONE.into()))
        .unwrap();
    assert_recovery_fault(next_event(&mut h.sup), CONFUSED, 14);
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);
}

#[test]
fn recovery_ids_satisfy_bundle_contract_and_stay_unique_across_restarts() {
    for session in [0, 1, 42, u64::MAX] {
        let id = recovery_id(Session(session));
        assert!(crate::screen::bundle::validate_id(&id).is_ok(), "{id}");
    }
    let first = recovery_id_with(1_700_000_000_000, 1234, 1, Session(1));
    let second = recovery_id_with(1_700_000_000_000, 1234, 2, Session(1));
    assert_ne!(first, second);
    assert!(crate::screen::bundle::validate_id(&first).is_ok());
    assert!(crate::screen::bundle::validate_id(&second).is_ok());
    let worst = recovery_id_with(u128::MAX, u32::MAX, u64::MAX, Session(u64::MAX));
    assert!(
        crate::screen::bundle::validate_id(&worst).is_ok(),
        "{worst}"
    );

    let mut ids = Vec::new();
    for _ in 0..2 {
        let mut h = harness(1, fast_limits());
        reach_choosing(&mut h);
        assert!(
            h.sup
                .order(&Order::Begin(Session(1), selection(Kind::Display)))
        );
        assert!(matches!(
            h.requests.next_message::<Request>().unwrap(),
            Some(Request::Begin { .. })
        ));
        h.replies.send(&Reply::FirstSample).unwrap();
        assert_eq!(next_event(&mut h.sup), Event::FirstSample);
        ids.push(assert_recovery_fault(next_event(&mut h.sup), SILENT, 1));
        assert_eq!(next_event(&mut h.sup), Event::Closed);
        wait_ended(&h.ended);
    }
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn discard_and_area_and_foreign_session_rules() {
    let mut h = harness(10, long_limits());
    assert!(!h.sup.order(&Order::Attach(
        Session(10),
        Destination::NewNote,
        crate::screen::Clip {
            capture_id: "c".into(),
            video: PathBuf::from("v.mp4"),
            duration_ms: 0,
            pictures: Vec::new(),
            marks: Vec::new(),
            comments: Vec::new(),
        },
    )));
    reach_choosing(&mut h);
    assert!(h.sup.order(&Order::Stop(Session(999))));
    let area = Kind::Area(RectPx {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    });
    assert!(h.sup.order(&Order::Begin(Session(10), selection(area))));
    assert_eq!(
        next_event(&mut h.sup),
        Event::Fault {
            reason: NO_AREA.into(),
            kept: Kept::Nothing,
        }
    );
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    wait_ended(&h.ended);

    let mut h = harness(11, long_limits());
    reach_choosing(&mut h);
    assert!(
        h.sup
            .order(&Order::Begin(Session(11), selection(Kind::Display)))
    );
    assert!(matches!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Begin { .. })
    ));
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::FirstSample);
    assert!(h.sup.order(&Order::Discard(Session(11))));
    assert_eq!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Discard)
    );
    h.replies.send(&Reply::Closed).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    drop(h.replies);
    h.reply_tx.take();
    assert_recovery_fault(next_event(&mut h.sup), LEFT, 11);
    wait_ended(&h.ended);
}

#[test]
fn closed_after_sample_without_finalize_reports_unfinished() {
    let mut h = harness(12, long_limits());
    reach_choosing(&mut h);
    assert!(
        h.sup
            .order(&Order::Begin(Session(12), selection(Kind::Display)))
    );
    assert!(matches!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Begin { .. })
    ));
    h.replies.send(&Reply::FirstSample).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::FirstSample);
    assert!(h.sup.order(&Order::Stop(Session(12))));
    assert_eq!(
        h.requests.next_message::<Request>().unwrap(),
        Some(Request::Stop)
    );
    h.replies.send(&Reply::Closed).unwrap();
    assert_eq!(next_event(&mut h.sup), Event::Closed);
    drop(h.replies);
    h.reply_tx.take();
    assert_recovery_fault(next_event(&mut h.sup), UNFINISHED, 12);
    wait_ended(&h.ended);
}

#[test]
fn inbox_coalesces_progress_and_prioritizes_stop_and_quit() {
    let (tx, rx) = inbox_channel();
    tx.send(Input::Said(Reply::FirstSample)).unwrap();
    for ms in 1..=500 {
        tx.send(Input::Said(Reply::Progress(ms))).unwrap();
    }
    tx.send(Input::Said(Reply::Closed)).unwrap();
    assert!(matches!(rx.recv(), Some(Input::Said(Reply::FirstSample))));
    assert!(matches!(rx.recv(), Some(Input::Said(Reply::Progress(500)))));
    assert!(matches!(rx.recv(), Some(Input::Said(Reply::Closed))));

    for _ in 0..MAX_COMMANDS {
        tx.try_send(Input::Said(Reply::Mic(true))).unwrap();
    }
    assert!(tx.try_send(Input::Said(Reply::Mic(false))).is_err());
    tx.send(Input::Said(Reply::Progress(777))).unwrap();
    tx.send(Input::Said(Reply::Progress(888))).unwrap();
    tx.try_send(Input::Ask(Request::Stop)).unwrap();
    tx.try_send(Input::Ask(Request::Stop)).unwrap();
    tx.try_send(Input::Quit).unwrap();
    assert!(matches!(rx.recv(), Some(Input::Ask(Request::Stop))));
    assert!(matches!(rx.recv(), Some(Input::Quit)));
    for _ in 0..MAX_COMMANDS {
        assert!(matches!(rx.recv(), Some(Input::Said(Reply::Mic(true)))));
    }
    assert!(matches!(rx.recv(), Some(Input::Said(Reply::Progress(888)))));
}

#[test]
fn begin_followed_by_stop_or_discard_preserves_cancellation() {
    let begin = || {
        Input::Ask(Request::Begin {
            source: 1,
            mic: false,
        })
    };
    let (tx, rx) = inbox_channel();
    tx.try_send(begin()).unwrap();
    tx.try_send(Input::Ask(Request::Stop)).unwrap();
    tx.try_send(Input::Ask(Request::Discard)).unwrap();
    assert!(matches!(rx.recv(), Some(Input::Ask(Request::Begin { .. }))));
    assert!(matches!(rx.recv(), Some(Input::Ask(Request::Stop))));
    assert!(matches!(rx.recv(), Some(Input::Ask(Request::Discard))));

    tx.try_send(begin()).unwrap();
    tx.try_send(Input::Quit).unwrap();
    assert!(matches!(rx.recv(), Some(Input::Quit)));

    for (session, discard) in [(21, false), (22, true)] {
        let mut h = harness(session, fast_limits());
        reach_choosing(&mut h);
        assert!(
            h.sup
                .order(&Order::Begin(Session(session), selection(Kind::Display)))
        );
        if discard {
            assert!(h.sup.order(&Order::Discard(Session(session))));
        } else {
            assert!(h.sup.order(&Order::Stop(Session(session))));
        }
        assert!(matches!(
            h.requests.next_message::<Request>().unwrap(),
            Some(Request::Begin { .. })
        ));
        let expected = if discard {
            Request::Discard
        } else {
            Request::Stop
        };
        assert_eq!(
            h.requests.next_message::<Request>().unwrap(),
            Some(expected)
        );
        h.replies.send(&Reply::Closed).unwrap();
        assert_eq!(next_event(&mut h.sup), Event::Closed);
        if discard {
            h.replies.send(&Reply::Discarded).unwrap();
            assert_eq!(next_event(&mut h.sup), Event::Discarded);
        }
        drop(h.replies);
        h.reply_tx.take();
        wait_ended(&h.ended);
    }
}

#[test]
fn events_coalesce_progress_and_preserve_critical_events_when_full() {
    let events = EventQueue::default();
    for ms in 1..=500 {
        events.send(Event::Progress(ms));
    }
    assert_eq!(events.0.lock().unwrap().len(), 1);
    assert_eq!(events.try_recv(), Some(Event::Progress(500)));
    assert_eq!(events.try_recv(), None);

    for _ in 0..MAX_EVENTS {
        events.send(Event::Mic(true));
    }
    events.send(Event::Mic(false));
    events.send(Event::Fault {
        reason: LOST.into(),
        kept: Kept::Nothing,
    });
    events.send(Event::Closed);
    assert_eq!(events.0.lock().unwrap().len(), MAX_EVENTS);

    let mut drained = Vec::new();
    while let Some(event) = events.try_recv() {
        drained.push(event);
    }
    assert_eq!(
        drained.iter().rev().take(2).collect::<Vec<_>>(),
        vec![
            &Event::Closed,
            &Event::Fault {
                reason: LOST.into(),
                kept: Kept::Nothing,
            }
        ]
    );
}

#[test]
fn end_with_timeout_returns_without_blocking_forever() {
    let start = Instant::now();
    let mut polls = 0;
    let exited = end_with_timeout(
        || Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
        || {
            polls += 1;
            Ok(None::<()>)
        },
        Duration::from_millis(50),
    );
    assert!(!exited);
    assert!(polls >= 2);
    assert!(start.elapsed() < Duration::from_secs(1));

    let mut remaining = 2;
    let exited = end_with_timeout(
        || Ok(()),
        || {
            if remaining == 0 {
                Ok(Some(()))
            } else {
                remaining -= 1;
                Ok(None)
            }
        },
        Duration::from_secs(1),
    );
    assert!(exited);
    assert_eq!(remaining, 0);

    let fast = Instant::now();
    let exited = end_with_timeout(
        || Err(io::Error::new(io::ErrorKind::NotFound, "gone")),
        || Ok(Some(())),
        Duration::from_secs(1),
    );
    assert!(exited);
    assert!(fast.elapsed() < Duration::from_millis(200));
}

#[cfg(windows)]
#[test]
fn dropping_process_job_terminates_spawned_child() {
    let ping =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join("System32")
            .join("PING.EXE");
    let mut command = Command::new(ping);
    command
        .args(["-n", "30", "127.0.0.1"])
        .envs(std::env::vars_os());
    let job = ProcessJob::new().unwrap();
    let JobProcess { handle, input } = job.spawn_output(&command, None).unwrap();
    assert!(JobProcess::wait_handle(&handle, 0).unwrap().is_none());
    drop(input);
    drop(job);
    assert!(
        JobProcess::wait_handle(&handle, 2000).unwrap().is_some(),
        "dropping ProcessJob must terminate the spawned child"
    );
}
