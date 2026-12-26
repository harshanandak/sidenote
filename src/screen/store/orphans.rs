use super::*;
use crate::screen::{Destination, attach};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Live,
    Restorable,
    Gone,
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Orphan {
    pub capture_id: String,
    pub created_at_ms: i64,
    pub bytes: u64,
    pub attached: bool,
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn single(file: &fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        require(file.metadata()?.nlink() == 1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: The handle remains open and info has space for the full result.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The successful call initialized info.
        require(unsafe { info.assume_init() }.nNumberOfLinks == 1)
    }
}

fn size(path: &Path) -> io::Result<u64> {
    let meta = file_reads::checked_metadata(path)?;
    single(&file_reads::nofollow(path)?)?;
    Ok(meta.len())
}

#[derive(Default)]
struct Contents {
    files: Vec<PathBuf>,
    bytes: u64,
    attached: bool,
}

/// `lock` is the held attach lock. Windows refuses to open it a second time.
fn inspect(slot: &Path, name: &str, lock: &fs::File) -> io::Result<Contents> {
    let base = slot.join(name);
    let bundle = base.join(BUNDLE);
    let marker = base.join("attached");
    let mut result = Contents::default();
    for dir in [slot, &base, &bundle, &marker] {
        if dir != slot && !present(dir)? {
            continue;
        }
        directory(dir)?;
        if dir == marker {
            result.attached = true;
        }
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let file = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(io::ErrorKind::InvalidData)?;
            if dir == slot {
                if file == name {
                    continue;
                }
                require(file == ATTACH_LOCK || TURNS.contains(&file))?;
                if file == ATTACH_LOCK {
                    file_reads::checked_metadata(&path)?;
                    single(lock)?;
                    continue;
                }
                size(&path)?;
            } else {
                if dir == base {
                    if matches!(file, BUNDLE | "attached") {
                        continue;
                    }
                    require(
                        matches!(file, "destination.json" | "note-id")
                            || metadata_temp(file, ".destination.json.")
                            || metadata_temp(file, ".note-id."),
                    )?;
                } else {
                    require(
                        dir == bundle
                            && (matches!(file, VIDEO | "annotation.json")
                                || metadata_temp(file, ".annotation.json.")),
                    )?;
                }
                result.bytes = result
                    .bytes
                    .checked_add(size(&path)?)
                    .ok_or(io::ErrorKind::InvalidData)?;
            }
            result.files.push(path);
        }
    }
    Ok(result)
}

fn gone(
    base: &Path,
    attached: bool,
    lookup: &mut impl FnMut(&Destination) -> io::Result<Availability>,
) -> io::Result<bool> {
    let mut note = attach::destination(base)?;
    if note == Destination::NewNote {
        if !present(&base.join("note-id"))? {
            require(!attached)?;
        } else {
            note = Destination::Note(attach::reservation(base, false)?.to_string());
        }
    } else {
        require(!present(&base.join("note-id"))?)?;
    }
    Ok(lookup(&note)? == Availability::Gone)
}

impl Store {
    /// Only report confirmed permanent absence. Trash and Undo count as restorable.
    /// NewNote means the capture stopped before reserving any note id.
    pub fn orphans(
        &self,
        mut lookup: impl FnMut(&Destination) -> io::Result<Availability>,
    ) -> io::Result<Vec<Orphan>> {
        check_private(&self.root)?;
        let mut rows = vec![];
        for entry in fs::read_dir(&self.root)? {
            let Ok(id) = entry?.file_name().into_string() else {
                continue;
            };
            let Ok(slot) = self.slot(&id) else { continue };
            let saved = slot.join("saved");
            if !file_reads::directory(&saved) || !file_reads::directory(&slot) {
                continue;
            }
            let Ok(guard) = store_io::try_lock(&slot.join(ATTACH_LOCK)) else {
                continue;
            };
            let Ok(contents) = inspect(&slot, "saved", &guard) else {
                continue;
            };
            let Ok(capture) = bundle::read(&saved.join(BUNDLE), &id) else {
                continue;
            };
            if matches!(gone(&saved, contents.attached, &mut lookup), Ok(true)) {
                rows.push(Orphan {
                    capture_id: id,
                    created_at_ms: capture.data.created_at_ms,
                    bytes: contents.bytes,
                    attached: contents.attached,
                });
            }
        }
        Ok(rows)
    }

