//! Runs one hidden process per recording session and always ends it. [`Order`]s become
//! messages to it, and its messages become [`Event`]s. Each session has its own thread,
//! so nothing here makes the window wait.

use super::{Event, Kept, Kind, Order, RectPx, Session, Source, SourceId};
#[cfg(windows)]
use crate::platform::{JobProcess, ProcessJob};
use sidenote_screen_worker::{self as wire, Incoming, Outgoing, Reply, Request};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WORKER_NAME: &str = "sidenote-screen-worker.exe";
const MAX_COMMANDS: usize = 64;
const MAX_EVENTS: usize = 64;
#[cfg(windows)]
const END_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(any(windows, test))]
const END_POLL: Duration = Duration::from_millis(10);

const NOT_HERE: &str = "Screen recording isn't available on Linux yet.";
const MISSING: &str = "The screen recorder is missing. Reinstall SideNote.";
const NO_START: &str = "The screen recorder couldn't start.";
const LOST: &str = "The screen recorder stopped unexpectedly.";
const SILENT: &str = "The screen recorder stopped responding.";
const CONFUSED: &str = "The screen recorder sent something SideNote didn't expect.";
const UNFINISHED: &str = "The recording stopped before its video was finished.";
const LEFT: &str = "The recording stopped, but some of its files may still be on this computer.";
const NO_AREA: &str = "Recording an area isn't available yet.";

/// Whether this computer can start the recording process, or a plain reason why not.
pub fn available() -> Result<(), String> {
    worker().map(drop)
}

fn worker() -> Result<PathBuf, String> {
    if !cfg!(windows) {
        return Err(NOT_HERE.into());
    }
    std::env::current_exe()
        .map(|exe| exe.with_file_name(WORKER_NAME))
        .ok()
        .filter(|exe| exe.is_file())
        .ok_or_else(|| MISSING.into())
}

/// A started process and its private pipes.
struct Link {
    input: Box<dyn Write + Send>,
    output: Box<dyn Read + Send>,
    process: Box<dyn Process>,
}

trait Process: Send {
    /// Kills the process if it still runs. Returns only once it is gone.
    fn end(&mut self);
}

#[cfg(any(windows, test))]
fn end_with_timeout<T>(
    kill: impl FnOnce() -> io::Result<()>,
    mut try_wait: impl FnMut() -> io::Result<Option<T>>,
    timeout: Duration,
) -> bool {
    let _ = kill();
    let deadline = Instant::now() + timeout;
    loop {
        match try_wait() {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) => {}
        }
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        std::thread::sleep(left.min(END_POLL));
    }
}

/// Windows closes the job, and so ends the process, when the app is gone for any reason.
#[cfg(windows)]
struct Worker {
    handle: std::os::windows::io::OwnedHandle,
    job: ProcessJob,
    ended: bool,
}

#[cfg(windows)]
impl Process for Worker {
    fn end(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        end_with_timeout(
            || self.job.terminate(),
            || JobProcess::wait_handle(&self.handle, 0),
            END_TIMEOUT,
        );
    }
}

#[cfg(windows)]
impl Drop for Worker {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(windows)]
fn launch() -> Result<Link, String> {
    start(Command::new(worker()?)).map_err(|_| NO_START.into())
}

#[cfg(not(windows))]
fn launch() -> Result<Link, String> {
    Err(NOT_HERE.into())
}

/// The process joins its kill-on-close job atomically before its first instruction.
#[cfg(windows)]
fn start(mut command: Command) -> io::Result<Link> {
    let job = ProcessJob::new()?;
    let (output, writer) = std::io::pipe()?;
    command.envs(std::env::vars_os());
    let JobProcess { handle, input } = job.spawn_output(&command, Some(&writer))?;
    drop(writer);
    Ok(Link {
        input: Box::new(input),
        output: Box::new(output),
        process: Box::new(Worker {
            handle,
            job,
            ended: false,
        }),
    })
}

#[derive(Clone, Copy)]
struct Limits {
    /// For starting, listing and the first picture, and between messages while recording.
    answer: Duration,
    /// From Stop or Discard to closed, and from closed to the end of the process.
    stop: Duration,
}

type Launch = dyn Fn() -> Result<Link, String> + Send + Sync;

/// Sends [`Order`]s to the recording process and collects its [`Event`]s.
pub struct Supervisor {
    launch: Arc<Launch>,
    limits: Limits,
    current: Option<Current>,
}

struct Current {
    session: Session,
    inbox: InboxTx,
    events: EventQueue,
}

