//! Seekable 16 kHz WAV span reader that streams only the requested millisecond
//! slice from disk, keeping RSS independent of total recording length.
//!
//! Adapted from Hex `src/meeting/speakers/voiceprints/wav.rs` at `26e54a836`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::fbank::SAMPLE_RATE;

/// Most channels accepted, so a damaged header cannot inflate a read.
const MAX_CHANNELS: usize = 8;
/// Most RIFF chunks looked at, so a damaged file cannot stall the scan.
const MAX_CHUNKS: usize = 1_024;

/// Reads short spans of one open WAV file, by time.
///
/// Every time is in milliseconds from the first sample in the file. Sidenote's
/// recorder pads `system.wav` onto the transcript's timeline, so a transcript
/// time is already a position in the file and no start offset is applied.
///
/// Only 16 kHz files in 16-bit PCM or 32-bit float are accepted. Nothing here
/// resamples: a file at another rate is refused. Of several channels, the
/// first is read.
pub struct WavSpanReader {
    file: File,
    data_offset: u64,
    total_frames: usize,
    channels: usize,
    sample_kind: SampleKind,
}

#[derive(Clone, Copy)]
enum SampleKind {
    Float32,
    Pcm16,
}

impl WavSpanReader {
    /// Opens `path`, or returns `None` when it is missing, damaged or in a
    /// format this reader refuses.
    ///
    /// A recording that was never finished can hold a zero or too large data
    /// size. Its audio then runs to the end of the file as it is now.
    pub fn open(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let file_len = file.metadata().ok()?.len();
        if file_len < 44 {
            return None;
        }
        let mut header = [0_u8; 12];
        file.read_exact(&mut header).ok()?;
        if &header[..4] != b"RIFF" || &header[8..12] != b"WAVE" {
            return None;
        }
        let mut offset = 12_u64;
        let mut channels = 0usize;
        let mut sample_rate = 0u32;
        let mut sample_kind = None;

        for _ in 0..MAX_CHUNKS {
            if offset + 8 > file_len {
                break;
            }
            file.seek(SeekFrom::Start(offset)).ok()?;
            let mut chdr = [0_u8; 8];
            file.read_exact(&mut chdr).ok()?;
            let id = &chdr[..4];
            let size = u32::from_le_bytes(chdr[4..8].try_into().ok()?) as u64;
            let body = offset + 8;

            if id == b"fmt " && size >= 16 && body + size <= file_len {
                let read_len = (size as usize).min(40);
                let mut fmt = vec![0_u8; read_len];
                file.read_exact(&mut fmt).ok()?;
                let mut tag = u16::from_le_bytes(fmt[0..2].try_into().ok()?);
                channels = u16::from_le_bytes(fmt[2..4].try_into().ok()?) as usize;
                sample_rate = u32::from_le_bytes(fmt[4..8].try_into().ok()?);
                let bits = u16::from_le_bytes(fmt[14..16].try_into().ok()?);
                if tag == 0xFFFE && fmt.len() >= 26 {
                    tag = u16::from_le_bytes(fmt[24..26].try_into().ok()?);
                }
                sample_kind = match (tag, bits) {
                    (3, 32) => Some(SampleKind::Float32),
                    (1, 16) => Some(SampleKind::Pcm16),
                    _ => None,
                };
            } else if id == b"data" {
                let kind = sample_kind?;
                if sample_rate != SAMPLE_RATE as u32 || !(1..=MAX_CHANNELS).contains(&channels) {
                    return None;
                }
                let data_bytes = if size == 0 || body + size > file_len {
                    file_len.saturating_sub(body)
                } else {
                    size
                };
                let bytes_per_sample = match kind {
                    SampleKind::Float32 => 4usize,
                    SampleKind::Pcm16 => 2usize,
                };
                let frame_bytes = channels * bytes_per_sample;
                return Some(Self {
                    file,
                    data_offset: body,
                    total_frames: (data_bytes as usize) / frame_bytes,
                    channels,
                    sample_kind: kind,
                });
            }
            offset = body.checked_add(size)?.checked_add(size & 1)?;
        }
        None
    }

    /// How much audio the file holds, in whole milliseconds.
    pub(crate) fn duration_ms(&self) -> u64 {
        (self.total_frames / (SAMPLE_RATE / 1_000)) as u64
    }

