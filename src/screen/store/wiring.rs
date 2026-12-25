use super::{ATTACH_LOCK, Availability, Store, bundle::BUNDLE, file_reads};
use crate::core::{
    meeting_delete::{self, Phase},
    personal_notes::{PersonalNoteId, store::PersonalNotesStore},
    store_io,
};
use crate::screen::Destination;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

/// External state required to decide whether a recording's destination is gone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepContext {
    pub meetings_root: PathBuf,
    pub undo_ids: BTreeSet<String>,
    pub recording_active: bool,
}

/// Summary of one explicit orphan sweep pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub deleted: Vec<String>,
    pub bytes_freed: u64,
    pub skipped: usize,
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn check_optional_dir(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !crate::platform::linked(&m) => Ok(true),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn valid_meeting_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id.bytes().any(|b| b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

fn deleting_bytes(slot: &Path) -> u64 {
    let deleting = slot.join("deleting");
    let bundle = deleting.join(BUNDLE);
    let mut total = 0_u64;
    for dir in [deleting, bundle] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if let Ok(m) = fs::symlink_metadata(entry.path())
                && file_reads::regular(&m)
            {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

fn check_note(state_root: &Path, undo_ids: &BTreeSet<String>, id: &str) -> Availability {
    if undo_ids.contains(id) {
        return Availability::Restorable;
    }
    let Ok(note_id) = id.parse::<PersonalNoteId>() else {
        return Availability::Unknown;
    };
    if !file_reads::directory(state_root) {
        return Availability::Unknown;
    }
    let local = state_root.join("local");
    match check_optional_dir(&local) {
        Ok(true) => {}
        Ok(false) | Err(_) => return Availability::Unknown,
    }
    let Ok(_lock) = store_io::try_lock(&local.join("personal-notes.lock")) else {
        return Availability::Unknown;
    };
    let Ok(listing) = PersonalNotesStore::new(state_root).list() else {
        return Availability::Unknown;
    };
    if listing.notes.iter().any(|note| note.id == note_id) {
        Availability::Live
    } else if listing.deleted.iter().any(|note| note.id == note_id) {
        Availability::Restorable
    } else {
        Availability::Unknown
    }
}

fn check_meeting(state_root: &Path, ctx: &SweepContext, id: &str) -> Availability {
    if ctx.undo_ids.contains(id) {
        return Availability::Restorable;
    }
    if !valid_meeting_id(id) {
        return Availability::Unknown;
    }
    let Ok(storage) = meeting_delete::Storage::new(&ctx.meetings_root, state_root) else {
        return Availability::Unknown;
    };
    let local = state_root.join("local");
    let local_exists = match check_optional_dir(&local) {
        Ok(exists) => exists,
        Err(_) => return Availability::Unknown,
    };
    let _lock = if local_exists {
        let Ok(guard) = store_io::try_lock(&local.join("deleted-meetings.lock")) else {
            return Availability::Unknown;
        };
        Some(guard)
    } else {
        None
    };
    let Ok(suppressed) = meeting_delete::suppressed_transactions(state_root) else {
        return Availability::Unknown;
    };
    let Ok(transactions) = storage.transactions() else {
        return Availability::Unknown;
    };
    if local_exists {
        let deleted_dir = local.join("deleted-meetings");
        match check_optional_dir(&deleted_dir) {
            Ok(true) => {
                let Ok(entries) = fs::read_dir(&deleted_dir) else {
                    return Availability::Unknown;
                };
                let mut count = 0_usize;
                for entry in entries {
                    if entry.is_err() {
                        return Availability::Unknown;
                    }
                    count += 1;
                }
                if count != transactions.len() {
                    return Availability::Unknown;
                }
            }
            Ok(false) => {}
            Err(_) => return Availability::Unknown,
        }
    }
    let suppressed_tx = suppressed.get(id).map(String::as_str);
    let mut in_trash = false;
    let mut suppressed_purged = false;
    let mut any_purged = false;
    for tx in &transactions {
        let Ok(receipt) = storage.receipt(tx) else {
            return Availability::Unknown;
        };
        if receipt.ids.contains(id) {
            let owns_suppression = suppressed_tx == Some(tx.as_str());
            match receipt.phase {
                Phase::Deleting | Phase::Deleted | Phase::Restoring => in_trash = true,
                Phase::Purging => return Availability::Unknown,
                Phase::Restored => {
                    if owns_suppression {
                        in_trash = true;
                    }
                }
                Phase::Purged => {
                    any_purged = true;
                    if owns_suppression {
                        suppressed_purged = true;
                    }
                }
            }
        }
    }
    if in_trash {
        return Availability::Restorable;
    }
    if fs::read_dir(&ctx.meetings_root).is_err() {
        return Availability::Unknown;
    }
    let mut source_folder_present = false;
    match fs::symlink_metadata(ctx.meetings_root.join(id)) {
        Ok(m) if m.is_dir() && !crate::platform::linked(&m) => source_folder_present = true,
        Ok(_) => return Availability::Unknown,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Availability::Unknown,
    }
    let mut parts_present = false;
    if local_exists {
        let parts_dir = local.join("meeting-parts");
        match check_optional_dir(&parts_dir) {
            Ok(true) => match fs::symlink_metadata(parts_dir.join(format!("{id}.json"))) {
                Ok(m) if file_reads::regular(&m) => parts_present = true,
                Ok(_) => return Availability::Unknown,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Availability::Unknown,
            },
            Ok(false) => {}
            Err(_) => return Availability::Unknown,
        }
    }
    if suppressed_tx.is_some() {
        return if suppressed_purged && !parts_present {
            Availability::Gone
        } else {
            Availability::Unknown
        };
    }
    if any_purged {
        return Availability::Unknown;
    }
    if source_folder_present || parts_present {
        Availability::Live
    } else {
        Availability::Unknown
    }
}

/// Checks whether a recording destination still exists, can be restored, is permanently gone,
/// or cannot be safely determined. Returns `Availability::Gone` only with verified proof of a
/// permanent delete; missing destinations, unattached `NewNote` captures, and unreadable or
/// inconsistent metadata all fail closed with `Availability::Unknown`.
pub fn check_availability(
    state_root: &Path,
    ctx: &SweepContext,
    dest: &Destination,
) -> io::Result<Availability> {
    let availability = match dest {
        Destination::Note(id) => check_note(state_root, &ctx.undo_ids, id),
        Destination::Meeting(id) => check_meeting(state_root, ctx, id),
        Destination::NewNote => {
            if ctx.recording_active {
                Availability::Live
            } else {
                Availability::Unknown
            }
        }
    };
    Ok(availability)
}

impl Store {
    /// Retries interrupted orphan deletions from `recovery()`, then deletes every confirmed
    /// orphan reported by `orphans()`. Individual deletion failures increment `skipped` without
    /// aborting the rest of the sweep.
    pub fn sweep_orphans(&self, ctx: &SweepContext) -> io::Result<SweepReport> {
        let mut report = SweepReport::default();
        let mut attempted = BTreeSet::new();
        for id in self.recovery()? {
            let Ok(slot) = self.slot(&id) else {
                continue;
            };
            let Ok(has_deleting) = present(&slot.join("deleting")) else {
                continue;
            };
            let Ok(has_saved) = present(&slot.join("saved")) else {
                continue;
            };
            let Ok(has_pending) = present(&slot.join("pending")) else {
                continue;
            };
            let Ok(has_lock) = present(&slot.join(ATTACH_LOCK)) else {
                continue;
            };
            if !has_deleting && (has_saved || has_pending || !has_lock) {
                continue;
            }
            let bytes = deleting_bytes(&slot);
            attempted.insert(id.clone());
            match self.delete_orphan(&id, |dest| check_availability(&self.state, ctx, dest)) {
                Ok(()) => {
                    report.deleted.push(id);
                    report.bytes_freed = report.bytes_freed.saturating_add(bytes);
                }
                Err(_) => {
                    report.skipped += 1;
                }
            }
        }
        for orphan in self.orphans(|dest| check_availability(&self.state, ctx, dest))? {
            if attempted.contains(&orphan.capture_id) {
                continue;
            }
            match self.delete_orphan(&orphan.capture_id, |dest| {
                check_availability(&self.state, ctx, dest)
            }) {
                Ok(()) => {
                    report.deleted.push(orphan.capture_id);
                    report.bytes_freed = report.bytes_freed.saturating_add(orphan.bytes);
                }
                Err(_) => {
                    report.skipped += 1;
                }
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::meeting_delete::Eligibility;
    use crate::screen::{Event, Kind, bundle};

    const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
    const GONE_NOTE_ID: &str = "personal:11111111-1111-4111-8111-111111111111";
    const CORRUPT_NOTE_UUID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const CORRUPT_NOTE_ID: &str = "personal:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

    struct Env {
        _tmp: tempfile::TempDir,
        meetings: PathBuf,
        store: Store,
    }

    impl Env {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let state = tmp.path().join("state");
            let meetings = tmp.path().join("meetings");
            let screen_home = tmp.path().join("screen-home");
            fs::create_dir_all(&state).unwrap();
            fs::create_dir_all(&meetings).unwrap();
            fs::create_dir_all(&screen_home).unwrap();
            let store = Store::under(&screen_home, &state, &[]).unwrap();
            Self {
                _tmp: tmp,
                meetings,
                store,
            }
        }

        fn ctx(&self) -> SweepContext {
            SweepContext {
                meetings_root: self.meetings.clone(),
                undo_ids: BTreeSet::new(),
                recording_active: false,
            }
        }

        fn create_meeting(&self, id: &str) {
            let dir = self.meetings.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("manifest.json"), b"{}").unwrap();
        }

        fn purge_meeting(&self, id: &str) -> String {
            self.create_meeting(id);
            let storage = meeting_delete::Storage::new(&self.meetings, &self.store.state).unwrap();
            let tx = storage
                .delete(
                    id,
                    format!("purged-{id}"),
                    0,
                    |_| Ok(Eligibility::Ready),
                    |_| Ok(()),
                )
                .unwrap();
            assert!(storage.purge(&tx, RETENTION_MS).unwrap());
            tx
        }

        fn stage_capture(&self, id: &str, dest: Destination, attached: bool) {
            let video = self.store.stage(id).unwrap();
            let mut clip = bundle::fixture(video.parent().unwrap());
            clip.capture_id = id.to_owned();
            let event = self
                .store
                .attach(dest, clip, 42, Kind::Display, |_| attached);
            assert_eq!(matches!(event, Event::Committed { .. }), attached);
        }

        fn stage_unreserved_new_note(&self, id: &str) {
            let video = self.store.stage(id).unwrap();
            let mut clip = bundle::fixture(video.parent().unwrap());
            clip.capture_id = id.to_owned();
            self.store
                .seal(&clip, 42, Kind::Display, br#"["new",""]"#, |_| Ok(()))
                .unwrap();
        }
    }

    #[test]
    fn note_availability_covers_live_trash_undo_corrupt_invalid_and_missing_unknown() {
        let env = Env::new();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Note(GONE_NOTE_ID.into())
            )
            .unwrap(),
            Availability::Unknown
        );

        let notes = PersonalNotesStore::new(&env.store.state);
        let live = notes.create("live", &[]).unwrap();
        let trashed = notes.create("trashed", &[]).unwrap();
        notes.delete(&trashed).unwrap();

        let mut ctx = env.ctx();
        ctx.undo_ids.insert(GONE_NOTE_ID.to_owned());
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(GONE_NOTE_ID.into())
            )
            .unwrap(),
            Availability::Restorable
        );

        let ctx = env.ctx();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(live.note.id.to_string())
            )
            .unwrap(),
            Availability::Live
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(trashed.note.id.to_string())
            )
            .unwrap(),
            Availability::Restorable
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(GONE_NOTE_ID.into())
            )
            .unwrap(),
            Availability::Unknown
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note("not-a-note-id".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        assert_eq!(
            check_availability(
                &env.store.state.join("missing"),
                &ctx,
                &Destination::Note(GONE_NOTE_ID.into())
            )
            .unwrap(),
            Availability::Unknown
        );

        let corrupt = env
            .store
            .state
            .join("local/personal-notes")
            .join(format!("{CORRUPT_NOTE_UUID}.json"));
        fs::write(&corrupt, b"{").unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(CORRUPT_NOTE_ID.into())
            )
            .unwrap(),
            Availability::Unknown
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(GONE_NOTE_ID.into())
            )
            .unwrap(),
            Availability::Unknown
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(live.note.id.to_string())
            )
            .unwrap(),
            Availability::Live
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Note(trashed.note.id.to_string())
            )
            .unwrap(),
            Availability::Restorable
        );
    }

    #[test]
    fn meeting_availability_covers_live_recycled_restored_purged_undo_and_missing_unknown() {
        let env = Env::new();
        env.create_meeting("100-1");
        env.create_meeting("100-2");
        let storage = meeting_delete::Storage::new(&env.meetings, &env.store.state).unwrap();

        let tx_recycled = storage
            .delete(
                "100-2",
                "recycled".into(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        env.purge_meeting("100-3");

        let parts_dir = env.store.state.join("local/meeting-parts");
        fs::create_dir_all(&parts_dir).unwrap();
        fs::write(parts_dir.join("200-1.json"), b"{}").unwrap();

        let mut ctx = env.ctx();
        ctx.undo_ids.insert("999-1".into());
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("999-1".into())
            )
            .unwrap(),
            Availability::Restorable
        );

        let ctx = env.ctx();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Live
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("200-1".into())
            )
            .unwrap(),
            Availability::Live
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-2".into())
            )
            .unwrap(),
            Availability::Restorable
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-3".into())
            )
            .unwrap(),
            Availability::Gone
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("999-1".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("../escape".into())
            )
            .unwrap(),
            Availability::Unknown
        );

        let empty_meetings = env._tmp.path().join("other-empty-meetings");
        fs::create_dir_all(&empty_meetings).unwrap();
        let mut relocated = env.ctx();
        relocated.meetings_root = empty_meetings;
        assert_eq!(
            check_availability(
                &env.store.state,
                &relocated,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Unknown
        );

        storage.restore(&tx_recycled).unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-2".into())
            )
            .unwrap(),
            Availability::Live
        );
    }

    #[test]
    fn meeting_availability_fails_closed_on_malformed_delete_metadata() {
        let env = Env::new();
        let tx = env.purge_meeting("100-1");
        let ctx = env.ctx();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Gone
        );

        let receipt = env
            .store
            .state
            .join("local/deleted-meetings")
            .join(&tx)
            .join("receipt.json");
        let saved_receipt = fs::read(&receipt).unwrap();
        fs::write(&receipt, b"{").unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        fs::write(&receipt, saved_receipt).unwrap();

        let stray = env.store.state.join("local/deleted-meetings/stray-entry");
        fs::create_dir(&stray).unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        fs::remove_dir(&stray).unwrap();

        let suppression = env.store.state.join("local/deleted-meeting-ids.json");
        let saved_suppression = fs::read(&suppression).unwrap();
        fs::write(&suppression, b"not-json").unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        fs::write(&suppression, br#"{"100-1":"missing-tx"}"#).unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        fs::write(&suppression, saved_suppression).unwrap();

        assert_eq!(
            check_availability(
                &env.store.state,
                &ctx,
                &Destination::Meeting("100-1".into())
            )
            .unwrap(),
            Availability::Gone
        );
    }

    #[test]
    fn new_note_availability_never_reports_gone_even_when_idle() {
        let env = Env::new();
        env.stage_unreserved_new_note("sn-crash-new-note");
        let mut ctx = env.ctx();
        assert_eq!(
            check_availability(&env.store.state, &ctx, &Destination::NewNote).unwrap(),
            Availability::Unknown
        );
        let report = env.store.sweep_orphans(&ctx).unwrap();
        assert!(report.deleted.is_empty());
        assert!(env.store.published("sn-crash-new-note").is_ok());

        ctx.recording_active = true;
        assert_eq!(
            check_availability(&env.store.state, &ctx, &Destination::NewNote).unwrap(),
            Availability::Live
        );
    }

    #[test]
    fn sweep_orphans_deletes_only_permanently_purged_captures_and_recovers_interrupted_deletes() {
        let env = Env::new();
        let notes = PersonalNotesStore::new(&env.store.state);
        let live_note = notes.create("live", &[]).unwrap();
        let trashed_note = notes.create("trashed", &[]).unwrap();
        notes.delete(&trashed_note).unwrap();
        env.create_meeting("100-1");
        env.create_meeting("100-2");
        let storage = meeting_delete::Storage::new(&env.meetings, &env.store.state).unwrap();
        storage
            .delete(
                "100-2",
                "recycled".into(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        env.purge_meeting("100-3");
        env.purge_meeting("100-4");
        env.purge_meeting("100-5");

        let undo_id = "personal:22222222-2222-4222-8222-222222222222".to_owned();
        env.stage_capture(
            "sn-live-note",
            Destination::Note(live_note.note.id.to_string()),
            true,
        );
        env.stage_capture(
            "sn-trashed-note",
            Destination::Note(trashed_note.note.id.to_string()),
            true,
        );
        env.stage_capture("sn-undo-note", Destination::Note(undo_id.clone()), true);
        env.stage_capture(
            "sn-missing-note",
            Destination::Note(GONE_NOTE_ID.into()),
            false,
        );
        env.stage_capture(
            "sn-live-meeting",
            Destination::Meeting("100-1".into()),
            true,
        );
        env.stage_capture(
            "sn-recycled-meeting",
            Destination::Meeting("100-2".into()),
            true,
        );
        env.stage_capture(
            "sn-missing-meeting",
            Destination::Meeting("999-1".into()),
            true,
        );
        env.stage_capture(
            "sn-purged-meeting",
            Destination::Meeting("100-3".into()),
            true,
        );
        env.stage_unreserved_new_note("sn-new-note");
        env.stage_capture(
            "sn-locked-purged",
            Destination::Meeting("100-4".into()),
            true,
        );
        let held =
            store_io::lock(&env.store.root.join("sn-locked-purged").join(ATTACH_LOCK)).unwrap();

        env.stage_capture(
            "sn-interrupted-purged",
            Destination::Meeting("100-5".into()),
            true,
        );
        let gone_slot = env.store.root.join("sn-interrupted-purged");
        fs::rename(gone_slot.join("saved"), gone_slot.join("deleting")).unwrap();
        let interrupted_bytes = deleting_bytes(&gone_slot);
        assert!(interrupted_bytes > 0);

        env.stage_capture(
            "sn-interrupted-live",
            Destination::Meeting("100-1".into()),
            true,
        );
        let live_slot = env.store.root.join("sn-interrupted-live");
        fs::rename(live_slot.join("saved"), live_slot.join("deleting")).unwrap();

        let pending_video = env.store.stage("sn-pending").unwrap();
        fs::write(&pending_video, b"recording").unwrap();

        let leftover = env.store.root.join("sn-leftover-lock");
        super::super::private_dir(&leftover).unwrap();
        fs::write(leftover.join(ATTACH_LOCK), []).unwrap();

        let mut ctx = env.ctx();
        ctx.undo_ids.insert(undo_id);
        ctx.recording_active = true;
        let report = env.store.sweep_orphans(&ctx).unwrap();

        for id in [
            "sn-purged-meeting",
            "sn-interrupted-purged",
            "sn-leftover-lock",
        ] {
            assert!(report.deleted.iter().any(|d| d == id), "missing {id}");
            assert!(!env.store.root.join(id).exists(), "{id} should be removed");
        }
        assert!(report.bytes_freed >= interrupted_bytes);
        assert_eq!(report.skipped, 1);

        for kept in [
            "sn-live-note",
            "sn-trashed-note",
            "sn-undo-note",
            "sn-missing-note",
            "sn-live-meeting",
            "sn-recycled-meeting",
            "sn-missing-meeting",
            "sn-new-note",
        ] {
            assert!(env.store.published(kept).is_ok(), "{kept} should remain");
        }
        assert!(
            live_slot
                .join("deleting")
                .join(BUNDLE)
                .join(bundle::VIDEO)
                .exists()
        );
        assert!(pending_video.exists());
        assert!(!env.store.root.join("sn-pending").join(ATTACH_LOCK).exists());

        drop(held);
        ctx.recording_active = false;
        let empty_meetings = env._tmp.path().join("empty-meetings");
        fs::create_dir_all(&empty_meetings).unwrap();
        ctx.meetings_root = empty_meetings;
        let second = env.store.sweep_orphans(&ctx).unwrap();
        assert_eq!(second.deleted, vec!["sn-locked-purged"]);
        assert!(!env.store.root.join("sn-locked-purged").exists());
        assert!(env.store.published("sn-live-meeting").is_ok());
        assert!(env.store.published("sn-missing-meeting").is_ok());
        assert!(env.store.published("sn-missing-note").is_ok());
        assert!(env.store.published("sn-new-note").is_ok());
        assert_eq!(second.skipped, 1);
    }

    #[test]
    fn sweep_orphans_fails_closed_when_notes_store_has_problems() {
        let env = Env::new();
        env.stage_capture(
            "sn-gone-note",
            Destination::Note(GONE_NOTE_ID.into()),
            false,
        );
        let notes_dir = env.store.state.join("local/personal-notes");
        fs::create_dir_all(&notes_dir).unwrap();
        fs::write(notes_dir.join(format!("{CORRUPT_NOTE_UUID}.json")), b"{").unwrap();

        let report = env.store.sweep_orphans(&env.ctx()).unwrap();
        assert!(report.deleted.is_empty());
        assert_eq!(report.bytes_freed, 0);
        assert_eq!(report.skipped, 0);
        assert!(env.store.published("sn-gone-note").is_ok());
    }

    #[test]
    fn availability_and_sweep_fail_closed_when_mutation_locks_are_held() {
        let env = Env::new();
        let notes = PersonalNotesStore::new(&env.store.state);
        let live_note = notes.create("live", &[]).unwrap();
        env.purge_meeting("100-6");
        env.stage_capture(
            "sn-purged-meeting",
            Destination::Meeting("100-6".into()),
            true,
        );

        let local = env.store.state.join("local");
        let note_lock = store_io::lock(&local.join("personal-notes.lock")).unwrap();
        let meeting_lock = store_io::lock(&local.join("deleted-meetings.lock")).unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Note(live_note.note.id.to_string())
            )
            .unwrap(),
            Availability::Unknown
        );
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-6".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        let held_report = env.store.sweep_orphans(&env.ctx()).unwrap();
        assert!(held_report.deleted.is_empty());
        assert!(env.store.published("sn-purged-meeting").is_ok());

        drop(note_lock);
        drop(meeting_lock);
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Note(live_note.note.id.to_string())
            )
            .unwrap(),
            Availability::Live
        );
        let cleared = env.store.sweep_orphans(&env.ctx()).unwrap();
        assert_eq!(cleared.deleted, vec!["sn-purged-meeting"]);
        assert!(!env.store.root.join("sn-purged-meeting").exists());
    }

    #[test]
    fn meeting_deleted_restored_deleted_and_purged_becomes_gone() {
        let env = Env::new();
        env.create_meeting("100-4");
        env.stage_capture(
            "sn-restored-then-purged",
            Destination::Meeting("100-4".into()),
            true,
        );
        let storage = meeting_delete::Storage::new(&env.meetings, &env.store.state).unwrap();

        let first = storage
            .delete(
                "100-4",
                "first".into(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-4".into())
            )
            .unwrap(),
            Availability::Restorable
        );
        storage.restore(&first).unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-4".into())
            )
            .unwrap(),
            Availability::Live
        );

        let second = storage
            .delete(
                "100-4",
                "second".into(),
                0,
                |_| Ok(Eligibility::Ready),
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-4".into())
            )
            .unwrap(),
            Availability::Restorable
        );
        assert!(storage.purge(&second, RETENTION_MS).unwrap());
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-4".into())
            )
            .unwrap(),
            Availability::Gone
        );

        let report = env.store.sweep_orphans(&env.ctx()).unwrap();
        assert_eq!(report.deleted, vec!["sn-restored-then-purged"]);
        assert!(!env.store.root.join("sn-restored-then-purged").exists());
    }

    #[test]
    fn purged_meeting_ignores_source_folder_but_fails_closed_on_leftover_parts() {
        let env = Env::new();
        env.purge_meeting("100-7");
        let source_dir = env.meetings.join("100-7");
        assert!(source_dir.is_dir());
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-7".into())
            )
            .unwrap(),
            Availability::Gone
        );

        fs::remove_dir_all(&source_dir).unwrap();
        assert!(!source_dir.exists());
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-7".into())
            )
            .unwrap(),
            Availability::Gone
        );

        let parts_dir = env.store.state.join("local/meeting-parts");
        fs::create_dir_all(&parts_dir).unwrap();
        let leftover = parts_dir.join("100-7.json");
        fs::write(&leftover, b"{}").unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-7".into())
            )
            .unwrap(),
            Availability::Unknown
        );
        fs::remove_file(&leftover).unwrap();
        assert_eq!(
            check_availability(
                &env.store.state,
                &env.ctx(),
                &Destination::Meeting("100-7".into())
            )
            .unwrap(),
            Availability::Gone
        );
    }
}
