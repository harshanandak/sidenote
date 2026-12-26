//! Keep device calls off the thread that owns the WAV writers.
use super::*;
use crate::capture::FINAL_READ_LIMIT;
use crate::warning::TrackWarning;

/// How long a stop waits for a device that does not answer.
const STOP_WAIT: Duration = Duration::from_secs(1);
/// Both devices may use a [`STOP_WAIT`] for an earlier wait, then one for the final
/// read. With this longer final read for system audio alone, that stays under the
/// 5 s capture join timeout.
const SYSTEM_FINAL_WAIT: Duration = FINAL_READ_LIMIT.saturating_add(Duration::from_millis(500));

struct Reply {
    event: SourceEvent,
    open: bool,
    warning: Option<TrackWarning>,
    pending: Vec<Packet>,
}

struct Device {
    outstanding: Option<Instant>,
    open: bool,
    final_read: bool,
    requests: Option<mpsc::Sender<Duration>>,
    replies: Receiver<Reply>,
    stop: Arc<AtomicBool>,
    source: Source,
    warning: Option<TrackWarning>,
    pending: Vec<Packet>,
}

pub(super) fn isolate(
    audio: Option<Box<dyn AudioSource>>,
    stop: &Arc<AtomicBool>,
    workers: &mut Vec<JoinHandle<()>>,
    progress: &Arc<CaptureProgress>,
) -> Option<Box<dyn AudioSource>> {
    let mut audio = audio?;
    let source = audio.source();
    let (requests, rx) = mpsc::channel::<Duration>();
    let (tx, replies) = mpsc::channel();
    let progress = Arc::downgrade(progress);
    workers.push(thread::spawn(move || {
        while let Ok(timeout) = rx.recv() {
            if let Some(progress) = progress.upgrade()
                && !timeout.is_zero()
            {
                let request = match source {
                    Source::Microphone => &progress.mic_request,
                    Source::System => &progress.system_request,
                };
                if request.swap(false, Ordering::AcqRel) && !progress.failed.load(Ordering::Acquire)
                {
                    audio.restart_capture();
                }
            }
            let event = audio.recv(timeout);
            let pending = if timeout.is_zero()
                && !matches!(event, SourceEvent::Ended | SourceEvent::Failed(_))
            {
                audio.drain_pending()
            } else {
                Vec::new()
            };
            if tx
                .send(Reply {
                    event,
                    open: audio.stream_open(),
                    warning: audio.warning(),
                    pending,
                })
                .is_err()
            {
                break;
            }
        }
        audio.stop();
    }));
    Some(Box::new(Device {
        outstanding: None,
        open: false,
        final_read: false,
        requests: Some(requests),
        replies,
        stop: Arc::clone(stop),
        source,
        warning: None,
        pending: Vec::new(),
    }))
}

