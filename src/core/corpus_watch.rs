//! Shared change-driven watcher for the meetings corpus and listener inputs.
use notify::{
    Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode, ModifyKind, RenameMode},
};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) const DEBOUNCE_QUIET: Duration = Duration::from_millis(400);
pub(crate) const DEBOUNCE_MAX: Duration = Duration::from_millis(1500);
pub(crate) const FALLBACK_POLL: Duration = Duration::from_secs(30);
const STOP_CHECK_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WatchRoots {
    pub(crate) state: PathBuf,
    pub(crate) meetings: PathBuf,
}

impl WatchRoots {
    pub(crate) fn new(state: PathBuf, meetings: PathBuf) -> Self {
        Self { state, meetings }
    }

    fn local(&self) -> PathBuf {
        self.state.join("local")
    }

    fn meeting_parts(&self) -> PathBuf {
        self.state.join("local/meeting-parts")
    }

    fn notes_jobs(&self) -> PathBuf {
        self.state.join("local/notes-jobs")
    }

    fn router_queue(&self) -> PathBuf {
        self.state.join("local/router-queue")
    }

    fn router_work(&self) -> PathBuf {
        self.state.join("local/router-work")
    }

    fn transcripts(&self) -> PathBuf {
        self.state.join("local/transcripts")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pending {
    pub(crate) full: bool,
    pub(crate) meetings: BTreeSet<String>,
    pub(crate) queues: bool,
}

impl Pending {
    pub(crate) fn full() -> Self {
        Self {
            full: true,
            meetings: BTreeSet::new(),
            queues: false,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.full && self.meetings.is_empty() && !self.queues
    }

    pub(crate) fn add_meeting(&mut self, id: String) {
        if !self.full {
            self.meetings.insert(id);
        }
    }

    pub(crate) fn add_queues(&mut self) {
        if !self.full {
            self.queues = true;
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        if self.full || other.full {
            self.full = true;
            self.meetings.clear();
            self.queues = false;
            return;
        }
        self.meetings.extend(other.meetings);
        self.queues |= other.queues;
    }

    pub(crate) fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WaitResult {
    Change(Pending),
    Finished(Vec<String>),
    TimerDue,
    FallbackPoll,
    Stopped,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

fn access_event_is_ignored(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Access(_))
        && !matches!(
            kind,
            EventKind::Access(AccessKind::Close(AccessMode::Write))
        )
}

fn root_is_lost(kind: &EventKind, is_first_path: bool) -> bool {
    matches!(
        kind,
        EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Name(RenameMode::From | RenameMode::Any))
    ) || (is_first_path && matches!(kind, EventKind::Modify(ModifyKind::Name(RenameMode::Both))))
}

fn is_dir_lifecycle(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    )
}

fn ignored_scratch_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("lock")
                || ext.eq_ignore_ascii_case("tmp")
                || ext.eq_ignore_ascii_case("part")
        })
}

fn classify_meeting_path(rel: &Path, kind: &EventKind) -> Option<String> {
    let mut components = rel.components();
    let id = match components.next()? {
        Component::Normal(name) => name.to_str()?,
        _ => return None,
    };
    if !valid_id(id) {
        return None;
    }
    if components.next().is_none() {
        return is_dir_lifecycle(kind).then(|| id.to_owned());
    }
    if ignored_scratch_file(rel) {
        return None;
    }
    let leaf = rel.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if leaf.eq_ignore_ascii_case("transcript.rolling.ndjson") {
        return None;
    }
    if rel
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        && matches!(kind, EventKind::Modify(_) | EventKind::Access(_))
    {
        return None;
    }
    Some(id.to_owned())
}

