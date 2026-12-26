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
use sidenote::core::export::subtitles::{self, Format};
use sidenote::{
    core::{Meeting, export},
    platform,
};
use std::time::{Duration, Instant};

/// How long "Copied summary" stays on screen.
const TOAST_FOR: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub(super) enum Part {
    Notes,
    Decisions,
    Todos,
}

impl Part {
    fn text(self, m: &Meeting) -> String {
        match self {
            Self::Notes => export::notes_markdown(m),
            Self::Decisions => export::decisions_markdown(m),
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

fn transcript(m: &Meeting, original: bool) -> std::borrow::Cow<'_, Meeting> {
    let mut selected = std::borrow::Cow::Borrowed(m);
    if original && let Some(routed) = &m.routed {
        selected.to_mut().lines = routed.original_lines().into();
    }
    selected
}

fn subtitle_rows(m: &Meeting, original: bool) -> [(&'static str, Format, bool); 2] {
    let enabled = subtitles::available(m, original);
    [
        ("Export as SRT", Format::Srt, enabled),
        ("Export as VTT", Format::Vtt, enabled),
    ]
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
        self.memory.settle_toast_action = None;
        self.memory.bulk_toast_action = false;
        self.delete_ui.undo = None;
        self.annotations.move_note.undo = None;
        self.ask_switch_toast = None;
        self.toast = Some((text.into(), Instant::now() + duration));
        tx.wake_after(duration + Duration::from_millis(60));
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
            self.show_toast(format!("No {} to copy", part.name()), tx);
            return;
        }
        tx.copy(text);
        self.show_toast(format!("Copied {}", part.name()), tx);
    }

    /// Puts the whole transcript on the clipboard, as plain lines.
    pub fn copy_transcript(&mut self, id: &str, tx: &mut Tx) {
        self.more_menu = None;
        let Some(text) = self
            .meeting_by_id(id)
            .map(|m| export::transcript_text(&transcript(m, self.transcript_original)))
        else {
            return;
        };
        if text.trim().is_empty() {
            self.show_toast("No transcript to copy", tx);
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

    fn export_subtitles(&mut self, id: &str, format: Format) {
        self.more_menu = None;
        let Some(m) = self.meeting_by_id(id) else {
            return;
        };
        let meeting = m.clone();
        let original = self.transcript_original;
        let root = self.store.root.clone();
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        if !self.live_work(move || {
            let result =
                subtitles::write(&root, &transcript(&meeting, original), format).map(|written| {
                    let Some((path, skipped)) = written else {
                        return "No timed transcript to export".to_owned();
                    };
                    let _ = platform::reveal_file(&path);
                    let name = match format {
                        Format::Srt => "SRT",
                        Format::Vtt => "VTT",
                    };
                    if skipped > 0 {
                        format!("Exported as {name} · Skipped {skipped} without timestamps")
                    } else {
                        format!("Exported as {name}")
                    }
                });
            let _ = events.send(super::Event::SubtitleExported(result));
            if let Some(wake) = wake {
                wake();
            }
        }) {
            self.notice = Some("Could not start subtitle export".into());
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
            true,
            Some("Ctrl+Shift+C"),
        ));
        let menu = if scope == "meeting" {
            super::meeting::reading::menu_items(s, m, summary, p)
                .child(export("Export as Markdown", None))
                .children(
                    subtitle_rows(m, s.transcript_original)
                        .into_iter()
                        .filter(|_| !m.lines.is_empty())
                        .map(|(label, format, enabled)| {
                            let id = m.id.clone();
                            menu_row(
                                label,
                                p,
                                (!enabled).then_some("No timed transcript"),
                                None,
                                None,
                            )
                            .focusable(enabled)
                            .disabled(!enabled)
                            .layer_opacity(if enabled { 1.0 } else { 0.5 })
                            .on_press(move |s: &mut State| s.export_subtitles(&id, format))
                        }),
                )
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

#[cfg(test)]
mod subtitle_tests {
    use super::*;
    use std::fs;

    #[test]
    fn subtitle_menu_only_writes_timed_exports_outside_the_meeting() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("1800000000000-1");
        fs::create_dir(&folder).unwrap();
        let summary = folder.join("english-summary.json");
        let raw = r#"{"title":"Test"}"#;
        fs::write(&summary, raw).unwrap();
        let mut meeting = Meeting::load(&folder).unwrap();
        let mut lines = sidenote::core::parse_transcript("[00:00:02] Jo (English): Hello");
        assert_eq!(lines.len(), 1);
        lines[0].seconds = None;
        meeting.lines = lines.clone().into();
        for (_, format, enabled) in subtitle_rows(&meeting, false) {
            assert!(!enabled);
            assert_eq!(
                subtitles::write(root.path(), &meeting, format).unwrap(),
                None
            );
        }
        let exports = root.path().join("exports");
        assert!(!exports.exists());
        lines[0].seconds = Some(2);
        meeting.lines = lines.into();
        for (_, format, enabled) in subtitle_rows(&meeting, false) {
            assert!(enabled);
            let extension = match format {
                Format::Srt => "srt",
                Format::Vtt => "vtt",
            };
            let expected = exports
                .join(export::file_name(&meeting))
                .with_extension(extension);
            assert_eq!(
                subtitles::write(root.path(), &meeting, format).unwrap(),
                Some((expected, 0))
            );
        }
        for ext in ["srt", "vtt"] {
            let path = exports
                .join(export::file_name(&meeting))
                .with_extension(ext);
            assert!(fs::read_to_string(path).unwrap().contains("Jo: Hello"));
        }
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(summary).unwrap(), raw);
    }
}
