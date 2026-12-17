//! The recording check on Download, Resume and the 4-pack queue. The built-in recorder is a
//! fake `RecorderBackend` attached to `state.hex.native_recorder`; nothing here reaches Hex or
//! the network.
use super::*;
use sidenote::hex_engine::{EngineState, HexError, Recording};
use sidenote_recorder::{
    Availability, BackendKind, Levels, RecorderBackend, RecorderError, RecorderStatus, RecordingId,
    StartRequest, StopReport,
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

enum FakeStatus {
    Ok(RecorderStatus),
    Err(&'static str),
}

struct FakeRecorder {
    status: Mutex<FakeStatus>,
    paused: AtomicBool,
}

impl FakeRecorder {
    fn new(status: FakeStatus) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(status),
            paused: AtomicBool::new(false),
        })
    }

    fn set(&self, status: FakeStatus) {
        *self.status.lock().unwrap() = status;
    }

    fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }
}

impl RecorderBackend for FakeRecorder {
    fn kind(&self) -> BackendKind {
        BackendKind::Native
    }

    fn availability(&self) -> Availability {
        Availability::Ready
    }

    fn start(&self, _request: &StartRequest) -> Result<RecordingId, RecorderError> {
        Err(RecorderError::Unsupported)
    }

    fn stop(&self, _id: &RecordingId) -> Result<StopReport, RecorderError> {
        Err(RecorderError::Unsupported)
    }

    fn is_paused(&self, _id: &RecordingId) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn status(&self) -> Result<RecorderStatus, RecorderError> {
        match &*self.status.lock().unwrap() {
            FakeStatus::Ok(status) => Ok(status.clone()),
            FakeStatus::Err(message) => Err(RecorderError::Other((*message).to_owned())),
        }
    }

    fn levels(&self) -> Result<Option<Levels>, RecorderError> {
        Ok(None)
    }
}

fn recording_id() -> RecordingId {
    RecordingId::new("1765262400000-1").unwrap()
}

fn recording_status() -> FakeStatus {
    FakeStatus::Ok(RecorderStatus::Recording {
        id: recording_id(),
        started_at_ms: 1_765_262_400_000,
    })
}

fn hex_recording() -> EngineState {
    EngineState {
        labs: Default::default(),
        running: true,
        version: "test".into(),
        protocol: sidenote::hex_engine::PROTOCOL,
        recording: Some(Recording {
            id: Some("fixture".into()),
            title: None,
            since: None,
            elapsed_seconds: Some(5),
            started_at_ms: None,
        }),
        meeting_state: "recording".into(),
        dictating: Some(false),
        capture_state: "idle".into(),
        model: serde_json::from_str("{}").unwrap(),
    }
}

const WAIT: Duration = Duration::from_secs(5);

struct Fixture {
    runtime: rune::Runtime<State>,
    installs: mpsc::Receiver<&'static str>,
    recorder: Option<Arc<FakeRecorder>>,
    root: tempfile::TempDir,
}

fn fixture(status: Option<FakeStatus>, prepare: impl FnOnce(&Path)) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    prepare(root.path());
    let mut state = State::new();
    state.config = sidenote::core::Config::default();
    state.config.features.indic_engine = true;
    // This fixture also exercises the download guard on Linux.
    state.config.labs.after_stop_language_routing = true;
    state.config.pipeline.profile = "experimental".into();
    state.models = Models::load(root.path(), &state.config);
    state.models.languages = vec!["en".into(), "hi".into()];
    let (tx, installs) = mpsc::channel();
    state.models.install_fixture = Some(tx);
    // Default to Hex absent so tests prove Hex never gates language-pack downloads.
    state.hex.status = Some(Err(HexError::HexNotRunning));
    let recorder = status.map(FakeRecorder::new);
    if let Some(backend) = &recorder {
        state.hex.native_recorder = Some(Arc::clone(backend) as Arc<dyn RecorderBackend>);
    }
    let runtime = settings_models_runtime(state);
    Fixture {
        runtime,
        installs,
        recorder,
        root,
    }
}

