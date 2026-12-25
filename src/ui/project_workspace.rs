//! Project detail workspace: Overview, Meetings, Tasks, Decisions, context editing and meeting linking (Slice 4b).
use super::{
    State, cards, edit_worker, icons,
    kit::{
        Kit,
        button::{ButtonVariant, button},
        chip::{ChipVariant, chip},
        dialog::dialog_field,
        empty_state::empty_state,
        tabs::{tab, tabs_row},
        tokens::{Radius, Space, corner, row_height},
    },
    projects_page::{ProjectEntry, project_dot_color, project_entries},
    roles,
    tasks::View as TasksView,
    theme::{self, Palette},
    widgets::{dot, pressable, screen_header, wide_page_shell},
};
use rune::{El, TextEdit, Tx, col, row, text};
use sidenote::core::{self, Meeting, TaskItem};
use std::collections::BTreeSet;

const DESCRIPTION_MAX: usize = 4 * 1024;
const INSTRUCTIONS_MAX: usize = 32 * 1024;
const LINK_PAGE_STEP: usize = 12;

/// Active tab inside the Project detail workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectTab {
    #[default]
    Overview,
    Meetings,
    Tasks,
    Decisions,
}

/// Session state for the Project detail workspace.
#[derive(Default)]
pub struct ProjectWorkspaceUi {
    pub tab: ProjectTab,
    pub editing_context: bool,
    pub next_save_id: u64,
    pub pending_save_id: Option<u64>,
    pub submitted_draft: Option<(String, String)>,
    pub save_error: Option<String>,
    pub action_error: Option<String>,
    pub editing_project_id: Option<String>,
    pub description_input: TextEdit,
    pub instructions_input: TextEdit,
    pub linking_meeting: bool,
    pub link_filter: TextEdit,
    pub link_limit: usize,
    pub show_all_pictures: bool,
}

impl ProjectWorkspaceUi {
    pub(super) fn context_save_finished(&mut self, id: u64, result: Result<(), String>) {
        if self.pending_save_id != Some(id) {
            return;
        }
        self.pending_save_id = None;
        let submitted = self.submitted_draft.take();
        match result {
            Ok(()) => {
                self.save_error = None;
                let unchanged = submitted.is_some_and(|(desc, instr)| {
                    self.description_input.text.trim() == desc
                        && self.instructions_input.text.trim() == instr
                });
                if unchanged {
                    self.editing_context = false;
                    self.editing_project_id = None;
                }
            }
            Err(error) => {
                self.save_error = Some(error);
            }
        }
    }
}

impl State {
    pub fn start_edit_project_context(&mut self, project_id: &str) {
        if !self.config.features.projects {
            return;
        }
        let latest = self.tasks.projects.area_catalog().ok();
        let catalog = latest.as_ref().unwrap_or(&self.areas.catalog);
        let meta = catalog.project_meta.get(project_id);
        let desc = meta
            .and_then(|m| m.core.as_ref())
            .map(|c| c.data.description.clone())
            .unwrap_or_default();
        let instr = meta
            .and_then(|m| m.instructions.as_ref())
            .map(|i| i.data.instructions.clone())
            .unwrap_or_default();
        let mut desc_edit = TextEdit::new(&desc);
        desc_edit.focused = true;
        self.project_workspace.editing_context = true;
        self.project_workspace.pending_save_id = None;
        self.project_workspace.submitted_draft = None;
        self.project_workspace.save_error = None;
        self.project_workspace.editing_project_id = Some(project_id.to_string());
        self.project_workspace.description_input = desc_edit;
        self.project_workspace.instructions_input = TextEdit::new(&instr);
    }

    pub fn cancel_edit_project_context(&mut self) {
        self.project_workspace.editing_context = false;
        self.project_workspace.pending_save_id = None;
        self.project_workspace.submitted_draft = None;
        self.project_workspace.save_error = None;
        self.project_workspace.editing_project_id = None;
    }

