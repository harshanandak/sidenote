//! The "..." menu on a meeting page and on a Home row: copy the notes, the decisions or the
//! to-dos, open the meeting's folder, or export the meeting as Markdown.
//!
//! Copying uses the window's own clipboard request (`Tx::copy`). The folder opens through
//! File Explorer with the path as one argument, and an export is written into the app's
//! `exports` folder, never into a meeting folder, so a meeting from another device is only read.
use super::{
    State,
    theme::Palette,
    widgets::{menu_row, menu_separator, menu_surface, menu_trigger},
};
use rune::{Align, El, Side, Tx, col};
use rune_kit::Kit;
use sidenote::{
    core::{Meeting, export},
    platform,
};
use std::time::{Duration, Instant};

/// How long "Copied summary" stays on screen.
pub(super) const TOAST_FOR: Duration = Duration::from_secs(2);

/// What a toast reports, which decides whether it carries the tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    /// The action finished: the tick.
    Done,
    /// A refusal, a failure or a warning: no mark.
    Problem,
}

#[derive(Clone, Copy)]
pub(super) enum Part {
    Notes,
    Decisions,
    Todos,
}

/// The Markdown heading, facts and edit notice can all exist without a summary body.
fn has_summary_body(m: &Meeting) -> bool {
    let s = &m.summary;
    s.context
        .iter()
        .chain(&s.verify)
        .any(|v| !v.trim().is_empty())
        || s.todo.iter().any(|t| !t.task.trim().is_empty())
        || s.to_settle.iter().any(|q| !q.question.trim().is_empty())
        || s.topics.iter().any(|topic| {
            !topic.title.trim().is_empty() || topic.points.iter().any(|p| !p.text.trim().is_empty())
        })
}

impl Part {
    fn text(self, m: &Meeting) -> String {
        match self {
            Self::Notes if !has_summary_body(m) => String::new(),
            Self::Notes => export::notes_markdown(m),
            Self::Decisions => {
                let mut decisions = export::decisions_markdown(m);
                if m.summary.edited_raw.is_some() && !decisions.is_empty() {
                    decisions.insert_str(0, "Summary edited by you\n\n");
                }
                decisions
            }
            Self::Todos => export::todos_markdown(m),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Notes => "summary",
            Self::Decisions => "decisions",
            Self::Todos => "tasks",
        }
    }
}

impl State {
    /// A short confirmation near the top of the window. `poll` takes it down after two seconds.
    pub fn show_toast(&mut self, text: impl Into<String>, tx: &mut Tx) {
        self.show_toast_for(text, TOAST_FOR, tx);
    }

    pub(super) fn show_toast_for(
        &mut self,
        text: impl Into<String>,
        duration: Duration,
        tx: &mut Tx,
    ) {
        self.show_toast_as(ToastKind::Done, text, duration, tx);
    }

    /// Shows a toast of either kind, for callers whose message may be a refusal or a failure.
    pub(super) fn show_toast_as(
        &mut self,
        kind: ToastKind,
        text: impl Into<String>,
        duration: Duration,
        tx: &mut Tx,
    ) {
        self.memory.settle_toast_action = None;
        self.memory.bulk_toast_action = false;
        self.delete_ui.undo = None;
        self.annotations.move_note.undo = None;
        self.ask_switch_toast = None;
        self.toast = Some((text.into(), Instant::now() + duration));
        self.toast_problem = match kind {
            ToastKind::Done => None,
            ToastKind::Problem => self.toast.clone(),
        };
        tx.wake_after(duration + Duration::from_millis(60));
    }

    /// The kind of the toast on screen. A problem counts only while its own toast is still the
    /// one in `toast`, so a toast written there directly is never taken for a refusal.
    pub(super) fn toast_kind(&self) -> ToastKind {
        if self.toast.is_some() && self.toast == self.toast_problem {
            ToastKind::Problem
        } else {
            ToastKind::Done
        }
    }

