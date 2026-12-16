//! Tear model tests for the native recorder (`crates/sidenote-recorder`).
//!
//! The real `NativeRecorder` runs: its lifecycle state machine, capture
//! thread, track writer, segmenter, transcription worker and meeting folder.
//! Only the two external services are stood in, at the seams the crate offers
//! for headless use (`NativeRecorder::with_factories`):
//! - `FeedSource` is the microphone: it delivers the packets the test pushes,
//!   stamped on a virtual capture clock that advances with every packet, the
//!   way a device delivers continuously.
//! - `MarkerTranscriber` is the ASR engine: for each tone burst in a chunk it
//!   reports the burst's amplitude and where it starts on the meeting timeline
//!   the recorder handed it (`a<amp>@<ms>`).
//!
//! Tests served:
//! - `recorder-timeline`: one action at a time; checks what the folder says
//!   after stop against what was spoken.
//! - `recorder-lifecycle-race`: two lifecycle calls at once on real threads.

use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sidenote_recorder::{
    Chunk, LanguageHint, RecorderBackend, RecorderError, RecorderStatus, RecordingId, Source,
    StartRequest, TranscribeError, Transcriber, Transcript,
    capture::{AudioSource, Packet, SourceEvent},
    session::{NativeRecorder, SourcePair},
};
use tear_host::{
    Choice, ErasedTest, Failure, Host, HostCtx, Hosts, Sent, Test, TestInfo, World, parallel_round,
    serve_tests,
};

const RATE: u32 = 16_000;
const SAMPLES_PER_MS: usize = 16;
/// How long a pushed packet may take to be handled by the capture thread.
const HANDLE_DEADLINE: Duration = Duration::from_secs(5);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Default)]
struct FeedInner {
    queue: VecDeque<Packet>,
    pushed: u64,
    served: u64,
    polls: u64,
    poll_at_last_serve: u64,
}

#[derive(Default)]
struct Feed {
    inner: Mutex<FeedInner>,
}

impl Feed {
    fn push(&self, packet: Packet) {
        let mut inner = lock(&self.inner);
        inner.queue.push_back(packet);
        inner.pushed += 1;
    }

    /// Every pushed packet was taken and the capture thread polled again
    /// afterwards, so it has finished handling the last one.
    fn handled(&self) -> bool {
        let inner = lock(&self.inner);
        inner.served == inner.pushed && inner.polls > inner.poll_at_last_serve
    }
}

struct FeedSource {
    feed: Arc<Feed>,
    stopped: bool,
}

impl AudioSource for FeedSource {
    fn source(&self) -> Source {
        Source::Microphone
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if self.stopped {
            return SourceEvent::Ended;
        }
        {
            let mut inner = lock(&self.feed.inner);
            inner.polls += 1;
            if let Some(packet) = inner.queue.pop_front() {
                inner.served += 1;
                inner.poll_at_last_serve = inner.polls;
                return SourceEvent::Packet(packet);
            }
        }
        thread::sleep(timeout.min(Duration::from_millis(1)));
        SourceEvent::Timeout
    }

    fn stop(&mut self) {
        self.stopped = true;
    }
}

struct MarkerTranscriber;

/// The words a chunk holds: one `a<amp>@<ms>` per tone burst, `ms` on the
/// meeting timeline (`chunk.start_ms` plus the burst's offset in the chunk).
fn markers(samples: &[f32], start_ms: u64) -> Vec<String> {
    let mut words = Vec::new();
    let mut quiet_run = usize::MAX;
    for (index, sample) in samples.iter().enumerate() {
        if sample.abs() > 0.01 {
            if quiet_run >= SAMPLES_PER_MS * 20 {
                let at = start_ms + (index / SAMPLES_PER_MS) as u64;
                words.push(format!("a{}@{}", (sample.abs() * 100.0).round() as u32, at));
            }
            quiet_run = 0;
        } else {
            quiet_run = quiet_run.saturating_add(1);
        }
    }
    words
}

impl Transcriber for MarkerTranscriber {
    fn id(&self) -> &str {
        "tear-marker"
    }

