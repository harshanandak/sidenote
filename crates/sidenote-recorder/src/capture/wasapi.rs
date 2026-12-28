//! Windows microphone capture through cpal, falling back to direct WASAPI
//! shared-mode streams with event callbacks.
//!
//! Wave 1 slice W3. Adapted from Hex `src/audio/wasapi_capture.rs` (MIT),
//! `src/audio/input_format.rs` (MIT), and `src/audio/call_input.rs` (MIT),
//! plus the mix-format decoder from Hex `src/audio/mix_format.rs` (MIT) for
//! the direct WASAPI paths; see ADR 0011. The Hex virtual microphone feeds
//! and `CaptureFeedSwitch` are dropped.
//!
//! Some drivers (Intel Smart Sound) refuse every stream cpal builds with
//! `E_INVALIDARG`, and in one process even the endpoint's unchanged mix
//! format, so the direct path tries several activation and initialization
//! combinations in turn. Frames are mixed to mono here by [`Downmix`]; the capture
//! timeline resamples them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, SampleFormat, SizedSample, Stream, StreamConfig, SupportedBufferSize,
    SupportedStreamConfig,
};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    ActivateAudioInterfaceAsync, DEVINTERFACE_AUDIO_CAPTURE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioClient3, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, eCapture, eConsole,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    StringFromIID,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Ref, implement};

use crate::capture::{AudioSource, Packet, SourceEvent};
use crate::downmix::Downmix;
use crate::dsp::MixFormat;
use crate::{RecorderError, Source};

/// How long opening, across every path, may take before giving up.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// How long one `ActivateAudioInterfaceAsync` may take to complete.
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(3);
/// The polling path's buffer: one second, which the Intel Smart Sound
/// driver accepted without event callbacks in a standalone probe.
const POLLING_BUFFER_HNS: i64 = 10_000_000;
/// The first attempt's buffer is this many frames' worth of the endpoint's
/// rate per 200 ms, i.e. `rate / 5`, so bursty remote audio fits without the
/// engine's default period.
const SHORT_BUFFER_DIVISOR: u32 = 5;
/// 100 ns units per second, the unit `Initialize` takes its buffer in.
const HNS_PER_SECOND: i64 = 10_000_000;
/// Shared mode requires a zero periodicity.
const PERIODICITY_HNS: i64 = 0;
/// The format the engine converts to on the auto-convert path.
const CONVERTED_SAMPLE_RATE: u32 = 16_000;
const SPEAKER_FRONT_CENTER: u32 = 0x4;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const EVENT_WAIT_MS: u32 = 100;
/// The most formats tried after a device refuses its default one.
const MAX_ALTERNATIVE_INPUT_CONFIGS: usize = 12;

/// Messages a capture stream sends to its owner.
enum Message {
    /// One block of mono audio.
    Packet(Packet),
    /// The device failed; the message is for logs.
    Failed(String),
}

/// A running microphone stream, in either of its two forms.
enum Running {
    /// A stream cpal owns.
    Cpal(Stream),
    /// A direct WASAPI capture thread.
    Wasapi {
        /// Set to stop the capture thread.
        stop: Arc<AtomicBool>,
        /// The capture thread, joined on stop when present.
        worker: Option<JoinHandle<()>>,
    },
}

/// Windows microphone capture, opened through cpal first and direct WASAPI
/// when cpal's stream will not open. Dropping it, or calling
/// [`AudioSource::stop`], stops capture and releases the device.
pub struct MicrophoneCapture {
    /// Packets and failures from the running stream.
    receiver: Receiver<Message>,
    /// The running stream, present until stopped or failed.
    running: Option<Running>,
    /// Whether [`AudioSource::stop`] was called.
    stopped: bool,
    /// Whether the device already reported a failure.
    failed: bool,
    /// A message read while draining that could not join the returned packet.
    held: Option<Message>,
}

impl MicrophoneCapture {
    /// Opens the microphone named by `endpoint_id`, or the default capture
    /// endpoint (`eCapture`/`eConsole`) when `None`. Packets are stamped
    /// with `arrival_us` counted from `clock`.
    pub fn open(endpoint_id: Option<&str>, clock: Instant) -> Result<Self, RecorderError> {
        let open_deadline = Instant::now() + OPEN_TIMEOUT;
        let device = resolve_device(endpoint_id)?;
        let supported = device.default_input_config().map_err(|error| {
            RecorderError::Device(format!(
                "could not read the input device configuration: {error}"
            ))
        })?;
        let (sender, receiver) = mpsc::channel();
        let mut wasapi_failure = None;
        let running = match start_cpal(
            &device,
            &supported,
            BufferSize::Default,
            clock,
            sender.clone(),
        ) {
            Ok(running) => running,
            Err(default_error) => {
                let mut opened = None;
                if let Ok(id) = device.id().map(|id| id.id().to_owned()) {
                    match start_wasapi(&id, clock, sender.clone()) {
                        Ok((running, _sample_rate)) => opened = Some(running),
                        Err(error) => wasapi_failure = Some(error),
                    }
                }
                if let Some(running) = opened {
                    running
                } else {
                    let mut candidates =
                        fixed_buffer_sizes(supported.sample_rate(), supported.buffer_size())
                            .into_iter()
                            .map(|buffer| (supported, buffer))
                            .collect::<Vec<_>>();
                    for candidate in alternative_input_configs(&device, &supported) {
                        candidates.push((candidate, BufferSize::Default));
                        for fixed in
                            fixed_buffer_sizes(candidate.sample_rate(), candidate.buffer_size())
                        {
                            candidates.push((candidate, fixed));
                        }
                    }
                    let mut running = None;
                    for (candidate, buffer_size) in candidates {
                        if deadline_passed(open_deadline) {
                            break;
                        }
                        if let Ok(opened_stream) =
                            start_cpal(&device, &candidate, buffer_size, clock, sender.clone())
                        {
                            running = Some(opened_stream);
                            break;
                        }
                    }
                    match running {
                        Some(running) => running,
                        None => {
                            return Err(RecorderError::Device(format!(
                                "could not open the microphone ({}): {default_error}{}",
                                describe_config(&supported),
                                wasapi_failure
                                    .map(|error| format!("; wasapi paths: {error}"))
                                    .unwrap_or_default()
                            )));
                        }
                    }
                }
            }
        };
        Ok(Self {
            receiver,
            running: Some(running),
            stopped: false,
            failed: false,
            held: None,
        })
    }

