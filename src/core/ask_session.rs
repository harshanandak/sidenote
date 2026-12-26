//! One Ask transport, owned by a worker. No meeting text is written to disk or command lines.
use super::ask::{Answerer, Prompt};
use super::ask_scope::{AskScope, RunnerAccess, ScopedView};
use super::{AskProgress, Runner, ask, runner_process::Output, runners};
use crate::platform::CommandExt;
use meetings_domain::PERSONAL_WORKSPACE_ID;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_secs(600);
const MEETING_IDLE: Duration = Duration::from_secs(120);
const WARMUP: &str = "Reply exactly Ready. This is a synthetic connection warm-up. Do not use tools, read files, or take actions.";
const CAP: usize = 4 * 1024 * 1024;
/// A session past this starts over, unless one full prompt is itself so large that it would restart every turn.
const PROMPT_SESSION_CAP: usize = 400_000;
static ACTOR: OnceLock<mpsc::Sender<Work>> = OnceLock::new();
static CLOSED: AtomicBool = AtomicBool::new(true);
static WARMING: AtomicUsize = AtomicUsize::new(0);
static CATALOG: Mutex<BTreeMap<String, Vec<Model>>> = Mutex::new(BTreeMap::new());
static CATALOG_VERSION: AtomicU64 = AtomicU64::new(0);
static OPENCODE_DISCOVERY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
}

pub fn catalog_version() -> u64 {
    CATALOG_VERSION.load(Ordering::Relaxed)
}
pub fn models(runner: &Runner) -> Vec<Model> {
    let kind = runners::kind(runner).unwrap_or("");
    if let Ok(catalog) = CATALOG.lock()
        && let Some(models) = catalog.get(kind)
    {
        return models.clone();
    }
    let defaults: &[(&str, &str)] = match kind {
        "claude" => &[
            ("claude-sonnet-5-5", "Sonnet 5.5"),
            ("claude-opus-5-5", "Opus 5.5"),
            ("claude-haiku-5-5", "Haiku 5.5"),
        ],
        "codex" => &[
            ("gpt-6.1-sol", "GPT-6.1 Sol"),
            ("gpt-6.1-terra", "GPT-6.1 Terra"),
            ("gpt-6-luna", "GPT-6 Luna"),
        ],
        _ => &[
            ("openai/gpt-6.1-terra-fast", "GPT-6.1 Terra Fast"),
            ("anthropic/claude-sonnet-5-5", "Sonnet 5.5 via OpenCode"),
        ],
    };
    defaults
        .iter()
        .map(|(id, name)| Model {
            id: (*id).into(),
            name: (*name).into(),
        })
        .collect()
}
fn remember_models(kind: &str, values: &[Value]) {
    let mut models = Vec::new();
    for value in values.iter().take(256) {
        let Some(id) = value
            .get("resolvedModel")
            .or_else(|| value.get("model"))
            .or_else(|| value.get("value"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if id.is_empty()
            || id.len() > 200
            || id.chars().any(char::is_control)
            || models.iter().any(|m: &Model| m.id == id)
        {
            continue;
        }
        let name = value
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or(id);
        models.push(Model {
            id: id.into(),
            name: name.chars().filter(|c| !c.is_control()).take(120).collect(),
        });
    }
    if !models.is_empty()
        && let Ok(mut catalog) = CATALOG.lock()
        && catalog.get(kind) != Some(&models)
    {
        catalog.insert(kind.into(), models);
        CATALOG_VERSION.fetch_add(1, Ordering::Relaxed);
    }
}

/// OpenCode exposes a plain model list, rather than the two streaming protocols.
pub fn discover(runner: Runner) {
    if runners::kind(&runner) != Ok("opencode") || OPENCODE_DISCOVERY.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        let result = (|| {
            let mut child = crate::platform::worker_command(runners::executable(&runner).ok()?)
                .ok()?
                .arg("models")
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let job = match crate::platform::ProcessJob::attach(&child) {
                Ok(job) => job,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            };
            let mut stdout = child.stdout.take()?;
            let reader = thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = stdout
                    .by_ref()
                    .take((CAP + 1) as u64)
                    .read_to_end(&mut bytes);
                bytes
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            let success = loop {
                if ask::stop_requested() || Instant::now() >= deadline {
                    break false;
                }
                if let Ok(Some(status)) = child.try_wait() {
                    break status.success();
                }
                thread::sleep(Duration::from_millis(100));
            };
            drop(job);
            let _ = child.kill();
            let _ = child.wait();
            let bytes = reader.join().ok()?;
            if !success || bytes.len() > CAP {
                return None;
            }
            let text = String::from_utf8(bytes).ok()?;
            let values: Vec<Value> = text
                .split_whitespace()
                .filter(|s| {
                    s.contains('/')
                        && s.len() <= 200
                        && s.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "/._-:#".contains(c))
                })
                .map(|id| json!({"model":id,"displayName":id}))
                .collect();
            remember_models("opencode", &values);
            Some(())
        })();
        if result.is_none() {
            OPENCODE_DISCOVERY.store(false, Ordering::SeqCst);
        }
    });
}

/// Isolation key for warm Ask runner processes. Any change spawns a fresh process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKey {
    pub workspace_id: String,
    pub thread_id: String,
    pub scope_hash: String,
    pub runner: Runner,
    pub context_revision: String,
}
impl SessionKey {
    fn same_slot(&self, other: &Self) -> bool {
        self.workspace_id == other.workspace_id
            && self.thread_id == other.thread_id
            && self.scope_hash == other.scope_hash
            && self.runner == other.runner
    }
    pub(super) fn for_chat(
        runner: Runner,
        chat: String,
        context_revision: String,
    ) -> (Self, RunnerAccess) {
        let (scope, access) = if chat == super::ALL_KEY {
            (AskScope::AllMeetings, RunnerAccess::AllMeetings)
        } else {
            (
                AskScope::Meeting(chat.clone()),
                RunnerAccess::Scoped(Vec::new()),
            )
        };
        (
            Self {
                workspace_id: PERSONAL_WORKSPACE_ID.to_string(),
                thread_id: chat,
                scope_hash: scope.hash(),
                runner,
                context_revision,
            },
            access,
        )
    }
}
#[derive(Clone)]
struct Desired {
    key: SessionKey,
    access: RunnerAccess,
}
enum Reply {
    Progress(AskProgress),
    Result(Result<String, String>),
}
struct Warmup {
    ready: SyncSender<Result<(), String>>,
}
impl Warmup {
    fn new(ready: SyncSender<Result<(), String>>) -> Self {
        WARMING.fetch_add(1, Ordering::SeqCst);
        Self { ready }
    }
}
impl Drop for Warmup {
    fn drop(&mut self) {
        WARMING.fetch_sub(1, Ordering::SeqCst);
    }
}
fn starting(runner: &Runner) -> Option<AskProgress> {
    (runners::kind(runner) == Ok("codex") && WARMING.load(Ordering::SeqCst) > 0)
        .then_some(AskProgress::StartingCodex)
}
enum Work {
    Warm(SessionKey, RunnerAccess, Option<Warmup>),
    Release,
    Reset(String),
    Ask {
        key: SessionKey,
        access: RunnerAccess,
        prompt: std::sync::Arc<Prompt>,
        cancel: std::sync::Arc<AtomicBool>,
        reply: SyncSender<Reply>,
    },
    Recording(bool),
    Close,
}

