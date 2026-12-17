//! Windows per-application audio capture through WASAPI process loopback.
//!
//! Adapted from Hex `src/meeting/windows/process_loopback.rs` (MIT); see ADR
//! 0011. Each of the app's root processes has its own stream, which opens on
//! its own thread so [`AudioSource::recv`] never waits for one. A root that
//! fails is retried alone while the others keep recording; the source reports
//! `Failed` only when every root has failed. An app that is not running
//! yields silence and is picked up when it starts; the choice never falls
//! back to all computer audio.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE, WAIT_FAILED};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVE_FORMAT_PCM, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, PCWSTR, Ref, implement};

use super::app_sessions::{RunningProcess, process_started, running_processes};
use super::loopback::To16k;
use super::mixer::{Lane, Mixed, Mixer};
use super::{AudioSource, Packet, SourceEvent};
use crate::{ASR_SAMPLE_RATE, RecorderError, Source};

/// The first Windows build Microsoft documents process loopback for
/// (`AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS`, minimum supported client).
const MIN_BUILD: u32 = 20_348;
/// Audio buffered for the source, however many roots the app has.
const QUEUE_CAPACITY: usize = 512;
/// How often the source checks that the app's processes have not changed.
const ROUTE_CHECK: Duration = Duration::from_secs(2);
/// How long one ActivateAudioInterfaceAsync may take to complete.
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(3);
/// How often a waiting activation checks whether its stream was given up.
const STOP_CHECK: Duration = Duration::from_millis(50);
/// How long opening one root, activation included, may take.
const OPEN_TIMEOUT: Duration = Duration::from_secs(6);
/// The wait before a failed root is opened again. It doubles up to the
/// longest, and starts over once a stream has run for that long.
const RETRY_INITIAL: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// The stream's buffer, and shared mode's periodicity.
const BUFFER_HNS: i64 = 200_000;
const PERIODICITY_HNS: i64 = 0;
/// How long the capture thread waits for a packet before checking its stop.
const EVENT_WAIT_MS: u32 = 100;
const CHANNELS: u16 = 2;
const BITS_PER_SAMPLE: u16 = 16;
/// The rates requested, in order: process loopback has no mix format to read,
/// so the stream is opened with a plain 16-bit stereo format the engine
/// converts into, and 44.1 kHz stands in for a device that refuses 48 kHz.
const RATES: [u32; 2] = [48_000, 44_100];

/// Whether this Windows can capture one application's audio.
pub(crate) fn supported() -> bool {
    windows_build() >= MIN_BUILD
}

/// The running Windows build, or 0 when it cannot be read. `RtlGetVersion`
/// reports the real one; `GetVersionEx` answers for the app's manifest.
fn windows_build() -> u32 {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure is this call's own and carries its size.
    if unsafe { RtlGetVersion(&mut version) }.is_ok() {
        version.dwBuildNumber
    } else {
        0
    }
}

/// The system track's audio from one application, through WASAPI process
/// loopback. Packets are mono at [`ASR_SAMPLE_RATE`].
pub struct ProcessLoopbackCapture {
    /// The application's executable file name, lowercased.
    id: String,
    /// The app's process-tree roots, each with its own stream.
    roots: Vec<Root>,
    /// Runs one root's stream on its own thread.
    run: RunStream,
    /// Audio left by roots that exited.
    ended: Vec<Lane>,
    /// Every stream's audio. The sender is kept for new streams, so the
    /// channel never disconnects.
    sender: SyncSender<Buffer>,
    buffers: Receiver<Buffer>,
    route_checked: Instant,
    /// Places the separate root streams by capture time on the shared capture
    /// clock, which packet arrivals are stamped on.
    mixer: Mixer,
    /// A failure behind audio already returned; reported next.
    failure: Option<String>,
    stopped: bool,
    failed: bool,
}

impl ProcessLoopbackCapture {
    /// Starts one process loopback per current root of `id`, or an empty
    /// source when the application is not running. Opening failures are
    /// reported by `recv`, never widened to all audio. A Windows without
    /// process loopback is refused here.
    pub fn open(id: &str, clock: Instant) -> Result<Self, RecorderError> {
        Self::open_on(windows_build(), id, clock, capture)
    }