    /// Lists the capture endpoints as `(id, name)` pairs, never Hex's own
    /// virtual microphone.
    pub fn devices() -> Result<Vec<(String, String)>, RecorderError> {
        let host = cpal::default_host();
        let devices = host.input_devices().map_err(|error| {
            RecorderError::Device(format!("could not list microphones: {error}"))
        })?;
        let mut listed = Vec::new();
        for device in devices {
            let Some(id) = device.id().ok().map(|id| id.id().to_owned()) else {
                continue;
            };
            let Some(name) = device_name(&device) else {
                continue;
            };
            if is_hex_virtual_device_name(&name) {
                continue;
            }
            listed.push((id, name));
        }
        Ok(listed)
    }

    /// Stops the running stream, joining the WASAPI thread when present.
    fn shutdown_running(&mut self) {
        let Some(running) = self.running.take() else {
            return;
        };
        match running {
            Running::Cpal(_stream) => {}
            Running::Wasapi { stop, mut worker } => {
                stop.store(true, Ordering::Release);
                if let Some(worker) = worker.take() {
                    let _ = worker.join();
                }
            }
        }
    }
}

impl Drop for MicrophoneCapture {
    fn drop(&mut self) {
        self.shutdown_running();
    }
}

impl AudioSource for MicrophoneCapture {
    fn source(&self) -> Source {
        Source::Microphone
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if self.stopped || self.failed {
            return SourceEvent::Ended;
        }
        let first = match self.held.take() {
            Some(message) => Ok(message),
            None => self.receiver.recv_timeout(timeout),
        };
        match first {
            Ok(Message::Packet(mut packet)) => {
                while let Ok(next) = self.receiver.try_recv() {
                    match next {
                        Message::Packet(more) if more.sample_rate == packet.sample_rate => {
                            packet.samples.extend(more.samples);
                            packet.arrival_us = more.arrival_us;
                        }
                        other => {
                            self.held = Some(other);
                            break;
                        }
                    }
                }
                SourceEvent::Packet(packet)
            }
            Ok(Message::Failed(message)) => {
                self.failed = true;
                self.shutdown_running();
                SourceEvent::Failed(message)
            }
            Err(RecvTimeoutError::Timeout) => SourceEvent::Timeout,
            Err(RecvTimeoutError::Disconnected) => SourceEvent::Ended,
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.shutdown_running();
    }
}

/// Whether the overall open deadline has passed.
fn deadline_passed(deadline: Instant) -> bool {
    Instant::now() >= deadline
}

/// Microseconds elapsed on `clock`, saturating at the largest `u64`.
fn elapsed_us(clock: Instant) -> u64 {
    u64::try_from(clock.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// The device named by `endpoint_id`, or the default capture device when
/// `None` (falling back to the first listed non-virtual input when the
/// default is Hex's own virtual microphone).
fn resolve_device(endpoint_id: Option<&str>) -> Result<Device, RecorderError> {
    let host = cpal::default_host();
    if let Some(wanted) = endpoint_id {
        let devices = host
            .input_devices()
            .map_err(|error| RecorderError::Device(format!("could not list microphones: {error}")))?
            .collect::<Vec<_>>();
        let names = devices
            .iter()
            .map(|device| device_name(device).unwrap_or_default())
            .collect::<Vec<_>>();
        return match listed_at(wanted, &devices, &names) {
            Some(index) => devices
                .into_iter()
                .nth(index)
                .ok_or_else(|| RecorderError::Device(format!("microphone not found: {wanted}"))),
            None => Err(RecorderError::Device(format!(
                "microphone not found: {wanted}"
            ))),
        };
    }
    match host.default_input_device() {
        Some(device) if !is_hex_virtual_device_name(&device_name(&device).unwrap_or_default()) => {
            Ok(device)
        }
        Some(device) => {
            let fallback = host.input_devices().ok().and_then(|devices| {
                devices.into_iter().find(|candidate| {
                    !is_hex_virtual_device_name(&device_name(candidate).unwrap_or_default())
                })
            });
            Ok(fallback.unwrap_or(device))
        }
        None => Err(RecorderError::Device("no default microphone".to_owned())),
    }
}

/// The human-readable name of `device`, when the OS reports one.
fn device_name(device: &Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_owned())
}

/// Whether `name` is Hex's own virtual microphone.
fn is_hex_virtual_device_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("Hex Microphone")
        || trimmed.eq_ignore_ascii_case("Hex Microphone (Internal Sink)")
}

/// Where the input with UID `uid` is listed among `devices`, named `names`.
fn listed_at(uid: &str, devices: &[Device], names: &[String]) -> Option<usize> {
    let ids = devices
        .iter()
        .map(|device| device.id().ok().map(|id| id.id().to_owned()))
        .collect::<Vec<_>>();
    position(uid, &ids, names)
}

/// Where the input with UID `uid` is, given each listed input's UID and
/// name; never Hex's own virtual microphone.
fn position(uid: &str, ids: &[Option<String>], names: &[String]) -> Option<usize> {
    ids.iter()
        .zip(names)
        .position(|(id, name)| id.as_deref() == Some(uid) && !is_hex_virtual_device_name(name))
}

/// Channels, rate, and sample format, for errors.
fn describe_config(config: &SupportedStreamConfig) -> String {
    format!(
        "{} channels, {} Hz, {:?}",
        config.channels(),
        config.sample_rate(),
        config.sample_format()
    )
}

fn is_supported_sample_format(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16 | SampleFormat::I32
    )
}