    pub fn save_project_context(&mut self) {
        if !self.config.features.projects || self.project_workspace.pending_save_id.is_some() {
            return;
        }
        let Some(project_id) = self
            .project_workspace
            .editing_project_id
            .clone()
            .or_else(|| self.hub.project_id.clone())
        else {
            return;
        };
        let description = self
            .project_workspace
            .description_input
            .text
            .trim()
            .to_string();
        let instructions = self
            .project_workspace
            .instructions_input
            .text
            .trim()
            .to_string();
        if description.len() > DESCRIPTION_MAX {
            self.project_workspace.save_error =
                Some("Project descriptions are limited to 4 KiB.".into());
            return;
        }
        if instructions.len() > INSTRUCTIONS_MAX {
            self.project_workspace.save_error =
                Some("Project instructions are limited to 32 KiB.".into());
            return;
        }
        let store = self.tasks.store.clone();
        self.project_workspace.next_save_id = self.project_workspace.next_save_id.wrapping_add(1);
        let save_id = self.project_workspace.next_save_id;
        self.project_workspace.pending_save_id = Some(save_id);
        self.project_workspace.submitted_draft = Some((description.clone(), instructions.clone()));
        self.project_workspace.save_error = None;
        self.publish_edit(edit_worker::Job::ProjectContext {
            id: save_id,
            store,
            run: Box::new(move |ts| {
                let _ = ts.update_project_core(&project_id, |core| {
                    core.description = description;
                })?;
                ts.update_project_instructions(&project_id, |meta| {
                    meta.instructions = instructions;
                })
            }),
        });
    }
}

fn follow_project_redirects<'a>(s: &'a State, id: &'a str) -> &'a str {
    let mut cur = id;
    let mut seen = BTreeSet::new();
    while seen.insert(cur) {
        let Some(next) = s.areas.catalog.redirects.get(cur) else {
            break;
        };
        cur = next.as_str();
    }
    cur
}

pub(super) fn current_id(s: &State) -> Option<String> {
    resolve_entry(s).map(|entry| entry.id)
}

pub(super) fn open_meeting(s: &mut State, id: &str, tx: &mut Tx) {
    let project = current_id(s);
    let tab = s.project_workspace.tab;
    s.select(id, tx);
    if let Some(id) = project {
        s.remember_meeting_origin(super::MeetingOrigin::Project { id, tab }, tx);
    }
}

fn resolve_entry(s: &State) -> Option<ProjectEntry> {
    let entries = project_entries(s);
    match s.hub.project_id.as_deref() {
        Some(raw) => {
            let resolved = follow_project_redirects(s, raw);
            entries
                .into_iter()
                .find(|e| e.id == resolved || e.name.eq_ignore_ascii_case(raw))
        }
        None => entries.into_iter().next(),
    }
}

fn project_meetings<'a>(s: &'a State, entry: &ProjectEntry) -> Vec<&'a Meeting> {
    s.meetings
        .iter()
        .filter(|m| {
            s.nav
                .meeting_project
                .get(&m.id)
                .is_some_and(|n| n.eq_ignore_ascii_case(&entry.name))
                || s.areas
                    .activity
                    .meetings
                    .get(&m.id)
                    .and_then(|t| t.project_id.as_deref())
                    == Some(entry.id.as_str())
        })
        .collect()
}

fn project_tasks<'a>(s: &'a State, entry: &ProjectEntry) -> Vec<&'a TaskItem> {
    s.tasks
        .all
        .iter()
        .filter(|t| t.project.eq_ignore_ascii_case(&entry.name))
        .collect()
}

fn project_pictures_section(
    s: &State,
    entry: &ProjectEntry,
    tasks: &[&TaskItem],
    p: Palette,
) -> Option<El> {
    let mut picture_refs = Vec::new();
    for task in tasks {
        if let Some(reference) = s.task_picture_ref(task) {
            picture_refs.push(reference);
        }
    }
    if s.config.features.annotations {
        let mut memories: Vec<_> = s
            .memory
            .records
            .iter()
            .filter(|r| {
                r.status == core::memory::RecordStatus::Active
                    && r.project
                        .as_deref()
                        .is_some_and(|proj| proj.eq_ignore_ascii_case(&entry.name))
            })
            .collect();
        memories.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        for record in memories {
            for src in &record.sources {
                if let Some(reference) = src.annotation_ref() {
                    picture_refs.push(reference);
                }
            }
        }
    }
    let picture_refs = State::unique_picture_refs(picture_refs);
    if picture_refs.is_empty() {
        return None;
    }
    let total = picture_refs.len();
    let limit = if s.project_workspace.show_all_pictures {
        total
    } else {
        3
    };
    let rows = picture_refs
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(i, reference)| s.picture_link_row(reference, format!("project-picture-{i}"), p));
    let toggle = (total > 3).then(|| {
        let expanded = s.project_workspace.show_all_pictures;
        let label = if expanded {
            "Show fewer pictures".to_owned()
        } else {
            let more = total - 3;
            let noun = if more == 1 { "picture" } else { "pictures" };
            format!("Show {more} more {noun}")
        };
        button(label, ButtonVariant::Ghost, p)
            .key("project-pictures-toggle")
            .on_press(move |s: &mut State| {
                s.project_workspace.show_all_pictures = !expanded;
            })
    });
    Some(
        col()
            .key("project-pictures")
            .w_full()
            .gap(Space::X4)
            .child(
                row()
                    .gap(Space::X6)
                    .items_center()
                    .child(roles::CAPTION.line("PICTURES", p.ink))
                    .child(roles::META.line(total.to_string(), p.faint))
                    .role("heading"),
            )
            .children(rows)
            .children(toggle),
    )
}

