//! Project detail workspace: Overview, Meetings, Tasks, Decisions, context editing and meeting linking (Slice 4b).
use super::{
    State, cards, edit_worker, icons,
    kit::{
        Kit,
        button::{ButtonVariant, button},
        chip::{ChipVariant, chip},
        dialog::dialog_field,
        empty_state::empty_state,
        notice::{NoticeVariant, notice_surface},
        tabs::{tab, tabs_row},
        tokens::{Radius, Size, Space, corner, row_height},
    },
    list::flat,
    projects_page::{
        ActionNotice, PROJECT_NOTICE_KEY, PROJECT_TASK_NOTICE_KEY, ProjectEntry,
        action_notice_items, project_dot_color, project_entries,
    },
    roles,
    tasks::View as TasksView,
    theme::{self, Palette},
    widgets::{ORDINARY_ASK_WIDTH, dot, pressable, screen_header, wide_page_shell},
};
use rune::{El, TextEdit, Tx, col, row, text};
use sidenote::core::{self, Meeting, TaskItem, ask_scope::AskScope};
use std::collections::BTreeSet;

const DESCRIPTION_MAX: usize = 4 * 1024;
const INSTRUCTIONS_MAX: usize = 32 * 1024;
const LINK_PAGE_STEP: usize = 12;
const ACTION_ERROR_BAND: &str = "project-action-error-band";
const ACTION_ERROR_KEY: &str = "project-action-error";
const PROJECT_SCROLL: &str = "project-workspace-scroll";

/// Active tab inside the Project detail workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectTab {
    #[default]
    Overview,
    Meetings,
    Tasks,
    Decisions,
}

/// Pending confirmation before moving a meeting from another project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRelink {
    pub meeting_id: String,
    pub meeting_title: String,
    pub from_project: String,
    pub to_project: String,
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
    /// Each asks under its own row, so a new question never moves the rows above it.
    pub pending_relinks: Vec<PendingRelink>,
    pub editing_project_id: Option<String>,
    pub description_input: TextEdit,
    pub instructions_input: TextEdit,
    pub linking_meeting: bool,
    pub link_filter: TextEdit,
    pub link_limit: usize,
    /// Meetings linked since the picker opened. They keep their place in it until it closes.
    pub just_linked: BTreeSet<String>,
    pub show_all_pictures: bool,
}

impl ProjectWorkspaceUi {
    fn show_tab(&mut self, tab: ProjectTab) {
        if self.tab != tab {
            self.close_link_picker();
        }
        self.tab = tab;
    }

    pub(super) fn close_link_picker(&mut self) {
        self.linking_meeting = false;
        self.link_filter = TextEdit::default();
        self.link_limit = LINK_PAGE_STEP;
        self.pending_relinks.clear();
        self.just_linked.clear();
    }

    fn take_relink(&mut self, meeting_id: &str) -> Option<PendingRelink> {
        let at = self
            .pending_relinks
            .iter()
            .position(|pending| pending.meeting_id == meeting_id)?;
        Some(self.pending_relinks.remove(at))
    }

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

    pub fn request_link_meeting(&mut self, meeting_id: &str, project_name: &str) {
        self.project_workspace.take_relink(meeting_id);
        let Some(title) = self
            .meetings
            .iter()
            .find(|m| m.id == meeting_id)
            .map(|m| m.title.clone())
        else {
            self.project_workspace.action_error =
                Some("That meeting is no longer available.".into());
            return;
        };
        if let Some(current) = linked_project_name(self, meeting_id)
            && !current.eq_ignore_ascii_case(project_name)
        {
            self.project_workspace.action_error = None;
            self.project_workspace.pending_relinks.push(PendingRelink {
                meeting_id: meeting_id.to_string(),
                meeting_title: title,
                from_project: current,
                to_project: project_name.to_string(),
            });
            return;
        }
        self.project_workspace.action_error = None;
        self.link_meeting_now(meeting_id, project_name);
    }

    fn link_meeting_now(&mut self, meeting_id: &str, project_name: &str) {
        self.set_meeting_project(meeting_id, project_name);
        let saved = self
            .tasks
            .projects
            .meeting_projects
            .get(meeting_id)
            .is_some_and(|name| core::is_project(name, project_name));
        if !saved {
            return;
        }
        self.nav
            .meeting_project
            .insert(meeting_id.into(), project_name.into());
        if self.project_workspace.linking_meeting {
            self.project_workspace.just_linked.insert(meeting_id.into());
        }
    }

    fn ask_project(&mut self, id: &str, tx: &mut Tx) {
        let scope = AskScope::Project(id.into());
        if self.active_scoped_ask() != Some(&scope) {
            self.set_ask_target(scope);
        }
        if self.ask_hidden {
            self.toggle_ask_hidden(tx);
        } else {
            tx.focus("ask-input", tx.by_keys() || tx.focus_visible());
        }
    }

    pub fn confirm_relink_meeting(&mut self, meeting_id: &str) {
        let Some(pending) = self.project_workspace.take_relink(meeting_id) else {
            return;
        };
        if !self.meetings.iter().any(|m| m.id == pending.meeting_id) {
            self.project_workspace.action_error =
                Some("That meeting is no longer available.".into());
            return;
        }
        if linked_project_name(self, &pending.meeting_id)
            .is_none_or(|current| current != pending.from_project)
        {
            self.request_link_meeting(&pending.meeting_id, &pending.to_project);
            return;
        }
        self.project_workspace.action_error = None;
        self.link_meeting_now(&pending.meeting_id, &pending.to_project);
    }

    pub fn request_unlink_meeting(&mut self, meeting_id: &str, from_project: &str) {
        if !self.meetings.iter().any(|m| m.id == meeting_id) {
            self.project_workspace.action_error =
                Some("That meeting is no longer available.".into());
            return;
        }
        if let Some(current) = linked_project_name(self, meeting_id)
            && !current.eq_ignore_ascii_case(from_project)
        {
            self.project_workspace.action_error = Some(format!(
                "That meeting is now linked to {current}, not {from_project}."
            ));
            return;
        }
        self.project_workspace.action_error = None;
        self.set_meeting_project(meeting_id, core::UNSORTED);
    }
}

fn linked_project_name(s: &State, meeting_id: &str) -> Option<String> {
    if let Some(name) = s.nav.meeting_project.get(meeting_id) {
        let trimmed = name.trim();
        if !trimmed.is_empty() && trimmed != core::UNSORTED {
            return Some(trimmed.to_string());
        }
    }
    if let Some(name) = s.meeting_project(meeting_id).and_then(|mp| mp.name) {
        let trimmed = name.trim();
        if !trimmed.is_empty() && trimmed != core::UNSORTED {
            return Some(trimmed.to_string());
        }
    }
    let pid = s
        .areas
        .activity
        .meetings
        .get(meeting_id)
        .and_then(|t| t.project_id.as_deref())?;
    let resolved = follow_project_redirects(s, pid);
    project_entries(s)
        .into_iter()
        .find(|e| e.id == resolved)
        .map(|e| e.name)
}

fn relink_confirm_panel(pending: &PendingRelink, p: Palette) -> El {
    let message = format!(
        "{} is currently linked to {}. Move it to {}?",
        flat(&pending.meeting_title),
        pending.from_project,
        pending.to_project
    );
    let id = &pending.meeting_id;
    let (accept, cancel) = (id.clone(), id.clone());
    cards::panel(p)
        .key(format!("project-relink-confirm-{id}"))
        .role("dialog")
        .label("Move meeting to project")
        .w_full()
        .px(Space::X14)
        .py(Space::X12)
        .gap(Space::X8)
        .child(roles::NAV.bold().line("Move meeting?", p.ink))
        .child(roles::SMALL.wrap(message, p.soft))
        .child(
            row()
                .gap(Space::X8)
                .items_center()
                .child(
                    button("Move meeting", ButtonVariant::Primary, p)
                        .key(format!("project-relink-accept-{id}"))
                        .on_press(move |s: &mut State| s.confirm_relink_meeting(&accept)),
                )
                .child(
                    button("Cancel", ButtonVariant::Neutral, p)
                        .key(format!("project-relink-cancel-{id}"))
                        .on_press(move |s: &mut State| {
                            s.project_workspace.take_relink(&cancel);
                        }),
                ),
        )
}

pub(super) fn follow_project_redirects<'a>(s: &'a State, id: &'a str) -> &'a str {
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
                .is_some_and(|n| core::is_project(n, &entry.name))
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
        .filter(|t| core::is_project(&t.project, &entry.name))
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
                        .is_some_and(|proj| core::is_project(proj, &entry.name))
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

fn stat_card(label: &str, value: usize, warn: bool, p: Palette, narrow: bool) -> El {
    cards::panel(p)
        .key(format!("project-stat-{label}"))
        .w(Space::X0)
        .grow(Space::X1)
        .px(if narrow { Space::X6 } else { Space::X14 })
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
    let heading = row()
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
        );
    if description.is_empty() && instructions.is_empty() {
        return heading;
    }

    let mut card = cards::panel(p)
        .key("project-context-card")
        .w_full()
        .px(Space::X16)
        .py(Space::X14)
        .gap(Space::X10)
        .child(heading);
    if !description.is_empty() {
        card = card.child(roles::SMALL.wrap(description, p.body));
    }
    if !instructions.is_empty() {
        card = card
            .child(roles::META.line("Ask & Chat instructions", p.faint))
            .child(roles::SMALL.wrap(instructions, p.body));
    }
    card
}

fn link_meetings_panel(
    s: &State,
    entry: &ProjectEntry,
    linked_ids: &BTreeSet<&str>,
    k: &Kit,
    p: Palette,
) -> El {
    let query = core::normalize_search_text(&s.project_workspace.link_filter.text);
    let just_linked = &s.project_workspace.just_linked;
    let all_candidates: Vec<&Meeting> = s
        .meetings
        .iter()
        .filter(|m| {
            (!linked_ids.contains(m.id.as_str()) || just_linked.contains(&m.id))
                && (query.is_empty() || core::normalize_search_text(&m.title).contains(&query))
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
                        let open = !s.project_workspace.linking_meeting;
                        s.project_workspace.close_link_picker();
                        s.project_workspace.linking_meeting = open;
                    }),
                ),
        );
    let (in_rows, loose): (Vec<_>, Vec<_>) = s
        .project_workspace
        .pending_relinks
        .iter()
        .filter(|r| r.to_project.eq_ignore_ascii_case(&entry.name))
        .partition(|r| {
            s.project_workspace.linking_meeting
                && all_candidates
                    .iter()
                    .take(limit)
                    .any(|m| m.id == r.meeting_id)
        });
    for pending in loose {
        panel = panel.child(relink_confirm_panel(pending, p));
    }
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
                .key(format!("project-link-row-{}", m.id))
                .w_full()
                .items_center()
                .gap(Space::X8)
                .py(Space::X4)
                .child(
                    col()
                        .grow(Space::X1)
                        .min_w(Space::X0)
                        .gap(Space::X2)
                        .child(roles::NAME.line(flat(&m.title), p.ink))
                        .children((!date.is_empty()).then(|| roles::META.line(date, p.faint))),
                )
                .child(if linked_ids.contains(m.id.as_str()) {
                    row()
                        .key(format!("project-just-linked-{}", m.id))
                        .h(Size::CONTROL)
                        .items_center()
                        .role("status")
                        .label("Linked")
                        .child(roles::CONTROL.line("Linked", p.soft).a11y_hidden())
                } else {
                    button("Link", ButtonVariant::Neutral, p)
                        .key(format!("project-link-meeting-{}", m.id))
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            s.request_link_meeting(&mid, &pname);
                            if s.project_workspace
                                .pending_relinks
                                .iter()
                                .any(|pending| pending.meeting_id == mid)
                            {
                                tx.scroll_into_view_in(
                                    PROJECT_SCROLL,
                                    format!("project-relink-confirm-{mid}"),
                                );
                                tx.scroll_into_view_in(
                                    PROJECT_SCROLL,
                                    format!("project-relink-accept-{mid}"),
                                );
                            }
                        })
                }),
        );
        if let Some(pending) = in_rows.iter().find(|r| r.meeting_id == m.id) {
            panel = panel.child(relink_confirm_panel(pending, p));
        }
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