/// Explicit buffers to try at `rate`: about 20 ms within the range the
/// device reports, then 20 ms and 100 ms as they are. The reported range
/// can top out at the device's short default period, which some drivers
/// refuse while taking 20 ms or more.
fn fixed_buffer_sizes(rate: u32, reported: &SupportedBufferSize) -> Vec<BufferSize> {
    let twenty_ms = (rate / 50).max(1);
    let clamped = match *reported {
        SupportedBufferSize::Range { min, max } if min <= max => twenty_ms.clamp(min, max),
        _ => twenty_ms,
    };
    let mut sizes = Vec::with_capacity(3);
    for frames in [clamped, twenty_ms, (rate / 10).max(1)] {
        let size = BufferSize::Fixed(frames);
        if !sizes.contains(&size) {
            sizes.push(size);
        }
    }
    sizes
}

/// The other formats `device` lists, at the default rate where they allow
/// it, without `default` and duplicates.
fn alternative_input_configs(
    device: &Device,
    default: &SupportedStreamConfig,
) -> Vec<SupportedStreamConfig> {
    let ranges = match device.supported_input_configs() {
        Ok(ranges) => ranges,
        Err(_) => return Vec::new(),
    };
    let mut candidates: Vec<SupportedStreamConfig> = Vec::new();
    for range in ranges {
        if !is_supported_sample_format(range.sample_format()) {
            continue;
        }
        let (min, max) = (range.min_sample_rate(), range.max_sample_rate());
        if min > max {
            continue;
        }
        let rate = default.sample_rate().max(min).min(max);
        let candidate = range.with_sample_rate(rate);
        let same = |other: &SupportedStreamConfig| {
            other.channels() == candidate.channels()
                && other.sample_rate() == candidate.sample_rate()
                && other.sample_format() == candidate.sample_format()
        };
        if same(default) || candidates.iter().any(same) {
            continue;
        }
        candidates.push(candidate);
        if candidates.len() >= MAX_ALTERNATIVE_INPUT_CONFIGS {
            break;
        }
    }
    candidates
}

/// Opens and starts a cpal stream on `device` in `supported`'s format. The
/// error names the format the device refused. Stream glitches that cpal
/// reports without stopping the stream are ignored; other stream errors
/// are delivered as [`Message::Failed`].
fn start_cpal(
    device: &Device,
    supported: &SupportedStreamConfig,
    buffer_size: BufferSize,
    clock: Instant,
    sender: Sender<Message>,
) -> Result<Running, String> {
    let sample_format = supported.sample_format();
    let mut config: StreamConfig = (*supported).into();
    config.buffer_size = buffer_size;
    let sample_rate = config.sample_rate;
    let channels = usize::from(config.channels);
    let stream = match sample_format {
        SampleFormat::F32 => build_stream(
            device,
            &config,
            channels,
            sample_rate,
            clock,
            sender,
            |sample: f32| sample,
        ),
        SampleFormat::I16 => build_stream(
            device,
            &config,
            channels,
            sample_rate,
            clock,
            sender,
            |sample: i16| sample as f32 / i16::MAX as f32,
        ),
        SampleFormat::U16 => build_stream(
            device,
            &config,
            channels,
            sample_rate,
            clock,
            sender,
            |sample: u16| sample as f32 / 32768.0 - 1.0,
        ),
        SampleFormat::I32 => build_stream(
            device,
            &config,
            channels,
            sample_rate,
            clock,
            sender,
            |sample: i32| sample as f32 / i32::MAX as f32,
        ),
        format => return Err(format!("unsupported microphone sample format: {format:?}")),
    }
    .map_err(|error| {
        format!(
            "could not open the microphone ({}): {error}",
            describe_config(supported)
        )
    })?;
    stream
        .play()
        .map_err(|error| format!("could not start microphone capture: {error}"))?;
    Ok(Running::Cpal(stream))
}

