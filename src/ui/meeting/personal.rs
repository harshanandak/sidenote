use super::*;
pub(super) mod summary;
use crate::ui::{
    Event,
    kit::{
        button::{ButtonVariant::*, button},
        dialog::dialog,
        tokens::Space,
    },
};
use sidenote::core::{
    live::{NotesSnapshot, SaveNotesError, read_notes_for_edit, save_notes_if_unchanged},
    meeting_parts,
};
use std::path::PathBuf;

#[derive(Default, PartialEq)]
enum Prompt {
    #[default]
    None,
    Clear,
    Discard,
    Quit,
}

#[derive(Default)]
pub(in crate::ui) struct Editor {
    pub(super) summary: Option<summary::Draft>,
    folder: Option<PathBuf>,
    original: Option<NotesSnapshot>,
    pub(super) draft: TextEdit,
    error: Option<String>,
    reload: bool,
    pub(in crate::ui) busy: bool,
    prompt: Prompt,
}

pub enum ResultMsg {
    Loaded(std::io::Result<NotesSnapshot>),
    Saved(Result<(PathBuf, String), SaveNotesError>),
    Summary(Result<Box<core::Summary>, String>),
    Blocked,
}

pub(super) fn finished(record: Option<&meeting_parts::Meeting>) -> bool {
    record.is_none_or(|m| {
        m.phase == meeting_parts::Phase::Ended && m.parts.len() <= 1 && m.pending_start_ms.is_none()
    })
}

pub(super) fn action(s: &State, m: &Meeting, p: Palette) -> Option<El> {
    if m.device.is_some() || s.live.as_ref().is_some_and(|l| l.matches_delete_id(&m.id)) {
        return None;
    }
    s.meeting_ui.cached_saved_parts(&m.id, &m.lines);
    if !s.meeting_ui.saved_parts.borrow().as_ref()?.editable {
        return None;
    }
    let folder = m.folder.clone();
    Some(notes_button(&m.notes, p).on_press(move |s: &mut State| {
        if s.personal.folder.is_none() {
            s.personal.folder = Some(folder.clone());
            load(s);
        }
    }))
}

fn notes_button(notes: &str, p: Palette) -> El {
    let (label, margin) = if notes.is_empty() {
        ("Add notes", Space::X0)
    } else {
        ("Edit notes", Space::X12)
    };
    button(label, Neutral, p)
        .key("personal-open")
        .self_start()
        .mb(margin)
}

fn run(s: &mut State, work: impl FnOnce(PathBuf) -> ResultMsg + Send + 'static) {
    let Some(folder) = s.personal.folder.clone() else {
        return;
    };
    if s.personal.busy {
        return;
    }
    let (events, wake) = (s.events_tx.clone(), s.waker.clone());
    s.personal.prompt = Prompt::None;
    s.personal.busy = true;
    let summary = s.personal.summary.is_some();
    if !s.live_work(move || {
        let id = folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let msg = if meeting_parts::read(&core::state_dir(), id).is_ok_and(|m| {
            if summary {
                m.is_none_or(|record| record.phase == meeting_parts::Phase::Ended)
            } else {
                finished(m.as_ref())
            }
        }) {
            work(folder)
        } else {
            ResultMsg::Blocked
        };
        let _ = events.send(Event::PersonalNotes(msg));
        if let Some(wake) = wake {
            wake()
        }
    }) {
        s.personal.busy = false;
        s.personal.error = Some("Could not start the notes worker.".into());
    }
}

fn load(s: &mut State) {
    run(s, |folder| ResultMsg::Loaded(read_notes_for_edit(&folder)))
}

fn save(s: &mut State) {
    let e = &mut s.personal;
    if e.summary.is_some() {
        return summary::save(s);
    }
    let Some(original) = e.original.clone() else {
        return;
    };
    if e.draft.text.is_empty() && !original.text().is_empty() && e.prompt != Prompt::Clear {
        e.prompt = Prompt::Clear;
        return;
    }
    let text = e.draft.text.clone();
    run(s, move |folder| {
        let result = save_notes_if_unchanged(&folder, &original, &text);
        ResultMsg::Saved(result.map(|()| (folder, text)))
    })
}