fn meeting_row(m: &Meeting, project_name: &str, p: Palette) -> El {
    let open_id = m.id.clone();
    let unlink_id = m.id.clone();
    let from_project = project_name.to_string();
    let date = m
        .started
        .map(|at| at.format("%a %-d %b · %H:%M").to_string())
        .unwrap_or_default();
    let title = flat(&m.title);
    let snippet = m
        .summary
        .context
        .first()
        .map(|s| flat(s))
        .unwrap_or_default();
    cards::panel(p)
        .key(format!("project-meeting-row-{}", m.id))
        .w_full()
        .child(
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
                            .child(roles::NAME.line(title.as_str(), p.ink))
                            .children((!date.is_empty()).then(|| roles::META.line(date, p.faint)))
                            .children(
                                (!snippet.is_empty()).then(|| roles::SMALL.wrap(snippet, p.soft)),
                            ),
                    )
                    .key(format!("project-meeting-{}", m.id))
                    .label(format!("Open meeting {title}"))
                    .grow(Space::X1)
                    .radius(corner(Radius::ROW))
                    .hover(p.chip)
                    .on_press(move |s: &mut State, tx: &mut Tx| open_meeting(s, &open_id, tx)),
                )
                .child(
                    button("Unlink", ButtonVariant::Ghost, p)
                        .key(format!("project-unlink-meeting-{}", m.id))
                        .on_press(move |s: &mut State| {
                            s.request_unlink_meeting(&unlink_id, &from_project)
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
    let title = flat(&task.task);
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
                                .wrap(title.as_str(), if task.done { p.faint } else { p.ink }),
                        )
                        .children((!meta.is_empty()).then(|| {
                            roles::META.line(meta, if overdue { p.warn } else { p.faint })
                        })),
                ),
        )
        .key(format!("project-task-{}-{}", task.meeting_id, task.index))
        .label(format!("Open task {title}"))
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
            decided.push((m.id.clone(), flat(&m.title), point.text.clone()));
        }
        for q in &m.summary.to_settle {
            open_questions.push((m.id.clone(), flat(&m.title), q.question.clone()));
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
        return with_ask_bar(s, shell, None, k, p);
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
        .key("project-detail-title-row")
        .w_full()
        .flex_wrap()
        .items_center()
        .gaps(Space::X8, Space::X10)
        .child(
            row()
                .items_start()
                .gap(Space::X10)
                .shrink()
                .max_w_full()
                .child(
                    dot(Space::X10, dot_color)
                        .key("project-detail-dot")
                        .mt(Space::X11)
                        .a11y_hidden(),
                )
                .child(
                    text(entry.name.clone())
                        .key("project-detail-title")
                        .font(theme::display(theme::PAGE_TITLE))
                        .color(p.ink)
                        .wrap()
                        .wrap_anywhere()
                        .shrink(),
                ),
        )
        .children(
            entry
                .area_name
                .as_ref()
                .map(|area| chip(area.clone(), ChipVariant::Quiet, p).key("project-detail-area")),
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
            .on_press(move |s: &mut State, tx: &mut Tx| s.ask_project(&ask_id, tx)),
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
        .on_press(|s: &mut State| s.project_workspace.show_tab(ProjectTab::Overview)),
        tab(
            "project-tabs",
            "Meetings",
            Some(meetings.len().to_string()),
            s.project_workspace.tab == ProjectTab::Meetings,
            p,
        )
        .key("project-tab-meetings")
        .on_press(|s: &mut State| s.project_workspace.show_tab(ProjectTab::Meetings)),
        tab(
            "project-tabs",
            "Tasks",
            Some(tasks.len().to_string()),
            s.project_workspace.tab == ProjectTab::Tasks,
            p,
        )
        .key("project-tab-tasks")
        .on_press(|s: &mut State| s.project_workspace.show_tab(ProjectTab::Tasks)),
        tab(
            "project-tabs",
            "Decisions",
            Some(decision_count.to_string()),
            s.project_workspace.tab == ProjectTab::Decisions,
            p,
        )
        .key("project-tab-decisions")
        .on_press(|s: &mut State| s.project_workspace.show_tab(ProjectTab::Decisions)),
    ])
    .key("project-tabs");

    let tab_body = match s.project_workspace.tab {
        ProjectTab::Overview => {
            let stats = row()
                .w_full()
                .gap(if narrow { Space::X4 } else { Space::X10 })
                .child(stat_card("Meetings", meetings.len(), false, p, narrow))
                .child(stat_card(
                    "Open tasks",
                    entry.open_tasks,
                    entry.overdue_tasks > 0,
                    p,
                    narrow,
                ))
                .child(stat_card("Decisions", decision_count, false, p, narrow))
                .child(stat_card("People", participants.len(), false, p, narrow));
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
            let mut list = col().w_full().gap(Space::X10);
            if meetings.is_empty() && !s.project_workspace.linking_meeting {
                list = list.child(empty_state(
                    "No meetings linked yet",
                    "Use Link meeting below to connect meetings and notes to this project.",
                    None,
                    p,
                ));
            }
            for m in &meetings {
                if !s.project_workspace.just_linked.contains(&m.id) {
                    list = list.child(meeting_row(m, &entry.name, p));
                }
            }
            list.child(link_meetings_panel(s, &entry, &linked_ids, k, p))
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

    let notices = action_notice_items(s);
    let action_error = s.project_workspace.action_error.as_deref();
    let band_height = notice_band_height([
        s.notice.is_some(),
        s.tasks.notice.is_some(),
        action_error.is_some(),
    ]);
    let body = col()
        .key("project-workspace")
        .w_full()
        .gap(Space::X14)
        .pb((super::ask::FADE_CLEAR - band_height).max(0.0))
        .child(breadcrumb)
        .child(screen_header(title_row, None, actions, p))
        .child(tabs)
        .child(tab_body);

    let band = action_error_band(&notices, action_error, p);
    with_ask_bar(s, wide_page_shell(narrow, body, p), band, k, p)
}

/// Sums the measured heights of the notices currently shown in the band, plus its top padding and
/// stack gaps. Reading each notice key independently keeps the bottom padding exact on the first
/// frame after one notice of several is dismissed, so the scroll offset never clamps.
fn notice_band_height(present: [bool; 3]) -> f32 {
    const KEYS: [&str; 3] = [
        PROJECT_NOTICE_KEY,
        PROJECT_TASK_NOTICE_KEY,
        ACTION_ERROR_KEY,
    ];
    let mut height = 0.0;
    let mut measured = 0usize;
    for (key, shown) in KEYS.into_iter().zip(present) {
        let card_height = rune::memo::layout_with(key, |rect| rect[3]);
        if shown && let Some(h) = card_height {
            height += h;
            measured += 1;
        }
    }
    if measured > 0 {
        height += Space::X10 + Space::X8 * (measured - 1) as f32;
    }
    height
}

/// Sits between the scrolled page and the Ask bar, so it takes its room from the bottom of the
/// view and no row moves. The page gives up the same height of its bottom padding, so the end of
/// the scroll stays where it is too.
fn action_error_band(
    notices: &[ActionNotice<'_>],
    action_error: Option<&str>,
    p: Palette,
) -> Option<El> {
    let mut items = Vec::with_capacity(notices.len() + usize::from(action_error.is_some()));
    for item in notices {
        items.push(
            notice_surface(NoticeVariant::Problem, p)
                .key(item.key)
                .max_w(ORDINARY_ASK_WIDTH)
                .child(
                    row()
                        .w_full()
                        .min_w(Space::X0)
                        .items_center()
                        .gap(Space::X8)
                        .child(
                            roles::SMALL
                                .wrap(item.text, p.warn)
                                .wrap_anywhere()
                                .grow(Space::X1)
                                .min_w(Space::X0)
                                .role("alert"),
                        )
                        .child(
                            button("Dismiss", ButtonVariant::Ghost, p)
                                .key(format!("{}-dismiss", item.key))
                                .on_press(item.dismiss),
                        ),
                ),
        );
    }
    if let Some(error) = action_error {
        items.push(
            notice_surface(NoticeVariant::Problem, p)
                .key(ACTION_ERROR_KEY)
                .max_w(ORDINARY_ASK_WIDTH)
                .child(
                    roles::SMALL
                        .wrap(error, p.warn)
                        .wrap_anywhere()
                        .role("alert"),
                ),
        );
    }
    if items.is_empty() {
        return None;
    }
    Some(
        col()
            .key(ACTION_ERROR_BAND)
            .w_full()
            .items_center()
            .gap(Space::X8)
            .px(Space::X16)
            .pt(Space::X10)
            .children(items),
    )
}

fn with_ask_bar(s: &State, shell: El, band: Option<El>, k: &Kit, p: Palette) -> El {
    let mut layer = Vec::new();
    let ask = super::ask::overlay(s, k, p, PROJECT_SCROLL, &mut layer);
    col()
        .key("project-workspace-pane")
        .grow(Space::X1)
        .min_w(Space::X0)
        .min_h(Space::X0)
        .child(super::ask::page_scroll(s, shell, PROJECT_SCROLL))
        .children(band)
        .child(ask)
        .children(layer)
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

    fn test_meeting(id: &str, title: &str) -> Meeting {
        Meeting {
            source_device_id: None,
            folder: Default::default(),
            device: None,
            id: id.into(),
            title: title.into(),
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
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        }
    }

    #[test]
    fn link_meeting_already_linked_elsewhere_asks_before_replacing() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "7".repeat(32), "name": "dev-7"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;

        let _ = state.tasks.store.add_project("Apollo").unwrap();
        state.tasks.projects = state.tasks.store.add_project("Beta").unwrap();
        state.tasks.names = core::project_names(&state.tasks.projects, &state.tasks.all);
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        state.meetings = vec![
            test_meeting("m1", "Alpha Sync"),
            test_meeting("m2", "Beta Sync"),
        ];
        state.nav.meeting_project.insert("m1".into(), "Beta".into());
        state.tasks.projects = state.tasks.store.assign_meeting("m1", "Beta").unwrap();

        state.request_link_meeting("m1", "Apollo");
        let pending = state
            .project_workspace
            .pending_relinks
            .first()
            .expect("should ask before replacing another project");
        assert_eq!(pending.from_project, "Beta");
        assert_eq!(pending.to_project, "Apollo");
        assert_eq!(
            state
                .tasks
                .projects
                .meeting_projects
                .get("m1")
                .map(String::as_str),
            Some("Beta")
        );

        state
            .project_workspace
            .pending_relinks
            .first_mut()
            .unwrap()
            .from_project = "Moved since".into();
        state.confirm_relink_meeting("m1");
        let asked_again = state.project_workspace.pending_relinks.first().unwrap();
        assert_eq!(asked_again.from_project, "Beta");
        assert_eq!(
            state
                .tasks
                .projects
                .meeting_projects
                .get("m1")
                .map(String::as_str),
            Some("Beta")
        );

        state.confirm_relink_meeting("m1");
        assert!(state.project_workspace.pending_relinks.is_empty());
        assert_eq!(
            state
                .tasks
                .projects
                .meeting_projects
                .get("m1")
                .map(String::as_str),
            Some("Apollo")
        );
    }

    #[test]
    fn link_and_unlink_refuse_missing_or_reassigned_meeting() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "8".repeat(32), "name": "dev-8"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.config.features.projects = true;

        let _ = state.tasks.store.add_project("Apollo").unwrap();
        state.tasks.projects = state.tasks.store.add_project("Beta").unwrap();
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        state.meetings = vec![test_meeting("m2", "Remaining Sync")];
        state
            .nav
            .meeting_project
            .insert("m2".into(), "Apollo".into());
        state.tasks.projects = state.tasks.store.assign_meeting("m2", "Apollo").unwrap();

        state.request_unlink_meeting("m1", "Apollo");
        assert!(state.project_workspace.action_error.is_some());
        assert_eq!(
            state
                .tasks
                .projects
                .meeting_projects
                .get("m2")
                .map(String::as_str),
            Some("Apollo")
        );

        state.nav.meeting_project.insert("m2".into(), "Beta".into());
        state.tasks.projects = state.tasks.store.assign_meeting("m2", "Beta").unwrap();
        state.request_unlink_meeting("m2", "Apollo");
        let err = state
            .project_workspace
            .action_error
            .as_deref()
            .unwrap_or_default();
        assert!(err.contains("Beta"), "{err}");
        assert_eq!(
            state
                .tasks
                .projects
                .meeting_projects
                .get("m2")
                .map(String::as_str),
            Some("Beta")
        );
    }

    /// The app on Apollo's page: `m1` is Apollo's, `m4` is Beta's, `m2` and `m3` have no project.
    fn apollo_state(dir: &std::path::Path) -> (State, String) {
        let dev = serde_json::json!({"id": "8".repeat(32), "name": "dev-8"});
        std::fs::write(dir.join("device.json"), serde_json::to_vec(&dev).unwrap()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.hex_open = false;
        state.config.features.projects = true;
        let _ = state.tasks.store.add_project("Apollo").unwrap();
        let _ = state.tasks.store.add_project("Beta").unwrap();
        let _ = state.tasks.store.assign_meeting("m1", "Apollo").unwrap();
        state.tasks.projects = state.tasks.store.assign_meeting("m4", "Beta").unwrap();
        state.tasks.names = core::project_names(&state.tasks.projects, &state.tasks.all);
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        state.meetings = vec![
            test_meeting("m1", "Apollo Sync"),
            test_meeting("m2", "Blueberry Sync"),
            test_meeting("m4", "Beta Sync"),
            test_meeting("m3", "Clover Sync"),
        ];
        for (id, name) in [("m1", "Apollo"), ("m4", "Beta")] {
            state.nav.meeting_project.insert(id.into(), name.into());
        }
        let id = core::areas::project_id("Apollo");
        state.open_project_detail(Some(id.clone()));
        (state, id)
    }

    fn apollo_page(dir: &std::path::Path, width: f32) -> (rune::Runtime<State>, String) {
        let (state, id) = apollo_state(dir);
        let mut rt =
            rune::Runtime::new(state, crate::ui::view, (width, 900.0), rune::Env::default());
        rt.on_key = Some(crate::ui::on_key);
        settle(&mut rt);
        (rt, id)
    }

    fn apollo_page_with_text(dir: &std::path::Path, width: f32) -> (rune::Runtime<State>, String) {
        let (state, id) = apollo_state(dir);
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (width, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        settle(&mut rt);
        (rt, id)
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        rt.settle_all();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn tap(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn rect(rt: &rune::Runtime<State>, key: &str) -> [f32; 4] {
        rt.presented(key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .0
    }

    fn tab_count(rt: &rune::Runtime<State>) -> String {
        let elements = rt.elements();
        let tab = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("project-tab-meetings"))
            .unwrap();
        let prefix = format!("{}/", tab.path);
        elements
            .iter()
            .filter(|e| e.path.starts_with(&prefix))
            .filter_map(|e| e.text.clone())
            .find(|text| text.parse::<usize>().is_ok())
            .expect("the tab's count")
    }

    #[test]
    fn meetings_tab_starts_with_the_projects_own_and_linking_moves_nothing() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, _) = apollo_page(dir.path(), 1320.0);
        tap(&mut rt, "project-tab-meetings");
        for open in [false, true] {
            if open {
                tap(&mut rt, "project-toggle-link-meetings");
            }
            assert!(
                rect(&rt, "project-meeting-m1")[1] < rect(&rt, "project-link-meetings")[1],
                "picker open: {open}"
            );
        }
        assert_eq!(tab_count(&rt), "1");

        let rows = [
            "project-link-row-m2",
            "project-link-row-m4",
            "project-link-row-m3",
        ];
        let before = rows.map(|key| rect(&rt, key));
        tap(&mut rt, "project-link-meeting-m2");
        assert_eq!(tab_count(&rt), "2", "the count does not wait for a refresh");
        assert_eq!(rows.map(|key| rect(&rt, key)), before);
        assert!(rt.find("project-just-linked-m2").is_some());
        assert!(rt.find("project-link-meeting-m2").is_none());
        assert!(rt.find("project-meeting-m2").is_none());

        tap(&mut rt, "project-toggle-link-meetings");
        assert!(rt.find("project-meeting-m2").is_some());
        assert!(rt.find("project-link-row-m3").is_none());
        tap(&mut rt, "project-toggle-link-meetings");
        assert!(rt.find("project-link-row-m2").is_none());
    }

    #[test]
    fn moving_a_meeting_asks_under_its_own_row_and_a_tab_change_closes_the_picker() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, _) = apollo_page(dir.path(), 1320.0);
        tap(&mut rt, "project-tab-meetings");
        tap(&mut rt, "project-toggle-link-meetings");
        let pressed = rect(&rt, "project-link-row-m4");
        tap(&mut rt, "project-link-meeting-m4");
        assert_eq!(rect(&rt, "project-link-row-m4"), pressed);
        let question = rect(&rt, "project-relink-confirm-m4");
        assert!(question[1] >= pressed[1] + pressed[3]);
        assert!(rect(&rt, "project-link-row-m3")[1] >= question[1] + question[3]);

        tap(&mut rt, "project-tab-tasks");
        assert!(!rt.state.project_workspace.linking_meeting);
        assert!(rt.state.project_workspace.pending_relinks.is_empty());
        tap(&mut rt, "project-tab-meetings");
        assert!(rt.find("project-link-row-m3").is_none());
        assert_eq!(tab_count(&rt), "1");
    }

    #[test]
    fn link_below_an_open_question_moves_no_row() {
        let _scoped = crate::test_paths::scoped();
        for needs_move in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (mut rt, _) = apollo_page(dir.path(), 1320.0);
            if needs_move {
                rt.update(|s, _| {
                    s.tasks.projects = s.tasks.store.assign_meeting("m3", "Beta").unwrap();
                    s.nav.meeting_project.insert("m3".into(), "Beta".into());
                });
            }
            tap(&mut rt, "project-tab-meetings");
            tap(&mut rt, "project-toggle-link-meetings");
            tap(&mut rt, "project-link-meeting-m4");
            let fixed = [
                "project-link-row-m2",
                "project-link-row-m4",
                "project-relink-confirm-m4",
                "project-link-row-m3",
            ];
            let before = fixed.map(|key| rect(&rt, key));
            let (x, y) = rt.find("project-link-meeting-m3").unwrap();
            for _ in 0..2 {
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                settle(&mut rt);
                assert_eq!(fixed.map(|key| rect(&rt, key)), before, "{needs_move}");
            }
            let linked = |rt: &rune::Runtime<State>| {
                let just_linked = &rt.state.project_workspace.just_linked;
                just_linked.iter().cloned().collect::<Vec<_>>()
            };
            if needs_move {
                assert!(linked(&rt).is_empty());
                assert_eq!(rt.state.project_workspace.pending_relinks.len(), 2);
                tap(&mut rt, "project-relink-cancel-m4");
                assert!(rt.find("project-relink-confirm-m4").is_none());
                tap(&mut rt, "project-relink-accept-m3");
            }
            assert_eq!(linked(&rt), ["m3"]);
            assert_eq!(tab_count(&rt), "2");
        }
    }

    const NOTICE_TEST_SCROLL: &str = "project-workspace-scroll";
    const NOTICE_TEST_ROWS: [&str; 5] = [
        "project-meeting-row-m1",
        "project-link-meetings",
        "project-link-row-m2",
        "project-link-row-m4",
        "project-link-row-m3",
    ];

    fn scroll_project_to_end(rt: &mut rune::Runtime<State>, width: f32, case: &str) {
        rt.wheel(width / 2.0, 400.0, -5000.0);
        settle(rt);
        assert!(
            rt.scroll_offset_f64(NOTICE_TEST_SCROLL).unwrap().1 > 0.0,
            "{case}"
        );
    }

    fn assert_rows_still(rt: &rune::Runtime<State>, before: [[f32; 4]; 5], case: &str, when: &str) {
        for (key, was) in NOTICE_TEST_ROWS.into_iter().zip(before) {
            let now = rect(rt, key);
            assert!(
                now.iter().zip(was).all(|(a, b)| (a - b).abs() <= 0.5),
                "{case}, {when}: {key} went from {was:?} to {now:?}"
            );
        }
    }

    fn apollo_picker_case(
        dir: &std::path::Path,
        width: f32,
        at_end: bool,
        case: &str,
    ) -> (rune::Runtime<State>, [[f32; 4]; 5]) {
        let (mut rt, _) = apollo_page_with_text(dir, width);
        tap(&mut rt, "project-tab-meetings");
        tap(&mut rt, "project-toggle-link-meetings");
        if at_end {
            rt.update(|s, _| {
                for n in 0..30 {
                    let id = format!("extra-{n}");
                    s.meetings.insert(0, test_meeting(&id, "Apollo Standup"));
                    s.nav.meeting_project.insert(id, "Apollo".into());
                }
            });
            settle(&mut rt);
            scroll_project_to_end(&mut rt, width, case);
        }
        let before = NOTICE_TEST_ROWS.map(|key| rect(&rt, key));
        (rt, before)
    }

    #[test]
    fn an_action_error_moves_and_covers_no_row_when_it_shows_or_clears() {
        for (width, at_end) in [
            (1280.0, false),
            (1280.0, true),
            (390.0, false),
            (390.0, true),
        ] {
            let _scoped = crate::test_paths::scoped();
            let case = format!("{width} wide, scrolled to the end: {at_end}");
            let dir = tempfile::tempdir().unwrap();
            let (mut rt, before) = apollo_picker_case(dir.path(), width, at_end, &case);
            assert!(rt.find(ACTION_ERROR_KEY).is_none(), "{case}");

            rt.update(|s, _| s.request_unlink_meeting("m4", "Apollo"));
            settle(&mut rt);
            assert_rows_still(&rt, before, &case, "error shown");
            let message = "That meeting is now linked to Beta, not Apollo.";
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.role == "alert" && e.text.as_deref() == Some(message)),
                "{case}"
            );
            let error = rect(&rt, ACTION_ERROR_KEY);
            let page = rect(&rt, NOTICE_TEST_SCROLL);
            assert!(error[1] >= page[1] + page[3], "{case}");
            assert!(
                error[1] + error[3] <= rect(&rt, "ask-pill")[1],
                "{case}: the error covers the Ask bar"
            );
            assert!(error[0] >= 0.0 && error[0] + error[2] <= width, "{case}");
            let last = rect(&rt, "project-link-row-m3");
            assert!(last[1] + last[3] <= page[1] + page[3], "{case}");
            if at_end {
                scroll_project_to_end(&mut rt, width, &case);
                assert_rows_still(&rt, before, &case, "scrolled again");
            }

            tap(&mut rt, "project-link-meeting-m2");
            assert!(rt.find("project-just-linked-m2").is_some(), "{case}");
            assert!(rt.find(ACTION_ERROR_KEY).is_none(), "{case}");
            assert!(rt.find(ACTION_ERROR_BAND).is_none(), "{case}");
            assert_rows_still(&rt, before, &case, "error cleared");
        }
    }

    #[test]
    fn general_notices_share_the_error_band_and_move_no_row() {
        const PROJECT_MSG: &str = "Could not create the project. Try again.";
        const TASK_MSG: &str = "Could not save. Your changes are kept. Try again.";
        const ACTION_MSG: &str = "That meeting is now linked to Beta, not Apollo.";

        for (width, at_end) in [
            (1280.0, false),
            (1280.0, true),
            (390.0, false),
            (390.0, true),
        ] {
            let _scoped = crate::test_paths::scoped();
            let case = format!("{width} wide, scrolled to the end: {at_end}");
            let dir = tempfile::tempdir().unwrap();
            let (mut rt, before) = apollo_picker_case(dir.path(), width, at_end, &case);
            let assert_band = |rt: &rune::Runtime<State>,
                               shown: &[(&str, &str, bool)],
                               when: &str| {
                let page = rect(rt, NOTICE_TEST_SCROLL);
                let ask = rect(rt, "ask-pill");
                let elements = rt.elements();
                for &(key, msg, dismissible) in shown {
                    let card = rect(rt, key);
                    assert!(card[2] > 0.0 && card[3] > 0.0, "{case}, {when}: {key}");
                    assert!(
                        card[0] >= 0.0 && card[0] + card[2] <= width,
                        "{case}, {when}: {key} overflows width {width}: {card:?}"
                    );
                    assert!(
                        card[1] >= page[1] + page[3],
                        "{case}, {when}: {key} sits inside the scroll area"
                    );
                    assert!(
                        card[1] + card[3] <= ask[1],
                        "{case}, {when}: {key} covers the Ask bar"
                    );
                    let alert = elements
                        .iter()
                        .find(|e| !e.exiting && e.role == "alert" && e.text.as_deref() == Some(msg))
                        .unwrap_or_else(|| panic!("{case}, {when}: missing alert text for {key}"));
                    assert!(
                        alert.rect[0] >= card[0] - 0.5
                            && alert.rect[0] + alert.rect[2] <= card[0] + card[2] + 0.5
                            && alert.rect[1] >= card[1] - 0.5
                            && alert.rect[1] + alert.rect[3] <= card[1] + card[3] + 0.5,
                        "{case}, {when}: alert text escapes {key}: {:?} vs {card:?}",
                        alert.rect
                    );
                    if dismissible {
                        let dismiss_key = format!("{key}-dismiss");
                        let dismiss = rect(rt, &dismiss_key);
                        assert!(
                            dismiss[0] >= card[0] - 0.5
                                && dismiss[0] + dismiss[2] <= card[0] + card[2] + 0.5
                                && dismiss[1] >= card[1] - 0.5
                                && dismiss[1] + dismiss[3] <= card[1] + card[3] + 0.5,
                            "{case}, {when}: dismiss escapes {key}: {dismiss:?} vs {card:?}"
                        );
                        assert!(
                            alert.rect[0] + alert.rect[2] <= dismiss[0] + 0.5,
                            "{case}, {when}: text overlaps Dismiss in {key}: {:?} vs {dismiss:?}",
                            alert.rect
                        );
                        let btn = elements
                            .iter()
                            .find(|e| !e.exiting && e.key.as_deref() == Some(dismiss_key.as_str()))
                            .unwrap_or_else(|| panic!("{case}, {when}: missing {dismiss_key}"));
                        assert_eq!(btn.role, "button", "{case}, {when}");
                        assert_eq!(
                            btn.accessible_name.as_deref(),
                            Some("Dismiss"),
                            "{case}, {when}"
                        );
                    }
                }
                for pair in shown.windows(2) {
                    let above = rect(rt, pair[0].0);
                    let below = rect(rt, pair[1].0);
                    let gap = below[1] - (above[1] + above[3]);
                    assert!(
                        (gap - Space::X8).abs() <= 0.5,
                        "{case}, {when}: gap between {} and {} was {gap}",
                        pair[0].0,
                        pair[1].0
                    );
                }
                let last = rect(rt, "project-link-row-m3");
                assert!(
                    last[1] + last[3] <= page[1] + page[3],
                    "{case}, {when}: last row {last:?} is covered by band below {page:?}"
                );
            };

            rt.update(|s, _| s.notice = Some(PROJECT_MSG.into()));
            settle(&mut rt);
            assert_rows_still(&rt, before, &case, "project notice shown");
            assert_band(
                &rt,
                &[(PROJECT_NOTICE_KEY, PROJECT_MSG, true)],
                "project notice shown",
            );
            if at_end {
                scroll_project_to_end(&mut rt, width, &case);
                assert_rows_still(&rt, before, &case, "project notice scrolled again");
            }
            tap(&mut rt, "project-notice-dismiss");
            assert!(rt.state.notice.is_none(), "{case}");
            assert!(rt.find(PROJECT_NOTICE_KEY).is_none(), "{case}");
            assert!(rt.find(ACTION_ERROR_BAND).is_none(), "{case}");
            assert_rows_still(&rt, before, &case, "project notice dismissed");

            rt.update(|s, _| s.tasks.notice = Some(TASK_MSG.into()));
            settle(&mut rt);
            assert_rows_still(&rt, before, &case, "task notice shown");
            assert_band(
                &rt,
                &[(PROJECT_TASK_NOTICE_KEY, TASK_MSG, true)],
                "task notice shown",
            );
            if at_end {
                scroll_project_to_end(&mut rt, width, &case);
                assert_rows_still(&rt, before, &case, "task notice scrolled again");
            }
            tap(&mut rt, "project-task-notice-dismiss");
            assert!(rt.state.tasks.notice.is_none(), "{case}");
            assert!(rt.find(PROJECT_TASK_NOTICE_KEY).is_none(), "{case}");
            assert!(rt.find(ACTION_ERROR_BAND).is_none(), "{case}");
            assert_rows_still(&rt, before, &case, "task notice dismissed");

            rt.update(|s, _| {
                s.notice = Some(PROJECT_MSG.into());
                s.tasks.notice = Some(TASK_MSG.into());
            });
            settle(&mut rt);
            assert_rows_still(&rt, before, &case, "both general notices shown");
            assert_band(
                &rt,
                &[
                    (PROJECT_NOTICE_KEY, PROJECT_MSG, true),
                    (PROJECT_TASK_NOTICE_KEY, TASK_MSG, true),
                ],
                "both general notices shown",
            );
            if at_end {
                scroll_project_to_end(&mut rt, width, &case);
                assert_rows_still(&rt, before, &case, "both general notices scrolled again");
            }
            tap(&mut rt, "project-notice-dismiss");
            assert!(rt.state.notice.is_none(), "{case}");
            assert_eq!(rt.state.tasks.notice.as_deref(), Some(TASK_MSG), "{case}");
            assert!(rt.find(PROJECT_NOTICE_KEY).is_none(), "{case}");
            assert_rows_still(&rt, before, &case, "first of two notices dismissed");
            assert_band(
                &rt,
                &[(PROJECT_TASK_NOTICE_KEY, TASK_MSG, true)],
                "first of two notices dismissed",
            );
            tap(&mut rt, "project-task-notice-dismiss");
            assert!(rt.state.tasks.notice.is_none(), "{case}");
            assert!(rt.find(ACTION_ERROR_BAND).is_none(), "{case}");
            assert_rows_still(&rt, before, &case, "second of two notices dismissed");

            rt.update(|s, _| {
                s.notice = Some(PROJECT_MSG.into());
                s.tasks.notice = Some(TASK_MSG.into());
                s.request_unlink_meeting("m4", "Apollo");
            });
            settle(&mut rt);
            assert_rows_still(&rt, before, &case, "all three notices shown");
            assert_band(
                &rt,
                &[
                    (PROJECT_NOTICE_KEY, PROJECT_MSG, true),
                    (PROJECT_TASK_NOTICE_KEY, TASK_MSG, true),
                    (ACTION_ERROR_KEY, ACTION_MSG, false),
                ],
                "all three notices shown",
            );
            let elements = rt.elements();
            let look_of = |key: &str| {
                let e = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("{case}: missing {key}"));
                (e.fill, e.radius)
            };
            let action_look = look_of(ACTION_ERROR_KEY);
            assert_eq!(look_of(PROJECT_NOTICE_KEY), action_look, "{case}");
            assert_eq!(look_of(PROJECT_TASK_NOTICE_KEY), action_look, "{case}");
            if at_end {
                scroll_project_to_end(&mut rt, width, &case);
                assert_rows_still(&rt, before, &case, "all three notices scrolled again");
            }

            tap(&mut rt, "project-task-notice-dismiss");
            assert!(rt.state.tasks.notice.is_none(), "{case}");
            assert_eq!(rt.state.notice.as_deref(), Some(PROJECT_MSG), "{case}");
            assert!(rt.state.project_workspace.action_error.is_some(), "{case}");
            assert_rows_still(&rt, before, &case, "middle of three notices dismissed");
            assert_band(
                &rt,
                &[
                    (PROJECT_NOTICE_KEY, PROJECT_MSG, true),
                    (ACTION_ERROR_KEY, ACTION_MSG, false),
                ],
                "middle of three notices dismissed",
            );

            tap(&mut rt, "project-notice-dismiss");
            assert!(rt.state.notice.is_none(), "{case}");
            assert!(rt.state.project_workspace.action_error.is_some(), "{case}");
            assert_rows_still(&rt, before, &case, "first of three notices dismissed");
            assert_band(
                &rt,
                &[(ACTION_ERROR_KEY, ACTION_MSG, false)],
                "first of three notices dismissed",
            );

            tap(&mut rt, "project-link-meeting-m2");
            assert!(rt.find("project-just-linked-m2").is_some(), "{case}");
            assert!(rt.find(ACTION_ERROR_KEY).is_none(), "{case}");
            assert!(rt.find(ACTION_ERROR_BAND).is_none(), "{case}");
            assert_rows_still(&rt, before, &case, "all three notices cleared");
        }
    }

    #[test]
    fn a_project_visit_keeps_the_question_and_the_chosen_scope() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, apollo) = apollo_page(dir.path(), 1320.0);
        let beta = core::areas::project_id("Beta");
        let ada = AskScope::Person("Ada".into());
        rt.update(|s, _| {
            s.go_meetings();
            s.set_ask_target(ada.clone());
            s.question = TextEdit::new("What did we");
        });
        let shown = |rt: &rune::Runtime<State>| {
            assert_eq!(rt.state.question.text, "What did we");
            rt.state.active_scoped_ask().cloned()
        };
        for id in [&apollo, &beta] {
            rt.update(|s, _| s.open_project_detail(Some(id.clone())));
            settle(&mut rt);
            assert_eq!(shown(&rt), Some(AskScope::Project(id.clone())));
        }
        rt.update(|s, _| s.go_meetings());
        settle(&mut rt);
        assert_eq!(shown(&rt), Some(ada.clone()));

        let team = AskScope::Team("Design".into());
        for (choice, kept) in [(team.clone(), Some(team)), (AskScope::AllMeetings, None)] {
            rt.update(|s, _| {
                s.set_ask_target(ada.clone());
                s.open_project_detail(Some(apollo.clone()));
                s.set_ask_target(choice);
                s.go_home();
            });
            settle(&mut rt);
            assert_eq!(shown(&rt), kept);
        }
    }

    #[test]
    fn a_project_page_sets_the_ask_bar_to_its_project_until_it_is_left() {
        let _scoped = crate::test_paths::scoped();
        for width in [1320.0, 390.0] {
            let dir = tempfile::tempdir().unwrap();
            let (mut rt, id) = apollo_page(dir.path(), width);
            let project = AskScope::Project(id.clone());
            assert_eq!(rt.state.active_scoped_ask(), Some(&project));
            assert!(rt.find("ask-overlay").is_some(), "{width}");
            assert!(rt.find("ask-input").is_some(), "{width}");
            assert!(rt.find("ask-mic").is_none(), "{width}");

            rt.update(|s, _| s.open_projects());
            settle(&mut rt);
            assert_eq!(rt.state.active_scoped_ask(), None);
            assert!(rt.find("ask-input").is_some(), "{width}");
            assert!(rt.find("ask-mic").is_none(), "{width}");

            rt.update(|s, _| s.open_project_detail(Some(id.clone())));
            assert_eq!(rt.state.active_scoped_ask(), Some(&project));
            rt.update(|s, tx| s.select("m1", tx));
            assert_eq!(rt.state.active_scoped_ask(), None);

            let person = AskScope::Person("Ada".into());
            rt.update(|s, _| {
                s.open_project_detail(Some(id.clone()));
                s.set_ask_target(person.clone());
                s.go_meetings();
            });
            assert_eq!(rt.state.active_scoped_ask(), Some(&person));
            rt.update(|s, _| {
                s.set_ask_target(project.clone());
                s.go_home();
            });
            assert_eq!(rt.state.active_scoped_ask(), Some(&project));
        }
    }

    fn project_page_fixture(
        dir: &std::path::Path,
        name: &str,
        area_name: Option<&str>,
        (meeting_count, task_count, decision_count): (usize, usize, usize),
        width: f32,
        mode: core::ThemeMode,
    ) -> rune::Runtime<State> {
        let dev = serde_json::json!({"id": "9".repeat(32), "name": "dev-9"});
        std::fs::write(dir.join("device.json"), serde_json::to_vec(&dev).unwrap()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.hex_open = false;
        state.config.features.projects = true;
        state.theme_mode = mode;

        state.tasks.projects = state.tasks.store.add_project(name).unwrap();
        state.tasks.names = core::project_names(&state.tasks.projects, &state.tasks.all);
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();
        let id = core::areas::project_id(name);
        if let Some(area) = area_name {
            let area_id = "area-demo".to_string();
            state.areas.catalog.areas.insert(
                area_id.clone(),
                core::areas::Area {
                    schema_version: 1,
                    id: area_id.clone(),
                    name: area.to_string(),
                    aliases: Default::default(),
                    status: core::areas::Status::Active,
                    extra: Default::default(),
                },
            );
            state.areas.catalog.projects.insert(
                id.clone(),
                core::areas::Project {
                    schema_version: 1,
                    id: id.clone(),
                    name: name.to_string(),
                    area_id: Some(area_id),
                    status: core::areas::Status::Active,
                    converted_to: None,
                    extra: Default::default(),
                },
            );
        }

        let total_meetings = meeting_count.max(usize::from(decision_count > 0));
        for i in 0..total_meetings {
            let mid = format!("m-{i}");
            let mut meeting = test_meeting(&mid, &format!("Sync {i}"));
            meeting.summary.people.push(format!("Person {i}"));
            if i == 0 {
                for q in 0..decision_count {
                    meeting.summary.to_settle.push(core::Unsettled {
                        question: format!("Open item {q}"),
                        waits_on: None,
                    });
                }
            }
            state.meetings.push(meeting);
            state.nav.meeting_project.insert(mid, name.into());
        }
        state.nav.project_counts.insert(name.into(), total_meetings);

        for i in 0..task_count {
            state.tasks.all.push(TaskItem {
                meeting_id: "m-0".into(),
                meeting_title: "Sync 0".into(),
                meeting_date: None,
                meeting_rank: 0,
                index: i,
                task: format!("Follow up item {i}"),
                stable_id: format!("task-{i}"),
                title: format!("Follow up item {i}"),
                description: String::new(),
                status: core::TaskStatus::Todo,
                waiting_on: None,
                waiting_label: None,
                subtasks: Vec::new(),
                team: String::new(),
                owner: None,
                due: None,
                due_date: None,
                due_default: false,
                stamp: None,
                project: name.into(),
                area_id: None,
                mine: None,
                done: false,
                edited: false,
                manual: false,
            });
        }

        state.open_project_detail(Some(id));
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (width, 900.0),
            rune::Env::new(mode == core::ThemeMode::Dark, 1.0),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        rt.set_tab_visits_controls(true);
        settle(&mut rt);
        rt.frame(0.0);
        rt
    }

    fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] - 0.5
            && b[0] < a[0] + a[2] - 0.5
            && a[1] < b[1] + b[3] - 0.5
            && b[1] < a[1] + a[3] - 0.5
    }

    fn inside_horizontal(inner: [f32; 4], outer: [f32; 4]) -> bool {
        inner[0] >= outer[0] - 0.5 && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
    }

    fn assert_context(
        rt: &rune::Runtime<State>,
        description: bool,
        instructions: bool,
        width: f32,
    ) {
        assert_eq!(
            rt.find("project-context-card").is_some(),
            description || instructions
        );
        let elements = rt.elements();
        for (text, visible) in [
            ("Project context", true),
            ("Edit context", true),
            ("Launch plan", description),
            ("Ask & Chat instructions", instructions),
            ("Cite dates", instructions),
            ("No description added yet.", false),
            (
                "Add instructions here to guide Ask and Chats whenever scoped to this project.",
                false,
            ),
            ("Discard me", false),
        ] {
            let line = elements
                .iter()
                .find(|e| !e.exiting && e.text.as_deref() == Some(text));
            assert_eq!(line.is_some(), visible, "{text} at {width}");
            if let Some(line) = line {
                assert!(
                    !line.text_cut && inside_horizontal(line.rect, [0.0, 0.0, width, 900.0]),
                    "{text} at {width}: {:?}",
                    line.rect
                );
            }
        }
    }

    fn save_context_fields(rt: &mut rune::Runtime<State>, description: &str, instructions: &str) {
        rt.update(|s, _| {
            s.project_workspace.description_input = TextEdit::new(description);
            s.project_workspace.instructions_input = TextEdit::new(instructions);
        });
        settle(rt);
        tap(rt, "project-context-save");
        let deadline = Instant::now() + Duration::from_secs(10);
        while rt.state.project_workspace.pending_save_id.is_some() || rt.state.areas.refresh_pending
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let event = rt
                .state
                .events_rx
                .recv_timeout(remaining)
                .expect("context save and catalog refresh");
            rt.update(|s, _| s.apply_event(event));
        }
        settle(rt);
        assert!(!rt.state.project_workspace.editing_context);
    }

    #[test]
    fn overview_context_shows_only_saved_fields_and_keeps_edit_accessible() {
        for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
            for width in [360.0, 1320.0] {
                let _scoped = crate::test_paths::scoped();
                let dir = tempfile::tempdir().unwrap();
                let mut rt =
                    project_page_fixture(dir.path(), "Apollo", None, (0, 0, 0), width, mode);
                for (description, instructions, next_desc, next_instr) in [
                    (false, false, "Launch plan", "  "),
                    (true, false, "Launch plan", "Cite dates"),
                    (true, true, "  ", "Cite dates"),
                    (false, true, " ", " "),
                ] {
                    assert_context(&rt, description, instructions, width);
                    tap(&mut rt, "project-context-edit");
                    assert!(rt.find("project-context-editor").is_some());
                    rt.update(|s, _| {
                        s.project_workspace.description_input = TextEdit::new("Discard me")
                    });
                    settle(&mut rt);
                    tap(&mut rt, "project-context-cancel");
                    assert_context(&rt, description, instructions, width);

                    rt.update(|_, tx| tx.focus("project-tab-decisions", true));
                    settle(&mut rt);
                    for _ in 0..16 {
                        rt.key(rune::Key::Tab.into());
                        settle(&mut rt);
                        let mut focused = false;
                        rt.update(|_, tx| focused = tx.focused() == Some("project-context-edit"));
                        if focused {
                            break;
                        }
                    }
                    rt.update(|_, tx| assert_eq!(tx.focused(), Some("project-context-edit")));
                    rt.key(rune::Key::Enter.into());
                    settle(&mut rt);
                    assert!(rt.find("project-context-editor").is_some());
                    save_context_fields(&mut rt, next_desc, next_instr);
                }
                assert_context(&rt, false, false, width);
            }
        }
    }

    #[test]
    fn three_digit_project_stats_fit_one_equal_row() {
        for width in [360.0, 390.0, 1320.0] {
            let _scoped = crate::test_paths::scoped();
            let dir = tempfile::tempdir().unwrap();
            let rt = project_page_fixture(
                dir.path(),
                "Northwind",
                None,
                (128, 128, 128),
                width,
                core::ThemeMode::Light,
            );
            let page = rect(&rt, "project-workspace");
            let first = rect(&rt, "project-stat-Meetings");
            let elements = rt.elements();
            let mut right = page[0];
            for label in ["Meetings", "Open tasks", "Decisions", "People"] {
                let key = format!("project-stat-{label}");
                let card = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
                    .unwrap();
                let [x, y, w, _] = card.rect;
                assert!(
                    inside_horizontal(card.rect, page) && x >= right - 0.5,
                    "{width} {label}"
                );
                assert!(
                    (y - first[1]).abs() <= 0.5 && (w - first[2]).abs() <= 0.5,
                    "{width} {label}"
                );
                right = x + w;
                let prefix = format!("{}/", card.path);
                for text in [label, "128"] {
                    let line = elements
                        .iter()
                        .find(|e| {
                            !e.exiting
                                && e.path.starts_with(&prefix)
                                && e.text.as_deref() == Some(text)
                        })
                        .unwrap();
                    assert!(
                        !line.text_cut && inside_horizontal(line.rect, card.rect),
                        "{width} {text}"
                    );
                }
            }
        }
    }

    #[test]
    fn long_project_titles_and_two_digit_tabs_fit_without_overflow() {
        const NAME_40: &str = "Meadowlark onboarding and pricing review";
        const NAME_98: &str = "Meadowlark customer onboarding and pricing review for the second half of 2026 with legal and audit";
        const WORD_60: &str = "Meadowlarkonboardingandpricingreviewforthesecondhalfoftwenty";
        assert_eq!(NAME_40.chars().count(), 40);
        assert_eq!(NAME_98.chars().count(), 98);
        assert_eq!(WORD_60.chars().count(), 60);

        let cases = [
            ("40-char", NAME_40, Some("Operations"), (12, 11, 10)),
            ("98-char", NAME_98, Some("Operations"), (12, 11, 10)),
            ("60-word", WORD_60, Some("Operations"), (1, 1, 1)),
        ];
        for (label, name, area, counts) in cases {
            for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
                for width in [360.0_f32, 390.0_f32, 1280.0_f32] {
                    let _scoped = crate::test_paths::scoped();
                    let case = format!("{label} {mode:?} {width}");
                    let dir = tempfile::tempdir().unwrap();
                    let mut rt = project_page_fixture(dir.path(), name, area, counts, width, mode);

                    let warnings = rt.overflow_warnings();
                    assert!(warnings.is_empty(), "{case}: {warnings:?}");

                    let page = rect(&rt, "project-workspace");
                    assert!(
                        page[0] >= -0.5 && page[0] + page[2] <= width + 0.5,
                        "{case}: page {page:?}"
                    );

                    let elements = rt.elements();
                    let title = elements
                        .iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some("project-detail-title"))
                        .unwrap_or_else(|| panic!("{case}: missing title"));
                    assert_eq!(title.text.as_deref(), Some(name), "{case}");
                    assert!(!title.text_cut, "{case}: title was cut");
                    assert!(!title.truncate, "{case}: title truncates");
                    assert_eq!(
                        title
                            .text_style
                            .as_ref()
                            .map(|st| (st.size, st.line_height)),
                        Some((theme::PAGE_TITLE, 32.0)),
                        "{case}"
                    );
                    assert!(
                        inside_horizontal(title.rect, page),
                        "{case}: title {:?} outside page {page:?}",
                        title.rect
                    );
                    let must_wrap = width < 1280.0 || name.chars().count() == 98;
                    if must_wrap {
                        assert!(
                            title.rect[3] >= 64.0 - 0.5,
                            "{case}: expected multi-line title, got {:?}",
                            title.rect
                        );
                    }

                    let dot_rect = rect(&rt, "project-detail-dot");
                    assert_eq!(
                        (dot_rect[2], dot_rect[3]),
                        (Space::X10, Space::X10),
                        "{case}"
                    );
                    assert!(
                        (dot_rect[0] - page[0]).abs() <= 0.5,
                        "{case}: dot {dot_rect:?} vs page {page:?}"
                    );
                    assert!(
                        (dot_rect[1] - (title.rect[1] + Space::X11)).abs() <= 0.5,
                        "{case}: dot {dot_rect:?} not level with first line {:?}",
                        title.rect
                    );
                    assert!(
                        !rects_overlap(dot_rect, title.rect),
                        "{case}: dot {dot_rect:?} overlaps title {:?}",
                        title.rect
                    );

                    let area_rect = rect(&rt, "project-detail-area");
                    assert_eq!(area_rect[3], Size::CHIP, "{case}");
                    assert!(
                        inside_horizontal(area_rect, page),
                        "{case}: area {area_rect:?} outside page {page:?}"
                    );
                    assert!(
                        !rects_overlap(area_rect, title.rect),
                        "{case}: area {area_rect:?} overlaps title {:?}",
                        title.rect
                    );
                    if title.rect[3] > 32.0 + 0.5 {
                        assert!(
                            area_rect[1] >= title.rect[1] + title.rect[3] - 0.5,
                            "{case}: chip {area_rect:?} should sit below wrapped title {:?}",
                            title.rect
                        );
                    }

                    let title_row_rect = rect(&rt, "project-detail-title-row");
                    for btn_key in ["project-detail-pin", "project-detail-ask"] {
                        let btn = rect(&rt, btn_key);
                        assert_eq!(btn[3], Size::CONTROL, "{case}: {btn_key}");
                        assert!(
                            inside_horizontal(btn, page),
                            "{case}: {btn_key} {btn:?} outside page {page:?}"
                        );
                        assert!(
                            btn[1] >= title_row_rect[1] + title_row_rect[3] - 0.5,
                            "{case}: {btn_key} {btn:?} overlaps title row {title_row_rect:?}"
                        );
                        assert!(!rects_overlap(btn, title.rect), "{case}: {btn_key}");
                        assert!(!rects_overlap(btn, area_rect), "{case}: {btn_key}");
                    }

                    let tab_keys = [
                        "project-tab-overview",
                        "project-tab-meetings",
                        "project-tab-tasks",
                        "project-tab-decisions",
                    ];
                    let tab_rects = tab_keys.map(|key| rect(&rt, key));
                    for (key, tab_rect) in tab_keys.iter().zip(tab_rects) {
                        assert_eq!(tab_rect[3], Size::CONTROL, "{case}: {key}");
                        assert!(
                            inside_horizontal(tab_rect, page),
                            "{case}: {key} {tab_rect:?} outside page {page:?}"
                        );
                        assert!(
                            tab_rect[0] + tab_rect[2] <= width + 0.5,
                            "{case}: {key} {tab_rect:?} overflows width {width}"
                        );
                    }
                    for (i, &a) in tab_rects.iter().enumerate() {
                        for (j, &b) in tab_rects.iter().enumerate().skip(i + 1) {
                            assert!(
                                !rects_overlap(a, b),
                                "{case}: tabs {i} and {j} overlap: {a:?} vs {b:?}"
                            );
                        }
                    }
                    if width == 360.0 && counts.0 >= 10 && counts.1 >= 10 && counts.2 >= 10 {
                        assert!(
                            tab_rects[3][1] >= tab_rects[0][1] + Size::CONTROL,
                            "{case}: expected tabs to wrap at 360 px: {tab_rects:?}"
                        );
                    }

                    for (key, expected_tab) in [
                        ("project-tab-meetings", ProjectTab::Meetings),
                        ("project-tab-tasks", ProjectTab::Tasks),
                        ("project-tab-decisions", ProjectTab::Decisions),
                        ("project-tab-overview", ProjectTab::Overview),
                    ] {
                        tap(&mut rt, key);
                        assert_eq!(
                            rt.state.project_workspace.tab, expected_tab,
                            "{case}: {key}"
                        );
                    }

                    rt.update(|_, tx| tx.focus("project-tab-overview", true));
                    settle(&mut rt);
                    for next_key in [
                        "project-tab-meetings",
                        "project-tab-tasks",
                        "project-tab-decisions",
                    ] {
                        rt.key(rune::Key::Tab.into());
                        settle(&mut rt);
                        rt.update(|_, tx| {
                            assert_eq!(tx.focused(), Some(next_key), "{case}: tab focus");
                        });
                    }
                    rt.key(rune::Key::Text(" ".into()).into());
                    settle(&mut rt);
                    assert_eq!(
                        rt.state.project_workspace.tab,
                        ProjectTab::Decisions,
                        "{case}: space activates focused tab"
                    );

                    tap(&mut rt, "project-detail-ask");
                    assert!(rt.state.question.focused, "{case}: Ask button");
                }
            }
        }
    }

    #[test]
    fn short_project_title_and_one_digit_tabs_keep_exact_positions() {
        const SHORT_NAME: &str = "Bramble";
        for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
            for width in [360.0_f32, 390.0_f32, 1280.0_f32] {
                let _scoped = crate::test_paths::scoped();
                let case = format!("short {mode:?} {width}");
                let dir = tempfile::tempdir().unwrap();
                let mut rt = project_page_fixture(
                    dir.path(),
                    SHORT_NAME,
                    Some("Ops"),
                    (2, 3, 4),
                    width,
                    mode,
                );

                let warnings = rt.overflow_warnings();
                assert!(warnings.is_empty(), "{case}: {warnings:?}");

                let (expected_page_x, expected_page_w) = if width < 780.0 {
                    (16.0_f32, width - 32.0)
                } else {
                    let pane_x = f32::from(core::DEFAULT_SIDEBAR_WIDTH) + 1.0;
                    let pane_w = width - pane_x;
                    let frame_x = pane_x + (pane_w - Size::PAGE_MAX) / 2.0;
                    (
                        frame_x + Size::PAGE_GUTTER,
                        Size::PAGE_MAX - 2.0 * Size::PAGE_GUTTER,
                    )
                };
                let page = rect(&rt, "project-workspace");
                assert!(
                    (page[0] - expected_page_x).abs() <= 0.5
                        && (page[1] - 48.0).abs() <= 0.5
                        && (page[2] - expected_page_w).abs() <= 0.5,
                    "{case}: page {page:?} vs ({expected_page_x}, 48.0, {expected_page_w})"
                );

                let crumb = rect(&rt, "project-breadcrumb-back");
                assert!(
                    (crumb[1] - 48.0).abs() <= 0.5 && (crumb[3] - 16.0).abs() <= 0.5,
                    "{case}: breadcrumb {crumb:?}"
                );

                let title_y = 78.0_f32;
                let elements = rt.elements();
                let title = elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("project-detail-title"))
                    .unwrap_or_else(|| panic!("{case}: missing title"));
                assert_eq!(title.text.as_deref(), Some(SHORT_NAME), "{case}");
                assert!(!title.text_cut, "{case}: short title was cut");
                assert_eq!(
                    title
                        .text_style
                        .as_ref()
                        .map(|st| (st.size, st.line_height)),
                    Some((theme::PAGE_TITLE, 32.0)),
                    "{case}"
                );
                let dot_rect = rect(&rt, "project-detail-dot");
                let title_rect = title.rect;
                let area_rect = rect(&rt, "project-detail-area");
                let pin_rect = rect(&rt, "project-detail-pin");
                let ask_rect = rect(&rt, "project-detail-ask");

                assert!(
                    (dot_rect[0] - page[0]).abs() <= 0.5
                        && (dot_rect[1] - (title_y + 11.0)).abs() <= 0.5
                        && dot_rect[2] == 10.0
                        && dot_rect[3] == 10.0,
                    "{case}: dot {dot_rect:?}"
                );
                assert!(
                    (title_rect[0] - (page[0] + 20.0)).abs() <= 0.5
                        && (title_rect[1] - title_y).abs() <= 0.5
                        && (title_rect[3] - 32.0).abs() <= 0.5,
                    "{case}: title {title_rect:?}"
                );
                assert!(
                    (area_rect[0] - (title_rect[0] + title_rect[2] + 10.0)).abs() <= 0.5
                        && (area_rect[1] - (title_y + 3.0)).abs() <= 0.5
                        && (area_rect[3] - 26.0).abs() <= 0.5,
                    "{case}: area {area_rect:?}"
                );
                assert!(
                    (pin_rect[0] - page[0]).abs() <= 0.5
                        && (pin_rect[1] - 118.0).abs() <= 0.5
                        && (pin_rect[3] - 28.0).abs() <= 0.5,
                    "{case}: pin {pin_rect:?}"
                );
                assert!(
                    (ask_rect[0] - (pin_rect[0] + pin_rect[2] + 8.0)).abs() <= 0.5
                        && (ask_rect[1] - 118.0).abs() <= 0.5
                        && (ask_rect[3] - 28.0).abs() <= 0.5,
                    "{case}: ask {ask_rect:?}"
                );

                let tab_keys = [
                    "project-tab-overview",
                    "project-tab-meetings",
                    "project-tab-tasks",
                    "project-tab-decisions",
                ];
                let tab_rects = tab_keys.map(|key| rect(&rt, key));
                assert!(
                    (tab_rects[0][0] - page[0]).abs() <= 0.5,
                    "{case}: first tab {:?}",
                    tab_rects[0]
                );
                for (key, r) in tab_keys.iter().zip(tab_rects) {
                    assert!(
                        (r[1] - 174.0).abs() <= 0.5 && (r[3] - 28.0).abs() <= 0.5,
                        "{case}: {key} {r:?}"
                    );
                    assert!(inside_horizontal(r, page), "{case}: {key} {r:?}");
                }
                for pair in tab_rects.windows(2) {
                    assert!(
                        (pair[1][0] - (pair[0][0] + pair[0][2]) - Space::X2).abs() <= 0.5,
                        "{case}: tab gap {:?} -> {:?}",
                        pair[0],
                        pair[1]
                    );
                }

                for (key, expected_tab) in [
                    ("project-tab-meetings", ProjectTab::Meetings),
                    ("project-tab-tasks", ProjectTab::Tasks),
                    ("project-tab-decisions", ProjectTab::Decisions),
                    ("project-tab-overview", ProjectTab::Overview),
                ] {
                    tap(&mut rt, key);
                    assert_eq!(
                        rt.state.project_workspace.tab, expected_tab,
                        "{case}: {key}"
                    );
                }
            }
        }
    }

    fn relink_scroll_fixture(
        dir: &std::path::Path,
        size: (f32, f32),
        filler_before: usize,
    ) -> rune::Runtime<State> {
        let dev = serde_json::json!({"id": "a".repeat(32), "name": "dev-a"});
        std::fs::write(dir.join("device.json"), serde_json::to_vec(&dev).unwrap()).unwrap();
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.hex_open = false;
        state.config.features.projects = true;
        state.theme_mode = core::ThemeMode::Dark;

        let _ = state.tasks.store.add_project("Apollo").unwrap();
        let _ = state.tasks.store.add_project("Bramble").unwrap();
        state.tasks.projects = state
            .tasks
            .store
            .assign_meeting("m-move", "Apollo")
            .unwrap();
        state.tasks.names = core::project_names(&state.tasks.projects, &state.tasks.all);
        state.areas.catalog = state.tasks.projects.area_catalog().unwrap();

        let started = Some(chrono::Local::now());
        for i in 0..filler_before {
            let mut meeting = test_meeting(&format!("m-fill-{i}"), &format!("Design sync {i}"));
            meeting.started = started;
            state.meetings.push(meeting);
        }
        let mut target = test_meeting("m-move", "Hiring plan check-in");
        target.started = started;
        state.meetings.push(target);
        state
            .nav
            .meeting_project
            .insert("m-move".into(), "Apollo".into());

        let bramble = core::areas::project_id("Bramble");
        state.open_project_detail(Some(bramble));
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            size,
            rune::Env::new(true, 1.0),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        settle(&mut rt);

        let open_control = |rt: &mut rune::Runtime<State>, key: &str| {
            let page = rect(rt, PROJECT_SCROLL);
            let target = rect(rt, key);
            if target[1] < page[1] || target[1] + target[3] > page[1] + page[3] {
                rt.update(|_, tx| tx.scroll_into_view_in(PROJECT_SCROLL, key));
                settle(rt);
            }
            tap_visible(rt, key);
        };
        open_control(&mut rt, "project-tab-meetings");
        open_control(&mut rt, "project-toggle-link-meetings");
        rt
    }

    fn tap_visible(rt: &mut rune::Runtime<State>, key: &str) {
        let target = rect(rt, key);
        let page = rect(rt, PROJECT_SCROLL);
        let top = target[1].max(page[1]);
        let bottom = (target[1] + target[3]).min(page[1] + page[3]);
        assert!(
            bottom > top + 1.0,
            "{key} {target:?} has no visible slice inside {page:?}"
        );
        let x = target[0] + target[2] * 0.5;
        let y = (top + bottom) * 0.5;
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn scroll_y(rt: &rune::Runtime<State>) -> f64 {
        rt.scroll_offset_f64(PROJECT_SCROLL).unwrap().1
    }

    fn assert_inside_view(rt: &rune::Runtime<State>, key: &str, case: &str) {
        let box_rect = rect(rt, key);
        let page = rect(rt, PROJECT_SCROLL);
        let ask = rect(rt, "ask-pill");
        assert!(
            box_rect[1] >= page[1] - 0.5 && box_rect[1] + box_rect[3] <= page[1] + page[3] + 0.5,
            "{case}: {key} {box_rect:?} is outside visible page {page:?}"
        );
        assert!(
            box_rect[1] + box_rect[3] <= ask[1] + 0.5,
            "{case}: {key} {box_rect:?} overlaps Ask bar {ask:?}"
        );
    }

    fn assert_relink_buttons_in_view(rt: &rune::Runtime<State>, case: &str) {
        assert_inside_view(rt, "project-relink-accept-m-move", case);
        assert_inside_view(rt, "project-relink-cancel-m-move", case);
    }

    fn wheel_project(rt: &mut rune::Runtime<State>, dy: f32) {
        let page = rect(rt, PROJECT_SCROLL);
        rt.wheel(page[0] + page[2] * 0.5, page[1] + page[3] * 0.5, dy);
        settle(rt);
    }

    #[test]
    fn move_meeting_confirmation_scrolls_into_view_at_bottom_edge_and_stays_put_when_visible() {
        for (label, size, filler_before, should_scroll) in [
            ("640x560 bottom edge", (640.0_f32, 560.0_f32), 3usize, true),
            ("390x800 bottom edge", (390.0_f32, 800.0_f32), 7usize, true),
            (
                "1280x900 already visible",
                (1280.0_f32, 900.0_f32),
                3usize,
                false,
            ),
        ] {
            let _scoped = crate::test_paths::scoped();
            let dir = tempfile::tempdir().unwrap();
            let mut rt = relink_scroll_fixture(dir.path(), size, filler_before);
            assert!(scroll_y(&rt).abs() <= 0.5, "{label}: starts at top");

            let page = rect(&rt, PROJECT_SCROLL);
            let row_before = rect(&rt, "project-link-row-m-move");
            if should_scroll {
                assert!(
                    row_before[1] + row_before[3] > page[1] + page[3] - 40.0,
                    "{label}: row {row_before:?} should sit near bottom of {page:?}"
                );
            }

            tap_visible(&mut rt, "project-link-meeting-m-move");
            let opened_scroll = scroll_y(&rt);
            if should_scroll {
                assert!(
                    opened_scroll > 0.5,
                    "{label}: expected scroll, stayed at {opened_scroll}"
                );
                let confirm = rect(&rt, "project-relink-confirm-m-move");
                let page_after = rect(&rt, PROJECT_SCROLL);
                assert!(
                    ((confirm[1] + confirm[3]) - (page_after[1] + page_after[3])).abs() <= 1.0,
                    "{label}: scrolled further than needed: {confirm:?} vs {page_after:?}"
                );
            } else {
                assert!(
                    opened_scroll.abs() <= 0.5,
                    "{label}: already-visible confirmation scrolled to {opened_scroll}"
                );
            }
            assert_inside_view(&rt, "project-relink-confirm-m-move", label);
            assert_relink_buttons_in_view(&rt, label);

            tap(&mut rt, "project-relink-cancel-m-move");
            assert!(
                rt.find("project-relink-confirm-m-move").is_none(),
                "{label}: Cancel did not close confirmation"
            );
            assert_eq!(
                rt.state
                    .tasks
                    .projects
                    .meeting_projects
                    .get("m-move")
                    .map(String::as_str),
                Some("Apollo"),
                "{label}: Cancel moved meeting"
            );
            assert!(
                (scroll_y(&rt) - opened_scroll).abs() <= 0.5,
                "{label}: Cancel scrolled from {opened_scroll} to {}",
                scroll_y(&rt)
            );

            if should_scroll {
                wheel_project(&mut rt, 5000.0);
                assert!(scroll_y(&rt).abs() <= 0.5, "{label}: reset to top");
                tap_visible(&mut rt, "project-link-meeting-m-move");
                let after_reopen = scroll_y(&rt);
                assert!(after_reopen > 0.5, "{label}: reopen scrolled");

                wheel_project(&mut rt, 120.0);
                let scrolled_away = scroll_y(&rt);
                assert!(
                    scrolled_away < after_reopen - 1.0,
                    "{label}: wheel did not scroll away ({scrolled_away} vs {after_reopen})"
                );
                rt.frame(1.0 / 60.0);
                settle(&mut rt);
                assert!(
                    (scroll_y(&rt) - scrolled_away).abs() <= 0.5,
                    "{label}: scroll away was undone ({} vs {scrolled_away})",
                    scroll_y(&rt)
                );

                rt.update(|s, _| {
                    s.project_workspace.take_relink("m-move");
                });
                settle(&mut rt);
                wheel_project(&mut rt, 5000.0);
                assert!(
                    scroll_y(&rt).abs() <= 0.5,
                    "{label}: reset to top for accept"
                );
            }

            tap_visible(&mut rt, "project-link-meeting-m-move");
            assert_relink_buttons_in_view(&rt, label);
            tap(&mut rt, "project-relink-accept-m-move");
            assert!(
                rt.find("project-relink-confirm-m-move").is_none(),
                "{label}: Move meeting did not close confirmation"
            );
            assert!(
                rt.find("project-just-linked-m-move").is_some(),
                "{label}: Move meeting did not mark row linked"
            );
            assert_eq!(
                rt.state
                    .tasks
                    .projects
                    .meeting_projects
                    .get("m-move")
                    .map(String::as_str),
                Some("Bramble"),
                "{label}: Move meeting did not assign Bramble"
            );
            if !should_scroll {
                assert!(
                    scroll_y(&rt).abs() <= 0.5,
                    "{label}: Move meeting scrolled when already visible"
                );
            }
        }
    }

    #[test]
    fn move_meeting_confirmation_reveals_both_buttons_in_a_short_window_and_on_keyboard_link() {
        {
            let _scoped = crate::test_paths::scoped();
            let short_dir = tempfile::tempdir().unwrap();
            let mut short_rt = relink_scroll_fixture(short_dir.path(), (640.0, 200.0), 0);
            short_rt
                .update(|_, tx| tx.scroll_into_view_in(PROJECT_SCROLL, "project-link-row-m-move"));
            settle(&mut short_rt);
            tap_visible(&mut short_rt, "project-link-meeting-m-move");
            let page = rect(&short_rt, PROJECT_SCROLL);
            let confirm = rect(&short_rt, "project-relink-confirm-m-move");
            assert!(
                confirm[3] > page[3],
                "short window should be shorter than confirmation: {confirm:?} vs {page:?}"
            );
            assert_relink_buttons_in_view(&short_rt, "short window pointer");
            tap(&mut short_rt, "project-relink-cancel-m-move");
            assert!(short_rt.find("project-relink-confirm-m-move").is_none());

            short_rt.update(|_, tx| {
                tx.focus("project-link-meeting-m-move", true);
                tx.scroll_key_to("project-link-row-m-move", -60.0);
            });
            settle(&mut short_rt);
            short_rt.key(rune::Key::Enter.into());
            settle(&mut short_rt);
            assert_relink_buttons_in_view(&short_rt, "short window spanning keyboard");
            tap(&mut short_rt, "project-relink-accept-m-move");
            assert_eq!(
                short_rt
                    .state
                    .tasks
                    .projects
                    .meeting_projects
                    .get("m-move")
                    .map(String::as_str),
                Some("Bramble")
            );
        }

        for (name, key) in [
            ("Enter", rune::Key::Enter),
            ("Space", rune::Key::Text(" ".into())),
        ] {
            let _scoped = crate::test_paths::scoped();
            let dir = tempfile::tempdir().unwrap();
            let mut rt = relink_scroll_fixture(dir.path(), (640.0, 560.0), 3);
            rt.update(|_, tx| tx.focus("project-link-meeting-m-move", true));
            settle(&mut rt);
            let before = scroll_y(&rt);
            rt.key(key.into());
            settle(&mut rt);
            let after = scroll_y(&rt);
            assert!(
                after > before + 0.5,
                "{name}: expected scroll from {before}, got {after}"
            );
            assert_inside_view(&rt, "project-relink-confirm-m-move", name);
            assert_relink_buttons_in_view(&rt, name);
            rt.update(|_, tx| {
                assert_eq!(
                    tx.focused(),
                    Some("project-link-meeting-m-move"),
                    "{name}: focus should behave as before"
                );
            });
            tap(&mut rt, "project-relink-cancel-m-move");
            assert!(
                (scroll_y(&rt) - after).abs() <= 0.5,
                "{name}: Cancel changed scroll from {after} to {}",
                scroll_y(&rt)
            );
        }
    }

    #[test]
    fn project_renamed_to_unsorted_recovers_counts_tab_link_and_recreate() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let dev = serde_json::json!({"id": "8".repeat(32), "name": "dev-8"});
        std::fs::write(
            dir.path().join("device.json"),
            serde_json::to_vec(&dev).unwrap(),
        )
        .unwrap();
        let apollo_id = core::areas::project_id("Apollo");
        let m_apollo = "1800000000001-1";
        let m_free = "1800000000002-2";
        let m_plain = "1800000000003-3";
        let assign_apollo = format!("assignment:{}", core::areas::meeting_key(m_apollo));
        let assign_plain = format!("assignment:{}", core::areas::meeting_key(m_plain));
        std::fs::write(
            dir.path().join("projects.json"),
            serde_json::json!({
                "projects": ["Apollo", "Unsorted"],
                "aliases": { "Apollo": "Unsorted" },
                "meeting_projects": {
                    m_apollo: "Apollo",
                    m_plain: "Unsorted"
                },
                "area-identity:Apollo": apollo_id,
                "area-identity:Unsorted": apollo_id,
                assign_apollo: {
                    "project": "Apollo",
                    "revision": "rev-m1"
                },
                assign_plain: {
                    "project": "Unsorted",
                    "revision": "rev-m3"
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut overrides = core::Overrides::default();
        overrides.tasks.entry(m_apollo.into()).or_default().insert(
            "0".into(),
            core::TaskOverride {
                project: Some("Apollo".into()),
                assignment: Some(core::areas::ProjectChoice {
                    project: "Apollo".into(),
                    revision: "rev-t0".into(),
                }),
                task: Some("Ship checklist".into()),
                ..Default::default()
            },
        );
        std::fs::write(
            dir.path().join("task-overrides.json"),
            serde_json::to_vec(&overrides).unwrap(),
        )
        .unwrap();

        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new_in(Some(StateStore::new(dir.path().to_path_buf())), false);
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::area_scene::wait(&mut state);
        state.config.features.projects = true;

        let mut first = test_meeting(m_apollo, "Harbor review");
        first.summary.todo = vec![core::Todo {
            id: format!("{m_apollo}-t0"),
            task: "Ship checklist".into(),
            ..Default::default()
        }];
        let mut second = test_meeting(m_free, "Lantern sync");
        second.summary.todo = vec![core::Todo {
            id: format!("{m_free}-t0"),
            task: "Draft notes".into(),
            ..Default::default()
        }];
        let mut third = test_meeting(m_plain, "Triage notes");
        third.summary.todo = vec![core::Todo {
            id: format!("{m_plain}-t0"),
            task: "Check backlog".into(),
            ..Default::default()
        }];
        state.meetings = vec![first, second, third];
        state.tasks.projects = state.tasks.store.load_projects().unwrap();
        state.tasks.overrides = state.tasks.store.load_overrides().unwrap();
        state.rebuild_tasks();
        crate::ui::area_scene::wait(&mut state);

        let entries = project_entries(&state);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.name, "Apollo");
        assert_eq!(entry.id, apollo_id);
        assert_eq!(entry.meetings, 1);
        assert_eq!(entry.open_tasks, 1);
        let tab_meetings = project_meetings(&state, entry);
        assert_eq!(tab_meetings.len(), entry.meetings);
        assert_eq!(tab_meetings[0].id, m_apollo);
        let tab_tasks = project_tasks(&state, entry);
        assert_eq!(tab_tasks.len(), 1);
        assert_eq!(tab_tasks[0].task, "Ship checklist");

        state.open_project_detail(Some(entry.id.clone()));
        state.request_link_meeting(m_free, &entry.name);
        crate::ui::area_scene::wait(&mut state);
        assert_eq!(state.tasks.notice, None);
        assert_eq!(state.project_workspace.action_error, None);

        let after_link = project_entries(&state);
        assert_eq!(after_link.len(), 1);
        assert_eq!(after_link[0].meetings, 2);
        assert_eq!(project_meetings(&state, &after_link[0]).len(), 2);
        assert_eq!(after_link[0].open_tasks, 2);
        assert!(
            state
                .tasks
                .all
                .iter()
                .find(|t| t.meeting_id == m_plain)
                .is_some_and(|t| t.project == core::UNSORTED)
        );

        state.open_projects();
        state.start_new_project_in_directory();
        state.projects_page.new_name.text = "Apollo".into();
        state.submit_new_project_in_directory();
        crate::ui::area_scene::wait(&mut state);
        assert_eq!(state.notice, None);
        assert!(state.page() == crate::ui::nav::Page::ProjectDetail);
        assert_eq!(state.hub.project_id.as_deref(), Some(apollo_id.as_str()));
        let final_entries = project_entries(&state);
        assert_eq!(final_entries.len(), 1);
        assert_eq!(final_entries[0].name, "Apollo");
        assert_eq!(final_entries[0].meetings, 2);
    }

    #[test]
    fn project_page_puts_meeting_titles_and_summaries_on_one_line() {
        use crate::ui::list::{TITLED_MEETING, assert_titles_on_one_line};
        assert_titles_on_one_line(
            &[
                "Supplier catch up",
                "Open meeting Supplier catch up",
                "Call the supplier",
                "Supplier catch up is currently linked to Beta. Move it to Apollo?",
            ],
            |s| {
                let meeting = &mut s.meetings[0];
                meeting.summary.context = vec!["Call\r\nthe\nsupplier".into()];
                meeting.summary.to_settle = vec![core::Unsettled {
                    question: "Who signs?".into(),
                    waits_on: None,
                }];
                s.project_workspace.linking_meeting = true;
                s.project_workspace.pending_relinks = vec![PendingRelink {
                    meeting_id: TITLED_MEETING.into(),
                    meeting_title: meeting.title.clone(),
                    from_project: "Beta".into(),
                    to_project: "Apollo".into(),
                }];
            },
            |s, _| {
                let p = theme::palette(true);
                let k = theme::kit(&p);
                let meeting = &s.meetings[0];
                let entry = ProjectEntry {
                    id: "apollo".into(),
                    name: "Apollo".into(),
                    area_name: None,
                    description: String::new(),
                    color_token: None,
                    pinned: false,
                    pin_order: 0,
                    active: true,
                    meetings: 0,
                    open_tasks: 0,
                    overdue_tasks: 0,
                };
                col()
                    .child(meeting_row(meeting, "Apollo", p))
                    .child(decisions_list(&[meeting], p))
                    .child(link_meetings_panel(s, &entry, &BTreeSet::new(), &k, p))
            },
        );
    }

    #[test]
    fn link_search_finds_a_meeting_by_the_title_shown() {
        let _scoped = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let (mut rt, _) = apollo_page(dir.path(), 1320.0);
        tap(&mut rt, "project-tab-meetings");
        tap(&mut rt, "project-toggle-link-meetings");
        for title in [
            "Contoso\nautumn review",
            "Contoso\r\nautumn review",
            "Contoso  autumn review",
        ] {
            rt.update(|s, _| s.meetings[1].title = title.into());
            for typed in ["contoso autumn", "Contoso  autumn"] {
                rt.update(|s, _| s.project_workspace.link_filter = TextEdit::new(typed));
                settle(&mut rt);
                assert!(
                    rt.find("project-link-row-m2").is_some(),
                    "{title:?} {typed:?}"
                );
                assert!(
                    rt.find("project-link-row-m3").is_none(),
                    "{title:?} {typed:?}"
                );
            }
        }
        rt.update(|s, _| s.project_workspace.link_filter = TextEdit::new("  "));
        settle(&mut rt);
        assert!(rt.find("project-link-row-m2").is_some());
        assert!(rt.find("project-link-row-m3").is_some());
    }
}
