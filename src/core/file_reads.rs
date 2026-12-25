//! Capped regular-file reads; a refresh shares bytes instead of reading a file repeatedly.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};
pub const JOURNAL_MAX: u64 = 4 * 1024 * 1024;
pub const SUMMARY_MAX: u64 = 16 * 1024 * 1024;
pub const STORE_MAX: u64 = 256 * 1024 * 1024;
pub const ENTRIES_MAX: usize = 8192;
#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub reads: usize,
    pub bytes: usize,
    pub skipped: usize,
    pub entries: usize,
    pub temporary: bool,
}
#[derive(Default)]
pub(crate) struct Cache {
    files: HashMap<PathBuf, Result<Arc<[u8]>, io::ErrorKind>>,
    dirs: HashMap<PathBuf, Vec<Arc<fs::DirEntry>>>,
    reparse_ok: HashSet<PathBuf>,
    eligibility: HashMap<PathBuf, super::recording_guard::Eligibility>,
    stats: Stats,
    failed: Vec<PathBuf>,
}
thread_local! {
    static CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) };
    static UNCACHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// Bypasses the refresh cache on this thread until dropped.
pub(crate) struct Uncached(std::marker::PhantomData<std::rc::Rc<()>>);
impl Uncached {
    pub(crate) fn begin() -> Self {
        UNCACHED.with(|depth| depth.set(depth.get() + 1));
        Self(Default::default())
    }
}
impl Drop for Uncached {
    fn drop(&mut self) {
        UNCACHED.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}
fn uncached() -> bool {
    UNCACHED.with(|depth| depth.get() > 0)
}
pub struct Scope(std::marker::PhantomData<std::rc::Rc<()>>);
impl Scope {
    pub fn begin() -> Self {
        CACHE.with(|c| {
            assert!(c.borrow().is_none());
            *c.borrow_mut() = Some(Cache::default());
        });
        Self(Default::default())
    }
    pub(crate) fn take_cache(self) -> Cache {
        let taken = CACHE.with(|c| c.borrow_mut().take()).unwrap_or_default();
        std::mem::forget(self);
        taken
    }
    pub fn failed(&self) -> Vec<PathBuf> {
        CACHE.with(|c| {
            c.borrow()
                .as_ref()
                .map(|c| c.failed.clone())
                .unwrap_or_default()
        })
    }
    pub fn stats(&self) -> Stats {
        CACHE.with(|c| c.borrow().as_ref().map(|c| c.stats).unwrap_or_default())
    }
}
pub(crate) fn merge_cache(child: Cache) {
    CACHE.with(|c| {
        if let Some(parent) = c.borrow_mut().as_mut() {
            parent.files.extend(child.files);
            parent.dirs.extend(child.dirs);
            parent.reparse_ok.extend(child.reparse_ok);
            parent.eligibility.extend(child.eligibility);
            parent.stats.reads += child.stats.reads;
            parent.stats.bytes += child.stats.bytes;
            parent.stats.skipped += child.stats.skipped;
            parent.stats.entries += child.stats.entries;
            parent.stats.temporary |= child.stats.temporary;
            for path in child.failed {
                if !parent.failed.iter().any(|p| p == &path) {
                    parent.failed.push(path);
                }
            }
        }
    });
}
pub(crate) fn reparse_checked(path: &Path) -> bool {
    CACHE.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|c| c.reparse_ok.contains(path))
    })
}
pub(crate) fn mark_reparse_ok(path: &Path) {
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.reparse_ok.insert(path.into());
        }
    });
}
pub(crate) fn cached_eligibility(folder: &Path) -> Option<super::recording_guard::Eligibility> {
    CACHE.with(|c| {
        c.borrow()
            .as_ref()
            .and_then(|c| c.eligibility.get(folder).copied())
    })
}
pub(crate) fn cache_eligibility(folder: &Path, value: super::recording_guard::Eligibility) {
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.eligibility.insert(folder.into(), value);
        }
    });
}
impl Drop for Scope {
    fn drop(&mut self) {
        CACHE.with(|c| *c.borrow_mut() = None);
    }
}
pub fn refreshing() -> bool {
    CACHE.with(|c| c.borrow().is_some())
}
pub fn not_refreshed(path: &Path) {
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut()
            && !c.failed.iter().any(|p| p == path)
        {
            c.failed.push(path.into());
        }
    });
}
pub fn error(path: &Path, error: &io::Error) {
    not_refreshed(path);
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.stats.skipped += 1;
            c.stats.temporary |= matches!(error.raw_os_error(), Some(32 | 33));
        }
    });
}
pub fn skipped() {
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.stats.skipped += 1;
        }
    });
}
pub fn regular(meta: &fs::Metadata) -> bool {
    meta.is_file() && !crate::platform::linked(meta)
}
pub fn directory(path: &Path) -> bool {
    ({
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(3, 1);
        fs::symlink_metadata
    })(path)
    .is_ok_and(|m| m.is_dir() && !crate::platform::linked(&m))
}
pub fn checked_metadata(path: &Path) -> io::Result<fs::Metadata> {
    for parent in path.ancestors().skip(1) {
        if reparse_checked(parent) {
            continue;
        }
        match ({
            #[cfg(tenwh_r2)]
            crate::core::file_reads::r2::count(3, 1);
            fs::symlink_metadata
        })(parent)
        {
            Ok(m) if crate::platform::linked(&m) => {
                return Err(super::store_io::linked_path_with_kind(
                    io::ErrorKind::PermissionDenied,
                ));
            }
            Ok(_) => mark_reparse_ok(parent),
            Err(_) => {}
        }
    }
    let m = ({
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(3, 1);
        fs::symlink_metadata
    })(path)?;
    if !regular(&m) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Not a regular file",
        ));
    }
    Ok(m)
}
pub(crate) fn read_fresh(path: &Path, cap: u64) -> io::Result<Arc<[u8]>> {
    super::meeting_router::inputs::Snapshot::read_file(path, cap).map(Arc::<[u8]>::from)
}

