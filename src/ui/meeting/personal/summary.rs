use super::*;
use crate::ui::kit::dialog::field_frame;
use crate::ui::kit::line_input::{LineInput, starts_new_line};
use crate::ui::widgets::menu_row;
use serde_json::Value;
use sidenote::core::summary_edits::{Field, Line, PARAGRAPH, STALE, Save, Store, SummaryVersion};

struct Entry {
    field: Field,
    label: String,
    expected: Line,
    inputs: Vec<TextEdit>,
    originals: Vec<String>,
}

pub(in crate::ui::meeting) struct Draft {
    pub(super) id: String,
    generated: Value,
    selected: Value,
    entries: Vec<Entry>,
    pub(super) revert: bool,
}

fn available(s: &State, m: &Meeting) -> bool {
    use sidenote::core::notes::JobState;
    m.has_summary()
        && !s.live.as_ref().is_some_and(|l| l.matches_delete_id(&m.id))
        && s.ai_notes.pending.is_none()
        && !s
            .ai_notes
            .jobs
            .get(&m.id)
            .is_some_and(|j| matches!(j.state, JobState::Queued | JobState::Running))
}

pub(in crate::ui::meeting) fn actions(s: &State, m: &Meeting, p: Palette) -> Vec<El> {
    if !available(s, m) {
        return vec![];
    }
    let mut rows = vec![];
    if !m.summary.context.is_empty() || !m.summary.topics.is_empty() || !m.summary.verify.is_empty()
    {
        rows.push(
            menu_row("Edit summary", p, None, None, None)
                .key("summary-edit")
                .on_press(|s: &mut State| open(s, false)),
        );
    }
    if m.summary.edited_raw.is_some() {
        rows.push(
            menu_row("Revert to original", p, None, None, None)
                .key("summary-revert")
                .on_press(|s: &mut State| open(s, true)),
        );
    }
    rows
}

fn open(s: &mut State, revert: bool) {
    s.more_menu = None;
    let Some(m) = s.current().filter(|m| available(s, m)) else {
        return;
    };
    let (Ok(generated), Ok(selected)) = (
        serde_json::from_str(&m.summary_raw),
        serde_json::from_str(m.selected_summary_raw()),
    ) else {
        return;
    };
    let mut entries = Vec::new();
    let mut add = |field: Field, label: String| {
        let (Some(base), Some(text)) = (field.read(&generated), field.read(&selected)) else {
            return;
        };
        if revert && base == text {
            return;
        }
        let originals = if field == Field::Context {
            m.summary.context.clone()
        } else {
            vec![text.clone()]
        };
        entries.push(Entry {
            field,
            label,
            expected: Line { base, text },
            inputs: originals.iter().map(TextEdit::new).collect(),
            originals,
        });
    };
    if revert {
        add(Field::Title, "Title".into());
    }
    add(Field::Context, "Context".into());
    for (t, topic) in m.summary.topics.iter().enumerate() {
        add(Field::Heading(t), format!("Topic {}", t + 1));
        for (i, point) in topic.points.iter().enumerate() {
            if revert || point.kind != "decided" {
                add(
                    Field::Point(t, i),
                    format!("Topic {}, point {}", t + 1, i + 1),
                );
            }
        }
    }
    for i in 0..m.summary.verify.len() {
        add(Field::Verify(i), format!("Check {}", i + 1));
    }
    if entries.is_empty() {
        return;
    }
    s.personal = Editor {
        folder: Some(m.folder.clone()),
        summary: Some(Draft {
            id: m.id.clone(),
            generated,
            selected,
            entries,
            revert,
        }),
        ..Editor::default()
    };
}

impl Draft {
    pub(super) fn dirty(&self) -> bool {
        self.entries.iter().any(|e| {
            e.inputs
                .iter()
                .zip(&e.originals)
                .any(|(input, original)| input.text != *original)
        })
    }

