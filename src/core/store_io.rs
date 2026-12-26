//! Small JSON stores share flushed replacements and an OS-released writer lock.
use serde::{Serialize, de::DeserializeOwned};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(target_os = "linux")]
use std::{cell::Cell, marker::PhantomData, rc::Rc, sync::Mutex};
use std::{
    fs, io,
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

/// Longest wait for a busy lock, by the clock because short sleeps can overrun. It is short because
/// the wait may be on the UI thread.
const LOCK_WAIT: Duration = Duration::from_millis(200);
/// Longest wait off the UI thread. The writer ahead flushes to disk while it holds the lock, which
/// can outlast [`LOCK_WAIT`] on a busy disk; a save that gives up then loses the user's change.
const BACKGROUND_LOCK_WAIT: Duration = Duration::from_secs(5);
/// Time between tries. A free lock stays unused until the writer whose turn it is looks again.
const LOCK_STEP: Duration = Duration::from_millis(5);

/// OS-released store lock guard that explicitly unlocks on Unix drop so forked children cannot hold it.
#[derive(Debug)]
#[must_use]
pub(crate) struct LockGuard(fs::File);

impl LockGuard {
    #[cfg(any(windows, feature = "desktop"))]
    pub(crate) fn from_locked(file: fs::File) -> Self {
        Self(file)
    }
}

impl std::ops::Deref for LockGuard {
    type Target = fs::File;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(unix)]
impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(crate) fn lock(path: &Path) -> io::Result<LockGuard> {
    lock_with(path, false, Some(LOCK_WAIT))
}

/// [`lock`] for saves that never run on the UI thread. Inside a [`UiLockBudget`] that budget wins.
pub(crate) fn background_lock(path: &Path) -> io::Result<LockGuard> {
    lock_with(path, false, Some(BACKGROUND_LOCK_WAIT))
}

pub(crate) fn shared_lock(path: &Path) -> io::Result<LockGuard> {
    lock_with(path, true, Some(LOCK_WAIT))
}

pub(crate) fn try_lock(path: &Path) -> io::Result<LockGuard> {
    lock_with(path, false, None)
}

#[cfg(target_os = "linux")]
thread_local! {
    static UI_LOCK_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

#[cfg(target_os = "linux")]
thread_local! {
    /// Armed by UI tests to observe the shared writer-lock budget structurally:
    /// while armed, each lock records the budget it observed instead of the test
    /// asserting wall time. Per thread, so another thread's locks are not recorded.
    static UI_LOCK_PROOF_ARMED: Cell<bool> = const { Cell::new(false) };
}
/// Process-wide so a helper thread can release the first lock as soon as the
/// retire under test starts waiting on it.
#[cfg(target_os = "linux")]
static UI_LOCK_PROOF_LOG: Mutex<Vec<LockProof>> = Mutex::new(Vec::new());

/// Share one writer-lock deadline across a synchronous Linux UI action.
#[cfg(target_os = "linux")]
#[must_use]
pub struct UiLockBudget(Option<Instant>, PhantomData<Rc<()>>);

/// One writer-lock acquisition's view of the shared UI budget.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
pub struct LockProof {
    /// File name of the lock this acquisition waited on.
    pub lock: String,
    /// Deadline this acquisition uses, when it runs inside a UI budget.
    pub deadline: Option<Instant>,
    /// Budget remaining when this acquisition started: the wait this attempt
    /// may still spend before the shared deadline.
    pub remaining: Duration,
    /// Total sleep duration this acquisition requested while waiting.
    pub requested: Duration,
}

#[cfg(target_os = "linux")]
impl UiLockBudget {
    /// Total wait every writer lock in one synchronous Linux UI action shares.
    pub const TOTAL: Duration = LOCK_WAIT;

    pub fn begin() -> Self {
        Self(
            UI_LOCK_DEADLINE.with(|slot| {
                let deadline = slot.get().unwrap_or_else(|| Instant::now() + Self::TOTAL);
                slot.replace(Some(deadline))
            }),
            PhantomData,
        )
    }

    /// Arm structural proof recording; each writer lock on this thread then records the
    /// remaining shared budget it observed at entry.
    pub fn start_proof() {
        if let Ok(mut log) = UI_LOCK_PROOF_LOG.lock() {
            log.clear();
        }
        UI_LOCK_PROOF_ARMED.set(true);
    }

    /// Number of locks that have requested a wait; lets a helper thread
    /// release the first lock only after the action under test is waiting.
    pub fn proof_attempts() -> usize {
        UI_LOCK_PROOF_LOG
            .lock()
            .map(|log| {
                log.iter()
                    .filter(|proof| !proof.requested.is_zero())
                    .count()
            })
            .unwrap_or_default()
    }

    /// Take the recorded per-lock observations and disarm recording.
    pub fn take_proof() -> Vec<LockProof> {
        UI_LOCK_PROOF_ARMED.set(false);
        UI_LOCK_PROOF_LOG
            .lock()
            .map(|mut log| std::mem::take(&mut *log))
            .unwrap_or_default()
    }

    /// Record one lock's view of the shared budget when proof is armed.
    pub(crate) fn observe(path: &Path, deadline: Option<Instant>) -> Option<usize> {
        if !UI_LOCK_PROOF_ARMED.get() {
            return None;
        }
        if let Ok(mut log) = UI_LOCK_PROOF_LOG.lock() {
            let index = log.len();
            log.push(LockProof {
                lock: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                deadline,
                remaining: deadline.map_or(Self::TOTAL, |deadline| {
                    deadline.saturating_duration_since(Instant::now())
                }),
                requested: Duration::ZERO,
            });
            return Some(index);
        }
        None
    }

    /// Add one clamped sleep request to a lock observation.
    pub(crate) fn record_delay(observation: Option<usize>, delay: Duration) {
        let Some(index) = observation else {
            return;
        };
        if let Ok(mut log) = UI_LOCK_PROOF_LOG.lock()
            && let Some(proof) = log.get_mut(index)
        {
            proof.requested = proof.requested.saturating_add(delay);
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for UiLockBudget {
    fn drop(&mut self) {
        UI_LOCK_DEADLINE.with(|slot| slot.set(self.0));
    }
}

#[derive(Debug)]
pub(crate) struct RelayFailure(pub &'static str, pub Option<i32>, pub Option<&'static str>);
impl std::fmt::Display for RelayFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for RelayFailure {}
pub(crate) fn relay_reason(error: &io::Error) -> Option<&'static str> {
    let reason = error.get_ref()?.downcast_ref::<RelayFailure>()?.0;
    match reason {
        "relay_lock" | "relay_database" | "relay_decode" | "relay_setup" | "relay_io" => {
            Some(reason)
        }
        _ => None,
    }
}
#[derive(Debug)]
pub(crate) struct OpError {
    pub stage: &'static str,
    pub path: String,
    pub os_code: Option<i32>,
    pub source: io::Error,
}
impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.os_code {
            Some(code) => write!(
                f,
                "{} [{}] (os {code}): {}",
                self.stage, self.path, self.source
            ),
            None => write!(f, "{} [{}]: {}", self.stage, self.path, self.source),
        }
    }
}
impl std::error::Error for OpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}
pub(crate) fn op_error(stage: &'static str, path: &Path, source: io::Error) -> io::Error {
    if source.get_ref().is_some_and(|e| e.is::<OpError>()) {
        return source;
    }
    let os_code = os_code(&source);
    let kind = source.kind();
    let path = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "<root>".into());
    io::Error::new(
        kind,
        OpError {
            stage,
            path,
            os_code,
            source,
        },
    )
}
pub(crate) fn os_code(error: &io::Error) -> Option<i32> {
    error
        .raw_os_error()
        .or_else(|| error.get_ref()?.downcast_ref::<OpError>()?.os_code)
        .or_else(|| os_code(error.get_ref()?.downcast_ref::<io::Error>()?))
        .or_else(|| os_code(&error.get_ref()?.downcast_ref::<WrittenNotDurable>()?.0))
        .or_else(|| error.get_ref()?.downcast_ref::<RelayFailure>()?.1)
}