fn stat_card(label: &str, value: usize, warn: bool, p: Palette) -> El {
    cards::panel(p)
        .grow(Space::X1)
        .px(Space::X14)
        .py(Space::X12)
        .gap(Space::X2)
        .child(roles::METRIC.line(value.to_string(), if warn { p.warn } else { p.ink }))
        .child(roles::META.line(label, p.faint))
}

fn context_card(s: &State, entry: &ProjectEntry, k: &Kit, p: Palette) -> El {
    let meta = s.areas.catalog.project_meta.get(&entry.id);
    let description = meta
        .and_then(|m| m.core.as_ref())
        .map(|c| c.data.description.trim())
        .unwrap_or("");
    let instructions = meta
        .and_then(|m| m.instructions.as_ref())
        .map(|i| i.data.instructions.trim())
        .unwrap_or("");

    let editing_this = s.project_workspace.editing_context
        && s.project_workspace
            .editing_project_id
            .as_deref()
            .is_none_or(|id| follow_project_redirects(s, id) == entry.id);

    if editing_this {
        let desc_field = dialog_field(
            &s.project_workspace.description_input,
            ("project-desc-input", "Short project description"),
            |s| &mut s.project_workspace.description_input,
            |s, _tx: &mut Tx| s.save_project_context(),
            k,
            p,
        );
        let instr_field = dialog_field(
            &s.project_workspace.instructions_input,
            (
                "project-instr-input",
                "Project context & instructions for Ask and Chats",
            ),
            |s| &mut s.project_workspace.instructions_input,
            |s, _tx: &mut Tx| s.save_project_context(),
            k,
            p,
        );
        return cards::panel(p)
            .key("project-context-editor")
            .w_full()
            .px(Space::X16)
            .py(Space::X14)
            .gap(Space::X10)
            .child(roles::NAV.bold().line("Project context", p.ink))
            .children(s.project_workspace.save_error.as_ref().map(|err| {
                roles::SMALL
                    .wrap(err.clone(), p.danger)
                    .key("project-context-error")
            }))
            .child(roles::META.line("Description", p.faint))
            .child(desc_field)
            .child(roles::META.line("Instructions for Ask & Chats", p.faint))
            .child(instr_field)
            .child(
                row()
                    .gap(Space::X8)
                    .items_center()
                    .child(
                        button(
                            if s.project_workspace.pending_save_id.is_some() {
                                "Saving..."
                            } else {
                                "Save context"
                            },
                            ButtonVariant::Primary,
                            p,
                        )
                        .key("project-context-save")
                        .on_press(|s: &mut State| s.save_project_context()),
                    )
                    .child(
                        button("Cancel", ButtonVariant::Ghost, p)
                            .key("project-context-cancel")
                            .on_press(|s: &mut State| s.cancel_edit_project_context()),
                    ),
            );
    }

    let edit_id = entry.id.clone();
    cards::panel(p)
        .key("project-context-card")
        .w_full()
        .px(Space::X16)
        .py(Space::X14)
        .gap(Space::X10)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(Space::X8)
                .child(
                    roles::NAV
                        .bold()
                        .line("Project context", p.ink)
                        .grow(Space::X1),
                )
                .child(
                    button("Edit context", ButtonVariant::Ghost, p)
                        .key("project-context-edit")
                        .on_press(move |s: &mut State| s.start_edit_project_context(&edit_id)),
                ),
        )
        .child(roles::SMALL.wrap(
            if description.is_empty() {
                "No description added yet."
            } else {
                description
            },
            if description.is_empty() {
                p.faint
            } else {
                p.body
            },
        ))
        .child(roles::META.line("Ask & Chat instructions", p.faint))
        .child(roles::SMALL.wrap(
            if instructions.is_empty() {
                "Add instructions here to guide Ask and Chats whenever scoped to this project."
            } else {
                instructions
            },
            if instructions.is_empty() {
                p.faint
            } else {
                p.body
            },
        ))
}