    /// Drops a toast that has run out. True when it did, so the window draws again.
    pub fn expire_toast(&mut self) -> bool {
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, end)| Instant::now() >= *end)
        {
            self.toast = None;
            self.delete_ui.undo = None;
            self.memory.settle_toast_action = None;
            self.memory.bulk_toast_action = false;
            self.annotations.move_note.undo = None;
            self.ask_switch_toast = None;
            return true;
        }
        false
    }

    /// True when no toast is on screen, so a waiting toast may take the slot.
    pub(in crate::ui) fn toast_slot_free(&self) -> bool {
        self.toast.is_none()
            && self.delete_ui.undo.is_none()
            && self.memory.settle_toast_action.is_none()
            && self.annotations.move_note.undo.is_none()
            && !self.memory.bulk_toast_action
    }

    fn meeting_by_id(&self, id: &str) -> Option<&Meeting> {
        self.meetings.iter().find(|m| m.id == id)
    }

    /// Puts one part of a meeting on the clipboard as Markdown.
    pub(super) fn copy_part_of(&mut self, id: &str, part: Part, tx: &mut Tx) {
        self.more_menu = None;
        let Some(text) = self.meeting_by_id(id).map(|m| part.text(m)) else {
            return;
        };
        if text.trim().is_empty() {
            self.show_toast_as(
                ToastKind::Problem,
                format!("No {} to copy", part.name()),
                TOAST_FOR,
                tx,
            );
            return;
        }
        tx.copy(text);
        self.show_toast(format!("Copied {}", part.name()), tx);
    }

    /// Puts the whole transcript on the clipboard, as plain lines.
    pub fn copy_transcript(&mut self, id: &str, tx: &mut Tx) {
        self.more_menu = None;
        let Some(text) = self.meeting_by_id(id).map(|meeting| {
            if self.transcript_original
                && let Some(routed) = &meeting.routed
            {
                let mut original = meeting.clone();
                original.lines = routed.original_lines().into();
                return export::transcript_text(&original);
            }
            export::transcript_text(meeting)
        }) else {
            return;
        };
        if text.trim().is_empty() {
            self.show_toast_as(ToastKind::Problem, "No transcript to copy", TOAST_FOR, tx);
            return;
        }
        tx.copy(text);
        self.show_toast("Copied the transcript", tx);
    }

    /// Opens the folder that holds the meeting's files.
    pub fn open_meeting_folder(&mut self, id: &str) {
        self.more_menu = None;
        let Some(folder) = self.meeting_by_id(id).map(|m| m.folder.clone()) else {
            return;
        };
        if let Err(error) = platform::open_folder(&folder) {
            self.notice = Some(format!("Could not open the meeting folder: {error}"));
        }
    }

    /// Writes this meeting, and only this one, as a Markdown file in the app's `exports`
    /// folder, then shows the file in File Explorer.
    pub fn export_meeting(&mut self, id: &str, tx: &mut Tx) {
        self.more_menu = None;
        let dir = self.store.root.join("exports");
        let Some(result) = self.meeting_by_id(id).map(|m| export::export_to(&dir, m)) else {
            return;
        };
        match result {
            Ok(path) => {
                // Showing the file is a courtesy; the export already worked without it.
                let _ = platform::reveal_file(&path);
                self.show_toast("Exported as Markdown", tx);
            }
            Err(error) => {
                self.notice = Some(format!("Could not export this meeting: {error}"));
            }
        }
    }
}

pub(super) fn trigger(
    m: &Meeting,
    key: &str,
    trigger_key: &str,
    is_meeting: bool,
    open: bool,
    p: Palette,
) -> El {
    let toggle = key.to_owned();
    let trigger = super::widgets::icon_button(
        &super::icons::MORE,
        "More actions",
        trigger_key,
        super::widgets::ButtonRole::Ghost,
        p,
    );
    let trigger = if is_meeting {
        trigger.size(28.0, 28.0).px(6.0)
    } else {
        trigger
    };
    let meeting_id = m.id.clone();
    menu_trigger(trigger, open, p, move |s| {
        let same = s.more_menu.as_deref() == Some(toggle.as_str());
        if !same && is_meeting {
            s.meeting_ui
                .refresh_summary_template(&s.store.root, &meeting_id);
        }
        s.more_menu = (!same).then(|| toggle.clone());
    })
}

