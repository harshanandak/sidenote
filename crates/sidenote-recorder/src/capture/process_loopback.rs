//! Windows per-application audio capture through WASAPI process loopback.
//!
//! Adapted from Hex `src/meeting/windows/process_loopback.rs` (MIT); see ADR
//! 0011. Sidenote simplifies Hex's per-root restart machinery away: when the
//! app's root processes change, every stream is reopened in place; when a
//! stream fails, the source reports `Failed` once and its supervisor reopens
//! it. An app that is not running yields silence and is picked up when it
//! starts; the choice never falls back to all computer audio.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE, WAIT_FAILED};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVE_FORMAT_PCM, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IAgileObject, IAgileObject_Impl,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, PCWSTR, Ref, implement};

use super::app_sessions::{RunningProcess, process_started, running_processes};
use super::loopback::To16k;
use super::mixer::Mixer;
use super::{AudioSource, Packet, SourceEvent};
use crate::{ASR_SAMPLE_RATE, RecorderError, Source};

/// Audio buffered for the source, however many roots the app has.
const QUEUE_CAPACITY: usize = 512;
/// How often the source checks that the app's processes have not changed.
const ROUTE_CHECK: Duration = Duration::from_secs(2);
/// How long one ActivateAudioInterfaceAsync may take to complete.
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(3);
/// How long opening one root, activation included, may take.
const OPEN_TIMEOUT: Duration = Duration::from_secs(6);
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

/// The system track's audio from one application, through WASAPI process
/// loopback. Packets are mono at [`ASR_SAMPLE_RATE`].
pub struct ProcessLoopbackCapture {
    /// The application's executable file name, lowercased.
    id: String,
    /// The process-tree roots this source opened, in sorted order.
    roots: Vec<u32>,
    /// One slot per root. `None` means that root failed to open; the pending
    /// error it queued fails this simplified source once.
    captures: Vec<Option<Capture>>,
    /// Kept while no capture runs, so the channel never disconnects.
    sender: SyncSender<(usize, Vec<f32>)>,
    buffers: Receiver<(usize, Vec<f32>)>,
    error_sender: SyncSender<(usize, String)>,
    errors: Receiver<(usize, String)>,
    /// Shared capture clock packet arrivals are stamped on.
    clock: Instant,
    route_checked: Instant,
    /// Mixer clocked on wall time for the separate root streams.
    mixer: Mixer,
    /// A failure behind audio already returned; reported next.
    failure: Option<String>,
    stopped: bool,
    failed: bool,
}

impl ProcessLoopbackCapture {
    /// Opens one process loopback per current root of `id`, or an empty source
    /// when the application is not running. Opening failures are reported as
    /// source failures on the first `recv`, never widened to all audio.
    pub fn open(id: &str, clock: Instant) -> Result<Self, RecorderError> {
        let roots = root_processes(id).unwrap_or_default();
        let (sender, buffers) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (error_sender, errors) = mpsc::sync_channel(roots.len().max(1));
        let mut source = Self {
            id: id.to_owned(),
            roots,
            captures: Vec::new(),
            sender,
            buffers,
            error_sender,
            errors,
            clock,
            route_checked: Instant::now(),
            mixer: Mixer::new(clock),
            failure: None,
            stopped: false,
            failed: false,
        };
        source.open_roots();
        Ok(source)
    }

    /// Opens streams for the current `roots` list. This runs when the source
    /// is created and when an absent application appears.
    fn open_roots(&mut self) {
        for (index, pid) in self.roots.iter().copied().enumerate() {
            let capture =
                Capture::start(pid, index, self.sender.clone(), self.error_sender.clone());
            match capture {
                Ok(capture) => self.captures.push(Some(capture)),
                Err(error) => {
                    let _ = self.error_sender.try_send((index, error));
                    self.captures.push(None);
                }
            }
        }
    }

    /// Ends every stream and reports `message` once.
    fn fail(&mut self, message: String) -> SourceEvent {
        self.stop_captures();
        self.failed = true;
        SourceEvent::Failed(message)
    }

