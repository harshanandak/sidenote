use super::{
    Clip, Destination, Event, Kept, Kind,
    bundle::{self, BUNDLE, require},
    store::{Store, flush},
};
use crate::core::{
    annotations::Capture,
    file_reads,
    personal_notes::{
        PersonalNoteId,
        store::{PersonalNotesStore, StoreError, random_note_id},
    },
    store_io,
};
use std::{fs, io, path::Path};

fn intent(note: &Destination) -> io::Result<Vec<u8>> {
    let pair = match note {
        Destination::Note(id) => ("note", id.as_str()),
        Destination::Meeting(id) => ("meeting", id.as_str()),
        Destination::NewNote => ("new", ""),
    };
    require(pair.0 == "new" || (!pair.1.is_empty() && !pair.1.chars().any(char::is_control)))?;
    let bytes = serde_json::to_vec(&pair)?;
    require(bytes.len() <= 8192)?;
    Ok(bytes)
}

pub(super) fn destination(saved: &Path) -> io::Result<Destination> {
    let bytes = file_reads::read_fresh(&saved.join("destination.json"), 8192)?;
    let (kind, id): (String, String) =
        serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    let note = match kind.as_str() {
        "meeting" => Destination::Meeting(id),
        "note" => Destination::Note(id),
        "new" => Destination::NewNote,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    require(intent(&note)? == bytes.as_ref())?;
    Ok(note)
}

fn described(folder: &Path, id: &str) -> io::Result<(Destination, Capture)> {
    Ok((
        destination(folder)?,
        bundle::read(&folder.join(BUNDLE), id)?,
    ))
}

fn whole(id: &str, capture: &Capture) -> Clip {
    Clip {
        capture_id: id.to_owned(),
        video: capture.folder.join(bundle::VIDEO),
        duration_ms: capture.data.duration_ms,
        pictures: vec![],
        marks: vec![],
        comments: vec![],
    }
}

/// Publish the id before the note. An interrupted temporary file cannot be
/// mistaken for a reservation, and no note can refer to an unpublished id.
pub(super) fn reservation(saved: &Path, create: bool) -> io::Result<PersonalNoteId> {
    let path = saved.join("note-id");
    match file_reads::read_fresh(&path, 128) {
        Ok(bytes) => {
            if create {
                flush(saved)?;
            }
            std::str::from_utf8(&bytes)
                .map_err(io::Error::other)?
                .parse()
                .map_err(io::Error::other)
        }
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
            let id = random_note_id().map_err(io::Error::other)?;
            bundle::write_new(&path, id.to_string().as_bytes())?;
            flush(saved)?;
            Ok(id)
        }
        Err(e) => Err(e),
    }
}

fn resolve(state: &Path, saved: &Path, note: Destination, create: bool) -> io::Result<Destination> {
    if note != Destination::NewNote {
        return Ok(note);
    }
    let may_create = create
        && match fs::symlink_metadata(saved.join("attached")) {
            Ok(_) => false,
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => return Err(e),
        };
    let id = reservation(saved, may_create)?;
    let notes = PersonalNotesStore::new(state);
    match notes.load(&id) {
        Ok(_) => {}
        Err(StoreError::Io(e)) if may_create && e.kind() == io::ErrorKind::NotFound => {
            notes
                .create_with_id(&id, "Untitled", &[])
                .map_err(io::Error::other)?;
        }
        Err(e) => return Err(io::Error::other(e)),
    }
    Ok(Destination::Note(id.to_string()))
}