/// The "..." button and its menu for one meeting. `scope` tells the meeting page's button from
/// each Home row's, so every menu has its own key.
pub fn menu(s: &State, k: &Kit, m: &Meeting, scope: &str, p: Palette, layer: &mut Vec<El>) -> El {
    let key = format!("more-{scope}-{}", m.id);
    let open = s.more_menu.as_deref() == Some(key.as_str());
    let trigger_key = format!("{key}-button");
    let trigger = trigger(m, &key, &trigger_key, scope == "meeting", open, p);
    if open {
        let copy = |label: &str, part: Part, enabled: bool, shortcut: Option<&str>| {
            let id = m.id.clone();
            let detail = (!enabled).then_some("None in this meeting");
            menu_row(label, p, detail, None, shortcut)
                .focusable(enabled)
                .disabled(!enabled)
                .layer_opacity(if enabled { 1.0 } else { 0.5 })
                .on_press(move |s: &mut State, tx: &mut rune::Tx| s.copy_part_of(&id, part, tx))
        };
        let folder_id = m.id.clone();
        let export_id = m.id.clone();
        let folder = menu_row("Open meeting folder", p, None, None, None)
            .on_press(move |s: &mut State| s.open_meeting_folder(&folder_id));
        let export = |label: &str, detail: Option<&str>| {
            menu_row(label, p, detail, None, None)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| s.export_meeting(&export_id, tx))
        };
        let summary = col().child(copy(
            "Copy summary",
            Part::Notes,
            has_summary_body(m),
            Some("Ctrl+Shift+C"),
        ));
        let menu = if scope == "meeting" {
            super::meeting::reading::menu_items(s, m, summary, p)
                .child(export("Export as Markdown", None))
                .child(folder)
                .child(menu_separator(p))
                .child(super::meeting_delete::saved_menu_row(
                    s,
                    &m.id,
                    &trigger_key,
                    p,
                ))
        } else {
            summary
                .child(copy(
                    "Copy decisions",
                    Part::Decisions,
                    m.points().any(|point| point.kind == "decided"),
                    None,
                ))
                .child(copy(
                    "Copy tasks",
                    Part::Todos,
                    !m.summary.todo.is_empty(),
                    None,
                ))
                .child(menu_separator(p))
                .child(folder)
                .child(export(
                    "Export this meeting (Markdown)",
                    Some("Summary and your notes, no transcript"),
                ))
                .children(s.delete_available().then(|| menu_separator(p)))
                .children(
                    s.delete_available()
                        .then(|| super::meeting_delete::menu_row(&m.id, &trigger_key, p)),
                )
        };
        menu_surface(
            k,
            p,
            layer,
            menu,
            (&key, &trigger_key, Side::Bottom, Align::End, 240.0),
            |s| s.more_menu = None,
        );
    }
    trigger
}

pub(super) fn live_delete_menu(
    s: &State,
    k: &Kit,
    id: &str,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    let key = format!("more-live-{id}");
    let trigger_key = format!("{key}-button");
    let open = s.more_menu.as_deref() == Some(key.as_str());
    if open {
        menu_surface(
            k,
            p,
            layer,
            col().child(super::meeting_delete::menu_row(id, &trigger_key, p)),
            (&key, &trigger_key, Side::Bottom, Align::End, 240.0),
            |s| s.more_menu = None,
        );
    }
    let button = super::widgets::icon_button(
        &super::icons::MORE,
        "More actions",
        &trigger_key,
        super::widgets::ButtonRole::Ghost,
        p,
    );
    menu_trigger(button, open, p, move |s| {
        let same = s.more_menu.as_deref() == Some(key.as_str());
        s.more_menu = (!same).then(|| key.clone());
    })
}

#[test]
fn summary_and_decision_copy_follow_saved_points() {
    use sidenote::core::{
        scan_catalog,
        summary_edits::{Field, Store},
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let local = root.join("meetings");
    let folder = local.join("100-200");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("english-summary.json"),
        br#"{"topics":[{"points":[{"type":"decided","text":"Northwind"}]}]}"#,
    )
    .unwrap();
    let copy = || {
        let (meetings, warnings) = scan_catalog(root, &local, &root.join("peers"));
        assert!(warnings.is_empty(), "{warnings:?}");
        [Part::Notes, Part::Decisions].map(|part| part.text(&meetings[0]))
    };
    let original = copy();
    for text in &original {
        assert!(text.contains("Northwind"));
        assert!(!text.contains("Summary edited by you"));
    }
    let store = Store::new(root, &folder, "100-200");
    let field = Field::Point(0, 0);
    store
        .save(field, &store.current(field).unwrap(), "Contoso")
        .unwrap();
    for text in copy() {
        assert!(text.contains("Contoso"));
        assert!(!text.contains("Northwind"));
        assert!(text.contains("Summary edited by you"));
    }
    store
        .revert_to_original(&[(field, store.current(field).unwrap())])
        .unwrap();
    assert_eq!(copy(), original);
}