fn actor() -> &'static mpsc::Sender<Work> {
    ACTOR.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        CLOSED.store(false, Ordering::SeqCst);
        thread::spawn(move || {
            serve(rx);
            CLOSED.store(true, Ordering::SeqCst);
        });
        tx
    })
}
pub fn warm(runner: Runner, chat: String) {
    let (key, access) = SessionKey::for_chat(runner, chat, String::new());
    warm_with_key(key, access);
}
pub fn warm_with_key(key: SessionKey, access: RunnerAccess) {
    if !ask::stop_requested()
        && key.runner.stdin
        && matches!(runners::kind(&key.runner), Ok("claude" | "codex"))
    {
        let _ = actor().send(Work::Warm(key, access, None));
    }
}
/// Prime only Codex, using synthetic text. Receiving readiness never blocks the UI.
pub fn warm_meeting(runner: Runner, chat: String) -> Receiver<Result<(), String>> {
    let (key, _) = SessionKey::for_chat(runner, chat, String::new());
    warm_meeting_with_key(key, RunnerAccess::Scoped(Vec::new()))
}
pub fn warm_meeting_with_key(
    key: SessionKey,
    access: RunnerAccess,
) -> Receiver<Result<(), String>> {
    let (ready, receiver) = mpsc::sync_channel(1);
    if !ask::stop_requested() && key.runner.stdin && runners::kind(&key.runner) == Ok("codex") {
        let _ = actor().send(Work::Warm(key, access, Some(Warmup::new(ready))));
    } else {
        let _ = ready.send(Err("Codex is not available for warming.".into()));
    }
    receiver
}
pub fn recording(active: bool) {
    if !ask::stop_requested() {
        let _ = actor().send(Work::Recording(active));
    }
}
pub fn reset(chat: &str) {
    if let Some(actor) = ACTOR.get() {
        let _ = actor.send(Work::Reset(chat.into()));
    }
}
/// Release the idle transport after any current answer has completed.
pub fn release() {
    if let Some(actor) = ACTOR.get() {
        let _ = actor.send(Work::Release);
    }
}
pub(super) fn close() {
    if let Some(actor) = ACTOR.get() {
        let _ = actor.send(Work::Close);
    }
}
pub(super) fn closed() -> bool {
    CLOSED.load(Ordering::SeqCst)
}

/// Stands in for the helper, so a test can drive the real Ask path with no helper installed.
/// Debug builds and tests only: a release build does not contain it.
#[cfg(debug_assertions)]
pub static STAND_IN: Mutex<Option<StandIn>> = Mutex::new(None);
#[cfg(debug_assertions)]
pub type StandIn = fn(&Runner, &str, &dyn Fn(AskProgress)) -> Result<String, String>;

/// Blocking on an Ask worker, never the UI thread. Cancellation also stops an in-flight transport.
pub fn run(
    runner: &Runner,
    prompt: std::sync::Arc<Prompt>,
    chat: &str,
    progress: impl Fn(AskProgress),
) -> Result<String, String> {
    let (key, access) = SessionKey::for_chat(runner.clone(), chat.into(), prompt.stable_hash());
    run_with_key(key, access, prompt, progress)
}

/// Runs an Ask turn under an explicit isolation key and filesystem access boundary.
pub fn run_with_key(
    key: SessionKey,
    access: RunnerAccess,
    prompt: std::sync::Arc<Prompt>,
    progress: impl Fn(AskProgress),
) -> Result<String, String> {
    let target = Answerer::runner(&key.runner);
    #[cfg(debug_assertions)]
    if let Some(stand_in) = *STAND_IN.lock().unwrap() {
        progress(AskProgress::Started {
            runner: key.runner.name.clone(),
        });
        return stand_in(&key.runner, &prompt.full_for(Some(&target)), &progress);
    }
    let _activity = crate::updates::activity(crate::updates::ActivityKind::Ask)
        .map_err(|_| "An update is being installed. Try again after restart.")?;
    if !key.runner.stdin || !matches!(runners::kind(&key.runner)?, "claude" | "codex") {
        let scoped = match &access {
            RunnerAccess::AllMeetings => None,
            RunnerAccess::Scoped(transcripts) => Some(ScopedView::materialize(transcripts)?),
        };
        let state = super::state_dir();
        let dir = scoped.as_ref().map_or(state.as_path(), ScopedView::path);
        return super::run_runner(&key.runner, prompt.full_for(Some(&target)), dir, progress);
    }
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    if let Some(event) = starting(&key.runner) {
        progress(event);
    }
    let (tx, rx) = mpsc::sync_channel(8);
    actor()
        .send(Work::Ask {
            key,
            access,
            prompt,
            cancel: cancel.clone(),
            reply: tx,
        })
        .map_err(|_| "The agent session stopped. Restart Sidenote and try again.")?;
    let began = Instant::now();
    loop {
        if ask::stop_requested() || ask::cancel_requested() {
            cancel.store(true, Ordering::SeqCst);
            return Err(ask::STOPPED.into());
        }
        if began.elapsed() >= IDLE {
            cancel.store(true, Ordering::SeqCst);
            return Err("The agent exceeded its time limit.".into());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Reply::Progress(event)) => progress(event),
            Ok(Reply::Result(result)) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err("The agent session closed. Try again.".into()),
        }
    }
}

struct Lifetime {
    recording: bool,
    ended: Option<Instant>,
    activity: Instant,
}
impl Lifetime {
    fn expired(&self, now: Instant) -> bool {
        now.duration_since(self.activity) >= if self.recording { MEETING_IDLE } else { IDLE }
            || (!self.recording
                && self
                    .ended
                    .is_some_and(|end| now.duration_since(end) >= IDLE))
    }
    fn recording(&mut self, recording: bool, now: Instant) {
        if self.recording && !recording {
            self.ended = Some(now);
        }
        if recording {
            self.ended = None;
        }
        self.recording = recording;
    }
}

struct Carried {
    stable_hash: String,
    live_notes: Option<String>,
    live_transcript: Option<String>,
    history_count: usize,
    history_hash: String,
}
impl Carried {
    fn after(prompt: &Prompt, answer: &str) -> Self {
        Self {
            stable_hash: prompt.stable_hash(),
            live_notes: prompt.live_notes.clone(),
            live_transcript: prompt.live_transcript.clone(),
            history_count: prompt.history_len() + 1,
            history_hash: prompt.carried_hash(answer),
        }
    }
}
struct TurnPlan {
    text: String,
    fresh_session: bool,
}
fn plan_turn(session: &Session, prompt: &Prompt, target: &Answerer) -> TurnPlan {
    let full = || prompt.full_for(Some(target));
    let Some(carried) = &session.carried else {
        return TurnPlan {
            text: full(),
            fresh_session: false,
        };
    };
    let prefix = prompt.history_len() >= carried.history_count
        && prompt.history_hash(carried.history_count) == carried.history_hash;
    let (mut text, mut fresh_session) = if !prefix || carried.live_notes != prompt.live_notes {
        (full(), true)
    } else if carried.stable_hash != prompt.stable_hash() {
        (full(), false)
    } else {
        (
            prompt.followup(
                carried.history_count,
                &carried.live_notes,
                &carried.live_transcript,
                Some(target),
            ),
            false,
        )
    };
    let sent = session.sent_chars.saturating_add(text.chars().count());
    if !fresh_session && sent > PROMPT_SESSION_CAP {
        let whole = full();
        if sent > whole.chars().count().saturating_mul(2) {
            text = whole;
            fresh_session = true;
        }
    }
    TurnPlan {
        text,
        fresh_session,
    }
}

fn retry_dead_session(
    session: &Session,
    error: &str,
    reused: bool,
    fresh_session: bool,
    streamed: bool,
    cancel: &AtomicBool,
) -> bool {
    reused
        && !fresh_session
        && !streamed
        && error != ask::STOPPED
        && !cancel.load(Ordering::SeqCst)
        && !ask::stop_requested()
        && session.closed.get()
}

fn serve(rx: Receiver<Work>) {
    serve_with(rx, Session::start);
}

fn can_reuse(
    desired: &Desired,
    session: Option<&Session>,
    key: &SessionKey,
    access: &RunnerAccess,
) -> bool {
    if desired.access != *access {
        return false;
    }
    if desired.key == *key {
        return true;
    }
    desired.key.context_revision.is_empty()
        && session.is_some_and(|s| s.carried.is_none())
        && desired.key.same_slot(key)
}

