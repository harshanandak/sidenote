//! Move one capture (with all its steps) to another saved meeting or personal note.
use super::{Event, Msg, State};
use crate::ui::{
    kit::{
        Kit as DialogKit,
        button::{ButtonVariant, button},
        dialog::{dialog, dialog_field},
        menu::menu_item,
        tokens::{Size as KitSize, Space},
    },
    roles,
    theme::Palette,
};
use rune::{El, Key, KeyEvent, Mods, ScrollSpec, TextEdit, Tx, col, row};
use sidenote::core::{
    annotations::{Capture, valid_capture_id},
    file_reads,
    note_catalog::{self, NoteRef},
    note_pictures::NotePicturesStore,
    personal_notes::{PersonalNoteId, store::PersonalNotesStore},
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const FIELD: &str = "move-note-search";
const MAX_SHOWN: usize = 50;
const LIST_ROWS: f32 = 7.0;
const TOAST_FOR: Duration = Duration::from_secs(8);
const STORE_ERROR: &str = "Could not move this picture. Its current link was kept.";
const TARGET_GONE: &str = "That note is no longer available.";
const INVALID_CAPTURE: &str = "This picture cannot be linked to a note yet.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) note_id: String,
    pub(super) title: String,
    pub(super) date: String,
    pub(super) at_ms: Option<i64>,
    target_path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    Remove,
    Note(Entry),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Undo {
    capture_id: String,
    previous: Option<String>,
}

pub(super) struct Picker {
    capture_id: String,
    trigger: String,
    current_note: Option<String>,
    entries: Vec<Entry>,
    filtered: Vec<usize>,
    cursor: usize,
    pub(super) search: TextEdit,
    busy: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct Ui {
    pub(super) picker: Option<Picker>,
    pub(super) undo: Option<Undo>,
}

impl Ui {
    pub(in crate::ui) fn has_undo(&self) -> bool {
        self.undo.is_some()
    }

    pub(in crate::ui) fn clear_undo(&mut self) {
        self.undo = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Done {
        capture_id: String,
        previous: Option<String>,
        message: String,
    },
    Undone,
    Failed(String),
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
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for m in &s.meetings {
        if m.device.is_some() {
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
            target_path: Some(m.folder.clone()),
        });
    }
    for row in &s.note_catalog.rows {
        if row.id.parse::<PersonalNoteId>().is_err() {
            continue;
        }
        if Some(row.id.as_str()) == current_note || !seen.insert(row.id.clone()) {
            continue;
        }
        let at_ms = row.at.map(|d| d.timestamp_millis());
        entries.push(Entry {
            note_id: row.id.clone(),
            title: if row.title.trim().is_empty() {
                "Untitled note".to_owned()
            } else {
                row.title.clone()
            },
            date: format_date(at_ms),
            at_ms,
            target_path: None,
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

fn filter_indices(entries: &[Entry], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            q.is_empty()
                || e.title.to_lowercase().contains(&q)
                || e.date.to_lowercase().contains(&q)
        })
        .take(MAX_SHOWN)
        .map(|(i, _)| i)
        .collect()
}

fn choices(picker: &Picker) -> Vec<Choice> {
    let mut out = Vec::new();
    if picker.current_note.is_some() {
        out.push(Choice::Remove);
    }
    let indices = if picker.search.text.trim().is_empty() && !picker.filtered.is_empty() {
        picker.filtered.clone()
    } else {
        filter_indices(&picker.entries, &picker.search.text)
    };
    for idx in indices {
        if let Some(entry) = picker.entries.get(idx) {
            out.push(Choice::Note(entry.clone()));
        }
    }
    out
}

fn deleted_meeting_ids(root: &Path) -> HashSet<String> {
    let path = root.join("local/deleted-meeting-ids.json");
    let Ok(bytes) = file_reads::read(&path, file_reads::SUMMARY_MAX) else {
        return HashSet::new();
    };
    serde_json::from_slice::<HashSet<String>>(&bytes).unwrap_or_default()
}

fn target_exists(root: &Path, note_id: &str, folder: Option<&Path>) -> bool {
    if let Some(NoteRef::Meeting(raw)) = note_catalog::parse(note_id) {
        if deleted_meeting_ids(root).contains(raw) {
            return false;
        }
        return folder.is_some_and(Path::exists);
    }
    if let Ok(personal_id) = note_id.parse::<PersonalNoteId>() {
        return PersonalNotesStore::new(root.to_path_buf())
            .load(&personal_id)
            .is_ok();
    }
    false
}

fn run_move(
    root: &Path,
    capture_id: &str,
    choice: &Choice,
) -> (
    Reply,
    Option<Result<sidenote::core::note_pictures::NotePictures, String>>,
) {
    if !valid_capture_id(capture_id) {
        return (Reply::Failed(INVALID_CAPTURE.into()), None);
    }
    let store = NotePicturesStore::new(root.to_path_buf());
    let (previous, message) = match choice {
        Choice::Remove => match store.unlink(capture_id) {
            Ok(prev) => (prev, "Removed from this note.".to_owned()),
            Err(_) => return (Reply::Failed(STORE_ERROR.into()), None),
        },
        Choice::Note(entry) => {
            if !target_exists(root, &entry.note_id, entry.target_path.as_deref()) {
                return (Reply::Failed(TARGET_GONE.into()), None);
            }
            match store.link(capture_id, &entry.note_id) {
                Ok(prev) => (prev, format!("Moved to {}.", entry.title)),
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

fn sync_filter(picker: &mut Picker) {
    picker.filtered = filter_indices(&picker.entries, &picker.search.text);
    let len = choices(picker).len();
    if len == 0 {
        picker.cursor = 0;
    } else if picker.cursor >= len {
        picker.cursor = len - 1;
    }
}

pub(in crate::ui) fn meeting_menu_row(
    s: &State,
    meeting_id: &str,
    trigger: &str,
    p: Palette,
) -> Option<El> {
    let first = s.meeting_pictures(meeting_id).first().copied()?.clone();
    let trigger = trigger.to_owned();
    Some(
        crate::ui::widgets::menu_row("Move to another note", p, None, None, None)
            .key("meeting-move-picture")
            .on_press(move |s: &mut State| {
                s.more_menu = None;
                s.open_move_note_picker(&first, &trigger);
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
        let filtered = filter_indices(&entries, "");
        let mut search = TextEdit::new("");
        search.focused = true;
        self.annotations.move_note.picker = Some(Picker {
            capture_id,
            trigger: trigger.to_owned(),
            current_note,
            entries,
            filtered,
            cursor: 0,
            search,
            busy: false,
            error: None,
        });
    }

    pub(in crate::ui) fn undo_move_note(&mut self) {
        let Some(undo) = self.annotations.move_note.undo.take() else {
            return;
        };
        self.toast = None;
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = NotePicturesStore::new(root);
            let result = match undo.previous {
                Some(note_id) => store.link(&undo.capture_id, &note_id).map(|_| ()),
                None => store.unlink(&undo.capture_id).map(|_| ()),
            };
            match result {
                Ok(()) => {
                    let fresh = store.load().map_err(|_| STORE_ERROR.to_owned());
                    let _ = sender.send(Event::Annotations(Msg::NotePictures(fresh)));
                    let _ = sender.send(Event::Annotations(Msg::MoveNote(Reply::Undone)));
                }
                Err(_) => {
                    let _ = sender.send(Event::Annotations(Msg::MoveNote(Reply::Failed(
                        STORE_ERROR.into(),
                    ))));
                }
            }
            if let Some(w) = wake {
                w();
            }
        });
    }

    fn submit_move_choice(&mut self, choice: Choice) {
        let Some(picker) = self.annotations.move_note.picker.as_mut() else {
            return;
        };
        if picker.busy {
            return;
        }
        picker.busy = true;
        picker.error = None;
        let capture_id = picker.capture_id.clone();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let (reply, fresh) = run_move(&root, &capture_id, &choice);
            if let Some(fresh) = fresh {
                let _ = sender.send(Event::Annotations(Msg::NotePictures(fresh)));
            }
            let _ = sender.send(Event::Annotations(Msg::MoveNote(reply)));
            if let Some(w) = wake {
                w();
            }
        });
    }

    fn submit_selected_move(&mut self, _tx: &mut Tx) {
        let choice = self
            .annotations
            .move_note
            .picker
            .as_ref()
            .and_then(|picker| choices(picker).get(picker.cursor).cloned());
        if let Some(choice) = choice {
            self.submit_move_choice(choice);
        }
    }

    pub(super) fn apply_move_note_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Done {
                capture_id,
                previous,
                message,
            } => {
                self.annotations.move_note.picker = None;
                self.delete_ui.undo = None;
                self.memory.settle_toast_action = None;
                self.memory.bulk_toast_action = false;
                self.ask_switch_toast = None;
                self.annotations.move_note.undo = Some(Undo {
                    capture_id,
                    previous,
                });
                self.toast = Some((message, Instant::now() + TOAST_FOR));
                if self.meeting_tab == crate::ui::meeting::Tab::Steps
                    && self
                        .selected
                        .as_deref()
                        .is_some_and(|id| self.meeting_pictures(id).is_empty())
                {
                    self.meeting_tab = crate::ui::meeting::Tab::Summary;
                }
            }
            Reply::Undone => {
                if self.meeting_tab == crate::ui::meeting::Tab::Steps
                    && self
                        .selected
                        .as_deref()
                        .is_some_and(|id| self.meeting_pictures(id).is_empty())
                {
                    self.meeting_tab = crate::ui::meeting::Tab::Summary;
                }
            }
            Reply::Failed(message) => {
                if let Some(picker) = self.annotations.move_note.picker.as_mut() {
                    picker.busy = false;
                    picker.error = Some(message);
                } else {
                    self.annotations.status = message;
                }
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
            picker.cursor = picker.cursor.saturating_sub(1);
            true
        }
        Key::Down => {
            let len = choices(picker).len();
            if len > 0 {
                picker.cursor = (picker.cursor + 1).min(len - 1);
            }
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
    let all = choices(picker);
    let mut rows = Vec::with_capacity(all.len());
    for (idx, choice) in all.iter().enumerate() {
        let selected = idx == picker.cursor;
        let item = match choice {
            Choice::Remove => menu_item("Remove from this note", None, None, None, false, p)
                .key("move-note-remove")
                .label("Remove from this note")
                .role("option")
                .focus_selected(selected)
                .hover(p.chip)
                .focus_highlight(p.chip)
                .on_press(|s: &mut State| s.submit_move_choice(Choice::Remove)),
            Choice::Note(entry) => {
                let chosen = Choice::Note(entry.clone());
                let detail = (!entry.date.is_empty()).then_some(entry.date.as_str());
                let label = if entry.date.is_empty() {
                    entry.title.clone()
                } else {
                    format!("{}, {}", entry.title, entry.date)
                };
                menu_item(&entry.title, detail, None, None, false, p)
                    .key(format!("move-note-row-{}", entry.note_id))
                    .label(label)
                    .role("option")
                    .focus_selected(selected)
                    .hover(p.chip)
                    .focus_highlight(p.chip)
                    .on_press(move |s: &mut State| s.submit_move_choice(chosen.clone()))
            }
        };
        rows.push(item);
    }
    let list = if rows.is_empty() {
        roles::SMALL
            .wrap("No matching notes.", p.soft)
            .key("move-note-empty")
            .role("status")
    } else {
        col()
            .key("move-note-list")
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
fn refresh_picker_filter(s: &mut State) {
    if let Some(picker) = s.annotations.move_note.picker.as_mut() {
        sync_filter(picker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidenote::core::{
        Meeting,
        annotations::Scrawl,
        note_catalog::{NoteRow, NoteType},
        note_pictures::NotePictures,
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
            id: id.to_owned(),
            folder,
            title: title.to_owned(),
            device: peer.then(|| "peer-device".to_owned()),
            started: chrono::DateTime::from_timestamp_millis(1_700_000_000_000)
                .map(|d| d.with_timezone(&chrono::Local)),
            ..Meeting::default()
        }
    }

    fn test_state() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let s = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        (dir, s)
    }

    fn drain(s: &mut State) {
        while let Ok(ev) = s.events_rx.recv_timeout(Duration::from_millis(250)) {
            if let Event::Annotations(msg) = ev {
                s.apply_annotations(msg);
            }
        }
    }

    #[test]
    fn move_between_meetings_and_undo_restores_previous() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-1", "meeting:a").unwrap();
        s.meetings = vec![
            meeting(dir.path(), "a", "Alpha", false),
            meeting(dir.path(), "b", "Beta", false),
        ];
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-1"), "annotation-actions-button");

        let choice =
            Choice::Note(s.annotations.move_note.picker.as_ref().unwrap().entries[0].clone());
        s.submit_move_choice(choice);
        drain(&mut s);
        assert_eq!(
            store.note_of("cap-1").unwrap().as_deref(),
            Some("meeting:b")
        );
        assert!(s.annotations.move_note.picker.is_none());
        assert!(s.annotations.move_note.has_undo());

        s.undo_move_note();
        drain(&mut s);
        assert_eq!(
            store.note_of("cap-1").unwrap().as_deref(),
            Some("meeting:a")
        );
    }

    #[test]
    fn move_unlinked_and_undo_returns_to_unlinked() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        s.meetings = vec![meeting(dir.path(), "b", "Beta", false)];
        s.set_note_pictures_for_test(NotePictures::default());
        s.open_move_note_picker(&capture("cap-2"), "annotation-actions-button");

        let choice =
            Choice::Note(s.annotations.move_note.picker.as_ref().unwrap().entries[0].clone());
        s.submit_move_choice(choice);
        drain(&mut s);
        assert_eq!(
            store.note_of("cap-2").unwrap().as_deref(),
            Some("meeting:b")
        );

        s.undo_move_note();
        drain(&mut s);
        assert_eq!(store.note_of("cap-2").unwrap(), None);
    }

    #[test]
    fn remove_from_note_and_undo_restores_link() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-3", "meeting:a").unwrap();
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-3"), "annotation-actions-button");
        s.submit_move_choice(Choice::Remove);
        drain(&mut s);
        assert_eq!(store.note_of("cap-3").unwrap(), None);

        s.undo_move_note();
        drain(&mut s);
        assert_eq!(
            store.note_of("cap-3").unwrap().as_deref(),
            Some("meeting:a")
        );
    }

    #[test]
    fn target_deleted_meanwhile_and_store_failure_keep_picker_open() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-4", "meeting:a").unwrap();
        let gone = meeting(dir.path(), "gone", "Gone", false);
        s.meetings = vec![gone.clone()];
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-4"), "annotation-actions-button");
        fs::remove_dir_all(&gone.folder).unwrap();

        let choice =
            Choice::Note(s.annotations.move_note.picker.as_ref().unwrap().entries[0].clone());
        s.submit_move_choice(choice);
        drain(&mut s);
        assert_eq!(
            store.note_of("cap-4").unwrap().as_deref(),
            Some("meeting:a")
        );
        assert!(s.annotations.move_note.picker.is_some());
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

        let keep = meeting(dir.path(), "keep", "Keep", false);
        fs::write(store.path(), b"{broken").unwrap();
        let (reply, _) = run_move(
            dir.path(),
            "cap-4",
            &Choice::Note(Entry {
                note_id: "meeting:keep".to_owned(),
                title: "Keep".to_owned(),
                date: String::new(),
                at_ms: None,
                target_path: Some(keep.folder),
            }),
        );
        assert_eq!(reply, Reply::Failed(STORE_ERROR.into()));
        assert_eq!(fs::read(store.path()).unwrap().as_slice(), b"{broken");
    }

    #[test]
    fn picker_filters_out_wrong_rows_and_searches() {
        let (dir, mut s) = test_state();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        store.link("cap-5", "meeting:current").unwrap();
        s.meetings = vec![
            meeting(dir.path(), "current", "Current", false),
            meeting(dir.path(), "peer", "Peer note", true),
            meeting(dir.path(), "alpha", "Alpha planning", false),
            meeting(dir.path(), "beta", "Beta review", false),
        ];
        s.note_catalog.rows.push(NoteRow {
            id: "capture:x".to_owned(),
            note_type: NoteType::Annotation,
            title: "Should skip".to_owned(),
            at: None,
            minutes: None,
            steps: None,
            annotations: None,
        });
        s.note_catalog.rows.push(NoteRow {
            id: "personal:11111111-2222-4333-8444-555555555555".to_owned(),
            note_type: NoteType::Annotation,
            title: "Personal draft".to_owned(),
            at: None,
            minutes: None,
            steps: None,
            annotations: None,
        });
        s.set_note_pictures_for_test(store.load().unwrap());
        s.open_move_note_picker(&capture("cap-5"), "annotation-actions-button");

        let ids: Vec<&str> = s
            .annotations
            .move_note
            .picker
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.note_id.as_str())
            .collect();
        assert!(!ids.contains(&"meeting:current"));
        assert!(!ids.contains(&"meeting:peer"));
        assert!(!ids.contains(&"capture:x"));
        assert!(ids.contains(&"meeting:alpha"));
        assert!(ids.contains(&"meeting:beta"));
        assert!(ids.contains(&"personal:11111111-2222-4333-8444-555555555555"));

        s.annotations.move_note.picker.as_mut().unwrap().search = TextEdit::new("beta");
        refresh_picker_filter(&mut s);
        let picker = s.annotations.move_note.picker.as_ref().unwrap();
        assert_eq!(picker.filtered.len(), 1);
        assert_eq!(picker.entries[picker.filtered[0]].note_id, "meeting:beta");
    }

    #[test]
    fn keyboard_moves_blocks_step_arrows_and_escape_closes() {
        let (dir, mut s) = test_state();
        s.meetings = vec![
            meeting(dir.path(), "a", "Alpha", false),
            meeting(dir.path(), "b", "Beta", false),
        ];
        s.open_move_note_picker(&capture("cap-6"), "annotation-actions-button");
        assert!(
            s.annotations
                .move_note
                .picker
                .as_ref()
                .unwrap()
                .search
                .focused
        );

        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let p = crate::ui::theme::palette(false);
                let mut layer = Vec::new();
                overlay(s, &crate::ui::theme::kit(&p), p, &mut layer);
                col().children(layer)
            },
            (1280.0, 800.0),
            rune::Env::default(),
        );
        for (key, expect_cursor) in [
            (Key::Down, 1),
            (Key::Up, 0),
            (Key::Left, 0),
            (Key::Right, 0),
        ] {
            rt.update(|s, tx| {
                assert!(on_key(
                    s,
                    &KeyEvent {
                        key,
                        mods: Mods::default()
                    },
                    tx
                ));
            });
            assert_eq!(
                rt.state
                    .annotations
                    .move_note
                    .picker
                    .as_ref()
                    .unwrap()
                    .cursor,
                expect_cursor
            );
        }
        rt.update(|s, tx| {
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

    #[test]
    fn double_enter_submits_only_once_while_busy() {
        let (dir, mut s) = test_state();
        s.meetings = vec![meeting(dir.path(), "a", "Alpha", false)];
        s.open_move_note_picker(&capture("cap-7"), "annotation-actions-button");
        s.annotations.move_note.picker.as_mut().unwrap().busy = true;
        let choice =
            Choice::Note(s.annotations.move_note.picker.as_ref().unwrap().entries[0].clone());
        s.submit_move_choice(choice);
        assert!(s.events_rx.try_recv().is_err());
    }

    #[test]
    fn renders_at_phone_and_desktop_widths_in_light_and_dark() {
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let (dir, mut s) = test_state();
            s.meetings = vec![meeting(dir.path(), "a", "Alpha", false)];
            s.open_move_note_picker(&capture("cap-8"), "annotation-actions-button");
            let mut rt = rune::Runtime::new(
                s,
                move |s, _| {
                    let p = crate::ui::theme::palette(dark);
                    let mut layer = Vec::new();
                    overlay(s, &crate::ui::theme::kit(&p), p, &mut layer);
                    col().w(width).h(700.0).children(layer)
                },
                (width, 700.0),
                rune::Env::default(),
            );
            rt.frame(0.0);
            assert!(rt.presented("move-note-dialog").is_some());
            assert!(rt.presented("move-note-search").is_some());
        }
    }
}