    fn supports(&self, _language: &str) -> bool {
        true
    }

    fn transcribe(
        &mut self,
        chunk: &Chunk<'_>,
        _hint: &LanguageHint,
    ) -> Result<Transcript, TranscribeError> {
        Ok(Transcript {
            text: markers(chunk.samples, chunk.start_ms).join(" "),
            ..Transcript::default()
        })
    }
}

pub struct RecApp {
    _dir: tempfile::TempDir,
    root: PathBuf,
    rec: NativeRecorder,
    feed: Arc<Mutex<Arc<Feed>>>,
    /// The model's capture clock: sources stamp packets on it and the
    /// recorder reads pause/resume times from it.
    clock_us: Arc<AtomicU64>,
    /// Every id a start returned, in order.
    started: Mutex<Vec<RecordingId>>,
    /// Wait for each packet to be handled (sequential tests only).
    wait_for_packets: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Act {
    Start,
    /// 400 ms of a square tone at `amp`/100, then 600 ms of silence.
    Speak {
        amp: u32,
    },
    /// `secs` of silence (the device keeps delivering while nobody talks).
    Silence {
        secs: u32,
    },
    /// The device delivers nothing for `secs` (WASAPI loopback while nothing
    /// plays, capture/loopback.rs:7); the clock moves on.
    Stall {
        secs: u32,
    },
    Pause,
    Resume,
    /// Stop the current recording.
    Stop,
    /// Stop the id before the current one (or the last one when idle).
    StopPrevious,
    /// Pause an id that never existed.
    PauseUnknown,
}

fn err_kind(error: &RecorderError) -> &'static str {
    match error {
        RecorderError::Unavailable(_) => "unavailable",
        RecorderError::Busy => "busy",
        RecorderError::NotRecording => "not-recording",
        RecorderError::Device(_) => "device",
        RecorderError::Io(_) => "io",
        RecorderError::Unsupported => "unsupported",
        RecorderError::Other(_) => "other",
    }
}

fn result_kind<T>(result: &Result<T, RecorderError>) -> Value {
    match result {
        Ok(_) => json!("ok"),
        Err(error) => json!(err_kind(error)),
    }
}

fn current_id(rec: &NativeRecorder) -> Option<RecordingId> {
    match rec.status().ok()? {
        RecorderStatus::Idle => None,
        RecorderStatus::Starting(id) | RecorderStatus::Finishing(id) => Some(id),
        RecorderStatus::Recording { id, .. } => Some(id),
    }
}

impl RecApp {
    fn open(ctx: &HostCtx, wait_for_packets: bool) -> Result<Self, Failure> {
        let dir = tempfile::Builder::new()
            .prefix("rec-")
            .tempdir_in(&ctx.data_dir)
            .or_else(|_| tempfile::tempdir())
            .map_err(|e| Failure::assert("open", format!("tempdir: {e}")))?;
        let root = dir.path().join("meetings");
        fs::create_dir_all(&root).map_err(|e| Failure::assert("open", e.to_string()))?;
        let feed = Arc::new(Mutex::new(Arc::new(Feed::default())));
        let factory_feed = Arc::clone(&feed);
        let clock_us = Arc::new(AtomicU64::new(0));
        let recorder_clock = Arc::clone(&clock_us);
        let rec = NativeRecorder::with_factories(
            &root,
            Box::new(|| Ok(Box::new(MarkerTranscriber) as Box<dyn Transcriber>)),
            Box::new(move |_request: &StartRequest, _clock: Instant| {
                let fresh = Arc::new(Feed::default());
                *lock(&factory_feed) = Arc::clone(&fresh);
                Ok(SourcePair {
                    microphone: Some(Box::new(FeedSource {
                        feed: fresh,
                        stopped: false,
                    })),
                    system: None,
                })
            }),
        )
        .with_capture_clock(Arc::new(move || recorder_clock.load(Ordering::SeqCst)));
        Ok(Self {
            _dir: dir,
            root,
            rec,
            feed,
            clock_us,
            started: Mutex::new(Vec::new()),
            wait_for_packets,
        })
    }

