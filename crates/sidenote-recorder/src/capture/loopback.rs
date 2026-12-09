//! Windows system-output capture through WASAPI loopback of the default
//! render device, using cpal.
//!
//! Wave 1 slice W4. Adapted from Hex `src/meeting/windows.rs` (MIT); see ADR 0011.
//!
//! cpal opens an input stream on an output device in loopback mode. Loopback
//! delivers nothing while nothing plays, so silence is not a failure here:
//! the track writer pads the gap once audio resumes. A stream error other
//! than an xrun or a realtime-denied report ends the source: the failure is
//! delivered once as [`SourceEvent::Failed`], and later [`AudioSource::recv`]
//! calls return [`SourceEvent::Ended`]. If the default output changes, the
//! source likewise returns `Failed` once, so the caller can reopen it on the
//! new default device. Packets are mono, resampled to
//! [`crate::ASR_SAMPLE_RATE`], and stamped on the shared capture clock.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample, StreamConfig};

use super::{AudioSource, Packet, SourceEvent};
use crate::{RecorderError, Source};

/// Bounded hand-off between the cpal callback and [`AudioSource::recv`].
const QUEUE_CAPACITY: usize = 256;
/// How often the source checks that the default output has not changed.
const ROUTE_CHECK: Duration = Duration::from_secs(2);

/// Windows system-output capture: WASAPI loopback of the default render
/// device, downmixed to mono at [`crate::ASR_SAMPLE_RATE`].
pub struct SystemCapture {
    /// The running loopback stream; taken on failure and by `stop`.
    stream: Option<cpal::Stream>,
    /// Mono native-rate buffers from the cpal callback.
    buffers: Receiver<Vec<f32>>,
    /// Fatal stream errors from the cpal error callback.
    errors: Receiver<String>,
    /// Name of the default output this capture was opened on.
    output_name: String,
    /// Converts the device rate to [`crate::ASR_SAMPLE_RATE`].
    resampler: To16k,
    /// Shared capture clock; packet arrivals are measured from it.
    clock: Instant,
    /// When the default output was last re-checked.
    route_checked: Instant,
    /// `stop` was called; later `recv` calls return `Ended`.
    stopped: bool,
    /// A failure was already reported; later `recv` calls return `Ended`.
    failed: bool,
}

impl SystemCapture {
    /// Opens loopback on the default render device.
    ///
    /// `clock` is the shared capture clock packet arrivals are stamped on.
    pub fn open(clock: Instant) -> Result<Self, RecorderError> {
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            return Err(RecorderError::Device(
                "no audio output device is available".to_string(),
            ));
        };
        let output_name = device_name(&device);
        let (sender, buffers) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (error_sender, errors) = mpsc::sync_channel(1);
        let (stream, rate) = open_output(&device, sender, error_sender)?;
        let resampler = To16k::new(rate).ok_or_else(|| {
            RecorderError::Device("system audio loopback reported a zero sample rate".to_string())
        })?;
        Ok(Self {
            stream: Some(stream),
            buffers,
            errors,
            output_name,
            resampler,
            clock,
            route_checked: Instant::now(),
            stopped: false,
            failed: false,
        })
    }

    /// Ends the stream and reports the failure pending in `message` once.
    fn fail(&mut self, message: String) -> SourceEvent {
        self.stream = None;
        self.failed = true;
        SourceEvent::Failed(message)
    }
}

impl AudioSource for SystemCapture {
    fn source(&self) -> Source {
        Source::System
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if self.stopped || self.failed {
            return SourceEvent::Ended;
        }
        if let Ok(error) = self.errors.try_recv() {
            return self.fail(error);
        }
        if self.route_checked.elapsed() >= ROUTE_CHECK {
            self.route_checked = Instant::now();
            if default_output_name() != self.output_name {
                return self.fail("the audio outputs changed".to_string());
            }
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.buffers.recv_timeout(remaining) {
                Ok(first) => {
                    let mut native = first;
                    while let Ok(next) = self.buffers.try_recv() {
                        native.extend(next);
                    }
                    let samples = self.resampler.push(&native);
                    if samples.is_empty() {
                        if Instant::now() >= deadline {
                            return SourceEvent::Timeout;
                        }
                        continue;
                    }
                    return SourceEvent::Packet(Packet {
                        source: Source::System,
                        samples,
                        sample_rate: crate::ASR_SAMPLE_RATE,
                        pts_us: None,
                        arrival_us: u64::try_from(self.clock.elapsed().as_micros())
                            .unwrap_or(u64::MAX),
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout) => return SourceEvent::Timeout,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if let Ok(error) = self.errors.try_recv() {
                        return self.fail(error);
                    }
                    return self.fail("system audio loopback disconnected".to_string());
                }
            }
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.stream = None;
    }
}

/// The name of `device`, or empty when the host does not report one.
fn device_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|description| description.name().to_owned())
        .unwrap_or_default()
}

/// The name of the current default render device, or empty when there is none.
fn default_output_name() -> String {
    cpal::default_host()
        .default_output_device()
        .map(|device| device_name(&device))
        .unwrap_or_default()
}