    fn stop_captures(&mut self) {
        for capture in &mut self.captures {
            if let Some(capture) = capture.as_mut() {
                capture.end();
            }
        }
        self.captures.clear();
    }

    /// Adds one native-rate buffer to its root's pending 16 kHz audio.
    fn take(&mut self, index: usize, samples: &[f32]) {
        if let Some(Some(capture)) = self.captures.get_mut(index) {
            let resampled = capture.resample.push(samples);
            capture.pending.extend(resampled);
        }
    }

    /// Mixes what has been captured: the part that is ready, or `all` of it.
    fn mix(&mut self, all: bool) -> Vec<f32> {
        while let Ok((index, samples)) = self.buffers.try_recv() {
            self.take(index, &samples);
        }
        let mut pending = self
            .captures
            .iter_mut()
            .flatten()
            .map(|capture| &mut capture.pending)
            .collect::<Vec<_>>();
        let now = Instant::now();
        if all {
            self.mixer.flush(&mut pending, now)
        } else {
            self.mixer.mix(&mut pending, now)
        }
    }

    fn packet(&self, samples: Vec<f32>) -> SourceEvent {
        SourceEvent::Packet(Packet {
            source: Source::System,
            samples,
            sample_rate: ASR_SAMPLE_RATE,
            pts_us: None,
            arrival_us: u64::try_from(self.clock.elapsed().as_micros()).unwrap_or(u64::MAX),
            resumed: false,
        })
    }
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
        if let Ok((_index, error)) = self.errors.try_recv() {
            let samples = self.mix(true);
            if samples.is_empty() {
                return self.fail(error);
            }
            self.failure = Some(error);
            return self.packet(samples);
        }
        if self.route_checked.elapsed() >= ROUTE_CHECK {
            self.route_checked = Instant::now();
            if let Some(roots) = root_processes(&self.id)
                && roots != self.roots
            {
                let samples = self.mix(true);
                self.stop_captures();
                while self.buffers.try_recv().is_ok() {}
                while self.errors.try_recv().is_ok() {}
                self.roots = roots;
                self.open_roots();
                if !samples.is_empty() {
                    return self.packet(samples);
                }
            }
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let idle = match self.buffers.recv_timeout(remaining) {
                Ok((index, first)) => {
                    self.take(index, &first);
                    false
                }
                Err(mpsc::RecvTimeoutError::Timeout) => true,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if let Ok((_index, error)) = self.errors.try_recv() {
                        return self.fail(error);
                    }
                    return self.fail("the application's audio loopback disconnected".to_string());
                }
            };
            let now = Instant::now();
            let samples = self.mix(timeout.is_zero() || (idle && self.mixer.stalled(now)));
            if !samples.is_empty() {
                return self.packet(samples);
            }
            if idle || now >= deadline {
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

/// One root's running process loopback stream and the audio it has not mixed.
struct Capture {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    resample: To16k,
    pending: Vec<f32>,
}

impl Capture {
    /// Opens the pid's process loopback on its own thread, returning it once
    /// the stream runs.
    fn start(
        pid: u32,
        index: usize,
        sender: SyncSender<(usize, Vec<f32>)>,
        errors: SyncSender<(usize, String)>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("sidenote-app-loopback".into())
            .spawn(move || capture(pid, index, sender, errors, &thread_stop, ready))
            .map_err(|error| format!("could not start the app loopback thread: {error}"))?;
        let rate = match started.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok(rate)) => rate,
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = worker.join();
                return Err(error);
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                let _ = worker.join();
                return Err("the app's loopback stream did not start in time".to_owned());
            }
        };
        let Some(resample) = To16k::new(rate) else {
            stop.store(true, Ordering::Relaxed);
            let _ = worker.join();
            return Err(format!("unsupported process loopback sample rate {rate}"));
        };
        Ok(Self {
            stop,
            worker: Some(worker),
            resample,
            pending: Vec::new(),
        })
    }

    /// Ends this capture, joining its thread so nothing outlives the source.
    fn end(&mut self) {
        self.pending.clear();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.end();
    }
}

