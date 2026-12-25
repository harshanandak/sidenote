//! Keep device calls off the thread that owns the WAV writers.
use super::*;
use crate::warning::TrackWarning;

struct Reply {
    event: SourceEvent,
    warning: Option<TrackWarning>,
    pending: Vec<Packet>,
}

struct Device {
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
        if requests.send(timeout).is_err() {
            return SourceEvent::Failed("capture source panicked".into());
        }
        let mut stopping = None;
        loop {
            match self.replies.recv_timeout(POLL_INTERVAL) {
                Ok(reply) => {
                    self.warning = reply.warning;
                    self.pending = reply.pending;
                    return reply.event;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return SourceEvent::Failed("capture source panicked".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.stop.load(Ordering::Acquire)
                        && stopping.get_or_insert_with(Instant::now).elapsed()
                            >= Duration::from_millis(250)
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
