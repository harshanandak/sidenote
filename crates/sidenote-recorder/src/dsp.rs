//! Signal helpers: input level metering, downmix to mono, and streaming resampling
//! to [`crate::ASR_SAMPLE_RATE`].
//!
//! Wave 1 slice W2. Adapted from Hex `src/audio/input_level.rs`,
//! `src/audio/mix_format.rs`, and the `StreamingResampler` in
//! `src/dictation.rs` (MIT); see ADR 0011.

use crate::downmix::Downmix;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _, WindowFunction};
use std::fmt;
use std::io;

/// How fast the meter falls toward a quieter chunk's RMS, per pushed chunk.
const RELEASE: f32 = 0.2;

/// A smoothed RMS level meter for one audio track, owned by its caller
/// (Hex keeps its peak in a global atomic; [`LevelMeter`] is a plain value).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LevelMeter {
    level: f32,
}

impl LevelMeter {
    /// A meter reading silence.
    pub fn new() -> Self {
        Self { level: 0.0 }
    }

    /// Feeds one chunk: the level jumps straight to the chunk's RMS when the
    /// chunk is louder, and falls toward it by [`RELEASE`] when it is quieter.
    /// Non-finite samples count as silence; the level stays in `0.0..=1.0`.
    pub fn push(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let energy = samples
            .iter()
            .map(|sample| {
                let value = if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                value * value
            })
            .sum::<f32>()
            / samples.len() as f32;
        let target = energy.max(0.0).sqrt().min(1.0);
        if target >= self.level {
            self.level = target;
        } else {
            self.level += (target - self.level) * RELEASE;
        }
    }

    /// The current smoothed RMS level, in `0.0..=1.0`.
    pub fn level(&self) -> f32 {
        self.level.clamp(0.0, 1.0)
    }
}

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// The bytes after `Data1` shared by the KSDATAFORMAT_SUBTYPE GUIDs.
const SUBTYPE_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// A `WAVEFORMATEXTENSIBLE` for 32-bit float audio, as raw bytes.
pub fn float_format_bytes(channels: u16, sample_rate: u32, channel_mask: u32) -> Vec<u8> {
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

/// How one sample in a [`MixFormat`] is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// IEEE float samples.
    Float,
    /// Integer PCM samples, packed from the high bits of their container.
    Int,
}

/// The shared-mode mix format a WASAPI endpoint reports, read from its raw
/// `WAVEFORMATEX` bytes, and decoding of its frames to mono `f32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MixFormat {
    /// The format tag, such as PCM, IEEE float, or extensible.
    pub tag: u16,
    /// Channels per frame.
    pub channels: u16,
    /// Frames per second.
    pub sample_rate: u32,
    /// Bytes per frame.
    pub block_align: u16,
    /// Bits per sample in the container.
    pub bits_per_sample: u16,
    /// Valid bits per sample; equal to `bits_per_sample` outside extensible formats.
    pub valid_bits: u16,
    /// Speaker position mask, or zero outside extensible formats.
    pub channel_mask: u32,
    /// `None` when the format tag or subformat is not PCM or IEEE float.
    pub sample: Option<Sample>,
}