fn serve_with(
    rx: Receiver<Work>,
    mut start: impl FnMut(&SessionKey, &RunnerAccess, &AtomicBool) -> Result<Session, String>,
) {
    let mut lifetime = Lifetime {
        recording: false,
        ended: None,
        activity: Instant::now(),
    };
    let mut desired: Option<Desired> = None;
    let mut session: Option<Session> = None;
    let mut retry_at = Instant::now();
    while !ask::stop_requested() {
        let work = rx.recv_timeout(Duration::from_secs(1));
        match work {
            Ok(Work::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(Work::Release) => {
                session = None;
                desired = None;
            }
            Ok(Work::Recording(active)) => {
                if active != lifetime.recording {
                    session = None;
                    desired = None;
                }
                lifetime.recording(active, Instant::now());
                continue;
            }
            Ok(Work::Reset(chat)) => {
                if desired.as_ref().is_some_and(|d| d.key.thread_id == chat) {
                    session = None;
                    lifetime.activity = Instant::now();
                    retry_at = Instant::now();
                }
            }
            Ok(Work::Warm(key, access, ready)) => {
                lifetime.activity = Instant::now();
                let keep_existing = key.context_revision.is_empty()
                    && desired
                        .as_ref()
                        .is_some_and(|d| d.access == access && d.key.same_slot(&key));
                if !keep_existing {
                    if desired
                        .as_ref()
                        .is_none_or(|d| d.key != key || d.access != access)
                    {
                        session = None;
                        retry_at = Instant::now();
                    }
                    desired = Some(Desired {
                        key: key.clone(),
                        access: access.clone(),
                    });
                }
                if let Some(warmup) = ready {
                    let cancel = AtomicBool::new(false);
                    let result = (|| {
                        if session.as_mut().is_none_or(|s| !s.alive()) {
                            let active = desired.as_ref().unwrap();
                            session = Some(start(&active.key, &active.access, &cancel)?);
                        }
                        session.as_mut().unwrap().prime(&key.runner, &cancel)
                    })();
                    if result.is_err() {
                        session = None;
                        desired = None;
                    }
                    lifetime.activity = Instant::now();
                    let _ = warmup.ready.send(result);
                }
            }
            Ok(Work::Ask {
                key,
                access,
                prompt,
                cancel,
                reply,
            }) => {
                if cancel.load(Ordering::SeqCst) {
                    continue;
                }
                lifetime.activity = Instant::now();
                if desired
                    .as_ref()
                    .is_none_or(|d| !can_reuse(d, session.as_ref(), &key, &access))
                {
                    session = None;
                }
                desired = Some(Desired {
                    key: key.clone(),
                    access: access.clone(),
                });
                let result = (|| {
                    let target = Answerer::runner(&key.runner);
                    let reused = session.as_mut().is_some_and(|s| s.alive());
                    if !reused {
                        session = Some(start(&key, &access, &cancel)?);
                    }
                    let plan = if reused {
                        plan_turn(session.as_ref().unwrap(), &prompt, &target)
                    } else {
                        TurnPlan {
                            text: prompt.full_for(Some(&target)),
                            fresh_session: false,
                        }
                    };
                    if plan.fresh_session {
                        session = None;
                        session = Some(start(&key, &access, &cancel)?);
                    }
                    let streamed = Cell::new(false);
                    let progress = |event| {
                        if matches!(&event, AskProgress::Text { text } if !text.is_empty()) {
                            streamed.set(true);
                        }
                        let _ = reply.send(Reply::Progress(event));
                    };
                    let first =
                        session
                            .as_mut()
                            .unwrap()
                            .turn(&key.runner, plan.text, &cancel, &progress);
                    match first {
                        Err(error)
                            if session.as_ref().is_some_and(|session| {
                                retry_dead_session(
                                    session,
                                    &error,
                                    reused,
                                    plan.fresh_session,
                                    streamed.get(),
                                    &cancel,
                                )
                            }) =>
                        {
                            session = None;
                            session = Some(start(&key, &access, &cancel)?);
                            session.as_mut().unwrap().turn(
                                &key.runner,
                                prompt.full_for(Some(&target)),
                                &cancel,
                                &progress,
                            )
                        }
                        result => result,
                    }
                })();
                if let Ok(answer) = &result
                    && let Some(session) = session.as_mut()
                {
                    session.carried = Some(Carried::after(&prompt, answer));
                }
                if result.is_err() {
                    session = None;
                    retry_at = Instant::now() + Duration::from_secs(5);
                }
                lifetime.activity = Instant::now();
                let _ = reply.send(Reply::Result(result));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if lifetime.expired(Instant::now()) {
            session = None;
            desired = None;
            lifetime.ended = None;
        }
        if session.as_mut().is_some_and(|s| !s.alive()) {
            session = None;
        }
        if session.is_none()
            && Instant::now() >= retry_at
            && let Some(desired) = &desired
        {
            match start(&desired.key, &desired.access, &AtomicBool::new(false)) {
                Ok(warm) => session = Some(warm),
                Err(_) => retry_at = Instant::now() + Duration::from_secs(5),
            }
        }
    }
    drop(session);
}

enum Stream {
    Event(Value, usize),
    Failed,
    Closed,
}
struct Session {
    child: Child,
    job: Option<crate::platform::ProcessJob>,
    input: Option<SyncSender<Vec<u8>>>,
    events: Option<Receiver<Stream>>,
    threads: Vec<JoinHandle<()>>,
    kind: String,
    thread_id: Option<String>,
    next_id: u64,
    answered: bool,
    sent_chars: usize,
    carried: Option<Carried>,
    /// Its pipes closed. The process itself may still count as running for a moment after that.
    closed: Cell<bool>,
    /// The model the agent reported when it opened the conversation, if it did.
    model: Option<String>,
    _scoped_view: Option<ScopedView>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.events.take();
        self.input.take();
        self.job.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
impl Session {
    fn start(key: &SessionKey, access: &RunnerAccess, cancel: &AtomicBool) -> Result<Self, String> {
        runners::validate(&key.runner)?;
        #[cfg(target_os = "linux")]
        if cfg!(target_os = "linux") {
            return Err(runners::NETWORK_UNAVAILABLE.into());
        }
        let kind = runners::kind(&key.runner)?;
        let mut command = Command::new(runners::executable(&key.runner)?);
        let (root, scoped_view) = match access {
            RunnerAccess::AllMeetings => {
                let root = super::state_dir();
                std::fs::create_dir_all(&root)
                    .map_err(|_| "Could not open the app data folder.")?;
                (root, None)
            }
            RunnerAccess::Scoped(transcripts) => {
                let view = ScopedView::materialize(transcripts)?;
                (view.path().to_path_buf(), Some(view))
            }
        };
        if kind == "claude" {
            let mut args = key.runner.args.iter();
            while let Some(arg) = args.next() {
                if scoped_view.is_some() && arg == "--add-dir" {
                    let _ = args.next();
                    continue;
                }
                command.arg(arg.replace("{model}", key.runner.model.as_deref().unwrap_or("")));
            }
            if key.runner.tools
                && let Some(view) = &scoped_view
                && view.has_files()
            {
                command.args(["--add-dir", &view.path().to_string_lossy()]);
            }
            command.args(["--input-format", "stream-json"]);
        } else {
            command.args(["app-server", "--stdio"]);
        }
        command.current_dir(&root);
        let mut session = Self::spawn(command, kind)?;
        session._scoped_view = scoped_view;
        session.initialize(&key.runner, &root, cancel)?;
        Ok(session)
    }
    fn spawn(mut command: Command, kind: &str) -> Result<Self, String> {
        crate::platform::contain_command(&mut command).map_err(|error| error.to_string())?;
        let mut child = command
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "Could not start the agent session.")?;
        let job = match crate::platform::ProcessJob::attach(&child) {
            Ok(job) => job,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Could not contain the agent session.".into());
            }
        };
        let stdout = child.stdout.take().ok_or("Could not open agent output.")?;
        let stderr = child.stderr.take().ok_or("Could not open agent status.")?;
        Self::from_child(child, Some(job), stdout, stderr, kind)
    }
    fn from_child(
        mut child: Child,
        job: Option<crate::platform::ProcessJob>,
        output: impl Read + Send + 'static,
        mut status: impl Read + Send + 'static,
        kind: &str,
    ) -> Result<Self, String> {
        let mut stdin = child.stdin.take().ok_or("Could not open agent input.")?;
        let (events_tx, events) = mpsc::sync_channel(16);
        let (input, input_rx) = mpsc::sync_channel::<Vec<u8>>(1);
        let writer_tx = events_tx.clone();
        let writer = thread::spawn(move || {
            for bytes in input_rx {
                if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
                    let _ = writer_tx.send(Stream::Failed);
                    break;
                }
            }
        });
        let reader = thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut bytes = Vec::new();
                match reader
                    .by_ref()
                    .take((CAP + 1) as u64)
                    .read_until(b'\n', &mut bytes)
                {
                    Ok(0) => break,
                    Ok(_) if bytes.len() <= CAP => {
                        let event = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                        if events_tx.send(Stream::Event(event, bytes.len())).is_err() {
                            return;
                        }
                    }
                    _ => {
                        let _ = events_tx.send(Stream::Failed);
                        return;
                    }
                }
            }
            let _ = events_tx.send(Stream::Closed);
        });
        let errors = thread::spawn(move || {
            let _ = std::io::copy(&mut status, &mut std::io::sink());
        });
        Ok(Self {
            child,
            job,
            input: Some(input),
            events: Some(events),
            threads: vec![writer, reader, errors],
            kind: kind.into(),
            thread_id: None,
            next_id: 0,
            answered: false,
            sent_chars: 0,
            carried: None,
            closed: Cell::new(false),
            model: None,
            _scoped_view: None,
        })
    }
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    fn send(&self, event: Value) -> Result<(), String> {
        let mut bytes =
            serde_json::to_vec(&event).map_err(|_| "Could not prepare the agent question.")?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err("The meeting is too large for this question.".into());
        }
        bytes.push(b'\n');
        self.input
            .as_ref()
            .ok_or("Agent input closed.")?
            .send(bytes)
            .map_err(|_| {
                self.closed.set(true);
                "The agent session closed. Try again.".into()
            })
    }
    fn event(
        &self,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<Option<(Value, usize)>, String> {
        if ask::stop_requested() || cancel.load(Ordering::SeqCst) {
            return Err(ask::STOPPED.into());
        }
        if Instant::now() >= deadline {
            return Err("The agent session timed out. Try again.".into());
        }
        match self
            .events
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_millis(100))
        {
            Ok(Stream::Event(event, bytes)) => Ok(Some((event, bytes))),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            _ => {
                self.closed.set(true);
                Err("The agent session closed. Check its sign-in and try again.".into())
            }
        }
    }
    fn rpc(&mut self, method: &str, params: Value, cancel: &AtomicBool) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let request_id = id.to_string();
        if self.kind == "claude" {
            self.send(
                json!({"type":"control_request", "request_id":id.to_string(), "request":params}),
            )?;
        } else {
            self.send(json!({"id":id, "method":method, "params":params}))?;
        }
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut bytes = 0;
        loop {
            let Some((event, size)) = self.event(deadline, cancel)? else {
                continue;
            };
            bytes += size;
            if bytes > CAP {
                return Err("The agent exceeded its output limit.".into());
            }
            if self.kind == "claude" {
                if event["type"] == "control_response"
                    && event["response"]["request_id"].as_str() == Some(request_id.as_str())
                {
                    if event["response"]["subtype"] == "error" {
                        return Err("The agent could not initialize this session.".into());
                    }
                    return Ok(event["response"]["response"].clone());
                }
            } else if event["id"] == id {
                if event.get("error").is_some() {
                    return Err("The agent rejected this session request. Check the chosen model and sign-in.".into());
                }
                return Ok(event["result"].clone());
            } else {
                self.decline_request(&event)?;
            }
        }
    }
    fn initialize(
        &mut self,
        runner: &Runner,
        cwd: &Path,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if self.kind == "claude" {
            let response = self.rpc("initialize", json!({"subtype":"initialize"}), cancel)?;
            if let Some(models) = response["models"].as_array() {
                remember_models("claude", models);
            }
        } else {
            self.rpc("initialize", json!({"clientInfo":{"name":"sidenote","version":env!("CARGO_PKG_VERSION")}, "capabilities":{"experimentalApi":true}}), cancel)?;
            self.send(json!({"method":"initialized","params":{}}))?;
            let mut cursor = Value::Null;
            let mut models = Vec::new();
            for _ in 0..8 {
                let response =
                    self.rpc("model/list", json!({"limit":100,"cursor":cursor}), cancel)?;
                if let Some(page) = response["data"].as_array() {
                    models.extend(page.iter().cloned());
                }
                cursor = response["nextCursor"].clone();
                if cursor.is_null() {
                    break;
                }
            }
            remember_models("codex", &models);
            let response = self.rpc("thread/start", json!({"cwd":cwd,"model":runner.model,"ephemeral":true,"sandbox":"read-only","approvalPolicy":"never"}), cancel)?;
            self.thread_id = response["thread"]["id"].as_str().map(str::to_owned);
            self.model = response["model"].as_str().and_then(runners::reported_model);
            if self.thread_id.is_none() {
                return Err("The agent did not open a conversation.".into());
            }
        }
        Ok(())
    }
    fn decline_request(&self, event: &Value) -> Result<(), String> {
        if self.kind == "codex" && event.get("id").is_some() && event.get("method").is_some() {
            self.send(json!({"id":event["id"],"error":{"code":-32601,"message":"Ask does not approve interactive requests."}}))?;
        }
        Ok(())
    }
    fn turn(
        &mut self,
        runner: &Runner,
        prompt: String,
        cancel: &AtomicBool,
        progress: &impl Fn(AskProgress),
    ) -> Result<String, String> {
        self.turn_until(runner, prompt, cancel, progress, Instant::now() + IDLE)
    }
    fn prime(&mut self, runner: &Runner, cancel: &AtomicBool) -> Result<(), String> {
        if !self.answered {
            self.turn_until(
                runner,
                WARMUP.into(),
                cancel,
                &|_| {},
                Instant::now() + Duration::from_secs(30),
            )?;
        }
        Ok(())
    }
    fn turn_until(
        &mut self,
        runner: &Runner,
        prompt: String,
        cancel: &AtomicBool,
        progress: &impl Fn(AskProgress),
        deadline: Instant,
    ) -> Result<String, String> {
        let prompt_chars = prompt.chars().count();
        progress(AskProgress::Started {
            runner: runner.name.clone(),
        });
        if let Some(model) = self.model.clone() {
            progress(AskProgress::Model { model });
        }
        let mut turn_request = None;
        if self.kind == "claude" {
            self.send(json!({"type":"user","message":{"role":"user","content":prompt}}))?;
        } else {
            let effort = runner
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("model_reasoning_effort="))
                .unwrap_or("medium");
            self.next_id += 1;
            turn_request = Some(self.next_id);
            self.send(json!({"id":self.next_id,"method":"turn/start","params":{"threadId":self.thread_id,"effort":effort,"input":[{"type":"text","text":prompt}]}}))?;
        }
        let mut output = Output::default();
        let mut bytes = 0;
        let mut text_item = None;
        loop {
            let Some((event, size)) = self.event(deadline, cancel)? else {
                continue;
            };
            bytes += size;
            if bytes > CAP {
                return Err("The agent exceeded its output limit.".into());
            }
            if self.kind == "claude" {
                output.line(&event.to_string(), "claude", true, progress);
                if event["type"] == "result" {
                    if output.failed {
                        return Err("The agent could not answer. Check the selected model and sign-in, then try again.".into());
                    }
                    break;
                }
            } else {
                if event.get("id").and_then(Value::as_u64) == turn_request
                    && event.get("error").is_some()
                {
                    return Err("The agent rejected this question. Check the selected model and thinking level.".into());
                }
                self.decline_request(&event)?;
                let params = &event["params"];
                match event["method"].as_str() {
                    Some("item/agentMessage/delta") => {
                        if let Some(text) = params["delta"].as_str() {
                            if text_item.as_ref() != Some(&params["itemId"]) {
                                output.final_text.clear();
                                text_item = Some(params["itemId"].clone());
                            }
                            output.final_text.push_str(text);
                            progress(AskProgress::Text {
                                text: output.final_text.clone(),
                            });
                        }
                    }
                    Some("item/completed") => {
                        let item = &params["item"];
                        if item["type"] == "agentMessage"
                            && let Some(text) = item["text"].as_str()
                        {
                            output.final_text = text.into();
                            progress(AskProgress::Text { text: text.into() });
                        }
                    }
                    Some("turn/completed") => {
                        if params["turn"]["status"] != "completed" {
                            return Err("The agent could not finish the answer. Try again.".into());
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
        if output.final_text.trim().is_empty() {
            return Err("The agent returned no answer. Try again.".into());
        }
        self.answered = true;
        self.sent_chars = self.sent_chars.saturating_add(prompt_chars);
        Ok(output.final_text.trim().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static WARMING_TEST_LOCK: Mutex<()> = Mutex::new(());
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_persistent_sessions_refuse_agents_before_executable_lookup() {
        let configured: Vec<Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        for runner in configured {
            let (key, access) = SessionKey::for_chat(runner, "synthetic".into(), "rev-1".into());
            assert_eq!(
                Session::start(&key, &access, &AtomicBool::new(false))
                    .err()
                    .unwrap(),
                runners::NETWORK_UNAVAILABLE
            );
        }
    }
    #[test]
    fn queued_warmup_reports_starting_for_codex_and_releases_on_drop() {
        let _warm_lock = WARMING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let runners: Vec<Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        let codex = runners
            .iter()
            .find(|r| runners::kind(r) == Ok("codex"))
            .unwrap();
        let claude = runners
            .iter()
            .find(|r| runners::kind(r) == Ok("claude"))
            .unwrap();
        let (ready, _) = mpsc::sync_channel(1);
        assert!(starting(codex).is_none());
        let warmup = Warmup::new(ready);
        assert_eq!(starting(codex), Some(AskProgress::StartingCodex));
        assert!(starting(claude).is_none());
        drop(warmup);
        assert!(starting(codex).is_none());
    }
    #[test]
    fn warm_lifetime_covers_recording_and_expires_at_either_ten_minute_limit() {
        let now = Instant::now();
        let mut lifetime = Lifetime {
            recording: false,
            ended: None,
            activity: now,
        };
        assert!(!lifetime.expired(now + IDLE - Duration::from_millis(1)));
        assert!(lifetime.expired(now + IDLE));
        lifetime.recording(true, now);
        assert!(!lifetime.expired(now + MEETING_IDLE - Duration::from_millis(1)));
        assert!(lifetime.expired(now + MEETING_IDLE));
        assert!(lifetime.expired(now + IDLE * 3));
        lifetime.activity = now + IDLE * 3;
        assert!(!lifetime.expired(now + IDLE * 3));
        lifetime.recording(false, now + IDLE * 3);
        lifetime.activity = now + IDLE * 3;
        assert!(!lifetime.expired(now + IDLE * 4 - Duration::from_millis(1)));
        lifetime.activity = now + IDLE * 4;
        assert!(lifetime.expired(now + IDLE * 4));
    }
    #[test]
    fn a_different_chat_or_model_cannot_inherit_a_warm_conversation() {
        let runner: Runner =
            serde_json::from_str::<Vec<Runner>>(include_str!("../../default-runners.json"))
                .unwrap()
                .remove(0);
        let a = SessionKey {
            workspace_id: PERSONAL_WORKSPACE_ID.to_string(),
            thread_id: "meeting-one".into(),
            scope_hash: AskScope::Meeting("meeting-one".into()).hash(),
            runner: runner.clone(),
            context_revision: "rev-1".into(),
        };
        let b = SessionKey {
            thread_id: "meeting-two".into(),
            ..a.clone()
        };
        assert!(a != b);
        let mut c = a.clone();
        c.runner.model = Some("other-model".into());
        assert!(a != c);
        let mut d = a.clone();
        d.workspace_id = "other-workspace".into();
        assert!(a != d);
        let mut e = a.clone();
        e.scope_hash = AskScope::Project("p1".into()).hash();
        assert!(a != e);
        let mut f = a.clone();
        f.context_revision = "rev-2".into();
        assert!(a != f);
    }
    #[test]
    fn streaming_session_reuses_one_process_then_recovers_from_death_and_cancels() {
        if std::env::var_os("SIDENOTE_ASK_PROTOCOL_FIXTURE").is_some() {
            agent_fixture();
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let fixture = |kind| {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "core::ask_session::tests::streaming_session_reuses_one_process_then_recovers_from_death_and_cancels",
                ])
                .current_dir(root.path())
                .env_clear()
                .env("SIDENOTE_DATA_DIR", root.path())
                .env("SIDENOTE_ASK_PROTOCOL_FIXTURE", "1")
                .creation_flags(0x08000000)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // Libtest writes to stdout, even when the fixture owns the protocol.
            let output = child.stderr.take().unwrap();
            let status = child.stdout.take().unwrap();
            Session::from_child(child, None, output, status, kind).unwrap()
        };
        for kind in ["claude", "codex"] {
            let runner =
                serde_json::from_str::<Vec<Runner>>(include_str!("../../default-runners.json"))
                    .unwrap()
                    .into_iter()
                    .find(|r| runners::kind(r) == Ok(kind))
                    .unwrap();
            let cancel = AtomicBool::new(false);
            let mut session = fixture(kind);
            session.initialize(&runner, root.path(), &cancel).unwrap();
            assert!(!session.answered);
            let pid = session.child.id();
            let events = std::cell::RefCell::new(Vec::new());
            let first = session
                .turn(&runner, "first".into(), &cancel, &|e| {
                    events.borrow_mut().push(e)
                })
                .unwrap();
            assert_eq!(first, "answer 1");
            assert_eq!(
                session
                    .turn(&runner, "second".into(), &cancel, &|_| {})
                    .unwrap(),
                "answer 2"
            );
            assert_eq!(session.child.id(), pid);
            let last_request = session.next_id;
            session.prime(&runner, &cancel).unwrap();
            assert_eq!(
                session.next_id, last_request,
                "An answered session was primed twice"
            );
            assert!(
                events
                    .borrow()
                    .iter()
                    .any(|e| matches!(e,AskProgress::Text {text} if text=="answer "))
            );
            // Each transport reports the model the agent named, and only that.
            let reported: Vec<_> = events
                .borrow()
                .iter()
                .filter_map(|e| match e {
                    AskProgress::Model { model } => Some(model.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(reported, [format!("fixture-{kind}-model")]);
            assert!(
                session
                    .turn(&runner, "die".into(), &cancel, &|_| {})
                    .is_err()
            );
            drop(session);
            let mut restarted = fixture(kind);
            restarted.initialize(&runner, root.path(), &cancel).unwrap();
            assert_eq!(
                restarted
                    .turn(&runner, "new".into(), &cancel, &|_| {})
                    .unwrap(),
                "answer 1"
            );
            let cancelled = AtomicBool::new(true);
            assert_eq!(
                restarted
                    .turn(&runner, "cancel".into(), &cancelled, &|_| {})
                    .unwrap_err(),
                ask::STOPPED
            );
            if kind == "codex" {
                let mut warming = fixture(kind);
                warming.initialize(&runner, root.path(), &cancel).unwrap();
                warming.prime(&runner, &cancel).unwrap();
                assert!(warming.answered);
                let last_request = warming.next_id;
                warming.prime(&runner, &cancel).unwrap();
                assert_eq!(warming.next_id, last_request);
                assert_eq!(
                    warming
                        .turn(&runner, "after warm-up".into(), &cancel, &|_| {})
                        .unwrap(),
                    "answer 2"
                );
            }
        }
    }

    fn protocol_session(root: &std::path::Path, kind: &str) -> Session {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "core::ask_session::tests::streaming_session_reuses_one_process_then_recovers_from_death_and_cancels",
            ])
            .current_dir(root)
            .env_clear()
            .env("SIDENOTE_DATA_DIR", root)
            .env("SIDENOTE_ASK_PROTOCOL_FIXTURE", "1")
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.stderr.take().unwrap();
        let status = child.stdout.take().unwrap();
        Session::from_child(child, None, output, status, kind).unwrap()
    }

    fn fixture_runner(kind: &str) -> Runner {
        serde_json::from_str::<Vec<Runner>>(include_str!("../../default-runners.json"))
            .unwrap()
            .into_iter()
            .find(|r| runners::kind(r) == Ok(kind))
            .unwrap()
    }

    fn message(role: &str, text: &str) -> super::super::Message {
        super::super::Message {
            role: role.into(),
            text: text.into(),
            ..Default::default()
        }
    }

    fn prompt_for(stable: &str, history: &[super::super::Message], transcript: &str) -> Prompt {
        let mut prompt = Prompt::new(stable.into(), history);
        prompt.live_transcript = Some(transcript.into());
        prompt
    }

    #[test]
    fn followup_turns_send_only_added_messages_and_live_lines() {
        let root = tempfile::tempdir().unwrap();
        for kind in ["claude", "codex"] {
            let runner = fixture_runner(kind);
            let target = Answerer::runner(&runner);
            let cancel = AtomicBool::new(false);
            let mut session = protocol_session(root.path(), kind);
            session.initialize(&runner, root.path(), &cancel).unwrap();
            let stable = "rules\n\n<summary>summary one</summary>\n\n<transcript>stable transcript</transcript>\n\nConversation so far (answer the last message from Me):\n\n";
            let first_history = [message("user", "What happened?")];
            let first_prompt = prompt_for(stable, &first_history, "[00:01] first line\n");
            let first = session
                .turn(
                    &runner,
                    first_prompt.full_for(Some(&target)),
                    &cancel,
                    &|_| {},
                )
                .unwrap();
            assert_eq!(first, "answer 1");
            session.carried = Some(Carried::after(&first_prompt, &first));

            let second_history = [
                message("user", "What happened?"),
                message("assistant", "answer 1"),
                message("user", "What next?"),
            ];
            let second_prompt = prompt_for(stable, &second_history, "[00:01] first line\n");
            let plan = plan_turn(&session, &second_prompt, &target);
            assert!(!plan.fresh_session);
            assert_eq!(plan.text, "Me: What next?\n\nYou:");
            assert!(!plan.text.contains("stable transcript"));
            assert!(!plan.text.contains("What happened?"));
            let second = session
                .turn(&runner, plan.text.clone(), &cancel, &|_| {})
                .unwrap();
            assert_eq!(second, "answer 2");
            assert_eq!(
                std::fs::read_to_string(root.path().join("prompt-2.txt")).unwrap(),
                plan.text
            );
            session.carried = Some(Carried::after(&second_prompt, &second));

            let third_history = [
                message("user", "What happened?"),
                message("assistant", "answer 1"),
                message("user", "What next?"),
                message("assistant", "answer 2"),
                message("user", "Anything new?"),
            ];
            let third_prompt = prompt_for(
                stable,
                &third_history,
                "[00:01] first line\n[00:02] added line\n",
            );
            let plan = plan_turn(&session, &third_prompt, &target);
            assert!(!plan.fresh_session);
            assert!(plan.text.contains("The live transcript adds these lines:"));
            assert!(plan.text.contains("[00:02] added line"));
            assert!(!plan.text.contains("[00:01] first line"));
            assert!(!plan.text.contains("stable transcript"));
        }
    }

    #[test]
    fn followup_sends_its_own_matching_lines_without_the_stable_prompt() {
        let root = tempfile::tempdir().unwrap();
        let runner = fixture_runner("claude");
        let target = Answerer::runner(&runner);
        let stable = "rules\n\n<meetings>\n=== Meeting 1-1 ===\n</meetings>\n\nConversation:\n\n";
        let mut first = Prompt::new(stable.into(), &[message("user", "one")]);
        first.matching_lines = Some("first lines".into());
        let mut session = protocol_session(root.path(), "claude");
        session.carried = Some(Carried::after(&first, "answer one"));
        let history = [
            message("user", "one"),
            message("assistant", "answer one"),
            message("user", "two"),
        ];
        let mut second = Prompt::new(stable.into(), &history);
        second.matching_lines = Some("second lines".into());
        assert_eq!(first.stable_hash(), second.stable_hash());
        let plan = plan_turn(&session, &second, &target);
        assert!(!plan.fresh_session);
        assert_eq!(
            plan.text,
            "Me: two\n\n<matching_lines>\nsecond lines\n</matching_lines>\n\nYou:"
        );
        second.matching_lines = None;
        let plan = plan_turn(&session, &second, &target);
        assert!(!plan.fresh_session);
        assert_eq!(plan.text, "Me: two\n\nYou:");
    }

    #[test]
    fn followup_plan_covers_elsewhere_answers_stable_changes_deletion_and_cap() {
        let runner = fixture_runner("claude");
        let target = Answerer::runner(&runner);
        let base = [
            message("user", "one"),
            message("assistant", "answer one"),
            message("user", "two"),
        ];
        let stable = "rules\n\n<summary>one</summary>\n\nConversation:\n\n";
        let prompt = Prompt::new(stable.into(), &base);
        let mut session = Session {
            child: Command::new(if cfg!(windows) { "cmd" } else { "sh" })
                .spawn()
                .unwrap(),
            job: None,
            input: None,
            events: None,
            threads: Vec::new(),
            kind: "claude".into(),
            thread_id: None,
            next_id: 0,
            answered: true,
            sent_chars: 0,
            carried: Some(Carried::after(&prompt, "answer two")),
            closed: Cell::new(false),
            model: None,
            _scoped_view: None,
        };
        let elsewhere = [
            message("user", "one"),
            message("assistant", "answer one"),
            message("user", "two"),
            message("assistant", "answer two"),
            message("user", "asked elsewhere"),
            super::super::Message {
                runner: Some("OpenCode".into()),
                ..message("assistant", "answered elsewhere")
            },
            message("user", "back here"),
        ];
        let followup = Prompt::new(stable.into(), &elsewhere);
        let plan = plan_turn(&session, &followup, &target);
        assert!(!plan.fresh_session);
        let mut with_notes = Prompt::new(stable.into(), &elsewhere);
        with_notes.live_notes = Some("Northwind draft".into());
        assert!(plan_turn(&session, &with_notes, &target).fresh_session);
        assert!(plan.text.contains("asked elsewhere"));
        assert!(plan.text.contains("OpenCode: answered elsewhere"));
        assert!(plan.text.contains("back here"));
        assert!(!plan.text.contains("answer one"));

        let changed = Prompt::new(
            "rules\n\n<summary>two</summary>\n\nConversation:\n\n".into(),
            &elsewhere,
        );
        let plan = plan_turn(&session, &changed, &target);
        assert!(!plan.fresh_session);
        assert!(plan.text.contains("<summary>two</summary>"));
        let deleted = Prompt::new(stable.into(), &[message("user", "a new thread")]);
        assert!(plan_turn(&session, &deleted, &target).fresh_session);
        session.sent_chars = PROMPT_SESSION_CAP;
        assert!(plan_turn(&session, &followup, &target).fresh_session);

        let large = "x".repeat(PROMPT_SESSION_CAP + 1);
        session.carried = Some(Carried::after(
            &Prompt::new(large.clone(), &base),
            "answer two",
        ));
        session.sent_chars = large.len();
        let plan = plan_turn(&session, &Prompt::new(large, &elsewhere), &target);
        assert!(!plan.fresh_session, "a long meeting keeps its session");
        assert!(plan.text.len() < 1_000);

        session.carried = Some(Carried::after(&prompt, "answer two"));
        session.sent_chars = 0;
        let mut many = elsewhere[..4].to_vec();
        many.extend((0..20).map(|_| message("user", &"y".repeat(4_000))));
        let plan = plan_turn(&session, &Prompt::new(stable.into(), &many), &target);
        assert!(!plan.fresh_session);
        assert!(
            plan.text
                .contains("(8 earlier messages left out for size.)")
        );
    }

    #[test]
    fn a_reused_dead_process_can_retry_once_but_cancellation_never_retries() {
        let root = tempfile::tempdir().unwrap();
        let runner = fixture_runner("claude");
        let cancel = AtomicBool::new(false);
        let mut session = protocol_session(root.path(), "claude");
        session.initialize(&runner, root.path(), &cancel).unwrap();
        session
            .turn(&runner, "first".into(), &cancel, &|_| {})
            .unwrap();
        let error = session
            .turn(&runner, "die".into(), &cancel, &|_| {})
            .unwrap_err();
        assert!(retry_dead_session(
            &session, &error, true, false, false, &cancel
        ));
        let cancelled = AtomicBool::new(true);
        assert!(!retry_dead_session(
            &session, &error, true, false, false, &cancelled
        ));
        assert!(!retry_dead_session(
            &session,
            ask::STOPPED,
            true,
            false,
            false,
            &cancel
        ));
    }

    #[test]
    fn canary_scope_switch_must_not_reuse_warm_process_or_leak_tokens() {
        if std::env::var_os("SIDENOTE_ASK_CANARY_FIXTURE").is_some() {
            canary_agent_fixture();
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_path_buf();
        let audit_path = root.path().join("last-audit.txt");
        let audit_env = audit_path.clone();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            serve_with(rx, move |key, access, cancel| {
                let kind = runners::kind(&key.runner)?;
                let (cwd, scoped_view) = match access {
                    RunnerAccess::AllMeetings => (root_path.clone(), None),
                    RunnerAccess::Scoped(transcripts) => {
                        let view = ScopedView::materialize(transcripts)?;
                        (view.path().to_path_buf(), Some(view))
                    }
                };
                let mut child = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "core::ask_session::tests::canary_scope_switch_must_not_reuse_warm_process_or_leak_tokens",
                    ])
                    .current_dir(&cwd)
                    .env_clear()
                    .env("SIDENOTE_DATA_DIR", &root_path)
                    .env("SIDENOTE_ASK_CANARY_AUDIT", &audit_env)
                    .env("SIDENOTE_ASK_CANARY_FIXTURE", "1")
                    .creation_flags(0x08000000)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|_| "fixture spawn failed".to_string())?;
                let output = child.stderr.take().unwrap();
                let status = child.stdout.take().unwrap();
                let mut session = Session::from_child(child, None, output, status, kind)?;
                session._scoped_view = scoped_view;
                session.initialize(&key.runner, &cwd, cancel)?;
                Ok(session)
            });
        });
        let runner = fixture_runner("claude");
        let ask_scoped = |key: SessionKey,
                          access: RunnerAccess,
                          stable: &str,
                          history: &[super::super::Message]|
         -> String {
            let (reply_tx, reply_rx) = mpsc::sync_channel(8);
            tx.send(Work::Ask {
                key,
                access,
                prompt: std::sync::Arc::new(Prompt::new(stable.into(), history)),
                cancel: std::sync::Arc::new(AtomicBool::new(false)),
                reply: reply_tx,
            })
            .unwrap();
            loop {
                match reply_rx.recv().unwrap() {
                    Reply::Progress(_) => {}
                    Reply::Result(res) => return res.unwrap(),
                }
            }
        };
        let key_a = SessionKey {
            workspace_id: PERSONAL_WORKSPACE_ID.to_string(),
            thread_id: super::super::ALL_KEY.into(),
            scope_hash: AskScope::Project("proj-a".into()).hash(),
            runner: runner.clone(),
            context_revision: "rev-a".into(),
        };
        let access_a = RunnerAccess::Scoped(vec![super::super::ask_scope::AuthorizedTranscript {
            meeting_id: "100-1".into(),
            transcript: "DISK_CANARY_SCOPE_A_111".into(),
        }]);
        let history_a = [message("user", "What is in A?")];
        let answer_a = ask_scoped(
            key_a.clone(),
            access_a,
            "Scope A summary CANARY_SCOPE_A_9F1E2D\n\n",
            &history_a,
        );
        assert_eq!(answer_a, "ack-1");
        let audit_a = std::fs::read_to_string(&audit_path).unwrap();
        assert!(audit_a.contains("CANARY_SCOPE_A_9F1E2D"));
        assert!(audit_a.contains("DISK_CANARY_SCOPE_A_111"));

        let key_b = SessionKey {
            scope_hash: AskScope::Project("proj-b".into()).hash(),
            context_revision: "rev-b".into(),
            ..key_a.clone()
        };
        let access_b = RunnerAccess::Scoped(vec![super::super::ask_scope::AuthorizedTranscript {
            meeting_id: "200-1".into(),
            transcript: "DISK_CANARY_SCOPE_B_222".into(),
        }]);
        let history_b = [
            message("user", "What is in A?"),
            message("assistant", &answer_a),
            message("user", "What is in B?"),
        ];
        let answer_b = ask_scoped(
            key_b.clone(),
            access_b.clone(),
            "Scope B summary CANARY_SCOPE_B_7C3A4B\n\n",
            &history_b,
        );
        let audit_b = std::fs::read_to_string(&audit_path).unwrap();
        assert!(audit_b.contains("CANARY_SCOPE_B_7C3A4B"));
        assert!(audit_b.contains("DISK_CANARY_SCOPE_B_222"));
        assert!(
            !audit_b.contains("CANARY_SCOPE_A_9F1E2D")
                && !audit_b.contains("DISK_CANARY_SCOPE_A_111"),
            "warm process leaked Scope A canary into Scope B ({answer_b}): {audit_b}"
        );

        let history_retry = [
            message("user", "What is in A?"),
            message("assistant", &answer_a),
            message("user", "What is in B?"),
            message("assistant", &answer_b),
            message("user", "die-once"),
        ];
        let retry_answer = ask_scoped(
            key_b.clone(),
            access_b.clone(),
            "Scope B summary CANARY_SCOPE_B_7C3A4B\n\n",
            &history_retry,
        );
        assert_eq!(retry_answer, "ack-1");
        let audit_retry = std::fs::read_to_string(&audit_path).unwrap();
        assert!(audit_retry.contains("CANARY_SCOPE_B_7C3A4B"));
        assert!(!audit_retry.contains("CANARY_SCOPE_A_9F1E2D"));

        let key_b_rev2 = SessionKey {
            context_revision: "rev-b-2".into(),
            ..key_b
        };
        let history_rev2 = [
            message("user", "What is in A?"),
            message("assistant", &answer_a),
            message("user", "What is in B?"),
            message("assistant", &answer_b),
            message("user", "die-once"),
            message("assistant", &retry_answer),
            message("user", "After rev bump?"),
        ];
        let _ = ask_scoped(
            key_b_rev2,
            RunnerAccess::Scoped(vec![super::super::ask_scope::AuthorizedTranscript {
                meeting_id: "300-1".into(),
                transcript: "DISK_CANARY_REV2_333".into(),
            }]),
            "Scope B rev2 CANARY_REV2_444\n\n",
            &history_rev2,
        );
        let audit_rev2 = std::fs::read_to_string(&audit_path).unwrap();
        let _ = tx.send(Work::Close);
        let _ = worker.join();
        assert!(audit_rev2.contains("CANARY_REV2_444"));
        assert!(audit_rev2.contains("DISK_CANARY_REV2_333"));
        assert!(
            !audit_rev2.contains("CANARY_SCOPE_B_7C3A4B")
                && !audit_rev2.contains("DISK_CANARY_SCOPE_B_222")
                && !audit_rev2.contains("CANARY_SCOPE_A_9F1E2D"),
            "context revision change reused warm session: {audit_rev2}"
        );
    }

    #[test]
    fn prewarmed_session_is_reused_for_first_ask_and_isolated_on_scope_or_revision_change() {
        let _warm_lock = WARMING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_path_buf();
        let audit_path = root.path().join("prewarm-audit.txt");
        let audit_env = audit_path.clone();
        let spawns = std::sync::Arc::new(AtomicUsize::new(0));
        let spawns_in = spawns.clone();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            serve_with(rx, move |key, _access, cancel| {
                spawns_in.fetch_add(1, Ordering::SeqCst);
                let kind = runners::kind(&key.runner)?;
                let mut child = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "core::ask_session::tests::canary_scope_switch_must_not_reuse_warm_process_or_leak_tokens",
                    ])
                    .current_dir(&root_path)
                    .env_clear()
                    .env("SIDENOTE_DATA_DIR", &root_path)
                    .env("SIDENOTE_ASK_CANARY_AUDIT", &audit_env)
                    .env("SIDENOTE_ASK_CANARY_FIXTURE", "1")
                    .creation_flags(0x08000000)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|_| "fixture spawn failed".to_string())?;
                let output = child.stderr.take().unwrap();
                let status = child.stdout.take().unwrap();
                let mut session = Session::from_child(child, None, output, status, kind)?;
                session.initialize(&key.runner, &root_path, cancel)?;
                Ok(session)
            });
        });
        let runner = fixture_runner("claude");
        let (warm_key, warm_access) =
            SessionKey::for_chat(runner.clone(), "1700000000001-1".into(), String::new());
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        tx.send(Work::Warm(
            warm_key.clone(),
            warm_access.clone(),
            Some(Warmup::new(ready_tx)),
        ))
        .unwrap();
        ready_rx.recv().unwrap().unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        let ask =
            |key: SessionKey, access: RunnerAccess, stable: &str, h: &[super::super::Message]| {
                let (reply_tx, reply_rx) = mpsc::sync_channel(8);
                tx.send(Work::Ask {
                    key,
                    access,
                    prompt: std::sync::Arc::new(Prompt::new(stable.into(), h)),
                    cancel: std::sync::Arc::new(AtomicBool::new(false)),
                    reply: reply_tx,
                })
                .unwrap();
                loop {
                    if let Reply::Result(res) = reply_rx.recv().unwrap() {
                        return res.unwrap();
                    }
                }
            };
        let first_key = SessionKey {
            context_revision: "rev-1".into(),
            ..warm_key.clone()
        };
        let h1 = [message("user", "Q1")];
        let a1 = ask(
            first_key.clone(),
            warm_access.clone(),
            "CANARY_REV1\n\n",
            &h1,
        );
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            1,
            "first Ask must reuse prewarmed process"
        );

        tx.send(Work::Warm(warm_key, warm_access.clone(), None))
            .unwrap();
        let h2 = [
            message("user", "Q1"),
            message("assistant", &a1),
            message("user", "Q2"),
        ];
        let rev2_key = SessionKey {
            context_revision: "rev-2".into(),
            ..first_key
        };
        let _ = ask(rev2_key, warm_access, "CANARY_REV2\n\n", &h2);
        let _ = tx.send(Work::Close);
        let _ = worker.join();
        assert_eq!(
            spawns.load(Ordering::SeqCst),
            2,
            "context revision change must spawn a fresh process even after repeat Warm"
        );
        let audit = std::fs::read_to_string(&audit_path).unwrap();
        assert!(audit.contains("CANARY_REV2"));
        assert!(!audit.contains("CANARY_REV1"));
    }

    fn canary_agent_fixture() {
        let stdin = std::io::stdin();
        let mut output = std::io::stderr().lock();
        let pid = std::process::id();
        let audit_path = std::env::var_os("SIDENOTE_ASK_CANARY_AUDIT").unwrap();
        let mut seen = Vec::new();
        let mut turn = 0usize;
        for line in stdin.lock().lines() {
            let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
            if event["type"] == "control_request" {
                let response = json!({"type":"control_response","response":{"subtype":"success","request_id":event["request_id"],"response":{"models":[]}}});
                writeln!(output, "{response}").unwrap();
                output.flush().unwrap();
            } else if event["type"] == "user" {
                turn += 1;
                let prompt = event["message"]["content"].as_str().unwrap_or("");
                if prompt.contains("die-once") && turn > 1 {
                    std::process::exit(3);
                }
                for token in prompt
                    .split_whitespace()
                    .filter(|w| w.starts_with("CANARY_"))
                {
                    if !seen.iter().any(|s| s == token) {
                        seen.push(token.to_owned());
                    }
                }
                let mut disk = Vec::new();
                if let Ok(entries) = std::fs::read_dir("authorized-meetings") {
                    for entry in entries.flatten() {
                        if let Ok(text) =
                            std::fs::read_to_string(entry.path().join("english-transcript.md"))
                        {
                            disk.push(text);
                        }
                    }
                }
                let audit = format!(
                    "pid={pid} turn={turn} seen={} disk={}",
                    seen.join(","),
                    disk.join(",")
                );
                let _ = std::fs::write(&audit_path, &audit);
                let answer = format!("ack-{turn}");
                let responses = [
                    json!({"type":"assistant","message":{"model":"fixture-claude-model","content":[{"type":"text","text":answer}]}}),
                    json!({"type":"result","result":answer,"is_error":false}),
                ];
                for response in responses {
                    writeln!(output, "{response}").unwrap();
                    output.flush().unwrap();
                }
            }
        }
    }

    fn agent_fixture() {
        let stdin = std::io::stdin();
        let mut output = std::io::stderr().lock();
        let mut turn = 0;
        for line in stdin.lock().lines() {
            let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let method = event["method"].as_str().unwrap_or("");
            let responses = if event["type"] == "control_request" {
                vec![
                    json!({"type":"control_response","response":{"subtype":"success","request_id":event["request_id"],"response":{"models":[]}}}),
                ]
            } else if method == "initialize" {
                vec![json!({"id":event["id"],"result":{}})]
            } else if method == "model/list" {
                vec![json!({"id":event["id"],"result":{"data":[],"nextCursor":null}})]
            } else if method == "thread/start" {
                assert_eq!(event["params"]["sandbox"], "read-only");
                assert_eq!(event["params"]["approvalPolicy"], "never");
                assert_eq!(event["params"]["ephemeral"], true);
                vec![
                    json!({"id":event["id"],"result":{"thread":{"id":"fixture-thread"},"model":"fixture-codex-model"}}),
                ]
            } else if event["type"] == "user" || method == "turn/start" {
                let prompt = if method == "turn/start" {
                    event["params"]["input"][0]["text"].as_str().unwrap_or("")
                } else {
                    event["message"]["content"].as_str().unwrap_or("")
                };
                std::fs::write(format!("prompt-{}.txt", turn + 1), prompt).unwrap();
                if prompt == "die" {
                    std::process::exit(3);
                }
                turn += 1;
                if method == "turn/start" {
                    vec![
                        json!({"method":"item/agentMessage/delta","params":{"threadId":"fixture-thread","itemId":turn.to_string(),"delta":"answer "}}),
                        json!({"id":event["id"],"result":{"turn":{"id":turn.to_string()}}}),
                        json!({"method":"item/agentMessage/delta","params":{"threadId":"fixture-thread","itemId":turn.to_string(),"delta":turn.to_string()}}),
                        json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}}),
                    ]
                } else {
                    vec![
                        json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"answer "}}}),
                        json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":turn.to_string()}}}),
                        json!({"type":"assistant","message":{"model":"fixture-claude-model","content":[{"type":"text","text":format!("answer {turn}")}]}}),
                        json!({"type":"result","result":format!("answer {turn}"),"is_error":false}),
                    ]
                }
            } else {
                continue;
            };
            for response in responses {
                writeln!(output, "{response}").unwrap();
                output.flush().unwrap();
            }
        }
    }
}