fn classify_state_path(rel: &Path, kind: &EventKind, pending: &mut Pending) {
    if ignored_scratch_file(rel) {
        return;
    }
    if rel == Path::new("config.json")
        || rel == Path::new("meeting-languages.json")
        || rel == Path::new("local/deleted-meeting-ids.json")
    {
        pending.merge(Pending::full());
        return;
    }
    if rel == Path::new("local/meeting-parts") {
        if is_dir_lifecycle(kind) {
            pending.merge(Pending::full());
        }
        return;
    }
    if let Ok(rest) = rel.strip_prefix("local/meeting-parts") {
        if rest.components().count() == 1
            && rest.extension().is_some_and(|ext| ext == "json")
            && let Some(id) = rest.file_stem().and_then(|stem| stem.to_str())
            && valid_id(id)
        {
            pending.add_meeting(id.to_owned());
        }
        return;
    }
    if rel == Path::new("local/notes-jobs")
        || rel == Path::new("local/router-queue")
        || rel == Path::new("local/router-work")
        || rel == Path::new("local/transcripts")
    {
        if is_dir_lifecycle(kind) {
            pending.add_queues();
        }
        return;
    }
    if rel.starts_with("local/transcripts") {
        pending.add_queues();
        return;
    }
    if let Ok(rest) = rel.strip_prefix("local/router-work") {
        if rest
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "attempt.json")
        {
            pending.add_queues();
        }
        return;
    }
    for queue_dir in ["local/notes-jobs", "local/router-queue"] {
        if let Ok(rest) = rel.strip_prefix(queue_dir) {
            if rest.components().count() == 1 && rest.extension().is_some_and(|ext| ext == "json") {
                pending.add_queues();
            }
            return;
        }
    }
}

/// Classifies a filesystem event into listener work, ignoring self-writes and growing recordings.
pub(crate) fn classify_event(event: &Event, roots: &WatchRoots) -> Option<Pending> {
    if event.need_rescan() {
        return Some(Pending::full());
    }
    if access_event_is_ignored(&event.kind) {
        return None;
    }
    if event.paths.is_empty() {
        return Some(Pending::full());
    }
    let local = roots.local();
    let dir_lifecycle = is_dir_lifecycle(&event.kind);
    let mut pending = Pending::default();
    for path in &event.paths {
        if roots.meetings.starts_with(path)
            || roots.state.starts_with(path)
            || local.starts_with(path)
        {
            if dir_lifecycle {
                pending.merge(Pending::full());
            }
            continue;
        }
        if let Ok(rel) = path.strip_prefix(&roots.meetings) {
            if let Some(id) = classify_meeting_path(rel, &event.kind) {
                pending.add_meeting(id);
            }
            continue;
        }
        if let Ok(rel) = path.strip_prefix(&roots.state) {
            classify_state_path(rel, &event.kind, &mut pending);
        }
    }
    (!pending.is_empty()).then_some(pending)
}

fn event_needs_resync(event: &Event, roots: &WatchRoots) -> (bool, bool) {
    if event.need_rescan() {
        return (true, true);
    }
    let tracked_dirs = [
        roots.meetings.clone(),
        roots.state.clone(),
        roots.local(),
        roots.meeting_parts(),
        roots.notes_jobs(),
        roots.router_queue(),
        roots.router_work(),
        roots.transcripts(),
    ];
    let mut resync = false;
    let mut reset = false;
    for (index, path) in event.paths.iter().enumerate() {
        if tracked_dirs
            .iter()
            .any(|dir| dir == path || dir.starts_with(path))
        {
            if root_is_lost(&event.kind, index == 0) {
                resync = true;
                reset = true;
            } else if matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
            ) {
                resync = true;
            }
        }
    }
    (resync, reset)
}

#[derive(Default)]
struct Registry {
    recursive: BTreeSet<PathBuf>,
    non_recursive: BTreeSet<PathBuf>,
}