impl MixFormat {
    /// Reads a `WAVEFORMATEX`, and its `WAVEFORMATEXTENSIBLE` tail when the
    /// tag says so, from `bytes` (little-endian, `18 + cbSize` long).
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        let tag = u16_at(0)?;
        let bits_per_sample = u16_at(14)?;
        let mut format = Self {
            tag,
            channels: u16_at(2)?,
            sample_rate: u32_at(4)?,
            block_align: u16_at(12)?,
            bits_per_sample,
            valid_bits: bits_per_sample,
            channel_mask: 0,
            sample: match tag {
                WAVE_FORMAT_PCM => Some(Sample::Int),
                WAVE_FORMAT_IEEE_FLOAT => Some(Sample::Float),
                _ => None,
            },
        };
        if tag == WAVE_FORMAT_EXTENSIBLE && u16_at(16)? >= 22 {
            format.valid_bits = u16_at(18)?;
            format.channel_mask = u32_at(20)?;
            let subformat = bytes.get(24..40)?;
            format.sample = if subformat[4..] != SUBTYPE_TAIL {
                None
            } else {
                match u32_at(24)? {
                    1 => Some(Sample::Int),
                    3 => Some(Sample::Float),
                    _ => None,
                }
            };
        }
        Some(format)
    }

    /// Bytes per sample, when this format can be decoded.
    fn sample_bytes(&self) -> Option<usize> {
        let bytes = usize::from(self.bits_per_sample / 8);
        let decodable = match self.sample? {
            Sample::Float => matches!(bytes, 4 | 8),
            Sample::Int => matches!(bytes, 2..=4),
        };
        (decodable
            && self.channels > 0
            && usize::from(self.block_align) == bytes * usize::from(self.channels))
        .then_some(bytes)
    }

    /// Whether [`MixFormat::decode_mono`] can decode this format.
    pub fn is_decodable(&self) -> bool {
        self.sample_bytes().is_some()
    }

    /// Mixes each whole frame in `bytes` to one mono sample through the
    /// stream's `downmix`, which restarts if its channel count differs. Packed 24-bit
    /// and 32-bit containers keep the value in the high bits, so both scale
    /// from a full 32-bit word. A partial trailing frame is dropped.
    pub fn decode_mono(&self, bytes: &[u8], downmix: &mut Downmix) -> Vec<f32> {
        let Some(width) = self.sample_bytes() else {
            return Vec::new();
        };
        let channels = usize::from(self.channels);
        let decode = |sample: &[u8]| -> f32 {
            match (self.sample, width) {
                (Some(Sample::Float), 4) => match sample.try_into() {
                    Ok(bytes) => f32::from_le_bytes(bytes),
                    Err(_) => 0.0,
                },
                (Some(Sample::Float), _) => match sample.try_into() {
                    Ok(bytes) => f64::from_le_bytes(bytes) as f32,
                    Err(_) => 0.0,
                },
                (_, 2) => f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32_768.0,
                (_, 3) => {
                    i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) as f32
                        / 2_147_483_648.0
                }
                _ => {
                    i32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) as f32
                        / 2_147_483_648.0
                }
            }
        };
        if downmix.channels() != channels {
            *downmix = Downmix::new(channels, self.sample_rate);
        }
        let block = width * channels;
        downmix.mix(bytes.len() / block, |frame, channel| {
            let at = frame * block + channel * width;
            decode(&bytes[at..at + width])
        })
    }
}

impl fmt::Display for MixFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sample = match self.sample {
            Some(Sample::Float) => "float",
            Some(Sample::Int) => "int",
            None => "unknown",
        };
        write!(
            f,
            "{} channels, {} Hz, {}-bit {sample} (tag {:#06x}, valid {} bits, block {}, mask {:#x})",
            self.channels,
            self.sample_rate,
            self.bits_per_sample,
            self.tag,
            self.valid_bits,
            self.block_align,
            self.channel_mask,
        )
    }
}