    fn open_on(
        build: u32,
        id: &str,
        clock: Instant,
        run: RunStream,
    ) -> Result<Self, RecorderError> {
        if build < MIN_BUILD {
            return Err(RecorderError::Unavailable(
                "recording one app needs Windows 11; choose All system audio in Settings"
                    .to_owned(),
            ));
        }
        let (sender, buffers) = mpsc::sync_channel(QUEUE_CAPACITY);
        let mut source = Self {
            id: id.to_owned(),
            roots: Vec::new(),
            run,
            ended: Vec::new(),
            sender,
            buffers,
            route_checked: Instant::now(),
            mixer: Mixer::new(clock),
            failure: None,
            stopped: false,
            failed: false,
        };
        source.set_roots(&root_processes(id).unwrap_or_default());
        Ok(source)
    }

    /// Starts streams for new roots and ends those of roots that exited,
    /// leaving the rest running.
    fn set_roots(&mut self, pids: &[u32]) {
        self.drain();
        let (kept, exited) = std::mem::take(&mut self.roots)
            .into_iter()
            .partition::<Vec<_>, _>(|root| pids.contains(&root.pid));
        self.roots = kept;
        for root in exited {
            root.give_up();
            self.ended.push(root.lane);
        }
        for &pid in pids {
            if !self.roots.iter().any(|root| root.pid == pid) {
                self.roots
                    .push(Root::start(pid, self.run, self.sender.clone()));
            }
        }
    }

    /// Moves every root along: finished opens start running, failed streams
    /// wait, and waiting ones open again.
    fn advance(&mut self) {
        for index in 0..self.roots.len() {
            if let Some(error) = self.roots[index].poll() {
                self.drain();
                self.roots[index].fail(error);
            }
            self.roots[index].retry(self.run, &self.sender);
        }
    }

    /// Why nothing is being recorded, once every root has failed.
    fn all_failed(&self) -> Option<String> {
        let errors = self.roots.iter().map(|root| root.error.as_ref());
        errors
            .collect::<Option<Vec<_>>>()?
            .first()
            .cloned()
            .cloned()
    }

    /// Ends every stream and reports `message` once.
    fn fail(&mut self, message: String) -> SourceEvent {
        self.stop_captures();
        self.failed = true;
        SourceEvent::Failed(message)
    }

    /// Ends every stream. Running ones are joined; one still opening ends by
    /// itself without recording, so a slow open cannot delay a stop.
    fn stop_captures(&mut self) {
        for root in &self.roots {
            root.give_up();
        }
        for root in self.roots.drain(..) {
            if matches!(root.state, State::Running(_))
                && let Some(worker) = root.worker
            {
                let _ = worker.join();
            }
        }
    }

    /// Puts one buffer on its root's lane. A stream reports its rate before it
    /// sends audio, so polling finds it.
    fn take(&mut self, buffer: &Buffer) {
        let Some(root) = self.roots.iter_mut().find(|root| root.pid == buffer.pid) else {
            return;
        };
        root.poll_open();
        if let State::Running(resample) = &mut root.state {
            let samples = resample.push(&buffer.samples);
            self.mixer.place(&mut root.lane, buffer.finished, &samples);
        }
    }

    fn drain(&mut self) {
        while let Ok(buffer) = self.buffers.try_recv() {
            self.take(&buffer);
        }
    }

    /// Mixes what has been captured: the part that is ready, or `all` of it.
    fn mix(&mut self, all: bool) -> Option<SourceEvent> {
        self.drain();
        self.ended.retain(|lane| !lane.is_empty());
        let roots = self.roots.iter_mut().filter_map(|root| {
            let running = matches!(root.state, State::Running(_));
            (running || !root.lane.is_empty()).then_some(&mut root.lane)
        });
        let mut lanes = roots.chain(&mut self.ended).collect::<Vec<_>>();
        let mixed = if all {
            self.mixer.flush(&mut lanes)
        } else {
            self.mixer.mix(&mut lanes, Instant::now())
        };
        mixed.map(packet)
    }
}

fn packet(mixed: Mixed) -> SourceEvent {
    SourceEvent::Packet(Packet {
        source: Source::System,
        samples: mixed.samples,
        sample_rate: ASR_SAMPLE_RATE,
        pts_us: None,
        arrival_us: mixed.finished_us,
        resumed: false,
    })
}