    fn deliver(&self, samples: Vec<f32>, wait: bool) -> Value {
        let feed = Arc::clone(&lock(&self.feed));
        let arrival_us = {
            let length_us = (samples.len() as u64) * 1_000_000 / u64::from(RATE);
            self.clock_us.fetch_add(length_us, Ordering::SeqCst) + length_us
        };
        feed.push(Packet {
            source: Source::Microphone,
            samples,
            sample_rate: RATE,
            pts_us: None,
            arrival_us,
            resumed: false,
        });
        if !wait {
            return json!({ "result": "queued" });
        }
        let deadline = Instant::now() + HANDLE_DEADLINE;
        while !feed.handled() {
            if Instant::now() > deadline {
                return json!({ "result": "not-handled" });
            }
            thread::sleep(Duration::from_millis(1));
        }
        json!({ "result": "handled" })
    }

    /// What the finished folder says: status, the microphone track, and any
    /// transcript word whose timestamp does not point at its own tone.
    fn inspect(&self, id: &RecordingId) -> Value {
        let folder = self.root.join(id.as_str());
        let manifest: Value = fs::read_to_string(folder.join("manifest.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        let samples = manifest["microphone"]["samples"].as_u64().unwrap_or(0);
        let gaps = match &manifest["microphone"]["gaps"] {
            Value::Null => json!([]),
            other => other.clone(),
        };
        let wav = read_wav(&folder.join("microphone.wav"));
        let mut words = 0;
        let mut misaligned = Vec::new();
        let transcript = fs::read_to_string(folder.join("transcript.ndjson")).unwrap_or_default();
        for line in transcript.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                misaligned.push(json!({ "unparsable": line }));
                continue;
            };
            for word in entry["text"].as_str().unwrap_or("").split_whitespace() {
                let Some((amp, at)) = word
                    .strip_prefix('a')
                    .and_then(|rest| rest.split_once('@'))
                    .and_then(|(a, t)| Some((a.parse::<i32>().ok()?, t.parse::<usize>().ok()?)))
                else {
                    continue;
                };
                words += 1;
                let index = at * SAMPLES_PER_MS + 32;
                let heard = wav
                    .get(index)
                    .map(|s| ((f32::from(*s).abs() / 32_767.0) * 100.0).round() as i32);
                if heard.is_none_or(|h| (h - amp).abs() > 1) {
                    misaligned.push(json!({ "word": word, "wav_amp_at_word": heard }));
                }
            }
        }
        json!({
            "result": "ok",
            "status": manifest["status"],
            "samples": samples,
            "gaps": gaps,
            "words": words,
            "misaligned": misaligned,
        })
    }

    fn apply(&self, action: Act) -> Value {
        match action {
            Act::Start => {
                let result = self.rec.start(&StartRequest::default());
                if let Ok(id) = &result {
                    let mut started = lock(&self.started);
                    let duplicate = started.contains(id);
                    started.push(id.clone());
                    return json!({ "result": "ok", "duplicate_id": duplicate });
                }
                json!({ "result": result_kind(&result) })
            }
            Act::Speak { amp } => {
                let level = amp as f32 / 100.0;
                let mut samples = Vec::with_capacity(RATE as usize);
                for i in 0..(400 * SAMPLES_PER_MS) {
                    samples.push(if i % 2 == 0 { level } else { -level });
                }
                samples.resize(1000 * SAMPLES_PER_MS, 0.0);
                self.deliver(samples, self.wait_for_packets)
            }
            Act::Silence { secs } => self.deliver(
                vec![0.0; secs as usize * RATE as usize],
                self.wait_for_packets,
            ),
            Act::Stall { secs } => {
                self.clock_us
                    .fetch_add(u64::from(secs) * 1_000_000, Ordering::SeqCst);
                json!({ "result": "stalled" })
            }
            Act::Pause | Act::Resume => {
                let Some(id) = current_id(&self.rec) else {
                    return json!({ "result": "no-active" });
                };
                let result = if action == Act::Pause {
                    self.rec.pause(&id)
                } else {
                    self.rec.resume(&id)
                };
                json!({ "result": result_kind(&result) })
            }
            Act::Stop => {
                let Some(id) = current_id(&self.rec) else {
                    return json!({ "result": "no-active" });
                };
                match self.rec.stop(&id) {
                    Ok(report) if report.id == id => self.inspect(&id),
                    Ok(_) => json!({ "result": "wrong-id" }),
                    Err(error) => json!({ "result": err_kind(&error) }),
                }
            }
            Act::StopPrevious => {
                let active = current_id(&self.rec);
                let target = {
                    let started = lock(&self.started);
                    match &active {
                        Some(current) => started.iter().rev().find(|id| *id != current).cloned(),
                        None => started.last().cloned(),
                    }
                };
                let Some(target) = target else {
                    return json!({ "result": "no-previous" });
                };
                let result = self.rec.stop(&target);
                let still = current_id(&self.rec);
                json!({ "result": result_kind(&result), "active_kept": active == still })
            }
            Act::PauseUnknown => {
                let unknown = RecordingId::new("1-1").expect("valid id");
                json!({ "result": result_kind(&self.rec.pause(&unknown)) })
            }
        }
    }

