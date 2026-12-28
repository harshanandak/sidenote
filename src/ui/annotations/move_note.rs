//! Move one capture (with all its steps) to another saved meeting or personal note.
use super::{Event, Msg, State};
use crate::ui::{
    ToastKind,
    kit::{
        Kit as DialogKit,
        button::{ButtonVariant, button},
        dialog::{dialog, dialog_field},
        menu::menu_item,
        tokens::{Size as KitSize, Space},
    },
    list::flat,
    roles,
    theme::Palette,
};
use rune::{El, Key, KeyEvent, Mods, ScrollSpec, TextEdit, Tx, col, row};
use sidenote::core::{
    annotations::{Capture, valid_capture_id},
    meeting_delete, normalize_search_text,
    note_catalog::{self, NoteRef},
    note_pictures::{NotePictures, NotePicturesStore},
    personal_notes::{PersonalNoteId, store::PersonalNotesStore},
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

const FIELD: &str = "move-note-search";
const LIST: &str = "move-note-list";
const REMOVE: &str = "move-note-remove";
const MAX_SHOWN: usize = 50;
const LIST_ROWS: f32 = 7.0;
const TOAST_FOR: Duration = Duration::from_secs(8);
const STORE_ERROR: &str = "Could not move this picture. Its current link was kept.";
const UNDO_ERROR: &str = "Could not undo. The picture was left as it is.";
const TARGET_GONE: &str = "That note is no longer available.";
const INVALID_CAPTURE: &str = "This picture cannot be linked to a note yet.";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    note_id: String,
    title: String,
    date: String,
    at_ms: Option<i64>,
    folder: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Undo {
    capture_id: String,
    previous: Option<String>,
}

pub(super) struct Picker {
    /// Tells a late reply apart from one for a picker opened since.
    id: u64,
    capture_id: String,
    trigger: String,
    current_note: Option<String>,
    entries: Vec<Entry>,
    filtered: Vec<usize>,
    truncated: bool,
    last_query: String,
    cursor: Option<usize>,
    pub(super) search: TextEdit,
    busy: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(in crate::ui) struct Ui {
    pub(super) picker: Option<Picker>,
    opened: u64,
    pub(in crate::ui) undo: Option<Undo>,
    pending_toast: Option<(ToastKind, String, Option<Undo>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Done {
        capture_id: String,
        previous: Option<String>,
        message: String,
    },
    Failed(String),
    UndoFailed(Undo),
}

fn format_date(at_ms: Option<i64>) -> String {
    at_ms
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%d %b %Y")
                .to_string()
        })
        .unwrap_or_default()
}

fn build_entries(s: &State, current_note: Option<&str>) -> Vec<Entry> {
    let deleting = s.deleting_meeting();
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for m in &s.meetings {
        if m.device.is_some() || deleting == Some(m.id.as_str()) {
            continue;
        }
        let note_id = note_catalog::meeting_id(&m.id);
        if Some(note_id.as_str()) == current_note || !seen.insert(note_id.clone()) {
            continue;
        }
        let at_ms = m.started.map(|d| d.timestamp_millis());
        entries.push(Entry {
            note_id,
            title: if m.title.trim().is_empty() {
                "Untitled meeting".to_owned()
            } else {
                m.title.clone()
            },
            date: format_date(at_ms),
            at_ms,
            folder: Some(m.folder.clone()),
        });
    }
    for r in &s.note_catalog.rows {
        if r.id.parse::<PersonalNoteId>().is_err()
            || Some(r.id.as_str()) == current_note
            || !seen.insert(r.id.clone())
        {
            continue;
        }
        let at_ms = r.at.map(|d| d.timestamp_millis());
        entries.push(Entry {
            note_id: r.id.clone(),
            title: if r.title.trim().is_empty() {
                "Untitled note".to_owned()
            } else {
                r.title.clone()
            },
            date: format_date(at_ms),
            at_ms,
            folder: None,
        });
    }
    entries.sort_by(|a, b| {
        b.at_ms
            .cmp(&a.at_ms)
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });
    entries
}

fn sync_filter(picker: &mut Picker) {
    let q = normalize_search_text(&picker.search.text);
    let mut matched = Vec::new();
    let mut total = 0usize;
    for (i, e) in picker.entries.iter().enumerate() {
        let hit = q.is_empty()
            || normalize_search_text(&e.title).contains(&q)
            || normalize_search_text(&e.date).contains(&q);
        if hit {
            total += 1;
            if matched.len() < MAX_SHOWN {
                matched.push(i);
            }
        }
    }
    picker.filtered = matched;
    picker.truncated = total > MAX_SHOWN;
    picker.last_query = picker.search.text.clone();
    picker.cursor = (!picker.filtered.is_empty()).then_some(0);
}

fn row_key(entry: &Entry) -> String {
    format!("move-note-row-{}", entry.note_id)
}

fn show_cursor(picker: &Picker, tx: &mut Tx) {
    if let Some(pos) = picker.cursor {
        let key = picker
            .filtered
            .get(pos)
            .map_or_else(|| REMOVE.to_owned(), |&i| row_key(&picker.entries[i]));
        tx.scroll_into_view_in(LIST, key);
    }
}

fn row_count(picker: &Picker) -> usize {
    picker.filtered.len() + usize::from(picker.current_note.is_some())
}

fn target_check(root: &Path, entry: &Entry) -> Result<bool, ()> {
    if let Some(NoteRef::Meeting(raw)) = note_catalog::parse(&entry.note_id) {
        let suppressed = meeting_delete::suppressed_ids(root).map_err(|_| ())?;
        if suppressed.contains(raw) {
            return Ok(false);
        }
        return Ok(entry.folder.as_deref().is_some_and(Path::exists));
    }
    if let Ok(id) = entry.note_id.parse::<PersonalNoteId>() {
        return Ok(PersonalNotesStore::new(root.to_path_buf())
            .load(&id)
            .is_ok());
    }
    Ok(false)
}

fn run_move(
    root: &Path,
    capture_id: &str,
    entry: Option<&Entry>,
) -> (Reply, Option<Result<NotePictures, String>>) {
    if !valid_capture_id(capture_id) {
        return (Reply::Failed(INVALID_CAPTURE.into()), None);
    }
    let store = NotePicturesStore::new(root.to_path_buf());
    let (previous, message) = match entry {
        None => match store.unlink(capture_id) {
            Ok(prev) => (prev, "Removed from this note.".to_owned()),
            Err(_) => return (Reply::Failed(STORE_ERROR.into()), None),
        },
        Some(target) => {
            match target_check(root, target) {
                Ok(true) => {}
                Ok(false) => return (Reply::Failed(TARGET_GONE.into()), None),
                Err(()) => return (Reply::Failed(STORE_ERROR.into()), None),
            }
            match store.link(capture_id, &target.note_id) {
                Ok(prev) => (prev, format!("Moved to {}.", flat(&target.title))),
                Err(_) => return (Reply::Failed(STORE_ERROR.into()), None),
            }
        }
    };
    let fresh = store.load().map_err(|_| STORE_ERROR.to_owned());
    (
        Reply::Done {
            capture_id: capture_id.to_owned(),
            previous,
            message,
        },
        Some(fresh),
    )
}

fn close(s: &mut State) {
    s.annotations.move_note.picker = None;
}

fn field(s: &mut State) -> &mut TextEdit {
    match &mut s.annotations.move_note.picker {
        Some(picker) => &mut picker.search,
        None => &mut s.transcript_jump,
    }
}

pub(in crate::ui) fn meeting_menu_row(
    s: &State,
    meeting_id: &str,
    trigger: &str,
    p: Palette,
) -> Option<El> {
    let pictures = s.meeting_pictures(meeting_id);
    let shown = super::selected_capture_for(s, &pictures)?.clone();
    let trigger = trigger.to_owned();
    Some(
        crate::ui::widgets::menu_row("Move to another note", p, None, None, None)
            .key("meeting-move-picture")
            .on_press(move |s: &mut State| {
                s.more_menu = None;
                s.open_move_note_picker(&shown, &trigger);
            }),
    )
}

impl State {
    pub(super) fn open_move_note_picker(&mut self, capture: &Capture, trigger: &str) {
        let capture_id = capture.data.id.clone();
        let current_note = self
            .annotations
            .note_pictures
            .note_of(&capture_id)
            .map(str::to_owned);
        let entries = build_entries(self, current_note.as_deref());
        let mut search = TextEdit::new("");
        search.focused = true;
        self.annotations.move_note.opened += 1;
        let mut picker = Picker {
            id: self.annotations.move_note.opened,
            capture_id,
            trigger: trigger.to_owned(),
            current_note,
            entries,
            filtered: Vec::new(),
            truncated: false,
            last_query: String::new(),
            cursor: None,
            search,
            busy: false,
            error: None,
        };
        sync_filter(&mut picker);
        self.annotations.move_note.picker = Some(picker);
    }

    pub(in crate::ui) fn move_note_tick(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        if let Some(picker) = self.annotations.move_note.picker.as_mut()
            && picker.last_query != picker.search.text
        {
            sync_filter(picker);
            show_cursor(picker, tx);
            changed = true;
        }
        if let Some((kind, message, undo)) = self.annotations.move_note.pending_toast.take() {
            self.show_toast_as(kind, message, TOAST_FOR, tx);
            self.annotations.move_note.undo = undo;
            changed = true;
        }
        changed
    }

    pub(in crate::ui) fn undo_move_note(&mut self) {
        let Some(undo) = self.annotations.move_note.undo.take() else {
            return;
        };
        self.toast = None;
        let seq = self.next_note_pictures_seq();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            let result = match &undo.previous {
                Some(note_id) => store.link(&undo.capture_id, note_id).map(|_| ()),
                None => store.unlink(&undo.capture_id).map(|_| ()),
            };
            match result {
                Ok(()) => {
                    let fresh = store.load().map_err(|_| STORE_ERROR.to_owned());
                    let _ =
                        sender.send(Event::Annotations(Msg::NotePictures { seq, result: fresh }));
                }
                Err(_) => {
                    let failed = Reply::UndoFailed(undo);
                    let _ = sender.send(Event::Annotations(Msg::MoveNote(None, failed)));
                }
            }
            if let Some(w) = wake {
                w();
            }
        });
    }

    fn submit_move(&mut self, entry: Option<Entry>) {
        let Some(picker) = self.annotations.move_note.picker.as_mut() else {
            return;
        };
        if picker.busy {
            return;
        }
        picker.busy = true;
        picker.error = None;
        let picker_id = picker.id;
        let capture_id = picker.capture_id.clone();
        let seq = self.next_note_pictures_seq();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let (reply, fresh) = run_move(&root, &capture_id, entry.as_ref());
            if let Some(result) = fresh {
                let _ = sender.send(Event::Annotations(Msg::NotePictures { seq, result }));
            }
            let _ = sender.send(Event::Annotations(Msg::MoveNote(Some(picker_id), reply)));
            if let Some(w) = wake {
                w();
            }
        });
    }

    fn submit_selected_move(&mut self, _tx: &mut Tx) {
        let entry = self
            .annotations
            .move_note
            .picker
            .as_mut()
            .and_then(|picker| {
                if picker.last_query != picker.search.text {
                    sync_filter(picker);
                }
                let idx = picker.cursor?;
                if idx < picker.filtered.len() {
                    Some(picker.entries.get(picker.filtered[idx]).cloned())
                } else if picker.current_note.is_some() && idx == picker.filtered.len() {
                    Some(None)
                } else {
                    None
                }
            });
        if let Some(choice) = entry {
            self.submit_move(choice);
        }
    }

    /// `from` is the picker that sent the change, or `None` for Undo.
    pub(super) fn apply_move_note_reply(&mut self, from: Option<u64>, reply: Reply) {
        let picker = &mut self.annotations.move_note.picker;
        let current = picker.as_ref().is_some_and(|p| Some(p.id) == from);
        match reply {
            Reply::Done {
                capture_id,
                previous,
                message,
            } => {
                if current {
                    *picker = None;
                }
                self.annotations.move_note.pending_toast = Some((
                    ToastKind::Done,
                    message,
                    Some(Undo {
                        capture_id,
                        previous,
                    }),
                ));
            }
            Reply::Failed(message) => {
                if let Some(picker) = picker.as_mut().filter(|_| current) {
                    picker.busy = false;
                    picker.error = Some(message);
                } else {
                    self.annotations.move_note.pending_toast =
                        Some((ToastKind::Problem, message, None));
                }
            }
            Reply::UndoFailed(undo) => {
                self.annotations.move_note.pending_toast =
                    Some((ToastKind::Problem, UNDO_ERROR.into(), Some(undo)));
            }
        }
    }
}

