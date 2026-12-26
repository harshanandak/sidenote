//! Bounded, latest-request search over caller-accepted catalog snapshots.
use super::{
    SearchCaps, SearchGroups, SearchHit, SearchIndex, SearchIndexVersion, grouped_search_with_tasks,
};
use crate::core::TaskItem;
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consumer {
    Notes,
    Finder,
}
/// Caller-owned token echoed without interpretation.
pub type VisibilityToken = u64;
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
    pub groups: SearchGroups,
}
struct Request {
    token: Token,
    due: Instant,
    index: Arc<SearchIndex>,
    text: String,
    tasks: Arc<Vec<TaskItem>>,
}
#[cfg(test)]
pub(super) fn finder_query(index: Arc<SearchIndex>, text: String) -> impl Fn() -> Delivery {
    let request = Request {
        token: Token {
            consumer: Consumer::Finder,
            sequence: 1,
            version: index.version(),
            visibility: 0,
        },
        due: Instant::now(),
        index,
        text,
        tasks: Default::default(),
    };
    move || request.hits()
}

impl Request {
    fn hits(&self) -> Delivery {
        let mut query = self.index.query(&self.text);
        let token = self.token;
        if token.consumer == Consumer::Notes {
            return Delivery {
                token,
                hits: query.collect(),
                groups: Default::default(),
            };
        }
        let hits = query.first_hits(6);
        let mut caps = SearchCaps {
            meetings: 0,
            transcript: 4,
            notes: 4,
            tasks: 4,
        };
        let mut groups = grouped_search_with_tasks(&[], &self.tasks, &self.text, caps);
        for (i, meeting) in self.index.catalog.iter().enumerate() {
            if caps.transcript == 0 && caps.notes == 0 {
                break;
            }
            if !self
                .index
                .candidate(i, &query.prepared.normalized, &query.required)
            {
                continue;
            }
            let found = super::grouped_search(std::slice::from_ref(meeting), &self.text, caps);
            caps.transcript -= found.transcript.len();
            caps.notes -= found.notes.len();
            groups.transcript.extend(found.transcript);
            groups.notes.extend(found.notes);
        }
        Delivery {
            token,
            hits,
            groups,
        }
    }
}
#[derive(Default)]
struct Lane {
    sequence: u64,
    pending: Option<Request>,
    result: Option<Delivery>,
}
fn next(lanes: &mut [Lane; 2], now: Instant) -> Result<Request, Option<Duration>> {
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
    lanes: Arc<Mutex<[Lane; 2]>>,
    signal: mpsc::SyncSender<()>,
}
impl SearchWorker {
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        Self::spawn(wake, crate::core::mutation_generation, Request::hits).0
    }
    /// `now` is the enqueue timestamp, before waiting for the mailbox lock.
    pub fn submit(
        &self,
        consumer: Consumer,
        index: Arc<SearchIndex>,
        visibility: VisibilityToken,
        text: String,
        now: Instant,
    ) -> Token {
        self.enqueue(consumer, index, visibility, text, now, Default::default())
    }
    pub fn finder(
        &self,
        index: Arc<SearchIndex>,
        tasks: Arc<Vec<TaskItem>>,
        text: String,
    ) -> Token {
        self.enqueue(Consumer::Finder, index, 0, text, Instant::now(), tasks)
    }
    fn enqueue(
        &self,
        consumer: Consumer,
        index: Arc<SearchIndex>,
        visibility: VisibilityToken,
        text: String,
        now: Instant,
        tasks: Arc<Vec<TaskItem>>,
    ) -> Token {
        let version = index.version();
        let token = Token {
            consumer,
            sequence: 0,
            version,
            visibility,
        };
        let request = Request {
            token,
            tasks,
            due: now + Duration::from_millis(15),
            index,
            text,
        };
        self.replace(consumer, Some(request)).unwrap()
    }
    pub fn cancel(&self, consumer: Consumer) {
        self.replace(consumer, None);
    }
    fn replace(&self, consumer: Consumer, mut request: Option<Request>) -> Option<Token> {
        let mut lanes = self.lanes.lock().unwrap();
        let lane = &mut lanes[consumer as usize];
        lane.sequence += 1;
        let token = request.as_mut().map(|request| {
            request.token.sequence = lane.sequence;
            request.token
        });
        let old = (
            std::mem::replace(&mut lane.pending, request),
            lane.result.take(),
        );
        drop(lanes);
        let _ = self.signal.try_send(());
        drop(old);
        token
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
        mut query: impl FnMut(&Request) -> Delivery + Send + 'static,
    ) -> (Self, JoinHandle<()>) {
        let (signal, rx) = mpsc::sync_channel(1);
        let lanes = Arc::new(Mutex::default());
        let state = lanes.clone();
        let thread = thread::spawn(move || {
            while Arc::strong_count(&state) > 1 {
                let work = next(&mut state.lock().unwrap(), Instant::now());
                let request = match work {
                    Ok(request) => request,
                    Err(None) if rx.recv().is_err() => break,
                    Err(Some(wait))
                        if rx.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Disconnected) =>
                    {
                        break;
                    }
                    Err(_) => continue,
                };
                let token = request.token;
                if token.version.mutation_generation != mutation() {
                    continue;
                }
                let delivery = query(&request);
                let mut lanes = state.lock().unwrap();
                let lane = &mut lanes[token.consumer as usize];
                if lane.sequence == token.sequence
                    && token.version.mutation_generation == mutation()
                    && Arc::strong_count(&state) > 1
                {
                    lane.result = Some(delivery);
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
