//! Links newly arrived Hex captures to the note or live recording marked from.
use super::{Event, Msg, State};
use sidenote::core::{
    annotations::Capture,
    note_catalog,
    note_pictures::{ArriveOutcome, NotePicturesStore},
    personal_notes::PersonalNoteId,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const AMBIGUOUS_STATUS: &str =
    "Two pictures arrived together, so neither was added to the note.";
pub(super) const STORE_ERROR_STATUS: &str = "Could not update note pictures on this PC.";

#[derive(Default)]
pub(super) struct Ui {
    wait_blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Note(String),
    Recording(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Ready,
    Ambiguous,
    Error,
}

/// Returns the saved note id or live `meeting_parts::Meeting::id` for an open page.
/// `Meeting::id` stays stable across Pause/Resume, multiple parts, and app restarts.
pub(super) fn open_target(s: &State) -> Option<Target> {
    if s.annotations.open {
        return None;
    }
    if s.live_open {
        let id = s.live.as_ref()?.session.as_ref()?.id.as_str();
        return (!id.is_empty()).then(|| Target::Recording(id.to_owned()));
    }
    let raw = s.selected.as_deref()?;
    if raw.is_empty() {
        return None;
    }
    if raw.parse::<PersonalNoteId>().is_ok() {
        Some(Target::Note(raw.to_owned()))
    } else {
        Some(Target::Note(note_catalog::meeting_id(raw)))
    }
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

pub(super) fn start_with(
    store: &NotePicturesStore,
    target: Option<&Target>,
    pressed_at_ms: i64,
    start_hex: impl FnOnce() -> Result<(), String>,
) -> (Result<(), String>, Reply) {
    let mut store_err = match target {
        Some(Target::Note(id)) => store.begin(id, pressed_at_ms).is_err(),
        Some(Target::Recording(id)) => store.begin_recording(id, pressed_at_ms).is_err(),
        None => store.cancel().is_err(),
    };
    let result = start_hex();
    if result.is_err() && store.cancel().is_err() {
        store_err = true;
    }
    let reply = if store_err {
        Reply::Error
    } else {
        Reply::Ready
    };
    (result, reply)
}

pub(super) fn arrive(store: &NotePicturesStore, captures: &[Capture]) -> Option<Reply> {
    match store.arrive(captures) {
        Ok(ArriveOutcome::Ambiguous) => Some(Reply::Ambiguous),
        Ok(
            ArriveOutcome::Linked { .. }
            | ArriveOutcome::Recorded { .. }
            | ArriveOutcome::Idle
            | ArriveOutcome::Waiting,
        ) => None,
        Err(_) => Some(Reply::Error),
    }
}

impl State {
    pub(super) fn check_note_link_arrival(&mut self, captures: Vec<Capture>) {
        if captures.is_empty() || self.annotations.note_links.wait_blocked {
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

    pub(in crate::ui) fn commit_recording_pictures(
        &mut self,
        recording_id: String,
        note_id: String,
    ) {
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            if store.commit_recording(&recording_id, &note_id).is_err() {
                let _ = sender.send(Event::Annotations(Msg::NoteLinks(Reply::Error)));
                if let Some(w) = wake {
                    w();
                }
            }
        });
    }

    pub(in crate::ui) fn discard_recording_pictures(&mut self, recording_id: String) {
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            if store.discard_recording(&recording_id).is_err() {
                let _ = sender.send(Event::Annotations(Msg::NoteLinks(Reply::Error)));
                if let Some(w) = wake {
                    w();
                }
            }
        });
    }

    pub(super) fn apply_note_link_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Ready => {
                self.annotations.note_links.wait_blocked = false;
            }
            Reply::Ambiguous => {
                self.annotations.status = AMBIGUOUS_STATUS.into();
            }
            Reply::Error => {
                self.annotations.note_links.wait_blocked = true;
                self.annotations.status = STORE_ERROR_STATUS.into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidenote::core::{
        annotations::{Scan, Scrawl},
        meeting_parts::{self, Part, Phase},
    };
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

    fn session(id: &str, parts: Vec<&str>) -> meeting_parts::Meeting {
        meeting_parts::Meeting {
            id: id.to_owned(),
            parts: parts
                .into_iter()
                .enumerate()
                .map(|(i, p)| Part {
                    id: p.to_owned(),
                    started_ms: 1_000 + i as i64 * 100,
                    duration_ms: 50,
                })
                .collect(),
            phase: Phase::Recording,
            ..meeting_parts::Meeting::default()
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
    fn live_recording_with_resume_parts_commits_all_pictures_and_discard_clears_pending() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        s.live_open = true;
        s.live = Some(crate::ui::live::Live::new_for_test_with_session(session(
            "rec-100",
            vec!["part-a"],
        )));

        s.start_annotation();
        drain_events(&mut s);
        let p1 = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_annotations(scanned(vec![capture("shot-1", p1 + 5)], Vec::new()));
        drain_events(&mut s);

        s.live.as_mut().unwrap().session = Some(session("rec-100", vec!["part-a", "part-b"]));
        s.start_annotation();
        drain_events(&mut s);
        let p2 = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_annotations(scanned(
            vec![capture("shot-1", p1 + 5), capture("shot-2", p2 + 5)],
            Vec::new(),
        ));
        drain_events(&mut s);

        assert_eq!(store.note_of("shot-1").unwrap(), None);
        assert_eq!(store.note_of("shot-2").unwrap(), None);

        s.commit_recording_pictures("rec-100".to_owned(), "meeting:rec-100".to_owned());
        drain_events(&mut s);
        assert_eq!(
            store.note_of("shot-1").unwrap().as_deref(),
            Some("meeting:rec-100")
        );
        assert_eq!(
            store.note_of("shot-2").unwrap().as_deref(),
            Some("meeting:rec-100")
        );

        s.live.as_mut().unwrap().session = Some(session("rec-200", vec!["part-c"]));
        s.start_annotation();
        drain_events(&mut s);
        let p3 = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_annotations(scanned(vec![capture("shot-3", p3 + 5)], Vec::new()));
        drain_events(&mut s);
        s.discard_recording_pictures("rec-200".to_owned());
        drain_events(&mut s);
        assert_eq!(store.note_of("shot-3").unwrap(), None);
    }

    #[test]
    fn press_from_list_captures_or_live_without_session_cancels_older_wait() {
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
            s.live = None;
            s.start_annotation();
            drain_events(&mut s);
            assert_eq!(store.load().unwrap().waiting(), None, "case {setup}");
        }
    }

    #[test]
    fn failed_start_cancels_wait() {
        let dir = tempfile::tempdir().unwrap();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let target = Target::Note("meeting:100-1".to_owned());
        let (result, reply) = start_with(&store, Some(&target), 5_000, || Err("Hex failed".into()));
        assert_eq!(result, Err("Hex failed".into()));
        assert_eq!(reply, Reply::Ready);
        assert_eq!(store.load().unwrap().waiting(), None);
    }

    #[test]
    fn failed_begin_blocks_arrivals_until_a_later_press_succeeds() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.begin("meeting:older", 10_000).unwrap();

        s.apply_annotations(Msg::NoteLinks(Reply::Error));
        assert!(s.annotations.note_links.wait_blocked);
        assert_eq!(s.annotations.status, STORE_ERROR_STATUS);

        s.apply_annotations(scanned(vec![capture("cap-1", 10_500)], Vec::new()));
        drain_events(&mut s);
        assert_eq!(store.note_of("cap-1").unwrap(), None);
        assert_eq!(
            store.load().unwrap().waiting().unwrap().note_id,
            "meeting:older"
        );

        s.selected = Some("meeting-next".to_owned());
        s.start_annotation();
        drain_events(&mut s);
        assert!(!s.annotations.note_links.wait_blocked);
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_annotations(scanned(vec![capture("cap-2", pressed + 10)], Vec::new()));
        drain_events(&mut s);
        assert_eq!(
            store.note_of("cap-2").unwrap().as_deref(),
            Some("meeting:meeting-next")
        );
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
        assert!(s.annotations.note_links.wait_blocked);
    }
}