impl Registry {
    fn sync(&mut self, watcher: &mut impl Watcher, roots: &WatchRoots) -> bool {
        let mut degraded = false;
        let recursive_targets = [
            roots.meetings.clone(),
            roots.router_work(),
            roots.transcripts(),
        ];
        for target in &recursive_targets {
            if super::file_reads::directory(target) {
                if self.recursive.insert(target.clone())
                    && watcher.watch(target, RecursiveMode::Recursive).is_err()
                {
                    self.recursive.remove(target);
                    degraded = true;
                }
            } else if self.recursive.remove(target) {
                let _ = watcher.unwatch(target);
            }
        }
        let mut non_recursive_targets = vec![
            roots.state.clone(),
            roots.local(),
            roots.meeting_parts(),
            roots.notes_jobs(),
            roots.router_queue(),
        ];
        if let Some(parent) = existing_parent(&roots.meetings)
            && !self
                .recursive
                .iter()
                .any(|watched| parent.starts_with(watched))
        {
            non_recursive_targets.push(parent);
        }
        if let Some(parent) = existing_parent(&roots.state)
            && !self
                .recursive
                .iter()
                .any(|watched| parent.starts_with(watched))
        {
            non_recursive_targets.push(parent);
        }
        let wanted: BTreeSet<PathBuf> = non_recursive_targets
            .into_iter()
            .filter(|dir| super::file_reads::directory(dir))
            .collect();
        let stale: Vec<PathBuf> = self.non_recursive.difference(&wanted).cloned().collect();
        for dir in stale {
            self.non_recursive.remove(&dir);
            let _ = watcher.unwatch(&dir);
        }
        for dir in wanted {
            if self.non_recursive.insert(dir.clone())
                && watcher.watch(&dir, RecursiveMode::NonRecursive).is_err()
            {
                self.non_recursive.remove(&dir);
                degraded = true;
            }
        }
        degraded
    }

    fn reset(&mut self, watcher: &mut impl Watcher) {
        for dir in std::mem::take(&mut self.recursive) {
            let _ = watcher.unwatch(&dir);
        }
        for dir in std::mem::take(&mut self.non_recursive) {
            let _ = watcher.unwatch(&dir);
        }
    }
}

fn existing_parent(root: &Path) -> Option<PathBuf> {
    root.ancestors()
        .skip(1)
        .find(|path| super::file_reads::directory(path))
        .map(Path::to_path_buf)
}

#[derive(Default)]
struct SubscriberState {
    pending: Pending,
    first_event: Option<Instant>,
    last_event: Option<Instant>,
    finished: Vec<String>,
}

struct Subscriber {
    state: Mutex<SubscriberState>,
    wake: Condvar,
}

impl Subscriber {
    fn new() -> Self {
        Self {
            state: Mutex::new(SubscriberState::default()),
            wake: Condvar::new(),
        }
    }

    fn push_pending(&self, pending: Pending, now: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pending.merge(pending);
        state.first_event.get_or_insert(now);
        state.last_event = Some(now);
        self.wake.notify_all();
    }

    fn push_finished(&self, id: String) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.finished.push(id);
        self.wake.notify_all();
    }

    fn wake_all(&self) {
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.wake.notify_all();
    }
}

struct WatcherInner {
    watcher: Option<RecommendedWatcher>,
    registry: Registry,
    roots: WatchRoots,
}

/// Process-shared corpus watcher feeding debounced changes to listener threads.
pub(crate) struct CorpusWatch {
    inner: Mutex<WatcherInner>,
    subscribers: Mutex<Vec<Weak<Subscriber>>>,
    degraded: AtomicBool,
    needs_resync: AtomicBool,
    needs_reset: AtomicBool,
    #[cfg(test)]
    fail_attach: AtomicBool,
}

impl CorpusWatch {
    pub(crate) fn start(state: PathBuf, meetings: PathBuf) -> Arc<Self> {
        let roots = WatchRoots::new(state, meetings);
        let watch = Arc::new(Self {
            inner: Mutex::new(WatcherInner {
                watcher: None,
                registry: Registry::default(),
                roots,
            }),
            subscribers: Mutex::new(Vec::new()),
            degraded: AtomicBool::new(true),
            needs_resync: AtomicBool::new(false),
            needs_reset: AtomicBool::new(false),
            #[cfg(test)]
            fail_attach: AtomicBool::new(false),
        });
        watch.attach();
        watch
    }