/// Opens and starts `device`'s loopback.
fn open_output(
    device: &cpal::Device,
    sender: SyncSender<Vec<f32>>,
    errors: SyncSender<String>,
) -> Result<(cpal::Stream, u32), RecorderError> {
    let supported = device.default_output_config().map_err(|error| {
        RecorderError::Device(format!(
            "could not read the output device configuration: {error}"
        ))
    })?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let stream = match sample_format {
        SampleFormat::F32 => loopback(device, &config, sender, errors, |s: f32| s)?,
        SampleFormat::I16 => loopback(device, &config, sender, errors, |s: i16| {
            f32::from(s) / f32::from(i16::MAX)
        })?,
        SampleFormat::I32 => loopback(device, &config, sender, errors, |s: i32| {
            s as f32 / i32::MAX as f32
        })?,
        format => {
            return Err(RecorderError::Device(format!(
                "unsupported output sample format: {format:?}"
            )));
        }
    };
    stream.play().map_err(|error| {
        RecorderError::Device(format!("could not start system audio loopback: {error}"))
    })?;
    Ok((stream, config.sample_rate))
}

/// Averages each frame's channels into one mono sample, dropping any
/// trailing partial frame. This is a private stand-in for
/// `crate::dsp::downmix` until slice W2 lands.
fn downmix<T: Copy>(data: &[T], channels: usize, convert: &impl Fn(T) -> f32) -> Vec<f32> {
    data.chunks_exact(channels)
        .map(|frame| frame.iter().map(|&s| convert(s)).sum::<f32>() / channels as f32)
        .collect()
}

/// Opens `device` in loopback mode, sending downmixed mono audio.
///
/// A buffer discontinuity (WASAPI's data-discontinuity flag) is reported as
/// an xrun while the stream keeps delivering audio, and a realtime-denied
/// report likewise need not end capture, so both are ignored here: ending
/// the source on either left the system track empty in Hex. Any other error
/// is sent on `errors` for [`AudioSource::recv`] to report.
fn loopback<T: SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: &StreamConfig,
    sender: SyncSender<Vec<f32>>,
    errors: SyncSender<String>,
    convert: impl Fn(T) -> f32 + Send + 'static,
) -> Result<cpal::Stream, RecorderError> {
    let channels = usize::from(config.channels).max(1);
    device
        .build_input_stream(
            *config,
            move |data: &[T], _| {
                let mono = downmix(data, channels, &convert);
                let _ = sender.try_send(mono);
            },
            move |error: cpal::Error| {
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
                ) {
                    return;
                }
                let _ = errors.try_send(error.to_string());
            },
            None,
        )
        .map_err(|error| {
            RecorderError::Device(format!("could not open system audio loopback: {error}"))
        })
}

/// Converts a device rate to [`crate::ASR_SAMPLE_RATE`] by linear
/// interpolation. A private interim helper; slice W2's rubato resampler in
/// `crate::dsp` replaces it once that slice lands.
struct To16k {
    /// Input samples per output sample.
    step: f32,
    /// The device already runs at [`crate::ASR_SAMPLE_RATE`].
    passthrough: bool,
    /// The last input sample, held for interpolation into the next one.
    prev: Option<f32>,
    /// Fractional position of the next output between `prev` and the next
    /// input sample.
    phase: f32,
}

impl To16k {
    /// Returns `None` for a zero device rate.
    fn new(rate: u32) -> Option<Self> {
        if rate == 0 {
            return None;
        }
        Some(Self {
            step: rate as f32 / crate::ASR_SAMPLE_RATE as f32,
            passthrough: rate == crate::ASR_SAMPLE_RATE,
            prev: None,
            phase: 0.0,
        })
    }

    /// Resamples `samples`; the final input sample is held for the next call.
    fn push(&mut self, samples: &[f32]) -> Vec<f32> {
        if self.passthrough {
            return samples.to_vec();
        }
        let mut out = Vec::new();
        for &sample in samples {
            let Some(prev) = self.prev else {
                self.prev = Some(sample);
                continue;
            };
            while self.phase <= 1.0 {
                out.push(prev + (sample - prev) * self.phase);
                self.phase += self.step;
            }
            self.phase -= 1.0;
            self.prev = Some(sample);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{To16k, downmix};
    use crate::ASR_SAMPLE_RATE;

    #[test]
    fn downmix_averages_channels_and_drops_a_partial_frame() {
        let stereo = [1.0f32, -1.0, 0.5, 0.5, 9.0];
        assert_eq!(downmix(&stereo, 2, &|s: f32| s), vec![0.0, 0.5]);
        assert_eq!(downmix(&stereo[..2], 2, &|s: f32| s * 2.0), vec![0.0]);
    }

    #[test]
    fn to16k_passes_16khz_audio_through_unchanged() {
        let mut resampler = To16k::new(ASR_SAMPLE_RATE).expect("16 kHz is a valid rate");
        let input = [0.25f32, -0.5, 0.75];
        assert_eq!(resampler.push(&input), input);
    }

    #[test]
    fn to16k_reduces_48khz_audio_to_about_a_third() {
        let mut resampler = To16k::new(48_000).expect("48 kHz is a valid rate");
        let input: Vec<f32> = (0..300).map(|i| i as f32 / 300.0).collect();
        let output = resampler.push(&input);
        assert!(
            output.len() >= 98 && output.len() <= 101,
            "{}",
            output.len()
        );
        assert_eq!(output.first(), Some(&0.0));
        assert!(output.iter().all(|s| (0.0..=1.0).contains(s)));
    }

    #[test]
    fn to16k_rejects_a_zero_rate() {
        assert!(To16k::new(0).is_none());
    }
}
