//! The PipeWire microphone source, over the shared `pw-record` reader.
//! Split from `pipewire.rs` so Hex changes there land without Sidenote's code in the way.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::{
    CaptureEvent, MICROPHONE_NODE, OwnedChild, QUEUE_CAPACITY, next_generation, pw_record,
    spawn_capture,
};
use crate::capture::{AudioSource, Packet, SourceEvent};
use crate::{ASR_SAMPLE_RATE, RecorderError, Source};

const MICROPHONE_DESCRIPTION: &str = "Sidenote recorder microphone";

fn microphone_properties(target: Option<&str>) -> String {
    let mut properties =
        format!("{{ node.name = {MICROPHONE_NODE} node.description = \"{MICROPHONE_DESCRIPTION}\"");
    if let Some(target) = target {
        properties.push_str(" node.dont-fallback = true node.dont-reconnect = true");
        properties.push_str(&format!(" target.object = \"{target}\""));
    }
    properties.push_str(" }");
    properties
}

/// Linux microphone capture: one `pw-record`, targeted when an id is chosen
/// and otherwise following PipeWire's default source.
pub struct MicrophoneCapture {
    capture: Option<OwnedChild>,
    events: Receiver<CaptureEvent>,
    generation: u64,
    clock: Instant,
    /// The capture ended behind audio already returned; reported next.
    closed: bool,
    stopped: bool,
    failed: bool,
}

impl MicrophoneCapture {
    /// Opens the microphone named by `target`, or PipeWire's default source
    /// when `None`.
    pub fn open(target: Option<&str>, clock: Instant) -> Result<Self, RecorderError> {
        let executable = pw_record()?;
        let (sender, events) = mpsc::sync_channel(QUEUE_CAPACITY);
        let generation = next_generation();
        let capture = spawn_capture(
            &executable,
            microphone_properties(target),
            0,
            generation,
            sender.clone(),
        )
        .map_err(RecorderError::Device)?;
        Ok(Self {
            capture: Some(capture),
            events,
            generation,
            clock,
            closed: false,
            stopped: false,
            failed: false,
        })
    }

    fn fail(&mut self, message: String) -> SourceEvent {
        self.capture = None;
        self.failed = true;
        SourceEvent::Failed(message)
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
        if self.closed {
            return self.fail("the microphone capture ended".to_owned());
        }
        match self.events.recv_timeout(timeout) {
            Ok(CaptureEvent::Audio {
                slot: 0,
                generation,
                mut samples,
                mut read_at,
            }) if generation == self.generation => {
                while let Ok(next) = self.events.try_recv() {
                    match next {
                        CaptureEvent::Audio {
                            samples: more,
                            read_at: later,
                            ..
                        } => {
                            samples.extend(more);
                            read_at = later;
                        }
                        CaptureEvent::Closed { .. } => self.closed = true,
                    }
                }
                SourceEvent::Packet(Packet {
                    source: Source::Microphone,
                    samples,
                    sample_rate: ASR_SAMPLE_RATE,
                    pts_us: None,
                    arrival_us: u64::try_from(read_at.duration_since(self.clock).as_micros())
                        .unwrap_or(u64::MAX),
                    resumed: false,
                })
            }
            Ok(CaptureEvent::Audio { .. }) => self.recv(timeout),
            Ok(CaptureEvent::Closed {
                slot: 0,
                generation,
            }) if generation == self.generation => {
                self.fail("the microphone capture ended".to_owned())
            }
            Ok(CaptureEvent::Closed { .. }) => self.recv(timeout),
            Err(RecvTimeoutError::Timeout) => SourceEvent::Timeout,
            Err(RecvTimeoutError::Disconnected) => {
                self.fail("the microphone capture disconnected".to_owned())
            }
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.capture = None;
    }
}

impl Drop for MicrophoneCapture {
    fn drop(&mut self) {
        self.capture = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn queued_microphone_audio_keeps_the_time_it_was_read() {
        let clock = Instant::now();
        let (sender, events) = mpsc::sync_channel(1);
        sender
            .send(CaptureEvent::Audio {
                slot: 0,
                generation: 1,
                samples: vec![0.25],
                read_at: clock + Duration::from_millis(5),
            })
            .unwrap();
        let mut microphone = MicrophoneCapture {
            capture: None,
            events,
            generation: 1,
            clock,
            closed: false,
            stopped: false,
            failed: false,
        };
        thread::sleep(Duration::from_millis(20));
        let SourceEvent::Packet(packet) = microphone.recv(Duration::ZERO) else {
            panic!("expected the queued audio");
        };
        assert_eq!(packet.arrival_us, 5_000);
    }

    fn audio(generation: u64, samples: usize, read_at: Instant) -> CaptureEvent {
        CaptureEvent::Audio {
            slot: 0,
            generation,
            samples: vec![0.25; samples],
            read_at,
        }
    }

    #[test]
    fn the_last_read_before_a_stop_takes_every_queued_microphone_packet() {
        let clock = Instant::now();
        let (sender, events) = mpsc::sync_channel(4);
        for tick in 1..=3 {
            let read_at = clock + Duration::from_millis(tick * 100);
            sender.send(audio(1, 1_600, read_at)).unwrap();
        }
        sender
            .send(CaptureEvent::Closed {
                slot: 0,
                generation: 1,
            })
            .unwrap();
        let mut microphone = MicrophoneCapture {
            capture: None,
            events,
            generation: 1,
            clock,
            closed: false,
            stopped: false,
            failed: false,
        };
        let SourceEvent::Packet(packet) = microphone.recv(Duration::ZERO) else {
            panic!("expected the queued audio");
        };
        assert_eq!(packet.samples.len(), 4_800);
        assert_eq!(packet.arrival_us, 300_000);
        assert!(matches!(
            microphone.recv(Duration::ZERO),
            SourceEvent::Failed(_)
        ));
    }
}
