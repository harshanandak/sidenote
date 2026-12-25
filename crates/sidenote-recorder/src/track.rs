//! Streaming 16-bit WAV track writer (`system.wav`, `microphone.wav`) with gap
//! padding on the shared capture clock, plus the manifest track summary.
//!
//! Adapted from Hex `src/meeting.rs` (MIT); see ADR 0011.

use crate::capture::Packet;
use crate::folder::{TrackGap, TrackManifest};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter},
    path::{Path, PathBuf},
};

/// A source that resumes after at least this much silence is padded back
/// onto the timeline. Ordinary callback jitter and clock drift stay below it.
const GAP_PAD_THRESHOLD_MS: u64 = 1_000;

/// Samples missing before `packet`, judged from its arrival on the shared
/// capture clock against the samples this track already holds. Packets are
/// stamped as they finish, so the packet's own length is subtracted; the
/// estimate errs toward padding slightly too little rather than too much.
fn missing_samples(track: &TrackManifest, packet: &Packet) -> u64 {
    let Some(first_arrival_us) = track.first_arrival_us else {
        return 0;
    };
    let elapsed_us = packet.arrival_us.saturating_sub(first_arrival_us);
    let expected_start = (u128::from(elapsed_us) * u128::from(packet.sample_rate) / 1_000_000)
        .saturating_sub(packet.samples.len() as u128) as u64;
    let missing = expected_start.saturating_sub(track.samples);
    let threshold = if packet.resumed {
        (u64::from(packet.sample_rate) / (1_000 / 20)).max(1)
    } else {
        GAP_PAD_THRESHOLD_MS * u64::from(packet.sample_rate) / 1_000
    };
    if missing >= threshold { missing } else { 0 }
}

fn mono_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}

fn wav_io_error(error: hound::Error) -> io::Error {
    match error {
        hound::Error::IoError(inner) => inner,
        other => io::Error::other(other),
    }
}

/// The error for using a writer a failed write has poisoned.
fn failed_error(file: &str) -> io::Error {
    io::Error::other(format!(
        "{file} track writer already failed; the track cannot be finished"
    ))
}

/// Refuses further work once a write has failed, so no manifest is ever
/// presented for a WAV whose bytes disagree with it.
fn ensure_not_failed(failed: bool, file: &str) -> io::Result<()> {
    if failed {
        Err(failed_error(file))
    } else {
        Ok(())
    }
}

fn sync_file(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()
}

/// A plain mono PCM16 `fmt ` chunk, matching [`TrackWriter`]'s non-empty
/// tracks byte for byte in format. Never `WAVE_FORMAT_EXTENSIBLE`: its
/// channel mask would pin the one channel to the front-left speaker, and
/// players would route it to the left ear only. Adapted from Hex
/// `src/meeting/audio_writer.rs` (MIT, #3622), with the sample format
/// changed: Sidenote's `Audio::open` accepts only mono 16 kHz PCM16, so a
/// float empty track would fall through to an ffmpeg normalization the
/// app does not ship.
fn empty_track_header(rate: u32, samples: u64) -> [u8; 44] {
    let mut bytes = [0; 44];
    bytes[..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&(36 + samples as u32 * 2).to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes[12..16].copy_from_slice(b"fmt ");
    bytes[16..20].copy_from_slice(&16_u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1_u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&1_u16.to_le_bytes());
    bytes[24..28].copy_from_slice(&rate.to_le_bytes());
    bytes[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    bytes[32..34].copy_from_slice(&2_u16.to_le_bytes());
    bytes[34..36].copy_from_slice(&16_u16.to_le_bytes());
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..44].copy_from_slice(&(samples as u32 * 2).to_le_bytes());
    bytes
}

/// Writes a track that never received audio: the plain mono PCM16 header
/// above, with no samples, so an empty track opens exactly like a
/// non-empty one.
pub fn write_empty_track(path: &Path, sample_rate: u32) -> io::Result<TrackManifest> {
    std::fs::write(path, empty_track_header(sample_rate, 0))?;
    sync_file(path)?;
    let file = match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    };
    Ok(TrackManifest {
        file,
        sample_rate: Some(sample_rate),
        ..TrackManifest::default()
    })
}

/// Hound needs unbuffered header reads for new_append and buffered PCM writes.
struct TrackFile(BufWriter<File>);

