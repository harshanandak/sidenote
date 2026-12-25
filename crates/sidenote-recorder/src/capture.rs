//! Audio sources. Each source delivers mono packets stamped on one shared capture
//! clock, so the track writer can pad gaps and the echo filter can align tracks.
//!
//! Frozen during Wave 1 (ADR 0011) except the platform modules below, which their
//! Wave 1 owners fill in.

use crate::{Source, warning::TrackWarning};
use std::{collections::VecDeque, time::Duration};

#[cfg(windows)]
mod app_scope;
pub mod app_sessions;
pub mod audio_source;
#[cfg(windows)]
pub mod loopback;
pub mod mixer;
#[cfg(target_os = "linux")]
pub mod pipewire;
#[cfg(windows)]
pub mod process_loopback;
pub mod supervisor;
#[cfg(windows)]
pub mod wasapi;

/// How long a source may take over its final zero-wait read. The recorder waits
/// a little longer than this for system audio, so a slow last check loses nothing.
pub(crate) const FINAL_READ_LIMIT: Duration = Duration::from_secs(1);

/// One block of captured audio.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    /// Which track it belongs to.
    pub source: Source,
    /// Mono samples in `-1.0..=1.0`, already downmixed.
    pub samples: Vec<f32>,
    /// Sample rate of `samples`.
    pub sample_rate: u32,
    /// Device presentation timestamp in microseconds, when the device reports one.
    pub pts_us: Option<i64>,
    /// When the packet finished arriving, in microseconds on the shared capture clock.
    pub arrival_us: u64,
    /// Whether this is the first packet of a stream reopened after an interruption.
    pub resumed: bool,
}

/// What a source yields.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceEvent {
    /// Audio arrived.
    Packet(Packet),
    /// Nothing arrived within the timeout.
    Timeout,
    /// The device failed; the message is for logs.
    Failed(String),
    /// The source stopped, but its supervisor is reopening it.
    Interrupted(String),
    /// The source finished and will yield nothing more.
    Ended,
}

/// A capture source the recording session polls.
pub trait AudioSource: Send {
    /// Which track this source feeds.
    fn source(&self) -> Source;
    /// Waits up to `timeout` for the next event. A zero wait is the last read
    /// before a stop, so a source returns everything it still holds.
    fn recv(&mut self, timeout: Duration) -> SourceEvent;
    /// Whether the last timeout came from an open stream.
    fn stream_open(&self) -> bool {
        true
    }
    /// Whether the last event answers the final zero-wait read, not an earlier wait.
    fn final_read_done(&self) -> bool {
        true
    }
    /// Requests a fresh stream on sources that own a device factory.
    fn restart_capture(&mut self) {}
    /// Stops capture and releases the device. Later calls to `recv` return `Ended`.
    fn stop(&mut self);
    /// A problem with this track the user should know about right now.
    fn warning(&self) -> Option<TrackWarning> {
        None
    }
    /// Extra buffered packets left after a zero-wait [`recv`](Self::recv)
    /// before a stop (for example, sparse bursts separated by a long gap).
    fn drain_pending(&mut self) -> Vec<Packet> {
        Vec::new()
    }
}

/// A source that replays fixed samples, for tests and headless qualification.
pub struct FixtureSource {
    source: Source,
    sample_rate: u32,
    packets: VecDeque<Vec<f32>>,
    sent: u64,
}

impl FixtureSource {
    /// Splits `samples` into packets of `packet_len` samples.
    pub fn new(source: Source, sample_rate: u32, samples: &[f32], packet_len: usize) -> Self {
        Self {
            source,
            sample_rate,
            packets: samples
                .chunks(packet_len.max(1))
                .map(<[f32]>::to_vec)
                .collect(),
            sent: 0,
        }
    }
}

impl AudioSource for FixtureSource {
    fn source(&self) -> Source {
        self.source
    }

    fn recv(&mut self, _timeout: Duration) -> SourceEvent {
        let Some(samples) = self.packets.pop_front() else {
            return SourceEvent::Ended;
        };
        self.sent += samples.len() as u64;
        SourceEvent::Packet(Packet {
            source: self.source,
            arrival_us: self.sent * 1_000_000 / u64::from(self.sample_rate.max(1)),
            sample_rate: self.sample_rate,
            pts_us: None,
            resumed: false,
            samples,
        })
    }

    fn stop(&mut self) {
        self.packets.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_packets_carry_arrival_times_then_end() {
        let mut source = FixtureSource::new(Source::Microphone, 16_000, &[0.0; 24_000], 16_000);
        let SourceEvent::Packet(first) = source.recv(Duration::ZERO) else {
            panic!("expected a packet");
        };
        assert_eq!((first.samples.len(), first.arrival_us), (16_000, 1_000_000));
        let SourceEvent::Packet(second) = source.recv(Duration::ZERO) else {
            panic!("expected a packet");
        };
        assert_eq!(
            (second.samples.len(), second.arrival_us),
            (8_000, 1_500_000)
        );
        assert_eq!(source.recv(Duration::ZERO), SourceEvent::Ended);
    }
}