/// Applies UI events until the worker of `id` reports back, and returns its result.
fn finish(state: &mut State, id: &str) -> std::io::Result<()> {
    loop {
        let event = state.events_rx.recv_timeout(WAIT).unwrap();
        let done = match &event {
            Event::Models(Msg::Finished(done, result)) if *done == id => Some(match result {
                Ok(()) => Ok(()),
                Err(error) => Err(std::io::Error::new(error.kind(), error.to_string())),
            }),
            _ => None,
        };
        state.apply_event(event);
        if let Some(result) = done {
            return result;
        }
    }
}

const HINDI: &str = "indicconformer-hi-ctc";

fn click_download(fixture: &mut Fixture) {
    // Redraw first so the button reflects the last event, as it does on screen.
    fixture.runtime.invalidate();
    fixture.runtime.frame(0.01);
    assert!(click_model_control(
        &mut fixture.runtime,
        &format!("model-download-{HINDI}")
    ));
}

#[test]
fn hex_absent_with_no_recording_allows_download() {
    let mut f = fixture(None, |_| {});
    f.runtime.state.hex.status = Some(Err(HexError::HexNotRunning));
    f.runtime.state.hex.native_recorder = None;
    click_download(&mut f);
    finish(&mut f.runtime.state, HINDI)
        .expect("Hex being absent must not block a language-pack download");
    assert_eq!(f.installs.recv_timeout(WAIT).unwrap(), HINDI);
    assert!(f.runtime.state.models.errors.is_empty());
}

#[test]
fn recording_at_click_refuses_download_and_resume_and_leaves_the_partial() {
    let part = |root: &Path| {
        let dir = root.join("models").join(HINDI);
        std::fs::create_dir_all(&dir).unwrap();
        let name = model_catalog::model(HINDI).unwrap().files[0].name;
        std::fs::write(dir.join(format!("{name}.part")), vec![7u8; 1000]).unwrap();
    };
    let mut f = fixture(Some(recording_status()), part);
    assert!(
        f.runtime.state.models.partial.contains(HINDI),
        "Resume is offered"
    );
    click_download(&mut f);
    assert_eq!(
        finish(&mut f.runtime.state, HINDI).unwrap_err().to_string(),
        RECORDING_LINE
    );
    assert_eq!(f.runtime.state.models.errors[HINDI], RECORDING_LINE);
    assert!(f.installs.try_recv().is_err(), "nothing started");
    assert!(f.runtime.state.models.jobs.is_empty());
    assert_eq!(
        f.runtime.state.models.store.stored_bytes(HINDI).unwrap(),
        1000
    );
    // A search that matches nothing must not hide the card that says why.
    assert_card_listed_under_unmatched_search(&mut f, HINDI);

    // Nothing retries by itself and nothing stays blocked: the next click starts it.
    f.runtime.state.hex.shell.model_query.text.clear();
    f.recorder
        .as_ref()
        .unwrap()
        .set(FakeStatus::Ok(RecorderStatus::Idle));
    click_download(&mut f);
    assert_eq!(f.installs.recv_timeout(WAIT).unwrap(), HINDI);
    finish(&mut f.runtime.state, HINDI).unwrap();
    assert!(!f.runtime.state.models.errors.contains_key(HINDI));
}

#[test]
fn unreadable_builtin_recorder_status_refuses_with_its_own_line() {
    let mut f = fixture(Some(FakeStatus::Err("status read failed")), |_| {});
    click_download(&mut f);
    assert_eq!(
        finish(&mut f.runtime.state, HINDI).unwrap_err().to_string(),
        UNKNOWN_LINE
    );
    assert_eq!(f.runtime.state.models.errors[HINDI], UNKNOWN_LINE);
    assert!(f.installs.try_recv().is_err(), "nothing started");
}

fn assert_card_listed_under_unmatched_search(f: &mut Fixture, id: &str) {
    f.runtime.state.hex.shell.model_query.text = "unmatched search".into();
    f.runtime.invalidate();
    f.runtime.frame(0.01);
    assert!(
        f.runtime.find(&format!("speech-model-{id}")).is_some(),
        "{id}"
    );
}