    pub(super) fn title(&self) -> &'static str {
        if self.revert {
            "Revert to original"
        } else {
            "Edit summary"
        }
    }

    pub(super) fn form(&self, locked: bool, p: Palette) -> El {
        if self.revert {
            return roles::READ.wrap("Replace your edits with the original AI summary?", p.body);
        }
        let mut form = col()
            .key("summary-edit-scroll")
            .w_full()
            .h(roles::READ.lh * 12.)
            .gap(Space::X8)
            .pr(Space::X16)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            });
        for (i, entry) in self.entries.iter().enumerate() {
            for (j, input) in entry.inputs.iter().enumerate() {
                let label = if entry.inputs.len() > 1 {
                    format!("{} {}", entry.label, j + 1)
                } else {
                    entry.label.clone()
                };
                form = form
                    .child(roles::READ.wrap(label.clone(), p.soft))
                    .child(field_frame(
                        col().w_full().padding(Space::X8).child(
                            rune::text_input(input, roles::READ.style())
                                .key(format!("summary-input-{}-{j}", entry.field.id()))
                                .label(label)
                                .w_full()
                                .min_h(roles::READ.lh)
                                .color(p.body)
                                .on_line_edit(move |s: &mut State| {
                                    &mut s.personal.summary.as_mut().unwrap().entries[i].inputs[j]
                                })
                                .on_key_preview(
                                    |_: &mut State, ev: &rune::KeyEvent, _: &mut rune::Tx| {
                                        starts_new_line(ev)
                                    },
                                )
                                .read_only(locked),
                        ),
                        input,
                        p,
                    ));
            }
        }
        crate::ui::kit::dialog::scroll_fields(form, p)
    }

    #[cfg(test)]
    pub(in crate::ui::meeting) fn first(&mut self) -> &mut TextEdit {
        &mut self.entries[0].inputs[0]
    }
}

pub(super) fn save(s: &mut State) {
    let e = &mut s.personal;
    let Some(d) = &e.summary else { return };
    let mut saves = vec![];
    let mut reviewed = vec![];
    for entry in &d.entries {
        if d.revert {
            reviewed.push((entry.field, entry.expected.clone()));
            continue;
        }
        let text = entry
            .inputs
            .iter()
            .map(|v| v.text.as_str())
            .collect::<Vec<_>>()
            .join(PARAGRAPH);
        if entry
            .inputs
            .iter()
            .zip(&entry.originals)
            .any(|(v, old)| v.text != *old && v.text.trim().is_empty())
        {
            e.error = Some("Summary fields cannot be empty.".into());
            return;
        }
        if text != entry.expected.text {
            saves.push(Save {
                field: entry.field,
                expected: entry.expected.clone(),
                text,
            });
        }
    }
    if saves.is_empty() && reviewed.is_empty() {
        *e = Editor::default();
        return;
    }
    let (id, generated, selected) = (d.id.clone(), d.generated.clone(), d.selected.clone());
    run(s, move |folder| {
        let root = core::state_dir();
        let store = Store::new(&root, &folder, &id);
        let write = || -> std::io::Result<Box<core::Summary>> {
            if store.generated()? != generated || store.effective(&generated)?.value != selected {
                return Err(std::io::Error::other(STALE));
            }
            if reviewed.is_empty() {
                store.save_many(&saves)?;
            } else {
                store.revert_to_original(&reviewed)?;
            }
            let effective = store.effective(&generated)?;
            let raw = (effective.version == SummaryVersion::UserEdited)
                .then(|| effective.value.to_string().into());
            let mut summary: core::Summary = serde_json::from_value(effective.value)?;
            summary.edited_raw = raw;
            summary.people.retain(|name| !core::is_number_label(name));
            Ok(Box::new(summary))
        };
        ResultMsg::Summary(write().map_err(|err| {
            if err.to_string() == STALE {
                "The notes changed. Your changes are still here.".into()
            } else {
                format!("Could not save the summary. {err}")
            }
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_context_paragraphs_saved_from_their_boxes_reopen_as_two() {
        let boxes = [
            TextEdit::new("First paragraph."),
            TextEdit::new("Second paragraph."),
        ];
        let text = boxes
            .iter()
            .map(|v| v.text.as_str())
            .collect::<Vec<_>>()
            .join(PARAGRAPH);
        let reopened: Vec<&str> = text.split(PARAGRAPH).collect();
        assert_eq!(reopened, ["First paragraph.", "Second paragraph."]);
    }
}
