use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
};

pub(super) struct Data {
    pub id: Option<&'static str>,
    pub omit_id: bool,
    pub omit_elapsed: bool,
    pub elapsed_seconds: u64,
    pub meeting_state: Option<&'static str>,
    pub status_timeout: bool,
    pub status_reply: Option<serde_json::Value>,
    pub stop_changed: bool,
    pub stop_busy: bool,
    pub stop_state: Option<&'static str>,
    pub stop_reply: Option<(u16, String)>,
    pub stop_requests: Vec<serde_json::Value>,
    pub commands: Vec<String>,
    pub delay: Duration,
    pub stops: usize,
    stop_in_flight: bool,
    stop_gate: Option<(Sender<()>, Receiver<()>)>,
    pub starts: usize,
    pub start_reply: Option<(u16, String)>,
    pub start_failure: bool,
    pub start_records: bool,
    pub start_release: Option<std::sync::mpsc::Receiver<()>>,
}
pub(super) struct Fixture {
    pub data: Arc<Mutex<Data>>,
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
fn stop_outcome(data: &mut Data, expected: Option<&str>, custom: bool) -> Value {
    if custom {
        return Value::Null;
    }
    let mismatched =
        expected.is_some_and(|expected| data.id.is_some_and(|current| current != expected));
    if data.stop_busy {
        serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"error","code":"busy"})
    } else if mismatched {
        serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"error","code":"meeting-mismatch"})
    } else if expected.is_some() && data.id.is_none() {
        // Old pins and id-less recorders stop unscoped, as before this fixture knew ids.
        serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"done","changed":false})
    } else {
        if data.stop_changed {
            data.id = None;
            data.meeting_state = data.stop_state;
        }
        serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"done","changed":data.stop_changed})
    }
}
pub(super) fn scoped_caps() -> Capabilities {
    Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
        (Feature::RecorderScopedStop, Support::Supported),
    ])
}

fn legacy_caps() -> Capabilities {
    Capabilities::from([
        (Feature::RecordStart, Support::Supported),
        (Feature::RecordStop, Support::Supported),
    ])
}

/// A built-in recorder stand-in for tests that start through New meeting:
/// start succeeds with id `400-4`, writes the active manifest the real backend
/// writes, and reports Recording until stopped.
pub(super) struct FakeNative {
    pub status: Mutex<sidenote_recorder::RecorderStatus>,
    starts: Mutex<usize>,
    paused: Mutex<bool>,
    pauses: Mutex<usize>,
    resumes: Mutex<usize>,
    start_hold: Mutex<Option<(Sender<()>, Receiver<()>)>>,
}

