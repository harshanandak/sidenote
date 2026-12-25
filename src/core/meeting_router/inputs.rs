//! One pinned, bounded view of the synced files; helpers only see its private copy.
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(unix)]
use std::os::{
    fd::{AsRawFd, FromRawFd},
    unix::{ffi::OsStrExt, fs::MetadataExt},
};
#[cfg(windows)]
use std::path::PathBuf;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path},
};

const JSON_MAX: u64 = 16 * 1024 * 1024;
const AUDIO_MAX: u64 = 2 * 1024 * 1024 * 1024;
#[cfg(test)]
thread_local! {static BODY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };}
#[cfg(test)]
thread_local! {
    pub(crate) static FIXED_FILE_STAMP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[cfg(test)]
thread_local! {
    pub(crate) static AFTER_FILE_READ: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
pub(crate) fn body_reads() -> usize {
    BODY_READS.get()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "UNSAFE_MEETING_INPUT")
}
const REPLACED: &str = "MEETING_INPUT_REPLACED";
const REPLACED_TRIES: usize = 8;
/// Saving renames a new file over the old one, which leaves an open old file with no links.
/// More than one link means the file is shared with another path, which is refused.
#[cfg(unix)]
fn link_error(links: u64) -> io::Error {
    if links == 0 {
        io::Error::new(io::ErrorKind::WouldBlock, REPLACED)
    } else {
        invalid()
    }
}
/// Opens the path again when the file was replaced, and gives up after a few tries.
fn retry_replaced<T>(mut read: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 1..REPLACED_TRIES {
        match read() {
            Err(e) if e.get_ref().is_some_and(|e| e.to_string() == REPLACED) => {}
            result => return result,
        }
    }
    read()
}
const CHANGED_TRIES: usize = 5;
/// Reads again when a writer changed the file during the read, and gives up after a few tries.
pub(crate) fn retry_changed<T>(mut read: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 1..CHANGED_TRIES {
        match read() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            result => return result,
        }
    }
    read()
}
fn stamp(file: &fs::File, directory: bool) -> io::Result<String> {
    #[cfg(tenwh_r2)]
    crate::core::file_reads::r2::count(3, 1);
    let m = file.metadata()?;
    #[cfg(unix)]
    if !directory && m.nlink() != 1 {
        return Err(link_error(m.nlink()));
    }
    #[cfg(test)]
    if !directory && FIXED_FILE_STAMP.get() {
        return Ok("fixed".into());
    }
    #[cfg(unix)]
    return Ok(if directory {
        format!("{}:{}", m.dev(), m.ino())
    } else {
        format!(
            "{}:{}:{}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec()
        )
    });
    #[cfg(windows)]
    Ok(if directory {
        m.creation_time().to_string()
    } else {
        format!(
            "{}:{}:{}:{}",
            m.creation_time(),
            m.last_write_time(),
            m.file_size(),
            change_time(file)?
        )
    })
}
#[cfg(windows)]
fn change_time(file: &fs::File) -> io::Result<i64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ChangeTime)
}
#[cfg(unix)]
fn open(parent: &fs::File, name: &std::ffi::OsStr, directory: bool) -> io::Result<fs::File> {
    let name = std::ffi::CString::new(name.as_bytes()).map_err(|_| invalid())?;
    let flags = libc::O_RDONLY
        | libc::O_CLOEXEC
        | libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | if directory { libc::O_DIRECTORY } else { 0 };
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}
/// What Windows lets others do to a file while it is open here. Unix never locks it.
#[derive(Clone, Copy)]
enum Sharing {
    Read,
    /// Also write, rename and delete, for the live transcript.
    Live,
}
struct Directory {
    #[cfg(windows)]
    path: PathBuf,
    base: fs::File,
    _pins: Vec<fs::File>,
}
impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let mut pins = Vec::new();
        #[cfg(unix)]
        {
            pins.push(fs::File::open("/")?);
            for component in path.components() {
                match component {
                    Component::RootDir => {}
                    Component::Normal(name) => pins.push(open(pins.last().unwrap(), name, true)?),
                    _ => return Err(invalid()),
                }
            }
        }
        #[cfg(windows)]
        {
            let mut current = PathBuf::new();
            for component in path.components() {
                if matches!(component, Component::ParentDir | Component::CurDir) {
                    return Err(invalid());
                }
                current.push(component.as_os_str());
                if matches!(component, Component::Prefix(_)) {
                    continue;
                }
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(2, 1);
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(5, 1);
                let file = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(3)
                    .custom_flags(0x02200000)
                    .open(&current)?;
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(3, 1);
                let m = file.metadata()?;
                if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
                    return Err(invalid());
                }
                pins.push(file);
            }
        }
        Ok(Self {
            #[cfg(windows)]
            path,
            base: pins.last().ok_or_else(invalid)?.try_clone()?,
            _pins: pins,
        })
    }
    fn file(&mut self, relative: &str) -> io::Result<Option<fs::File>> {
        self.open_file(relative, false)
    }

    fn open_file(&mut self, relative: &str, required: bool) -> io::Result<Option<fs::File>> {
        retry_replaced(|| self.open_once(relative, required, Sharing::Read))
    }

    fn open_once(
        &mut self,
        relative: &str,
        required: bool,
        sharing: Sharing,
    ) -> io::Result<Option<fs::File>> {
        let file = self.open_regular(relative, required, sharing)?;
        #[cfg(unix)]
        if let Some(m) = file.as_ref().map(fs::File::metadata).transpose()?
            && m.nlink() != 1
        {
            return Err(link_error(m.nlink()));
        }
        Ok(file)
    }

    fn open_regular(
        &mut self,
        relative: &str,
        required: bool,
        sharing: Sharing,
    ) -> io::Result<Option<fs::File>> {
        #[cfg(unix)]
        let _ = sharing;
        let parts: Vec<_> = Path::new(relative).components().collect();
        if parts.is_empty() || parts.iter().any(|p| !matches!(p, Component::Normal(_))) {
            return Err(invalid());
        }
        #[cfg(unix)]
        let result = (|| {
            let mut parent = self.base.try_clone()?;
            for component in &parts[..parts.len() - 1] {
                parent = open(&parent, component.as_os_str(), true)?;
            }
            open(&parent, parts.last().unwrap().as_os_str(), false)
        })();
        #[cfg(windows)]
        let result = (|| {
            let mut parent = self.path.clone();
            for component in &parts[..parts.len() - 1] {
                parent.push(component.as_os_str());
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(2, 1);
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(5, 1);
                let f = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(3)
                    .custom_flags(0x02200000)
                    .open(&parent)?;
                if !f.metadata()?.is_dir() || f.metadata()?.file_attributes() & 0x400 != 0 {
                    return Err(invalid());
                }
                self._pins.push(f);
            }
            #[cfg(tenwh_r2)]
            crate::core::file_reads::r2::count(2, 1);
            fs::OpenOptions::new()
                .read(true)
                .share_mode(match sharing {
                    Sharing::Read => 1,
                    Sharing::Live => 7,
                })
                .custom_flags(0x00200000)
                .open(self.path.join(relative))
        })();
        match result {
            Err(e) if !required && e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
            Ok(f) => {
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(3, 1);
                let m = f.metadata()?;
                #[cfg(windows)]
                if m.file_attributes() & 0x400 != 0 {
                    return Err(invalid());
                }
                if !m.is_file() {
                    return Err(invalid());
                }
                Ok(Some(f))
            }
        }
    }
}