impl AudioSource for ProcessLoopbackCapture {
    fn source(&self) -> Source {
        Source::System
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if self.stopped || self.failed {
            return SourceEvent::Ended;
        }
        if let Some(error) = self.failure.take() {
            return self.fail(error);
        }
        self.advance();
        if let Some(error) = self.all_failed() {
            let Some(rest) = self.mix(true) else {
                return self.fail(error);
            };
            self.failure = Some(error);
            return rest;
        }
        if self.route_checked.elapsed() >= ROUTE_CHECK {
            self.route_checked = Instant::now();
            if let Some(pids) = root_processes(&self.id) {
                self.set_roots(&pids);
            }
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let idle = match self.buffers.recv_timeout(remaining) {
                Ok(buffer) => {
                    self.take(&buffer);
                    false
                }
                Err(_) => true,
            };
            if let Some(mixed) = self.mix(timeout.is_zero()) {
                return mixed;
            }
            if idle || Instant::now() >= deadline {
                return SourceEvent::Timeout;
            }
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.stop_captures();
    }
}

impl Drop for ProcessLoopbackCapture {
    fn drop(&mut self) {
        self.stop_captures();
    }
}

/// Opens and runs one root's stream until it is told to stop or fails.
type RunStream = fn(u32, &Link);

/// One packet of a root's audio, mono at the stream's own rate.
struct Buffer {
    pid: u32,
    /// When its last sample was captured.
    finished: Instant,
    samples: Vec<f32>,
}

/// What a stream's thread shares with the source.
struct Link {
    audio: SyncSender<Buffer>,
    /// The stream's rate once it runs, then why it failed.
    status: Sender<Result<u32, String>>,
    stop: Arc<AtomicBool>,
}

/// One of the app's root processes and its stream.
struct Root {
    pid: u32,
    state: State,
    /// Audio not mixed yet. It outlives the stream that captured it.
    lane: Lane,
    /// Why the last stream failed, until another one runs.
    error: Option<String>,
    status: Receiver<Result<u32, String>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    /// When the state began.
    since: Instant,
    retry_delay: Duration,
}

enum State {
    Opening,
    Running(To16k),
    /// Failed, and opened again after the retry delay.
    Waiting,
}

impl Root {
    /// Starts the root's stream on its own thread, without waiting for it.
    fn start(pid: u32, run: RunStream, audio: SyncSender<Buffer>) -> Self {
        let (status_sender, status) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let link = Link {
            audio,
            status: status_sender.clone(),
            stop: stop.clone(),
        };
        let worker = thread::Builder::new()
            .name("sidenote-app-loopback".into())
            .spawn(move || run(pid, &link))
            .map_err(|error| {
                let _ = status_sender.send(Err(format!(
                    "could not start the app loopback thread: {error}"
                )));
            })
            .ok();
        Self {
            pid,
            state: State::Opening,
            lane: Lane::default(),
            error: None,
            status,
            stop,
            worker,
            since: Instant::now(),
            retry_delay: RETRY_INITIAL,
        }
    }

    /// Why the stream just failed, if it did.
    fn poll(&mut self) -> Option<String> {
        if let Some(error) = self.poll_open() {
            return Some(error);
        }
        if !matches!(self.state, State::Running(_)) {
            return None;
        }
        match self.status.try_recv() {
            Ok(Err(error)) => Some(error),
            Err(TryRecvError::Disconnected) => {
                Some("the app's loopback stream ended unexpectedly".to_owned())
            }
            Ok(Ok(_)) | Err(TryRecvError::Empty) => None,
        }
    }

    /// Starts taking audio from a stream that finished opening. Returns why
    /// it could not open.
    fn poll_open(&mut self) -> Option<String> {
        if !matches!(self.state, State::Opening) {
            return None;
        }
        match self.status.try_recv() {
            Ok(Ok(rate)) => {
                let Some(resample) = To16k::new(rate) else {
                    return Some(format!("unsupported process loopback sample rate {rate}"));
                };
                self.state = State::Running(resample);
                self.since = Instant::now();
                self.error = None;
                None
            }
            Ok(Err(error)) => Some(error),
            Err(TryRecvError::Empty) if self.since.elapsed() < OPEN_TIMEOUT => None,
            Err(_) => Some("the app's loopback stream did not start in time".to_owned()),
        }
    }

    /// Gives the stream up and waits before another.
    fn fail(&mut self, error: String) {
        self.give_up();
        if matches!(self.state, State::Running(_)) && self.since.elapsed() >= RETRY_MAX {
            self.retry_delay = RETRY_INITIAL;
        }
        self.state = State::Waiting;
        self.since = Instant::now();
        self.error = Some(error);
    }

