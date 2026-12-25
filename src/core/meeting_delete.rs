//! Explicit ownership for local meeting recycling.
pub use super::store_io::WriteStage;
use super::{failure::AtStage, file_reads, meeting_parts::Part, store_io};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub relative: PathBuf,
    identity: [u64; 2],
}

#[derive(Debug, Deserialize, Serialize)]
pub struct HexInput {
    pub relative: PathBuf,
    pub bytes: u64,
    pub hash: String,
    pub directory: bool,
}

pub struct Inventory {
    pub ids: BTreeSet<String>,
    pub members: Vec<Member>,
    pub hex_inputs: Vec<HexInput>,
}

#[derive(Deserialize)]
struct Session {
    id: String,
    parts: Vec<Part>,
}

struct Selection {
    ids: BTreeSet<String>,
    physical: BTreeSet<String>,
    multipart: bool,
}

pub struct Storage {
    meetings: PathBuf,
    state: PathBuf,
}

fn invalid() -> io::Error {
    store_io::invalid("Unsafe or ambiguous meeting storage")
}

fn valid_id(id: &str) -> bool {
    id.len() <= 100
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    store_io::reject_reparse(path)?;
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() || m.is_dir() => Ok(Some(m)),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn identity(_path: &Path, m: &fs::Metadata) -> io::Result<[u64; 2]> {
    use std::os::unix::fs::MetadataExt;
    if m.is_file() && m.nlink() != 1 {
        return Err(invalid());
    }
    Ok([m.dev(), m.ino()])
}

#[cfg(windows)]
fn windows_file_info(
    file: &fs::File,
) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(windows)]
fn identity(path: &Path, m: &fs::Metadata) -> io::Result<[u64; 2]> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = windows_file_info(&file)?;
    if info.dwFileAttributes & 0x400 != 0 {
        return Err(store_io::linked_path());
    }
    if m.is_file() && info.nNumberOfLinks != 1 {
        return Err(invalid());
    }
    Ok([
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ])
}

