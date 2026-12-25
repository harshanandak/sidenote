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
    requests: Option<mpsc::Sender<Option<Duration>>>,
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
    let (requests, rx) = mpsc::channel::<Option<Duration>>();
    let (tx, replies) = mpsc::channel();
    let progress = Arc::downgrade(progress);
    let mut seen = 0;
    workers.push(thread::spawn(move || {
        while let Ok(timeout) = rx.recv() {
            if let Some(progress) = progress.upgrade() {
                let requested = progress.restart.load(Ordering::Acquire);
                if requested != seen && timeout.is_some_and(|wait| !wait.is_zero()) {
                    seen = requested;
                    if progress.stalled.load(Ordering::Acquire)
                        && !progress.failed.load(Ordering::Acquire)
                    {
                        audio.restart_capture();
                    }
                }
            }
            let event = timeout.map_or(SourceEvent::Timeout, |wait| audio.recv(wait));
            let pending = if timeout.unwrap_or_default().is_zero()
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
        if self.outstanding.is_none() && requests.send(Some(timeout)).is_err() {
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
                        if requests.send(None).is_err() {
                            return SourceEvent::Failed("capture source panicked".into());
                        }
                        continue;
                    }
                    self.outstanding = None;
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