    /// Explicit per-id request only. Retry interrupted ids from recovery().
    /// The caller must include trash and outstanding Undo in the lookup.
    pub fn delete_orphan(
        &self,
        id: &str,
        lookup: impl FnMut(&Destination) -> io::Result<Availability>,
    ) -> io::Result<()> {
        self.delete_checked(id, lookup, || Ok(()))
    }

    fn delete_checked(
        &self,
        id: &str,
        mut lookup: impl FnMut(&Destination) -> io::Result<Availability>,
        mut step: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let slot = self.slot(id)?;
        if !present(&slot)? {
            return Ok(());
        }
        directory(&slot)?;
        let lock = slot.join(ATTACH_LOCK);
        let guard = store_io::try_lock(&lock)?;
        let saved = slot.join("saved");
        let deleting = slot.join("deleting");
        let fresh = present(&saved)?;
        if fresh {
            let contents = inspect(&slot, "saved", &guard)?;
            bundle::read(&saved.join(BUNDLE), id)?;
            require(gone(&saved, contents.attached, &mut lookup)?)?;
            publish(&saved, &deleting)?;
            step()?;
        }
        flush(&slot)?;
        let contents = inspect(&slot, "deleting", &guard)?;
        let folder = deleting.join(BUNDLE);
        let video = folder.join(VIDEO);
        if present(&video)? {
            if !fresh {
                require(gone(&deleting, contents.attached, &mut lookup)?)?;
            }
            fs::remove_file(&video)?;
            step()?;
        }
        if present(&folder)? {
            flush(&folder)?;
        }
        for path in contents.files {
            if path != video {
                fs::remove_file(path)?;
                step()?;
            }
        }
        for dir in [deleting.join("attached"), folder, deleting] {
            if present(&dir)? {
                fs::remove_dir(dir)?;
                step()?;
            }
        }
        drop(guard);
        fs::remove_file(lock)?;
        step()?;
        fs::remove_dir(slot)?;
        step()?;
        flush(&self.root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Event;

    const ID: &str = "sn-example";

    fn setup(note: Destination, attached: bool) -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let video = store.stage(ID).unwrap();
        let clip = bundle::fixture(video.parent().unwrap());
        let event = store.attach(note, clip, 42, Kind::Display, |_| attached);
        assert_eq!(matches!(event, Event::Committed { .. }), attached);
        (tmp, store)
    }

    #[test]
    fn only_permanently_missing_destinations_qualify() {
        for note in [
            Destination::Meeting("demo".into()),
            Destination::Note("example".into()),
        ] {
            for attached in [false, true] {
                let (_tmp, store) = setup(note.clone(), attached);
                let rows = store
                    .orphans(|target| {
                        assert_eq!(target, &note);
                        Ok(Availability::Gone)
                    })
                    .unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].capture_id, ID);
                assert_eq!(rows[0].created_at_ms, 42);
                assert_eq!(rows[0].attached, attached);
                assert!(rows[0].bytes > 13);
                for state in [
                    Availability::Unknown,
                    Availability::Restorable,
                    Availability::Live,
                ] {
                    assert!(store.orphans(|_| Ok(state)).unwrap().is_empty());
                    assert!(store.delete_orphan(ID, |_| Ok(state)).is_err());
                }
                assert!(
                    store
                        .orphans(|_| Err(io::ErrorKind::WouldBlock.into()))
                        .unwrap()
                        .is_empty()
                );
                assert!(
                    store
                        .delete_orphan(ID, |_| Err(io::ErrorKind::PermissionDenied.into()))
                        .is_err()
                );
                assert!(store.published(ID).is_ok());
            }
        }
    }

    #[test]
    fn reserved_note_is_checked_by_actual_id_even_in_trash() {
        let (_tmp, store) = setup(Destination::NewNote, true);
        let saved = store.root.join(ID).join("saved");
        let id = attach::reservation(&saved, false).unwrap();
        let notes = crate::core::personal_notes::store::PersonalNotesStore::new(&store.state);
        notes.delete(&notes.load(&id).unwrap()).unwrap();
        let lookup = |target: &Destination| {
            assert_eq!(target, &Destination::Note(id.to_string()));
            assert_eq!(notes.list().unwrap().deleted[0].id, id);
            Ok(Availability::Restorable)
        };
        assert!(store.orphans(lookup).unwrap().is_empty());
        assert!(store.delete_orphan(ID, lookup).is_err());
        notes.restore(&id).unwrap();
        assert!(store.delete_orphan(ID, |_| Ok(Availability::Live)).is_err());
        assert!(store.published(ID).is_ok());
    }

    #[test]
    fn interrupted_deletes_are_invisible_and_retryable() {
        for boundary in 1..=9 {
            let (tmp, store) = setup(Destination::Meeting("demo".into()), true);
            let mut count = 0;
            assert!(
                store
                    .delete_checked(
                        ID,
                        |_| Ok(Availability::Gone),
                        || {
                            count += 1;
                            if count == boundary {
                                Err(io::Error::other("interrupted"))
                            } else {
                                Ok(())
                            }
                        }
                    )
                    .is_err()
            );
            assert_eq!(count, boundary);
            let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
            store.visit_attached(|_, _| panic!("partial clip")).unwrap();
            assert!(store.published(ID).is_err());
            assert!(store.resume(ID, |_| true).is_err());
            assert!(core::annotations::scan(&store.root).captures.is_empty());
            if boundary == 1 {
                assert!(store.delete_orphan(ID, |_| Ok(Availability::Live)).is_err());
                assert!(
                    store
                        .root
                        .join(ID)
                        .join("deleting")
                        .join(BUNDLE)
                        .join(VIDEO)
                        .exists()
                );
            }
            for _ in 0..2 {
                store.delete_orphan(ID, |_| Ok(Availability::Gone)).unwrap();
                assert!(!store.root.join(ID).exists());
            }
        }
    }

    #[test]
    fn lock_unknown_files_and_links_prevent_removal() {
        let (tmp, store) = setup(Destination::Meeting("demo".into()), true);
        let slot = store.root.join(ID);
        let held = store_io::lock(&slot.join(ATTACH_LOCK)).unwrap();
        assert!(store.delete_orphan(ID, |_| panic!("busy")).is_err());
        assert!(store.orphans(|_| panic!("busy")).unwrap().is_empty());
        drop(held);
        let other = slot.join("saved/attached/unexpected");
        fs::write(&other, b"keep").unwrap();
        assert!(store.delete_orphan(ID, |_| Ok(Availability::Gone)).is_err());
        assert_eq!(fs::read(other.as_path()).unwrap(), b"keep");
        fs::remove_file(other).unwrap();
        let video = slot.join("saved").join(BUNDLE).join(VIDEO);
        let outside = tmp.path().join("other");
        fs::hard_link(&video, &outside).unwrap();
        assert!(store.delete_orphan(ID, |_| Ok(Availability::Gone)).is_err());
        assert!(video.exists());
        #[cfg(unix)]
        {
            fs::remove_file(&video).unwrap();
            std::os::unix::fs::symlink(&outside, &video).unwrap();
            assert!(store.delete_orphan(ID, |_| Ok(Availability::Gone)).is_err());
        }
        assert_eq!(fs::read(outside).unwrap(), b"synthetic mp4");
    }
}