pub fn read(path: &Path, cap: u64) -> io::Result<Arc<[u8]>> {
    read_with(path, cap, read_fresh)
}
/// Like `read`, for the live transcript: the recorder can add to it meanwhile, so the last
/// line can be cut.
pub fn read_live(path: &Path, cap: u64) -> io::Result<Arc<[u8]>> {
    read_with(path, cap, |path, cap| {
        super::meeting_router::inputs::Snapshot::read_file_growing(path, cap).map(Arc::<[u8]>::from)
    })
}
fn read_with(
    path: &Path,
    cap: u64,
    fresh: fn(&Path, u64) -> io::Result<Arc<[u8]>>,
) -> io::Result<Arc<[u8]>> {
    if uncached() {
        return fresh(path, cap);
    }
    if let Some(cached) =
        CACHE.with(|c| c.borrow().as_ref().and_then(|c| c.files.get(path).cloned()))
    {
        return cached
            .map_err(|kind| io::Error::new(kind, "File skipped"))
            .and_then(|b| {
                if b.len() as u64 <= cap {
                    Ok(b)
                } else {
                    Err(io::Error::new(io::ErrorKind::InvalidData, "File too large"))
                }
            });
    }
    let result = fresh(path, cap);
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            if let Ok(b) = &result {
                c.stats.reads += 1;
                c.stats.bytes += b.len();
            } else if result
                .as_ref()
                .err()
                .is_some_and(|e| e.kind() != io::ErrorKind::NotFound)
            {
                c.stats.skipped += 1;
                c.stats.temporary |= result
                    .as_ref()
                    .err()
                    .is_some_and(|e| matches!(e.raw_os_error(), Some(32 | 33)));
                c.failed.push(path.into());
            }
            if !result
                .as_ref()
                .err()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                c.files.insert(
                    path.into(),
                    result.as_ref().map(Arc::clone).map_err(|e| e.kind()),
                );
            }
        }
    });
    result
}
pub fn text(path: &Path, cap: u64) -> io::Result<String> {
    String::from_utf8(read(path, cap)?.to_vec())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid text"))
}
/// Like `text`, through [`read_live`]. Leaves out a character that is cut at the end.
pub fn text_live(path: &Path, cap: u64) -> io::Result<String> {
    let mut bytes = read_live(path, cap)?.to_vec();
    if let Err(error) = std::str::from_utf8(&bytes)
        && error.error_len().is_none()
    {
        bytes.truncate(error.valid_up_to());
    }
    String::from_utf8(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid text"))
}
/// Forget a failed read and the listing that named the file, so both can be tried again.
pub(super) fn forget(path: &Path) {
    CACHE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.files.remove(path);
            c.failed.retain(|failed| failed != path);
            if let Some(folder) = path.parent() {
                c.dirs.remove(folder);
            }
        }
    });
}
/// List a folder. When an entry disappears meanwhile, start again, because its replacement may be
/// absent from this listing. Every restart needs another missing name, so this always ends.
pub fn entries(path: &Path) -> io::Result<Vec<Arc<fs::DirEntry>>> {
    let uncached = uncached();
    if !uncached
        && let Some(cached) =
            CACHE.with(|c| c.borrow().as_ref().and_then(|c| c.dirs.get(path).cloned()))
    {
        return Ok(cached);
    }
    let result = (|| {
        match ({
            #[cfg(tenwh_r2)]
            crate::core::file_reads::r2::count(3, 1);
            fs::symlink_metadata
        })(path)
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
            Ok(m) if !m.is_dir() || crate::platform::linked(&m) => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsafe folder"));
            }
            Ok(_) => {}
        }
        let mut out = Vec::new();
        let mut missing = HashSet::new();
        let mut listing = ({
            #[cfg(tenwh_r2)]
            crate::core::file_reads::r2::count(4, 1);
            fs::read_dir
        })(path)?
        .enumerate();
        while let Some((n, e)) = listing.next() {
            if n >= ENTRIES_MAX {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Folder entry limit exceeded",
                ));
            }
            let entry = e?;
            let m = match ({
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(3, 1);
                fs::symlink_metadata
            })(entry.path())
            {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if missing.insert(entry.file_name()) {
                        out.clear();
                        listing = ({
                            #[cfg(tenwh_r2)]
                            crate::core::file_reads::r2::count(4, 1);
                            fs::read_dir
                        })(path)?
                        .enumerate();
                    }
                    continue;
                }
                m => m?,
            };
            if !crate::platform::linked(&m) && (m.is_file() || m.is_dir()) {
                out.push(Arc::new(entry));
            } else {
                skipped();
            }
        }
        out.sort_by_key(|e| e.file_name());
        Ok(out)
    })();
    match &result {
        Ok(out) => {
            if !uncached {
                CACHE.with(|c| {
                    if let Some(c) = c.borrow_mut().as_mut() {
                        c.stats.entries += out.len();
                        c.dirs.insert(path.into(), out.clone());
                    }
                });
            }
        }
        Err(e) if !uncached => error(path, e),
        Err(_) => {}
    }
    result
}
pub fn dir_iter(path: &Path) -> io::Result<impl Iterator<Item = io::Result<Arc<fs::DirEntry>>>> {
    Ok(entries(path)?.into_iter().map(Ok))
}