#[test]
fn busy_builtin_recorder_states_refuse_with_the_recording_line() {
    for (label, status, paused) in [
        (
            "starting",
            FakeStatus::Ok(RecorderStatus::Starting(recording_id())),
            false,
        ),
        ("recording", recording_status(), false),
        ("paused", recording_status(), true),
        (
            "finishing",
            FakeStatus::Ok(RecorderStatus::Finishing(recording_id())),
            false,
        ),
    ] {
        let mut f = fixture(Some(status), |_| {});
        f.recorder.as_ref().unwrap().set_paused(paused);
        click_download(&mut f);
        let line = finish(&mut f.runtime.state, HINDI).unwrap_err().to_string();
        assert_eq!(line, RECORDING_LINE, "{label}");
        assert!(f.installs.try_recv().is_err(), "{label} started");
    }

    assert_eq!(
        recording_check(Ok(RecorderStatus::Idle), true, false)
            .unwrap_err()
            .to_string(),
        RECORDING_LINE
    );
    assert_eq!(
        recording_check(Ok(RecorderStatus::Idle), false, true)
            .unwrap_err()
            .to_string(),
        RECORDING_LINE
    );
}

#[test]
fn idle_builtin_recorder_allows_download_regardless_of_hex_state() {
    for (label, hex_status, with_recorder) in [
        ("hex-absent-no-recorder", None, false),
        (
            "hex-not-running-no-recorder",
            Some(Err(HexError::HexNotRunning)),
            false,
        ),
        (
            "hex-timeout-idle-recorder",
            Some(Err(HexError::Timeout)),
            true,
        ),
        (
            "hex-recording-idle-recorder",
            Some(Ok(hex_recording())),
            true,
        ),
    ] {
        let mut f = fixture(
            with_recorder.then_some(FakeStatus::Ok(RecorderStatus::Idle)),
            |_| {},
        );
        f.runtime.state.hex.status = hex_status;
        click_download(&mut f);
        assert_eq!(f.installs.recv_timeout(WAIT).unwrap(), HINDI, "{label}");
        finish(&mut f.runtime.state, HINDI).unwrap();
        assert!(f.runtime.state.models.errors.is_empty(), "{label}");
    }
}

/// Writes what a finished install leaves: every file at its size, then the receipt last.
fn plant_receipt(root: &Path, id: &str) {
    let m = model_catalog::model(id).unwrap();
    let dir = root.join("models").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    for file in m.files {
        std::fs::File::create(dir.join(file.name))
            .unwrap()
            .set_len(file.bytes)
            .unwrap();
    }
    let expected: Vec<_> = m
        .files
        .iter()
        .map(|f| (f.name, f.sha256, f.bytes))
        .collect();
    std::fs::write(
        dir.join("installed.json"),
        serde_json::to_vec(&expected).unwrap(),
    )
    .unwrap();
}

#[test]
fn recording_between_pack_one_and_two_stops_the_queue_and_keeps_pack_one() {
    let mut f = fixture(None, |_| {});
    f.runtime.state.download_cpu_packs();
    let [first, second, ..] = model_catalog::CPU_LANGUAGE_PACKS;
    assert_eq!(f.installs.recv_timeout(WAIT).unwrap(), first);

    // Pack 1 finishes with its receipt, then a built-in recording starts before pack 2 begins.
    plant_receipt(f.root.path(), first);
    let recorder = FakeRecorder::new(recording_status());
    f.runtime.state.hex.native_recorder = Some(recorder as Arc<dyn RecorderBackend>);
    finish(&mut f.runtime.state, first).unwrap();
    assert_eq!(
        finish(&mut f.runtime.state, second)
            .unwrap_err()
            .to_string(),
        RECORDING_LINE
    );

    assert!(f.installs.try_recv().is_err(), "pack 2 never started");
    assert!(
        f.runtime.state.models.pack_queue.is_empty(),
        "the queue stopped"
    );
    assert!(f.runtime.state.models.jobs.is_empty());
    assert_eq!(f.runtime.state.models.errors[second], RECORDING_LINE);
    assert!(
        f.runtime.state.models.installed.contains(first),
        "pack 1 receipt kept"
    );
    assert!(
        f.runtime
            .state
            .models
            .store
            .installed_paths(first)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        f.runtime.state.models.store.stored_bytes(second).unwrap(),
        0
    );
}