    /// Opens a failed root again once its wait is over and its last stream's
    /// thread has ended, so a hung open never piles up threads.
    fn retry(&mut self, run: RunStream, audio: &SyncSender<Buffer>) {
        if matches!(self.state, State::Waiting)
            && self.since.elapsed() >= self.retry_delay
            && self.worker.as_ref().is_none_or(JoinHandle::is_finished)
        {
            *self = Self {
                lane: std::mem::take(&mut self.lane),
                error: self.error.take(),
                retry_delay: self.retry_delay.saturating_mul(2).min(RETRY_MAX),
                ..Self::start(self.pid, run, audio.clone())
            };
        }
    }

    fn give_up(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Runs one root's process loopback: activation, initialization, and its
/// packets, all in this thread's COM apartment.
fn capture(pid: u32, link: &Link) {
    // SAFETY: Joins this thread to the multithreaded apartment. A thread already in it gets S_FALSE, which still needs the CoUninitialize below.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    if let Err(error) = run_capture(pid, link) {
        let _ = link.status.send(Err(error));
    }
    if initialized {
        // SAFETY: Balances the successful CoInitializeEx above on this thread, after every COM object this thread made has dropped.
        unsafe { CoUninitialize() };
    }
}

/// Records one root until it stops or fails, dropping its COM objects before
/// it returns.
fn run_capture(pid: u32, link: &Link) -> Result<(), String> {
    let opened = open(pid, &link.stop)?;
    let _ = link.status.send(Ok(opened.format.nSamplesPerSec));
    let result = pump(&opened.capture, &opened.format, opened.event.0, pid, link);
    // SAFETY: Stops this thread's own initialized stream before it drops.
    let _ = unsafe { opened.client.Stop() };
    result
}

/// A root's open stream: its client, its capture service, the event its
/// packets are waited on, and the format they arrive in.
struct Opened {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: OwnedEvent,
    format: WAVEFORMATEX,
}

/// Opens process loopback of the pid and starts it, trying each requested
/// rate until `stop`.
fn open(pid: u32, stop: &AtomicBool) -> Result<Opened, String> {
    let mut last = "the process could not be captured".to_owned();
    for rate in RATES {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let format = pcm_format(rate);
        // SAFETY: A fresh event owned by OwnedEvent, closed on drop.
        let event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) } {
            Ok(event) => OwnedEvent(event),
            Err(error) => {
                last = hresult("CreateEvent", &error);
                continue;
            }
        };
        let client = match activate(pid, stop) {
            Ok(client) => client,
            Err(error) => {
                last = error;
                continue;
            }
        };
        // SAFETY: The format is a valid WAVEFORMATEX for the call, and the client is this thread's own, uninitialized one.
        let initialized = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_HNS,
                PERIODICITY_HNS,
                &format,
                None,
            )
        };
        if let Err(error) = initialized {
            last = hresult("Initialize", &error);
            continue;
        }
        // SAFETY: The event outlives the stream, and no second handle is set.
        if let Err(error) = unsafe { client.SetEventHandle(event.0) } {
            last = hresult("SetEventHandle", &error);
            continue;
        }
        // SAFETY: The client was initialized, so it serves a capture client.
        let capture = match unsafe { client.GetService::<IAudioCaptureClient>() } {
            Ok(capture) => capture,
            Err(error) => {
                last = hresult("GetService", &error);
                continue;
            }
        };
        // SAFETY: The stream was initialized, so it can start.
        if let Err(error) = unsafe { client.Start() } {
            last = hresult("Start", &error);
            continue;
        }
        return Ok(Opened {
            client,
            capture,
            event,
            format,
        });
    }
    Err(last)
}

/// Delivers the stream's packets to the source until stop or a failure.
fn pump(
    capture: &IAudioCaptureClient,
    format: &WAVEFORMATEX,
    event: HANDLE,
    pid: u32,
    link: &Link,
) -> Result<(), String> {
    let block = usize::from(format.nBlockAlign);
    let channels = usize::from(format.nChannels);
    let frequency = counter_frequency();
    while !link.stop.load(Ordering::Relaxed) {
        // SAFETY: Waits on this stream's own event, with a bounded timeout so a stop is noticed without one.
        if unsafe { WaitForSingleObject(event, EVENT_WAIT_MS) } == WAIT_FAILED {
            return Err("the app's audio loopback event failed".into());
        }
        loop {
            // SAFETY: The client belongs to this thread; the sizes it returns are used as given.
            let packet = unsafe { capture.GetNextPacketSize() }
                .map_err(|error| hresult("GetNextPacketSize", &error))?;
            if packet == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0_u32;
            let mut flags = 0_u32;
            let mut counter = 0_u64;
            unsafe {
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut counter))
            }
            .map_err(|error| hresult("GetBuffer", &error))?;
            let stamped = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0;
            let length =
                Duration::from_secs_f64(f64::from(frames) / f64::from(format.nSamplesPerSec));
            let finished = finished(stamped.then_some(counter), counter_now(frequency), length);
            let frames_count = frames as usize;
            let samples = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                vec![0.0; frames_count]
            } else {
                // SAFETY: GetBuffer returned that many frames of block bytes.
                let bytes = unsafe { std::slice::from_raw_parts(data, frames_count * block) };
                mono_i16(bytes, channels)
            };
            unsafe { capture.ReleaseBuffer(frames) }
                .map_err(|error| hresult("ReleaseBuffer", &error))?;
            if samples.is_empty() {
                continue;
            }
            let _ = link.audio.try_send(Buffer {
                pid,
                finished,
                samples,
            });
        }
    }
    Ok(())
}