    /// Folder statuses on disk, by status name.
    fn folder_statuses(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let status = fs::read_to_string(entry.path().join("manifest.json"))
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v["status"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "missing".to_owned());
                out.push(status);
            }
        }
        out.sort();
        out
    }
}

fn read_wav(path: &Path) -> Vec<i16> {
    hound::WavReader::open(path)
        .map(|mut reader| reader.samples::<i16>().filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub struct RecHost {
    parallel: bool,
}

impl Host for RecHost {
    type App = RecApp;
    type Action = Act;
    type Reply = Value;
    type Snap = Value;

    fn open(&self, ctx: &HostCtx) -> Result<RecApp, Failure> {
        RecApp::open(ctx, !self.parallel)
    }

    fn act(&self, app: &mut RecApp, action: Act, _ctx: &HostCtx) -> Result<Value, Failure> {
        Ok(app.apply(action))
    }

    fn round(
        &self,
        app: &mut RecApp,
        actions: Vec<Act>,
        _ctx: &HostCtx,
    ) -> Result<Vec<Value>, Failure> {
        if self.parallel {
            parallel_round(app, actions, |app, action| Ok(app.apply(action)))
        } else {
            Ok(actions.into_iter().map(|a| app.apply(a)).collect())
        }
    }

    fn observe(&self, app: &RecApp, _ctx: &HostCtx) -> Option<Value> {
        let status = match app.rec.status() {
            Ok(RecorderStatus::Idle) => "idle",
            Ok(RecorderStatus::Starting(_)) => "starting",
            Ok(RecorderStatus::Recording { .. }) => "recording",
            Ok(RecorderStatus::Finishing(_)) => "finishing",
            Err(_) => "error",
        };
        Some(json!({ "status": status, "folders": app.folder_statuses() }))
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TimelineState {
    active: bool,
    paused: bool,
    /// Milliseconds the device delivered while not paused, this recording.
    unpaused_ms: u64,
    /// Milliseconds the device delivered while paused, this recording.
    paused_ms: u64,
    /// The device stalled at least once this recording.
    stalled: bool,
    recordings: u32,
}

pub struct TimelineTest;

fn reply_result(reply: &Value) -> &str {
    reply["result"].as_str().unwrap_or("")
}

impl Test for TimelineTest {
    type State = TimelineState;
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "recorder-timeline".to_owned(),
            description: Some(
                "Start/speak/silence/pause/resume/stop on the real NativeRecorder; the folder \
                 after stop must hold only unpaused audio and transcript times must point at \
                 their audio"
                    .to_owned(),
            ),
            max_steps: Some(14),
            bug: None,
            services: None,
            hosts: vec!["rec".to_owned()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("rec", RecHost { parallel: false })
    }

    fn state(&self) -> TimelineState {
        TimelineState::default()
    }

    fn choices(&self, w: &World<'_, TimelineState>) -> Vec<Choice<Act>> {
        let mut choices = vec![Choice::exact(Act::PauseUnknown)];
        if w.state.active {
            choices.push(Choice::exact(Act::Speak { amp: 20 }).weight(2));
            choices.push(Choice::exact(Act::Speak { amp: 40 }).weight(2));
            choices.push(Choice::exact(Act::Silence { secs: 1 }));
            choices.push(Choice::exact(Act::Silence { secs: 2 }));
            choices.push(Choice::exact(Act::Stall { secs: 2 }));
            choices.push(
                Choice::exact(if w.state.paused {
                    Act::Resume
                } else {
                    Act::Pause
                })
                .weight(2),
            );
            choices.push(Choice::exact(Act::Stop).weight(2));
            choices.push(Choice::exact(Act::Start));
        } else {
            choices.push(Choice::exact(Act::Start).weight(4));
        }
        let previous = if w.state.active {
            w.state.recordings > 1
        } else {
            w.state.recordings > 0
        };
        if previous {
            choices.push(Choice::exact(Act::StopPrevious));
        }
        choices
    }

    fn act(&self, w: &mut World<'_, TimelineState>, action: Act) -> Result<(), Failure> {
        w.send("rec", action);
        Ok(())
    }

    fn reply(
        &self,
        w: &mut World<'_, TimelineState>,
        sent: &Sent,
        reply: Value,
    ) -> Result<(), Failure> {
        let action: Act = sent
            .decode()
            .map_err(|e| Failure::assert("decode", e.to_string()))?;
        let result = reply_result(&reply).to_owned();
        match action {
            Act::Start => {
                if w.state.active {
                    tear_host::expect_eq!("start-while-active-is-busy", result, "busy");
                } else {
                    tear_host::expect_eq!("start-when-idle-ok", result, "ok");
                    tear_host::expect_eq!(
                        "recording-ids-unique",
                        reply["duplicate_id"].clone(),
                        json!(false)
                    );
                    w.state.active = true;
                    w.state.paused = false;
                    w.state.unpaused_ms = 0;
                    w.state.paused_ms = 0;
                    w.state.stalled = false;
                    w.state.recordings += 1;
                }
            }
            Act::Speak { .. } | Act::Silence { .. } => {
                tear_host::expect_eq!("packet-handled", result, "handled");
                let ms = match action {
                    Act::Silence { secs } => u64::from(secs) * 1000,
                    _ => 1000,
                };
                if w.state.paused {
                    w.state.paused_ms += ms;
                } else {
                    w.state.unpaused_ms += ms;
                }
            }
            Act::Pause | Act::Resume => {
                tear_host::expect_eq!("pause-resume-active-ok", result, "ok");
                w.state.paused = action == Act::Pause;
            }
            Act::Stall { .. } => {
                tear_host::expect_eq!("stall-accepted", result, "stalled");
                w.state.stalled = true;
            }
            Act::PauseUnknown => {
                tear_host::expect_eq!("pause-unknown-id-rejected", result, "not-recording");
            }
            Act::StopPrevious => {
                let want = if w.state.active {
                    "not-recording"
                } else {
                    "ok"
                };
                tear_host::expect_eq!("stop-previous-scoped", result, want);
                tear_host::expect_eq!(
                    "stop-previous-keeps-active",
                    reply["active_kept"].clone(),
                    json!(true)
                );
            }
            Act::Stop => {
                tear_host::expect_eq!("stop-active-ok", result, "ok");
                let has_audio = w.state.unpaused_ms > 0;
                let want_status = if has_audio { "complete" } else { "failed" };
                tear_host::expect_eq!("final-status", reply["status"].clone(), json!(want_status));
                let written = json!(w.state.unpaused_ms * SAMPLES_PER_MS as u64);
                if !w.state.stalled {
                    tear_host::expect_eq!(
                        "only-unpaused-audio-written",
                        reply["samples"].clone(),
                        written
                    );
                    tear_host::expect_eq!(
                        "no-padding-for-a-continuous-device",
                        reply["gaps"].clone(),
                        json!([])
                    );
                }
                tear_host::expect_eq!(
                    "transcript-times-point-at-their-audio",
                    reply["misaligned"].clone(),
                    json!([])
                );
                w.state.active = false;
                w.state.paused = false;
            }
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, TimelineState>) -> Result<(), Failure> {
        let app = w.app::<RecApp>("rec");
        let recording = matches!(app.rec.status(), Ok(RecorderStatus::Recording { .. }));
        tear_host::expect_eq!("status-matches-lifecycle", recording, w.state.active);
        if let Some(id) = current_id(&app.rec) {
            tear_host::expect_eq!("paused-flag", app.rec.is_paused(&id), w.state.paused);
        }
        Ok(())
    }
}

pub struct RaceTest;

impl Test for RaceTest {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "recorder-lifecycle-race".to_owned(),
            description: Some(
                "Two lifecycle calls at once on the real NativeRecorder; at quiet the recorder \
                 is idle or recording and the folders agree"
                    .to_owned(),
            ),
            max_steps: Some(12),
            bug: None,
            services: None,
            hosts: vec!["rec".to_owned()],
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("rec", RecHost { parallel: true })
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<Act>> {
        vec![
            Choice::exact(Act::Start).weight(3),
            Choice::exact(Act::Stop).weight(3),
            Choice::exact(Act::StopPrevious),
            Choice::exact(Act::Pause),
            Choice::exact(Act::Resume),
            Choice::exact(Act::Speak { amp: 30 }).weight(2),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("rec", action);
        Ok(())
    }

    fn reply(&self, _w: &mut World<'_, ()>, sent: &Sent, reply: Value) -> Result<(), Failure> {
        let action: Act = sent
            .decode()
            .map_err(|e| Failure::assert("decode", e.to_string()))?;
        let result = reply_result(&reply);
        let allowed: &[&str] = match action {
            Act::Start => &["ok", "busy"],
            Act::Stop => &["ok", "no-active", "not-recording"],
            Act::StopPrevious => &["ok", "not-recording", "no-previous"],
            Act::Pause | Act::Resume => &["ok", "no-active", "not-recording"],
            Act::Speak { .. } => &["queued", "handled", "not-handled"],
            _ => &[],
        };
        if !allowed.contains(&result) {
            return Err(Failure::assert(
                "reply-kind-allowed",
                format!("{action:?} replied {reply}"),
            ));
        }
        if action == Act::Start && result == "ok" {
            tear_host::expect_eq!(
                "recording-ids-unique",
                reply["duplicate_id"].clone(),
                json!(false)
            );
        }
        if action == Act::Stop && result == "ok" {
            let status = reply["status"].as_str().unwrap_or("");
            if !["complete", "failed"].contains(&status) {
                return Err(Failure::assert(
                    "stopped-folder-terminal",
                    format!("stop returned ok but the folder says {status:?}"),
                ));
            }
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<RecApp>("rec");
        let status = app.rec.status();
        let settled = matches!(
            status,
            Ok(RecorderStatus::Idle | RecorderStatus::Recording { .. })
        );
        if !settled {
            return Err(Failure::assert(
                "settles-idle-or-recording",
                format!("at quiet the recorder is {status:?}"),
            ));
        }
        let live: usize = app
            .folder_statuses()
            .iter()
            .filter(|s| ["starting", "recording", "transcribing"].contains(&s.as_str()))
            .count();
        let want = usize::from(matches!(status, Ok(RecorderStatus::Recording { .. })));
        tear_host::expect_eq!("live-folders-match-status", live, want);
        let started = lock(&app.started);
        let unique: BTreeSet<&RecordingId> = started.iter().collect();
        tear_host::expect_eq!("started-ids-distinct", unique.len(), started.len());
        Ok(())
    }
}

fn main() {
    let tests: Vec<Box<dyn ErasedTest>> = vec![Box::new(TimelineTest), Box::new(RaceTest)];
    if let Err(err) = serve_tests(tests) {
        eprintln!("sidenote-tear-recorder: {err}");
        std::process::exit(1);
    }
}
