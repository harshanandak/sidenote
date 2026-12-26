//! Links newly arrived Hex captures to the note where "Mark the screen" was pressed.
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
pub(super) const NOTE_PICTURES_READ_ERROR: &str =
    "Could not read note picture links. Links were kept as they are.";

#[derive(Default)]
pub(super) struct Ui {
    wait_blocked: bool,
    links_loaded: bool,
    last_checked: Option<Vec<(std::path::PathBuf, String, i64)>>,
    last_notice: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Ready,
    Ambiguous,
    /// The press could not be saved, so an older one may still be waiting: link nothing.
    Error,
    /// The press is still saved, so the next refresh checks the pictures again.
    ArriveFailed,
    Arrived,
}

/// Returns the stored note id for the recording, saved meeting or personal note open right now.
/// A recording is saved under its session id, so its pictures can link before the save.
pub(super) fn open_note_id(s: &State) -> Option<String> {
    if s.annotations.open {
        return None;
    }
    if s.live_open {
        let session = s.live.as_ref()?.session.as_ref()?;
        return Some(note_catalog::meeting_id(&session.id));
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

pub(super) fn start_with(
    store: &NotePicturesStore,
    note_id: Option<&str>,
    pressed_at_ms: i64,
    start_hex: impl FnOnce() -> Result<(), String>,
) -> (Result<(), String>, Reply) {
    let mut store_err = match note_id {
        Some(id) => store.begin(id, pressed_at_ms).is_err(),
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

impl State {
    pub(super) fn check_note_link_arrival(&mut self, captures: Vec<Capture>) {
        if captures.is_empty() || self.annotations.note_links.wait_blocked {
            return;
        }
        let seq = self.next_note_pictures_seq();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            match store.arrive(&captures) {
                Ok(ArriveOutcome::Linked { .. }) => {
                    let result = store.load().map_err(|_| STORE_ERROR_STATUS.to_owned());
                    let _ = sender.send(Event::Annotations(Msg::NotePictures { seq, result }));
                    if let Some(w) = wake {
                        w();
                    }
                }
                Ok(ArriveOutcome::Ambiguous) => {
                    let _ = sender.send(Event::Annotations(Msg::NoteLinks(Reply::Ambiguous)));
                    if let Some(w) = wake {
                        w();
                    }
                }
                Ok(ArriveOutcome::Idle | ArriveOutcome::Waiting) => {}
                Err(_) => {
                    let _ = sender.send(Event::Annotations(Msg::NoteLinks(Reply::ArriveFailed)));
                    if let Some(w) = wake {
                        w();
                    }
                }
            }
        });
    }

    /// The open Annotations page works from the current captures; the next refresh retries.
    pub(in crate::ui) fn sync_note_pictures_from_refresh(&mut self, read_failed: bool) {
        let a = &self.annotations;
        if !self.config.features.annotations
            || a.open
            || a.loading
            || a.busy
            || rune::tooling::headless_run().is_some()
        {
            return;
        }
        let source = self.note_catalog_sources.captures();
        let signature: Vec<_> = source
            .iter()
            .map(|c| (c.folder.clone(), c.data.id.clone(), c.data.created_at_ms))
            .collect();
        let need_load = !a.note_links.links_loaded;
        let changed = a.note_links.last_checked.as_ref() != Some(&signature);
        let captures = source.to_vec();
        let frames = self.selected_frame_files();
        self.merge_captures(captures.clone(), &[], false);
        self.annotations.clean_scan_roots =
            (!read_failed).then(|| self.note_catalog_sources.scanned_roots().to_vec());
        if self.selected_frame_files() != frames {
            self.annotations.images.clear();
            self.sync_meeting_step_selection();
        }
        let do_arrive = changed
            && !read_failed
            && !captures.is_empty()
            && !self.annotations.note_links.wait_blocked;
        if !read_failed {
            self.annotations.note_links.last_checked = Some(signature);
        }
        if !need_load && !do_arrive {
            return;
        }
        let seq = self.next_note_pictures_seq();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            let reply = do_arrive.then(|| match store.arrive(&captures) {
                Ok(ArriveOutcome::Ambiguous) => Reply::Ambiguous,
                Ok(_) => Reply::Arrived,
                Err(_) => Reply::ArriveFailed,
            });
            let result = store
                .load()
                .map_err(|_| NOTE_PICTURES_READ_ERROR.to_owned());
            if let Some(reply) = reply {
                let _ = sender.send(Event::Annotations(Msg::NoteLinks(reply)));
            }
            let _ = sender.send(Event::Annotations(Msg::NotePictures { seq, result }));
            if let Some(w) = wake {
                w();
            }
        });
    }

    pub(super) fn note_link_notice(&mut self, message: &str) {
        if self.annotations.open {
            return;
        }
        if self.annotations.note_links.last_notice.as_deref() == Some(message) {
            return;
        }
        self.annotations.note_links.last_notice = Some(message.to_owned());
        self.notice = Some(message.to_owned());
    }

    pub(super) fn clear_note_link_notice(&mut self, message: &str) {
        if self.annotations.note_links.last_notice.as_deref() == Some(message) {
            self.annotations.note_links.last_notice = None;
            if self.notice.as_deref() == Some(message) {
                self.notice = None;
            }
        }
    }

    /// False after any failed read or discarded reply, so the next refresh reads the links again.
    pub(super) fn set_note_links_loaded(&mut self, loaded: bool) {
        self.annotations.note_links.links_loaded = loaded;
    }

    pub(super) fn apply_note_link_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Ready => {
                self.annotations.note_links.wait_blocked = false;
                self.clear_note_link_notice(STORE_ERROR_STATUS);
            }
            Reply::Ambiguous => {
                self.annotations.status = AMBIGUOUS_STATUS.into();
                self.clear_note_link_notice(AMBIGUOUS_STATUS);
                self.note_link_notice(AMBIGUOUS_STATUS);
            }
            Reply::Error => {
                self.annotations.note_links.wait_blocked = true;
                self.annotations.status = STORE_ERROR_STATUS.into();
                self.note_link_notice(STORE_ERROR_STATUS);
            }
            Reply::ArriveFailed => {
                self.annotations.note_links.last_checked = None;
                self.annotations.status = STORE_ERROR_STATUS.into();
                self.note_link_notice(STORE_ERROR_STATUS);
            }
            Reply::Arrived => {
                if self.annotations.note_links.wait_blocked {
                    return;
                }
                self.clear_note_link_notice(STORE_ERROR_STATUS);
                if self.annotations.status == STORE_ERROR_STATUS {
                    self.annotations.status.clear();
                }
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

    fn wait_for_note_links(s: &mut State) {
        loop {
            let ev = s
                .events_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("expected note links event");
            let done = matches!(ev, Event::Annotations(Msg::NoteLinks(_)));
            if let Event::Annotations(msg) = ev {
                s.apply_annotations(msg);
            }
            if done {
                break;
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
            scan: Scan {
                captures,
                errors,
                ..Scan::default()
            },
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
        wait_for_note_links(&mut s);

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
        wait_for_note_pictures(&mut s);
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
        wait_for_note_links(&mut s);

        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let waiting = store.load().unwrap().waiting().cloned().unwrap();
        assert_eq!(waiting.note_id, PERSONAL_ID);

        s.apply_annotations(scanned(
            vec![capture("p-1", waiting.pressed_at_ms + 1)],
            Vec::new(),
        ));
        wait_for_note_pictures(&mut s);
        assert_eq!(store.note_of("p-1").unwrap().as_deref(), Some(PERSONAL_ID));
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
            s.start_annotation();
            wait_for_note_links(&mut s);
            assert_eq!(store.load().unwrap().waiting(), None, "case {setup}");
        }
    }

    #[test]
    fn press_during_recording_links_after_the_meeting_is_saved() {
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        s.selected = Some("100-1".to_owned());
        s.live_open = true;
        s.live = Some(crate::ui::live::Live::with_session(
            sidenote::core::meeting_parts::Meeting {
                id: "200-1".to_owned(),
                ..Default::default()
            },
        ));
        s.start_annotation();
        wait_for_note_links(&mut s);
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;

        s.live = None;
        s.live_open = false;
        s.apply_annotations(scanned(vec![capture("shot-1", pressed + 5)], Vec::new()));
        wait_for_note_pictures(&mut s);
        assert_eq!(
            store.note_of("shot-1").unwrap().as_deref(),
            Some("meeting:200-1")
        );
    }

    #[test]
    fn failed_start_cancels_wait() {
        let dir = tempfile::tempdir().unwrap();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let (result, reply) = start_with(&store, Some("meeting:100-1"), 5_000, || {
            Err("Hex failed".into())
        });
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
        wait_for_note_links(&mut s);
        assert!(!s.annotations.note_links.wait_blocked);
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_annotations(scanned(vec![capture("cap-2", pressed + 10)], Vec::new()));
        wait_for_note_pictures(&mut s);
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
        wait_for_note_links(&mut s);
        assert_eq!(store.note_of("one").unwrap(), None);
        assert_eq!(store.note_of("two").unwrap(), None);
        assert_eq!(store.load().unwrap().waiting(), None);
        assert_eq!(s.annotations.status, AMBIGUOUS_STATUS);
    }

    fn wait_for_note_pictures(s: &mut State) {
        loop {
            let ev = s
                .events_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("expected note pictures event");
            let done = matches!(ev, Event::Annotations(Msg::NotePictures { .. }));
            s.apply_event(ev);
            if done {
                break;
            }
        }
    }

    fn refresh_result(
        s: &State,
        captures: Vec<Capture>,
        capture_errors: bool,
    ) -> crate::ui::refresh::Result {
        crate::ui::refresh::Result {
            transcript: None,
            generation: crate::ui::mutation_generation(),
            options: s.refresh_options(),
            data: Some(Box::new(crate::ui::refresh::Data {
                meetings: s.meetings.clone(),
                note_catalog_read: Some(crate::ui::refresh::note_catalog_read_for_test(
                    captures,
                    capture_errors,
                    s.annotations.capture_roots.clone(),
                )),
                text_stamps: Default::default(),
                search_index: None,
                short_recordings: None,
                recent_meeting: None,
                pending_sessions: None,
                notes_jobs: Default::default(),
                retained: Vec::new(),
                temporary: false,
                errors: Vec::new(),
                pipeline: Default::default(),
                shared: None,
                projects: None,
                companies: None,
                companies_read_seq: 0,
                overrides: None,
                cutoff: None,
                saved: Default::default(),
                profile: None,
                check: None,
            })),
        }
    }

    fn saved_meeting(root: &std::path::Path, id: &str) -> sidenote::core::Meeting {
        let folder = root.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            r#"{"title":"Weekly check","status":"complete","created_at_ms":1700000001234,"duration_ms":60000}"#,
        )
        .unwrap();
        fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Weekly check","topics":[]}"#,
        )
        .unwrap();
        sidenote::core::Meeting::load(&folder).unwrap()
    }

    #[test]
    fn refresh_links_meeting_capture_and_shows_steps_tab_without_opening_annotations() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let meeting = saved_meeting(dir.path(), "1700000001234-501");
        let id = meeting.id.clone();
        s.meetings = vec![meeting];
        s.selected = Some(id.clone());
        s.meeting_tab = crate::ui::meeting::Tab::Summary;
        s.annotations.open = false;

        s.start_annotation();
        wait_for_note_links(&mut s);
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;

        let ev = Event::Refreshed(refresh_result(
            &s,
            vec![capture("cap-m", pressed + 5)],
            false,
        ));
        s.apply_event(ev);
        wait_for_note_pictures(&mut s);

        assert_eq!(
            store.note_of("cap-m").unwrap().as_deref(),
            Some("meeting:1700000001234-501")
        );
        assert!(!s.meeting_pictures(&id).is_empty());
        assert_eq!(s.meeting_tab, crate::ui::meeting::Tab::Summary);
        assert!(!s.annotations.open);
    }

    #[test]
    fn refresh_links_live_recording_and_personal_note() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        s.live_open = true;
        s.live = Some(crate::ui::live::Live::with_session(
            sidenote::core::meeting_parts::Meeting {
                id: "200-live".to_owned(),
                ..Default::default()
            },
        ));
        s.start_annotation();
        wait_for_note_links(&mut s);
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![capture("cap-live", pressed + 5)],
            false,
        )));
        wait_for_note_pictures(&mut s);
        assert_eq!(
            store.note_of("cap-live").unwrap().as_deref(),
            Some("meeting:200-live")
        );

        s.live = None;
        s.live_open = false;
        s.selected = Some(PERSONAL_ID.to_owned());
        s.start_annotation();
        wait_for_note_links(&mut s);
        let pressed = store.load().unwrap().waiting().unwrap().pressed_at_ms;
        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![
                capture("cap-live", pressed - 10),
                capture("cap-personal", pressed + 5),
            ],
            false,
        )));
        wait_for_note_pictures(&mut s);
        assert_eq!(
            store.note_of("cap-personal").unwrap().as_deref(),
            Some(PERSONAL_ID)
        );
    }

    #[test]
    fn restart_loads_saved_link_on_first_refresh() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let meeting = saved_meeting(dir.path(), "1700000001234-502");
        let id = meeting.id.clone();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-saved", &format!("meeting:{id}")).unwrap();

        s.meetings = vec![meeting];
        s.selected = Some(id.clone());
        s.meeting_tab = crate::ui::meeting::Tab::Summary;
        s.annotations.open = false;
        assert!(s.meeting_pictures(&id).is_empty());

        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![capture("cap-saved", 5_000)],
            false,
        )));
        wait_for_note_pictures(&mut s);

        assert!(!s.meeting_pictures(&id).is_empty());
        assert_eq!(s.meeting_tab, crate::ui::meeting::Tab::Summary);
    }

    #[test]
    fn refresh_two_arrivals_show_notice_once_and_do_not_repeat() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let meeting = saved_meeting(dir.path(), "1700000001234-503");
        let id = meeting.id.clone();
        s.meetings = vec![meeting];
        s.selected = Some(id);
        s.annotations.open = false;

        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.begin("meeting:1700000001234-503", 10_000).unwrap();
        let caps = vec![capture("two-a", 10_100), capture("two-b", 10_200)];

        s.apply_event(Event::Refreshed(refresh_result(&s, caps.clone(), false)));
        wait_for_note_pictures(&mut s);
        assert_eq!(store.note_of("two-a").unwrap(), None);
        assert_eq!(store.note_of("two-b").unwrap(), None);
        assert_eq!(s.notice.as_deref(), Some(AMBIGUOUS_STATUS));

        let seq_after = s.annotations.note_pictures_seq;
        s.notice = None;
        s.apply_event(Event::Refreshed(refresh_result(&s, caps, false)));
        assert_eq!(s.annotations.note_pictures_seq, seq_after);
        assert!(s.notice.is_none());

        store.begin("meeting:1700000001234-503", 20_000).unwrap();
        let later = vec![capture("two-c", 20_100), capture("two-d", 20_200)];
        s.apply_event(Event::Refreshed(refresh_result(&s, later, false)));
        wait_for_note_pictures(&mut s);
        assert_eq!(s.notice.as_deref(), Some(AMBIGUOUS_STATUS));
    }

    #[test]
    fn refresh_waits_for_an_open_page_then_links_even_if_its_note_was_left_open() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.begin("meeting:100-1", 10_000).unwrap();
        let caps = vec![capture("cap-later", 10_100)];

        let seq = s.annotations.note_pictures_seq;
        s.annotations.open = true;
        s.annotations.note_open = true;
        s.apply_event(Event::Refreshed(refresh_result(&s, caps.clone(), false)));
        assert_eq!(s.annotations.note_pictures_seq, seq);
        assert!(s.annotations.captures.is_empty());

        s.annotations.open = false;
        s.apply_event(Event::Refreshed(refresh_result(&s, caps, false)));
        wait_for_note_pictures(&mut s);
        assert_eq!(
            store.note_of("cap-later").unwrap().as_deref(),
            Some("meeting:100-1")
        );
        assert_eq!(s.annotations.captures.len(), 1);
    }

    #[test]
    fn refresh_updates_a_known_capture_without_checking_links_again() {
        let _pin = crate::ui::pin_mutation_generation();
        let (_dir, mut s) = ready_state();
        let mut cap = capture("cap-a", 10_500);
        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![cap.clone()],
            false,
        )));
        wait_for_note_pictures(&mut s);
        let seq = s.annotations.note_pictures_seq;

        cap.data.note = Some("Added later".into());
        s.apply_event(Event::Refreshed(refresh_result(&s, vec![cap], false)));
        assert_eq!(
            s.annotations.captures[0].data.note.as_deref(),
            Some("Added later")
        );
        assert_eq!(s.annotations.note_pictures_seq, seq);
    }

    #[test]
    fn a_failed_link_read_is_tried_again_on_the_next_refresh() {
        let _pin = crate::ui::pin_mutation_generation();
        let (_dir, mut s) = ready_state();
        let caps = vec![capture("cap-a", 10_500)];
        for _ in ["before the first good read", "after one"] {
            let seq = s.next_note_pictures_seq();
            s.apply_annotations(Msg::NotePictures {
                seq,
                result: Err(NOTE_PICTURES_READ_ERROR.to_owned()),
            });
            assert_eq!(s.notice.as_deref(), Some(NOTE_PICTURES_READ_ERROR));

            s.apply_event(Event::Refreshed(refresh_result(&s, caps.clone(), false)));
            wait_for_note_pictures(&mut s);
            assert!(s.annotations.note_links.links_loaded);
            assert!(s.note_pictures_status().is_none());
            assert!(s.notice.is_none());
            assert!(s.annotations.status.is_empty());
        }
    }

    #[test]
    fn a_failed_arrival_check_is_tried_again_on_the_next_refresh() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.begin("meeting:100-1", 10_000).unwrap();
        let saved = fs::read(store.path()).unwrap();
        let caps = vec![capture("cap-a", 10_500)];

        fs::write(store.path(), b"{damaged").unwrap();
        s.apply_event(Event::Refreshed(refresh_result(&s, caps.clone(), false)));
        wait_for_note_pictures(&mut s);
        assert!(!s.annotations.note_links.wait_blocked);
        assert!(s.notice.is_some());

        fs::write(store.path(), saved).unwrap();
        s.apply_annotations(Msg::NoteLinks(Reply::ArriveFailed));
        assert_eq!(s.notice.as_deref(), Some(STORE_ERROR_STATUS));
        s.apply_event(Event::Refreshed(refresh_result(&s, caps, false)));
        wait_for_note_pictures(&mut s);
        assert_eq!(
            store.note_of("cap-a").unwrap().as_deref(),
            Some("meeting:100-1")
        );
        assert!(s.notice.is_none());
        assert!(s.annotations.status.is_empty());
    }

    #[test]
    fn a_discarded_older_reply_makes_the_next_refresh_read_the_links_again() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let caps = vec![capture("cap-a", 10_500)];
        let older = s.next_note_pictures_seq();
        s.apply_event(Event::Refreshed(refresh_result(&s, caps.clone(), false)));
        wait_for_note_pictures(&mut s);

        store.link("cap-a", "meeting:100-1").unwrap();
        s.apply_annotations(Msg::NotePictures {
            seq: older,
            result: Ok(store.load().unwrap()),
        });
        assert_eq!(s.annotations.note_pictures.note_of("cap-a"), None);

        s.apply_event(Event::Refreshed(refresh_result(&s, caps, false)));
        wait_for_note_pictures(&mut s);
        assert_eq!(
            s.annotations.note_pictures.note_of("cap-a"),
            Some("meeting:100-1")
        );
    }

    #[test]
    fn refresh_says_a_picture_is_missing_only_once_hex_folders_are_known_and_read() {
        use crate::ui::annotations::PictureLinkState;
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let gone = sidenote::core::memory::AnnotationRef {
            capture_id: "gone-cap".into(),
            keyframe_index: 1,
            mark_number: 0,
        };
        let missing = |s: &State| matches!(s.picture_link_state(&gone), PictureLinkState::Missing);
        let refresh = |s: &mut State, failed: bool| {
            let result = refresh_result(s, Vec::new(), failed);
            s.apply_event(Event::Refreshed(result));
        };

        refresh(&mut s, false);
        assert!(!missing(&s), "Hex has not said where it saves yet");
        s.apply_annotations(Msg::CaptureRoots(Vec::new()));
        assert!(missing(&s));

        refresh(&mut s, true);
        assert!(!missing(&s), "a failed read proves nothing");
        refresh(&mut s, false);
        assert!(missing(&s));

        let in_flight = refresh_result(&s, Vec::new(), false);
        s.apply_annotations(Msg::CaptureRoots(vec![dir.path().join("elsewhere")]));
        assert!(!missing(&s), "the new folder has not been read yet");
        s.apply_event(Event::Refreshed(in_flight));
        assert!(
            !missing(&s),
            "that read began before the new folder was known"
        );
        refresh(&mut s, false);
        assert!(missing(&s));
        assert!(!s.annotations.open);
    }

    #[test]
    fn refresh_skips_unchanged_errors_and_disabled_annotations() {
        let _pin = crate::ui::pin_mutation_generation();
        let (dir, mut s) = ready_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let cap_a = capture("cap-a", 10_500);

        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![cap_a.clone()],
            false,
        )));
        wait_for_note_pictures(&mut s);
        let seq_after_first = s.annotations.note_pictures_seq;

        s.apply_event(Event::Refreshed(refresh_result(&s, vec![cap_a], false)));
        assert_eq!(s.annotations.note_pictures_seq, seq_after_first);

        store.begin("meeting:100-err", 10_000).unwrap();
        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![capture("cap-err", 10_500)],
            true,
        )));
        assert_eq!(s.annotations.note_pictures_seq, seq_after_first);
        assert_eq!(store.note_of("cap-err").unwrap(), None);
        assert!(store.load().unwrap().waiting().is_some());

        s.config.features.annotations = false;
        s.apply_event(Event::Refreshed(refresh_result(
            &s,
            vec![capture("cap-off", 10_500)],
            false,
        )));
        assert_eq!(s.annotations.note_pictures_seq, seq_after_first);
        assert_eq!(store.note_of("cap-off").unwrap(), None);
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
        wait_for_note_links(&mut s);

        assert_eq!(fs::read(&path).unwrap().as_slice(), damaged);
        assert_eq!(s.annotations.status, STORE_ERROR_STATUS);
        assert!(!s.annotations.record_busy);
        assert!(s.annotations.note_links.wait_blocked);
    }
}