/// Averages each whole frame of interleaved samples to one mono sample.
/// A partial trailing frame is dropped; zero channels yield no samples.
pub fn downmix(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let channels = usize::from(channels);
    if channels == 0 {
        return Vec::new();
    }
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Input samples per resampling chunk.
const CHUNK_SIZE: usize = 1024;

/// Resamples one mono chunk. A partial chunk is padded with silence, so an
/// empty partial chunk flushes the resampler's delay.
fn resample_chunk(resampler: &mut Fft<f32>, samples: &[f32], partial: bool) -> Vec<f32> {
    let Ok(input) = InterleavedSlice::new(samples, 1, samples.len()) else {
        return Vec::new();
    };
    let indexing = partial.then(|| rubato::Indexing {
        partial_len: Some(samples.len()),
        ..rubato::Indexing::default()
    });
    match resampler.process(&input, indexing.as_ref()) {
        Ok(output) => output.take_data(),
        Err(_) => Vec::new(),
    }
}

/// Streaming resampler to [`crate::ASR_SAMPLE_RATE`] for long recordings that
/// must not be held in memory. Output excludes the resampler delay, and the
/// total length after [`Resampler::flush`] matches the whole-buffer conversion.
pub struct Resampler {
    source_rate: u32,
    resampler: Option<Fft<f32>>,
    input: Vec<f32>,
    source_samples: usize,
    delay_remaining: usize,
    produced: usize,
    flushed: bool,
}

impl Resampler {
    /// Builds a resampler from `from_rate` to [`crate::ASR_SAMPLE_RATE`];
    /// the ASR rate itself passes through unchanged.
    pub fn new(from_rate: u32) -> io::Result<Self> {
        if from_rate == 0 {
            return Err(io::Error::other("source sample rate must not be zero"));
        }
        let resampler = (from_rate != crate::ASR_SAMPLE_RATE)
            .then(|| {
                Fft::new_custom(
                    from_rate as usize,
                    crate::ASR_SAMPLE_RATE as usize,
                    CHUNK_SIZE,
                    1,
                    1,
                    WindowFunction::BlackmanHarris2,
                    FixedSync::Input,
                )
                .map_err(io::Error::other)
            })
            .transpose()?;
        let delay_remaining = resampler.as_ref().map_or(0, |r| r.output_delay());
        Ok(Self {
            source_rate: from_rate,
            resampler,
            input: Vec::with_capacity(CHUNK_SIZE),
            source_samples: 0,
            delay_remaining,
            produced: 0,
            flushed: false,
        })
    }

    /// Resamples `samples`, returning what is ready at the ASR rate.
    /// Pushes after [`Resampler::flush`] yield nothing.
    pub fn push(&mut self, mut samples: &[f32]) -> Vec<f32> {
        if self.flushed {
            return Vec::new();
        }
        self.source_samples += samples.len();
        let Some(resampler) = &mut self.resampler else {
            self.produced += samples.len();
            return samples.to_vec();
        };
        let mut output = Vec::new();
        while !samples.is_empty() {
            let take = samples.len().min(CHUNK_SIZE - self.input.len());
            self.input.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.input.len() == CHUNK_SIZE {
                output.extend(resample_chunk(resampler, &self.input, false));
                self.input.clear();
            }
        }
        self.trim_delay(output)
    }

    /// How much pushed audio has not come out yet, in microseconds. The last
    /// output ends this long before the last pushed sample.
    pub(crate) fn held_back_us(&self) -> u64 {
        let expected = self.source_samples as u64 * u64::from(crate::ASR_SAMPLE_RATE)
            / u64::from(self.source_rate);
        expected.saturating_sub(self.produced as u64) * 1_000_000
            / u64::from(crate::ASR_SAMPLE_RATE)
    }

    /// Flushes the resampler tail so the total produced matches converting
    /// everything pushed at [`Resampler::new`]'s rate. Terminal: a second
    /// call returns nothing.
    pub fn flush(&mut self) -> Vec<f32> {
        if self.flushed {
            return Vec::new();
        }
        self.flushed = true;
        let expected =
            self.source_samples * crate::ASR_SAMPLE_RATE as usize / self.source_rate as usize;
        let Some(mut resampler) = self.resampler.take() else {
            return Vec::new();
        };
        let mut output = Vec::new();
        if !self.input.is_empty() {
            let flushed = resample_chunk(&mut resampler, &self.input, true);
            self.input.clear();
            output.extend(self.trim_delay(flushed));
        }
        for _ in 0..8 {
            if self.produced >= expected {
                break;
            }
            let flushed = resample_chunk(&mut resampler, &[], true);
            output.extend(self.trim_delay(flushed));
        }
        let excess = self.produced.saturating_sub(expected);
        output.truncate(output.len().saturating_sub(excess));
        output
    }

    /// Drops the resampler delay from the front of `output`, once.
    fn trim_delay(&mut self, mut output: Vec<f32>) -> Vec<f32> {
        let trimmed = self.delay_remaining.min(output.len());
        output.drain(..trimmed);
        self.delay_remaining -= trimmed;
        self.produced += output.len();
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(format: &MixFormat, bytes: &[u8]) -> Vec<f32> {
        let mut downmix = Downmix::new(usize::from(format.channels), format.sample_rate);
        format.decode_mono(bytes, &mut downmix)
    }

    /// The mix format the Intel Smart Sound microphone reported in #988.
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
                sample: Some(Sample::Float),
            }
        );
        assert!(format.is_decodable());
        assert_eq!(
            format.to_string(),
            "2 channels, 48000 Hz, 32-bit float (tag 0xfffe, valid 32 bits, block 8, mask 0x3)"
        );
    }

    #[test]
    fn builds_float_formats_byte_for_byte() {
        assert_eq!(float_format_bytes(2, 48_000, 3), intel_smart_sound());
        let mono = MixFormat::parse(&float_format_bytes(1, 16_000, 4)).unwrap();
        assert_eq!(
            mono.to_string(),
            "1 channels, 16000 Hz, 32-bit float (tag 0xfffe, valid 32 bits, block 4, mask 0x4)"
        );
        assert!(mono.is_decodable());
    }

    #[test]
    fn rejects_unknown_subformats_and_truncated_bytes() {
        let mut bytes = intel_smart_sound();
        bytes[24] = 0x92;
        assert!(!MixFormat::parse(&bytes).unwrap().is_decodable());
        assert_eq!(MixFormat::parse(&bytes[..10]), None);
        assert_eq!(MixFormat::parse(&bytes[..30]), None);
    }

    #[test]
    fn mixes_float_frames_of_equal_power_to_their_average() {
        let format = MixFormat::parse(&intel_smart_sound()).unwrap();
        let bytes: Vec<u8> = [0.5_f32, 0.25, 0.25, 0.5]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        assert_eq!(decode(&format, &bytes), vec![0.375, 0.375]);
    }

    #[test]
    fn one_live_input_of_six_keeps_its_level() {
        let format = MixFormat::parse(&float_format_bytes(6, 48_000, 0)).unwrap();
        let bytes: Vec<u8> = (0..480)
            .flat_map(|_| [0.0_f32, 0.0, 0.25, 0.0, 0.0, 0.0])
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut downmix = Downmix::new(6, 48_000);
        format.decode_mono(&bytes, &mut downmix);
        let mono = format.decode_mono(&bytes, &mut downmix);
        assert_eq!(mono, vec![0.25; 480]);
    }

    #[test]
    fn a_new_channel_count_restarts_the_downmix() {
        let format = MixFormat::parse(&intel_smart_sound()).unwrap();
        let bytes: Vec<u8> = [0.5_f32, 0.25, 0.25, 0.5]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut downmix = Downmix::new(6, 48_000);
        assert_eq!(format.decode_mono(&bytes, &mut downmix), vec![0.375, 0.375]);
        assert_eq!(downmix.channels(), 2);
    }

    #[test]
    fn decodes_integer_mix_formats() {
        let pcm = |bits: u16, channels: u16| MixFormat {
            tag: WAVE_FORMAT_PCM,
            channels,
            sample_rate: 44_100,
            block_align: bits / 8 * channels,
            bits_per_sample: bits,
            valid_bits: bits,
            channel_mask: 0,
            sample: Some(Sample::Int),
        };
        let sixteen: Vec<u8> = [16_384_i16, -32_768]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        assert_eq!(decode(&pcm(16, 1), &sixteen), vec![0.5, -1.0]);
        assert_eq!(decode(&pcm(24, 1), &[0x00, 0x00, 0x40]), vec![0.5]);
        let thirty_two = (i32::MIN / 2).to_le_bytes();
        assert_eq!(decode(&pcm(32, 1), &thirty_two), vec![-0.5]);
        assert_eq!(decode(&pcm(16, 2), &sixteen[..3]), Vec::<f32>::new());
    }

    #[test]
    fn refuses_a_block_align_that_does_not_match_the_channels() {
        let mut format = MixFormat::parse(&intel_smart_sound()).unwrap();
        format.block_align = 6;
        assert!(!format.is_decodable());
        assert!(decode(&format, &[0; 12]).is_empty());
    }

    #[test]
    fn level_meter_tracks_rms_and_decays_toward_quiet() {
        let mut meter = LevelMeter::new();
        assert_eq!(meter.level(), 0.0);
        meter.push(&[]);
        assert_eq!(meter.level(), 0.0);
        meter.push(&[0.0; 16]);
        assert_eq!(meter.level(), 0.0);
        meter.push(&[0.5; 16]);
        assert_eq!(meter.level(), 0.5);
        meter.push(&[0.0; 16]);
        assert!(
            meter.level() < 0.5 && meter.level() > 0.0,
            "{}",
            meter.level()
        );
        let before = meter.level();
        meter.push(&[0.0; 16]);
        assert!(meter.level() < before);
        meter.push(&[2.0; 16]);
        assert_eq!(meter.level(), 1.0);
    }

    #[test]
    fn downmix_averages_whole_frames_only() {
        assert_eq!(downmix(&[0.5, 0.25, -1.0, 1.0], 2), vec![0.375, 0.0]);
        assert_eq!(downmix(&[0.5, 0.25, -1.0], 2), vec![0.375]);
        assert_eq!(downmix(&[0.5], 0), Vec::<f32>::new());
        assert_eq!(downmix(&[], 2), Vec::<f32>::new());
    }

    #[test]
    fn streaming_resampler_matches_whole_buffer_conversion() {
        for rate in [16_000, 44_100, 48_000] {
            let source: Vec<f32> = (0..rate as usize * 3 + 777)
                .map(|index| (index as f32 * 0.013).sin() * 0.4)
                .collect();
            let mut whole_resampler = Resampler::new(rate).unwrap();
            let mut whole = whole_resampler.push(&source);
            whole.extend(whole_resampler.flush());
            let mut streaming = Resampler::new(rate).unwrap();
            let mut output = Vec::new();
            for block in source.chunks(1_337) {
                output.extend(streaming.push(block));
            }
            output.extend(streaming.flush());
            assert_eq!(output.len(), whole.len(), "rate {rate}");
            assert!(
                output
                    .iter()
                    .zip(&whole)
                    .all(|(left, right)| (left - right).abs() < 1e-5),
                "rate {rate}"
            );
        }
    }

    #[test]
    fn resampler_flushes_the_end_of_the_recording() {
        for (sample_rate, input_len) in [
            (44_100, 1_337),
            (44_100, 4_410),
            (48_000, 1_024),
            (48_000, 4_800),
        ] {
            let mut resampler = Resampler::new(sample_rate).unwrap();
            let mut samples = resampler.push(&vec![0.5; input_len]);
            samples.extend(resampler.flush());
            let expected = input_len * crate::ASR_SAMPLE_RATE as usize / sample_rate as usize;
            assert_eq!(samples.len(), expected);
            assert!(samples.last().is_some_and(|sample| *sample > 0.25));
        }
    }

    #[test]
    fn resampler_passes_the_asr_rate_through_and_rejects_zero() {
        assert!(Resampler::new(0).is_err());
        let mut resampler = Resampler::new(crate::ASR_SAMPLE_RATE).unwrap();
        assert_eq!(resampler.push(&[0.25, -0.5]), vec![0.25, -0.5]);
        assert!(resampler.flush().is_empty());
        assert!(resampler.flush().is_empty());
    }
}