#[derive(Debug)]
struct WrittenNotDurable(io::Error);
impl std::fmt::Display for WrittenNotDurable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for WrittenNotDurable {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
/// The new file is in place, but the flush after the rename failed.
pub(crate) fn written_not_durable(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), WrittenNotDurable(error))
}
pub(crate) fn is_written_not_durable(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<WrittenNotDurable>())
}

const LINKED_PATH_MESSAGE: &str = "Linked state paths are not supported";

#[derive(Debug)]
struct LinkedPath;
impl std::fmt::Display for LinkedPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(LINKED_PATH_MESSAGE)
    }
}
impl std::error::Error for LinkedPath {}
pub(crate) fn linked_path() -> io::Error {
    linked_path_with_kind(io::ErrorKind::InvalidData)
}
pub(crate) fn linked_path_with_kind(kind: io::ErrorKind) -> io::Error {
    io::Error::new(kind, LinkedPath)
}
pub(crate) fn is_linked_path(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<LinkedPath>())
}

#[derive(Debug)]
pub(crate) struct UserMessage(pub String);
impl std::fmt::Display for UserMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for UserMessage {}
pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, UserMessage(message.into()))
}
pub(crate) fn message(error: &io::Error) -> Option<&str> {
    let inner = error.get_ref()?;
    if let Some(m) = inner.downcast_ref::<UserMessage>() {
        Some(m.0.as_str())
    } else if inner.is::<LinkedPath>() {
        Some(LINKED_PATH_MESSAGE)
    } else {
        None
    }
}

/// Contended settings are deferred without replacing the last known state.
pub(crate) fn defer_busy<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn read<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    decode(read_bounded(path, super::file_reads::SUMMARY_MAX))
}

#[cfg(any(windows, test))]
pub(super) fn read_fresh<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    let _read = super::idle_pass::Span::begin("store_reads");
    reject_reparse(path)?;
    decode(retry_sharing_violation(|| {
        super::meeting_router::inputs::Snapshot::read_file(path, super::file_reads::SUMMARY_MAX)
    }))
}

fn decode<T: DeserializeOwned + Default>(bytes: io::Result<Vec<u8>>) -> io::Result<T> {
    match bytes {
        Ok(bytes) => serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
            .map_err(io::Error::from),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

pub(crate) struct Parent {
    pub(super) path: std::path::PathBuf,
    _pins: Vec<fs::File>,
}
#[cfg(windows)]
fn open_parent(path: &Path, create: bool) -> io::Result<Parent> {
    use std::os::windows::fs::MetadataExt;
    let parent = std::path::absolute(path.parent().ok_or_else(|| invalid("Missing parent"))?)?;
    let mut pins = Vec::new();
    for p in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create && let Err(e) = fs::symlink_metadata(p) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(op_error("open_parent symlink_metadata", p, e));
            }
            match fs::create_dir(p) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(op_error("open_parent create_dir", p, e)),
            }
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x02000000 | 0x00200000)
            .open(p)
            .map_err(|e| op_error("open_parent open", p, e))?;
        let m = file
            .metadata()
            .map_err(|e| op_error("open_parent metadata", p, e))?;
        if !m.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unsafe target directory",
            ));
        }
        if m.file_attributes() & 0x400 != 0 {
            return Err(linked_path_with_kind(io::ErrorKind::PermissionDenied));
        }
        pins.push(file);
    }
    Ok(Parent {
        path: parent,
        _pins: pins,
    })
}
/// How a lock file is opened. A turn file marks a waiting writer and is deleted when released.
#[derive(Clone, Copy, PartialEq)]
enum Take {
    Writer,
    Reader,
    Turn,
    TurnIfPresent,
}

#[cfg(windows)]
fn open_lock(path: &Path, take: Take) -> io::Result<LockGuard> {
    let turn = matches!(take, Take::Turn | Take::TurnIfPresent);
    let mut options = fs::OpenOptions::new();
    options
        .create(take != Take::TurnIfPresent)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(if take == Take::Reader { 3 } else { 0 })
        .custom_flags(if turn { 0x04200000 } else { 0x00200000 });
    if turn {
        options.access_mode(0xC0010000);
    }
    let file = options.open(path)?;
    if !super::file_reads::regular(&file.metadata()?) {
        return Err(invalid("Unsafe lock file"));
    }
    Ok(LockGuard(file))
}