/// Builds a cpal input stream that mixes frames to mono and stamps each
/// packet with its device timestamp and its arrival on `clock`.
fn build_stream<T: SizedSample>(
    device: &Device,
    config: &StreamConfig,
    channels: usize,
    sample_rate: u32,
    clock: Instant,
    sender: Sender<Message>,
    convert: impl Fn(T) -> f32 + Send + 'static,
) -> Result<Stream, String> {
    let error_sender = sender.clone();
    let mut downmix = Downmix::new(channels, sample_rate);
    device
        .build_input_stream(
            *config,
            move |data: &[T], info| {
                if channels == 0 || data.is_empty() {
                    return;
                }
                let samples = downmix.mono(data, |sample| convert(*sample));
                if samples.is_empty() {
                    return;
                }
                let nanos = info.timestamp().capture.as_nanos();
                let pts_us = (nanos > 0).then(|| i64::try_from(nanos / 1_000).unwrap_or(i64::MAX));
                let _ = sender.send(Message::Packet(Packet {
                    source: Source::Microphone,
                    samples,
                    sample_rate,
                    pts_us,
                    arrival_us: elapsed_us(clock),
                    resumed: false,
                }));
            },
            move |error| {
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
                ) {
                    return;
                }
                let _ = error_sender.send(Message::Failed(error.to_string()));
            },
            None,
        )
        .map_err(|error| format!("could not open {} microphone stream: {error}", T::FORMAT))
}

/// One way of activating and initializing the endpoint, tried in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    /// `IAudioClient::Initialize` in the mix format at its own rate, event
    /// callback, a 200 ms buffer. Tried first; refused, it falls to `Event`.
    ShortBuffer,
    /// `IAudioClient::Initialize` in the mix format, event callback, buffer 0.
    Event,
    /// `IAudioClient::Initialize` in the mix format, no flags, one-second
    /// buffer, polled.
    Polling,
    /// `IAudioClient3::InitializeSharedAudioStream` in the mix format at the
    /// engine's default period.
    SharedAudioStream,
    /// `ActivateAudioInterfaceAsync` on the endpoint's device interface path,
    /// then as `Event`.
    InterfaceActivation,
    /// `ActivateAudioInterfaceAsync` on the default-capture interface, then as
    /// `Event`; only when this endpoint is the default.
    DefaultInterfaceActivation,
    /// `IAudioClient::Initialize` with AUTOCONVERTPCM | SRC_DEFAULT_QUALITY,
    /// asking the engine for 16 kHz mono float.
    AutoConvert,
}

const PATHS: [Path; 7] = [
    Path::ShortBuffer,
    Path::Event,
    Path::Polling,
    Path::SharedAudioStream,
    Path::InterfaceActivation,
    Path::DefaultInterfaceActivation,
    Path::AutoConvert,
];

impl Path {
    fn flags(self) -> u32 {
        match self {
            Self::Polling => 0,
            Self::AutoConvert => {
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
            }
            _ => AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        }
    }

    /// The buffer this path asks for, in 100 ns units. `rate` is the mix
    /// format's rate, when it is known.
    fn buffer_hns(self, rate: Option<u32>) -> i64 {
        match self {
            Self::Polling => POLLING_BUFFER_HNS,
            Self::ShortBuffer => rate.map_or(0, short_buffer_hns),
            _ => 0,
        }
    }

    fn polls(self) -> bool {
        self == Self::Polling
    }
}

/// Frames in the 200 ms first-attempt buffer at `rate`, and at least one.
fn short_buffer_frames(rate: u32) -> u32 {
    (rate / SHORT_BUFFER_DIVISOR).max(1)
}

/// The first-attempt buffer at `rate`, in 100 ns units.
fn short_buffer_hns(rate: u32) -> i64 {
    i64::from(short_buffer_frames(rate)) * HNS_PER_SECOND / i64::from(rate.max(1))
}

/// Opens `id` through WASAPI directly and starts capture on a thread.
fn start_wasapi(
    id: &str,
    clock: Instant,
    sender: Sender<Message>,
) -> Result<(Running, u32), String> {
    let id = id.to_owned();
    let (ready_sender, ready) = mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = std::thread::Builder::new()
        .name("wasapi-capture".into())
        .spawn(move || {
            // SAFETY: `COINIT_MULTITHREADED` is a valid apartment model for `CoInitializeEx`, and the result only reports whether this thread already had an apartment.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            run_wasapi(&id, &worker_stop, &ready_sender, clock, &sender);
        })
        .map_err(|error| format!("could not start the microphone thread: {error}"))?;
    let sample_rate = match ready.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok(rate)) => rate,
        Ok(Err(error)) => {
            let _ = worker.join();
            return Err(error);
        }
        Err(_) => {
            stop.store(true, Ordering::Release);
            let _ = worker.join();
            return Err("the microphone did not open through WASAPI in time".to_owned());
        }
    };
    Ok((
        Running::Wasapi {
            stop,
            worker: Some(worker),
        },
        sample_rate,
    ))
}

/// Runs one direct WASAPI capture: reports readiness, then delivers
/// packets until `stop` or a failure, which it reports.
fn run_wasapi(
    id: &str,
    stop: &AtomicBool,
    ready: &SyncSender<Result<u32, String>>,
    clock: Instant,
    sender: &Sender<Message>,
) {
    let opened = match open_wasapi(id, stop) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(opened.format.sample_rate)).is_err() {
        // SAFETY: `opened.client` was started by `open_wasapi` and is still owned here, so stopping it is valid.
        let _ = unsafe { opened.client.Stop() };
        return;
    }
    if let Err(error) = capture_wasapi(&opened, stop, clock, sender) {
        let _ = sender.send(Message::Failed(error));
    }
    // SAFETY: `opened.client` was started by `open_wasapi` and is still owned here, so stopping it is valid.
    let _ = unsafe { opened.client.Stop() };
}

/// An initialized, started client and how to wait for its packets.
struct Opened {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: MixFormat,
    event: Option<OwnedEvent>,
}