fn link_meetings_panel(
    s: &State,
    entry: &ProjectEntry,
    linked_ids: &BTreeSet<&str>,
    k: &Kit,
    p: Palette,
) -> El {
    let query = s.project_workspace.link_filter.text.trim().to_lowercase();
    let all_candidates: Vec<&Meeting> = s
        .meetings
        .iter()
        .filter(|m| {
            !linked_ids.contains(m.id.as_str())
                && (query.is_empty() || m.title.to_lowercase().contains(&query))
        })
        .collect();
    let limit = s.project_workspace.link_limit.max(LINK_PAGE_STEP);
    let mut panel = cards::panel(p)
        .key("project-link-meetings")
        .w_full()
        .px(Space::X16)
        .py(Space::X14)
        .gap(Space::X8)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(Space::X8)
                .child(
                    roles::NAV
                        .bold()
                        .line("Link meetings to this project", p.ink)
                        .grow(Space::X1),
                )
                .child(
                    button(
                        if s.project_workspace.linking_meeting {
                            "Done"
                        } else {
                            "Link meeting"
                        },
                        ButtonVariant::Neutral,
                        p,
                    )
                    .key("project-toggle-link-meetings")
                    .on_press(|s: &mut State| {
                        s.project_workspace.linking_meeting = !s.project_workspace.linking_meeting;
                        if s.project_workspace.linking_meeting {
                            s.project_workspace.link_limit = LINK_PAGE_STEP;
                        } else {
                            s.project_workspace.link_filter = TextEdit::new("");
                        }
                    }),
                ),
        );
    if !s.project_workspace.linking_meeting {
        return panel;
    }
    panel = panel.child(dialog_field(
        &s.project_workspace.link_filter,
        ("project-link-search", "Filter meetings by title..."),
        |s| &mut s.project_workspace.link_filter,
        |_s, _tx: &mut Tx| {},
        k,
        p,
    ));
    if all_candidates.is_empty() {
        return panel.child(roles::META.line(
            if query.is_empty() {
                "Every meeting is already linked here."
            } else {
                "No unlinked meetings match that search."
            },
            p.faint,
        ));
    }
    let remaining = all_candidates.len().saturating_sub(limit);
    for m in all_candidates.into_iter().take(limit) {
        let mid = m.id.clone();
        let pname = entry.name.clone();
        let date = m
            .started
            .map(|at| at.format("%-d %b %H:%M").to_string())
            .unwrap_or_default();
        panel = panel.child(
            row()
                .w_full()
                .items_center()
                .gap(Space::X8)
                .py(Space::X4)
                .child(
                    col()
                        .grow(Space::X1)
                        .min_w(Space::X0)
                        .gap(Space::X2)
                        .child(roles::NAME.line(m.title.clone(), p.ink))
                        .children((!date.is_empty()).then(|| roles::META.line(date, p.faint))),
                )
                .child(
                    button("Link", ButtonVariant::Neutral, p)
                        .key(format!("project-link-meeting-{}", m.id))
                        .on_press(move |s: &mut State| s.set_meeting_project(&mid, &pname)),
                ),
        );
    }
    if remaining > 0 {
        panel = panel.child(
            button(
                format!("Show {remaining} more meetings"),
                ButtonVariant::Ghost,
                p,
            )
            .key("project-link-show-more")
            .on_press(|s: &mut State| {
                s.project_workspace.link_limit =
                    s.project_workspace.link_limit.max(LINK_PAGE_STEP) + LINK_PAGE_STEP;
            }),
        );
    }
    panel
}