impl Store {
    /// Answer Order::Attach with the session's original metadata. The caller
    /// checks the current catalog by stable id, independently of navigation.
    pub fn attach(
        &self,
        note: Destination,
        mut clip: Clip,
        created_ms: i64,
        kind: Kind,
        exists: impl Fn(&Destination) -> bool,
    ) -> Event {
        let result = (|| -> io::Result<Destination> {
            let slot = self.slot(&clip.capture_id)?;
            require(file_reads::directory(&slot))?;
            let _lock = store_io::lock(&slot.join("attach.lock"))?;
            clip = self.seal(&clip, created_ms, kind, &intent(&note)?, |_| Ok(()))?;
            let saved = slot.join("saved");
            if note != Destination::NewNote && !exists(&note) {
                return Err(io::ErrorKind::NotFound.into());
            }
            let actual = resolve(&self.state, &saved, note, true)?;
            let marker = saved.join("attached");
            if !marker.try_exists()? {
                fs::create_dir(&marker)?;
            }
            require(file_reads::directory(&marker))?;
            flush(&saved)?;
            Ok(actual)
        })();
        match result {
            Ok(note) => Event::Committed {
                note,
                clip,
                warning: None,
            },
            Err(_) => {
                let kept = match self.published(&clip.capture_id) {
                    Ok((_, whole))
                        if whole.duration_ms == clip.duration_ms
                            && (clip.video == whole.video
                                || self.slot(&clip.capture_id).is_ok_and(|s| {
                                    s.join("pending").join(BUNDLE).join(bundle::VIDEO) == clip.video
                                })) =>
                    {
                        Kept::Playable(whole)
                    }
                    _ if self.slot(&clip.capture_id).is_ok_and(|slot| {
                        clip.video == slot.join("pending").join(BUNDLE).join(bundle::VIDEO)
                    }) && file_reads::nofollow(&clip.video)
                        .is_ok_and(|f| f.metadata().is_ok_and(|m| m.len() > 0)) =>
                    {
                        Kept::Playable(clip)
                    }
                    _ if bundle::validate_id(&clip.capture_id).is_ok() => {
                        Kept::Recovery(clip.capture_id)
                    }
                    _ => Kept::Nothing,
                };
                Event::Fault {
                    reason:
                        "The recording could not be added to the note. The local files were kept."
                            .into(),
                    kept,
                }
            }
        }
    }

    /// Read the durable choice and finished video after a restart, even if
    /// the app stopped before the attachment marker was flushed.
    pub fn published(&self, id: &str) -> io::Result<(Destination, Clip)> {
        let (note, capture) = described(&self.slot(id)?.join("saved"), id)?;
        Ok((note, whole(id, &capture)))
    }