struct OwnedEvent(HANDLE);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a live event handle created by `open_wasapi`, and this drop runs exactly once for it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Tries each path on a fresh client until one starts. The error names the
/// mix format and every path tried.
fn open_wasapi(id: &str, stop: &AtomicBool) -> Result<Opened, String> {
    let device = endpoint(id)
        .map_err(|error| format!("could not find the microphone: {}", hresult(&error)))?;
    let is_default = default_capture_id().is_some_and(|default| default == id);
    try_paths(&PATHS, is_default, stop, |path| {
        open_with(&device, id, path)
    })
}

/// Calls `attempt` for each of `paths` in order until one opens, skipping
/// the default-only interface path unless `is_default`. The error names the
/// mix format and every path tried.
fn try_paths<T>(
    paths: &[Path],
    is_default: bool,
    stop: &AtomicBool,
    mut attempt: impl FnMut(Path) -> Result<T, Failure>,
) -> Result<T, String> {
    let mut failures = Vec::new();
    let mut format_text = None;
    for &path in paths {
        if stop.load(Ordering::Acquire) {
            return Err("opening the microphone through wasapi was stopped".to_owned());
        }
        if path == Path::DefaultInterfaceActivation && !is_default {
            continue;
        }
        match attempt(path) {
            Ok(opened) => return Ok(opened),
            Err(failure) => {
                let rate = failure.mix.map(|format| format.sample_rate);
                if let Some(format) = failure.mix {
                    format_text = Some(format.to_string());
                }
                failures.push(format!(
                    "{path:?} (flags {:#x}, buffer {} hns): {}",
                    path.flags(),
                    path.buffer_hns(rate),
                    failure.error
                ));
            }
        }
    }
    Err(format!(
        "could not open the microphone through wasapi (mix format {}): {}",
        format_text.as_deref().unwrap_or("unknown"),
        failures.join("; ")
    ))
}

struct Failure {
    mix: Option<MixFormat>,
    error: String,
}

fn open_with(device: &IMMDevice, id: &str, path: Path) -> std::result::Result<Opened, Failure> {
    let fail = |mix: Option<MixFormat>, step: &str, error: windows::core::Error| Failure {
        mix,
        error: format!("{step}: {}", hresult(&error)),
    };
    let client: IAudioClient = match path {
        Path::InterfaceActivation | Path::DefaultInterfaceActivation => {
            let interface_path = match path {
                Path::InterfaceActivation => endpoint_interface_path(id),
                _ => default_capture_interface()
                    .map_err(|error| fail(None, "StringFromIID", error))?,
            };
            activate_interface(&interface_path)
                .map_err(|error| fail(None, "ActivateAudioInterfaceAsync", error))?
        }
        _ => {
            // SAFETY: `device` is a live endpoint from the enumerator, and `CLSCTX_ALL` with no activation parameters is a valid activation request for it.
            unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|error| fail(None, "Activate", error))?
        }
    };
    let mix = MixFormatPtr(
        // SAFETY: `client` is a live audio client, so `GetMixFormat` can allocate and return the endpoint's mix format for it.
        unsafe { client.GetMixFormat() }.map_err(|error| fail(None, "GetMixFormat", error))?,
    );
    let mix_format = mix.read().ok_or_else(|| Failure {
        mix: None,
        error: "GetMixFormat returned an unreadable format".into(),
    })?;
    let fail = |step: &str, error: windows::core::Error| fail(Some(mix_format), step, error);
    let converted = (path == Path::AutoConvert)
        .then(|| float_format_bytes(1, CONVERTED_SAMPLE_RATE, SPEAKER_FRONT_CENTER));
    let (format_ptr, format) = match &converted {
        Some(bytes) => (
            bytes.as_ptr().cast::<WAVEFORMATEX>(),
            MixFormat::parse(bytes).ok_or_else(|| Failure {
                mix: Some(mix_format),
                error: "the requested format is unreadable".into(),
            })?,
        ),
        None => (mix.0.cast_const(), mix_format),
    };
    if !format.is_decodable() {
        return Err(Failure {
            mix: Some(mix_format),
            error: format!("cannot decode this format ({format})"),
        });
    }
    if path == Path::SharedAudioStream {
        let client3: IAudioClient3 = client
            .cast()
            .map_err(|error| fail("QueryInterface(IAudioClient3)", error))?;
        let (mut default, mut _fundamental, mut _minimum, mut _maximum) = (0u32, 0u32, 0u32, 0u32);
        // SAFETY: `format_ptr` points at a valid `WAVEFORMATEX` for the shared-mode call, and each period out-pointer names a live `u32`.
        unsafe {
            client3.GetSharedModeEnginePeriod(
                format_ptr,
                &mut default,
                &mut _fundamental,
                &mut _minimum,
                &mut _maximum,
            )
        }
        .map_err(|error| fail("GetSharedModeEnginePeriod", error))?;
        // SAFETY: `format_ptr` points at a valid `WAVEFORMATEX`, `default` is the engine period just reported for it, and no event handle is used on this path.
        unsafe { client3.InitializeSharedAudioStream(path.flags(), default, format_ptr, None) }
            .map_err(|error| fail("InitializeSharedAudioStream", error))?;
    } else {
        // SAFETY: `format_ptr` points at a valid `WAVEFORMATEX` in the verbatim mix format or the requested converted format, and the share mode, flags, buffer, and periodicity are the shared-mode values this path was chosen with.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                path.flags(),
                path.buffer_hns(Some(format.sample_rate)),
                PERIODICITY_HNS,
                format_ptr,
                None,
            )
        }
        .map_err(|error| fail("Initialize", error))?;
    }
    let event = if path.polls() {
        None
    } else {
        let event = OwnedEvent(
            // SAFETY: a manual-reset event with no name and no initial state is a valid `CreateEventW` request.
            unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
                .map_err(|error| fail("CreateEvent", error))?,
        );
        // SAFETY: `client` is initialized and `event.0` is the live event handle just created for its packet notifications.
        unsafe { client.SetEventHandle(event.0) }.map_err(|error| fail("SetEventHandle", error))?;
        Some(event)
    };
    let capture: IAudioCaptureClient = {
        // SAFETY: `client` is initialized, so its capture service can be obtained.
        unsafe { client.GetService() }.map_err(|error| fail("GetService", error))?
    };
    // SAFETY: `client` is initialized and its capture service obtained, so starting it is valid.
    unsafe { client.Start() }.map_err(|error| fail("Start", error))?;
    Ok(Opened {
        client,
        capture,
        format,
        event,
    })
}

