//! Keep device calls off the thread that owns the WAV writers.
use super::*;
use crate::warning::TrackWarning;

struct Reply {
    event: SourceEvent,
    warning: Option<TrackWarning>,
    pending: Vec<Packet>,
}

struct Device {
    outstanding: Option<Instant>,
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
) -> Option<Box<dyn AudioSource>> {
    let mut audio = audio?;
    let source = audio.source();
    let (requests, rx) = mpsc::channel::<Duration>();
    let (tx, replies) = mpsc::channel();
    workers.push(thread::spawn(move || {
        while let Ok(timeout) = rx.recv() {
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
        let Some(requests) = &self.requests else {
            return SourceEvent::Ended;
        };
        let mut needs_drain = timeout.is_zero() && self.outstanding.is_some();
        if self.outstanding.is_none() && requests.send(timeout).is_err() {
            return SourceEvent::Failed("capture source panicked".into());
        }
        let sent = *self.outstanding.get_or_insert_with(Instant::now);
        let mut stopping = None;
        loop {
            match self.replies.recv_timeout(POLL_INTERVAL) {
                Ok(reply) => {
                    if needs_drain
                        && !matches!(reply.event, SourceEvent::Ended | SourceEvent::Failed(_))
                    {
                        if let SourceEvent::Packet(packet) = reply.event {
                            self.pending.push(packet);
                        }
                        needs_drain = false;
                        if requests.send(Duration::ZERO).is_err() {
                            return SourceEvent::Failed("capture source panicked".into());
                        }
                        continue;
                    }
                    self.outstanding = None;
                    self.warning = reply.warning;
                    if !self.pending.is_empty()
                        && let SourceEvent::Packet(packet) = reply.event
                    {
                        self.pending.push(packet);
                        self.pending.extend(reply.pending);
                        return SourceEvent::Timeout;
                    }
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
                    if stopping.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(1)
                    {
                        self.stop();
                        return SourceEvent::Failed("capture source timed out".into());
                    }
                }
            }
        }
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