impl FakeNative {
    pub(super) fn starts(&self) -> usize {
        *self
            .starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn pauses(&self) -> usize {
        *self
            .pauses
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn resumes(&self) -> usize {
        *self
            .resumes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn hold_start(&self) -> (Receiver<()>, Sender<()>) {
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        *self
            .start_hold
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((arrived_tx, release_rx));
        (arrived_rx, release_tx)
    }

    fn set_paused(
        &self,
        id: &sidenote_recorder::RecordingId,
        paused: bool,
    ) -> Result<(), sidenote_recorder::RecorderError> {
        let status = self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match &*status {
            sidenote_recorder::RecorderStatus::Recording { id: current, .. } if current == id => {
                *self
                    .paused
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = paused;
                let count = if paused { &self.pauses } else { &self.resumes };
                *count.lock().unwrap_or_else(|error| error.into_inner()) += 1;
                Ok(())
            }
            _ => Err(sidenote_recorder::RecorderError::NotRecording),
        }
    }
}

impl sidenote_recorder::RecorderBackend for FakeNative {
    fn kind(&self) -> sidenote_recorder::BackendKind {
        sidenote_recorder::BackendKind::Native
    }

    fn availability(&self) -> sidenote_recorder::Availability {
        sidenote_recorder::Availability::Ready
    }

    fn start(
        &self,
        _request: &sidenote_recorder::StartRequest,
    ) -> Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError> {
        *self
            .starts
            .lock()
            .unwrap_or_else(|error| error.into_inner()) += 1;
        let hold = self
            .start_hold
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some((arrived, release)) = hold {
            let _ = arrived.send(());
            if release.recv_timeout(Duration::from_secs(5)).is_err() {
                return Err(sidenote_recorder::RecorderError::Other(
                    "interrupted".into(),
                ));
            }
        }
        let id = sidenote_recorder::RecordingId::new("400-4").unwrap();
        let created_at_ms = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !matches!(*status, sidenote_recorder::RecorderStatus::Idle) {
            return Err(sidenote_recorder::RecorderError::Busy);
        }
        let folder = sidenote::core::meetings_dir().join(id.as_str());
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("manifest.json"),
            serde_json::json!({
                "id": id.as_str(),
                "created_at_ms": created_at_ms,
                "status": "recording",
            })
            .to_string(),
        )?;
        std::fs::write(folder.join("transcript.ndjson"), "")?;
        *status = sidenote_recorder::RecorderStatus::Recording {
            id: id.clone(),
            started_at_ms: u64::try_from(created_at_ms).unwrap(),
        };
        *self
            .paused
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = false;
        Ok(id)
    }

    fn stop(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError> {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = sidenote_recorder::RecorderStatus::Idle;
        *self
            .paused
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = false;
        Ok(sidenote_recorder::StopReport {
            id: id.clone(),
            duration_ms: Some(1000),
            capture_interrupted: false,
            capture_unclosed: false,
            no_speech: false,
        })
    }

    fn pause(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<(), sidenote_recorder::RecorderError> {
        self.set_paused(id, true)
    }

    fn resume(
        &self,
        id: &sidenote_recorder::RecordingId,
    ) -> Result<(), sidenote_recorder::RecorderError> {
        self.set_paused(id, false)
    }

    fn is_paused(&self, id: &sidenote_recorder::RecordingId) -> bool {
        matches!(
            &*self
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            sidenote_recorder::RecorderStatus::Recording { id: current, .. } if current == id
        ) && *self
            .paused
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn status(
        &self,
    ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError> {
        Ok(self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone())
    }

    fn levels(
        &self,
    ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError> {
        Ok(None)
    }
}

impl Fixture {
    /// Retains the fake built-in recorder and marks built-in readiness Ready,
    /// so New meeting starts through the fake instead of the Hex API.
    pub fn use_fake_native(state: &mut State) -> Arc<FakeNative> {
        sidenote::recorder::set_native_ready_for_tests(Some(true));
        let fake = Arc::new(FakeNative {
            status: Mutex::new(sidenote_recorder::RecorderStatus::Idle),
            starts: Mutex::new(0),
            paused: Mutex::new(false),
            pauses: Mutex::new(0),
            resumes: Mutex::new(0),
            start_hold: Mutex::new(None),
        });
        state.hex.native_recorder = Some(fake.clone());
        fake
    }
}

impl Fixture {
    pub fn start() -> (Self, State, Instant) {
        Self::with_recording(Some("100-1"))
    }
    pub fn start_scoped() -> (Self, State, Instant) {
        let (fixture, mut state, now) = Self::start();
        state.hex_apply(Msg::Caps("test".into(), Ok(scoped_caps())));
        (fixture, state, now)
    }
    pub fn start_idle() -> (Self, State, Instant) {
        Self::with_recording(None)
    }
    fn with_recording(id: Option<&'static str>) -> (Self, State, Instant) {
        // Discovery and worker paths are process-wide, so each API test needs its own process.
        let current = thread::current();
        assert_eq!(
            std::env::var("SIDENOTE_HEX_API_TEST").ok().as_deref(),
            current
                .name()
                .and_then(|name| { name.strip_prefix("ui::hex::connection::stop_tests::") }),
            "use isolated_api_test before starting a loopback Hex API"
        );
        let mut state = State::new();
        crate::ui::hex::notes_stop_tests::set_listener_ready(&mut state, true);
        state.hex.installation = Installation::Incomplete;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let data = Arc::new(Mutex::new(Data {
            id,
            omit_id: false,
            omit_elapsed: false,
            elapsed_seconds: 1,
            meeting_state: None,
            status_timeout: false,
            status_reply: None,
            stop_changed: true,
            stop_busy: false,
            stop_state: None,
            stop_reply: None,
            stop_requests: Vec::new(),
            commands: Vec::new(),
            delay: Duration::ZERO,
            stops: 0,
            stop_in_flight: false,
            stop_gate: None,
            starts: 0,
            start_reply: None,
            start_failure: false,
            start_records: true,
            start_release: None,
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let shared = data.clone();
        let stopping = shutdown.clone();
        let worker = thread::spawn(move || {
            let mut clients = Vec::new();
            for stream in listener.incoming() {
                if stopping.load(Ordering::Relaxed) {
                    break;
                }
                let stream = stream.unwrap();
                let shared = shared.clone();
                clients.push(thread::spawn(move || {
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                if length == 0 { return; }
                assert!(length < 4096);
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() {
                    return;
                }
                let request: Value = serde_json::from_slice(&body).unwrap();
                if request["version"] != sidenote::hex_engine::PROTOCOL {
                    let reply = serde_json::json!({
                        "version": sidenote::hex_engine::PROTOCOL,
                        "status": "error",
                        "code": "version-mismatch"
                    })
                    .to_string();
                    let _ = write!(
                        reader.get_mut(),
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.len(),
                        reply
                    );
                    return;
                }
                shared.lock().unwrap().commands.push(request["command"].as_str().unwrap().into());
                let reply = match request["command"].as_str().unwrap() {
                    "status" => {
                        if shared.lock().unwrap().status_timeout {
                            let _ = reader.get_mut().write_all(b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\n\r\n");
                            return;
                        }
                        let delay = shared.lock().unwrap().delay;
                        if !delay.is_zero() {
                            thread::sleep(delay);
                        }
                        let data = shared.lock().unwrap();
                        let mut reply = serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"status","app_version":"test",
                            "model":{},"capture":{"state":"idle"},"capabilities":{"meetings":true},
                            "features":{"meetings":true},
                            "meeting":{"state":data.meeting_state.unwrap_or(if data.id.is_some() {"recording"} else {"idle"}),"id":data.id,"elapsed_seconds":data.elapsed_seconds}});
                        if data.omit_id { reply["meeting"].as_object_mut().unwrap().remove("id"); }
                        if data.omit_elapsed { reply["meeting"].as_object_mut().unwrap().remove("elapsed_seconds"); }
                        if let Some(fixture) = &data.status_reply { reply = fixture.clone(); }
                        reply
                    }
                    "meeting-record" => {
                        let (release, reply) = {
                            let mut data = shared.lock().unwrap();
                            data.starts += 1;
                            (data.start_release.take(), data.start_reply.take())
                        };
                        if let Some(release) = release {
                            release.recv_timeout(Duration::from_secs(5)).unwrap();
                        }
                        if let Some((status, body)) = reply {
                            let _ = write!(
                                reader.get_mut(),
                                "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            return;
                        }
                        let mut data = shared.lock().unwrap();
                        if data.start_failure {
                            serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"error","code":"failed"})
                        } else {
                            if data.start_records { data.id = Some("300-3"); }
                            serde_json::json!({"version":sidenote::hex_engine::PROTOCOL,"status":"done","changed":true})
                        }
                    }
                    "meeting-stop" => {
                        let expected = request["id"].as_str();
                        let scoped = expected.is_some();
                        let (gate, custom, reply) = {
                            let mut data = shared.lock().unwrap();
                            data.stops += 1;
                            data.stop_requests.push(request.clone());
                            assert!(!data.stop_in_flight, "overlapping Hex Stop commands");
                            data.stop_in_flight = true;
                            let custom = data.stop_reply.take();
                            let reply = (!scoped)
                                .then(|| stop_outcome(&mut data, expected, custom.is_some()));
                            (data.stop_gate.take(), custom, reply)
                        };
                        if let Some((received, release)) = gate {
                            let _ = received.send(());
                            let _ = release.recv_timeout(Duration::from_secs(5));
                        }
                        let reply = {
                            let mut data = shared.lock().unwrap();
                            data.stop_in_flight = false;
                            reply.unwrap_or_else(|| {
                                stop_outcome(&mut data, expected, custom.is_some())
                            })
                        };
                        if let Some((status, body)) = custom {
                            let _ = write!(
                                reader.get_mut(),
                                "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            return;
                        }
                        reply
                    }
                    other => panic!("unexpected fake API command: {other}"),
                }.to_string();
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                }));
            }
            for client in clients {
                client.join().unwrap();
            }
        });
        let dir = sidenote::core::meetings_dir()
            .parent()
            .unwrap()
            .to_path_buf();
        assert!(dir.starts_with(env!("CARGO_MANIFEST_DIR")));
        std::fs::create_dir_all(&dir).unwrap();
        // Synthetic discovery only, inside the test's isolated meetings parent.
        std::fs::write(
            dir.join("local-api.json"),
            serde_json::json!({"port":port,"token":"fixture"}).to_string(),
        )
        .unwrap();
        state.hex_apply(Msg::Caps("test".into(), Ok(legacy_caps())));
        let now = Instant::now() + Duration::from_secs(3600);
        let good = state.hex.engine.status_for_command().unwrap();
        state.hex_status_at(Ok(good), now);
        state.hex_status_at(Err(HexError::Timeout), now + Duration::from_secs(2));
        (
            Self {
                data,
                addr,
                shutdown,
                worker: Some(worker),
            },
            state,
            now,
        )
    }
    pub fn hold_stop(&self) -> (Receiver<()>, Sender<()>) {
        let (received, arrived) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        self.data.lock().unwrap().stop_gate = Some((received, release));
        (arrived, resume)
    }

    pub fn assert_stops(&self, expected: usize) {
        let data = self.data.lock().unwrap();
        let commands = data
            .commands
            .iter()
            .filter(|command| command.as_str() == "meeting-stop")
            .count();
        assert_eq!(commands, expected, "Hex commands: {:?}", data.commands);
        assert_eq!(data.stops, expected);
    }

    pub fn stop(state: &mut State) {
        state.hex_record_stop(recording_id(state));
        Self::finish(state);
    }
    pub fn finish(state: &mut State) {
        while state.hex.record_busy {
            let event = state
                .events_rx
                .recv_timeout(Duration::from_secs(15))
                .expect("Stop completion");
            if let Event::Hex(msg) = event {
                state.hex_apply(msg);
            }
        }
    }
    pub fn stop_status(state: &mut State) {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let event = state
                .events_rx
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .expect("Stop status");
            if let Event::Hex(msg @ Msg::StopStatus(..)) = event {
                state.hex_apply(msg);
                return;
            }
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let worker = self.worker.take().unwrap();
        let woken = !worker.is_finished()
            && TcpStream::connect_timeout(&self.addr, Duration::from_millis(250)).is_ok();
        if (woken || worker.is_finished())
            && let Err(error) = worker.join()
            && !thread::panicking()
        {
            std::panic::resume_unwind(error);
        }
    }
}