    /// Whether the file holds audio up to `end_ms`.
    pub(crate) fn covers_ms(&self, end_ms: u64) -> bool {
        (end_ms as usize).saturating_mul(SAMPLE_RATE / 1_000) <= self.total_frames
    }

    /// Maximum audio window read per span (12 s covers CAM++'s three 2.0 s crops).
    const MAX_READ_SPAN_MS: u64 = 12_000;

    /// Reads `[start_ms, end_ms)` mono samples (capped to a centered 12 s window
    /// on multi-minute turns) and whether `end_ms` was fully covered on disk.
    pub(crate) fn read_range_ms(&mut self, start_ms: u64, end_ms: u64) -> Option<(Vec<f32>, bool)> {
        let frames_per_ms = SAMPLE_RATE / 1_000;
        let wanted_end = (end_ms as usize).saturating_mul(frames_per_ms);
        let complete = wanted_end <= self.total_frames;
        let max_frames = (Self::MAX_READ_SPAN_MS as usize) * frames_per_ms;
        let mut s_frame =
            ((start_ms as usize).saturating_mul(frames_per_ms)).min(self.total_frames);
        let mut e_frame = wanted_end.min(self.total_frames);
        if e_frame <= s_frame {
            return Some((Vec::new(), complete));
        }
        if e_frame - s_frame > max_frames {
            let mid = s_frame + (e_frame - s_frame) / 2;
            s_frame = mid - max_frames / 2;
            e_frame = s_frame + max_frames;
        }
        let frames = e_frame - s_frame;
        let bytes_per_sample = match self.sample_kind {
            SampleKind::Float32 => 4usize,
            SampleKind::Pcm16 => 2usize,
        };
        let frame_bytes = self.channels * bytes_per_sample;
        let byte_pos = self.data_offset + (s_frame * frame_bytes) as u64;
        self.file.seek(SeekFrom::Start(byte_pos)).ok()?;
        let mut raw = vec![0_u8; frames * frame_bytes];
        self.file.read_exact(&mut raw).ok()?;
        let ch = self.channels;
        let samples = match self.sample_kind {
            SampleKind::Float32 => raw
                .as_chunks::<4>()
                .0
                .chunks_exact(ch)
                .map(|f| f32::from_le_bytes(f[0]))
                .collect(),
            SampleKind::Pcm16 => raw
                .as_chunks::<2>()
                .0
                .chunks_exact(ch)
                .map(|f| i16::from_le_bytes(f[0]) as f32 / 32_768.0)
                .collect(),
        };
        Some((samples, complete))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::{TempDir, float_wav, pcm16_wav};

    fn open_bytes(dir: &TempDir, bytes: &[u8]) -> Option<WavSpanReader> {
        let path = dir.path("system.wav");
        fs::write(&path, bytes).unwrap();
        WavSpanReader::open(&path)
    }

    #[test]
    fn reads_unfinished_float_wav_with_a_zero_or_too_large_data_size() {
        let dir = TempDir::new("wav-unfinished");
        let samples: Vec<f32> = (0..1_600).map(|i| i as f32 / 1_600.0).collect();
        for size in [0_u32, u32::MAX] {
            let mut raw = float_wav(1, 16_000, &samples);
            raw[40..44].copy_from_slice(&size.to_le_bytes());
            let mut reader = open_bytes(&dir, &raw).unwrap();
            let (slice, complete) = reader.read_range_ms(0, 100).unwrap();
            assert!(complete);
            assert_eq!(slice.len(), 1_600);
            assert!((slice[800] - 0.5).abs() < 1e-6);
            let (tail, tail_complete) = reader.read_range_ms(50, 150).unwrap();
            assert!(!tail_complete);
            assert_eq!(tail.len(), 800);
        }
    }

    #[test]
    fn caps_multi_minute_span_reads_to_centered_twelve_second_window() {
        let dir = TempDir::new("wav-cap");
        let samples: Vec<i16> = (0..30 * 16_000_usize)
            .map(|i| (i / 16_000) as i16 * 1_000)
            .collect();
        let mut reader = open_bytes(&dir, &pcm16_wav(1, 16_000, &samples)).unwrap();
        let (slice, complete) = reader.read_range_ms(0, 30_000).unwrap();
        assert!(complete);
        assert_eq!(slice.len(), 12 * 16_000);
        assert!((slice[0] - 9_000.0 / 32_768.0).abs() < 1e-4);
        let (capped, complete) = reader.read_range_ms(0, 35_000).unwrap();
        assert!(!complete);
        assert_eq!(capped.len(), 12 * 16_000);
    }

    #[test]
    fn reads_the_first_channel_of_stereo_files() {
        let dir = TempDir::new("wav-stereo");
        let pcm: Vec<i16> = (0..1_600_i16).flat_map(|i| [i, -1]).collect();
        let float: Vec<f32> = pcm.iter().map(|&s| f32::from(s) / 32_768.0).collect();
        for raw in [pcm16_wav(2, 16_000, &pcm), float_wav(2, 16_000, &float)] {
            let mut reader = open_bytes(&dir, &raw).unwrap();
            let (slice, complete) = reader.read_range_ms(10, 20).unwrap();
            assert!(complete);
            assert_eq!(slice.len(), 160);
            assert!((slice[0] - 160.0 / 32_768.0).abs() < 1e-7);
            assert!((slice[159] - 319.0 / 32_768.0).abs() < 1e-7);
        }
    }

    #[test]
    fn a_read_past_the_end_is_empty_and_incomplete() {
        let dir = TempDir::new("wav-past-end");
        let mut reader = open_bytes(&dir, &pcm16_wav(1, 16_000, &[7; 1_600])).unwrap();
        for (start_ms, end_ms) in [(100, 200), (5_000, 6_000), (u64::MAX - 1, u64::MAX)] {
            let (slice, complete) = reader.read_range_ms(start_ms, end_ms).unwrap();
            assert!(slice.is_empty());
            assert!(!complete);
            assert!(!reader.covers_ms(end_ms));
        }
        assert!(reader.covers_ms(100));
    }

    #[test]
    fn refuses_other_sample_rates_and_sample_formats() {
        let dir = TempDir::new("wav-rate");
        for rate in [0, 8_000, 44_100, 48_000, u32::MAX] {
            assert!(open_bytes(&dir, &pcm16_wav(1, rate, &[0; 1_600])).is_none());
        }
        let mut raw = pcm16_wav(1, 16_000, &[0; 1_600]);
        raw[34..36].copy_from_slice(&24_u16.to_le_bytes());
        assert!(open_bytes(&dir, &raw).is_none());
    }

    #[test]
    fn truncated_headers_are_refused() {
        let dir = TempDir::new("wav-truncated");
        let raw = pcm16_wav(1, 16_000, &[7; 1_600]);
        for len in 0..44 {
            assert!(open_bytes(&dir, &raw[..len]).is_none(), "{len} bytes");
        }
        let mut header_only = open_bytes(&dir, &raw[..44]).unwrap();
        let (slice, complete) = header_only.read_range_ms(0, 100).unwrap();
        assert!(slice.is_empty());
        assert!(!complete);
    }

    #[test]
    fn damaged_headers_are_refused_or_read_within_bounds() {
        let dir = TempDir::new("wav-damaged");
        let clean = pcm16_wav(1, 16_000, &[7; 1_600]);
        for (at, value) in (0..44).flat_map(|at| [(at, 0x00), (at, 0x7F), (at, 0xFF)]) {
            let mut raw = clean.clone();
            raw[at] = value;
            if let Some(mut reader) = open_bytes(&dir, &raw) {
                let (slice, _) = reader.read_range_ms(0, u64::MAX).unwrap();
                assert!(slice.len() <= 1_600, "byte {at} set to {value}");
            }
        }
        for channels in [0, 9, u16::MAX] {
            let mut raw = clean.clone();
            raw[22..24].copy_from_slice(&channels.to_le_bytes());
            assert!(open_bytes(&dir, &raw).is_none(), "{channels} channels");
        }
    }

    #[test]
    fn a_file_of_empty_chunks_is_given_up_on() {
        let dir = TempDir::new("wav-chunks");
        let clean = pcm16_wav(1, 16_000, &[7; 1_600]);
        for (chunks, opens) in [(8, true), (MAX_CHUNKS, false)] {
            let mut raw = clean[..36].to_vec();
            for _ in 0..chunks {
                raw.extend_from_slice(b"junk\0\0\0\0");
            }
            raw.extend_from_slice(&clean[36..]);
            assert_eq!(open_bytes(&dir, &raw).is_some(), opens, "{chunks} chunks");
        }
    }
}
