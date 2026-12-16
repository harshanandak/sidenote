//! Keeps a source that starts playing late at its true place in the recording.

use super::{AudioSource, Packet, SourceEvent};
use crate::{ASR_SAMPLE_RATE, Source};
use std::time::{Duration, Instant};

/// First audio sooner than this after the open needs no marker.
const LATE_US: u64 = 1_000_000;

/// A source that may deliver nothing until long after it opens, such as one
/// application that has not started playing.
///
/// A track and its transcript count time from their first packet and pad only
/// between packets. When the first audio is late, one silent sample stamped at
/// the open goes first, so the wait is padded like any other gap. A source
/// that never plays still leaves an empty track.
pub struct LateStart {
    inner: Box<dyn AudioSource>,
    opened_us: Option<u64>,
    held: Option<Packet>,
}

impl LateStart {
    /// Wraps `inner`, just opened, stamping on the shared capture `clock`.
    pub fn new(inner: Box<dyn AudioSource>, clock: Instant) -> Self {
        Self {
            inner,
            opened_us: Some(u64::try_from(clock.elapsed().as_micros()).unwrap_or(u64::MAX)),
            held: None,
        }
    }
}

impl AudioSource for LateStart {
    fn source(&self) -> Source {
        self.inner.source()
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if let Some(packet) = self.held.take() {
            return SourceEvent::Packet(packet);
        }
        let event = self.inner.recv(timeout);
        let SourceEvent::Packet(packet) = event else {
            return event;
        };
        match self.opened_us.take() {
            Some(opened_us) if packet.arrival_us.saturating_sub(opened_us) >= LATE_US => {
                let marker = Packet {
                    source: packet.source,
                    samples: vec![0.0],
                    sample_rate: ASR_SAMPLE_RATE,
                    pts_us: None,
                    arrival_us: opened_us,
                    resumed: false,
                };
                self.held = Some(packet);
                SourceEvent::Packet(marker)
            }
            _ => SourceEvent::Packet(packet),
        }
    }

    fn stop(&mut self) {
        self.inner.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::TrackWriter;

    struct Once(Option<Packet>);

    impl AudioSource for Once {
        fn source(&self) -> Source {
            Source::System
        }

        fn recv(&mut self, _timeout: Duration) -> SourceEvent {
            self.0
                .take()
                .map_or(SourceEvent::Ended, SourceEvent::Packet)
        }

        fn stop(&mut self) {}
    }

    fn track_samples(first_audio_us: Option<u64>) -> u64 {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TrackWriter::create(&directory.path().join("system.wav"), 16_000).unwrap();
        let packet = first_audio_us.map(|arrival_us| Packet {
            source: Source::System,
            samples: vec![0.25; 1_600],
            sample_rate: ASR_SAMPLE_RATE,
            pts_us: None,
            arrival_us,
            resumed: false,
        });
        let mut source = LateStart {
            opened_us: Some(0),
            ..LateStart::new(Box::new(Once(packet)), Instant::now())
        };
        while let SourceEvent::Packet(packet) = source.recv(Duration::ZERO) {
            writer.push(&packet).unwrap();
        }
        writer.manifest().samples
    }

    #[test]
    fn audio_that_starts_late_lands_at_its_true_time() {
        assert_eq!(track_samples(Some(30_000_000)), 30 * 16_000);
    }

    #[test]
    fn a_prompt_start_and_silence_add_nothing() {
        assert_eq!(track_samples(Some(200_000)), 1_600);
        assert_eq!(track_samples(None), 0);
    }
}