impl AudioSource for Device {
    fn source(&self) -> Source {
        self.source
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        self.open = false;
        let Some(requests) = &self.requests else {
            return SourceEvent::Ended;
        };
        if self.outstanding.is_none() {
            if self.final_read && timeout.is_zero() {
                return SourceEvent::Timeout;
            }
            if requests.send(timeout).is_err() {
                return SourceEvent::Failed("capture source panicked".into());
            }
            self.final_read = timeout.is_zero();
        }
        let sent = *self.outstanding.get_or_insert_with(Instant::now);
        let limit = if self.final_read && self.source == Source::System {
            SYSTEM_FINAL_WAIT
        } else {
            STOP_WAIT
        };
        let mut stopping = None;
        loop {
            match self.replies.recv_timeout(POLL_INTERVAL) {
                Ok(reply) => {
                    self.outstanding = None;
                    self.open = reply.open;
                    self.warning = reply.warning;
                    self.pending.extend(reply.pending);
                    return reply.event;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return SourceEvent::Failed("capture source panicked".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !self.stop.load(Ordering::Acquire) {
                        return if sent.elapsed() >= Duration::from_secs(3) {
                            SourceEvent::Interrupted("capture source unresponsive".into())
                        } else {
                            SourceEvent::Timeout
                        };
                    }
                    if stopping.get_or_insert_with(Instant::now).elapsed() >= limit {
                        self.stop();
                        return SourceEvent::Failed("capture source timed out".into());
                    }
                }
            }
        }
    }

    fn stream_open(&self) -> bool {
        self.open
    }

    fn final_read_done(&self) -> bool {
        self.final_read
    }

    fn stop(&mut self) {
        self.requests = None;
    }
    fn warning(&self) -> Option<TrackWarning> {
        self.warning
    }
    fn drain_pending(&mut self) -> Vec<Packet> {
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_wait_is_not_an_open_stream_reply() {
        let (requests, _rx) = mpsc::channel();
        let (_tx, replies) = mpsc::channel();
        let mut device = Device {
            outstanding: None,
            open: true,
            final_read: false,
            requests: Some(requests),
            replies,
            stop: Arc::default(),
            source: Source::System,
            warning: None,
            pending: Vec::new(),
        };
        assert_eq!(device.recv(POLL_INTERVAL), SourceEvent::Timeout);
        assert!(!device.stream_open());
    }

    fn packet(arrival_us: u64) -> Packet {
        Packet {
            source: Source::System,
            samples: vec![0.2; 160],
            sample_rate: 16_000,
            pts_us: None,
            arrival_us,
            resumed: false,
        }
    }

    #[test]
    fn a_slow_final_system_read_keeps_its_audio() {
        struct SlowFinalRead;
        impl AudioSource for SlowFinalRead {
            fn source(&self) -> Source {
                Source::System
            }
            fn recv(&mut self, _timeout: Duration) -> SourceEvent {
                thread::sleep(Duration::from_millis(1_200));
                SourceEvent::Packet(packet(1))
            }
            fn stop(&mut self) {}
        }
        let stop = Arc::new(AtomicBool::new(true));
        let mut workers = Vec::new();
        let progress = Arc::new(CaptureProgress::new());
        let source = Box::new(SlowFinalRead);
        let mut device = isolate(Some(source), &stop, &mut workers, &progress).unwrap();
        assert_eq!(device.recv(Duration::ZERO), SourceEvent::Packet(packet(1)));
        assert!(device.final_read_done());
        drop(device);
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn stop_during_a_wait_still_makes_the_final_read_in_order() {
        struct Held {
            release: Receiver<()>,
        }
        impl AudioSource for Held {
            fn source(&self) -> Source {
                Source::System
            }
            fn recv(&mut self, timeout: Duration) -> SourceEvent {
                if timeout.is_zero() {
                    return SourceEvent::Packet(packet(2));
                }
                let _ = self.release.recv();
                SourceEvent::Packet(packet(1))
            }
            fn stop(&mut self) {}
            fn drain_pending(&mut self) -> Vec<Packet> {
                vec![packet(3)]
            }
        }
        let (release, held) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::new();
        let source = Box::new(Held { release: held });
        let progress = Arc::new(CaptureProgress::new());
        let mut device = isolate(Some(source), &stop, &mut workers, &progress).unwrap();
        assert_eq!(device.recv(POLL_INTERVAL), SourceEvent::Timeout);
        stop.store(true, Ordering::Release);
        release.send(()).unwrap();
        assert_eq!(device.recv(Duration::ZERO), SourceEvent::Packet(packet(1)));
        assert!(!device.final_read_done());
        assert!(device.drain_pending().is_empty());
        assert_eq!(device.recv(Duration::ZERO), SourceEvent::Packet(packet(2)));
        assert!(device.final_read_done());
        assert_eq!(device.drain_pending(), vec![packet(3)]);
        assert_eq!(device.recv(Duration::ZERO), SourceEvent::Timeout);
        assert!(device.drain_pending().is_empty());
        drop(device);
        for worker in workers {
            worker.join().unwrap();
        }
    }
}