fn open_hex_file(path: &Path) -> io::Result<fs::File> {
    let file = super::meeting_router::inputs::Snapshot::open_file(path)?;
    // Check the handle used for the fingerprint, since the path can change after discovery.
    #[cfg(windows)]
    if windows_file_info(&file)?.nNumberOfLinks != 1 {
        return Err(invalid());
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn volume(path: &Path, _: [u64; 2]) -> io::Result<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let mut info: libc::statx = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::statx(
            libc::AT_FDCWD,
            path.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            libc::STATX_MNT_ID,
            &mut info,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if info.stx_mask & libc::STATX_MNT_ID == 0 {
        return Err(invalid());
    }
    Ok(info.stx_mnt_id)
}

#[cfg(not(target_os = "linux"))]
fn volume(_: &Path, identity: [u64; 2]) -> io::Result<u64> {
    Ok(identity[0])
}

fn same_volume(expected: u64, actual: u64) -> io::Result<()> {
    if actual != expected {
        return Err(io::ErrorKind::CrossesDevices.into());
    }
    Ok(())
}

fn inspect(path: &Path, target_volume: u64) -> io::Result<Option<[u64; 2]>> {
    let Some(m) = metadata(path)? else {
        return Ok(None);
    };
    let key = identity(path, &m)?;
    let mut pending = vec![(path.to_owned(), m, key)];
    while let Some((path, m, key)) = pending.pop() {
        same_volume(target_volume, volume(&path, key)?)?;
        if m.is_dir() {
            for entry in fs::read_dir(path)? {
                let path = entry?.path();
                let m = metadata(&path)?.ok_or_else(invalid)?;
                let key = identity(&path, &m)?;
                pending.push((path, m, key));
            }
        }
    }
    Ok(Some(key))
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    Ok(serde_json::from_slice(&store_io::read_bounded(
        path,
        file_reads::SUMMARY_MAX,
    )?)?)
}

impl Storage {
    pub fn new(meetings: &Path, state: &Path) -> io::Result<Self> {
        for path in [meetings, state] {
            if path.components().any(|c| c == Component::ParentDir)
                || !metadata(path)?.is_some_and(|m| m.is_dir())
            {
                return Err(invalid());
            }
        }
        let meetings = fs::canonicalize(meetings)?;
        let state = fs::canonicalize(state)?;
        if meetings.starts_with(&state) || state.starts_with(&meetings) {
            return Err(invalid());
        }
        Ok(Self { meetings, state })
    }

    fn directory_volume(&self, path: &Path) -> io::Result<u64> {
        let m = metadata(path)?
            .filter(fs::Metadata::is_dir)
            .ok_or_else(invalid)?;
        volume(path, identity(path, &m)?)
    }

    fn volume(&self) -> io::Result<u64> {
        self.directory_volume(&self.state)
    }

    fn state_path(&self, relative: &Path) -> io::Result<PathBuf> {
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(invalid());
        }
        Ok(self.state.join(relative))
    }

    fn selection(&self, id: &str) -> io::Result<Selection> {
        if !valid_id(id) {
            return Err(invalid());
        }
        let records = self.state.join("local/meeting-parts");
        let mut sessions = Vec::new();
        if metadata(&records)?.is_some() {
            for entry in fs::read_dir(&records)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let session: Session = read(&path)?;
                if !valid_id(&session.id)
                    || path.file_stem().and_then(|s| s.to_str()) != Some(session.id.as_str())
                    || session.parts.iter().any(|p| !valid_id(&p.id))
                {
                    return Err(invalid());
                }
                sessions.push(session);
            }
        }
        let mut ids = BTreeSet::from([id.to_owned()]);
        let mut physical = BTreeSet::new();
        let aggregate = PathBuf::from("local/meeting-inputs").join(id);
        let session = sessions.iter().find(|s| s.id == id);
        if let Some(session) = session {
            for part in &session.parts {
                if !physical.insert(part.id.clone()) {
                    return Err(invalid());
                }
                ids.insert(part.id.clone());
            }
            if !physical.contains(id) && metadata(&self.meetings.join(id))?.is_some() {
                return Err(invalid());
            }
        } else {
            if metadata(&self.state.join(aggregate))?.is_some() {
                return Err(invalid());
            }
            physical.insert(id.to_owned());
        }
        if sessions
            .iter()
            .filter(|s| s.id != id)
            .any(|s| ids.contains(&s.id) || s.parts.iter().any(|p| ids.contains(&p.id)))
        {
            return Err(invalid());
        }
        Ok(Selection {
            ids,
            physical,
            multipart: session.is_some(),
        })
    }

    /// End only the pause that was offered, under the same claims as recycling.
    pub fn end_paused(
        &self,
        id: &str,
        parts: &[Part],
    ) -> io::Result<super::meeting_parts::Meeting> {
        use super::meeting_parts::{Meeting, Phase};
        let selected = self.selection(id)?;
        let _claims = self.claims(&selected.ids)?;
        let record = self
            .state
            .join("local/meeting-parts")
            .join(format!("{id}.json"));
        let _lock = MeetingClaim::try_lock(&record.with_extension("lock"))?;
        let mut saved: Meeting = read(&record)?;
        if saved.id != id
            || saved.phase != Phase::Paused
            || saved.pending_start_ms.is_some()
            || saved.parts != parts
            || saved
                .parts
                .iter()
                .any(|part| !selected.physical.contains(&part.id))
            || read_suppression(&self.state)?.contains_key(id)
        {
            return Err(invalid());
        }
        saved.phase = Phase::Ended;
        store_io::write(&record, &saved)?;
        Ok(saved)
    }

    pub fn inventory(&self, id: &str) -> io::Result<Inventory> {
        self.inventory_selected(id, self.selection(id)?)
            .map_err(|failure| failure.source)
    }

    fn inventory_selected(&self, id: &str, selection: Selection) -> DeleteIo<Inventory> {
        use DeleteStage::{AggregateManifest, MemberInspection};
        let Selection {
            ids,
            physical,
            multipart,
        } = selection;
        let mut inventory = Inventory {
            ids,
            members: Vec::new(),
            hex_inputs: Vec::new(),
        };
        if multipart {
            let aggregate = PathBuf::from("local/meeting-inputs").join(id);
            let manifest = self.state.join(&aggregate).join("manifest.json");
            if metadata(&manifest).staged(AggregateManifest)?.is_some() {
                let _: serde_json::Map<String, serde_json::Value> =
                    read(&manifest).staged(AggregateManifest)?;
            }
            self.member(aggregate, false, &mut inventory.members)
                .staged(MemberInspection)?;
            self.member(
                PathBuf::from("local/meeting-parts").join(format!("{id}.json")),
                true,
                &mut inventory.members,
            )
            .staged(MemberInspection)?;
        }
        for part in physical {
            self.physical(&part, multipart, &mut inventory)?;
        }
        for id in &inventory.ids {
            self.state_members(id, &mut inventory.members)
                .staged(MemberInspection)?;
        }
        Ok(inventory)
    }

    fn physical(&self, id: &str, multipart: bool, inventory: &mut Inventory) -> DeleteIo<()> {
        let root = self.meetings.join(id);
        let stage = DeleteStage::PhysicalManifest;
        if multipart && metadata(&root).staged(stage)?.is_none() {
            return Ok(());
        }
        let manifest = root.join("manifest.json");
        if !multipart || metadata(&manifest).staged(stage)?.is_some() {
            let _: serde_json::Map<String, serde_json::Value> = read(&manifest).staged(stage)?;
        }
        self.fingerprint_hex(Path::new(id), &mut inventory.hex_inputs)
            .map(|_| ())
            .staged(DeleteStage::HexFingerprint)
    }

    fn fingerprint_hex(
        &self,
        relative: &Path,
        entries: &mut Vec<HexInput>,
    ) -> io::Result<(u64, String)> {
        let path = self.meetings.join(relative);
        let m = metadata(&path)?.ok_or_else(invalid)?;
        let mut hash = blake3::Hasher::new();
        let mut bytes = 0_u64;
        if m.is_dir() {
            identity(&path, &m)?;
            let mut children = fs::read_dir(&path)?.collect::<io::Result<Vec<_>>>()?;
            children.sort_by_key(fs::DirEntry::file_name);
            for child in children {
                let name = child.file_name();
                let (size, digest) = self.fingerprint_hex(&relative.join(&name), entries)?;
                bytes = bytes.checked_add(size).ok_or_else(invalid)?;
                hash.update(&serde_json::to_vec(&(name, size, digest))?);
            }
        } else {
            let mut file = open_hex_file(&path)?;
            match file.try_lock_shared() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::WouldBlock.into()),
                Err(fs::TryLockError::Error(error)) => return Err(error),
            }
            bytes = io::copy(&mut file, &mut hash)?;
            if bytes != m.len() {
                return Err(invalid());
            }
        }
        let hash = hash.finalize().to_hex().to_string();
        entries.push(HexInput {
            relative: relative.to_owned(),
            bytes,
            hash: hash.clone(),
            directory: m.is_dir(),
        });
        Ok((bytes, hash))
    }

    fn state_members(&self, id: &str, members: &mut Vec<Member>) -> io::Result<()> {
        for directory in [
            "transcripts",
            "router-work",
            "evidence",
            "joined-transcripts",
        ] {
            let relative = PathBuf::from("local").join(directory).join(id);
            self.member(relative, false, members)?;
        }
        for (directory, ext) in [
            ("router-queue", "json"),
            ("router-queue", "lock"),
            ("router-queue", "completed"),
            ("notes-jobs", "json"),
            ("notes-jobs", "lock"),
            ("draft-summaries", "json"),
            ("draft-outcomes", "json"),
            ("recording-guard", "json"),
            ("probe", "json"),
            ("auto-stop", "json"),
        ] {
            let relative = PathBuf::from("local")
                .join(directory)
                .join(format!("{id}.{ext}"));
            self.member(relative, false, members)?;
        }
        Ok(())
    }

    fn member(
        &self,
        relative: PathBuf,
        required: bool,
        members: &mut Vec<Member>,
    ) -> io::Result<()> {
        let path = self.state_path(&relative)?;
        let volume = self.volume()?;
        if let Some(identity) = inspect(&path, volume)? {
            if metadata(&path)?.is_some_and(|m| m.is_file() != relative.extension().is_some()) {
                return Err(invalid());
            }
            same_volume(
                volume,
                self.directory_volume(path.parent().ok_or_else(invalid)?)?,
            )?;
            members.push(Member { relative, identity });
        } else if required {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Eligibility {
    #[default]
    Ready,
    Recording,
    /// The recorder's state could not be read, so a recording cannot be ruled out.
    StatusUnknown,
    Paused,
    Processing,
    UnsavedNotes,
    Peer,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Phase {
    Deleting,
    Deleted,
    Restoring,
    Restored,
    Purging,
    Purged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveEvent {
    SyncState,
    CreatedRecycleRoot,
    SyncLocal,
    CreatedTransaction,
    SyncRecycleRoot,
    Journal(Phase, WriteStage),
    Suppression(WriteStage),
    Receipt,
    Suppressed,
    Moved(usize),
    Recorded(usize),
    SyncMove(usize, bool),
    Finished(Phase),
    Unhide(WriteStage),
    Unhidden,
    BeforeRemove(usize),
    Removed(usize),
    SyncPurge,
}

macro_rules! delete_stages {
    ($($stage:ident $code:literal $step:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug)]
        pub enum DeleteStage { $($stage),+ }

        impl DeleteStage {
            pub fn details(self) -> (&'static str, &'static str) {
                match self {
                    $(Self::$stage => ($code, $step)),+
                }
            }
            pub fn error(self, source: io::Error) -> DeleteFailure {
                DeleteFailure { stage: self, source }
            }
        }
    };
}

delete_stages! {
    Setup "setup" "open the meeting storage",
    RecycleLock "recycle_lock" "lock the deleted meetings folder",
    Selection "selection" "identify the meeting's files",
    WriterClaims "writer_claims" "lock the meeting's local files",
    EligibilityCheck "eligibility" "check whether the meeting can be deleted",
    JobState "job_state" "check the meeting's notes jobs",
    Queue "queue" "check the meeting's processing queue",
    Settle "settle" "check for pending task updates",
    ScriptLock "script_lock" "check for running notes scripts",
    AggregateManifest "aggregate_manifest" "read the multipart manifest",
    PhysicalManifest "physical_manifest" "read a recording manifest",
    HexFingerprint "hex_fingerprint" "read the meeting's recording files",
    MemberInspection "member_inspection" "inspect the meeting's local files",
    Suppression "suppression" "update the deleted meetings index",
    TransactionDir "transaction_dir" "prepare the deleted meeting folder",
    Journal "journal" "write the delete recovery record",
    Move "move" "move the meeting's local files",
}

pub type DeleteFailure = super::failure::StagedIo<DeleteStage>;
type DeleteIo<T> = Result<T, DeleteFailure>;

#[derive(Debug)]
pub enum DeleteError {
    Refused(Eligibility),
    RefusedBusy(DeleteFailure),
    Failed(DeleteFailure),
    Partial {
        transaction: String,
        failure: DeleteFailure,
    },
}

impl From<DeleteFailure> for DeleteError {
    fn from(failure: DeleteFailure) -> Self {
        Self::Failed(failure)
    }
}

#[derive(Deserialize, Serialize)]
pub struct Receipt {
    pub title: String,
    pub ids: BTreeSet<String>,
    pub deleted_ms: i64,
    pub phase: Phase,
    transaction: String,
    members: Vec<Member>,
    pub hex_inputs: Vec<HexInput>,
    moved: Vec<bool>,
}

type Suppression = BTreeMap<String, String>;
type PlannedMove = (usize, PathBuf, PathBuf, bool);

static VISIBILITY: std::sync::RwLock<u64> = std::sync::RwLock::new(0);

/// Keep the read guard through accepting an Ask event so a deletion cannot interleave
/// with publishing its answer.
pub fn read_visibility() -> std::sync::RwLockReadGuard<'static, u64> {
    VISIBILITY
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn suppression_path(state: &Path) -> PathBuf {
    state.join("local/deleted-meeting-ids.json")
}

fn read_suppression(state: &Path) -> io::Result<Suppression> {
    let path = suppression_path(state);
    decode_suppression(super::meeting_router::inputs::Snapshot::read_file(
        &path,
        file_reads::SUMMARY_MAX,
    ))
}

fn decode_suppression(bytes: io::Result<Vec<u8>>) -> io::Result<Suppression> {
    match bytes {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Suppression::new()),
        Err(e) => Err(e),
    }
}

pub fn suppressed_ids(state: &Path) -> io::Result<BTreeSet<String>> {
    let ids = read_suppression(state).inspect_err(|error| {
        file_reads::error(&suppression_path(state), error);
    })?;
    Ok(ids.into_keys().collect())
}

pub struct MeetingClaim {
    _file: store_io::LockGuard,
}

impl MeetingClaim {
    pub(crate) fn lock(path: &Path) -> io::Result<Self> {
        store_io::lock(path).map(|_file| Self { _file })
    }

    pub(crate) fn try_lock(path: &Path) -> io::Result<Self> {
        store_io::try_lock(path).map(|_file| Self { _file })
    }
}

/// A writer must keep the returned claim until its last publication.
pub(crate) fn claim_write(state: &Path, id: &str) -> io::Result<Option<MeetingClaim>> {
    claim_write_with(state, id, store_io::shared_lock)
}

pub(super) fn try_claim_source_edit(state: &Path, id: &str) -> io::Result<Option<MeetingClaim>> {
    claim_write_with(state, id, store_io::try_lock)
}

fn claim_write_with(
    state: &Path,
    id: &str,
    lock: impl FnOnce(&Path) -> io::Result<store_io::LockGuard>,
) -> io::Result<Option<MeetingClaim>> {
    let claim = MeetingClaim {
        _file: lock(&claim_path(state, id)?)?,
    };
    Ok((!read_suppression(state)?.contains_key(id)).then_some(claim))
}

pub fn busy(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock || matches!(error.raw_os_error(), Some(32 | 33))
}

pub fn is_linked_path(error: &io::Error) -> bool {
    store_io::is_linked_path(error)
}

impl DeleteStage {
    pub(super) fn lock_error(self, source: io::Error) -> DeleteError {
        let contended = busy(&source);
        let failure = self.error(source);
        if contended {
            DeleteError::RefusedBusy(failure)
        } else {
            failure.into()
        }
    }
}

pub(super) fn lock_busy(path: &Path) -> io::Result<bool> {
    lock_contention(path).map(|e| e.is_some())
}

pub(super) fn check_recycle_busy(
    active: io::Result<bool>,
    lock: &Path,
    stage: DeleteStage,
) -> Result<bool, DeleteError> {
    if active.map_err(|e| stage.lock_error(e))? {
        return Ok(true);
    }
    match lock_contention(lock).staged(stage)? {
        Some(e) => Err(DeleteError::RefusedBusy(stage.error(e))),
        None => Ok(false),
    }
}

fn lock_contention(path: &Path) -> io::Result<Option<io::Error>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    match MeetingClaim::try_lock(path) {
        Err(e) if busy(&e) => Ok(Some(e)),
        result => result.map(|_| None),
    }
}

pub fn writer_claim(state: &Path, id: &str) -> io::Result<MeetingClaim> {
    MeetingClaim::try_lock(&claim_path(state, id)?)
}

fn claim_path(state: &Path, id: &str) -> io::Result<PathBuf> {
    if !valid_id(id) {
        return Err(invalid());
    }
    Ok(state.join("local/deleted-meeting-claims").join(id))
}

const RECYCLE_LOCK: &str = "local/deleted-meetings.lock";

#[cfg(feature = "desktop")]
pub(crate) const RECOVERY_LIMIT: usize = 128;

#[cfg(feature = "desktop")]
pub(super) struct RecoveryEntry {
    name: std::ffi::OsString,
}

#[cfg(feature = "desktop")]
impl RecoveryEntry {
    pub(super) fn file_name(&self) -> std::ffi::OsString {
        self.name.clone()
    }
}

#[cfg(all(feature = "desktop", unix, any(not(target_os = "linux"), test)))]
unsafe extern "C" {
    #[cfg_attr(
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "tvos",
            target_os = "watchos",
            target_os = "visionos",
            target_os = "freebsd"
        ),
        link_name = "__error"
    )]
    #[cfg_attr(
        any(
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "android",
            target_os = "espidf",
            target_os = "vxworks",
            target_os = "cygwin",
            target_env = "newlib"
        ),
        link_name = "__errno"
    )]
    #[cfg_attr(
        any(target_os = "solaris", target_os = "illumos"),
        link_name = "___errno"
    )]
    #[cfg_attr(target_os = "haiku", link_name = "_errnop")]
    #[cfg_attr(
        any(
            target_os = "linux",
            target_os = "hurd",
            target_os = "redox",
            target_os = "dragonfly",
            target_os = "emscripten",
        ),
        link_name = "__errno_location"
    )]
    #[cfg_attr(target_os = "aix", link_name = "_Errno")]
    #[cfg_attr(target_os = "nto", link_name = "__get_errno_ptr")]
    fn errno_location() -> *mut libc::c_int;
}