pub(in crate::ui) fn finish(s: &mut State, msg: ResultMsg) {
    let e = &mut s.personal;
    e.busy = false;
    match msg {
        ResultMsg::Loaded(Ok(snapshot)) => {
            e.draft = TextEdit::new(snapshot.text());
            e.original = Some(snapshot);
            e.error = None;
            e.reload = false;
        }
        ResultMsg::Loaded(Err(err)) => {
            e.error = Some(format!("Could not open notes. {err}"));
            e.reload = true;
        }
        ResultMsg::Saved(Ok((folder, text))) => {
            *e = Editor::default();
            let notes = text.strip_prefix('\u{FEFF}').unwrap_or(&text).trim();
            let current_was_empty = s
                .current()
                .filter(|m| m.folder == folder)
                .map(|m| m.notes.is_empty());
            for meeting in &mut s.meetings {
                if meeting.folder == folder {
                    s.text_stamps.invalidate(&meeting.id);
                    meeting.notes.clear();
                    meeting.notes.push_str(notes);
                }
            }
            if let Some(was_empty) = current_was_empty {
                if notes.is_empty() && s.meeting_tab == Tab::Notes {
                    s.meeting_tab = Tab::Summary;
                } else if was_empty && !notes.is_empty() && s.meeting_tab == Tab::Summary {
                    s.set_meeting_tab(Tab::Notes);
                }
            }
            s.request_refresh();
        }
        ResultMsg::Saved(Err(err)) => {
            e.reload = matches!(err, SaveNotesError::Stale { .. });
            e.error = Some(err.to_string());
        }
        ResultMsg::Summary(Ok(summary)) => {
            if let Some(m) = s
                .meetings
                .iter_mut()
                .find(|m| Some(&m.folder) == e.folder.as_ref())
            {
                s.text_stamps.invalidate(&m.id);
                m.summary = *summary;
            }
            *e = Editor::default();
            s.request_refresh();
        }
        ResultMsg::Summary(Err(error)) => e.error = Some(error),
        ResultMsg::Blocked => e.error = Some("This meeting is unavailable for editing.".into()),
    }
}

impl Editor {
    pub(in crate::ui) fn dirty(&self) -> bool {
        self.summary.as_ref().is_some_and(summary::Draft::dirty)
            || self
                .original
                .as_ref()
                .is_some_and(|v| v.text() != self.draft.text)
    }

    pub(in crate::ui) fn allow_quit(&mut self) -> bool {
        if !self.dirty() {
            return true;
        }
        if !self.busy {
            self.prompt = Prompt::Quit;
        }
        false
    }

    pub(in crate::ui) fn asking_to_quit(&self) -> bool {
        self.prompt == Prompt::Quit
    }