fn lock_is_busy(error: &io::Error) -> bool {
    if cfg!(windows) {
        matches!(error.raw_os_error(), Some(32 | 33))
    } else {
        error.kind() == io::ErrorKind::WouldBlock
    }
}

/// Places for waiting writers, enough for the app, the listener and the MCP process to contend.
const TURNS: usize = 2;

struct Turn {
    #[cfg(unix)]
    path: std::path::PathBuf,
    _file: LockGuard,
}

/// Unlinks before unlocking, so a place exists only while someone holds it.
#[cfg(unix)]
impl Drop for Turn {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A writer's place among those waiting for `target`. It only decides order: the lock on `target`
/// alone keeps writers apart, so a place that cannot be opened is treated as free.
struct Line<'a> {
    target: &'a Path,
    ahead: usize,
    held: Option<Turn>,
}

impl Line<'_> {
    /// Moves to the front, or fails as busy behind a writer that came first. Each place is kept
    /// until the next one is held, so a later writer cannot overtake.
    fn advance(&mut self, take: Take) -> io::Result<()> {
        while self.ahead > 0 {
            let mut name = self.target.file_name().unwrap_or_default().to_os_string();
            name.push(format!(".turn{}.lock", self.ahead));
            let path = self.target.with_file_name(name);
            match open_lock(&path, take) {
                Ok(file) => {
                    self.held = Some(Turn {
                        #[cfg(unix)]
                        path,
                        _file: file,
                    });
                }
                Err(error) if lock_is_busy(&error) => return Err(error),
                Err(_) => {}
            }
            self.ahead -= 1;
        }
        Ok(())
    }
}

#[cfg(test)]
type BeforeWait = Box<dyn FnOnce()>;
#[cfg(test)]
thread_local! {
    /// Runs once on this thread when a lock is busy, after it takes a place and before it sleeps.
    static BEFORE_WAIT: std::cell::Cell<Option<BeforeWait>> = const { std::cell::Cell::new(None) };
}

/// Writers that may wait queue in turn files, so one that saves repeatedly cannot pass a waiting
/// one. Readers and `try_lock` go straight to the lock.
fn lock_with(path: &Path, shared: bool, wait: Option<Duration>) -> io::Result<LockGuard> {
    let parent = checked_parent(path)?;
    let name = path.file_name().ok_or_else(|| invalid("Missing name"))?;
    let target = parent.path.join(name);
    let queues = !shared && wait.is_some();
    let mut line = Line {
        target: &target,
        ahead: if queues { TURNS } else { 0 },
        held: None,
    };
    let take = if shared { Take::Reader } else { Take::Writer };
    let deadline = Instant::now() + wait.unwrap_or_default();
    #[cfg(target_os = "linux")]
    let shared_deadline = UI_LOCK_DEADLINE.with(|slot| slot.get());
    #[cfg(target_os = "linux")]
    let deadline = shared_deadline.unwrap_or(deadline);
    #[cfg(target_os = "linux")]
    let proof = UiLockBudget::observe(path, shared_deadline);
    let mut turn = Take::TurnIfPresent;
    loop {
        let error = match line.advance(turn).and_then(|()| open_lock(&target, take)) {
            Ok(guard) => return Ok(guard),
            Err(error) => error,
        };
        if !lock_is_busy(&error) || wait.is_none() {
            return Err(error);
        }
        let delay = LOCK_STEP.min(deadline.saturating_duration_since(Instant::now()));
        #[cfg(target_os = "linux")]
        UiLockBudget::record_delay(proof, delay);
        if delay.is_zero() {
            return Err(error);
        }
        turn = Take::Turn;
        if queues && line.held.is_none() {
            line.ahead = TURNS;
            let _ = line.advance(turn);
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_WAIT.take() {
            hook();
        }
        std::thread::sleep(delay);
    }
}
pub(crate) fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    atomic_write(path, &serde_json::to_vec_pretty(value)?)
}
/// Saves a settings file. Once the new file is in place it counts as saved, even if the last
/// flush failed, so memory and disk agree. The log names only the file kind.
pub(crate) fn write_settings(
    path: &Path,
    value: &impl Serialize,
    path_kind: &str,
) -> io::Result<()> {
    match write(path, value) {
        Err(error) if is_written_not_durable(&error) => {
            crate::listener::log(&format!(
                "settings operation=write path_kind={path_kind} kind={:?} os={:?} status=written_not_durable",
                error.kind(),
                os_code(&error)
            ));
            Ok(())
        }
        result => result,
    }
}
struct Temp {
    path: std::path::PathBuf,
    file: Option<fs::File>,
    _parent: Parent,
}
impl Drop for Temp {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteStage {
    Flush,
    Replace,
    Published,
}

#[cfg(windows)]
fn temporary(
    path: &Path,
    bytes: &[u8],
    check: &mut impl FnMut(WriteStage) -> io::Result<()>,
    parent: Parent,
) -> io::Result<Temp> {
    let name = parent.path.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        super::device::random_id()?
    ));
    let file = retry_sharing_violation(|| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&name)
            .map_err(|e| op_error("temporary create", &name, e))
    })?;
    let mut temp = Temp {
        path: name,
        file: Some(file),
        _parent: parent,
    };
    let file = temp.file.as_mut().unwrap();
    file.write_all(bytes)
        .map_err(|e| op_error("temporary write", &temp.path, e))?;
    check(WriteStage::Flush)?;
    file.sync_all()
        .map_err(|e| op_error("temporary sync", &temp.path, e))?;
    temp.file.take();
    Ok(temp)
}
pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_checked(path, bytes, |_| Ok(()))
}

pub(super) fn atomic_replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (temp, target) = stage_write(path, bytes, &mut |_| Ok(()), false)?;
    crate::platform::replace_file(&temp.path, &target)
}