#[cfg(all(feature = "desktop", unix, any(not(target_os = "linux"), test)))]
struct UnixRecoveryEntries {
    stream: *mut libc::DIR,
}

#[cfg(all(feature = "desktop", unix, any(not(target_os = "linux"), test)))]
impl UnixRecoveryEntries {
    fn open(directory: &fs::File) -> io::Result<Self> {
        use std::os::fd::{AsRawFd, IntoRawFd};
        let clone = directory.try_clone()?;
        let stream = unsafe { libc::fdopendir(clone.as_raw_fd()) };
        if stream.is_null() {
            return Err(io::Error::last_os_error());
        }
        let _ = clone.into_raw_fd();
        Ok(Self { stream })
    }
}

#[cfg(all(feature = "desktop", unix, any(not(target_os = "linux"), test)))]
impl Iterator for UnixRecoveryEntries {
    type Item = io::Result<RecoveryEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        use std::{
            ffi::{CStr, OsStr},
            os::unix::ffi::OsStrExt,
        };
        loop {
            unsafe {
                *errno_location() = 0;
            }
            let entry = unsafe { libc::readdir(self.stream) };
            if entry.is_null() {
                let error = unsafe { *errno_location() };
                if error == 0 {
                    return None;
                }
                return Some(Err(io::Error::from_raw_os_error(error)));
            }
            let name = unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast()) }.to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            return Some(Ok(RecoveryEntry {
                name: OsStr::from_bytes(name).to_os_string(),
            }));
        }
    }
}