impl Drop for Current {
    fn drop(&mut self) {
        let _ = self.inbox.try_send(Input::Quit);
    }
}

impl Default for Supervisor {
    fn default() -> Self {
        let limits = Limits {
            answer: Duration::from_secs(15),
            stop: Duration::from_secs(5),
        };
        Self::with(Arc::new(launch), limits)
    }
}

impl Supervisor {
    fn with(launch: Arc<Launch>, limits: Limits) -> Self {
        Self {
            launch,
            limits,
            current: None,
        }
    }

    /// False for [`Order::Attach`], which is for whoever stores the clip. An order for
    /// any session but the current one does nothing.
    pub fn order(&mut self, order: &Order) -> bool {
        let (session, input) = match order {
            Order::List(session) => {
                self.begin(*session);
                return true;
            }
            Order::Begin(session, active) => {
                let input = match active.source.kind {
                    Kind::Area(_) => Input::Fail(NO_AREA),
                    Kind::Display | Kind::Window => Input::Ask(Request::Begin {
                        source: active.source.id.0,
                        mic: active.mic,
                    }),
                };
                (session, input)
            }
            Order::ReleaseMic(session) => (session, Input::Ask(Request::ReleaseMic)),
            Order::Stop(session) => (session, Input::Ask(Request::Stop)),
            Order::Discard(session) => (session, Input::Ask(Request::Discard)),
            Order::Attach(..) => return false,
        };
        if let Some(current) = &self.current
            && current.session == *session
        {
            let _ = current.inbox.try_send(input);
        }
        true
    }

    /// The next thing that happened, without waiting.
    pub fn poll(&mut self) -> Option<(Session, Event)> {
        let current = self.current.as_ref()?;
        let event = current.events.try_recv()?;
        Some((current.session, event))
    }

    /// Ends the current process and forgets its session. Call after a Cancel, which gives
    /// no order. Dropping the supervisor does the same.
    pub fn close(&mut self) {
        self.current = None;
    }

    fn begin(&mut self, session: Session) {
        let (inbox, input) = inbox_channel();
        let events = EventQueue::default();
        let (launch, limits) = (Arc::clone(&self.launch), self.limits);
        let (own, out, failed) = (inbox.clone(), events.clone(), events.clone());
        self.current = Some(Current {
            session,
            inbox,
            events,
        });
        let thread = std::thread::Builder::new()
            .name("sidenote-screen".into())
            .spawn(move || supervise(Run::new(session, limits, out), &*launch, &input, own));
        if thread.is_err() {
            failed.send(Event::Fault {
                reason: NO_START.into(),
                kept: Kept::Nothing,
            });
        }
    }
}

fn urgent_key(input: &Input) -> Option<u8> {
    match input {
        Input::Ask(Request::Begin { .. }) => Some(0),
        Input::Ask(Request::ReleaseMic) => Some(1),
        Input::Ask(Request::Stop) => Some(2),
        Input::Ask(Request::Discard) => Some(3),
        Input::Quit => Some(4),
        _ => None,
    }
}

#[derive(Default)]
struct InboxState {
    urgent: VecDeque<Input>,
    normal: VecDeque<Input>,
    overflow_progress: Option<u64>,
    senders: usize,
    closed: bool,
}

#[derive(Default)]
struct InboxShared {
    state: Mutex<InboxState>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl InboxShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct InboxTx(Arc<InboxShared>);

impl Clone for InboxTx {
    fn clone(&self) -> Self {
        self.0.lock().senders += 1;
        Self(Arc::clone(&self.0))
    }
}

impl Drop for InboxTx {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.senders -= 1;
        if state.senders == 0 {
            self.0.not_empty.notify_all();
        }
    }
}

impl InboxTx {
    fn send(&self, input: Input) -> Result<(), ()> {
        self.deliver(input, true)
    }
    fn try_send(&self, input: Input) -> Result<(), ()> {
        self.deliver(input, false)
    }