fn meeting_row(m: &Meeting, p: Palette) -> El {
    let open_id = m.id.clone();
    let unlink_id = m.id.clone();
    let date = m
        .started
        .map(|at| at.format("%a %-d %b · %H:%M").to_string())
        .unwrap_or_default();
    let snippet = m.summary.context.first().map(|s| s.trim()).unwrap_or("");
    cards::panel(p).w_full().child(
        row()
            .w_full()
            .items_center()
            .gap(Space::X8)
            .px(Space::X14)
            .py(row_height(2.0 * Space::X10) / 2.0)
            .child(
                pressable(
                    col()
                        .grow(Space::X1)
                        .min_w(Space::X0)
                        .gap(Space::X2)
                        .child(roles::NAME.line(m.title.clone(), p.ink))
                        .children((!date.is_empty()).then(|| roles::META.line(date, p.faint)))
                        .children(
                            (!snippet.is_empty()).then(|| roles::SMALL.wrap(snippet, p.soft)),
                        ),
                )
                .key(format!("project-meeting-{}", m.id))
                .label(format!("Open meeting {}", m.title))
                .grow(Space::X1)
                .radius(corner(Radius::ROW))
                .hover(p.chip)
                .on_press(move |s: &mut State, tx: &mut Tx| open_meeting(s, &open_id, tx)),
            )
            .child(
                button("Unlink", ButtonVariant::Ghost, p)
                    .key(format!("project-unlink-meeting-{}", m.id))
                    .on_press(move |s: &mut State| {
                        s.set_meeting_project(&unlink_id, core::UNSORTED)
                    }),
            ),
    )
}

fn task_row(task: &TaskItem, today: chrono::NaiveDate, p: Palette) -> El {
    let mid = task.meeting_id.clone();
    let idx = task.index;
    let overdue = !task.done && task.is_overdue(today);
    let mut facts = Vec::new();
    if let Some(owner) = &task.owner
        && !owner.trim().is_empty()
    {
        facts.push(owner.clone());
    }
    if let Some(due) = &task.due
        && !due.trim().is_empty()
    {
        facts.push(due.clone());
    }
    let meta = facts.join(" \u{b7} ");
    cards::panel(p).w_full().child(
        pressable(
            row()
                .w_full()
                .items_center()
                .gap(Space::X10)
                .px(Space::X14)
                .py(row_height(2.0 * Space::X10) / 2.0)
                .child(
                    icons::draw(
                        if task.done {
                            &icons::DONE
                        } else {
                            &icons::CIRCLE
                        },
                        icons::ROW,
                        if task.done { p.ok } else { p.faint },
                    )
                    .a11y_hidden(),
                )
                .child(
                    col()
                        .grow(Space::X1)
                        .min_w(Space::X0)
                        .gap(Space::X2)
                        .child(
                            roles::SMALL
                                .wrap(task.task.clone(), if task.done { p.faint } else { p.ink }),
                        )
                        .children((!meta.is_empty()).then(|| {
                            roles::META.line(meta, if overdue { p.warn } else { p.faint })
                        })),
                ),
        )
        .key(format!("project-task-{}-{}", task.meeting_id, task.index))
        .label(format!("Open task {}", task.task))
        .radius(corner(Radius::CARD))
        .hover(p.chip)
        .on_press(move |s: &mut State| {
            s.go_home();
            s.view = TasksView::Tasks;
            let _ = s.open_task(&mid, idx);
        }),
    )
}