fn endpoint(id: &str) -> windows::core::Result<IMMDevice> {
    let enumerator: IMMDeviceEnumerator =
        // SAFETY: `MMDeviceEnumerator` is the registered coclass for `IMMDeviceEnumerator`, and `CLSCTX_ALL` activates it in process.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let id = HSTRING::from(id);
    // SAFETY: `id` is a live `HSTRING` naming the endpoint, and its pointer is valid for the duration of the call.
    unsafe { enumerator.GetDevice(PCWSTR(id.as_ptr())) }
}

/// The current default capture endpoint's id.
fn default_capture_id() -> Option<String> {
    let enumerator: IMMDeviceEnumerator =
        // SAFETY: `MMDeviceEnumerator` is the registered coclass for `IMMDeviceEnumerator`, and `CLSCTX_ALL` activates it in process.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
    let device =
        // SAFETY: `enumerator` is a live device enumerator, so asking it for the default capture endpoint is valid.
        unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }.ok()?;
    let id =
        // SAFETY: `device` is a live endpoint, so reading its id is valid.
        unsafe { device.GetId() }.ok()?;
    // SAFETY: `id` is a live endpoint id string returned by `GetId`, so reading it as UTF-16 is valid.
    let text = unsafe { id.to_string() }.ok();
    // SAFETY: `id` was allocated by `GetId` with `CoTaskMemAlloc`, which `CoTaskMemFree` releases, and it is freed exactly once here.
    unsafe { CoTaskMemFree(Some(id.as_ptr().cast_const().cast())) };
    text
}

/// The device interface path of the capture endpoint `id`, as
/// `MediaDevice` lists it.
fn endpoint_interface_path(id: &str) -> String {
    format!(r"\\?\SWD#MMDEVAPI#{id}#{{{DEVINTERFACE_AUDIO_CAPTURE:?}}}").to_lowercase()
}