    #[cfg(test)]
    pub(in crate::ui) fn unsaved_for_test(folder: PathBuf, text: &str) -> Self {
        Self {
            original: Some(read_notes_for_edit(&folder).unwrap()),
            folder: Some(folder),
            draft: TextEdit::new(text),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(in crate::ui) fn draft_for_test(&self) -> &str {
        &self.draft.text
    }
}

fn discard(s: &mut State, tx: &mut rune::Tx) {
    let quit = s.personal.asking_to_quit();
    s.personal = Editor::default();
    if quit {
        s.resume_after_draft(tx);
    }
}

fn close(s: &mut State) {
    let e = &mut s.personal;
    if e.busy {
        return;
    }
    if e.prompt != Prompt::None {
        if e.asking_to_quit() {
            s.tasks.closing = None;
        }
        e.prompt = Prompt::None
    } else if e.dirty() {
        e.prompt = Prompt::Discard
    } else {
        *e = Editor::default()
    }
}

pub(in crate::ui) fn overlay(s: &State, p: Palette, layer: &mut Vec<El>) {
    let e = &s.personal;
    if e.folder.is_none() {
        return;
    }
    let title = e
        .summary
        .as_ref()
        .map_or("Your notes", summary::Draft::title);
    let mut items = vec![roles::READ.wrap(title, p.ink)];
    if let Some(draft) = &e.summary
        && e.prompt == Prompt::None
    {
        items.push(draft.form(e.busy || s.updates.applying, p));
    }
    if e.busy {
        items.push(roles::READ.wrap("Workingâ€¦", p.soft));
    } else if e.prompt != Prompt::None {
        let clear = e.prompt == Prompt::Clear;
        items.push(roles::READ.wrap(
            if clear {
                "Clear your saved notes?"
            } else {
                "Discard unsaved changes?"
            },
            p.ink,
        ));
        items.push(
            row()
                .gap(Space::X8)
                .child(
                    button("Keep editing", Ghost, p)
                        .key("personal-keep")
                        .on_press(close),
                )
                .child(if clear {
                    button("Clear notes", Primary, p)
                        .key("personal-clear")
                        .on_press(save)
                } else {
                    button("Discard", Primary, p)
                        .key("personal-discard")
                        .on_press(discard)
                }),
        );
    } else {
        if e.original.is_some() {
            items.push(
                col()
                    .key("personal-scroll")
                    .h(roles::READ.lh * 10.)
                    .scroll(rune::ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(
                        rune::text_input(&e.draft, roles::READ.style())
                            .key("personal-input")
                            .label("Your notes")
                            .w_full()
                            .min_h(roles::READ.lh * 10. - Space::X10)
                            .color(p.body)
                            .on_edit(|s: &mut State| &mut s.personal.draft)
                            .read_only(s.updates.applying)
                            .on_submit(|s: &mut State, _| s.personal.draft.insert("\n")),
                    ),
            );
        }
        if let Some(error) = &e.error {
            items.push(roles::READ.wrap(error.clone(), p.warn));
        }
        let mut actions = row().gap(Space::X8).child(
            button("Cancel", Ghost, p)
                .key("personal-cancel")
                .on_press(close),
        );
        if e.reload {
            actions = actions.child(
                button("Reload", Ghost, p)
                    .key("personal-reload")
                    .on_press(load),
            );
        }
        if e.original.is_some() || e.summary.is_some() {
            let label = if e.summary.as_ref().is_some_and(|d| d.revert) {
                "Revert to original"
            } else {
                "Save"
            };
            actions = actions.child(
                button(label, Primary, p)
                    .key("personal-save")
                    .on_press(save),
            );
        }
        items.push(actions);
    }
    let trigger = e
        .summary
        .as_ref()
        .map(|draft| format!("more-meeting-{}-button", draft.id));
    dialog(
        (
            "personal-dialog",
            title,
            trigger.as_deref().unwrap_or("personal-open"),
        ),
        items,
        close,
        p,
        layer,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, text::TextSystem};

    #[test]
    fn personal_notes_target_fits_its_label_at_the_start_of_the_column() {
        fn view(notes: &&'static str, _: &mut Cx<&'static str>) -> El {
            col()
                .w_full()
                .px(Space::X16)
                .gap(Space::X0)
                .child(notes_button(notes, theme::palette(false)))
                .child(col().key("notes-body").w_full().h(20.0))
        }

        let p = theme::palette(false);
        for width in [640.0, 320.0] {
            for (notes, label, gap) in [
                ("Existing note", "Edit notes", Space::X12),
                ("", "Add notes", Space::X0),
            ] {
                let mut rt = Runtime::with_text(
                    notes,
                    view,
                    (width, 100.0),
                    Env::default(),
                    TextSystem::new(theme::fonts(), (theme::SANS, "Inter")),
                );
                rt.frame(0.0);
                let elements = rt.elements();
                let keyed = |key: &str| {
                    elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                };
                let target = keyed("personal-open");
                let body = keyed("notes-body").rect;
                let text = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(label))
                    .unwrap();
                assert_eq!(target.label.as_deref(), Some(label));
                assert_eq!(target.rect[0], body[0]);
                assert!(target.rect[2] < body[2]);
                assert!((target.rect[2] - text.rect[2] - 2.0 * Space::X12).abs() <= 1.0);
                assert_eq!(target.fill, p.card);
                assert_eq!(target.border_color, Some(p.button_border));
                let trailing = body[1] - target.rect[1] - target.rect[3];
                assert!(
                    (trailing - gap).abs() <= 1.0,
                    "{label} at width {width} has {trailing} px of trailing margin, expected {gap}"
                );
            }
        }
    }
}