fn decisions_list(meetings: &[&Meeting], p: Palette) -> El {
    let mut decided = Vec::new();
    let mut open_questions = Vec::new();
    for m in meetings {
        for point in m.points().filter(|pt| pt.kind == "decided") {
            decided.push((m.id.clone(), m.title.clone(), point.text.clone()));
        }
        for q in &m.summary.to_settle {
            open_questions.push((m.id.clone(), m.title.clone(), q.question.clone()));
        }
    }
    if decided.is_empty() && open_questions.is_empty() {
        return empty_state(
            "No decisions yet",
            "Decisions and open questions from linked meetings will appear here.",
            None,
            p,
        );
    }
    let mut list = col().w_full().gap(Space::X12);
    if !decided.is_empty() {
        let mut group =
            col()
                .w_full()
                .gap(Space::X8)
                .child(roles::section("Decided", Some(decided.len()), p));
        for (i, (mid, title, text_copy)) in decided.into_iter().enumerate() {
            group = group.child(
                cards::panel(p).w_full().child(
                    pressable(
                        row()
                            .w_full()
                            .items_start()
                            .gap(Space::X8)
                            .px(Space::X14)
                            .py(row_height(2.0 * Space::X10) / 2.0)
                            .child(dot(Space::X6, p.ok).mt(Space::X6).a11y_hidden())
                            .child(
                                col()
                                    .grow(Space::X1)
                                    .min_w(Space::X0)
                                    .gap(Space::X2)
                                    .child(roles::SMALL.wrap(text_copy, p.ink))
                                    .child(roles::META.line(title, p.faint)),
                            ),
                    )
                    .key(format!("project-decision-{i}"))
                    .radius(corner(Radius::CARD))
                    .hover(p.chip)
                    .on_press(move |s: &mut State, tx: &mut Tx| open_meeting(s, &mid, tx)),
                ),
            );
        }
        list = list.child(group);
    }
    if !open_questions.is_empty() {
        let mut group = col().w_full().gap(Space::X8).child(roles::section(
            "Still open",
            Some(open_questions.len()),
            p,
        ));
        for (i, (mid, title, question)) in open_questions.into_iter().enumerate() {
            group = group.child(
                cards::panel(p).w_full().child(
                    pressable(
                        row()
                            .w_full()
                            .items_start()
                            .gap(Space::X8)
                            .px(Space::X14)
                            .py(row_height(2.0 * Space::X10) / 2.0)
                            .child(dot(Space::X6, p.open).mt(Space::X6).a11y_hidden())
                            .child(
                                col()
                                    .grow(Space::X1)
                                    .min_w(Space::X0)
                                    .gap(Space::X2)
                                    .child(roles::SMALL.wrap(question, p.ink))
                                    .child(roles::META.line(title, p.faint)),
                            ),
                    )
                    .key(format!("project-open-{i}"))
                    .radius(corner(Radius::CARD))
                    .hover(p.chip)
                    .on_press(move |s: &mut State, tx: &mut Tx| open_meeting(s, &mid, tx)),
                ),
            );
        }
        list = list.child(group);
    }
    list
}