pub(crate) fn nofollow(path: &Path) -> io::Result<fs::File> {
    super::meeting_router::inputs::Snapshot::open_file(path)
}

#[cfg(tenwh_r2)]
pub mod r2 {
    use std::{
        cell::Cell,
        sync::atomic::{AtomicU64, Ordering::Relaxed},
        time::Instant,
    };
    // Total, then per-worker sections. Fields are elapsed ns, bytes, opens, stats, listings, ancestor opens.
    static ROWS: [[AtomicU64; 6]; 9] = [const { [const { AtomicU64::new(0) }; 6] }; 9];
    thread_local! { static PART: Cell<usize> = const {Cell::new(0)}; }
    pub fn count(field: usize, n: u64) {
        ROWS[0][field].fetch_add(n, Relaxed);
        PART.with(|p| {
            if p.get() != 0 {
                ROWS[p.get()][field].fetch_add(n, Relaxed);
            }
        });
    }
    pub fn row(i: usize) -> [u64; 6] {
        std::array::from_fn(|j| ROWS[i][j].load(Relaxed))
    }
    pub struct Section(usize, Instant);
    pub fn section(i: usize) -> Section {
        Section(PART.with(|p| p.replace(i)), Instant::now())
    }
    impl Drop for Section {
        fn drop(&mut self) {
            let i = PART.with(|p| p.replace(self.0));
            ROWS[i][0].fetch_add(self.1.elapsed().as_nanos() as u64, Relaxed);
        }
    }
}