#[cfg(all(feature = "desktop", unix, any(not(target_os = "linux"), test)))]
impl Drop for UnixRecoveryEntries {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.stream);
        }
    }
}

#[cfg(feature = "desktop")]
pub(super) struct RecoveryDirectory {
    #[cfg(unix)]
    handle: fs::File,
    #[cfg(windows)]
    path: PathBuf,
}

#[cfg(feature = "desktop")]
impl RecoveryDirectory {
    pub(super) fn read(&self, relative: &Path, cap: u64) -> io::Result<Vec<u8>> {
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(invalid());
        }
        #[cfg(windows)]
        let file = open_hex_file(&self.path.join(relative))?;
        #[cfg(unix)]
        let file = {
            use std::{
                ffi::CString,
                os::{
                    fd::{AsRawFd, FromRawFd},
                    unix::ffi::OsStrExt,
                },
            };
            let mut parts = relative.components().peekable();
            let mut child = None;
            while let Some(part) = parts.next() {
                let name = CString::new(part.as_os_str().as_bytes()).map_err(|_| invalid())?;
                let parent = child.as_ref().unwrap_or(&self.handle);
                let flags = libc::O_RDONLY
                    | libc::O_CLOEXEC
                    | libc::O_NOFOLLOW
                    | libc::O_NONBLOCK
                    | if parts.peek().is_some() {
                        libc::O_DIRECTORY
                    } else {
                        0
                    };
                let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                child = Some(unsafe { fs::File::from_raw_fd(fd) });
            }
            let file = child.ok_or_else(invalid)?;
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err(invalid());
            }
            identity(relative, &metadata)?;
            file
        };
        recovery_read(file, cap)
    }
}