pub(crate) fn atomic_write_checked(
    path: &Path,
    bytes: &[u8],
    mut check: impl FnMut(WriteStage) -> io::Result<()>,
) -> io::Result<()> {
    let (temp, target) = stage_write(path, bytes, &mut check, true)?;
    crate::platform::replace_file(&temp.path, &target)?;
    check(WriteStage::Published)
}

fn stage_write(
    path: &Path,
    bytes: &[u8],
    check: &mut impl FnMut(WriteStage) -> io::Result<()>,
    create: bool,
) -> io::Result<(Temp, std::path::PathBuf)> {
    #[cfg(all(test, target_os = "linux"))]
    super::speech_sessions::tests::interrupt(path, None)?;
    let temp = temporary(path, bytes, check, open_parent(path, create)?)?;
    #[cfg(all(test, target_os = "linux", feature = "asr-runtime"))]
    if path.parent().is_some_and(|p| p.ends_with("input")) {
        crate::service::speech::proofs::crash(path, "input");
    }
    #[cfg(windows)]
    let target = path.to_owned();
    #[cfg(unix)]
    let target = temp
        ._parent
        .path
        .join(path.file_name().ok_or_else(|| invalid("Missing name"))?);
    check(WriteStage::Replace)?;
    Ok((temp, target))
}

#[cfg(all(test, target_os = "linux"))]
type BindingParentSync = Box<dyn FnOnce(&fs::File) -> io::Result<()>>;
#[cfg(all(test, target_os = "linux"))]
type ReplaceParentSync = Box<dyn FnOnce(&Path) -> io::Result<()>>;
#[cfg(all(test, target_os = "linux"))]
thread_local! {
    pub(super) static BINDING_PARENT_SYNC: Cell<Option<BindingParentSync>> = const { Cell::new(None) };
    pub(crate) static REPLACE_PARENT_SYNC: Cell<Option<ReplaceParentSync>> = const { Cell::new(None) };
}

/// Fails the folder flush after the next replacement on this thread, and checks that it was reached.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn with_failed_final_flush<T>(run: impl FnOnce() -> T) -> T {
    REPLACE_PARENT_SYNC.set(Some(Box::new(|_| {
        Err(io::Error::from_raw_os_error(libc::EIO))
    })));
    let result = run();
    assert!(REPLACE_PARENT_SYNC.take().is_none());
    result
}

/// Runs `run` while no file can be created or replaced directly in `folder`.
/// Returns None for root, which ignores folder permissions.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn with_read_only_folder<T>(folder: &Path, run: impl FnOnce() -> T) -> Option<T> {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return None;
    }
    let original = fs::metadata(folder).unwrap().permissions();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    let result = run();
    fs::set_permissions(folder, original).unwrap();
    Some(result)
}