/// `DEVINTERFACE_AUDIO_CAPTURE` as a string, which activates the default
/// capture endpoint and follows it.
fn default_capture_interface() -> windows::core::Result<String> {
    // SAFETY: `DEVINTERFACE_AUDIO_CAPTURE` is a valid interface id GUID, so converting it to a string is valid.
    let text = unsafe { StringFromIID(&DEVINTERFACE_AUDIO_CAPTURE)? };
    // SAFETY: `text` is a live `HSTRING` returned by `StringFromIID`, so reading it as UTF-16 is valid.
    let path = unsafe { text.to_string() }.map_err(|_| windows::core::Error::from(E_FAIL));
    // SAFETY: `text` was allocated by `StringFromIID` with `CoTaskMemAlloc`, which `CoTaskMemFree` releases, and it is freed exactly once here.
    unsafe { CoTaskMemFree(Some(text.as_ptr().cast_const().cast())) };
    path
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationDone(mpsc::Sender<windows::core::Result<IAudioClient>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationDone_Impl {
    fn ActivateCompleted(
        &self,
        operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let result = operation.ok().and_then(|operation| {
            let mut status = HRESULT::default();
            let mut interface: Option<IUnknown> = None;
            // SAFETY: `operation` is the live activation operation the system completed, and both out-pointers name live locals.
            unsafe { operation.GetActivateResult(&mut status, &mut interface)? };
            status.ok()?;
            interface
                .ok_or_else(|| windows::core::Error::from(E_FAIL))?
                .cast::<IAudioClient>()
        });
        let _ = self.0.send(result);
        Ok(())
    }
}

/// Activates an `IAudioClient` on `interface_path` through
/// `ActivateAudioInterfaceAsync`, waiting for its completion.
fn activate_interface(interface_path: &str) -> windows::core::Result<IAudioClient> {
    let (sender, done) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationDone(sender).into();
    let interface_path = HSTRING::from(interface_path);
    // SAFETY: `interface_path` is a live `HSTRING` naming the device interface, `IAudioClient::IID` is the requested interface, no activation parameters are passed, and `handler` is the live completion handler for this activation.
    unsafe {
        ActivateAudioInterfaceAsync(
            PCWSTR(interface_path.as_ptr()),
            &IAudioClient::IID,
            None,
            &handler,
        )?
    };
    done.recv_timeout(ACTIVATION_TIMEOUT)
        .map_err(|_| windows::core::Error::new(E_FAIL, "activation did not complete in time"))?
}

/// The `WAVEFORMATEX` `GetMixFormat` allocated, freed on drop.
struct MixFormatPtr(*mut WAVEFORMATEX);

impl MixFormatPtr {
    /// The `WAVEFORMATEX` and its `cbSize` extension bytes, as returned.
    fn bytes(&self) -> Option<&[u8]> {
        if self.0.is_null() {
            return None;
        }
        // SAFETY: GetMixFormat returns a valid WAVEFORMATEX followed by `cbSize` bytes of extension.
        Some(unsafe {
            let extra = usize::from(std::ptr::addr_of!((*self.0).cbSize).read_unaligned());
            std::slice::from_raw_parts(
                self.0.cast::<u8>(),
                std::mem::size_of::<WAVEFORMATEX>() + extra,
            )
        })
    }

    fn read(&self) -> Option<MixFormat> {
        MixFormat::parse(self.bytes()?)
    }
}

impl Drop for MixFormatPtr {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `GetMixFormat`, which allocates with `CoTaskMemAlloc`, and this drop frees it exactly once.
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

/// Delivers packets until `stop` or a WASAPI failure, which it returns.
fn capture_wasapi(
    opened: &Opened,
    stop: &AtomicBool,
    clock: Instant,
    sender: &Sender<Message>,
) -> Result<(), String> {
    let block = usize::from(opened.format.block_align);
    let rate = opened.format.sample_rate;
    let mut downmix = Downmix::new(usize::from(opened.format.channels), rate);
    while !stop.load(Ordering::Acquire) {
        match &opened.event {
            Some(event) => {
                // SAFETY: `event.0` is the live handle set on this client for packet notifications, and the wait is bounded.
                unsafe { WaitForSingleObject(event.0, EVENT_WAIT_MS) };
            }
            None => std::thread::sleep(POLL_INTERVAL),
        }
        loop {
            // SAFETY: `opened.capture` is the live capture service of the started client, so asking for the next packet size is valid.
            let packet = unsafe { opened.capture.GetNextPacketSize() }
                .map_err(|error| format!("microphone stream failed: {}", hresult(&error)))?;
            if packet == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut qpc_position = 0u64;
            // SAFETY: `opened.capture` is live, and each out-pointer names a live local the call fills for this packet.
            unsafe {
                opened.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    None,
                    Some(&mut qpc_position),
                )
            }
            .map_err(|error| format!("microphone stream failed: {}", hresult(&error)))?;
            let frame_count = frames as usize;
            let samples = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                downmix.silence(frame_count)
            } else {
                // SAFETY: GetBuffer returned `frames` frames of `block` bytes.
                let bytes = unsafe { std::slice::from_raw_parts(data, frame_count * block) };
                opened.format.decode_mono(bytes, &mut downmix)
            };
            // SAFETY: `frames` is the count `GetBuffer` just returned for this packet, so releasing exactly that many frames is valid.
            unsafe { opened.capture.ReleaseBuffer(frames) }
                .map_err(|error| format!("microphone stream failed: {}", hresult(&error)))?;
            if samples.is_empty() {
                continue;
            }
            let pts_us =
                (qpc_position > 0).then(|| i64::try_from(qpc_position / 10).unwrap_or(i64::MAX));
            if sender
                .send(Message::Packet(Packet {
                    source: Source::Microphone,
                    samples,
                    sample_rate: rate,
                    pts_us,
                    arrival_us: elapsed_us(clock),
                    resumed: false,
                }))
                .is_err()
            {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn hresult(error: &windows::core::Error) -> String {
    format!("{} ({:#010x})", error.message(), error.code().0 as u32)
}

/// Format tags and the subtype tail used to build the extensible float
/// format handed to and read back from a WASAPI endpoint; decoding its
/// frames uses the shared [`crate::dsp::MixFormat`].
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// The bytes after `Data1` shared by the KSDATAFORMAT_SUBTYPE GUIDs.
const SUBTYPE_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// A `WAVEFORMATEXTENSIBLE` for 32-bit float audio, as raw bytes.
fn float_format_bytes(channels: u16, sample_rate: u32, channel_mask: u32) -> Vec<u8> {
    let block_align = channels * 4;
    let mut bytes = Vec::with_capacity(40);
    bytes.extend(WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(sample_rate.to_le_bytes());
    bytes.extend((sample_rate * u32::from(block_align)).to_le_bytes());
    bytes.extend(block_align.to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    bytes.extend(22_u16.to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    bytes.extend(channel_mask.to_le_bytes());
    bytes.extend(u32::from(WAVE_FORMAT_IEEE_FLOAT).to_le_bytes());
    bytes.extend(SUBTYPE_TAIL);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_deadline_passes_once_reached() {
        assert!(deadline_passed(Instant::now()));
        assert!(!deadline_passed(Instant::now() + Duration::from_secs(30)));
    }

    #[test]
    fn endpoint_interface_path_matches_media_device_ids() {
        assert_eq!(
            endpoint_interface_path("{0.0.1.00000000}.{784DE0B4-F887-4314-83B9-4CCA2BC6AC3B}"),
            r"\\?\swd#mmdevapi#{0.0.1.00000000}.{784de0b4-f887-4314-83b9-4cca2bc6ac3b}#{2eef81be-33fa-4800-9670-1cd474972c3f}"
        );
    }

    #[test]
    fn fixed_buffers_go_past_a_short_reported_range() {
        let reported = SupportedBufferSize::Range { min: 144, max: 480 };
        assert_eq!(
            fixed_buffer_sizes(48_000, &reported),
            vec![
                BufferSize::Fixed(480),
                BufferSize::Fixed(960),
                BufferSize::Fixed(4_800),
            ]
        );
        assert_eq!(
            fixed_buffer_sizes(48_000, &SupportedBufferSize::Unknown),
            vec![BufferSize::Fixed(960), BufferSize::Fixed(4_800)]
        );
    }

    fn refused(step: &str) -> Failure {
        Failure {
            mix: None,
            error: format!("{step}: refused"),
        }
    }

    #[test]
    fn the_first_buffer_is_two_hundred_milliseconds_at_the_actual_rate() {
        assert_eq!(short_buffer_frames(44_100), 8_820);
        assert_eq!(short_buffer_frames(48_000), 9_600);
        assert_eq!(short_buffer_frames(1), 1);
        assert_eq!(short_buffer_hns(44_100), 2_000_000);
        assert_eq!(short_buffer_hns(48_000), 2_000_000);
        assert_eq!(Path::ShortBuffer.buffer_hns(Some(48_000)), 2_000_000);
        assert_eq!(Path::ShortBuffer.buffer_hns(None), 0);
        assert_eq!(Path::Event.buffer_hns(Some(48_000)), 0);
    }

    #[test]
    fn the_short_buffer_is_tried_before_the_default_buffer() {
        assert_eq!(PATHS[0], Path::ShortBuffer);
        assert_eq!(PATHS[1], Path::Event);
    }

    #[test]
    fn an_accepted_short_buffer_stops_the_search() {
        let stop = AtomicBool::new(false);
        let mut tried = Vec::new();
        let opened = try_paths(&PATHS, false, &stop, |path| {
            tried.push(path);
            Ok::<Path, Failure>(path)
        });
        assert_eq!(opened, Ok(Path::ShortBuffer));
        assert_eq!(tried, vec![Path::ShortBuffer]);
    }

    #[test]
    fn a_refused_short_buffer_falls_back_to_the_default_buffer() {
        let stop = AtomicBool::new(false);
        let mut tried = Vec::new();
        let opened = try_paths(&PATHS, false, &stop, |path| {
            tried.push(path);
            match path {
                Path::ShortBuffer => Err(refused("Initialize")),
                _ => Ok(path),
            }
        });
        assert_eq!(opened, Ok(Path::Event));
        assert_eq!(tried, vec![Path::ShortBuffer, Path::Event]);
    }

    #[test]
    fn the_search_recovers_after_the_short_and_default_buffers_both_fail() {
        let stop = AtomicBool::new(false);
        let mut tried = Vec::new();
        let opened = try_paths(&PATHS, false, &stop, |path| {
            tried.push(path);
            match path {
                Path::ShortBuffer | Path::Event => Err(refused("Initialize")),
                _ => Ok(path),
            }
        });
        assert_eq!(opened, Ok(Path::Polling));
        assert_eq!(tried, vec![Path::ShortBuffer, Path::Event, Path::Polling]);
    }

    #[test]
    fn when_every_path_fails_the_error_names_each_one() {
        let stop = AtomicBool::new(false);
        let error = try_paths::<()>(&PATHS, false, &stop, |_| Err(refused("Initialize")))
            .expect_err("every path refused");
        assert!(error.contains("mix format unknown"), "{error}");
        assert!(error.contains("ShortBuffer"), "{error}");
        assert!(error.contains("Event"), "{error}");
        assert!(error.contains("Polling"), "{error}");
        assert!(!error.contains("DefaultInterfaceActivation"), "{error}");
    }

    #[test]
    fn a_meeting_finds_the_input_its_call_uses_by_uid() {
        let names = ["MacBook Pro Microphone", "Hex Microphone", "Jabra Evolve"].map(String::from);
        let ids = ["BuiltIn", "HexMic", "Jabra"].map(|id| Some(id.to_owned()));
        assert_eq!(position("Jabra", &ids, &names), Some(2));
        assert_eq!(position("BuiltIn", &ids, &names), Some(0));
        assert_eq!(position("HexMic", &ids, &names), None);
        assert_eq!(position("Unplugged", &ids, &names), None);
        assert_eq!(position("Jabra", &[None, None, None], &names), None);
    }

    /// The mix format the Intel Smart Sound microphone reported.
    fn intel_smart_sound() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(0xFFFE_u16.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(48_000_u32.to_le_bytes());
        bytes.extend(384_000_u32.to_le_bytes());
        bytes.extend(8_u16.to_le_bytes());
        bytes.extend(32_u16.to_le_bytes());
        bytes.extend(22_u16.to_le_bytes());
        bytes.extend(32_u16.to_le_bytes());
        bytes.extend(3_u32.to_le_bytes());
        bytes.extend(3_u32.to_le_bytes());
        bytes.extend(SUBTYPE_TAIL);
        bytes
    }

    #[test]
    fn reads_an_extensible_float_mix_format() {
        let format = MixFormat::parse(&intel_smart_sound()).unwrap();
        assert_eq!(
            format,
            MixFormat {
                tag: WAVE_FORMAT_EXTENSIBLE,
                channels: 2,
                sample_rate: 48_000,
                block_align: 8,
                bits_per_sample: 32,
                valid_bits: 32,
                channel_mask: 3,
                sample: Some(crate::dsp::Sample::Float),
            }
        );
        assert!(format.is_decodable());
    }

    #[test]
    fn mixes_float_frames_of_equal_power_to_their_average() {
        let format = MixFormat::parse(&intel_smart_sound()).unwrap();
        let bytes: Vec<u8> = [0.5_f32, 0.25, 0.25, 0.5]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        assert_eq!(
            format.decode_mono(&bytes, &mut Downmix::new(2, 48_000)),
            vec![0.375, 0.375]
        );
    }
}