    fn attach(self: &Arc<Self>) -> bool {
        #[cfg(test)]
        if self.fail_attach.load(Ordering::Acquire) {
            self.degraded.store(true, Ordering::Release);
            return false;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.watcher.is_none() {
            let weak = Arc::downgrade(self);
            let roots = inner.roots.clone();
            let config = notify::Config::default()
                .with_event_kinds(notify::EventKindMask::CORE | notify::EventKindMask::ACCESS_CLOSE)
                .with_follow_symlinks(false);
            match RecommendedWatcher::new(
                move |result: notify::Result<Event>| {
                    let Some(watch) = weak.upgrade() else {
                        return;
                    };
                    match result {
                        Ok(event) => {
                            let (resync, reset) = event_needs_resync(&event, &roots);
                            if resync {
                                watch.needs_resync.store(true, Ordering::Release);
                            }
                            if reset {
                                watch.needs_reset.store(true, Ordering::Release);
                            }
                            if let Some(pending) = classify_event(&event, &roots) {
                                watch.broadcast(pending);
                            }
                        }
                        Err(_) => {
                            watch.needs_reset.store(true, Ordering::Release);
                            watch.needs_resync.store(true, Ordering::Release);
                            watch.broadcast(Pending::full());
                        }
                    }
                },
                config,
            ) {
                Ok(watcher) => inner.watcher = Some(watcher),
                Err(_) => {
                    self.degraded.store(true, Ordering::Release);
                    return false;
                }
            }
        }
        let reset = self.needs_reset.swap(false, Ordering::AcqRel);
        self.needs_resync.store(false, Ordering::Release);
        let roots = inner.roots.clone();
        let WatcherInner {
            watcher, registry, ..
        } = &mut *inner;
        let Some(watcher) = watcher.as_mut() else {
            self.degraded.store(true, Ordering::Release);
            return false;
        };
        if reset {
            registry.reset(watcher);
        }
        let degraded = registry.sync(watcher, &roots);
        let was_degraded = self.degraded.swap(degraded, Ordering::AcqRel);
        drop(inner);
        if was_degraded && !degraded {
            self.broadcast(Pending::full());
        }
        !degraded
    }

    fn sync_if_needed(self: &Arc<Self>) {
        if self.needs_resync.load(Ordering::Acquire) || self.needs_reset.load(Ordering::Acquire) {
            let _ = self.attach();
        }
    }

    pub(crate) fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::Acquire)
    }

    pub(crate) fn subscribe(self: &Arc<Self>) -> Subscription {
        let subscriber = Arc::new(Subscriber::new());
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|weak| weak.strong_count() > 0);
        subscribers.push(Arc::downgrade(&subscriber));
        Subscription {
            watch: self.clone(),
            subscriber,
            last_fallback: Mutex::new(Instant::now()),
        }
    }

    fn broadcast(&self, pending: Pending) {
        let now = Instant::now();
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|weak| {
            if let Some(sub) = weak.upgrade() {
                sub.push_pending(pending.clone(), now);
                true
            } else {
                false
            }
        });
    }

    pub(crate) fn notify_full(&self) {
        self.broadcast(Pending::full());
    }

    pub(crate) fn notify_meeting(&self, id: &str) {
        if !valid_id(id) {
            return;
        }
        let mut pending = Pending::default();
        pending.add_meeting(id.to_owned());
        self.broadcast(pending);
    }

    pub(crate) fn notify_finished(&self, id: &str) {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|weak| {
            if let Some(sub) = weak.upgrade() {
                sub.push_finished(id.to_owned());
                true
            } else {
                false
            }
        });
        drop(subscribers);
        self.notify_meeting(id);
    }

    pub(crate) fn wake_subscribers(&self) {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        subscribers.retain(|weak| {
            if let Some(sub) = weak.upgrade() {
                sub.wake_all();
                true
            } else {
                false
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn force_degraded(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.watcher = None;
        inner.registry = Registry::default();
        self.degraded.store(true, Ordering::Release);
    }

    #[cfg(test)]
    fn set_fail_attach(&self, fail: bool) {
        self.fail_attach.store(fail, Ordering::Release);
    }
}

pub(crate) struct Subscription {
    watch: Arc<CorpusWatch>,
    subscriber: Arc<Subscriber>,
    last_fallback: Mutex<Instant>,
}

impl Subscription {
    /// Waits for debounced filesystem events, finished signals, due timers, or fallback polls.
    pub(crate) fn wait_next(
        &self,
        quiet: Duration,
        max_delay: Duration,
        next_due: Option<Instant>,
        fallback_poll: Duration,
        stop: impl Fn() -> bool,
    ) -> WaitResult {
        self.wait_next_with_clock(
            quiet,
            max_delay,
            next_due,
            fallback_poll,
            stop,
            Instant::now,
        )
    }

    fn wait_next_with_clock(
        &self,
        quiet: Duration,
        max_delay: Duration,
        next_due: Option<Instant>,
        fallback_poll: Duration,
        stop: impl Fn() -> bool,
        mut clock: impl FnMut() -> Instant,
    ) -> WaitResult {
        loop {
            if stop() {
                return WaitResult::Stopped;
            }
            let now = clock();
            let degraded = self.watch.is_degraded();
            let fallback_due = degraded.then(|| {
                let last = *self.last_fallback.lock().unwrap_or_else(|e| e.into_inner());
                last.checked_add(fallback_poll).unwrap_or(last)
            });
            let mut state = self
                .subscriber
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !state.finished.is_empty() {
                let ids = std::mem::take(&mut state.finished);
                drop(state);
                self.watch.sync_if_needed();
                return WaitResult::Finished(ids);
            }
            if let Some(due) = fallback_due
                && now >= due
            {
                drop(state);
                *self.last_fallback.lock().unwrap_or_else(|e| e.into_inner()) = now;
                let _ = self.watch.attach();
                return WaitResult::FallbackPoll;
            }
            if !state.pending.is_empty() {
                let first = state.first_event.unwrap_or(now);
                let last = state.last_event.unwrap_or(now);
                let quiet_due = last.checked_add(quiet).unwrap_or(last);
                let max_due = first.checked_add(max_delay).unwrap_or(first);
                let debounce_due = quiet_due.min(max_due);
                if now >= debounce_due {
                    let pending = state.pending.take();
                    state.first_event = None;
                    state.last_event = None;
                    drop(state);
                    self.watch.sync_if_needed();
                    return WaitResult::Change(pending);
                }
                let wait = fallback_due
                    .map_or(debounce_due, |due| debounce_due.min(due))
                    .saturating_duration_since(now)
                    .min(STOP_CHECK_INTERVAL);
                let _ = self.subscriber.wake.wait_timeout(state, wait);
                continue;
            }
            if let Some(due) = next_due
                && now >= due
            {
                drop(state);
                self.watch.sync_if_needed();
                return WaitResult::TimerDue;
            }
            let next_wake = [next_due, fallback_due]
                .into_iter()
                .flatten()
                .min()
                .map(|due| due.saturating_duration_since(now).min(STOP_CHECK_INTERVAL))
                .unwrap_or(STOP_CHECK_INTERVAL);
            let _ = self.subscriber.wake.wait_timeout(state, next_wake);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, RemoveKind};

    fn roots() -> WatchRoots {
        WatchRoots::new(PathBuf::from("/state"), PathBuf::from("/meetings"))
    }

    fn event(kind: EventKind, paths: &[&str]) -> Event {
        let mut ev = Event::new(kind);
        for p in paths {
            ev.paths.push(PathBuf::from(p));
        }
        ev
    }

    #[test]
    fn listener_self_writes_do_not_trigger_passes() {
        let r = roots();
        let ignored = [
            "/state/sidenote.log",
            "/state/sidenote.log.old",
            "/state/local/recorder-heartbeat.json",
            "/state/local/recorder-heartbeat.json.123.tmp",
            "/state/local/status.ndjson",
            "/state/local/status.previous.ndjson",
            "/state/local/recording-source.json",
            "/state/local/recording-source.lock",
            "/state/local/recording-guard/100-1.json",
            "/state/local/auto-stop/100-1.json",
            "/state/local/probe/100-1.json",
            "/state/local/evidence/100-1/session.json",
            "/state/local/router-work/100-1/job.json",
            "/state/local/launch-snapshot.bin",
            "/state/local/notes-jobs/100-1.lock",
            "/state/local/router-queue/100-1.lock",
            "/state/local/meeting-parts/100-1.lock",
        ];
        for path in ignored {
            let ev = event(
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                &[path],
            );
            assert!(
                classify_event(&ev, &r).is_none(),
                "listener self-write unexpectedly triggered pass: {path}"
            );
        }
    }

    #[test]
    fn active_recording_writes_do_not_trigger_passes() {
        let r = roots();
        let hot_files = [
            "/meetings/100-1/microphone.wav",
            "/meetings/100-1/system.wav",
            "/meetings/100-1/transcript.rolling.ndjson",
            "/meetings/100-1/active.lock",
        ];
        for path in hot_files {
            for kind in [
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                EventKind::Modify(ModifyKind::Metadata(notify::event::MetadataKind::WriteTime)),
                EventKind::Access(AccessKind::Close(AccessMode::Write)),
            ] {
                let ev = event(kind, &[path]);
                assert!(
                    classify_event(&ev, &r).is_none(),
                    "in-progress recording write triggered pass: {path} {kind:?}"
                );
            }
        }
        let finished = event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            &["/meetings/100-1/manifest.json"],
        );
        let pending = classify_event(&finished, &r).unwrap();
        assert!(!pending.full);
        assert_eq!(pending.meetings, BTreeSet::from(["100-1".to_owned()]));
    }

    #[test]
    fn wav_removal_and_external_inputs_route_to_targeted_or_full() {
        let r = roots();
        let removed_wav = event(
            EventKind::Remove(RemoveKind::File),
            &["/meetings/100-1/system.wav"],
        );
        let pending = classify_event(&removed_wav, &r).unwrap();
        assert_eq!(pending.meetings, BTreeSet::from(["100-1".to_owned()]));

        let job = event(
            EventKind::Create(CreateKind::File),
            &["/state/local/notes-jobs/100-1.json"],
        );
        let pending = classify_event(&job, &r).unwrap();
        assert!(!pending.full && pending.meetings.is_empty() && pending.queues);

        let retry_receipt = event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            &["/state/local/router-work/100-1/attempt.json"],
        );
        let pending = classify_event(&retry_receipt, &r).unwrap();
        assert!(!pending.full && pending.meetings.is_empty() && pending.queues);

        let ancestor_roots =
            WatchRoots::new(PathBuf::from("/state"), PathBuf::from("/data/hex/meetings"));
        let ancestor_create = event(EventKind::Create(CreateKind::Folder), &["/data/hex"]);
        assert_eq!(
            event_needs_resync(&ancestor_create, &ancestor_roots),
            (true, false)
        );

        for full_path in [
            "/state/config.json",
            "/state/meeting-languages.json",
            "/state/local/deleted-meeting-ids.json",
        ] {
            let ev = event(
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                &[full_path],
            );
            assert!(
                classify_event(&ev, &r).is_some_and(|p| p.full),
                "{full_path} did not trigger full rescan"
            );
        }

        let created_meetings = event(EventKind::Create(CreateKind::Folder), &["/meetings"]);
        assert!(classify_event(&created_meetings, &r).is_some_and(|p| p.full));

        for dir_mtime in [
            "/state",
            "/state/local",
            "/state/local/meeting-parts",
            "/state/local/notes-jobs",
            "/state/local/router-queue",
            "/state/local/router-work",
            "/meetings",
            "/meetings/100-1",
        ] {
            let ev = event(EventKind::Modify(ModifyKind::Any), &[dir_mtime]);
            assert!(
                classify_event(&ev, &r).is_none(),
                "directory mtime Modify(Any) unexpectedly triggered pass: {dir_mtime}"
            );
        }

        let mut rescan = event(EventKind::Any, &["/meetings/100-1/manifest.json"]);
        rescan = rescan.set_flag(notify::event::Flag::Rescan);
        assert!(classify_event(&rescan, &r).is_some_and(|p| p.full));
    }

    #[test]
    fn read_only_access_events_are_ignored() {
        let r = roots();
        for kind in [
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Any)),
        ] {
            let ev = event(kind, &["/meetings/100-1/manifest.json"]);
            assert!(classify_event(&ev, &r).is_none());
        }
    }

    #[test]
    fn degraded_watcher_falls_back_to_periodic_poll() {
        let root = tempfile::tempdir().unwrap();
        let watch = CorpusWatch::start(root.path().join("state"), root.path().join("meetings"));
        watch.force_degraded();
        let sub = watch.subscribe();
        let result = sub.wait_next(
            Duration::from_millis(20),
            Duration::from_millis(50),
            None,
            Duration::from_millis(40),
            || false,
        );
        assert_eq!(result, WaitResult::FallbackPoll);
    }

    #[test]
    fn real_filesystem_change_delivers_targeted_meeting_id() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(meetings.join("100-1")).unwrap();
        let watch = CorpusWatch::start(state, meetings.clone());
        let sub = watch.subscribe();
        std::fs::write(
            meetings.join("100-1/manifest.json"),
            br#"{"status":"complete"}"#,
        )
        .unwrap();
        let result = sub.wait_next(
            Duration::from_millis(50),
            Duration::from_millis(150),
            Some(Instant::now() + Duration::from_secs(5)),
            Duration::from_secs(30),
            || false,
        );
        match result {
            WaitResult::Change(pending) => {
                assert!(
                    pending.full || pending.meetings.contains("100-1"),
                    "unexpected pending: {pending:?}"
                );
            }
            other => panic!("expected Change, got {other:?}"),
        }
    }

    #[test]
    fn watch_recovery_broadcasts_full_update_to_other_subscribers() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&meetings).unwrap();
        let watch = CorpusWatch::start(state, meetings);
        watch.force_degraded();
        let sub_a = watch.subscribe();
        let sub_b = watch.subscribe();
        let start = Instant::now();
        let result_a = sub_a.wait_next_with_clock(
            DEBOUNCE_QUIET,
            DEBOUNCE_MAX,
            None,
            FALLBACK_POLL,
            || false,
            || start + FALLBACK_POLL,
        );
        assert_eq!(result_a, WaitResult::FallbackPoll);
        assert!(!watch.is_degraded());
        let after = Instant::now();
        let due = after + DEBOUNCE_QUIET;
        let result_b = sub_b.wait_next_with_clock(
            DEBOUNCE_QUIET,
            DEBOUNCE_MAX,
            Some(due),
            FALLBACK_POLL,
            || false,
            || due,
        );
        assert_eq!(result_b, WaitResult::Change(Pending::full()));
    }

    #[test]
    fn watch_recovery_via_sync_if_needed_broadcasts_full_to_all_subscribers() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&meetings).unwrap();
        let watch = CorpusWatch::start(state, meetings);
        watch.force_degraded();
        watch.needs_resync.store(true, Ordering::Release);
        let sub_a = watch.subscribe();
        let sub_b = watch.subscribe();
        let start = Instant::now();
        let result_a = sub_a.wait_next_with_clock(
            DEBOUNCE_QUIET,
            DEBOUNCE_MAX,
            Some(start),
            FALLBACK_POLL,
            || false,
            || start,
        );
        assert_eq!(result_a, WaitResult::TimerDue);
        assert!(!watch.is_degraded());
        let after = Instant::now();
        let due = after + DEBOUNCE_QUIET;
        for sub in [&sub_a, &sub_b] {
            let result = sub.wait_next_with_clock(
                DEBOUNCE_QUIET,
                DEBOUNCE_MAX,
                Some(due),
                FALLBACK_POLL,
                || false,
                || due,
            );
            assert_eq!(result, WaitResult::Change(Pending::full()));
        }
    }

    #[test]
    fn degraded_fallback_poll_preempts_and_preserves_pending_events() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&meetings).unwrap();
        let watch = CorpusWatch::start(state, meetings);
        watch.set_fail_attach(true);
        watch.force_degraded();
        let sub = watch.subscribe();
        watch.notify_meeting("100-1");
        let after_event = Instant::now();
        let at_fallback = after_event + FALLBACK_POLL + DEBOUNCE_MAX;
        let first = sub.wait_next_with_clock(
            DEBOUNCE_QUIET,
            DEBOUNCE_MAX,
            None,
            FALLBACK_POLL,
            || false,
            || at_fallback,
        );
        assert_eq!(first, WaitResult::FallbackPoll);
        let second = sub.wait_next_with_clock(
            DEBOUNCE_QUIET,
            DEBOUNCE_MAX,
            None,
            FALLBACK_POLL,
            || false,
            || at_fallback + DEBOUNCE_QUIET,
        );
        let mut expected = Pending::default();
        expected.add_meeting("100-1".to_owned());
        assert_eq!(second, WaitResult::Change(expected));
    }
}