#[cfg(feature = "desktop")]
pub(super) fn recovery_scan(
    path: &Path,
    limit: usize,
    mut visit: impl FnMut(&RecoveryDirectory, RecoveryEntry) -> io::Result<()>,
) -> io::Result<()> {
    let Some(m) = metadata(path)? else {
        return Ok(());
    };
    if !m.is_dir() {
        return Err(invalid());
    }
    let before = identity(path, &m)?;
    #[cfg(target_os = "linux")]
    let pin = store_io::checked_parent_existing(&path.join("unused"))?;
    #[cfg(target_os = "linux")]
    let enumeration = &pin.path;
    #[cfg(windows)]
    let _pin = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let opened = file.metadata()?;
        if !opened.is_dir() || crate::platform::linked(&opened) {
            return Err(invalid());
        }
        file
    };
    #[cfg(not(target_os = "linux"))]
    let enumeration = path;
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "linux")]
        let flags = libc::O_DIRECTORY;
        #[cfg(not(target_os = "linux"))]
        let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW;
        let handle = fs::OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(enumeration)?;
        if identity(path, &handle.metadata()?)? != before {
            return Err(invalid());
        }
        RecoveryDirectory { handle }
    };
    #[cfg(windows)]
    let directory = RecoveryDirectory {
        path: path.to_owned(),
    };
    #[cfg(any(target_os = "linux", windows))]
    let entries = fs::read_dir(enumeration)?.map(|entry| {
        entry.map(|entry| RecoveryEntry {
            name: entry.file_name(),
        })
    });
    #[cfg(all(unix, not(target_os = "linux")))]
    let entries = UnixRecoveryEntries::open(&directory.handle)?;
    for (index, entry) in entries.enumerate() {
        if index == limit {
            return Err(store_io::invalid("Recovery scan limit exceeded"));
        }
        visit(&directory, entry?)?;
    }
    if identity(path, &metadata(path)?.ok_or_else(invalid)?)? != before {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(feature = "desktop")]
fn recovery_read(file: fs::File, cap: u64) -> io::Result<Vec<u8>> {
    use io::Read;
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(invalid());
    }
    Ok(bytes)
}

#[cfg(feature = "desktop")]
pub struct RecoveryLock {
    path: PathBuf,
    held: Option<MeetingClaim>,
}