#[cfg(feature = "desktop")]
pub(crate) fn copy_fixture(source: &Path, destination: &Path) -> io::Result<()> {
    const FILE_LIMIT: u64 = 64 * 1024 * 1024;
    let mut pending = vec![(source.to_owned(), destination.to_owned())];
    while let Some((source, destination)) = pending.pop() {
        let mut scan = MeetingScan::open(&source)?;
        for name in scan.names {
            let metadata = scan.metadata.get(&name).ok_or_else(invalid)?;
            if crate::platform::linked(metadata) {
                return Err(invalid());
            }
            let target = destination.join(&name);
            if metadata.is_dir() {
                fs::create_dir(&target)?;
                pending.push((source.join(name), target));
            } else {
                let name = name.to_str().ok_or_else(invalid)?;
                let input = scan
                    .directory
                    .open_regular(name, true, Sharing::Read)?
                    .ok_or_else(invalid)?;
                if input.metadata()?.len() > FILE_LIMIT {
                    return Err(invalid());
                }
                let mut output = fs::File::options()
                    .write(true)
                    .create_new(true)
                    .open(target)?;
                if io::copy(&mut input.take(FILE_LIMIT + 1), &mut output)? > FILE_LIMIT {
                    return Err(invalid());
                }
            }
        }
    }
    Ok(())
}
struct Input {
    name: &'static str,
    file: fs::File,
    stamp: String,
    cap: u64,
}
pub(crate) struct MeetingScan {
    directory: Directory,
    pub names: Vec<std::ffi::OsString>,
    pub metadata: std::collections::BTreeMap<std::ffi::OsString, fs::Metadata>,
}
impl MeetingScan {
    pub(crate) fn root_matches(&self, path: &Path) -> io::Result<bool> {
        let current = Directory::open(path)?;
        #[cfg(windows)]
        {
            Ok(file_id(&current.base)? == file_id(&self.directory.base)?)
        }
        #[cfg(unix)]
        {
            Ok(stamp(&current.base, true)? == stamp(&self.directory.base, true)?)
        }
    }
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let _scan = crate::core::idle_pass::Span::begin("folder_scan");
        let directory = Directory::open(path)?;
        // Linux enumeration follows the pinned descriptor, not a replaceable root pathname.
        #[cfg(target_os = "linux")]
        let enumeration =
            std::path::PathBuf::from(format!("/proc/self/fd/{}", directory.base.as_raw_fd()));
        #[cfg(windows)]
        let enumeration = &directory.path;
        #[cfg(all(unix, not(target_os = "linux")))]
        let enumeration = path;
        let mut names = Vec::new();
        let mut metadata = std::collections::BTreeMap::new();
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(4, 1);
        for entry in fs::read_dir(enumeration)? {
            let entry = entry?;
            let name = entry.file_name();
            #[cfg(tenwh_r2)]
            crate::core::file_reads::r2::count(3, 1);
            if let Ok(meta) = entry.metadata() {
                metadata.insert(name.clone(), meta);
            }
            names.push(name);
        }
        Ok(Self {
            directory,
            names,
            metadata,
        })
    }
    pub(crate) fn capture(&self, id: &str) -> io::Result<Snapshot> {
        let name = std::ffi::OsStr::new(id);
        if Path::new(id).file_name() != Some(name) {
            return Err(invalid());
        }
        #[cfg(unix)]
        let directory = Directory {
            base: open(&self.directory.base, name, true)?,
            _pins: Vec::new(),
        };
        #[cfg(windows)]
        let directory = {
            let root = Directory::open(&self.directory.path)?;
            if file_id(&root.base)? != file_id(&self.directory.base)? {
                return Err(invalid());
            }
            // Both root walks retain handles without delete sharing through the child open.
            Directory::open(&self.directory.path.join(id))?
        };
        Snapshot::capture_directory(directory)
    }
}
#[cfg(windows)]
pub(in crate::core) fn file_id(file: &fs::File) -> io::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileIdInfo,
            &mut info as *mut _ as _,
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}
fn same_file(left: &fs::File, right: &fs::File) -> io::Result<bool> {
    #[cfg(windows)]
    return Ok(file_id(left)? == file_id(right)?);
    #[cfg(unix)]
    {
        let (left, right) = (left.metadata()?, right.metadata()?);
        Ok((left.dev(), left.ino()) == (right.dev(), right.ino()))
    }
}
pub(crate) struct Snapshot {
    directory: Directory,
    files: Vec<Input>,
    pub manifest: Vec<u8>,
    pub transcript: Vec<u8>,
    pub windows: serde_json::Value,
}
fn stamp_key(directory: &fs::File, files: &[(&'static str, &String)]) -> io::Result<String> {
    Ok(format!("{}:{:?}", stamp(directory, true)?, files))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EligibilityStamp {
    pub dir: String,
    pub manifest: String,
    pub transcript: Option<(&'static str, String)>,
}

pub(crate) struct StampedEligibility {
    pub captured: Option<(Vec<u8>, Vec<u8>)>,
    pub stamp: EligibilityStamp,
}

impl Snapshot {
    fn dir_stamp(file: &fs::File) -> io::Result<String> {
        #[cfg(unix)]
        {
            stamp(file, true)
        }
        #[cfg(windows)]
        {
            Ok(format!("{:?}:{}", file_id(file)?, stamp(file, true)?))
        }
    }

    pub(crate) fn dir_identity(folder: &Path) -> io::Result<String> {
        let directory = Directory::open(folder)?;
        Self::dir_stamp(&directory.base)
    }

    pub(crate) fn eligibility_stamp_matches(
        folder: &Path,
        expected: &EligibilityStamp,
    ) -> io::Result<bool> {
        let mut directory = Directory::open(folder)?;
        if Self::dir_stamp(&directory.base)? != expected.dir {
            return Ok(false);
        }
        let Some(manifest) = directory.open_file("manifest.json", false)? else {
            return Ok(false);
        };
        if Self::stamp(&manifest)? != expected.manifest {
            return Ok(false);
        }
        if let Some((name, expected_tx)) = &expected.transcript {
            let Some(transcript) = directory.open_file(name, false)? else {
                return Ok(false);
            };
            if Self::stamp(&transcript)? != *expected_tx {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn stamp(file: &fs::File) -> io::Result<String> {
        let stamp = stamp(file, false)?;
        #[cfg(windows)]
        let stamp = format!("{:?}:{stamp}", file_id(file)?);
        Ok(stamp)
    }

    pub(crate) fn open_file(path: &Path) -> io::Result<fs::File> {
        retry_replaced(|| Self::open_once(path, Sharing::Read))
    }
    /// Opens the live transcript without stopping the recorder from adding to it.
    pub(crate) fn open_file_live(path: &Path) -> io::Result<fs::File> {
        retry_replaced(|| Self::open_once(path, Sharing::Live))
    }
    fn open_once(path: &Path, sharing: Sharing) -> io::Result<fs::File> {
        let mut directory = Directory::open(path.parent().ok_or_else(invalid)?)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(invalid)?;
        directory
            .open_once(name, true, sharing)?
            .ok_or_else(invalid)
    }
    pub(crate) fn read_file(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
        Self::read_with(path, cap, || Self::open_once(path, Sharing::Read))
            .map(|(bytes, _, _)| bytes)
    }
    pub(crate) fn read_stamped(path: &Path, cap: u64) -> io::Result<(Vec<u8>, String)> {
        Self::read_stamped_as(path, cap, Sharing::Read)
    }
    /// Like `read_stamped`, through [`Self::open_file_live`]. A change during the read is `WouldBlock`.
    pub(crate) fn read_file_live(path: &Path, cap: u64) -> io::Result<(Vec<u8>, String)> {
        Self::read_stamped_as(path, cap, Sharing::Live)
    }
    /// Reads a file that others may add to meanwhile, up to its size when opened, so the last
    /// line can be cut. A file that shrinks or is replaced is read again, then `WouldBlock`.
    pub(crate) fn read_file_growing(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
        retry_changed(|| {
            let mut read = crate::core::idle_pass::Span::begin("file_reads");
            let mut file = Self::open_file_live(path)?;
            let size = file.metadata()?.len();
            if size > cap {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            (&mut file).take(size).read_to_end(&mut bytes)?;
            read.bytes(bytes.len());
            #[cfg(test)]
            if let Some(hook) = AFTER_FILE_READ.take() {
                hook(path);
            }
            let now = Self::open_file_live(path)?;
            if bytes.len() as u64 != size
                || now.metadata()?.len() < size
                || !same_file(&file, &now)?
            {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            Ok(bytes)
        })
    }
    fn read_stamped_as(path: &Path, cap: u64, sharing: Sharing) -> io::Result<(Vec<u8>, String)> {
        let (bytes, file, stamp) = Self::read_with(path, cap, || Self::open_once(path, sharing))?;
        #[cfg(unix)]
        drop(file);
        #[cfg(windows)]
        let stamp = format!("{:?}:{stamp}", file_id(&file)?);
        Ok((bytes, stamp))
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn read_child(parent: &fs::File, path: &Path, cap: u64) -> io::Result<Vec<u8>> {
        Self::read_with(path, cap, || {
            let file = open(parent, path.file_name().ok_or_else(invalid)?, false)?;
            if !file.metadata()?.is_file() {
                return Err(invalid());
            }
            Ok(file)
        })
        .map(|(bytes, _, _)| bytes)
    }
    fn read_with(
        path: &Path,
        cap: u64,
        open: impl Fn() -> io::Result<fs::File>,
    ) -> io::Result<(Vec<u8>, fs::File, String)> {
        retry_replaced(|| Self::read_once(path, cap, &open))
    }
    fn read_once(
        _path: &Path,
        cap: u64,
        open: impl Fn() -> io::Result<fs::File>,
    ) -> io::Result<(Vec<u8>, fs::File, String)> {
        let mut read = crate::core::idle_pass::Span::begin("file_reads");
        let mut file = open()?;
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(3, 1);
        if file.metadata()?.len() > cap {
            return Err(invalid());
        }
        let before = stamp(&file, false)?;
        let mut bytes = Vec::new();
        (&mut file).take(cap + 1).read_to_end(&mut bytes)?;
        read.bytes(bytes.len());
        if bytes.len() as u64 > cap {
            return Err(invalid());
        }
        #[cfg(test)]
        if let Some(hook) = AFTER_FILE_READ.take() {
            hook(_path);
        }
        if stamp(&file, false)? != before {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok((bytes, file, before))
    }
    pub fn capture(folder: &Path) -> io::Result<Self> {
        Self::capture_directory(Directory::open(folder)?)
    }
    pub(crate) fn capture_eligibility(folder: &Path) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
        Self::capture_eligibility_stamped(folder).map(|result| result.captured)
    }

    pub(crate) fn capture_eligibility_stamped(folder: &Path) -> io::Result<StampedEligibility> {
        let mut snapshot = Self {
            directory: Directory::open(folder)?,
            files: Vec::new(),
            manifest: Vec::new(),
            transcript: Vec::new(),
            windows: serde_json::Value::Null,
        };
        let dir = Self::dir_stamp(&snapshot.directory.base)?;
        snapshot
            .add("manifest.json", 1024 * 1024)?
            .ok_or_else(invalid)?;
        let manifest_stamp = Self::stamp(&snapshot.files[0].file)?;
        let manifest = snapshot.bytes(0)?;
        if !crate::core::recording_guard::manifest_needs_transcript(&manifest) {
            return Ok(StampedEligibility {
                captured: None,
                stamp: EligibilityStamp {
                    dir,
                    manifest: manifest_stamp,
                    transcript: None,
                },
            });
        }
        let tx_name = if snapshot
            .add("hex-original/transcript.ndjson", JSON_MAX)?
            .is_some()
        {
            "hex-original/transcript.ndjson"
        } else {
            snapshot
                .add("transcript.ndjson", JSON_MAX)?
                .ok_or_else(invalid)?;
            "transcript.ndjson"
        };
        let tx_stamp = Self::stamp(&snapshot.files[1].file)?;
        let transcript = snapshot.bytes(1)?;
        Ok(StampedEligibility {
            captured: Some((manifest, transcript)),
            stamp: EligibilityStamp {
                dir,
                manifest: manifest_stamp,
                transcript: Some((tx_name, tx_stamp)),
            },
        })
    }
    fn capture_directory(directory: Directory) -> io::Result<Self> {
        let mut snapshot = Self {
            directory,
            files: Vec::new(),
            manifest: Vec::new(),
            transcript: Vec::new(),
            windows: serde_json::Value::Null,
        };
        snapshot
            .add("manifest.json", 1024 * 1024)?
            .ok_or_else(invalid)?;
        snapshot.manifest = snapshot.bytes(0)?;
        if snapshot
            .add("hex-original/transcript.ndjson", JSON_MAX)?
            .is_none()
        {
            snapshot
                .add("transcript.ndjson", JSON_MAX)?
                .ok_or_else(invalid)?;
        }
        snapshot.transcript = snapshot.bytes(1)?;
        if let Some(index) = snapshot.add("audio-evidence.json", JSON_MAX)? {
            snapshot.windows =
                serde_json::from_slice(&snapshot.bytes(index)?).map_err(|_| invalid())?;
        }
        for name in ["system.wav", "microphone.wav"] {
            let _ = snapshot.add(name, AUDIO_MAX)?;
        }
        Ok(snapshot)
    }
    fn add(&mut self, name: &'static str, cap: u64) -> io::Result<Option<usize>> {
        let Some(file) = self.directory.file(name)? else {
            return Ok(None);
        };
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(3, 1);
        if file.metadata()?.len() > cap {
            return Err(invalid());
        }
        let stamp = stamp(&file, false)?;
        self.files.push(Input {
            name,
            file,
            stamp,
            cap,
        });
        Ok(Some(self.files.len() - 1))
    }
    fn bytes(&mut self, index: usize) -> io::Result<Vec<u8>> {
        #[cfg(test)]
        BODY_READS.set(BODY_READS.get() + 1);
        let mut read = crate::core::idle_pass::Span::begin("file_reads");
        let input = &mut self.files[index];
        let mut bytes = Vec::new();
        (&mut input.file)
            .take(input.cap + 1)
            .read_to_end(&mut bytes)?;
        read.bytes(bytes.len());
        if bytes.len() as u64 > input.cap || stamp(&input.file, false)? != input.stamp {
            return Err(invalid());
        }
        Ok(bytes)
    }
    pub fn revision(&self) -> io::Result<String> {
        let files: Vec<_> = self.files.iter().map(|f| (f.name, &f.stamp)).collect();
        stamp_key(&self.directory.base, &files)
    }
    pub(crate) fn stamps_key(folder: &Path) -> io::Result<String> {
        fn collect(directory: &mut Directory) -> io::Result<Vec<(&'static str, String)>> {
            fn push(
                directory: &mut Directory,
                owned: &mut Vec<(&'static str, String)>,
                name: &'static str,
                cap: u64,
            ) -> io::Result<bool> {
                let Some(file) = directory.file(name)? else {
                    return Ok(false);
                };
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(3, 1);
                if file.metadata()?.len() > cap {
                    return Err(invalid());
                }
                owned.push((name, stamp(&file, false)?));
                Ok(true)
            }
            let mut owned: Vec<(&'static str, String)> = Vec::new();
            if !push(directory, &mut owned, "manifest.json", 1024 * 1024)? {
                return Err(invalid());
            }
            if !push(
                directory,
                &mut owned,
                "hex-original/transcript.ndjson",
                JSON_MAX,
            )? && !push(directory, &mut owned, "transcript.ndjson", JSON_MAX)?
            {
                return Err(invalid());
            }
            push(directory, &mut owned, "audio-evidence.json", JSON_MAX)?;
            for name in ["system.wav", "microphone.wav"] {
                push(directory, &mut owned, name, AUDIO_MAX)?;
            }
            Ok(owned)
        }
        let mut directory = Directory::open(folder)?;
        let first = collect(&mut directory)?;
        #[cfg(all(test, target_os = "linux"))]
        if let Some(hook) = AFTER_FILE_READ.take() {
            hook(folder);
        }
        let second = collect(&mut directory)?;
        if first != second {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let files: Vec<_> = first.iter().map(|(name, stamp)| (*name, stamp)).collect();
        stamp_key(&directory.base, &files)
    }
    pub(crate) fn wav_header(
        &mut self,
        track: &str,
    ) -> io::Result<Option<crate::core::meeting_watch::WavHeader>> {
        let name = match track {
            "system" => "system.wav",
            "microphone" => "microphone.wav",
            _ => return Err(invalid()),
        };
        let Some(input) = self.files.iter_mut().find(|f| f.name == name) else {
            return Ok(None);
        };
        input.file.seek(SeekFrom::Start(0))?;
        let length = input.file.metadata()?.len();
        let header = crate::core::meeting_watch::wav_header(&mut input.file, length)?;
        if stamp(&input.file, false)? != input.stamp {
            return Err(invalid());
        }
        Ok(Some(header))
    }
    pub fn stage(&mut self, work: &Path) -> io::Result<tempfile::TempDir> {
        let copy = tempfile::Builder::new()
            .prefix("inputs-")
            .tempdir_in(work)?;
        for input in &mut self.files {
            let path = copy.path().join(input.name);
            let parent = path.parent().ok_or_else(invalid)?;
            fs::create_dir_all(parent)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let mut output = options.open(path)?;
            let n = match input.name {
                "manifest.json" => {
                    output.write_all(&self.manifest)?;
                    self.manifest.len() as u64
                }
                "transcript.ndjson" | "hex-original/transcript.ndjson" => {
                    output.write_all(&self.transcript)?;
                    self.transcript.len() as u64
                }
                "audio-evidence.json" => {
                    let bytes = serde_json::to_vec(&self.windows)?;
                    output.write_all(&bytes)?;
                    bytes.len() as u64
                }
                _ => {
                    input.file.seek(SeekFrom::Start(0))?;
                    io::copy(&mut (&mut input.file).take(input.cap + 1), &mut output)?
                }
            };
            output.flush()?;
            if n > input.cap || stamp(&input.file, false)? != input.stamp {
                return Err(invalid());
            }
        }
        Ok(copy)
    }
}

#[cfg(all(test, windows))]
pub(in crate::core) mod windows_tests {
    use super::*;
    use std::time::Duration;

    pub(in crate::core) fn rewrite_preserving_modified(path: &Path, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        let metadata = file.metadata().unwrap();
        assert_eq!(metadata.len(), bytes.len() as u64);
        let modified = metadata.modified().unwrap();
        // Separate the original and rewritten NTFS timestamps across Windows clock ticks.
        std::thread::sleep(Duration::from_millis(32));
        file.write_all(bytes).unwrap();
        file.set_modified(modified).unwrap();
        drop(file);
        assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
    }

    #[test]
    fn only_a_live_read_lets_others_write_the_open_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("live.ndjson");
        fs::write(&path, b"one\n").unwrap();
        let append = || fs::OpenOptions::new().append(true).open(&path);
        let held = Snapshot::open_file(&path).unwrap();
        assert_eq!(append().unwrap_err().raw_os_error(), Some(32));
        drop(held);
        let held = Snapshot::open_file_live(&path).unwrap();
        append().unwrap().write_all(b"two\n").unwrap();
        let (bytes, _) = Snapshot::read_file_live(&path, 100).unwrap();
        assert_eq!(bytes, b"one\ntwo\n");
        drop(held);
    }

    #[test]
    fn stamp_detects_same_size_rewrite_with_restored_modified_time() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("input.txt");
        fs::write(&path, b"old").unwrap();
        let before = Snapshot::stamp(&Snapshot::open_file(&path).unwrap()).unwrap();
        assert_eq!(Snapshot::read_stamped(&path, 3).unwrap().1, before);

        rewrite_preserving_modified(&path, b"new");

        let (bytes, after) = Snapshot::read_stamped(&path, 3).unwrap();
        assert_eq!(bytes, b"new");
        assert_ne!(after, before);
        assert_eq!(
            Snapshot::stamp(&Snapshot::open_file(&path).unwrap()).unwrap(),
            after
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn unstable_single_file_sample_defers_and_retries() {
        let (_root, folder) = fixture();
        let path = folder.join("transcript.ndjson");
        let original = fs::read(&path).unwrap();
        AFTER_FILE_READ.set(Some(|path| {
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
        }));
        assert_eq!(
            Snapshot::read_file(&path, JSON_MAX).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(Snapshot::read_file(&path, JSON_MAX).unwrap(), original);
        assert_eq!(
            Snapshot::read_file(&path, 1).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    #[test]
    fn a_file_replaced_during_the_read_is_read_again() {
        let (_root, folder) = fixture();
        let path = folder.join("transcript.ndjson");
        AFTER_FILE_READ.set(Some(|path| {
            let next = path.with_extension("next");
            fs::write(&next, b"replacement").unwrap();
            fs::rename(next, path).unwrap();
        }));
        assert_eq!(
            Snapshot::read_file(&path, JSON_MAX).unwrap(),
            b"replacement"
        );
        AFTER_FILE_READ.set(Some(|path| fs::remove_file(path).unwrap()));
        assert_eq!(
            Snapshot::read_file(&path, JSON_MAX).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    #[test]
    fn a_file_replaced_during_every_read_is_busy_after_the_last_try() {
        fn replace(path: &Path) {
            let mut tries = fs::read(path).unwrap();
            tries.push(b'x');
            let next = path.with_extension("next");
            fs::write(&next, tries).unwrap();
            fs::rename(next, path).unwrap();
            AFTER_FILE_READ.set(Some(replace));
        }
        let (_root, folder) = fixture();
        let path = folder.join("transcript.ndjson");
        fs::write(&path, b"").unwrap();
        AFTER_FILE_READ.set(Some(replace));
        let error = Snapshot::read_file(&path, JSON_MAX).unwrap_err();
        AFTER_FILE_READ.set(None);
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(&path).unwrap().len(), REPLACED_TRIES);
    }
    #[test]
    fn an_open_file_with_no_links_is_busy_and_a_hard_link_is_unsafe() {
        let (root, folder) = fixture();
        let path = folder.join("transcript.ndjson");
        let file = Snapshot::open_file(&path).unwrap();
        fs::hard_link(&path, root.path().join("second")).unwrap();
        for error in [
            Snapshot::stamp(&file).unwrap_err(),
            Snapshot::open_file(&path).unwrap_err(),
            Snapshot::read_file(&path, JSON_MAX).unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        fs::remove_file(root.path().join("second")).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            Snapshot::stamp(&file).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
    #[test]
    fn replaced_files_are_retried_a_bounded_number_of_times() {
        let mut tries = 0;
        let read = retry_replaced(|| {
            tries += 1;
            if tries < 3 {
                return Err(link_error(0));
            }
            Ok(tries)
        });
        assert_eq!(read.unwrap(), 3);
        let mut tries = 0;
        let error = retry_replaced(|| -> io::Result<()> {
            tries += 1;
            Err(link_error(0))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(tries, REPLACED_TRIES);
        let mut tries = 0;
        let error = retry_replaced(|| -> io::Result<()> {
            tries += 1;
            Err(link_error(2))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(tries, 1);
    }
    #[test]
    fn stamps_key_defers_when_a_file_changes_between_stamp_passes() {
        let (_root, folder) = fixture();
        AFTER_FILE_READ.set(Some(|path| {
            fs::write(
                path.join("transcript.ndjson"),
                br#"{"text":"replacement synthetic words here"}"#,
            )
            .unwrap();
        }));
        assert_eq!(
            Snapshot::stamps_key(&folder).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(Snapshot::stamps_key(&folder).is_ok());
    }
    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("meetings/123-4");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            br#"{"status":"complete","duration_ms":30000}"#,
        )
        .unwrap();
        fs::write(
            folder.join("transcript.ndjson"),
            serde_json::json!({"text":vec!["word";25].join(" ")}).to_string(),
        )
        .unwrap();
        (root, folder)
    }
    #[test]
    fn refuses_hardlinked_outside_inputs_for_every_role() {
        for name in [
            "manifest.json",
            "transcript.ndjson",
            "audio-evidence.json",
            "system.wav",
            "microphone.wav",
            "hex-original/transcript.ndjson",
        ] {
            let (root, folder) = fixture();
            let outside = root.path().join("outside");
            fs::write(&outside, b"{}").unwrap();
            let target = folder.join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            if target.exists() {
                fs::remove_file(&target).unwrap();
            }
            fs::hard_link(&outside, target).unwrap();
            assert!(Snapshot::capture(&folder).is_err(), "{name}");
        }
    }
    #[test]
    fn discovery_cannot_authorize_a_later_transcript_or_ancestor_symlink() {
        for ancestor in [false, true] {
            let (root, folder) = fixture();
            let meetings = folder.parent().unwrap();
            let discovered = fs::read_dir(meetings)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let outside = root.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(
                outside.join("manifest.json"),
                br#"{"status":"complete","duration_ms":29999}"#,
            )
            .unwrap();
            fs::write(
                outside.join("transcript.ndjson"),
                br#"{"text":"outside synthetic data"}"#,
            )
            .unwrap();
            if ancestor {
                fs::rename(meetings, root.path().join("saved-meetings")).unwrap();
                let replacement = root.path().join("replacement");
                fs::create_dir(&replacement).unwrap();
                fs::rename(&outside, replacement.join("123-4")).unwrap();
                symlink(replacement, meetings).unwrap();
            } else {
                fs::remove_file(discovered.join("transcript.ndjson")).unwrap();
                symlink(
                    outside.join("transcript.ndjson"),
                    discovered.join("transcript.ndjson"),
                )
                .unwrap();
            }
            assert!(Snapshot::capture(&discovered).is_err());
            assert_eq!(
                crate::core::recording_guard::eligibility(root.path(), meetings, "123-4").unwrap(),
                crate::core::recording_guard::Eligibility::Unknown
            );
            assert!(
                !root
                    .path()
                    .join("local/recording-guard/123-4.json")
                    .exists(),
                "unsafe input persisted a short-recording decision"
            );
        }
    }
    #[test]
    fn refuses_symlinks_at_every_input_and_directory_component() {
        for name in [
            "manifest.json",
            "transcript.ndjson",
            "audio-evidence.json",
            "system.wav",
            "microphone.wav",
            "hex-original/transcript.ndjson",
        ] {
            let (root, folder) = fixture();
            let source = root.path().join("outside");
            fs::write(&source, b"[]").unwrap();
            let target = folder.join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            if target.exists() {
                fs::remove_file(&target).unwrap();
            }
            symlink(&source, target).unwrap();
            assert!(Snapshot::capture(&folder).is_err(), "{name}");
        }
        let (root, folder) = fixture();
        symlink(&folder, root.path().join("linked")).unwrap();
        assert!(Snapshot::capture(&root.path().join("linked")).is_err());
        fs::create_dir(root.path().join("outside")).unwrap();
        symlink(root.path().join("outside"), folder.join("hex-original")).unwrap();
        assert!(Snapshot::capture(&folder).is_err());
    }
    #[test]
    fn component_swaps_cannot_change_the_pinned_snapshot() {
        let (root, folder) = fixture();
        fs::write(folder.join("system.wav"), b"pinned audio").unwrap();
        let mut captured = Snapshot::capture(&folder).unwrap();
        let saved = folder.with_extension("saved");
        fs::rename(&folder, &saved).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("system.wav"), b"replacement audio").unwrap();
        let work = root.path().join("work");
        fs::create_dir(&work).unwrap();
        let staged = captured.stage(&work).unwrap();
        assert_eq!(
            fs::read(staged.path().join("system.wav")).unwrap(),
            b"pinned audio"
        );
        let mut directory = Directory::open(&saved).unwrap();
        fs::create_dir(saved.join("hex-original")).unwrap();
        fs::rename(saved.join("hex-original"), saved.join("old-original")).unwrap();
        symlink(&folder, saved.join("hex-original")).unwrap();
        assert!(directory.file("hex-original/transcript.ndjson").is_err());
    }
    #[test]
    fn rejects_special_files_without_blocking() {
        for kind in ["fifo", "socket", "directory", "device"] {
            let (_root, folder) = fixture();
            let path = folder.join("system.wav");
            let _socket;
            match kind {
                "fifo" => {
                    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
                    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
                }
                "socket" => {
                    _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
                }
                "directory" => fs::create_dir(&path).unwrap(),
                _ => {
                    symlink("/dev/zero", &path).unwrap();
                }
            }
            assert!(Snapshot::capture(&folder).is_err(), "{kind}");
        }
    }
    #[test]
    fn caps_each_input_before_allocating_or_reading() {
        for (name, cap) in [
            ("manifest.json", 1024 * 1024),
            ("transcript.ndjson", JSON_MAX),
            ("audio-evidence.json", JSON_MAX),
            ("system.wav", AUDIO_MAX),
            ("microphone.wav", AUDIO_MAX),
        ] {
            let (_root, folder) = fixture();
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(folder.join(name))
                .unwrap()
                .set_len(cap + 1)
                .unwrap();
            assert!(Snapshot::capture(&folder).is_err(), "{name}");
        }
    }
    #[test]
    fn eligibility_and_processing_share_captured_bytes() {
        let (root, folder) = fixture();
        let mut captured = Snapshot::capture(&folder).unwrap();
        let eligible = crate::core::recording_guard::eligibility_captured(
            root.path(),
            "123-4",
            &captured.manifest,
            &captured.transcript,
            None,
        )
        .unwrap();
        assert_eq!(
            eligible,
            crate::core::recording_guard::Eligibility::Eligible
        );
        let original = captured.transcript.clone();
        let work = root.path().join("work");
        fs::create_dir(&work).unwrap();
        let staged = captured.stage(&work).unwrap();
        fs::rename(folder.join("transcript.ndjson"), folder.join("old")).unwrap();
        fs::write(folder.join("transcript.ndjson"), b"untrusted replacement").unwrap();
        assert_eq!(
            fs::read(staged.path().join("transcript.ndjson")).unwrap(),
            original
        );
    }
}