/// Renders the Project detail workspace page.
pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool) -> El {
    let Some(entry) = resolve_entry(s) else {
        let missing = s.hub.project_id.is_some();
        let shell = wide_page_shell(
            narrow,
            empty_state(
                if missing {
                    "Project no longer available"
                } else {
                    "No project selected"
                },
                if missing {
                    "This project was retired or removed. Return to Projects to choose another."
                } else {
                    "Open the Projects directory to pick or create a project."
                },
                Some(
                    button("All projects", ButtonVariant::Primary, p)
                        .key("project-back-empty")
                        .on_press(State::open_projects),
                ),
                p,
            ),
            p,
        );
        let viewport = super::ask::page_scroll(s, shell, "project-workspace-scroll");
        return col()
            .key("project-workspace-pane")
            .grow(Space::X1)
            .min_w(Space::X0)
            .min_h(Space::X0)
            .child(viewport);
    };

    let meetings = project_meetings(s, &entry);
    let linked_ids: BTreeSet<&str> = meetings.iter().map(|m| m.id.as_str()).collect();
    let tasks = project_tasks(s, &entry);
    let decision_count: usize = meetings
        .iter()
        .map(|m| m.points().filter(|pt| pt.kind == "decided").count() + m.summary.to_settle.len())
        .sum();
    let mut participants = BTreeSet::new();
    for m in &meetings {
        for person in &m.summary.people {
            let trimmed = person.trim();
            if !trimmed.is_empty() {
                participants.insert(trimmed.to_string());
            }
        }
    }

    let pin_id = entry.id.clone();
    let next_pinned = !entry.pinned;
    let dot_color = project_dot_color(entry.color_token.as_deref(), entry.active, p);
    let breadcrumb = pressable(
        row()
            .items_center()
            .gap(Space::X4)
            .child(icons::draw(&icons::CHEVRON_LEFT, icons::INLINE, p.faint).a11y_hidden())
            .child(roles::META.line("Projects", p.soft)),
    )
    .key("project-breadcrumb-back")
    .label("Back to Projects")
    .radius(corner(Radius::ROW))
    .hover(p.chip)
    .on_press(State::open_projects);

    let title_row = row()
        .items_center()
        .gap(Space::X10)
        .child(dot(Space::X10, dot_color).a11y_hidden())
        .child(
            text(entry.name.clone())
                .font(theme::display(theme::PAGE_TITLE))
                .color(p.ink),
        )
        .children(
            entry
                .area_name
                .as_ref()
                .map(|area| chip(area.clone(), ChipVariant::Quiet, p)),
        );

    let ask_id = entry.id.clone();
    let actions = vec![
        button(
            if entry.pinned { "Pinned" } else { "Pin" },
            ButtonVariant::Neutral,
            p,
        )
        .key("project-detail-pin")
        .on_press(move |s: &mut State| s.toggle_project_pin(pin_id.clone(), next_pinned)),
        button("Ask project", ButtonVariant::Primary, p)
            .key("project-detail-ask")
            .on_press(move |s: &mut State| s.start_project_chat(&ask_id)),
    ];

    let tabs = tabs_row([
        tab(
            "project-tabs",
            "Overview",
            None::<String>,
            s.project_workspace.tab == ProjectTab::Overview,
            p,
        )
        .key("project-tab-overview")
        .on_press(|s: &mut State| s.project_workspace.tab = ProjectTab::Overview),
        tab(
            "project-tabs",
            "Meetings",
            Some(meetings.len().to_string()),
            s.project_workspace.tab == ProjectTab::Meetings,
            p,
        )
        .key("project-tab-meetings")
        .on_press(|s: &mut State| s.project_workspace.tab = ProjectTab::Meetings),
        tab(
            "project-tabs",
            "Tasks",
            Some(tasks.len().to_string()),
            s.project_workspace.tab == ProjectTab::Tasks,
            p,
        )
        .key("project-tab-tasks")
        .on_press(|s: &mut State| s.project_workspace.tab = ProjectTab::Tasks),
        tab(
            "project-tabs",
            "Decisions",
            Some(decision_count.to_string()),
            s.project_workspace.tab == ProjectTab::Decisions,
            p,
        )
        .key("project-tab-decisions")
        .on_press(|s: &mut State| s.project_workspace.tab = ProjectTab::Decisions),
    ]);

    let tab_body = match s.project_workspace.tab {
        ProjectTab::Overview => {
            let stats = row()
                .w_full()
                .gap(Space::X10)
                .child(stat_card("Meetings", meetings.len(), false, p))
                .child(stat_card(
                    "Open tasks",
                    entry.open_tasks,
                    entry.overdue_tasks > 0,
                    p,
                ))
                .child(stat_card("Decisions", decision_count, false, p))
                .child(stat_card("People", participants.len(), false, p));
            let people_row = (!participants.is_empty()).then(|| {
                row().w_full().flex_wrap().gap(Space::X6).children(
                    participants
                        .iter()
                        .take(10)
                        .map(|name| chip(name.clone(), ChipVariant::Quiet, p)),
                )
            });
            let pictures_section = project_pictures_section(s, &entry, &tasks, p);
            col()
                .w_full()
                .gap(Space::X14)
                .children(super::meeting::to_close::for_project(
                    s,
                    &entry.name,
                    "project-tab-overview",
                    p,
                ))
                .child(stats)
                .children(people_row)
                .children(pictures_section)
                .child(context_card(s, &entry, k, p))
                .child(link_meetings_panel(s, &entry, &linked_ids, k, p))
        }
        ProjectTab::Meetings => {
            let mut list = col().w_full().gap(Space::X10).child(link_meetings_panel(
                s,
                &entry,
                &linked_ids,
                k,
                p,
            ));
            if meetings.is_empty() {
                list = list.child(empty_state(
                    "No meetings linked yet",
                    "Use Link meeting above to connect meetings and notes to this project.",
                    None,
                    p,
                ));
            } else {
                for m in meetings {
                    list = list.child(meeting_row(m, p));
                }
            }
            list
        }
        ProjectTab::Tasks => {
            if tasks.is_empty() {
                empty_state(
                    "No tasks in this project",
                    "Tasks extracted from linked meetings will show up here.",
                    None,
                    p,
                )
            } else {
                let mut list = col().w_full().gap(Space::X8);
                for task in tasks {
                    list = list.child(task_row(task, s.tasks.today, p));
                }
                list
            }
        }
        ProjectTab::Decisions => decisions_list(&meetings, p),
    };

    let mut body = col()
        .key("project-workspace")
        .w_full()
        .gap(Space::X14)
        .pb(Space::X32)
        .child(breadcrumb)
        .child(screen_header(title_row, None, actions, p));
    if let Some(err) = &s.project_workspace.action_error {
        body = body.child(
            cards::panel(p)
                .key("project-action-error")
                .w_full()
                .px(Space::X14)
                .py(Space::X10)
                .child(roles::SMALL.wrap(err.clone(), p.danger)),
        );
    }
    let body = body
        .children(super::projects_page::action_notices(s, p))
        .child(tabs)
        .child(tab_body);

    let viewport = super::ask::page_scroll(
        s,
        wide_page_shell(narrow, body, p),
        "project-workspace-scroll",
    );
    col()
        .key("project-workspace-pane")
        .grow(Space::X1)
        .min_w(Space::X0)
        .min_h(Space::X0)
        .child(viewport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Event;
    use sidenote::core::StateStore;
    use std::time::{Duration, Instant};

    #[test]
    fn editing_and_saving_project_context_persists_core_and_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "5".repeat(32), "name": "dev-5"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;

        let projects = state.tasks.store.add_project("Apollo").unwrap();
        state.tasks.projects = projects;
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        let id = core::areas::project_id("Apollo");
        state.open_project_detail(Some(id.clone()));

        state.start_edit_project_context(&id);
        state.project_workspace.description_input.text = "x".repeat(DESCRIPTION_MAX + 1);
        state.save_project_context();
        assert!(state.project_workspace.editing_context);
        assert!(state.project_workspace.save_error.is_some());

        state.project_workspace.description_input.text = "Core launch workstream".into();
        state.project_workspace.instructions_input.text =
            "Keep answers crisp and cite dates".into();
        state.save_project_context();
        assert!(state.project_workspace.editing_context);
        assert!(state.project_workspace.pending_save_id.is_some());

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if let Event::Edited(completion) = state
                .events_rx
                .recv_timeout(rem)
                .expect("project context save")
            {
                state.edit_finished(completion);
                break;
            }
        }
        assert!(!state.project_workspace.editing_context);
        assert!(state.project_workspace.pending_save_id.is_none());
        assert!(state.notice.is_none(), "{:?}", state.notice);
        let cat = state.tasks.projects.area_catalog().unwrap();
        let meta = &cat.project_meta[&id];
        assert_eq!(
            meta.core.as_ref().unwrap().data.description,
            "Core launch workstream"
        );
        assert_eq!(
            meta.instructions.as_ref().unwrap().data.instructions,
            "Keep answers crisp and cite dates"
        );

        state.start_edit_project_context(&id);
        assert_eq!(
            state.project_workspace.description_input.text,
            "Core launch workstream"
        );
        assert_eq!(
            state.project_workspace.instructions_input.text,
            "Keep answers crisp and cite dates"
        );

        state.start_edit_project_context(&id);
        state.project_workspace.description_input.text = "First draft".into();
        state.save_project_context();
        let pending = state.project_workspace.pending_save_id.unwrap();
        state
            .project_workspace
            .context_save_finished(pending.wrapping_add(99), Ok(()));
        assert!(state.project_workspace.editing_context);
        assert_eq!(state.project_workspace.pending_save_id, Some(pending));
        state.project_workspace.description_input.text = "Newer edit while saving".into();
        state
            .project_workspace
            .context_save_finished(pending, Ok(()));
        assert!(state.project_workspace.editing_context);
        assert_eq!(
            state.project_workspace.description_input.text,
            "Newer edit while saving"
        );
    }

    #[test]
    fn resolve_entry_follows_merge_redirects_and_refuses_unrelated_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "6".repeat(32), "name": "dev-6"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;

        let projects = state.tasks.store.add_project("Survivor").unwrap();
        state.tasks.projects = projects;
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        let survivor_id = core::areas::project_id("Survivor");
        state
            .areas
            .catalog
            .redirects
            .insert("merged-old-id".into(), survivor_id.clone());

        state.open_project_detail(Some("merged-old-id".into()));
        let resolved = resolve_entry(&state).expect("redirected project");
        assert_eq!(resolved.id, survivor_id);

        state.open_project_detail(Some("deleted-missing-id".into()));
        assert!(resolve_entry(&state).is_none());
    }
}