/// Performance counter ticks per second.
fn counter_frequency() -> i64 {
    let mut frequency = 0;
    // SAFETY: Writes this call's own local, and cannot fail since Windows XP.
    let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
    frequency.max(1)
}

/// The performance counter in 100 ns units, as GetBuffer reports it.
fn counter_now(frequency: i64) -> u64 {
    let mut ticks = 0;
    // SAFETY: Writes this call's own local, and cannot fail since Windows XP.
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    u64::try_from(i128::from(ticks) * 10_000_000 / i128::from(frequency)).unwrap_or(0)
}

/// When a packet's last sample was captured, from the counter at its first
/// one. A packet without a usable counter counts as finished now.
fn finished(first: Option<u64>, now: u64, length: Duration) -> Instant {
    let age = first
        .filter(|first| *first > 0)
        .map_or(0, |first| now.saturating_sub(first));
    let age = Duration::from_nanos(age.saturating_mul(100)).saturating_sub(length);
    let instant = Instant::now();
    instant.checked_sub(age).unwrap_or(instant)
}

/// The WAVEFORMATEX process loopback is opened with: a plain 16-bit stereo
/// PCM format, which the audio engine converts the app's audio into.
fn pcm_format(rate: u32) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: CHANNELS,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE / 8),
        nBlockAlign: CHANNELS * (BITS_PER_SAMPLE / 8),
        wBitsPerSample: BITS_PER_SAMPLE,
        cbSize: 0,
    }
}

/// Interleaved 16-bit little-endian frames, averaged to mono f32. A trailing
/// partial frame is dropped.
fn mono_i16(bytes: &[u8], channels: usize) -> Vec<f32> {
    let channels = channels.max(1);
    let (samples, _) = bytes.as_chunks::<2>();
    samples
        .chunks_exact(channels)
        .map(|frame| {
            frame
                .iter()
                .map(|sample| f32::from(i16::from_le_bytes(*sample)) / f32::from(i16::MAX))
                .sum::<f32>()
                / frame.len() as f32
        })
        .collect()
}

/// Activates a process loopback IAudioClient for the pid and waits for it.
fn activate(pid: u32, stop: &AtomicBool) -> Result<IAudioClient, String> {
    let (sender, done) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationDone(sender).into();
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let propvariant = activation_propvariant(&mut params);
    // SAFETY: The parameters outlive the call and the API copies the value before returning; the pointer is never used after it.
    let activation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*propvariant),
            &handler,
        )
    };
    activation.map_err(|error| hresult("ActivateAudioInterfaceAsync", &error))?;
    let deadline = Instant::now() + ACTIVATION_TIMEOUT;
    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        if let Ok(result) = done.recv_timeout(STOP_CHECK) {
            return result;
        }
    }
    Err("the app's loopback activation did not complete in time".to_owned())
}

/// The VT_BLOB PROPVARIANT naming the activation parameters, which
/// ActivateAudioInterfaceAsync copies before returning.
///
/// It is never dropped: PROPVARIANT's Drop runs PropVariantClear, which
/// frees a VT_BLOB's data with CoTaskMemFree, and this blob points at the
/// caller's stack. Freeing it corrupted the heap and crashed Hex every time a
/// meeting recorded one app (#2815). The value owns nothing else to release.
fn activation_propvariant(
    params: &mut AUDIOCLIENT_ACTIVATION_PARAMS,
) -> std::mem::ManuallyDrop<PROPVARIANT> {
    let blob = BLOB {
        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        pBlobData: std::ptr::from_mut(params).cast::<u8>(),
    };
    std::mem::ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { blob },
            }),
        },
    })
}