pub(in crate::ui) fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(picker) = s.annotations.move_note.picker.as_mut() else {
        return false;
    };
    if e.key == Key::Escape {
        s.annotations.move_note.picker = None;
        return true;
    }
    if e.mods != Mods::default() {
        return false;
    }
    match e.key {
        Key::Up => {
            let len = row_count(picker);
            picker.cursor = match (picker.cursor, len) {
                (_, 0) => None,
                (Some(c), _) => Some(c.saturating_sub(1)),
                (None, n) => Some(n - 1),
            };
            show_cursor(picker, tx);
            true
        }
        Key::Down => {
            let len = row_count(picker);
            picker.cursor = match (picker.cursor, len) {
                (_, 0) => None,
                (Some(c), n) => Some((c + 1).min(n - 1)),
                (None, _) => Some(0),
            };
            show_cursor(picker, tx);
            true
        }
        Key::Left | Key::Right => true,
        Key::Enter => {
            s.submit_selected_move(tx);
            true
        }
        _ => false,
    }
}

pub(in crate::ui) fn overlay(s: &State, k: &DialogKit, p: Palette, layer: &mut Vec<El>) {
    let Some(picker) = s.annotations.move_note.picker.as_ref() else {
        return;
    };
    let mut rows = Vec::with_capacity(row_count(picker));
    for (pos, &idx) in picker.filtered.iter().enumerate() {
        let entry = &picker.entries[idx];
        let chosen = Some(entry.clone());
        let detail = (!entry.date.is_empty()).then_some(entry.date.as_str());
        let title = flat(&entry.title);
        let label = if entry.date.is_empty() {
            title.clone()
        } else {
            format!("{title}, {}", entry.date)
        };
        let item = menu_item(&title, detail, None, None, false, p)
            .key(row_key(entry))
            .label(label)
            .role("option")
            .focus_selected(picker.cursor == Some(pos))
            .hover(p.chip)
            .focus_highlight(p.chip)
            .on_press(move |s: &mut State| s.submit_move(chosen.clone()));
        rows.push(if picker.cursor == Some(pos) {
            item.fill(p.chip)
        } else {
            item
        });
    }
    if picker.current_note.is_some() {
        let pos = picker.filtered.len();
        let item = menu_item("Remove from this note", None, None, None, false, p)
            .key(REMOVE)
            .label("Remove from this note")
            .role("option")
            .focus_selected(picker.cursor == Some(pos))
            .hover(p.chip)
            .focus_highlight(p.chip)
            .on_press(|s: &mut State| s.submit_move(None));
        rows.push(if picker.cursor == Some(pos) {
            item.fill(p.chip)
        } else {
            item
        });
    }
    let list = if rows.is_empty() {
        roles::SMALL
            .wrap("No matching notes.", p.soft)
            .key("move-note-empty")
            .role("status")
    } else {
        col()
            .key(LIST)
            .role("listbox")
            .label("Notes")
            .focus_group()
            .w_full()
            .max_h(KitSize::NAV * LIST_ROWS)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .children(rows)
    };
    let mut body = vec![
        roles::SECTION.wrap("Move to another note", p.ink),
        dialog_field(
            &picker.search,
            (FIELD, "Search notes"),
            field,
            State::submit_selected_move,
            k,
            p,
        ),
    ];
    if let Some(err) = &picker.error {
        body.push(
            roles::SMALL
                .wrap(err, p.warn)
                .key("move-note-error")
                .role("status"),
        );
    }
    if picker.truncated {
        body.push(
            roles::SMALL
                .wrap("Showing the first 50. Type to narrow.", p.soft)
                .key("move-note-truncated")
                .role("status"),
        );
    }
    body.push(list);
    body.push(
        row().gap(Space::X8).justify_end().child(
            button("Cancel", ButtonVariant::Ghost, p)
                .key("move-note-cancel")
                .on_press(close),
        ),
    );
    dialog(
        ("move-note-dialog", "Move to another note", &picker.trigger),
        body,
        close,
        p,
        layer,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidenote::core::{
        Meeting,
        annotations::Scrawl,
        note_catalog::{NoteRow, NoteType},
    };
    use std::fs;

    fn capture(id: &str) -> Capture {
        Capture {
            folder: PathBuf::from(format!("/synthetic/{id}.hexannotation")),
            data: Scrawl {
                id: id.to_owned(),
                created_at_ms: 1_700_000_000_000,
                ..Scrawl::default()
            },
        }
    }

    fn meeting(root: &Path, id: &str, title: &str, peer: bool) -> Meeting {
        let folder = root.join("meetings").join(id);
        fs::create_dir_all(&folder).unwrap();
        Meeting {
            folder,
            device: peer.then(|| "peer-device".to_owned()),
            source_device_id: None,
            id: id.to_owned(),
            title: title.to_owned(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: chrono::DateTime::from_timestamp_millis(1_700_000_000_000)
                .map(|d| d.with_timezone(&chrono::Local)),
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    fn test_state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        s.config.features.annotations = true;
        (s.events_tx, s.events_rx) = std::sync::mpsc::channel();
        (dir, s)
    }

    /// Applies events until every worker has finished. A worker holds a sender, so once the state's
    /// own sender is replaced, the old channel closes when the last worker ends.
    fn drain(s: &mut State) {
        use std::sync::mpsc::{RecvTimeoutError, channel};
        loop {
            let (sender, receiver) = channel();
            s.events_tx = sender;
            let events = std::mem::replace(&mut s.events_rx, receiver);
            let mut applied = false;
            loop {
                match events.recv_timeout(Duration::from_secs(30)) {
                    Ok(Event::Annotations(msg)) => {
                        s.apply_annotations(msg);
                        applied = true;
                    }
                    Ok(_) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => panic!("a worker is still running"),
                }
            }
            if !applied {
                return;
            }
        }
    }

    fn runtime(mut s: State, width: f32, dark: bool) -> rune::Runtime<State> {
        s.app_w.set(width);
        s.theme_mode = if dark {
            sidenote::core::ThemeMode::Dark
        } else {
            sidenote::core::ThemeMode::Light
        };
        rune::Runtime::new(
            s,
            |s, _| {
                let p = crate::ui::theme::palette(s.theme_mode == sidenote::core::ThemeMode::Dark);
                let mut layer = Vec::new();
                overlay(s, &crate::ui::theme::kit(&p), p, &mut layer);
                col().w(s.app_w.get()).h(700.0).children(layer)
            },
            (width, 700.0),
            rune::Env::default(),
        )
    }

    #[test]
    fn enter_right_after_opening_moves_to_first_note_never_unlinks() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-1", "meeting:a").unwrap();
        s.meetings = vec![
            meeting(dir.path(), "a", "Alpha", false),
            meeting(dir.path(), "b", "Beta", false),
        ];
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-1"), "annotation-actions-button");
        assert_eq!(
            s.annotations.move_note.picker.as_ref().unwrap().cursor,
            Some(0)
        );

        let mut rt = runtime(s, 1280.0, false);
        rt.update(|s, tx| {
            on_key(
                s,
                &KeyEvent {
                    key: Key::Enter,
                    mods: Mods::default(),
                },
                tx,
            );
        });
        drain(&mut rt.state);
        assert_eq!(
            store.note_of("cap-1").unwrap().as_deref(),
            Some("meeting:b")
        );

        rt.update(|s, tx| {
            assert!(s.move_note_tick(tx));
        });
        assert!(rt.state.toast.is_some());
        assert!(rt.state.annotations.move_note.undo.is_some());

        rt.state.undo_move_note();
        drain(&mut rt.state);
        assert_eq!(
            store.note_of("cap-1").unwrap().as_deref(),
            Some("meeting:a")
        );
    }

    #[test]
    fn move_with_no_notes_starts_unselected_and_enter_does_not_unlink() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-n", "meeting:a").unwrap();
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-n"), "annotation-actions-button");
        assert_eq!(
            s.annotations.move_note.picker.as_ref().unwrap().cursor,
            None
        );
        let mut rt = runtime(s, 1280.0, false);
        rt.update(|s, tx| {
            on_key(
                s,
                &KeyEvent {
                    key: Key::Enter,
                    mods: Mods::default(),
                },
                tx,
            );
        });
        assert!(rt.state.events_rx.try_recv().is_err());
        assert_eq!(
            store.note_of("cap-n").unwrap().as_deref(),
            Some("meeting:a")
        );
    }

    #[test]
    fn second_capture_of_meeting_moves_when_shown() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("first", "meeting:a").unwrap();
        store.link("second", "meeting:a").unwrap();
        let first = capture("first");
        let second = capture("second");
        s.annotations.captures = vec![first, second.clone()];
        s.annotations.selected = Some(second.folder.clone());
        s.set_note_pictures_for_test(store.load().unwrap());

        let p = crate::ui::theme::palette(false);
        assert!(meeting_menu_row(&s, "a", "more-meeting-a-button", p).is_some());
        let pics = s.meeting_pictures("a");
        assert_eq!(
            crate::ui::annotations::selected_capture_for(&s, &pics)
                .unwrap()
                .data
                .id,
            "second"
        );
    }

    #[test]
    fn move_unlinked_and_remove_with_undo() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        s.meetings = vec![meeting(dir.path(), "b", "Beta", false)];
        s.set_note_pictures_for_test(NotePictures::default());
        s.open_move_note_picker(&capture("cap-2"), "annotation-actions-button");
        let entry = s.annotations.move_note.picker.as_ref().unwrap().entries[0].clone();
        s.submit_move(Some(entry));
        drain(&mut s);
        assert_eq!(
            store.note_of("cap-2").unwrap().as_deref(),
            Some("meeting:b")
        );
        let mut rt = runtime(s, 1280.0, false);
        rt.update(|s, tx| {
            s.move_note_tick(tx);
        });
        rt.state.undo_move_note();
        drain(&mut rt.state);
        assert_eq!(store.note_of("cap-2").unwrap(), None);

        rt.state
            .open_move_note_picker(&capture("cap-2"), "annotation-actions-button");
        store.link("cap-2", "meeting:b").unwrap();
        rt.state.set_note_pictures_for_test(store.load().unwrap());
        rt.state.submit_move(None);
        drain(&mut rt.state);
        assert_eq!(store.note_of("cap-2").unwrap(), None);
        rt.update(|s, tx| {
            s.move_note_tick(tx);
        });
        rt.state.undo_move_note();
        drain(&mut rt.state);
        assert_eq!(
            store.note_of("cap-2").unwrap().as_deref(),
            Some("meeting:b")
        );
    }

    #[test]
    fn unreadable_deleted_list_target_deleted_and_store_failure_refuse_move() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-4", "meeting:a").unwrap();
        let keep = meeting(dir.path(), "keep", "Keep", false);
        let deleted_list = dir.path().join("local/deleted-meeting-ids.json");
        fs::create_dir_all(deleted_list.parent().unwrap()).unwrap();
        fs::write(&deleted_list, b"{unreadable").unwrap();
        let (reply, _) = run_move(
            dir.path(),
            "cap-4",
            Some(&Entry {
                note_id: "meeting:keep".to_owned(),
                title: "Keep".to_owned(),
                date: String::new(),
                at_ms: None,
                folder: Some(keep.folder.clone()),
            }),
        );
        assert_eq!(reply, Reply::Failed(STORE_ERROR.into()));
        assert_eq!(
            store.note_of("cap-4").unwrap().as_deref(),
            Some("meeting:a")
        );

        fs::remove_file(&deleted_list).unwrap();
        let gone = meeting(dir.path(), "gone", "Gone", false);
        s.meetings = vec![gone.clone()];
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-4"), "annotation-actions-button");
        fs::remove_dir_all(&gone.folder).unwrap();
        let entry = s.annotations.move_note.picker.as_ref().unwrap().entries[0].clone();
        s.submit_move(Some(entry));
        drain(&mut s);
        assert_eq!(
            s.annotations
                .move_note
                .picker
                .as_ref()
                .unwrap()
                .error
                .as_deref(),
            Some(TARGET_GONE)
        );
        assert_eq!(
            store.note_of("cap-4").unwrap().as_deref(),
            Some("meeting:a")
        );
    }

    #[test]
    fn arrow_keys_mark_the_selected_row_and_keep_it_in_view() {
        let (dir, mut s) = test_state();
        s.meetings = (0..30)
            .map(|i| {
                meeting(
                    dir.path(),
                    &format!("m-{i}"),
                    &format!("Note {i:02}"),
                    false,
                )
            })
            .collect();
        s.open_move_note_picker(&capture("cap-7"), "annotation-actions-button");
        let mut rt = runtime(s, 1280.0, false);
        rt.frame(0.0);
        let chip = crate::ui::theme::palette(false).chip;
        for (key, presses, pos) in [(Key::Down, 20, 20), (Key::Up, 18, 2)] {
            for _ in 0..presses {
                rt.update(|s, tx| {
                    let mods = Mods::default();
                    let key = key.clone();
                    assert!(on_key(s, &KeyEvent { key, mods }, tx));
                });
                rt.frame(0.0);
            }
            rt.settle_all();
            rt.frame(0.0);
            let picker = rt.state.annotations.move_note.picker.as_ref().unwrap();
            assert_eq!(picker.cursor, Some(pos));
            let chosen = row_key(&picker.entries[picker.filtered[pos]]);
            let elements = rt.elements();
            let find = |key: &str| {
                elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap()
            };
            let (list, row) = (find(LIST).rect, find(&chosen));
            assert_eq!(row.fill, chip);
            assert!(row.rect[1] >= list[1] - 0.5);
            assert!(row.rect[1] + row.rect[3] <= list[1] + list[3] + 0.5);
        }
    }

    #[test]
    fn a_failed_undo_shows_a_toast_and_can_be_retried() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-8", "meeting:b").unwrap();
        s.annotations.move_note.undo = Some(Undo {
            capture_id: "cap-8".to_owned(),
            previous: Some("not a note".to_owned()),
        });
        s.undo_move_note();
        drain(&mut s);
        let mut rt = runtime(s, 1280.0, false);
        rt.update(|s, tx| {
            assert!(s.move_note_tick(tx));
        });
        assert_eq!(rt.state.toast.as_ref().unwrap().0, UNDO_ERROR);
        assert!(rt.state.annotations.move_note.undo.is_some());
        assert_eq!(
            store.note_of("cap-8").unwrap().as_deref(),
            Some("meeting:b")
        );
    }

    #[test]
    fn a_late_reply_leaves_a_newer_picker_alone() {
        let (dir, mut s) = test_state();
        s.meetings = vec![meeting(dir.path(), "b", "Beta", false)];
        s.open_move_note_picker(&capture("cap-old"), "annotation-actions-button");
        let old = s.annotations.move_note.picker.as_ref().unwrap().id;
        close(&mut s);
        s.open_move_note_picker(&capture("cap-new"), "annotation-actions-button");
        s.annotations.move_note.picker.as_mut().unwrap().busy = true;

        s.apply_move_note_reply(Some(old), Reply::Failed(TARGET_GONE.into()));
        let picker = s.annotations.move_note.picker.as_ref().unwrap();
        assert!(picker.busy);
        assert!(picker.error.is_none());
        let toast = s.annotations.move_note.pending_toast.take();
        assert_eq!(
            toast,
            Some((ToastKind::Problem, TARGET_GONE.to_owned(), None))
        );

        let done = Reply::Done {
            capture_id: "cap-old".to_owned(),
            previous: None,
            message: "Moved to Beta.".to_owned(),
        };
        s.apply_move_note_reply(Some(old), done.clone());
        let picker = s.annotations.move_note.picker.as_ref().unwrap();
        assert_eq!(picker.capture_id, "cap-new");
        assert!(picker.busy);
        let newer = picker.id;
        assert!(s.annotations.move_note.pending_toast.is_some());

        s.apply_move_note_reply(Some(newer), done);
        assert!(s.annotations.move_note.picker.is_none());
    }

    #[test]
    fn filters_wrong_rows_truncates_at_fifty_and_toast_expires() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-5", "meeting:current").unwrap();
        s.meetings = (0..55)
            .map(|i| meeting(dir.path(), &format!("m-{i}"), &format!("Note {i}"), false))
            .collect();
        s.meetings
            .push(meeting(dir.path(), "current", "Current", false));
        s.meetings.push(meeting(dir.path(), "peer", "Peer", true));
        s.note_catalog.rows.push(NoteRow {
            id: "capture:x".to_owned(),
            note_type: NoteType::Annotation,
            title: "Skip".to_owned(),
            at: None,
            minutes: None,
            steps: None,
            annotations: None,
        });
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-5"), "annotation-actions-button");
        let p = s.annotations.move_note.picker.as_ref().unwrap();
        assert_eq!(p.filtered.len(), MAX_SHOWN);
        assert!(p.truncated);
        assert!(p.entries.iter().all(|e| e.note_id != "meeting:current"));
        assert!(p.entries.iter().all(|e| e.note_id != "meeting:peer"));
        assert!(p.entries.iter().all(|e| e.note_id != "capture:x"));

        let mut rt = runtime(s, 390.0, true);
        rt.frame(0.0);
        assert!(rt.presented("move-note-truncated").is_some());
        rt.update(|s, tx| {
            s.annotations.move_note.picker.as_mut().unwrap().search = TextEdit::new("Note 54");
            s.move_note_tick(tx);
        });
        let p = rt.state.annotations.move_note.picker.as_ref().unwrap();
        assert_eq!(p.filtered.len(), 1);
        assert!(!p.truncated);
        assert_eq!(p.cursor, Some(0));

        rt.update(|s, tx| {
            s.show_toast_for("Moved.", Duration::from_millis(1), tx);
            s.annotations.move_note.undo = Some(Undo {
                capture_id: "cap-5".to_owned(),
                previous: Some("meeting:current".to_owned()),
            });
        });
        std::thread::sleep(Duration::from_millis(20));
        assert!(rt.state.expire_toast());
        assert!(rt.state.toast.is_none());
        assert!(rt.state.annotations.move_note.undo.is_none());
    }

    #[test]
    fn keyboard_blocks_step_arrows_double_enter_and_widths_themes() {
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let (dir, mut s) = test_state();
            s.meetings = vec![
                meeting(dir.path(), "a", "Alpha", false),
                meeting(dir.path(), "b", "Beta", false),
            ];
            s.open_move_note_picker(&capture("cap-6"), "annotation-actions-button");
            let mut rt = runtime(s, width, dark);
            rt.frame(0.0);
            assert!(rt.presented("move-note-dialog").is_some());
            assert!(rt.presented("move-note-search").is_some());
            rt.update(|s, tx| {
                assert!(on_key(
                    s,
                    &KeyEvent {
                        key: Key::Down,
                        mods: Mods::default()
                    },
                    tx
                ));
                assert!(on_key(
                    s,
                    &KeyEvent {
                        key: Key::Left,
                        mods: Mods::default()
                    },
                    tx
                ));
                assert!(on_key(
                    s,
                    &KeyEvent {
                        key: Key::Right,
                        mods: Mods::default()
                    },
                    tx
                ));
                assert_eq!(
                    s.annotations.move_note.picker.as_ref().unwrap().cursor,
                    Some(1)
                );
                s.annotations.move_note.picker.as_mut().unwrap().busy = true;
                s.submit_move(None);
                assert!(s.events_rx.try_recv().is_err());
                assert!(on_key(
                    s,
                    &KeyEvent {
                        key: Key::Escape,
                        mods: Mods::default()
                    },
                    tx
                ));
            });
            assert!(rt.state.annotations.move_note.picker.is_none());
        }
    }

    #[test]
    fn move_note_picker_and_message_put_the_title_on_one_line() {
        use crate::ui::list::{BROKEN_TITLES, assert_titles_on_one_line};
        assert_titles_on_one_line(
            &["Supplier catch up", "Supplier catch up, 12 Nov 2026"],
            |s| s.open_move_note_picker(&capture("cap-1"), "annotation-actions-button"),
            |s, _| {
                let p = crate::ui::theme::palette(true);
                let mut layer = Vec::new();
                overlay(s, &crate::ui::theme::kit(&p), p, &mut layer);
                col().w(900.0).h(700.0).children(layer)
            },
        );
        let dir = tempfile::tempdir().unwrap();
        for raw in BROKEN_TITLES {
            let entry = Entry {
                note_id: "meeting:a".into(),
                title: raw.into(),
                date: String::new(),
                at_ms: None,
                folder: Some(dir.path().to_path_buf()),
            };
            let (reply, _) = run_move(dir.path(), "cap-1", Some(&entry));
            assert!(
                matches!(&reply, Reply::Done { message, .. } if message == "Moved to Supplier catch up."),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn search_finds_a_note_by_the_title_shown() {
        for title in [
            "Contoso\nautumn review",
            "Contoso\r\nautumn review",
            "Contoso  autumn review",
        ] {
            let (dir, mut s) = test_state();
            s.meetings = vec![
                meeting(dir.path(), "a", title, false),
                meeting(dir.path(), "b", "Beta", false),
            ];
            s.open_move_note_picker(&capture("cap-s"), "annotation-actions-button");
            let picker = s.annotations.move_note.picker.as_mut().unwrap();
            for typed in ["contoso autumn", "Contoso  autumn"] {
                picker.search = TextEdit::new(typed);
                sync_filter(picker);
                let found: Vec<_> = picker
                    .filtered
                    .iter()
                    .map(|&i| picker.entries[i].note_id.as_str())
                    .collect();
                assert_eq!(found, ["meeting:a"], "{title:?} {typed:?}");
            }
            picker.search = TextEdit::new("  ");
            sync_filter(picker);
            assert_eq!(picker.filtered.len(), 2);
        }
    }
}