    fn deliver(&self, input: Input, wait: bool) -> Result<(), ()> {
        let mut state = self.0.lock();
        if state.closed {
            return Err(());
        }
        if let Some(key) = urgent_key(&input) {
            if matches!(input, Input::Quit) {
                state
                    .urgent
                    .retain(|item| !matches!(item, Input::Ask(Request::Begin { .. })));
            }
            if !state
                .urgent
                .iter()
                .any(|item| urgent_key(item) == Some(key))
            {
                state.urgent.push_back(input);
            }
            self.0.not_empty.notify_all();
            return Ok(());
        }
        if let Input::Said(Reply::Progress(ms)) = input {
            if let Some(Input::Said(Reply::Progress(old))) = state
                .normal
                .iter_mut()
                .find(|i| matches!(i, Input::Said(Reply::Progress(_))))
            {
                *old = ms;
            } else if state.overflow_progress.is_none() && state.normal.len() < MAX_COMMANDS {
                state.normal.push_back(Input::Said(Reply::Progress(ms)));
            } else {
                state.overflow_progress = Some(ms);
            }
            self.0.not_empty.notify_one();
            return Ok(());
        }
        loop {
            if state.closed {
                return Err(());
            }
            if state.normal.len() < MAX_COMMANDS
                && let Some(ms) = state.overflow_progress.take()
            {
                state.normal.push_back(Input::Said(Reply::Progress(ms)));
            }
            if state.normal.len() < MAX_COMMANDS {
                state.normal.push_back(input);
                self.0.not_empty.notify_one();
                return Ok(());
            }
            if !wait {
                return Err(());
            }
            state = self
                .0
                .not_full
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct InboxRx(Arc<InboxShared>);

impl Drop for InboxRx {
    fn drop(&mut self) {
        self.close();
    }
}

impl InboxRx {
    fn close(&self) {
        self.0.lock().closed = true;
        self.0.not_full.notify_all();
    }

    fn recv(&self) -> Option<Input> {
        self.recv_until(None).ok()
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Input, RecvTimeoutError> {
        self.recv_until(Some(Instant::now() + timeout))
    }

    fn recv_until(&self, deadline: Option<Instant>) -> Result<Input, RecvTimeoutError> {
        let mut state = self.0.lock();
        loop {
            if let Some(urgent) = state.urgent.pop_front() {
                return Ok(urgent);
            }
            if let Some(item) = state.normal.pop_front() {
                match state.overflow_progress.take() {
                    Some(ms) => state.normal.push_back(Input::Said(Reply::Progress(ms))),
                    None => self.0.not_full.notify_one(),
                }
                return Ok(item);
            }
            if let Some(ms) = state.overflow_progress.take() {
                return Ok(Input::Said(Reply::Progress(ms)));
            }
            if state.senders == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            state = match deadline {
                None => self
                    .0
                    .not_empty
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(limit) => {
                    let left = limit
                        .checked_duration_since(Instant::now())
                        .ok_or(RecvTimeoutError::Timeout)?;
                    self.0
                        .not_empty
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

fn inbox_channel() -> (InboxTx, InboxRx) {
    let shared = Arc::new(InboxShared::default());
    shared.lock().senders = 1;
    (InboxTx(Arc::clone(&shared)), InboxRx(shared))
}

fn is_droppable(event: &Event) -> bool {
    matches!(
        event,
        Event::Mic(_) | Event::Warning(_) | Event::Progress(_)
    )
}

#[derive(Clone, Default)]
struct EventQueue(Arc<Mutex<VecDeque<Event>>>);

impl EventQueue {
    fn send(&self, event: Event) {
        let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Event::Progress(ms) = event {
            if let Some(Event::Progress(old)) =
                queue.iter_mut().find(|i| matches!(i, Event::Progress(_)))
            {
                *old = ms;
            } else if queue.len() < MAX_EVENTS {
                queue.push_back(Event::Progress(ms));
            }
            return;
        }
        if queue.len() >= MAX_EVENTS {
            if is_droppable(&event) {
                return;
            }
            let Some(index) = queue
                .iter()
                .position(|i| matches!(i, Event::Progress(_)))
                .or_else(|| queue.iter().position(is_droppable))
            else {
                return;
            };
            queue.remove(index);
        }
        queue.push_back(event);
    }

    fn try_recv(&self) -> Option<Event> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }
}

enum Input {
    Ask(Request),
    Said(Reply),
    /// The process closed its pipe.
    Gone,
    Fail(&'static str),
    Quit,
}

fn supervise(mut run: Run, launch: &Launch, inbox: &InboxRx, own: InboxTx) {
    let trouble = match launch() {
        Ok(Link {
            input,
            output,
            mut process,
        }) => {
            let trouble = if listen(output, run.session, own) {
                run.talk(input, inbox)
            } else {
                Some(NO_START.into())
            };
            process.end();
            trouble
        }
        Err(reason) => {
            drop(own);
            Some(reason)
        }
    };
    run.finish(trouble);
    if run.quit {
        inbox.close();
        return;
    }
    while let Some(input) = inbox.recv() {
        if matches!(input, Input::Quit) {
            inbox.close();
            return;
        }
        if matches!(input, Input::Ask(Request::Discard)) && !run.discarding {
            run.discarding = true;
            run.answer_discard();
        }
    }
}

/// Reads the process's messages on a thread of their own, which ends with the process.
fn listen(output: Box<dyn Read + Send>, session: Session, inbox: InboxTx) -> bool {
    let read = move || {
        let mut output = Incoming::new(output, Some(session.0));
        loop {
            let input = match output.next_message() {
                Ok(Some(reply)) => Input::Said(reply),
                Err(error) if error.kind() == io::ErrorKind::InvalidData => Input::Fail(CONFUSED),
                Ok(None) | Err(_) => Input::Gone,
            };
            let last = !matches!(input, Input::Said(_));
            if inbox.send(input).is_err() || last {
                return;
            }
        }
    };
    let thread = std::thread::Builder::new().name("sidenote-screen-read".into());
    thread.spawn(read).is_ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Listing,
    Choosing,
    Beginning,
    Recording,
    /// Stop or Discard was sent, or the process closed capture by itself.
    Stopping,
}

/// What is known about one process.
struct Run {
    session: Session,
    limits: Limits,
    out: EventQueue,
    phase: Phase,
    deadline: Option<Instant>,
    sampled: bool,
    released: bool,
    faulted: bool,
    closed: bool,
    discarding: bool,
    discarded: bool,
    quit: bool,
}

/// Why the conversation is over: a sentence to show, or `None` if nothing went wrong.
type Over = Option<String>;
type Pipe = Outgoing<Box<dyn Write + Send>>;

impl Run {
    fn new(session: Session, limits: Limits, out: EventQueue) -> Self {
        Self {
            session,
            limits,
            out,
            phase: Phase::Starting,
            deadline: None,
            sampled: false,
            released: false,
            faulted: false,
            closed: false,
            discarding: false,
            discarded: false,
            quit: false,
        }
    }

    /// Runs the conversation until the process must be ended. Failed writes are ignored:
    /// the read side or the deadline notices the same trouble. The few small requests of
    /// one session fit in the pipe, so a process that reads nothing can't block a write.
    fn talk(&mut self, input: Box<dyn Write + Send>, inbox: &InboxRx) -> Over {
        let mut pipe = Outgoing::new(input, self.session.0);
        let _ = pipe.send(&Request::Hello {
            version: wire::VERSION,
            app: std::process::id(),
        });
        self.enter(Phase::Starting);
        loop {
            let next = match self.wait(inbox) {
                Input::Ask(request) => {
                    self.ask(&mut pipe, &request);
                    Ok(())
                }
                Input::Said(reply) => self.hear(&mut pipe, reply),
                Input::Gone if self.closed => Err(None),
                Input::Gone => Err(Some(LOST.into())),
                Input::Fail(reason) => Err(Some(reason.into())),
                Input::Quit => {
                    self.quit = true;
                    Err(None)
                }
            };
            if let Err(over) = next {
                return over;
            }
        }
    }

    /// A passed deadline wins over waiting messages, so a flood of them can't delay it.
    fn wait(&self, inbox: &InboxRx) -> Input {
        let Some(deadline) = self.deadline else {
            return inbox.recv().unwrap_or(Input::Quit);
        };
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return Input::Fail(SILENT);
        };
        match inbox.recv_timeout(left) {
            Ok(input) => input,
            Err(RecvTimeoutError::Timeout) => Input::Fail(SILENT),
            Err(RecvTimeoutError::Disconnected) => Input::Quit,
        }
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.deadline = match phase {
            Phase::Choosing => None,
            Phase::Stopping => Some(Instant::now() + self.limits.stop),
            _ => Some(Instant::now() + self.limits.answer),
        };
    }

    /// Passes on a request that still makes sense. A Stop may come late or twice.
    fn ask(&mut self, pipe: &mut Pipe, request: &Request) {
        let active = matches!(self.phase, Phase::Beginning | Phase::Recording);
        match request {
            Request::Begin { .. } if self.phase == Phase::Choosing => {
                self.enter(Phase::Beginning);
            }
            Request::ReleaseMic if active && !self.released => self.released = true,
            Request::Stop if active => self.enter(Phase::Stopping),
            Request::Discard if active => {
                self.discarding = true;
                self.enter(Phase::Stopping);
            }
            Request::Discard if self.phase == Phase::Stopping && !self.discarding => {
                self.discarding = true;
            }
            _ => return,
        }
        let _ = pipe.send(request);
    }

    fn hear(&mut self, pipe: &mut Pipe, reply: Reply) -> Result<(), Over> {
        let stopping = self.phase == Phase::Stopping;
        let begun = stopping || matches!(self.phase, Phase::Beginning | Phase::Recording);
        let open = begun && !self.closed;
        match reply {
            Reply::Ready { version }
                if self.phase == Phase::Starting && version == wire::VERSION =>
            {
                let _ = pipe.send(&Request::List);
                self.enter(Phase::Listing);
            }
            Reply::Sources {
                sources,
                mic_block: None,
            } if self.phase == Phase::Listing => {
                let sources = read_sources(sources).ok_or_else(|| Some(CONFUSED.to_owned()))?;
                self.tell(Event::Sources {
                    sources,
                    mic_block: None,
                });
                self.enter(Phase::Choosing);
            }
            Reply::FirstSample if open && !self.sampled => {
                self.sampled = true;
                self.tell(Event::FirstSample);
                if !stopping {
                    self.enter(Phase::Recording);
                }
            }
            Reply::Mic(on) if open => self.tell(Event::Mic(on)),
            Reply::Progress(ms) if open && self.sampled => {
                self.tell(Event::Progress(ms));
                if !stopping {
                    self.enter(Phase::Recording);
                }
            }
            Reply::Closed if open => {
                self.close();
                self.enter(Phase::Stopping);
            }
            Reply::Discarded if self.closed && self.discarding && !self.discarded => {
                self.discarded = true;
                self.tell(Event::Discarded);
            }
            Reply::Fault(reason)
                if open
                    && !self.sampled
                    && !self.faulted
                    && matches!(reason.as_str(), wire::NO_CAPTURE | wire::SOURCE_GONE) =>
            {
                self.fault(reason);
                self.ask(pipe, &Request::Stop);
            }
            Reply::Fault(reason) if self.phase == Phase::Listing && reason == wire::LIST_FAILED => {
                return Err(Some(reason));
            }
            _ => return Err(Some(CONFUSED.into())),
        }
        Ok(())
    }

    /// Reports the end. Call only once the process is gone.
    fn finish(&mut self, trouble: Over) {
        if self.discarding {
            self.close();
            self.answer_discard();
            return;
        }
        let trouble = trouble.or_else(|| self.sampled.then(|| UNFINISHED.into()));
        if let Some(reason) = trouble
            && !self.faulted
        {
            self.fault(reason);
        }
        self.close();
    }

    /// Before the first picture the process has written nothing, so nothing is left.
    fn answer_discard(&mut self) {
        if self.discarded {
            return;
        }
        if self.sampled {
            self.fault(LEFT.into());
        } else {
            self.discarded = true;
            self.tell(Event::Discarded);
        }
    }

    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.tell(Event::Closed);
        }
    }

    fn fault(&mut self, reason: String) {
        self.faulted = true;
        let kept = if self.sampled {
            Kept::Recovery(recovery_id(self.session))
        } else {
            Kept::Nothing
        };
        self.tell(Event::Fault { reason, kept });
    }

    fn tell(&self, event: Event) {
        self.out.send(event);
    }
}

fn launch_nonce() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u64(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64,
    );
    hasher.finish()
}

fn recovery_id_with(unix_ms: u128, pid: u32, nonce: u64, session: Session) -> String {
    format!("sn-{unix_ms:x}-{pid:x}-{nonce:016x}-{}", session.0)
}

fn recovery_id(session: Session) -> String {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    recovery_id_with(unix_ms, std::process::id(), launch_nonce(), session)
}

/// `None` if the list breaks a rule: too long, a repeated id, or a display without bounds.
fn read_sources(sources: Vec<wire::Source>) -> Option<Vec<Source>> {
    if sources.len() > wire::MAX_SOURCES {
        return None;
    }
    let mut ids = std::collections::HashSet::new();
    let read = |source: wire::Source| {
        if !ids.insert(source.id) || (!source.window && source.bounds.is_none()) {
            return None;
        }
        Some(Source {
            id: SourceId(source.id),
            kind: if source.window {
                Kind::Window
            } else {
                Kind::Display
            },
            label: source.label,
            bounds: source.bounds.map(|bounds| RectPx {
                x: bounds.x,
                y: bounds.y,
                w: bounds.w,
                h: bounds.h,
            }),
        })
    };
    sources.into_iter().map(read).collect()
}

#[cfg(test)]
mod tests;