#[cfg(all(test, any(windows, target_os = "linux")))]
pub(super) fn publish_rename_checked(
    path: &Path,
    bytes: &[u8],
    cap: u64,
    mut check: impl FnMut(WriteStage) -> io::Result<()>,
    occupied: impl FnOnce(Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    use super::meeting_router::inputs::Snapshot;
    let (temp, target) = stage_write(path, bytes, &mut check, true)?;
    #[cfg(windows)]
    let moved = crate::platform::publish_file(&temp.path, &target);
    #[cfg(target_os = "linux")]
    let moved = rename_noreplace(&temp.path, &target);
    #[cfg(target_os = "linux")]
    let parent = temp
        ._parent
        ._pins
        .last()
        .ok_or(io::ErrorKind::InvalidInput)?;
    let published = match moved {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            #[cfg(target_os = "linux")]
            let current = Snapshot::read_child(parent, &target, cap)?;
            #[cfg(not(target_os = "linux"))]
            let current = Snapshot::read_file(&target, cap)?;
            occupied(current)?;
            false
        }
        Err(error) => return Err(error),
    };
    #[cfg(target_os = "linux")]
    if !published {
        let _ = fs::remove_file(&temp.path);
    }
    #[cfg(target_os = "linux")]
    BINDING_PARENT_SYNC
        .take()
        .map_or_else(|| parent.sync_all(), |sync| sync(parent))?;
    if published {
        check(WriteStage::Published)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from =
        CString::new(from.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Stable FNV-1a over length-delimited UTF-8 parts, independent of Rust's default hasher.
pub(super) fn fingerprint(parts: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for part in parts {
        let part = part.as_ref();
        for byte in (part.len() as u64)
            .to_le_bytes()
            .into_iter()
            .chain(part.bytes())
        {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    format!("{hash:016x}")
}

/// Publish a flushed immutable file with a write-through rename that refuses replacement.
pub(crate) fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish_artifact(path, bytes, false, false).map(drop)
}

#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    fs::File::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

pub(super) fn publish_artifact(
    path: &Path,
    bytes: &[u8],
    replace: bool,
    stamped: bool,
) -> io::Result<Option<String>> {
    use super::meeting_router::inputs::Snapshot;
    let mut temp = temporary(path, bytes, &mut |_| Ok(()), checked_parent(path)?)?;
    #[cfg(windows)]
    let target = path.to_owned();
    #[cfg(unix)]
    let target = temp
        ._parent
        .path
        .join(path.file_name().ok_or_else(|| invalid("Missing name"))?);
    #[cfg(windows)]
    if stamped {
        temp.file = Snapshot::open_file_live(&temp.path).ok();
    }
    if replace {
        crate::platform::replace_file(&temp.path, &target)?;
    } else {
        #[cfg(test)]
        publish_fault::fail_before_link(path)?;
        crate::platform::publish_file(&temp.path, &target)?;
        #[cfg(test)]
        publish_fault::fail_after_link(path)?;
    }
    let staged = temp.file.take();
    drop(temp);
    let stamp = staged
        .filter(|_| stamped)
        .and_then(|file| Snapshot::stamp(&file).ok());
    Ok(stamp)
}

#[cfg(test)]
pub(super) mod publish_fault {
    use std::{cell::Cell, io, path::Path};
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fault {
        BeforeLink,
        AfterLink,
    }
    thread_local! { static FAULT: Cell<Option<Fault>> = const { Cell::new(None) }; }
    /// Arm a one-shot post-link publication failure for the next meeting record.
    pub(crate) fn arm() {
        FAULT.set(Some(Fault::AfterLink));
    }
    pub(crate) fn arm_before_link() {
        FAULT.set(Some(Fault::BeforeLink));
    }
    fn targeted(path: &Path) -> bool {
        let retained_blob = path.extension().is_some_and(|name| name == "blob")
            && path.parent().and_then(Path::parent).is_some_and(|dir| {
                dir.file_name().is_some_and(|name| name == "retained-v1")
                    && dir
                        .parent()
                        .is_some_and(|state| state.file_name().is_some_and(|name| name == "state"))
            });
        if retained_blob {
            return true;
        }
        if path.extension().is_none_or(|name| name != "json") {
            return false;
        }
        let meeting_record = path.parent().is_some_and(|parent| {
            parent
                .file_name()
                .is_some_and(|name| name == "meeting-parts")
        });
        let state_journal = path.parent().and_then(Path::parent).is_some_and(|device| {
            device
                .file_name()
                .is_some_and(|name| super::super::device::valid_id(&name.to_string_lossy()))
                && device
                    .parent()
                    .is_some_and(|state| state.file_name().is_some_and(|name| name == "state"))
        });
        meeting_record || state_journal
    }
    fn fail(path: &Path, fault: Fault, message: &'static str) -> io::Result<()> {
        if FAULT.get() == Some(fault) && targeted(path) {
            FAULT.set(None);
            return Err(io::Error::other(message));
        }
        Ok(())
    }
    pub(crate) fn fail_before_link(path: &Path) -> io::Result<()> {
        fail(
            path,
            Fault::BeforeLink,
            "simulated pre-link publish failure",
        )
    }
    /// Fail after the destination link succeeds, modelling a parent-directory
    /// sync failure. The linked record stays; the caller owns cleanup.
    pub(crate) fn fail_after_link(path: &Path) -> io::Result<()> {
        fail(
            path,
            Fault::AfterLink,
            "simulated post-link publish failure",
        )
    }
}

/// Windows scanners and sync clients can briefly deny sharing. Other errors fail immediately.
pub(crate) fn retry_sharing_violation<T>(
    mut action: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    for attempt in 0..5 {
        match action() {
            Err(error) if matches!(os_code(&error), Some(32 | 33)) && attempt < 4 => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            result => return result,
        }
    }
    unreachable!()
}
pub(super) fn reject_reparse(path: &Path) -> io::Result<()> {
    for part in path.ancestors() {
        if super::file_reads::reparse_checked(part) {
            continue;
        }
        match fs::symlink_metadata(part) {
            Ok(meta) if crate::platform::linked(&meta) => {
                return Err(linked_path());
            }
            Ok(_) => super::file_reads::mark_reparse_ok(part),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
pub(crate) fn read_bounded(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    let _read = super::idle_pass::Span::begin("store_reads");
    reject_reparse(path)?;
    let read = || super::file_reads::read(path, cap).map(|bytes| bytes.to_vec());
    if super::file_reads::refreshing() {
        read()
    } else {
        retry_sharing_violation(read)
    }
}

pub(crate) fn checked_parent(path: &Path) -> io::Result<Parent> {
    open_parent(path, true)
}

#[cfg(target_os = "linux")]
pub(super) fn checked_parent_existing(path: &Path) -> io::Result<Parent> {
    open_parent(path, false)
}

#[cfg(unix)]
fn open_parent(path: &Path, create: bool) -> io::Result<Parent> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
    };
    let parent = std::path::absolute(path.parent().ok_or_else(|| invalid("Missing parent"))?)?;
    if path
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(invalid("INVALID_STATE_PATH"));
    }
    let mut pins = vec![fs::File::open("/")?];
    for component in parent.components() {
        let std::path::Component::Normal(name) = component else {
            continue;
        };
        let name = CString::new(name.as_bytes()).map_err(|_| invalid("Invalid path"))?;
        let fd = pins
            .last()
            .ok_or_else(|| invalid("Missing parent"))?
            .as_raw_fd();
        // Resolve each component relative to its pinned ancestor, refusing symlinks.
        let open = || unsafe {
            libc::openat(
                fd,
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        let mut child = open();
        if create && child < 0 && io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
            if unsafe { libc::mkdirat(fd, name.as_ptr(), 0o700) } < 0
                && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
            {
                return Err(io::Error::last_os_error());
            }
            child = open();
        }
        if child < 0 {
            return Err(io::Error::last_os_error());
        }
        pins.push(unsafe { fs::File::from_raw_fd(child) });
    }
    // /proc/self/fd keeps all subsequent operations anchored to the pinned directory.
    let pinned = Path::new("/proc/self/fd").join(
        pins.last()
            .ok_or_else(|| invalid("Missing parent"))?
            .as_raw_fd()
            .to_string(),
    );
    Ok(Parent {
        path: pinned,
        _pins: pins,
    })
}
/// A turn unlinked between open and flock no longer holds a place, so it counts as busy.
#[cfg(unix)]
fn open_lock(path: &Path, take: Take) -> io::Result<LockGuard> {
    use std::os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let file = fs::OpenOptions::new()
        .create(take != Take::TurnIfPresent)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Unsafe lock file"));
    }
    let mode = if take == Take::Reader {
        libc::LOCK_SH
    } else {
        libc::LOCK_EX
    };
    if unsafe { libc::flock(file.as_raw_fd(), mode | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let guard = LockGuard(file);
    let turn = matches!(take, Take::Turn | Take::TurnIfPresent);
    if turn && guard.metadata()?.nlink() == 0 {
        return Err(io::Error::from_raw_os_error(libc::EWOULDBLOCK));
    }
    Ok(guard)
}
#[cfg(unix)]
fn temporary(
    path: &Path,
    bytes: &[u8],
    check: &mut impl FnMut(WriteStage) -> io::Result<()>,
    parent: Parent,
) -> io::Result<Temp> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = parent.path.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        super::device::random_id()?
    ));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&name)?;
    let mut temp = Temp {
        path: name,
        file: Some(file),
        _parent: parent,
    };
    let file = temp.file.as_mut().unwrap();
    #[cfg(all(test, target_os = "linux"))]
    super::speech_sessions::tests::interrupt(path, Some(file))?;
    file.write_all(bytes)?;
    check(WriteStage::Flush)?;
    file.sync_all()?;
    Ok(temp)
}

#[cfg(all(test, unix))]
mod unix_tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn writer_acquires_the_lock_after_a_brief_hold() {
        use std::{sync::mpsc, thread, time::Duration};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        let held = super::lock(&path).unwrap();
        let (ready, wait_for_writer) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(move || {
                wait_for_writer.recv().unwrap();
                thread::sleep(Duration::from_millis(75));
                drop(held);
            });
            ready.send(()).unwrap();
            let _writer = super::lock(&path).expect("lock should be free within the retry budget");
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writer_returns_would_block_when_the_lock_outlasts_the_retry_budget() {
        use std::{io::ErrorKind, time::Instant};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        let _held = super::lock(&path).unwrap();
        let start = Instant::now();
        let error = super::lock(&path).expect_err("lock stays held through every attempt");

        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert_eq!(error.raw_os_error(), Some(libc::EWOULDBLOCK));
        assert!(start.elapsed() >= super::UiLockBudget::TOTAL);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lock_proof_leaves_out_locks_taken_by_other_threads() {
        use super::UiLockBudget;

        let root = tempfile::tempdir().unwrap();
        let (own, other) = (root.path().join("own.lock"), root.path().join("other.lock"));
        UiLockBudget::start_proof();
        std::thread::scope(|scope| {
            scope.spawn(|| drop(super::lock(&other).unwrap()));
        });
        drop(super::lock(&own).unwrap());
        let proof = UiLockBudget::take_proof();
        assert_eq!(
            proof.iter().map(|p| p.lock.as_str()).collect::<Vec<_>>(),
            ["own.lock"]
        );
    }

    #[test]
    fn guard_drop_releases_lock_while_a_process_is_starting() {
        use std::{
            io::{Read, Write},
            os::unix::{net::UnixStream, process::CommandExt},
            process::Command,
        };

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        let guard = super::lock(&path).unwrap();
        let (mut forked, child_forked) = UnixStream::pair().unwrap();
        let (mut finish, child_finish) = UnixStream::pair().unwrap();
        let starting = std::thread::spawn(move || {
            let mut command = Command::new("true");
            unsafe {
                command.pre_exec(move || {
                    (&child_forked).write_all(&[1])?;
                    (&child_finish).read_exact(&mut [0])
                });
            }
            command.status().unwrap()
        });
        forked.read_exact(&mut [0]).unwrap();
        drop(guard);
        let reacquired = super::try_lock(&path);
        finish.write_all(&[1]).unwrap();
        assert!(starting.join().unwrap().success());
        assert!(
            reacquired.is_ok(),
            "lock must be released on guard drop even while a forked child holds the fd"
        );
    }

    #[test]
    fn parent_traversal_is_rejected_before_opening_directories() {
        let error = super::checked_parent(std::path::Path::new(
            "/tmp/../sidenote-traversal-proof/file.json",
        ))
        .err()
        .expect("parent traversal must be rejected");
        assert_eq!(super::message(&error), Some("INVALID_STATE_PATH"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn write_marks_parent_sync_failure_after_rename_with_kind_and_os_code() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        super::write(&path, &serde_json::json!({ "value": "old" })).unwrap();

        super::REPLACE_PARENT_SYNC.set(Some(Box::new(|_| {
            Err(std::io::Error::from_raw_os_error(libc::EIO))
        })));
        let error = super::write(&path, &serde_json::json!({ "value": "new" }))
            .expect_err("parent sync failure must still be reported as an error");

        assert!(super::REPLACE_PARENT_SYNC.take().is_none());
        assert!(super::is_written_not_durable(&error));
        assert_eq!(
            error.kind(),
            std::io::Error::from_raw_os_error(libc::EIO).kind()
        );
        assert_eq!(super::os_code(&error), Some(libc::EIO));
        let saved: serde_json::Value = super::read(&path).unwrap();
        assert_eq!(saved["value"], "new");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn write_does_not_mark_failure_before_rename() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        std::fs::create_dir(&path).unwrap();

        let error = super::write(&path, &serde_json::json!({ "value": "new" }))
            .expect_err("renaming a file over a directory must fail");

        assert!(!super::is_written_not_durable(&error));
        assert!(path.is_dir());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn publish_rename_checked_unlinks_staged_file_before_parent_sync_on_matching_occupant() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("marker");
        std::fs::write(&path, b"matching").unwrap();
        let observed = root.path().to_path_buf();
        let (sync_seen, rx) = std::sync::mpsc::channel();
        super::BINDING_PARENT_SYNC.set(Some(Box::new(move |_| {
            let mut entries = std::fs::read_dir(&observed)?
                .map(|entry| Ok(entry?.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            entries.sort();
            sync_seen.send(entries).unwrap();
            Ok(())
        })));

        super::publish_rename_checked(
            &path,
            b"matching",
            64,
            |_| Ok(()),
            |current| {
                assert_eq!(current, b"matching");
                Ok(())
            },
        )
        .unwrap();

        assert!(super::BINDING_PARENT_SYNC.take().is_none());
        assert_eq!(rx.recv().unwrap(), vec![std::ffi::OsString::from("marker")]);
        assert_eq!(std::fs::read(&path).unwrap(), b"matching");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn publish_rename_checked_keeps_parent_sync_error_on_matching_occupant() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("marker");
        std::fs::write(&path, b"matching").unwrap();
        let observed = root.path().to_path_buf();
        super::BINDING_PARENT_SYNC.set(Some(Box::new(move |_| {
            let entries = std::fs::read_dir(&observed)?
                .map(|entry| Ok(entry?.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            assert_eq!(entries, vec![std::ffi::OsString::from("marker")]);
            Err(std::io::Error::from_raw_os_error(libc::EIO))
        })));

        let error = super::publish_rename_checked(
            &path,
            b"matching",
            64,
            |_| Ok(()),
            |current| {
                assert_eq!(current, b"matching");
                Ok(())
            },
        )
        .expect_err("parent sync failure must be returned");

        assert!(super::BINDING_PARENT_SYNC.take().is_none());
        assert_eq!(error.raw_os_error(), Some(libc::EIO));
        assert_eq!(
            error.kind(),
            std::io::Error::from_raw_os_error(libc::EIO).kind()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"matching");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn publish_rename_checked_leaves_mismatching_occupant_untouched() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("marker");
        std::fs::write(&path, b"existing").unwrap();
        super::BINDING_PARENT_SYNC.set(Some(Box::new(|_| {
            panic!("parent sync must not run when occupant does not match")
        })));

        let error = super::publish_rename_checked(
            &path,
            b"replacement",
            64,
            |_| Ok(()),
            |current| {
                assert_eq!(current, b"existing");
                Err(super::invalid("mismatch"))
            },
        )
        .expect_err("mismatching occupant must fail");

        assert!(super::BINDING_PARENT_SYNC.take().is_some());
        assert_eq!(super::message(&error), Some("mismatch"));
        let entries = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec![std::ffi::OsString::from("marker")]);
        assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    #[test]
    fn guard_drop_releases_lock() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("guard.lock");
        let guard = super::lock(&path).unwrap();
        let err = super::try_lock(&path).expect_err("held lock must reject try_lock");
        assert!(
            err.kind() == io::ErrorKind::WouldBlock
                || (cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33)))
        );
        drop(guard);
        let _reacquired = super::try_lock(&path).expect("try_lock must succeed after guard drop");
    }
    #[test]
    fn busy_defers_but_other_settings_errors_propagate() {
        assert_eq!(defer_busy(Ok(true)).unwrap(), Some(true));
        assert_eq!(
            defer_busy::<bool>(Err(io::ErrorKind::WouldBlock.into())).unwrap(),
            None
        );
        assert_eq!(
            defer_busy::<bool>(Err(io::ErrorKind::InvalidData.into()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    #[test]
    fn sharing_retry_attempts_are_bounded_and_other_errors_fail_immediately() {
        for code in [32, 33, 5, 2] {
            let mut attempts = 0;
            let error = retry_sharing_violation::<()>(|| {
                attempts += 1;
                Err(io::Error::from_raw_os_error(code))
            })
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
            assert_eq!(attempts, if matches!(code, 32 | 33) { 5 } else { 1 });
        }
    }
    #[test]
    fn linked_path_preserves_message_and_kind() {
        let error = linked_path();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(is_linked_path(&error));
        assert_eq!(
            message(&error),
            Some("Linked state paths are not supported")
        );

        let denied = linked_path_with_kind(io::ErrorKind::PermissionDenied);
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        assert!(is_linked_path(&denied));
        assert_eq!(
            message(&denied),
            Some("Linked state paths are not supported")
        );

        let plain = invalid("Other error");
        assert!(!is_linked_path(&plain));
        assert_eq!(message(&plain), Some("Other error"));
    }

    #[test]
    fn sharing_retry_returns_the_first_success_after_a_released_handle() {
        // Deterministic replacement for a thread that released a real handle after 75 ms,
        // which raced the 200 ms retry budget on a loaded machine.
        for code in [32, 33] {
            let mut attempts = 0;
            let value = retry_sharing_violation(|| {
                attempts += 1;
                if attempts < 3 {
                    Err(io::Error::from_raw_os_error(code))
                } else {
                    Ok(attempts)
                }
            })
            .unwrap();
            assert_eq!((value, attempts), (3, 3));
        }
    }
    #[test]
    fn op_error_names_stage_code_and_file_name_without_parent_path() {
        let path = Path::new("/secret/user/dir/target.json");
        let source = io::Error::from_raw_os_error(5);
        let expected_kind = source.kind();
        let err = op_error("MoveFileExW replace", path, source);
        assert_eq!(err.kind(), expected_kind);
        assert_eq!(os_code(&err), Some(5));
        let text = err.to_string();
        assert!(text.contains("MoveFileExW replace"));
        assert!(text.contains("[target.json]"));
        assert!(text.contains("(os 5)"));
        assert!(!text.contains("secret"));
        assert!(!text.contains("user"));
        let outer = op_error("outer stage", Path::new("/other/name.tmp"), err);
        let outer_text = outer.to_string();
        assert!(outer_text.contains("MoveFileExW replace"));
        assert!(!outer_text.contains("outer stage"));
        let published = written_not_durable(outer);
        assert!(is_written_not_durable(&published));
        assert_eq!(os_code(&published), Some(5));
    }
    #[test]
    fn sharing_retry_handles_wrapped_op_errors() {
        let path = Path::new("state.json");
        let mut attempts = 0;
        let value = retry_sharing_violation(|| {
            attempts += 1;
            if attempts < 3 {
                Err(op_error(
                    "temporary create",
                    path,
                    io::Error::from_raw_os_error(32),
                ))
            } else {
                Ok(attempts)
            }
        })
        .unwrap();
        assert_eq!((value, attempts), (3, 3));
        let mut attempts = 0;
        let err = retry_sharing_violation::<()>(|| {
            attempts += 1;
            Err(op_error(
                "replace_open_file rename",
                path,
                io::Error::from_raw_os_error(5),
            ))
        })
        .unwrap_err();
        assert_eq!(attempts, 1);
        assert_eq!(os_code(&err), Some(5));
        assert!(err.to_string().contains("replace_open_file rename"));
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
        sync::{Mutex, mpsc},
        thread,
    };

    const CHILD_LOCK: &str = "SIDENOTE_TURN_CHILD_LOCK";

    fn before_wait(hook: impl FnOnce() + 'static) {
        BEFORE_WAIT.set(Some(Box::new(hook)));
    }

    /// Runs `action` and fails if this thread had to wait for a lock.
    fn without_waiting<T>(action: impl FnOnce() -> T) -> T {
        before_wait(|| panic!("the lock waited"));
        let result = action();
        assert!(BEFORE_WAIT.take().is_some());
        result
    }

    /// The holder lets go only once the save has found the lock busy after [`LOCK_WAIT`] ran out.
    #[test]
    fn a_background_save_outlasts_a_writer_slower_than_the_ui_wait() {
        use crate::core::note_pictures::{LOCK_REL, NotePicturesStore};

        let root = tempfile::tempdir().unwrap();
        let store = NotePicturesStore::new(root.path().to_owned());
        store.link("first", "meeting:a").unwrap();
        let held = lock(&root.path().join(LOCK_REL)).unwrap();
        before_wait(move || {
            thread::sleep(LOCK_WAIT);
            before_wait(move || drop(held));
        });
        store.link("second", "meeting:b").unwrap();
        assert!(BEFORE_WAIT.take().is_none());
        let saved = store.load().unwrap();
        assert_eq!(saved.note_of("first"), Some("meeting:a"));
        assert_eq!(saved.note_of("second"), Some("meeting:b"));
    }

    fn files(root: &Path) -> Vec<String> {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// Every waiter stops just before its first sleep until it is told to go on, so signals alone
    /// order the threads. The lock is free when the holder asks again: without a queue it gets the
    /// lock at once, ahead of the last waiter.
    #[test]
    fn waiting_writers_go_before_a_holder_that_asks_again() {
        for waiters in 1..=TURNS {
            let root = tempfile::tempdir().unwrap();
            let path = &root.path().join("writer.lock");
            let order = &Mutex::new(Vec::new());
            let held = lock(path).unwrap();
            thread::scope(|scope| {
                let mut waiting = Vec::new();
                for waiter in 1..=waiters {
                    let (ready, is_ready) = mpsc::channel();
                    let (go, may_go) = mpsc::channel::<()>();
                    let (done, is_done) = mpsc::channel();
                    scope.spawn(move || {
                        before_wait(move || {
                            ready.send(()).unwrap();
                            let _ = may_go.recv();
                        });
                        let guard = lock(path).unwrap();
                        order.lock().unwrap().push(waiter);
                        drop(guard);
                        let _ = done.send(());
                    });
                    is_ready.recv().unwrap();
                    waiting.push((go, is_done));
                }
                drop(held);
                let (last_go, last_done) = waiting.pop().unwrap();
                for (go, is_done) in waiting {
                    go.send(()).unwrap();
                    is_done.recv().unwrap();
                }
                before_wait(move || {
                    last_go.send(()).unwrap();
                    let _ = last_done.recv();
                });
                let again = lock(path).unwrap();
                order.lock().unwrap().push(0);
                drop(again);
                drop(BEFORE_WAIT.take());
            });
            let expected: Vec<_> = (1..=waiters).chain([0]).collect();
            assert_eq!(*order.lock().unwrap(), expected);
            assert_eq!(files(root.path()), ["writer.lock"]);
        }
    }

    /// Does nothing unless the test below starts it as a second process.
    #[test]
    fn waiting_child() {
        let Some(path) = std::env::var_os(CHILD_LOCK) else {
            return;
        };
        before_wait(|| {
            println!("child is waiting");
            io::stdin().read_line(&mut String::new()).unwrap();
        });
        drop(lock(Path::new(&path)).unwrap());
        println!("child was served");
    }

    #[test]
    fn a_waiting_process_goes_before_a_holder_that_asks_again() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        let held = lock(&path).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "core::store_io::turn_tests::waiting_child",
                "--nocapture",
            ])
            .env(CHILD_LOCK, &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap().contains("child is waiting")));
        drop(held);
        before_wait(move || {
            input.write_all(b"go\n").unwrap();
            assert!(lines.any(|line| line.unwrap().contains("child was served")));
            for line in lines {
                line.unwrap();
            }
        });
        let again = lock(&path).unwrap();
        let passed_the_child = BEFORE_WAIT.take().is_some();
        drop(again);
        let status = child.wait().unwrap();
        assert!(!passed_the_child);
        assert!(status.success());
    }

    #[test]
    fn try_lock_and_readers_never_wait_behind_a_waiting_writer() {
        let root = tempfile::tempdir().unwrap();
        let path = &root.path().join("writer.lock");
        let first = shared_lock(path).unwrap();
        thread::scope(|scope| {
            let (ready, is_ready) = mpsc::channel();
            let (go, may_go) = mpsc::channel::<()>();
            let writer = scope.spawn(move || {
                before_wait(move || {
                    ready.send(()).unwrap();
                    let _ = may_go.recv();
                });
                lock(path).map(drop)
            });
            is_ready.recv().unwrap();
            without_waiting(|| {
                let second = shared_lock(path).unwrap();
                assert!(lock_is_busy(&try_lock(path).unwrap_err()));
                drop((first, second));
                drop(try_lock(path).unwrap());
            });
            go.send(()).unwrap();
            writer.join().unwrap().unwrap();
        });
    }

    #[test]
    fn a_writer_that_gives_up_leaves_no_place_behind() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        let held = lock(&path).unwrap();
        assert!(lock_is_busy(&lock(&path).unwrap_err()));
        assert_eq!(files(root.path()), ["writer.lock"]);
        drop(held);
        drop(without_waiting(|| lock(&path).unwrap()));
    }

    #[test]
    fn a_place_left_by_a_crash_is_free_and_an_unusable_one_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        fs::write(root.path().join("writer.lock.turn2.lock"), []).unwrap();
        drop(without_waiting(|| lock(&path).unwrap()));
        assert_eq!(files(root.path()), ["writer.lock"]);
        fs::create_dir(root.path().join("writer.lock.turn1.lock")).unwrap();
        let held = without_waiting(|| lock(&path).unwrap());
        assert!(lock_is_busy(&lock(&path).unwrap_err()));
        drop(held);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_that_takes_no_new_files_still_locks() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("writer.lock");
        drop(lock(&path).unwrap());
        let _ = with_read_only_folder(root.path(), || {
            let held = without_waiting(|| lock(&path).unwrap());
            assert!(lock_is_busy(&lock(&path).unwrap_err()));
            drop(held);
        });
    }
}