#[cfg(feature = "desktop")]
impl RecoveryLock {
    pub(crate) fn open(path: PathBuf) -> io::Result<Self> {
        store_io::reject_reparse(&path)?;
        let held = match open_hex_file(&path) {
            Ok(file) => {
                // On Windows the read handle denies the writer's exclusive read/write open.
                #[cfg(unix)]
                file.try_lock()?;
                Some(MeetingClaim {
                    _file: store_io::LockGuard::from_locked(file),
                })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(Self { path, held })
    }

    pub fn verify(&self) -> io::Result<()> {
        // Writers leave their lock files in place. A new file invalidates an unlocked scan.
        if self.held.is_none() && metadata(&self.path)?.is_some() {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(feature = "desktop")]
pub fn recovery_lock(state: &Path) -> io::Result<RecoveryLock> {
    RecoveryLock::open(state.join(RECYCLE_LOCK))
}

#[cfg(feature = "desktop")]
pub fn recovery_pending(state: &Path) -> io::Result<bool> {
    let hidden = decode_suppression(
        open_hex_file(&suppression_path(state))
            .and_then(|file| recovery_read(file, file_reads::SUMMARY_MAX)),
    )?;
    let mut owners: BTreeSet<_> = hidden.values().map(String::as_str).collect();
    let mut pending = false;
    let dir = state.join("local/deleted-meetings");
    let mut remaining = 2 * 1024 * 1024;
    recovery_scan(&dir, RECOVERY_LIMIT, |scan, entry| {
        let name = entry.file_name();
        let id = name
            .to_str()
            .filter(|id| super::device::valid_id(id))
            .ok_or_else(invalid)?;
        let bytes = scan.read(&Path::new(id).join("receipt.json"), remaining)?;
        remaining -= bytes.len() as u64;
        let receipt = Storage::validate_receipt(id, serde_json::from_slice(&bytes)?)?;
        let suppressed = owners.remove(id);
        pending |= match receipt.phase {
            Phase::Deleting | Phase::Restoring | Phase::Purging => true,
            Phase::Restored => suppressed,
            Phase::Deleted | Phase::Purged => receipt
                .ids
                .iter()
                .any(|id| hidden.get(id) != Some(&receipt.transaction)),
        };
        Ok(())
    })?;
    if !owners.is_empty() {
        return Err(invalid());
    }
    Ok(pending)
}

impl Storage {
    fn transaction(&self, id: &str) -> io::Result<PathBuf> {
        if !super::device::valid_id(id) {
            return Err(invalid());
        }
        Ok(self.state.join("local/deleted-meetings").join(id))
    }

    pub fn receipt(&self, id: &str) -> io::Result<Receipt> {
        let path = self.transaction(id)?.join("receipt.json");
        let m = metadata(&path)?
            .filter(fs::Metadata::is_file)
            .ok_or_else(invalid)?;
        identity(&path, &m)?;
        Self::validate_receipt(id, read(&path)?)
    }

    fn validate_receipt(id: &str, (seal, data): (String, Receipt)) -> io::Result<Receipt> {
        if seal != blake3::hash(&serde_json::to_vec(&data)?).to_hex().as_str()
            || data.transaction != id
        {
            return Err(invalid());
        }
        Ok(data)
    }
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    let _ = path;
    Ok(())
}

fn move_member(
    from: &Path,
    to: &Path,
    member: &Member,
    pending: bool,
    index: usize,
    checkpoint: &mut impl FnMut(MoveEvent) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(windows)]
    if pending {
        store_io::reject_reparse(from)?;
        store_io::reject_reparse(to)?;
        if !expected_member(from, member)? {
            return Err(invalid());
        }
        crate::platform::publish_file(from, to)?;
        checkpoint(MoveEvent::Moved(index))?;
    }
    #[cfg(target_os = "linux")]
    {
        let from_parent = store_io::checked_parent_existing(from)?;
        let to_parent = store_io::checked_parent_existing(to)?;
        let from_path = from_parent.path.join(from.file_name().ok_or_else(invalid)?);
        let to_path = to_parent.path.join(to.file_name().ok_or_else(invalid)?);
        if pending && !expected_member(&from_path, member)? {
            return Err(invalid());
        }
        // A local recreation after preflight must never be overwritten.
        if pending {
            store_io::rename_noreplace(&from_path, &to_path)?;
            checkpoint(MoveEvent::Moved(index))?;
        }
        checkpoint(MoveEvent::SyncMove(index, true))?;
        sync_directory(&from_parent.path)?;
        checkpoint(MoveEvent::SyncMove(index, false))?;
        sync_directory(&to_parent.path)?;
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    return Err(io::ErrorKind::Unsupported.into());
    if !expected_member(to, member)? {
        return Err(invalid());
    }
    Ok(())
}

fn expected_member(path: &Path, member: &Member) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if !crate::platform::linked(&m) => Ok(identity(path, &m)? == member.identity),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

impl Storage {
    fn lock(&self) -> io::Result<MeetingClaim> {
        MeetingClaim::lock(&self.state.join(RECYCLE_LOCK))
    }

    fn journal_bytes(receipt: &Receipt) -> io::Result<Vec<u8>> {
        let seal = blake3::hash(&serde_json::to_vec(receipt)?)
            .to_hex()
            .to_string();
        Self::bounded(&(seal, receipt))
    }

    fn bounded(value: &impl Serialize) -> io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(value)?;
        if bytes.len() as u64 > file_reads::SUMMARY_MAX {
            return Err(store_io::invalid("Meeting recycle metadata is too large"));
        }
        Ok(bytes)
    }

    fn journal(
        &self,
        receipt: &Receipt,
        checkpoint: &mut impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.transaction(&receipt.transaction)?.join("receipt.json");
        store_io::atomic_write_checked(&path, &Self::journal_bytes(receipt)?, |stage| {
            checkpoint(MoveEvent::Journal(receipt.phase, stage))
        })
    }

    fn claims(&self, ids: &BTreeSet<String>) -> io::Result<Vec<MeetingClaim>> {
        ids.iter().map(|id| writer_claim(&self.state, id)).collect()
    }

    pub fn delete(
        &self,
        id: &str,
        title: String,
        now_ms: i64,
        eligibility: impl FnOnce(&BTreeSet<String>) -> Result<Eligibility, DeleteError>,
        mut moved: impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> Result<String, DeleteError> {
        use DeleteStage::*;
        let _transaction = self.lock().staged(RecycleLock)?;
        let initial = self.selection(id).staged(Selection)?;
        let _claims = self
            .claims(&initial.ids)
            .map_err(|e| WriterClaims.lock_error(e))?;
        let selected = self.selection(id).staged(Selection)?;
        if selected.ids != initial.ids || chrono::DateTime::from_timestamp_millis(now_ms).is_none()
        {
            return Err(Selection.error(invalid()).into());
        }
        let eligibility = eligibility(&selected.ids)?;
        if eligibility != Eligibility::Ready {
            return Err(DeleteError::Refused(eligibility));
        }
        for id in &selected.ids {
            super::notes::partial::discard(&self.state, id);
            super::ask_all::discard(&self.state, id);
        }
        let Inventory {
            ids,
            members,
            hex_inputs,
        } = self.inventory_selected(id, selected)?;
        let suppression = read_suppression(&self.state).staged(Suppression)?;
        if ids.iter().any(|id| suppression.contains_key(id)) {
            return Err(Suppression.error(invalid()).into());
        }
        let transaction = super::device::random_id().staged(TransactionDir)?;
        let mut receipt = Receipt {
            title,
            ids,
            deleted_ms: now_ms,
            phase: Phase::Deleting,
            transaction: transaction.clone(),
            moved: vec![false; members.len()],
            members,
            hex_inputs,
        };
        // Moved flags shrink on delete. Reserve room for the longer restore phase.
        let journal_len = Self::journal_bytes(&receipt).staged(Journal)?.len() as u64;
        if journal_len + 16 > file_reads::SUMMARY_MAX {
            return Err(Journal.error(invalid()).into());
        }
        self.suppression_bytes(&receipt).staged(Suppression)?;
        self.create_transaction(&transaction, &mut moved)
            .staged(TransactionDir)?;
        self.journal(&receipt, &mut moved)
            .and_then(|()| moved(MoveEvent::Receipt))
            .staged(Journal)
            .and_then(|()| self.resume(&mut receipt, &mut moved))
            .map_err(|failure| DeleteError::Partial {
                transaction: transaction.clone(),
                failure,
            })?;
        Ok(transaction)
    }

    fn create_transaction(
        &self,
        transaction: &str,
        moved: &mut impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let dir = self.transaction(transaction)?;
        let parent = dir.parent().ok_or_else(invalid)?;
        store_io::reject_reparse(parent)?;
        moved(MoveEvent::SyncState)?;
        sync_directory(&self.state)?;
        fs::create_dir_all(parent)?;
        moved(MoveEvent::CreatedRecycleRoot)?;
        same_volume(self.volume()?, self.directory_volume(parent)?)?;
        moved(MoveEvent::SyncLocal)?;
        sync_directory(parent.parent().ok_or_else(invalid)?)?;
        fs::create_dir(&dir)?;
        moved(MoveEvent::CreatedTransaction)?;
        moved(MoveEvent::SyncRecycleRoot)?;
        sync_directory(parent)
    }

    fn suppression_bytes(&self, receipt: &Receipt) -> io::Result<Vec<u8>> {
        let mut ids = read_suppression(&self.state)?;
        for id in &receipt.ids {
            if ids
                .get(id)
                .is_some_and(|owner| owner != &receipt.transaction)
            {
                return Err(invalid());
            }
            ids.insert(id.clone(), receipt.transaction.clone());
        }
        Self::bounded(&ids)
    }

    fn suppress(
        &self,
        receipt: &Receipt,
        checkpoint: &mut impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let bytes = self.suppression_bytes(receipt)?;
        let mut visibility = VISIBILITY
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Replacement can expose the tombstone before a later flush reports an error.
        if receipt.phase == Phase::Deleting {
            *visibility = visibility.wrapping_add(1);
            super::sync_state::settle_fence();
        }
        store_io::atomic_write_checked(&suppression_path(&self.state), &bytes, |stage| {
            checkpoint(MoveEvent::Suppression(stage))
        })
    }

    fn recycled(dir: &Path, index: usize) -> PathBuf {
        dir.join(index.to_string())
    }

    fn move_plan(&self, receipt: &Receipt) -> io::Result<Vec<PlannedMove>> {
        let deleting = receipt.phase == Phase::Deleting;
        let starting_restore = receipt.phase == Phase::Deleted;
        let dir = self.transaction(&receipt.transaction)?;
        let volume = self.volume()?;
        let mut work = Vec::new();
        for (index, member) in receipt.members.iter().enumerate() {
            if !deleting && !receipt.moved[index] {
                continue;
            }
            let original = self.state_path(&member.relative)?;
            let recycled = Self::recycled(&dir, index);
            let (from, to) = if deleting {
                (original, recycled)
            } else {
                (recycled, original)
            };
            if starting_restore && metadata(&to)?.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let source = expected_member(&from, member)?;
            let target = inspect(&to, volume)?;
            let pending = match (source, target, receipt.moved[index] == deleting) {
                (true, None, false) => true,
                (false, Some(key), _) if key == member.identity => false,
                _ => return Err(invalid()),
            };
            for path in [&from, &to] {
                let parent = path.parent().ok_or_else(invalid)?;
                same_volume(volume, self.directory_volume(parent)?)?;
            }
            work.push((index, from, to, pending));
        }

        Ok(work)
    }

    fn resume(
        &self,
        receipt: &mut Receipt,
        moved: &mut impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> DeleteIo<()> {
        use DeleteStage::*;
        if receipt.phase == Phase::Restored {
            return self.unsuppress(receipt, moved).staged(Suppression);
        }
        let deleting = receipt.phase == Phase::Deleting;
        let work = self.move_plan(receipt).staged(MemberInspection)?;
        if receipt.phase == Phase::Deleted {
            receipt.phase = Phase::Restoring;
            self.journal(receipt, moved).staged(Journal)?;
            moved(MoveEvent::Receipt).staged(Journal)?;
        }
        self.suppress(receipt, moved).staged(Suppression)?;
        moved(MoveEvent::Suppressed).staged(Suppression)?;
        for (index, from, to, pending) in work {
            if receipt.moved[index] != deleting {
                let member = &receipt.members[index];
                move_member(&from, &to, member, pending, index, moved).staged(Move)?;
                receipt.moved[index] = deleting;
                self.journal(receipt, moved).staged(Journal)?;
                moved(MoveEvent::Recorded(index)).staged(Journal)?;
            }
        }
        receipt.phase = if deleting {
            Phase::Deleted
        } else {
            Phase::Restored
        };
        self.journal(receipt, moved).staged(Journal)?;
        moved(MoveEvent::Finished(receipt.phase)).staged(Journal)?;
        if !deleting {
            self.unsuppress(receipt, moved).staged(Suppression)?;
        }
        Ok(())
    }

    pub fn recover(&self, id: &str) -> io::Result<Phase> {
        let _transaction = self.lock()?;
        let mut receipt = self.receipt(id)?;
        let _claims = self.claims(&receipt.ids)?;
        if matches!(
            receipt.phase,
            Phase::Deleting | Phase::Restoring | Phase::Restored
        ) {
            self.resume(&mut receipt, &mut |_| Ok(()))
                .map_err(|failure| failure.source)?;
        }
        Ok(receipt.phase)
    }
    pub fn restore(&self, id: &str) -> io::Result<()> {
        self.restore_checked(id, |_| Ok(()))
    }

    pub fn restore_checked(
        &self,
        id: &str,
        mut checkpoint: impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let _transaction = self.lock()?;
        let mut receipt = self.receipt(id)?;
        let _claims = self.claims(&receipt.ids)?;
        match receipt.phase {
            Phase::Deleted | Phase::Restoring | Phase::Restored => self
                .resume(&mut receipt, &mut checkpoint)
                .map_err(|failure| failure.source),
            _ => Err(invalid()),
        }
    }

    fn unsuppress(
        &self,
        receipt: &Receipt,
        checkpoint: &mut impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = suppression_path(&self.state);
        let mut ids = read_suppression(&self.state)?;
        let prior = ids.len();
        ids.retain(|_, owner| owner != &receipt.transaction);
        if ids.len() != prior {
            let mut visibility = VISIBILITY
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            store_io::atomic_write_checked(&path, &Self::bounded(&ids)?, |stage| {
                checkpoint(MoveEvent::Unhide(stage))
            })?;
            *visibility = visibility.wrapping_add(1);
            super::sync_state::settle_fence();
        }
        checkpoint(MoveEvent::Unhidden)
    }

    pub fn transactions(&self) -> io::Result<Vec<String>> {
        let path = self.state.join("local/deleted-meetings");
        let mut ids = Vec::new();
        if metadata(&path)?.is_some() {
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                if let Some(id) = entry
                    .file_name()
                    .to_str()
                    .filter(|id| super::device::valid_id(id))
                    && metadata(&entry.path().join("receipt.json"))?.is_some()
                {
                    ids.push(id.to_owned());
                }
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }
    pub fn purge(&self, id: &str, now_ms: i64) -> io::Result<bool> {
        self.purge_checked(id, now_ms, |_| Ok(()))
    }

    pub fn purge_checked(
        &self,
        id: &str,
        now_ms: i64,
        mut checkpoint: impl FnMut(MoveEvent) -> io::Result<()>,
    ) -> io::Result<bool> {
        const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
        let _transaction = self.lock()?;
        let mut receipt = self.receipt(id)?;
        if !matches!(receipt.phase, Phase::Deleted | Phase::Purging)
            || chrono::DateTime::from_timestamp_millis(now_ms).is_none()
            || !now_ms
                .checked_sub(receipt.deleted_ms)
                .is_some_and(|ms| ms >= RETENTION_MS)
        {
            return Ok(false);
        }
        let dir = self.transaction(id)?;
        let volume = self.volume()?;
        let mut existing = Vec::new();
        for (index, member) in receipt.members.iter().enumerate() {
            if !receipt.moved[index] {
                continue;
            }
            let path = Self::recycled(&dir, index);
            match inspect(&path, volume)? {
                Some(key) if key == member.identity => existing.push((index, path)),
                None if receipt.phase == Phase::Purging => {}
                _ => return Err(invalid()),
            }
        }
        self.suppress(&receipt, &mut checkpoint)?;
        receipt.phase = Phase::Purging;
        self.journal(&receipt, &mut checkpoint)?;
        checkpoint(MoveEvent::Receipt)?;
        for (index, path) in existing {
            checkpoint(MoveEvent::BeforeRemove(index))?;
            if metadata(&path)?.is_some_and(|m| m.is_dir()) {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
            checkpoint(MoveEvent::Removed(index))?;
        }
        checkpoint(MoveEvent::SyncPurge)?;
        sync_directory(&dir)?;
        receipt.phase = Phase::Purged;
        self.journal(&receipt, &mut checkpoint)?;
        checkpoint(MoveEvent::Finished(receipt.phase))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_part_can_be_recycled_but_locked_audio_cannot() {
        use super::{Eligibility, Storage, fs};
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let meetings = dir.path().join("meetings");
        fs::create_dir_all(meetings.join("200-2")).unwrap();
        let neighbour = meetings.join("200-2/audio.wav");
        fs::write(&neighbour, b"other").unwrap();
        let mut m = crate::core::meeting_parts::Meeting::begin(&state, "100-1", 100).unwrap();
        m.pause(&state).unwrap();
        m.write_view(&state).unwrap();
        let storage = Storage::new(&meetings, &state).unwrap();
        let delete = || {
            storage.delete(
                &m.id,
                String::new(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
        };
        let folder = meetings.join(&m.parts[0].id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("manifest.json"), b"{}").unwrap();
        let locked = fs::File::create(folder.join("audio.wav")).unwrap();
        locked.lock().unwrap();
        assert!(delete().is_err());
        drop(locked);
        fs::remove_dir_all(folder).unwrap();
        delete().unwrap();
        assert_eq!(fs::read(neighbour).unwrap(), b"other");
        assert!(
            crate::core::meeting_parts::read(&state, &m.id)
                .unwrap()
                .is_none()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn processing_lock_releases_with_an_inherited_descriptor() {
        use super::{MeetingClaim, Storage, fs, lock_busy};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("processing.lock");
        let held = MeetingClaim::lock(&path).unwrap();
        let inherited = held._file.try_clone().unwrap();
        assert!(lock_busy(&path).unwrap());
        drop(held);
        assert!(!lock_busy(&path).unwrap());
        drop(inherited);

        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        fs::create_dir(&state).unwrap();
        fs::create_dir(&meetings).unwrap();
        let storage = Storage::new(&meetings, &state).unwrap();
        let path = storage.state.join("local/deleted-meetings.lock");
        let held = storage.lock().unwrap();
        let inherited = held._file.try_clone().unwrap();
        assert!(lock_busy(&path).unwrap());
        drop(held);
        assert!(!lock_busy(&path).unwrap());
        drop(inherited);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn delete_can_proceed_after_a_writer_releases_a_duplicated_claim() {
        use super::{DeleteError, Eligibility, Storage, claim_write, fs};

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let meetings = root.path().join("meetings");
        fs::create_dir(&state).unwrap();
        fs::create_dir_all(meetings.join("100-1")).unwrap();
        fs::write(meetings.join("100-1/manifest.json"), b"{}").unwrap();
        let storage = Storage::new(&meetings, &state).unwrap();
        let delete = || {
            storage.delete(
                "100-1",
                String::new(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
        };

        let claim = claim_write(&state, "100-1").unwrap().unwrap();
        // Like fork, cloning the descriptor keeps the same open file description alive.
        let inherited = claim._file.try_clone().unwrap();
        assert!(matches!(
            delete(),
            Err(DeleteError::RefusedBusy(failure))
                if matches!(failure.stage, super::DeleteStage::WriterClaims) && super::busy(&failure.source)
        ));
        drop(claim);
        delete().unwrap();
        drop(inherited);
    }

    #[test]
    fn a_busy_job_read_refuses_and_other_read_errors_fail() {
        use super::{DeleteError, io};

        let root = tempfile::tempdir().unwrap();
        let check = |kind: io::ErrorKind| {
            super::check_recycle_busy(
                Err(kind.into()),
                &root.path().join("job.lock"),
                super::DeleteStage::JobState,
            )
        };
        assert!(matches!(
            check(io::ErrorKind::WouldBlock),
            Err(DeleteError::RefusedBusy(_))
        ));
        assert!(matches!(
            check(io::ErrorKind::InvalidData),
            Err(DeleteError::Failed(_))
        ));
    }

    #[test]
    fn different_volumes_refuse_before_a_move() {
        assert_eq!(
            super::same_volume(1, 2).unwrap_err().kind(),
            std::io::ErrorKind::CrossesDevices
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn delete_hex_opener_refuses_hard_links() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("original");
        let alias = root.path().join("alias");
        super::fs::write(&source, b"synthetic").unwrap();
        assert!(super::open_hex_file(&source).is_ok());
        super::fs::hard_link(&source, &alias).unwrap();
        assert_eq!(
            super::open_hex_file(&alias).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}

#[cfg(all(test, feature = "desktop"))]
mod recovery_tests;