/// Runs one root's process loopback: activation, initialization, and its
/// packets, all in this thread's COM apartment.
fn capture(
    pid: u32,
    index: usize,
    sender: SyncSender<(usize, Vec<f32>)>,
    errors: SyncSender<(usize, String)>,
    stop: &AtomicBool,
    ready: SyncSender<Result<u32, String>>,
) {
    // SAFETY: Joins this thread to the multithreaded apartment. A thread already in it gets S_FALSE, which still needs the CoUninitialize below.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    run_capture(pid, index, &sender, &errors, stop, &ready);
    if initialized {
        // SAFETY: Balances the successful CoInitializeEx above on this thread, after every COM object this thread made has dropped.
        unsafe { CoUninitialize() };
    }
}

/// Records one root until it stops or fails, dropping its COM objects before
/// it returns.
fn run_capture(
    pid: u32,
    index: usize,
    sender: &SyncSender<(usize, Vec<f32>)>,
    errors: &SyncSender<(usize, String)>,
    stop: &AtomicBool,
    ready: &SyncSender<Result<u32, String>>,
) {
    let opened = match open(pid) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.try_send(Err(error));
            return;
        }
    };
    if ready.send(Ok(opened.format.nSamplesPerSec)).is_err() {
        return;
    }
    if let Err(error) = pump(
        &opened.capture,
        &opened.format,
        opened.event.0,
        index,
        sender,
        stop,
    ) {
        let _ = errors.try_send((index, error));
    }
    // SAFETY: Stops this thread's own initialized stream before it drops.
    let _ = unsafe { opened.client.Stop() };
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
/// rate.
fn open(pid: u32) -> Result<Opened, String> {
    let mut last = "the process could not be captured".to_owned();
    for rate in RATES {
        let format = pcm_format(rate);
        // SAFETY: A fresh event owned by OwnedEvent, closed on drop.
        let event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) } {
            Ok(event) => OwnedEvent(event),
            Err(error) => {
                last = hresult("CreateEvent", &error);
                continue;
            }
        };
        let client = match activate(pid) {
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

/// Delivers the stream's packets to the sender until stop or a failure.
fn pump(
    capture: &IAudioCaptureClient,
    format: &WAVEFORMATEX,
    event: HANDLE,
    index: usize,
    sender: &SyncSender<(usize, Vec<f32>)>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let block = usize::from(format.nBlockAlign);
    let channels = usize::from(format.nChannels);
    while !stop.load(Ordering::Relaxed) {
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
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                .map_err(|error| hresult("GetBuffer", &error))?;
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
            let _ = sender.try_send((index, samples));
        }
    }
    Ok(())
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
fn activate(pid: u32) -> Result<IAudioClient, String> {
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
    done.recv_timeout(ACTIVATION_TIMEOUT)
        .map_err(|_| "the app's loopback activation did not complete in time".to_owned())?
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

    fn source_with_one_stream() -> ProcessLoopbackCapture {
        let mut source = ProcessLoopbackCapture::open("no-such-app.exe", Instant::now()).unwrap();
        source.captures.push(Some(Capture {
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
            resample: To16k::new(48_000).unwrap(),
            pending: Vec::new(),
        }));
        source
    }

    #[test]
    fn a_short_burst_is_kept_when_audio_stops_arriving() {
        let mut source = source_with_one_stream();
        source.captures[0].as_mut().unwrap().pending = vec![0.25; 640];
        thread::sleep(Duration::from_millis(300));
        let SourceEvent::Packet(packet) = source.recv(Duration::from_millis(1)) else {
            panic!("expected the burst");
        };
        assert_eq!(packet.samples.len(), 640);
    }

    #[test]
    fn audio_queued_before_a_stream_fails_is_kept() {
        let mut source = source_with_one_stream();
        source.sender.send((0, vec![0.25; 48_000])).unwrap();
        source.error_sender.send((0, "gone".to_owned())).unwrap();
        let SourceEvent::Packet(packet) = source.recv(Duration::ZERO) else {
            panic!("expected the queued audio");
        };
        assert!(packet.samples.len() > 15_000);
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
        let opened = open(pid).map(|opened| {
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