impl io::Read for TrackFile {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        io::Write::flush(&mut self.0)?;
        self.0.get_mut().read(bytes)
    }
}
#[cfg(test)]
thread_local! {
    static FAIL_NEXT_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl io::Write for TrackFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(test)]
        if FAIL_NEXT_WRITE.with(|fail| fail.replace(false)) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl io::Seek for TrackFile {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

/// Writes one track as 16-bit PCM mono WAV, padding capture gaps of at
/// least one second with silence and recording each pad in the manifest.
pub struct TrackWriter {
    path: PathBuf,
    sample_rate: u32,
    writer: Option<WavWriter<TrackFile>>,
    manifest: TrackManifest,
    failed: bool,
    restarted: bool,
}

impl TrackWriter {
    /// Creates the track file; its parent directory must already exist.
    pub fn create(path: &Path, sample_rate: u32) -> io::Result<Self> {
        let writer = WavWriter::new(
            TrackFile(BufWriter::new(File::create(path)?)),
            WavSpec {
                channels: 1,
                sample_rate,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            },
        )
        .map_err(wav_io_error)?;
        let file = match path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => path.to_string_lossy().into_owned(),
        };
        Ok(Self {
            path: path.to_path_buf(),
            sample_rate,
            writer: Some(writer),
            manifest: TrackManifest {
                file,
                sample_rate: Some(sample_rate),
                ..TrackManifest::default()
            },
            failed: false,
            restarted: false,
        })
    }

    /// Counts an empty track from `origin_us`, when the recording's other
    /// track began, if `packet` starts at least one padded gap after it.
    pub fn begin_at(&mut self, origin_us: u64, packet: &Packet) {
        if self.manifest.first_arrival_us.is_some() {
            return;
        }
        self.manifest.first_arrival_us = Some(origin_us);
        if missing_samples(&self.manifest, packet) == 0 {
            self.manifest.first_arrival_us = None;
        }
    }

    /// Writes `packet`, first padding any gap of at least one second since
    /// the previous packet on the shared capture clock.
    pub fn push(&mut self, packet: &Packet) -> io::Result<()> {
        ensure_not_failed(self.failed, &self.manifest.file)?;
        if packet.sample_rate != self.sample_rate {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} sample rate changed from {} to {}",
                    self.manifest.file, self.sample_rate, packet.sample_rate
                ),
            ));
        }
        let Some(writer) = self.writer.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "track writer is already finished",
            ));
        };
        let missing = missing_samples(&self.manifest, packet);
        let gap = (missing > 0).then(|| {
            let rate = u64::from(packet.sample_rate);
            TrackGap {
                start_ms: self.manifest.samples * 1_000 / rate,
                duration_ms: missing * 1_000 / rate,
            }
        });
        let first_pts_us = self.manifest.first_pts_us.or(packet.pts_us);
        let first_arrival_us = self.manifest.first_arrival_us.or(Some(packet.arrival_us));
        let mut write_result = Ok(());
        for _ in 0..missing {
            if let Err(error) = writer.write_sample(0_i16).map_err(wav_io_error) {
                write_result = Err(error);
                break;
            }
        }
        if write_result.is_ok() {
            for &sample in &packet.samples {
                if let Err(error) = writer.write_sample(mono_i16(sample)).map_err(wav_io_error) {
                    write_result = Err(error);
                    break;
                }
            }
        }
        if let Err(error) = write_result {
            self.failed = true;
            return Err(error);
        }
        if let Some(gap) = gap {
            self.manifest.gaps.push(gap);
        }
        let interval = u64::from(self.sample_rate).max(1) * 3;
        let previous = self.manifest.samples / interval;
        self.manifest.samples += missing + packet.samples.len() as u64;
        if self.manifest.samples / interval != previous
            && let Err(error) = writer.flush().map_err(wav_io_error)
        {
            self.failed = true;
            return Err(error);
        }
        self.manifest.first_pts_us = first_pts_us;
        if packet.pts_us.is_some() {
            self.manifest.last_pts_us = packet.pts_us;
        }
        self.manifest.first_arrival_us = first_arrival_us;
        Ok(())
    }

    /// Retry once only at a complete packet boundary. A failed flush may
    /// already have committed the whole packet, in which case never replay it.
    pub(crate) fn restart_packet(&mut self, packet: &Packet, before: u64) -> io::Result<()> {
        if !self.failed || self.restarted {
            return Err(failed_error(&self.manifest.file));
        }
        self.restarted = true;
        drop(self.writer.take());
        let mut file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        let samples = self.manifest.samples;
        let mut header = [0; 44];
        io::Read::read_exact(&mut file, &mut header)?;
        if samples > u64::from((u32::MAX - 36) / 2)
            || file.metadata()?.len() != 44 + 2 * samples
            || header != empty_track_header(self.sample_rate, samples)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        io::Seek::rewind(&mut file)?;
        self.writer =
            Some(WavWriter::new_append(TrackFile(BufWriter::new(file))).map_err(wav_io_error)?);
        self.failed = false;
        if samples == before {
            self.push(packet)?;
        } else {
            self.manifest.first_pts_us = self.manifest.first_pts_us.or(packet.pts_us);
            self.manifest.last_pts_us = packet.pts_us.or(self.manifest.last_pts_us);
            self.manifest
                .first_arrival_us
                .get_or_insert(packet.arrival_us);
        }
        let flushed = self
            .writer
            .as_mut()
            .expect("reopened writer")
            .flush()
            .map_err(wav_io_error);
        self.failed = flushed.is_err();
        flushed
    }

    /// The track summary so far.
    pub fn manifest(&self) -> &TrackManifest {
        &self.manifest
    }

    /// Finalizes the WAV header, syncs the file, and returns the summary.
    pub fn finish(mut self) -> io::Result<TrackManifest> {
        ensure_not_failed(self.failed, &self.manifest.file)?;
        if let Some(writer) = self.writer.take() {
            writer.finalize().map_err(wav_io_error)?;
        }
        sync_file(&self.path)?;
        Ok(self.manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use crate::capture::{AudioSource, FixtureSource, SourceEvent};
    use std::time::Duration;

    fn packet(source: Source, sample_rate: u32, arrival_us: u64, samples: &[f32]) -> Packet {
        Packet {
            source,
            samples: samples.to_vec(),
            sample_rate,
            pts_us: None,
            arrival_us,
            resumed: false,
        }
    }

    #[test]
    fn restart_keeps_the_prefix_and_appends_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("system.wav");
        let mut writer = TrackWriter::create(&path, 16000).unwrap();
        writer
            .push(&packet(Source::System, 16000, 0, &[0.5; 48000]))
            .unwrap();
        let prefix = std::fs::read(&path).unwrap();
        FAIL_NEXT_WRITE.with(|fail| fail.set(true));
        let next = packet(Source::System, 16000, 3_001_000, &[-0.5; 16]);
        assert_eq!(
            writer.push(&next).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        writer.restart_packet(&next, 48000).unwrap();
        assert_eq!(writer.finish().unwrap().samples, 48016);
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[44..prefix.len()], &prefix[44..]);
        assert_eq!(
            &bytes[prefix.len()..],
            mono_i16(-0.5).to_le_bytes().repeat(16)
        );
    }

    #[test]
    fn restart_refuses_to_overwrite_a_partial_packet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("system.wav");
        let mut writer = TrackWriter::create(&path, 16000).unwrap();
        let audio = packet(Source::System, 16000, 0, &[0.0; 48000]);
        writer.push(&audio).unwrap();
        FAIL_NEXT_WRITE.with(|fail| fail.set(true));
        assert!(writer.push(&audio).is_err());
        drop(writer.writer.take());
        io::Write::write_all(
            &mut OpenOptions::new().append(true).open(&path).unwrap(),
            &[123],
        )
        .unwrap();
        let saved = std::fs::read(&path).unwrap();
        assert!(writer.restart_packet(&audio, 48000).is_err());
        assert_eq!(std::fs::read(path).unwrap(), saved);
    }

    #[test]
    fn writer_fills_a_capture_gap_with_silence_and_records_it() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TrackWriter::create(&directory.path().join("system.wav"), 16_000).unwrap();
        let mut fixture = FixtureSource::new(Source::System, 16_000, &[0.25_f32; 4_800], 1_600);
        let arrivals_ms = [100_u64, 200, 5_300];
        for arrival_ms in arrivals_ms {
            let SourceEvent::Packet(mut packet) = fixture.recv(Duration::ZERO) else {
                panic!("expected a fixture packet");
            };
            packet.arrival_us = arrival_ms * 1_000;
            writer.push(&packet).unwrap();
        }
        assert_eq!(fixture.recv(Duration::ZERO), SourceEvent::Ended);
        let checkpoint = hound::WavReader::open(directory.path().join("system.wav")).unwrap();
        assert_eq!(checkpoint.duration(), 83_200);
        drop(checkpoint);
        assert_eq!(writer.manifest().samples, 83_200);
        assert_eq!(writer.manifest().gaps.len(), 1);
        assert_eq!(writer.manifest().gaps[0].start_ms, 200);
        assert_eq!(writer.manifest().gaps[0].duration_ms, 4_900);

        let manifest = writer.finish().unwrap();
        assert_eq!(manifest.samples, 83_200);
        let wav = hound::WavReader::open(directory.path().join("system.wav")).unwrap();
        assert_eq!(wav.spec().sample_rate, 16_000);
        assert_eq!(wav.spec().channels, 1);
        assert_eq!(wav.spec().bits_per_sample, 16);
        assert_eq!(u64::from(wav.len()), 83_200);
    }

    #[test]
    fn contiguous_audio_with_jitter_is_not_padded() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer =
            TrackWriter::create(&directory.path().join("microphone.wav"), 16_000).unwrap();
        writer
            .push(&packet(
                Source::Microphone,
                16_000,
                100_000,
                &[0.5_f32; 16_000],
            ))
            .unwrap();
        writer
            .push(&packet(
                Source::Microphone,
                16_000,
                1_500_000,
                &[0.5_f32; 1_600],
            ))
            .unwrap();
        assert!(writer.manifest().gaps.is_empty());
        assert_eq!(writer.manifest().samples, 17_600);
        assert_eq!(writer.manifest().first_arrival_us, Some(100_000));
        writer.finish().unwrap();
    }

    #[test]
    fn a_short_break_is_padded_only_when_the_stream_resumed() {
        for (resumed, expected_samples, expected_gaps) in [(false, 3_200, 0), (true, 8_000, 1)] {
            let directory = tempfile::tempdir().unwrap();
            let mut writer =
                TrackWriter::create(&directory.path().join("system.wav"), 16_000).unwrap();
            writer
                .push(&packet(Source::System, 16_000, 100_000, &[0.5_f32; 1_600]))
                .unwrap();
            let mut second = packet(Source::System, 16_000, 600_000, &[0.5_f32; 1_600]);
            second.resumed = resumed;
            writer.push(&second).unwrap();
            assert_eq!(
                writer.manifest().samples,
                expected_samples,
                "resumed={resumed}"
            );
            assert_eq!(
                writer.manifest().gaps.len(),
                expected_gaps,
                "resumed={resumed}"
            );
            if resumed {
                assert_eq!(writer.manifest().gaps[0].duration_ms, 300);
            }
            writer.finish().unwrap();
        }
    }

    #[test]
    fn packets_at_another_sample_rate_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TrackWriter::create(&directory.path().join("system.wav"), 16_000).unwrap();
        let rejected = packet(Source::System, 8_000, 0, &[0.0_f32; 160]);
        assert_eq!(
            writer.push(&rejected).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(writer.manifest().samples, 0);
        writer.finish().unwrap();
    }

    #[test]
    fn a_failed_writer_refuses_later_work() {
        assert!(ensure_not_failed(false, "system.wav").is_ok());
        let error = ensure_not_failed(true, "system.wav").unwrap_err();
        assert!(error.to_string().contains("system.wav"), "{error}");
        assert!(error.to_string().contains("already failed"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_write_error_poisons_the_writer() {
        let mut writer = TrackWriter::create(Path::new("/dev/full"), 16_000).unwrap();
        let big = packet(Source::System, 16_000, 0, &[0.5_f32; 16_000]);
        assert!(writer.push(&big).is_err());
        let later = packet(Source::System, 16_000, 1_000_000, &[0.5_f32; 16]);
        let error = writer.push(&later).unwrap_err();
        assert!(error.to_string().contains("already failed"), "{error}");
        assert_eq!(writer.manifest().samples, 0);
        let error = writer.finish().unwrap_err();
        assert!(error.to_string().contains("already failed"), "{error}");
    }

    #[test]
    fn empty_tracks_are_plain_mono_pcm16_like_nonempty_tracks() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["system.wav", "microphone.wav"] {
            let path = directory.path().join(name);
            let manifest = write_empty_track(&path, 16_000).unwrap();
            assert_eq!(manifest.file, name);
            assert_eq!(manifest.sample_rate, Some(16_000));
            assert_eq!(manifest.samples, 0);
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(&bytes[12..20], b"fmt \x10\0\0\0", "{name}");
            assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 1, "{name}");
            assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 1, "{name}");
            let reader = hound::WavReader::open(&path).unwrap();
            assert_eq!(reader.spec().sample_format, SampleFormat::Int);
            assert_eq!(reader.spec().bits_per_sample, 16);
            assert_eq!(reader.spec().channels, 1);
            assert_eq!(reader.spec().sample_rate, 16_000);
            assert_eq!(reader.len(), 0);
        }
    }

    #[test]
    fn first_and_last_pts_are_recorded() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer =
            TrackWriter::create(&directory.path().join("microphone.wav"), 16_000).unwrap();
        let mut first = packet(Source::Microphone, 16_000, 10_000, &[0.0_f32; 160]);
        first.pts_us = Some(123);
        let mut second = packet(Source::Microphone, 16_000, 20_000, &[0.0_f32; 160]);
        second.pts_us = Some(456);
        writer.push(&first).unwrap();
        writer.push(&second).unwrap();
        assert_eq!(writer.manifest().first_pts_us, Some(123));
        assert_eq!(writer.manifest().last_pts_us, Some(456));
        writer.finish().unwrap();
    }
}