/// Process loopback's activation completion, which the API calls from its
/// own thread; it is agile because it owns nothing but a channel.
#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationDone(mpsc::Sender<Result<IAudioClient, String>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationDone_Impl {
    fn ActivateCompleted(
        &self,
        operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let result = operation
            .ok()
            .and_then(|operation| {
                let mut status = HRESULT::default();
                let mut interface: Option<IUnknown> = None;
                // SAFETY: The operation fills the status and the interface it activated; both are this call's own locals.
                unsafe { operation.GetActivateResult(&mut status, &mut interface) }?;
                status.ok()?;
                interface
                    .ok_or_else(|| windows::core::Error::from(E_FAIL))?
                    .cast::<IAudioClient>()
            })
            .map_err(|error| hresult("GetActivateResult", &error));
        let _ = self.0.send(result);
        Ok(())
    }
}

impl IAgileObject_Impl for ActivationDone_Impl {}

/// The capture event SetEventHandle signals, closed on drop.
struct OwnedEvent(HANDLE);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        // SAFETY: The handle is this struct's own, and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The process-tree roots of the app now: its processes whose parent is not
/// one of its own, so a helper and its children are captured once, and never
/// Sidenote's own process.
pub(crate) fn root_processes(id: &str) -> Option<Vec<u32>> {
    let processes = running_processes()?;
    Some(root_pids(id, &processes, std::process::id()))
}

/// The tree roots among `processes` whose executable is the id and whose
/// parent's executable is not, sorted: one loopback of a root already covers
/// its children. A parent that started after its child only reuses the pid of
/// the one that launched it. Sidenote's own pid is never a root, whatever it is named.
fn root_pids(id: &str, processes: &[RunningProcess], own_pid: u32) -> Vec<u32> {
    let started =
        |process: &RunningProcess| process.started.or_else(|| process_started(process.pid));
    let covered = |child: &RunningProcess| {
        processes.iter().any(|parent| {
            parent.pid == child.parent
                && parent.name.eq_ignore_ascii_case(id)
                && started(parent)
                    .zip(started(child))
                    .is_none_or(|(parent, child)| parent <= child)
        })
    };
    let mut roots = processes
        .iter()
        .filter(|process| {
            process.name.eq_ignore_ascii_case(id)
                && process.pid != 0
                && process.parent != process.pid
                && process.pid != own_pid
                && !covered(process)
        })
        .map(|process| process.pid)
        .collect::<Vec<_>>();
    roots.sort_unstable();
    roots.dedup();
    roots
}