    /// Resume an attachment using its stored timestamp and destination. A recording that was
    /// fully described but not yet moved into place is moved now.
    pub fn resume(&self, id: &str, exists: impl Fn(&Destination) -> bool) -> io::Result<Event> {
        let slot = self.slot(id)?;
        let saved = slot.join("saved");
        let folder = if saved.try_exists()? {
            saved
        } else {
            slot.join("pending")
        };
        let (note, capture) = described(&folder, id)?;
        let kind = match capture.data.target.mode.as_deref() {
            Some("window") => Kind::Window,
            Some("display") => Kind::Display,
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        Ok(self.attach(
            note,
            whole(id, &capture),
            capture.data.created_at_ms,
            kind,
            exists,
        ))
    }

    /// Visit only attached captures. Keep this projection in the note view,
    /// separate from the shared imports used for notebooks and generation.
    pub fn visit_attached(&self, mut visit: impl FnMut(Destination, Capture)) -> io::Result<()> {
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            let Some(id) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(slot) = self.slot(id) else { continue };
            let saved = slot.join("saved");
            if !file_reads::directory(&saved.join("attached")) {
                continue;
            }
            let Ok(_guard) = store_io::shared_lock(&slot.join("attach.lock")) else {
                continue;
            };
            let Ok(note) = destination(&saved).and_then(|n| resolve(&self.state, &saved, n, false))
            else {
                continue;
            };
            if let Ok(capture) = bundle::read(&saved.join(BUNDLE), id) {
                visit(note, capture);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core;

    fn setup() -> (tempfile::TempDir, Store, Clip) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let video = store.stage("sn-example").unwrap();
        let clip = bundle::fixture(video.parent().unwrap());
        (tmp, store, clip)
    }

    #[test]
    fn invalid_id_is_never_returned_as_recovery_data() {
        let (_tmp, store, mut clip) = setup();
        clip.capture_id = "../private".into();
        assert!(matches!(
            store.attach(Destination::NewNote, clip, 1, Kind::Window, |_| false),
            Event::Fault {
                kept: Kept::Nothing,
                ..
            }
        ));
    }

    #[test]
    fn malformed_destination_does_not_echo_private_text() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("destination.json"), br#""private""#).unwrap();
        let error = destination(tmp.path()).unwrap_err();
        assert!(!error.to_string().contains("private"));
    }

    #[test]
    fn resume_refuses_area() {
        let (_tmp, store, clip) = setup();
        let area = Kind::Area(crate::screen::RectPx {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        });
        store
            .seal(
                &clip,
                1,
                area,
                &intent(&Destination::NewNote).unwrap(),
                |_| Ok(()),
            )
            .unwrap();
        assert!(
            matches!(store.resume("sn-example", |_| true), Err(e) if e.kind() == io::ErrorKind::Unsupported)
        );
    }

    #[test]
    fn restart_retry_twice_and_delete() {
        let (tmp, store, clip) = setup();
        store
            .seal(
                &clip,
                1,
                Kind::Window,
                &intent(&Destination::NewNote).unwrap(),
                |_| Ok(()),
            )
            .unwrap();
        drop(store);
        let mut ids = vec![];
        for _ in 0..3 {
            let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();

            let Event::Committed {
                note: Destination::Note(id),
                ..
            } = store.resume("sn-example", |_| false).unwrap()
            else {
                panic!("not committed")
            };
            ids.push(id);
        }
        assert_eq!(ids, [ids[0].clone(), ids[0].clone(), ids[0].clone()]);
        let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
        let notes = PersonalNotesStore::new(&store.state);
        let loaded = notes.load(&ids[0].parse().unwrap()).unwrap();
        notes.delete(&loaded).unwrap();
        assert!(matches!(
            store.attach(Destination::NewNote, clip, 1, Kind::Window, |_| true),
            Event::Fault {
                kept: Kept::Playable(_),
                ..
            }
        ));
        assert!(notes.list().unwrap().notes.is_empty());
        store.visit_attached(|_, _| panic!("deleted")).unwrap();
    }

    #[test]
    fn restart_finishes_a_described_recording_that_was_not_moved_yet() {
        for boundary in [3, 4] {
            let (tmp, store, clip) = setup();
            let choice = intent(&Destination::NewNote).unwrap();
            assert!(
                store
                    .seal(&clip, 1, Kind::Window, &choice, |i| if i == boundary {
                        Err(io::Error::other("stopped"))
                    } else {
                        Ok(())
                    })
                    .is_err()
            );
            drop(store);
            let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
            assert_eq!(store.recovery().unwrap(), ["sn-example"]);
            assert!(store.published("sn-example").is_err());
            let Event::Committed { note, clip, .. } =
                store.resume("sn-example", |_| false).unwrap()
            else {
                panic!("not committed")
            };
            assert!(matches!(note, Destination::Note(_)));
            assert_eq!(fs::read(clip.video).unwrap(), b"synthetic mp4");
            assert!(store.recovery().unwrap().is_empty());
            let mut seen = 0;
            store.visit_attached(|_, _| seen += 1).unwrap();
            assert_eq!(seen, 1);
        }
    }

    #[test]
    fn restart_at_each_note_boundary_reuses_the_ordinary_note() {
        for made in [false, true] {
            let (tmp, store, clip) = setup();
            store
                .seal(
                    &clip,
                    1,
                    Kind::Window,
                    &intent(&Destination::NewNote).unwrap(),
                    |_| Ok(()),
                )
                .unwrap();
            let saved = store.root.join("sn-example/saved");
            let notes = PersonalNotesStore::new(&store.state);
            let id = reservation(&saved, true).unwrap();
            assert!(resolve(&store.state, &saved, Destination::NewNote, false).is_err());
            assert!(notes.list().unwrap().notes.is_empty());
            if made {
                notes.create_with_id(&id, "Untitled", &[]).unwrap();
                assert!(notes.create_with_id(&id, "replacement", &[]).is_err());
            }
            drop(store);
            let store = Store::under(tmp.path(), &tmp.path().join("state"), &[]).unwrap();
            for _ in 0..2 {
                assert!(matches!(store.resume("sn-example",|_|false).unwrap(),
                    Event::Committed{note:Destination::Note(actual),..} if actual==id.to_string()));
            }
            assert_eq!(notes.list().unwrap().notes.len(), 1);
            let loaded = notes.load(&id).unwrap();
            assert_eq!(loaded.note.title, "Untitled");
            assert!(loaded.note.blocks.is_empty());
            let text = std::str::from_utf8(loaded.bytes()).unwrap();
            for marker in [
                "sn-example",
                "recording.mp4",
                "sidenote-screen",
                "hexannotation",
            ] {
                assert!(!text.contains(marker));
            }
            fs::remove_file(
                store
                    .state
                    .join("local/personal-notes")
                    .join(id.file_name()),
            )
            .unwrap();
            assert!(matches!(
                store.resume("sn-example", |_| false).unwrap(),
                Event::Fault {
                    kept: Kept::Playable(_),
                    ..
                }
            ));
            assert!(notes.list().unwrap().notes.is_empty());
        }
    }

    #[test]
    fn tombstone_before_attachment_prevents_recreation() {
        let (_tmp, store, clip) = setup();
        store
            .seal(
                &clip,
                1,
                Kind::Window,
                &intent(&Destination::NewNote).unwrap(),
                |_| Ok(()),
            )
            .unwrap();
        let id = reservation(&store.root.join("sn-example/saved"), true).unwrap();
        let notes = PersonalNotesStore::new(&store.state);
        let loaded = notes.create_with_id(&id, "Untitled", &[]).unwrap();
        notes.delete(&loaded).unwrap();
        assert!(matches!(
            store.resume("sn-example", |_| false).unwrap(),
            Event::Fault {
                kept: Kept::Playable(_),
                ..
            }
        ));
        let list = notes.list().unwrap();
        assert!(list.notes.is_empty());
        assert_eq!(list.deleted[0].id, id);
    }

    #[test]
    fn deleted_target_cannot_be_redirected() {
        let (_tmp, store, clip) = setup();
        let note = Destination::Note("gone".into());
        let Event::Fault {
            kept: Kept::Playable(whole),
            ..
        } = store.attach(note, clip, 1, Kind::Display, |_| false)
        else {
            panic!("lost clip")
        };
        assert!(whole.video.is_file());
        assert!(matches!(
            store.attach(Destination::NewNote, whole, 1, Kind::Display, |_| true),
            Event::Fault { .. }
        ));
        store
            .visit_attached(|_, _| panic!("wrong destination"))
            .unwrap();
    }

    #[test]
    fn private_marker_never_enters_meeting_or_import_inputs() {
        let (tmp, store, mut clip) = setup();
        let marker = "sn-private-canary";
        store.discard(&clip.capture_id).unwrap();
        clip.video = store.stage(marker).unwrap();
        clip.capture_id = marker.into();
        fs::write(&clip.video, marker).unwrap();
        let root = tmp.path().join("state");
        let meetings = tmp.path().join("meetings");
        let peers = tmp.path().join("peers");
        let folder = meetings.join("1793955600000-1");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir(&root).unwrap();
        fs::create_dir(&peers).unwrap();
        fs::write(
            folder.join("english-summary.json"),
            br#"{"title":"Public example"}"#,
        )
        .unwrap();
        fs::write(folder.join("notes.md"), "Public notes").unwrap();
        struct Reset(Option<core::TestScopedPaths>);
        impl Drop for Reset {
            fn drop(&mut self) {
                core::restore_test_scoped_paths(self.0.take());
            }
        }
        let _reset = Reset(core::set_test_scoped_paths((
            Some(root.clone()),
            Some(meetings),
            Some(peers),
        )));
        let note = Destination::Meeting("1793955600000-1".into());
        assert!(matches!(
            store.attach(note.clone(), clip, 1, Kind::Display, |d| d == &note),
            Event::Committed { .. }
        ));
        let mut captures = vec![];
        Store::under(tmp.path(), &tmp.path().join("state"), &[])
            .unwrap()
            .visit_attached(|d, c| {
                assert_eq!(d, note);
                captures.push(c);
            })
            .unwrap();
        assert_eq!(captures.len(), 1);
        assert_eq!(captures[0].data.id, marker);
        let generation = core::annotations::media::prepare(&captures[0], &[], &root);
        let Err(reason) = generation else {
            panic!("private capture approved")
        };
        assert!(!reason.to_string().contains(marker));
        assert!(!root.join("local/personal-notes").exists());
        let m = core::Meeting::load(&folder).unwrap();
        assert!(!core::search(std::slice::from_ref(&m), "Public").is_empty());
        assert!(core::search(std::slice::from_ref(&m), marker).is_empty());
        let ask = core::ask::prompt("rules", &m, &[]);
        let export = core::export::export_markdown(&m);
        let tools = core::agent_tools::call("list_meetings", serde_json::json!({}))
            .unwrap()
            .to_string();
        for text in [ask, export, tools] {
            assert!(!text.contains(marker) && !text.contains("sidenote-screen"));
        }
        assert!(
            core::annotations::scan_roots(&core::annotations::annotation_roots())
                .captures
                .is_empty()
        );
    }
}
