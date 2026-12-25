mod orphans;
pub use orphans::{Availability, Orphan};
mod wiring;
pub use wiring::{SweepContext, SweepReport, check_availability};

use super::{
    Clip, Kind,
    bundle::{self, BUNDLE, VIDEO, require, validate_id},
};
use crate::core::{self, file_reads, store_io};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

pub struct Store {
    pub(super) root: PathBuf,
    pub(super) state: PathBuf,
}

fn directory(path: &Path) -> io::Result<()> {
    require(
        path.is_absolute()
            && !path.components().any(|c| c == Component::ParentDir)
            && path.ancestors().all(file_reads::directory),
    )
}

fn check_private(path: &Path) -> io::Result<()> {
    directory(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = path.metadata()?;
        // SAFETY: geteuid has no preconditions.
        require(m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0)?;
    }
    Ok(())
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(windows)]
fn local(path: &Path) -> io::Result<()> {
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let root = [drive as u16, 58, 92, 0];
    // SAFETY: root is a terminated drive root valid for the call.
    require(unsafe { GetDriveTypeW(root.as_ptr()) } == 3)
}

#[cfg(target_os = "linux")]
fn local(path: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let name =
        CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: name is terminated and info is writable for one statfs.
    if unsafe { libc::statfs(name.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful statfs initialized info.
    let magic = unsafe { info.assume_init() }.f_type as u32;
    require(matches!(
        magic,
        0xef53 | 0x58465342 | 0x9123683e | 0x794c7630 | 0x01021994 | 0xf2f52010
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn local(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
pub(super) fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let name =
        |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput);
    let (a, b) = (name(from)?, name(to)?);
    // SAFETY: both paths are absolute, terminated and live through renameat2.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let name = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (a, b) = (name(from), name(to));
    // SAFETY: both buffers are terminated and valid through the call. No replace or copy flags.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn publish(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(super) fn flush(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn metadata_temp(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
}

const ATTACH_LOCK: &str = "attach.lock";
const TURNS: [&str; 2] = ["attach.lock.turn1.lock", "attach.lock.turn2.lock"];

fn discard_files(slot: &Path, pending: &Path, folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for dir in [slot, pending, folder] {
        match fs::symlink_metadata(dir) {
            Err(e) if dir != slot && e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e),
            Ok(m) => require(m.is_dir() && !crate::platform::linked(&m))?,
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().ok_or(io::ErrorKind::InvalidData)?;
            if dir == slot {
                if name == "pending" {
                    continue;
                }
                require(name == ATTACH_LOCK || TURNS.contains(&name))?;
            } else if dir == pending {
                if name == BUNDLE {
                    continue;
                }
                require(name == "destination.json" || metadata_temp(name, ".destination.json."))?;
            } else {
                require(
                    name == VIDEO
                        || name == "annotation.json"
                        || metadata_temp(name, ".annotation.json."),
                )?;
            }
            if name == ATTACH_LOCK {
                require(file_reads::regular(&entry.metadata()?))?;
            } else {
                file_reads::checked_metadata(&entry.path())?;
                files.push(entry.path());
            }
        }
    }
    Ok(files)
}

impl Store {
    /// Include any additional configured shares and live import roots.
    pub fn open(state: &Path, shares: &[PathBuf]) -> io::Result<Self> {
        let mut excluded = core::annotations::annotation_roots();
        excluded.extend([
            core::meetings_dir(),
            core::peers_dir(),
            core::state_dir(),
            crate::platform::data_home().join("hex"),
        ]);
        excluded.extend_from_slice(shares);
        Self::under(&crate::platform::local_home(), state, &excluded)
    }

    pub(super) fn under(base: &Path, state: &Path, excluded: &[PathBuf]) -> io::Result<Self> {
        #[cfg(unix)]
        if base.is_absolute() && !base.try_exists()? {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(base)?;
        }
        local(base)?;
        directory(base)?;
        let root = base.join("sidenote-screen");
        for other in excluded.iter().map(PathBuf::as_path).chain([state]) {
            require(other.is_absolute() && !other.components().any(|c| c == Component::ParentDir))?;
            let mut resolved = other.to_owned();
            let mut missing = vec![];
            while !resolved.try_exists()? {
                missing.push(
                    resolved
                        .file_name()
                        .ok_or(io::ErrorKind::InvalidInput)?
                        .to_owned(),
                );
                require(resolved.pop())?;
            }
            resolved = resolved.canonicalize()?;
            resolved.extend(missing.into_iter().rev());
            let candidate = base.canonicalize()?.join("sidenote-screen");
            let normalized = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
            let (a, b) = (normalized(&candidate), normalized(&resolved));
            require(!a.starts_with(&b) && !b.starts_with(&a))?;
        }
        if !root.try_exists()? {
            private_dir(&root)?;
        }
        check_private(&root)?;
        local(&root)?;
        Ok(Self {
            root,
            state: state.to_owned(),
        })
    }

    pub(super) fn slot(&self, id: &str) -> io::Result<PathBuf> {
        validate_id(id)?;
        check_private(&self.root)?;
        let slot = self.root.join(id);
        if slot.try_exists()? {
            check_private(&slot)?;
        }
        Ok(slot)
    }

    /// Reserve once before starting the worker. Only this path may receive its MP4.
    pub fn stage(&self, id: &str) -> io::Result<PathBuf> {
        let slot = self.slot(id)?;
        private_dir(&slot)?;
        let pending = slot.join("pending");
        private_dir(&pending)?;
        let folder = pending.join(BUNDLE);
        private_dir(&folder)?;
        for dir in [&pending, &slot, &self.root] {
            flush(dir)?;
        }
        Ok(folder.join(VIDEO))
    }

    pub fn discard(&self, id: &str) -> io::Result<()> {
        let slot = self.slot(id)?;
        directory(&slot)?;
        let pending = slot.join("pending");
        let folder = pending.join(BUNDLE);
        let lock = slot.join(ATTACH_LOCK);
        if !lock.try_exists()? {
            discard_files(&slot, &pending, &folder)?;
        }
        let guard = store_io::try_lock(&lock)?;
        for path in discard_files(&slot, &pending, &folder)? {
            if let Err(e) = fs::remove_file(path)
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e);
            }
        }
        for path in [folder, pending] {
            if let Err(e) = fs::remove_dir(path)
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e);
            }
        }
        drop(guard);
        fs::remove_file(lock)?;
        fs::remove_dir(slot)?;
        flush(&self.root)
    }

    pub fn recovery(&self) -> io::Result<Vec<String>> {
        check_private(&self.root)?;
        let mut ids = vec![];
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            let Some(id) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if validate_id(id).is_ok()
                && check_private(&path).is_ok()
                && !file_reads::directory(&path.join("saved/attached"))
            {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }

    pub(super) fn seal(
        &self,
        clip: &Clip,
        created: i64,
        kind: Kind,
        intent: &[u8],
        mut check: impl FnMut(u8) -> io::Result<()>,
    ) -> io::Result<Clip> {
        let slot = self.slot(&clip.capture_id)?;
        let pending = slot.join("pending");
        let saved = slot.join("saved");
        let folder = pending.join(BUNDLE);
        let final_video = saved.join(BUNDLE).join(VIDEO);
        let staged = folder.join(VIDEO);
        require(clip.video == staged || clip.video == final_video)?;
        require(clip.pictures.is_empty() && clip.marks.is_empty() && clip.comments.is_empty())?;
        directory(&slot)?;
        if !saved.try_exists()? {
            directory(&folder)?;
            require(clip.video == staged)?;
            check(0)?;
            core::annotations::check_video(&staged)?;
            file_reads::nofollow(&staged)?;
            fs::OpenOptions::new()
                .write(true)
                .open(&staged)?
                .sync_all()?;
            check(1)?;
            let link = pending.join("destination.json");
            if !link.try_exists()? {
                bundle::write_new(&link, intent)?;
            }
            require(file_reads::read_fresh(&link, 8192)?.as_ref() == intent)?;
            check(2)?;
            if !folder.join("annotation.json").try_exists()? {
                bundle::finish(&folder, clip, created, kind)?;
            }
            let c = bundle::read(&folder, &clip.capture_id)?;
            require(c.data.duration_ms == clip.duration_ms && c.data.created_at_ms == created)?;
            check(3)?;
            flush(&folder)?;
            flush(&pending)?;
            check(4)?;
            publish(&pending, &saved)?;
            check(5)?;
        }
        flush(&slot)?;
        directory(&saved)?;
        require(file_reads::read_fresh(&saved.join("destination.json"), 8192)?.as_ref() == intent)?;
        let c = bundle::read(&saved.join(BUNDLE), &clip.capture_id)?;
        require(c.data.duration_ms == clip.duration_ms && c.data.created_at_ms == created)?;
        Ok(Clip {
            video: final_video,
            ..clip.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn faults_preserve_one_whole_video() {
        for boundary in 0..=5 {
            let tmp = tempfile::tempdir().unwrap();
            let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
            let video = store.stage("sn-example").unwrap();
            let clip = bundle::fixture(video.parent().unwrap());
            assert!(store.stage("sn-example").is_err());
            assert!(
                store
                    .seal(&clip, 1, Kind::Display, b"{}", |i| if i == boundary {
                        Err(io::Error::other("full"))
                    } else {
                        Ok(())
                    })
                    .is_err()
            );
            assert_eq!(store.recovery().unwrap(), ["sn-example"]);
            let saved = store
                .root
                .join("sn-example/saved/clip.hexannotation/recording.mp4");
            assert_ne!(video.exists(), saved.exists());
            assert!(core::annotations::scan(&store.root).captures.is_empty());
            let result = store
                .seal(&clip, 1, Kind::Display, b"{}", |_| Ok(()))
                .unwrap();
            assert_eq!(fs::read(result.video).unwrap(), b"synthetic mp4");
            assert!(store.discard("sn-example").is_err());
        }
    }
    #[cfg(unix)]
    #[test]
    fn a_missing_base_folder_is_created_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("home/state");
        let store = Store::under(&base, &tmp.path().join("app"), &[]).unwrap();
        store.stage("sn-example").unwrap();
        assert_eq!(base.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    #[test]
    fn refuses_overlap_escape_and_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            Store::under(
                tmp.path(),
                &tmp.path().join("state"),
                &[tmp.path().to_owned()]
            )
            .is_err()
        );
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        for id in ["sn-../x", "sn-A", "sn-x:y", "sn-", "other"] {
            assert!(store.stage(id).is_err());
        }
        let video = store.stage("sn-example").unwrap();
        bundle::fixture(video.parent().unwrap());
        let slot = store.slot("sn-example").unwrap();
        fs::create_dir(slot.join("saved")).unwrap();
        assert!(publish(&slot.join("pending"), &slot.join("saved")).is_err());
        fs::remove_dir(slot.join("saved")).unwrap();
        store.discard("sn-example").unwrap();
        assert_eq!(fs::read_dir(&store.root).unwrap().count(), 0);
    }
    #[test]
    fn discard_recovers_empty_slots_and_preserves_unknown_files() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let slot = store.slot("sn-example").unwrap();
        private_dir(&slot).unwrap();
        store.discard("sn-example").unwrap();
        let video = store.stage("sn-example").unwrap();
        let unknown = video.with_file_name("unrelated");
        fs::write(&unknown, b"keep").unwrap();
        assert!(store.discard("sn-example").is_err());
        assert_eq!(fs::read(&unknown).unwrap(), b"keep");
        fs::remove_file(unknown).unwrap();
        fs::remove_dir(video.parent().unwrap()).unwrap();
        fs::remove_dir(slot.join("pending")).unwrap();
        store.discard("sn-example").unwrap();
        assert!(!slot.exists());
    }

    #[test]
    fn discard_after_failed_attach_and_interrupted_cleanup() {
        use crate::screen::{Destination, Event};
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let video = store.stage("sn-example").unwrap();
        let clip = bundle::fixture(video.parent().unwrap());
        fs::write(&video, []).unwrap();
        assert!(matches!(
            store.attach(Destination::NewNote, clip, 1, Kind::Display, |_| true),
            Event::Fault { .. }
        ));
        let slot = store.slot("sn-example").unwrap();
        assert!(slot.join(ATTACH_LOCK).exists());
        for turn in TURNS {
            fs::write(slot.join(turn), []).unwrap();
        }
        store.discard("sn-example").unwrap();
        assert!(!slot.exists());
        private_dir(&slot).unwrap();
        fs::write(slot.join(ATTACH_LOCK), []).unwrap();
        store.discard("sn-example").unwrap();
        assert!(!slot.exists());
    }

    #[test]
    fn discard_checks_temp_names_and_respects_attach_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let slot = store.slot("sn-example").unwrap();
        let pending = slot.join("pending");
        let folder = pending.join(BUNDLE);
        let lock = slot.join(ATTACH_LOCK);
        let hex = "0123456789abcdef0123456789abcdef";
        for (dir, stem) in [(&pending, "destination.json"), (&folder, "annotation.json")] {
            let video = store.stage("sn-example").unwrap();
            bundle::fixture(&folder);
            let temp = dir.join(format!(".{stem}.{hex}.tmp"));
            fs::write(&temp, b"partial").unwrap();
            for unknown in [
                dir.join(format!(".{stem}.{hex}0.tmp")),
                dir.join(format!(".{stem}.{}.tmp", hex.to_uppercase())),
                slot.join("attach.lock.turn3.lock"),
                slot.join(format!(".{stem}.{hex}.tmp")),
            ] {
                fs::write(&unknown, b"keep").unwrap();
                assert!(store.discard("sn-example").is_err());
                assert!(!lock.exists());
                assert_eq!(fs::read(&unknown).unwrap(), b"keep");
                assert!(video.exists() && temp.exists());
                fs::remove_file(unknown).unwrap();
            }
            let held = store_io::lock(&lock).unwrap();
            assert!(store.discard("sn-example").is_err());
            assert!(video.exists() && temp.exists());
            drop(held);
            store.discard("sn-example").unwrap();
            assert!(!slot.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn shared_slot_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        store.stage("sn-example").unwrap();
        let slot = store.slot("sn-example").unwrap();
        fs::set_permissions(slot, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(store.slot("sn-example").is_err());
        assert!(store.recovery().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn linked_video_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let video = store.stage("sn-example").unwrap();
        let clip = bundle::fixture(video.parent().unwrap());
        let outside = tmp.path().join("outside");
        fs::rename(&video, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &video).unwrap();
        assert!(
            store
                .seal(&clip, 1, Kind::Window, b"{}", |_| Ok(()))
                .is_err()
        );
        assert_eq!(fs::read(outside).unwrap(), b"synthetic mp4");
    }
}
