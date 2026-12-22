//! Links newly arrived Hex captures to the note where "Mark the screen" was pressed.
use super::{Event, Msg, State};
use sidenote::core::{
    annotations::Capture,
    note_catalog,
    note_pictures::{ArriveOutcome, NotePicturesStore},
    personal_notes::PersonalNoteId,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const AMBIGUOUS_STATUS: &str =
    "Two pictures arrived together, so neither was added to the note.";
pub(super) const STORE_ERROR_STATUS: &str = "Could not update note pictures on this PC.";

#[derive(Default)]
pub(super) struct Ui {
    press_seq: Arc<AtomicU64>,
    pending_starts: usize,
    links: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Linked { capture_id: String, note_id: String },
    Ambiguous,
    Error,
}

/// Returns the stored note id for a saved meeting or personal note open right now.
/// Live meetings are skipped because their id can be absent, inferred, or differ from parts.
pub(super) fn open_note_id(s: &State) -> Option<String> {
    if s.annotations.open || s.live_open {
        return None;
    }
    let raw = s.selected.as_deref()?;
    if raw.is_empty() {
        return None;
    }
    if raw.parse::<PersonalNoteId>().is_ok() {
        Some(raw.to_owned())
    } else {
        Some(note_catalog::meeting_id(raw))
    }
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

pub(super) fn begin_or_cancel(
    store: &NotePicturesStore,
    note_id: Option<&str>,
    pressed_at_ms: i64,
    current_seq: &AtomicU64,
    seq: u64,
) -> Result<(), ()> {
    if current_seq.load(Ordering::SeqCst) != seq {
        return Ok(());
    }
    match note_id {
        Some(id) => store.begin(id, pressed_at_ms).map_err(|_| ()),
        None => store.cancel().map(|_| ()).map_err(|_| ()),
    }
}

pub(super) fn cancel_if_current(
    store: &NotePicturesStore,
    current_seq: &AtomicU64,
    seq: u64,
) -> Result<(), ()> {
    if current_seq.load(Ordering::SeqCst) != seq {
        return Ok(());
    }
    store.cancel().map(|_| ()).map_err(|_| ())
}

pub(super) fn arrive(store: &NotePicturesStore, captures: &[Capture]) -> Option<Reply> {
    match store.arrive(captures) {
        Ok(ArriveOutcome::Linked {
            capture_id,
            note_id,
        }) => Some(Reply::Linked {
            capture_id,
            note_id,
        }),
        Ok(ArriveOutcome::Ambiguous) => Some(Reply::Ambiguous),
        Ok(ArriveOutcome::Idle | ArriveOutcome::Waiting) => None,
        Err(_) => Some(Reply::Error),
    }
}

impl State {
    pub(super) fn next_note_link_press(&mut self) -> (Arc<AtomicU64>, u64) {
        let seq = self
            .annotations
            .note_links
            .press_seq
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        self.annotations.note_links.pending_starts += 1;
        (Arc::clone(&self.annotations.note_links.press_seq), seq)
    }

    pub(super) fn finish_note_link_press(&mut self) -> bool {
        if self.annotations.note_links.pending_starts > 0 {
            self.annotations.note_links.pending_starts -= 1;
            true
        } else {
            false
        }
    }

    pub(super) fn cancel_note_link_wait(&mut self) {
        let root = self.store.root.clone();
        let current_seq = Arc::clone(&self.annotations.note_links.press_seq);
        let seq = current_seq.load(Ordering::SeqCst);
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            if cancel_if_current(&store, &current_seq, seq).is_err() {
                let _ = sender.send(Event::Annotations(Msg::NoteLinks(Reply::Error)));
                if let Some(w) = wake {
                    w();
                }
            }
        });
    }

    pub(super) fn check_note_link_arrival(&mut self, captures: Vec<Capture>) {
        if captures.is_empty() {
            return;
        }
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            if let Some(reply) = arrive(&store, &captures) {
                let _ = sender.send(Event::Annotations(Msg::NoteLinks(reply)));
                if let Some(w) = wake {
                    w();
                }
            }
        });
    }

    pub(super) fn apply_note_link_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Linked {
                capture_id,
                note_id,
            } => {
                self.annotations
                    .note_links
                    .links
                    .insert(capture_id, note_id);
            }
            Reply::Ambiguous => {
                self.annotations.status = AMBIGUOUS_STATUS.into();
            }
            Reply::Error => {
                self.annotations.status = STORE_ERROR_STATUS.into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidenote::core::annotations::{Scan, Scrawl};
    use std::{fs, path::PathBuf, time::Duration};

    const PERSONAL_ID: &str = "personal:11111111-2222-4333-8444-555555555555";

    fn capture(id: &str, created_at_ms: i64) -> Capture {
        Capture {
            folder: PathBuf::from(format!("/synthetic/{id}.hexannotation")),
            data: Scrawl {
                id: id.to_owned(),
                created_at_ms,
                duration_ms: 2_000,
                ..Scrawl::default()
            },
        }
    }

    fn drain_events(s: &mut State) {
        while let Ok(ev) = s.events_rx.recv_timeout(Duration::from_millis(250)) {
            if let Event::Annotations(msg) = ev {
                s.apply_annotations(msg);
            }
        }
    }

    fn ready_state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        s.config.features.annotations = true;
        s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        s.annotation_recording_available(true);
        (dir, s)
    }

    fn scanned(captures: Vec<Capture>, errors: Vec<String>) -> Msg {
        Msg::Scanned {
            scan: Scan { captures, errors },
            roots: None,
            shortcut: None,
            disabled: false,
            can_record: true,
        }
    }

    #[test]
    fn press_on_meeting_then_one_new_capture_links_it_and_ignores_older() {
        let (dir, mut s) = ready_state();
        s.selected = Some("100-1".to_owned());
        let before = now_ms() - 10_000;
        s.start_annotation();
        drain_events(&mut s);

        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        assert_eq!(
            store.load().unwrap().waiting().unwrap().note_id,
            "meeting:100-1"
        );

        s.apply_annotations(scanned(vec![capture("old", before)], Vec::new()));
        drain_events(&mut s);
        assert_eq!(store.note_of("old").unwrap(), None);
        assert!(store.load().unwrap().waiting().is_some());

        s.apply_annotations(scanned(vec![capture("new-1", pressed + 5)], Vec::new()));
        drain_events(&mut s);
        assert_eq!(
            store.note_of("new-1").unwrap().as_deref(),
            Some("meeting:100-1")
        );
        assert_eq!(
            s.annotations
                .note_links
                .links
                .get("new-1")
                .map(String::as_str),
            Some("meeting:100-1")
        );
    }

    #[test]
    fn press_on_personal_note_links_personal_id() {
        let (dir, mut s) = ready_state();
        s.selected = Some(PERSONAL_ID.to_owned());
        s.start_annotation();
        drain_events(&mut s);

        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let waiting = store.load().unwrap().waiting().cloned().unwrap();
        assert_eq!(waiting.note_id, PERSONAL_ID);

        s.apply_annotations(scanned(
            vec![capture("p-1", waiting.pressed_at_ms + 1)],
            Vec::new(),
        ));
        drain_events(&mut s);
        assert_eq!(store.note_of("p-1").unwrap().as_deref(), Some(PERSONAL_ID));
    }

    #[test]
    fn press_from_list_captures_or_live_cancels_older_wait() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());

        for setup in [0_u8, 1, 2] {
            store.begin("meeting:100-1", 10_000).unwrap();
            s.selected = match setup {
                0 => None,
                1 => Some("100-1".to_owned()),
                _ => Some("100-1".to_owned()),
            };
            s.annotations.open = setup == 1;
            s.live_open = setup == 2;
            s.start_annotation();
            drain_events(&mut s);
            assert_eq!(store.load().unwrap().waiting(), None, "case {setup}");
        }
    }

    #[test]
    fn failed_start_cancels_and_stale_press_does_not_undo_newer() {
        let dir = tempfile::tempdir().unwrap();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let seq = AtomicU64::new(2);

        store.begin("meeting:new", 5_000).unwrap();
        begin_or_cancel(&store, Some("meeting:old"), 1_000, &seq, 1).unwrap();
        cancel_if_current(&store, &seq, 1).unwrap();
        assert_eq!(
            store.load().unwrap().waiting().unwrap().note_id,
            "meeting:new"
        );

        let (_, mut s) = ready_state();
        let s_store = NotePicturesStore::new(s.store.root.clone());
        s_store.begin("meeting:wait", 5_000).unwrap();
        s.apply_annotations(Msg::Recording(Err("Hex failed".into())));
        drain_events(&mut s);
        assert_eq!(s_store.load().unwrap().waiting(), None);
    }

    #[test]
    fn scan_with_errors_changes_nothing() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.begin("meeting:100-1", 10_000).unwrap();

        s.apply_annotations(scanned(
            vec![capture("cap-1", 10_500)],
            vec!["could not read folder".into()],
        ));
        drain_events(&mut s);
        assert_eq!(store.note_of("cap-1").unwrap(), None);
        assert!(store.load().unwrap().waiting().is_some());
    }

    #[test]
    fn two_new_captures_link_neither_and_show_status() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.begin("meeting:100-1", 10_000).unwrap();

        s.apply_annotations(scanned(
            vec![capture("one", 10_100), capture("two", 10_200)],
            Vec::new(),
        ));
        drain_events(&mut s);
        assert_eq!(store.note_of("one").unwrap(), None);
        assert_eq!(store.note_of("two").unwrap(), None);
        assert_eq!(store.load().unwrap().waiting(), None);
        assert_eq!(s.annotations.status, AMBIGUOUS_STATUS);
    }

    #[test]
    fn damaged_store_still_lets_marking_start_and_leaves_file_alone() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let path = store.path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let damaged = b"{damaged";
        fs::write(&path, damaged).unwrap();

        s.selected = Some("100-1".to_owned());
        s.start_annotation();
        drain_events(&mut s);

        assert_eq!(fs::read(&path).unwrap().as_slice(), damaged);
        assert_eq!(s.annotations.status, STORE_ERROR_STATUS);
        assert!(!s.annotations.record_busy);
    }
}
