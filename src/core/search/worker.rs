//! Bounded, latest-request search over caller-accepted catalog snapshots.
use super::{SearchHit, SearchIndex, SearchIndexVersion};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const DEBOUNCE: Duration = Duration::from_millis(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consumer {
    Notes,
    Finder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibilityToken(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub consumer: Consumer,
    pub sequence: u64,
    pub version: SearchIndexVersion,
    pub visibility: VisibilityToken,
}

pub struct Delivery {
    pub token: Token,
    pub hits: Vec<SearchHit>,
}

struct Request {
    token: Token,
    due: Instant,
    index: Arc<SearchIndex>,
    text: String,
}

impl Request {
    fn hits(&self) -> Vec<SearchHit> {
        let mut query = self.index.query(&self.text);
        match self.token.consumer {
            Consumer::Notes => query.collect(),
            Consumer::Finder => query.first_hits(6),
        }
    }
}

#[derive(Default)]
struct Lane {
    sequence: u64,
    pending: Option<Request>,
    result: Option<Delivery>,
}

impl Lane {
    fn replace(&mut self, next: Option<Request>) -> (Option<Request>, Option<Delivery>) {
        self.sequence += 1;
        (
            std::mem::replace(&mut self.pending, next),
            self.result.take(),
        )
    }
}

type Lanes = [Lane; 2];

fn next(lanes: &mut Lanes, now: Instant) -> Result<Request, Option<Duration>> {
    let (due, lane) = lanes
        .iter_mut()
        .filter_map(|lane| Some((lane.pending.as_ref()?.due, lane)))
        .min_by_key(|(due, _)| *due)
        .ok_or(None)?;
    if now < due {
        Err(Some(due - now))
    } else {
        Ok(lane.pending.take().unwrap())
    }
}

/// Dropping the last handle disconnects the worker. Callers must still compare the
/// delivered token with current UI state before applying any hits.
#[derive(Clone)]
pub struct SearchWorker {
    signal: Arc<mpsc::SyncSender<()>>,
    lanes: Arc<Mutex<Lanes>>,
}

impl SearchWorker {
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        Self::spawn(wake, crate::core::mutation_generation, Request::hits).0
    }

    pub fn submit(
        &self,
        consumer: Consumer,
        index: Arc<SearchIndex>,
        visibility: VisibilityToken,
        text: String,
    ) -> Token {
        self.submit_at(consumer, index, visibility, text, Instant::now())
    }

    fn submit_at(
        &self,
        consumer: Consumer,
        index: Arc<SearchIndex>,
        visibility: VisibilityToken,
        text: String,
        now: Instant,
    ) -> Token {
        let mut lanes = self.lanes.lock().unwrap();
        let lane = &mut lanes[consumer as usize];
        let token = Token {
            consumer,
            sequence: lane.sequence + 1,
            version: index.version(),
            visibility,
        };
        let old = lane.replace(Some(Request {
            token,
            due: now + DEBOUNCE,
            index,
            text,
        }));
        drop(lanes);
        let _ = self.signal.try_send(());
        drop(old);
        token
    }

    pub fn cancel(&self, consumer: Consumer) {
        let old = self.lanes.lock().unwrap()[consumer as usize].replace(None);
        let _ = self.signal.try_send(());
        drop(old);
    }

    pub fn take(&self, consumer: Consumer) -> Option<Delivery> {
        self.take_current(consumer, crate::core::mutation_generation)
    }

    fn take_current(&self, consumer: Consumer, mutation: impl FnOnce() -> u64) -> Option<Delivery> {
        let result = self.lanes.lock().unwrap()[consumer as usize].result.take();
        result.filter(|delivery| delivery.token.version.mutation_generation == mutation())
    }

    fn spawn(
        wake: impl Fn() + Send + 'static,
        mutation: impl Fn() -> u64 + Send + 'static,
        mut query: impl FnMut(&Request) -> Vec<SearchHit> + Send + 'static,
    ) -> (Self, JoinHandle<()>) {
        let (signal, rx) = mpsc::sync_channel(1);
        let signal = Arc::new(signal);
        let connected = Arc::downgrade(&signal);
        let lanes = Arc::new(Mutex::new(Lanes::default()));
        let state = lanes.clone();
        let thread = thread::spawn(move || {
            while connected.strong_count() != 0 {
                let work = next(&mut state.lock().unwrap(), Instant::now());
                let request = match work {
                    Ok(request) => request,
                    Err(wait) => {
                        let disconnected = match wait {
                            Some(wait) => {
                                rx.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Disconnected)
                            }
                            None => rx.recv().is_err(),
                        };
                        if disconnected {
                            break;
                        }
                        continue;
                    }
                };
                let token = request.token;
                if token.version.mutation_generation != mutation() {
                    continue;
                }
                let hits = query(&request);
                let mut lanes = state.lock().unwrap();
                let lane = &mut lanes[token.consumer as usize];
                if lane.sequence == token.sequence
                    && token.version.mutation_generation == mutation()
                    && connected.strong_count() != 0
                {
                    lane.result = Some(Delivery { token, hits });
                    drop(lanes);
                    wake();
                }
            }
        });
        (Self { signal, lanes }, thread)
    }
}

#[cfg(test)]
mod tests;