fn hresult(step: &str, error: &windows::core::Error) -> String {
    format!(
        "{step} failed: {} ({:#010x})",
        error.message(),
        error.code().0 as u32
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn process(pid: u32, parent: u32, name: &str) -> RunningProcess {
        RunningProcess {
            pid,
            parent,
            name: name.into(),
            started: Some(1),
        }
    }

    #[test]
    fn the_roots_of_an_app_are_its_processes_whose_parent_is_not_its_own() {
        let processes = [
            process(100, 4, "explorer.exe"),
            process(200, 4, "ms-teams.exe"),
            process(201, 200, "ms-teams.exe"),
            process(202, 201, "ms-teams.exe"),
            process(300, 4, "ms-teams.exe"),
            process(400, 200, "msedgewebview2.exe"),
        ];
        assert_eq!(root_pids("ms-teams.exe", &processes, 9_000), vec![200, 300]);
    }

    #[test]
    fn the_executable_matches_regardless_of_case_and_only_exactly() {
        let processes = [
            process(10, 4, "MS-Teams.EXE"),
            process(11, 10, "ms-teams.exe"),
            process(12, 4, "ms-teams-helper.exe"),
            process(13, 4, "teams.exe"),
        ];
        assert_eq!(root_pids("ms-teams.exe", &processes, 9_000), vec![10]);
        assert_eq!(root_pids("slack.exe", &processes, 9_000), Vec::<u32>::new());
    }

    #[test]
    fn an_orphan_whose_parent_has_exited_is_a_root() {
        let processes = [process(50, 999, "zoom.exe"), process(51, 50, "zoom.exe")];
        assert_eq!(root_pids("zoom.exe", &processes, 9_000), vec![50]);
    }

    #[test]
    fn a_later_process_with_the_launchers_pid_does_not_cover_an_orphan() {
        let mut processes = [process(50, 4, "zoom.exe"), process(51, 50, "zoom.exe")];
        processes[0].started = Some(9);
        assert_eq!(root_pids("zoom.exe", &processes, 9_000), vec![50, 51]);
    }

    #[test]
    fn sidenote_is_never_a_part_of_a_capture_target() {
        let processes = [
            process(60, 4, "chrome.exe"),
            process(61, 60, "chrome.exe"),
            process(70, 60, "sidenote.exe"),
        ];
        assert_eq!(
            root_pids("chrome.exe", &processes, 60),
            Vec::<u32>::new(),
            "the only root is Sidenote's own pid"
        );
    }

    #[test]
    fn pcm16_mono_downmixes_interleaved_stereo() {
        let stereo = [0, 0, 255, 127, 0, 128, 1, 0];
        let mono = mono_i16(&stereo, 2);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.5).abs() < 0.0001);
        assert!((mono[1] - -0.49997).abs() < 0.001);
    }

    const HEALTHY: u32 = 1;
    const REFUSED: u32 = 2;
    const HUNG: u32 = 3;
    const FLAKY: u32 = 4;

    /// Stands in for WASAPI: each pid names how its stream behaves.
    fn fake_stream(pid: u32, link: &Link) {
        static FLAKY_OPENS: AtomicU32 = AtomicU32::new(0);
        match pid {
            REFUSED => return link.status.send(Err("refused".to_owned())).unwrap(),
            HUNG => return thread::sleep(Duration::from_secs(4)),
            FLAKY if FLAKY_OPENS.fetch_add(1, Ordering::Relaxed) == 0 => {
                return link.status.send(Err("not yet".to_owned())).unwrap();
            }
            _ => {}
        }
        let _ = link.status.send(Ok(48_000));
        while !link.stop.load(Ordering::Relaxed) {
            let _ = link.audio.try_send(Buffer {
                pid,
                finished: Instant::now(),
                samples: vec![0.25; 480],
            });
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// A source of fake streams that never looks at the real process list.
    fn source_with_roots(pids: &[u32]) -> ProcessLoopbackCapture {
        let mut source = ProcessLoopbackCapture::open_on(
            MIN_BUILD,
            "no-such-app.exe",
            Instant::now(),
            fake_stream,
        )
        .unwrap();
        source.route_checked = Instant::now() + Duration::from_secs(3_600);
        source.set_roots(pids);
        source
    }

    fn samples_within(source: &mut ProcessLoopbackCapture, time: Duration) -> usize {
        let until = Instant::now() + time;
        let mut samples = 0;
        while Instant::now() < until {
            match source.recv(Duration::from_millis(20)) {
                SourceEvent::Packet(packet) => samples += packet.samples.len(),
                SourceEvent::Timeout => {}
                event => panic!("the healthy root stopped: {event:?}"),
            }
        }
        samples
    }

    #[test]
    fn a_root_that_refuses_loopback_does_not_stop_a_healthy_one() {
        let mut source = source_with_roots(&[REFUSED, HEALTHY]);
        assert!(samples_within(&mut source, Duration::from_millis(1_500)) > 1_600);
        assert_eq!(source.roots[0].error.as_deref(), Some("refused"));
        assert!(matches!(source.roots[1].state, State::Running(_)));
    }

    #[test]
    fn only_the_failed_root_is_opened_again() {
        let mut source = source_with_roots(&[FLAKY, HEALTHY]);
        let until = Instant::now() + Duration::from_secs(10);
        while !matches!(source.roots[0].state, State::Running(_)) && Instant::now() < until {
            samples_within(&mut source, Duration::from_millis(50));
        }
        assert!(matches!(source.roots[0].state, State::Running(_)));
        assert_eq!(source.roots[0].error, None);
        assert_eq!(source.roots[1].retry_delay, RETRY_INITIAL);
    }

    #[test]
    fn the_source_fails_once_every_root_has_failed() {
        let mut source = source_with_roots(&[REFUSED]);
        let event = loop {
            match source.recv(Duration::from_millis(5)) {
                SourceEvent::Timeout => {}
                event => break event,
            }
        };
        assert_eq!(event, SourceEvent::Failed("refused".to_owned()));
        assert_eq!(source.recv(Duration::ZERO), SourceEvent::Ended);
    }

    #[test]
    fn a_slow_open_blocks_neither_the_capture_loop_nor_a_stop() {
        let started = Instant::now();
        let mut source = source_with_roots(&[HUNG, HUNG + 100]);
        assert!(samples_within(&mut source, Duration::from_millis(500)) > 0);
        source.stop();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(source.recv(Duration::ZERO), SourceEvent::Ended);
    }

    #[test]
    fn a_root_that_exits_leaves_the_others_running() {
        let mut source = source_with_roots(&[HEALTHY, 50]);
        samples_within(&mut source, Duration::from_millis(200));
        let since = source.roots[0].since;
        source.set_roots(&[HEALTHY, 60]);
        samples_within(&mut source, Duration::from_millis(200));
        let pids = source.roots.iter().map(|root| root.pid).collect::<Vec<_>>();
        assert_eq!(pids, [HEALTHY, 60]);
        assert_eq!(source.roots[0].since, since, "not opened again");
    }

    #[test]
    fn windows_before_the_documented_build_is_refused() {
        for (build, refused) in [(0, true), (19_045, true), (20_347, true), (20_348, false)] {
            let opened =
                ProcessLoopbackCapture::open_on(build, "x.exe", Instant::now(), fake_stream);
            assert_eq!(
                matches!(opened, Err(RecorderError::Unavailable(_))),
                refused,
                "{build}"
            );
        }
        assert!(windows_build() > 0);
    }

    #[test]
    fn a_packet_is_stamped_from_the_counter_at_its_first_sample() {
        let length = Duration::from_millis(10);
        let age = |first| finished(first, 50_000_000, length).elapsed();
        assert!(age(Some(20_000_000)) >= Duration::from_millis(2_990));
        assert!(age(Some(20_000_000)) < Duration::from_millis(3_990));
        for unusable in [None, Some(0), Some(60_000_000)] {
            assert!(age(unusable) < Duration::from_secs(1), "{unusable:?}");
        }
    }

    /// A source with one running stream the test feeds through the returned
    /// sender.
    fn source_with_one_stream() -> (ProcessLoopbackCapture, Sender<Result<u32, String>>) {
        let mut source = source_with_roots(&[]);
        let (status_sender, status) = mpsc::channel();
        source.roots.push(Root {
            pid: 0,
            state: State::Running(To16k::new(48_000).unwrap()),
            lane: Lane::default(),
            error: None,
            status,
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
            since: Instant::now(),
            retry_delay: RETRY_INITIAL,
        });
        (source, status_sender)
    }

    #[test]
    fn a_short_burst_is_kept_when_audio_stops_arriving() {
        let (mut source, _status) = source_with_one_stream();
        let root = &mut source.roots[0];
        source
            .mixer
            .place(&mut root.lane, Instant::now(), &[0.25; 640]);
        thread::sleep(Duration::from_millis(300));
        let SourceEvent::Packet(packet) = source.recv(Duration::from_millis(1)) else {
            panic!("expected the burst");
        };
        assert_eq!(packet.samples.len(), 640);
    }

    #[test]
    fn audio_queued_before_a_stream_fails_is_kept() {
        let (mut source, status) = source_with_one_stream();
        let clock = Instant::now();
        source.mixer = Mixer::new(clock);
        source
            .sender
            .send(Buffer {
                pid: 0,
                finished: clock + Duration::from_secs(2),
                samples: vec![0.25; 48_000],
            })
            .unwrap();
        status.send(Err("gone".to_owned())).unwrap();
        let SourceEvent::Packet(packet) = source.recv(Duration::ZERO) else {
            panic!("expected the queued audio");
        };
        assert!(packet.samples.len() > 15_000);
        assert_eq!(packet.arrival_us, 2_000_000, "stamped when it was captured");
        assert_eq!(
            source.recv(Duration::ZERO),
            SourceEvent::Failed("gone".to_owned())
        );
    }

    #[test]
    #[ignore = "opens a real process audio session on Windows"]
    fn opens_and_starts_a_real_process_loopback() {
        let pid = running_processes()
            .and_then(|processes| {
                processes.into_iter().find_map(|process| {
                    (process.name.eq_ignore_ascii_case("explorer.exe")
                        && process.pid != std::process::id())
                    .then_some(process.pid)
                })
            })
            .expect("explorer.exe must be running for the real loopback test");
        // SAFETY: The test thread joins the multithreaded apartment before it owns COM objects; a second join is harmless and still balanced below.
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let opened = open(pid, &AtomicBool::new(false)).map(|opened| {
            // SAFETY: This test owns the started client.
            let _ = unsafe { opened.client.Stop() };
            drop(opened);
        });
        if initialized {
            // SAFETY: Balances this thread's successful initialization after the COM objects in `opened` have been stopped and dropped.
            unsafe { CoUninitialize() };
        }
        assert!(
            opened.is_ok(),
            "real process loopback did not start for pid {pid}: {opened:?}"
        );
    }
}
