//! Companies reuse the Settings rows and the existing scoped Ask composer.
use super::{
    State, ask, cards, icons,
    kit::{
        button::{ButtonVariant, button as kit_button},
        tabs::{tab as kit_tab, tabs_row},
        tokens::{Elevation, Radius, Size, Space},
    },
    people, roles,
    theme::Palette,
    widgets::{
        ButtonDisabled, COLUMN, SIDE_GUTTER, hairline, page_shell, pressable, screen_header,
        state::{empty_state, error_state, loading_state},
    },
};
use rune::{El, TextEdit, col, row};
use rune_kit::{Kit, TextInput};
use sidenote::core::{
    self,
    companies::{Companies, Company},
};
use std::path::Path;

pub enum Edit {
    Save(Company),
    Link {
        person: String,
        company: Option<String>,
        email: Option<String>,
    },
    Merge {
        from: String,
        into: String,
    },
    Undo,
}
impl Edit {
    pub fn run(self, root: &Path) -> std::io::Result<Companies> {
        match self {
            Self::Save(c) => Companies::save_company(root, c),
            Self::Link {
                person,
                company,
                email,
            } => Companies::link(root, &person, company, email),
            Self::Merge { from, into } => Companies::merge(root, &from, &into),
            Self::Undo => Companies::undo(root),
        }
    }
}

#[derive(Default)]
pub struct CompanyUi {
    pub expanded_decisions: std::collections::BTreeSet<String>,
    pub open: bool,
    pub selected: Option<String>,
    pub tab: usize,
    pub data: Companies,
    pub notice: Option<String>,
    read_error: bool,
    needs_migration: bool,
    pub editing: bool,
    pub name: TextEdit,
    pub domain: TextEdit,
    pub notes: TextEdit,
    pub aliases: TextEdit,
    pub merging: bool,
    pub merge_into: Option<String>,
    pub person: Option<String>,
    pub person_company: Option<String>,
    pub email: TextEdit,
}
impl CompanyUi {
    pub fn load(root: &Path) -> Self {
        let mut ui = Self {
            needs_migration: true,
            ..Default::default()
        };
        ui.reload(root);
        ui
    }

    fn reload(&mut self, root: &Path) {
        let result = if self.needs_migration {
            Companies::migrate(root)
        } else {
            Companies::load(root)
        };
        self.apply_catalog_read(result.ok());
    }

    pub(super) fn apply_catalog_read(&mut self, data: Option<Companies>) -> bool {
        let migrated = data.as_ref().is_some_and(|data| data.catalog.migrated);
        let failed = data.is_none() || self.needs_migration && !migrated;
        let mut changed = self.read_error != failed;
        self.read_error = failed;
        if let Some(data) = data {
            self.needs_migration &= !migrated;
            changed |= self.data != data;
            self.data = data;
        }
        changed
    }
}
impl State {
    pub fn open_company(&mut self, id: Option<String>) {
        if !self.config.features.people {
            return;
        }
        self.go_home();
        self.companies.reload(&self.store.root);
        self.show_company(id);
    }
    fn retry_company_read(&mut self) {
        self.companies.reload(&self.store.root);
        if self.companies.open
            && let Some(id) = &self.companies.selected
            && !self.companies.data.catalog.records.contains_key(id)
        {
            self.show_company(None);
        }
    }
    fn show_company(&mut self, id: Option<String>) {
        self.companies.open = true;
        // A company removed since it was opened falls back to the list, not its old Ask thread.
        self.companies.selected =
            id.filter(|id| self.companies.data.catalog.records.contains_key(id));
        self.companies.tab = 0;
        self.companies.expanded_decisions.clear();
        self.companies.editing = false;
        self.companies.merging = false;
        self.question = TextEdit::default();
        self.load_saved();
        self.nav_done();
    }
    pub fn edit_company(&mut self) {
        let c = self
            .companies
            .selected
            .as_ref()
            .and_then(|id| self.companies.data.catalog.records.get(id))
            .cloned()
            .unwrap_or_default();
        self.companies.name = TextEdit::new(c.name);
        self.companies.domain = TextEdit::new(c.domain.unwrap_or_default());
        self.companies.notes = TextEdit::new(c.notes.unwrap_or_default());
        self.companies.aliases = TextEdit::new(c.aliases.join(", "));
        self.companies.editing = true;
        self.companies.merging = false;
    }
    pub fn company_edit(&mut self, edit: Edit) {
        if !self.config.features.people || self.companies.read_error {
            return;
        }
        self.publish_edit(super::edit_worker::Job::Company {
            root: self.store.root.clone(),
            edit,
        });
    }
    pub(super) fn company_edit_blocked(&self) -> bool {
        self.edit_busy || self.companies.read_error
    }
    pub fn edit_person_company(&mut self, person: &str) {
        if self.company_edit_blocked() {
            return;
        }
        let link = self
            .companies
            .data
            .catalog
            .people
            .get(&core::people::key(person));
        self.companies.person = Some(person.into());
        self.companies.person_company = link.and_then(|l| l.company_id.clone());
        self.companies.email =
            TextEdit::new(link.and_then(|l| l.email.clone()).unwrap_or_default());
    }
}
fn button(label: &str, key: &str, p: Palette) -> El {
    super::tasks::button(label, key, false, p)
}
fn native_field(input: El, focused: bool, p: Palette) -> El {
    input
        .w_full()
        .border(
            Elevation::RING_SPREAD,
            if focused { p.accent } else { p.field_line },
        )
        .radius(Radius::ROW)
        .fill(p.bg)
}

fn choice_chip(label: &str, key: String, selected: bool, disabled: bool, p: Palette) -> El {
    let mut chip = row()
        .h(Size::CHIP)
        .px(Space::X10)
        .gap(Space::X4)
        .items_center()
        .radius(Radius::CHIP)
        .fill(if selected { p.sel } else { p.chip })
        .hover(p.button_hover)
        .children(selected.then(|| icons::draw(&icons::CHECK, icons::INLINE, p.ink)))
        .child(if selected {
            roles::CONTROL.medium().line(label, p.ink)
        } else {
            roles::CONTROL.line(label, p.soft)
        });
    if selected {
        chip = chip.border(Elevation::RING_SPREAD, p.field_line);
    }
    pressable(chip)
        .key(key)
        .label(label)
        .role("radio")
        .checked(selected)
        .focus_ring(Space::X2, Space::X1, p.accent)
        .button_disabled(disabled)
}

fn editor(s: &State, k: &Kit, p: Palette) -> El {
    cards::panel(p).key("company-editor").child(
        col()
            .padding(Space::X16)
            .gap(Space::X10)
            .w_full()
            .child(roles::TITLE.bold().line(
                if s.companies.selected.is_some() {
                    "Edit company"
                } else {
                    "New company"
                },
                p.ink,
            ))
            .child(native_field(
                TextInput::new(&s.companies.name)
                    .plain()
                    .label("Company name")
                    .placeholder("Company name")
                    .on_edit(|s: &mut State| &mut s.companies.name)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-name"),
                s.companies.name.focused,
                p,
            ))
            .child(native_field(
                TextInput::new(&s.companies.domain)
                    .plain()
                    .label("Domain (optional)")
                    .placeholder("Domain (optional)")
                    .on_edit(|s: &mut State| &mut s.companies.domain)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-domain"),
                s.companies.domain.focused,
                p,
            ))
            .child(native_field(
                TextInput::new(&s.companies.notes)
                    .plain()
                    .label("Notes (optional)")
                    .placeholder("Notes (optional)")
                    .on_edit(|s: &mut State| &mut s.companies.notes)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-notes"),
                s.companies.notes.focused,
                p,
            ))
            .child(roles::META.wrap("Other names, separated by commas", p.faint))
            .child(native_field(
                TextInput::new(&s.companies.aliases)
                    .plain()
                    .label("Company aliases")
                    .placeholder("Other names")
                    .on_edit(|s: &mut State| &mut s.companies.aliases)
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("company-aliases"),
                s.companies.aliases.focused,
                p,
            ))
            .child(
                row()
                    .pt(Space::X4)
                    .gap(Space::X8)
                    .child(
                        kit_button("Save", ButtonVariant::Primary, p)
                            .key("company-save")
                            .button_disabled(s.company_edit_blocked())
                            .on_press(|s: &mut State| {
                                s.company_edit(Edit::Save(Company {
                                    id: s.companies.selected.clone().unwrap_or_default(),
                                    name: s.companies.name.text.clone(),
                                    domain: Some(s.companies.domain.text.trim().into()),
                                    notes: Some(s.companies.notes.text.clone()),
                                    aliases: s
                                        .companies
                                        .aliases
                                        .text
                                        .split(',')
                                        .map(str::trim)
                                        .filter(|a| !a.is_empty())
                                        .map(str::to_string)
                                        .collect(),
                                }));
                            }),
                    )
                    .child(
                        kit_button("Cancel", ButtonVariant::Neutral, p)
                            .key("company-cancel")
                            .button_disabled(s.edit_busy)
                            .on_press(|s: &mut State| s.companies.editing = false),
                    ),
            ),
    )
}
pub(super) fn person_editor(s: &State, k: &Kit, p: Palette, notice: Option<El>) -> El {
    let blocked = s.company_edit_blocked();
    let mut choices = row().w_full().flex_wrap().gap(Space::X6).child(
        choice_chip(
            "No company",
            "person-company-none".into(),
            s.companies.person_company.is_none(),
            blocked,
            p,
        )
        .on_press(|s: &mut State| s.companies.person_company = None),
    );
    for c in s.companies.data.catalog.records.values() {
        let id = c.id.clone();
        choices = choices.child(
            choice_chip(
                &c.name,
                format!("person-company-{}", c.id),
                s.companies.person_company.as_ref() == Some(&c.id),
                blocked,
                p,
            )
            .on_press(move |s: &mut State| s.companies.person_company = Some(id.clone())),
        );
    }
    let in_detail_pane = s.page() == super::nav::Page::People && s.people.detail.is_some();
    let form = col()
        .key("person-company-editor")
        .w_full()
        .padding(Space::X14)
        .gap(Space::X10)
        .children((!in_detail_pane).then(|| {
            super::widgets::breadcrumb(
                "People",
                s.companies.person.as_deref().unwrap_or("Person"),
                "person-breadcrumb",
                p,
                |s| s.companies.person = None,
            )
        }))
        .child(roles::NAME.wrap(
            if in_detail_pane {
                "Company and email".to_string()
            } else {
                format!(
                    "Company for {}",
                    s.companies.person.as_deref().unwrap_or_default()
                )
            },
            p.ink,
        ))
        .child(choices)
        .child(native_field(
            TextInput::new(&s.companies.email)
                .plain()
                .label("Email (optional, typed by you)")
                .placeholder("Email (optional)")
                .on_edit(|s: &mut State| &mut s.companies.email)
                .disabled(s.edit_busy)
                .height(Size::ROW)
                .build(k)
                .key("person-email"),
            s.companies.email.focused,
            p,
        ))
        .child(roles::META.wrap(
            "Sidenote only copies email addresses. It never sends mail.",
            p.faint,
        ))
        .children(notice)
        .child(
            row()
                .gap(Space::X8)
                .child(
                    kit_button("Save person", ButtonVariant::Primary, p)
                        .key("person-company-save")
                        .button_disabled(blocked)
                        .on_press(|s: &mut State| {
                            if let Some(person) = s.companies.person.clone() {
                                s.company_edit(Edit::Link {
                                    person,
                                    company: s.companies.person_company.clone(),
                                    email: Some(s.companies.email.text.trim().into()),
                                });
                            }
                        }),
                )
                .child(
                    kit_button("Cancel", ButtonVariant::Neutral, p)
                        .key("person-company-cancel")
                        .button_disabled(s.edit_busy)
                        .on_press(|s: &mut State| s.companies.person = None),
                ),
        );
    cards::panel(p).my(Space::X6).child(form)
}
fn merge_dialog(s: &State, p: Palette) -> El {
    let mut out=col().key("company-merge-dialog").role("dialog").label("Merge companies").w_full().padding(Space::X16).gap(Space::X10)
        .child(roles::SECTION.wrap("Merge companies",p.ink))
        .child(roles::SMALL.wrap("Choose the company to keep. People move with it. Names, domains and notes are kept. You can undo this merge.",p.soft));
    let mut targets = row().w_full().flex_wrap().gap(Space::X6);
    for c in s
        .companies
        .data
        .catalog
        .records
        .values()
        .filter(|c| Some(&c.id) != s.companies.selected.as_ref())
    {
        let id = c.id.clone();
        targets = targets.child(
            choice_chip(
                &c.name,
                format!("company-merge-target-{}", c.id),
                s.companies.merge_into.as_ref() == Some(&c.id),
                s.edit_busy,
                p,
            )
            .on_press(move |s: &mut State| s.companies.merge_into = Some(id.clone())),
        );
    }
    out = out.child(targets);
    if s.companies.data.catalog.records.len() < 2 {
        out = out.child(roles::SMALL.wrap("Add another company before merging.", p.soft));
    }
    out.child(
        row()
            .flex_wrap()
            .pt(Space::X4)
            .gap(Space::X8)
            .child(
                kit_button("Merge into selected company", ButtonVariant::Primary, p)
                    .key("company-merge-confirm")
                    .button_disabled(s.company_edit_blocked() || s.companies.merge_into.is_none())
                    .on_press(|s: &mut State| {
                        if let (Some(from), Some(into)) =
                            (s.companies.selected.clone(), s.companies.merge_into.clone())
                        {
                            s.company_edit(Edit::Merge { from, into });
                        }
                    }),
            )
            .child(
                kit_button("Cancel", ButtonVariant::Neutral, p)
                    .key("company-merge-cancel")
                    .button_disabled(s.edit_busy)
                    .on_press(|s: &mut State| s.companies.merging = false),
            ),
    )
}
fn meeting_row(
    m: &core::Meeting,
    title: &str,
    icon: &'static rune::Icon,
    key: String,
    p: Palette,
) -> El {
    let id = m.id.clone();
    super::widgets::pressable(cards::row_shell().child(cards::icon_tile(icon, p)).child(
        cards::copy(
            roles::NAME.wrap(title, p.ink).max_lines(2),
            &format!(
                    "{} · {}",
                    m.title,
                    m.started
                        .map(|d| d.format("%-d %b %Y").to_string())
                        .unwrap_or_else(|| "Date unknown".into())
                ),
            p,
        ),
    ))
    .key(key)
    .label(format!("{}: {}", title, m.title))
    .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&id, tx))
}
fn decision_row(s: &State, group: &core::companies::DecisionGroup<'_>, i: usize, p: Palette) -> El {
    let first = group.citations[0];
    let expanded = s.companies.expanded_decisions.contains(&group.key);
    let key = group.key.clone();
    let date = first
        .started
        .map(|d| d.format("%-d %b").to_string())
        .unwrap_or_else(|| "Date unknown".into());
    let earlier = group.citations.len() - 1;
    let extra = match earlier {
        0 => String::new(),
        1 => " \u{b7} also in 1 earlier meeting".into(),
        n => format!(" \u{b7} also in {n} earlier meetings"),
    };
    let source = first.id.clone();
    let copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            super::widgets::pressable(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        roles::NAME
                            .wrap(group.text, p.ink)
                            .max_lines(2)
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(icons::draw(
                        if expanded {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        16.0,
                        p.soft,
                    )),
            )
            .key(format!("company-decision-{i}"))
            .label(format!("Meeting citations for {}", group.text))
            .expanded(expanded)
            .on_press(move |s: &mut State| {
                if !s.companies.expanded_decisions.remove(&key) {
                    s.companies.expanded_decisions.insert(key.clone());
                }
            }),
        )
        .child(
            super::widgets::pressable(
                roles::META.wrap(format!("{} \u{b7} {date}{extra}", first.title), p.soft),
            )
            .key(format!("company-decision-source-{i}"))
            .label(format!("Open {}", first.title))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&source, tx)),
        );
    let mut out = col().w_full().child(
        cards::row_shell()
            .child(cards::icon_tile(&icons::FLAG, p))
            .child(copy),
    );
    if expanded {
        for (j, meeting) in group.citations.iter().enumerate() {
            out = out.child(meeting_row(
                meeting,
                &meeting.title,
                &icons::MEETINGS,
                format!("company-decision-citation-{i}-{j}"),
                p,
            ));
        }
    }
    out
}
fn task_group(
    title: String,
    empty: String,
    tasks: &[&core::TaskItem],
    icon: &'static rune::Icon,
    p: Palette,
) -> El {
    if tasks.is_empty() {
        return empty_state(&title, &empty, None, p);
    }
    let mut out = col()
        .w_full()
        .gap(8.0)
        .child(roles::GROUP.wrap(title, p.ink));
    let mut panel = cards::panel(p);
    for (i, t) in tasks.iter().enumerate() {
        if i > 0 {
            panel = panel.child(hairline(p));
        }
        let id = t.meeting_id.clone();
        panel = panel.child(
            super::widgets::pressable(cards::row_shell().child(cards::icon_tile(icon, p)).child(
                cards::copy(
                    roles::NAME.wrap(&t.title, p.ink).max_lines(2),
                    &format!(
                        "{} · {}",
                        t.owner.as_deref().unwrap_or("No owner"),
                        t.meeting_title
                    ),
                    p,
                ),
            ))
            .key(format!("company-task-{}-{}", t.meeting_id, t.index))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&id, tx)),
        );
    }
    out = out.child(panel);
    out
}
pub(super) fn company_notice(s: &State, p: Palette) -> Option<El> {
    if s.companies.read_error {
        Some(
            error_state(
                "Could not read companies",
                "Your saved files are kept.",
                Some(
                    button("Retry", "company-read-retry", p)
                        .button_disabled(s.edit_busy)
                        .on_press(State::retry_company_read),
                ),
                p,
            )
            .key("company-notice"),
        )
    } else {
        s.companies
            .notice
            .as_deref()
            .map(|message| error_state("Company error", message, None, p).key("company-notice"))
    }
}

pub fn pane(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let content_width = s.app_w.get() - super::nav::width(s) - 2.0 * SIDE_GUTTER;
    let read_failed = s.companies.read_error;
    let mut doc = col()
        .w_full()
        .min_w(0.0)
        .py(24.0)
        .gap(12.0)
        .children(s.edit_busy.then(|| {
            loading_state("Saving changes...", s, p)
                .role("status")
                .key("company-saving")
        }))
        .children(company_notice(s, p));
    if let Some(undo) = &s.companies.data.undo {
        doc = doc.child(
            row()
                .flex_wrap()
                .gap(8.0)
                .child(roles::META.wrap(format!("{} saved", undo.label), p.soft))
                .child(
                    crate::ui::widgets::action("Undo", p)
                        .key("company-undo")
                        .button_disabled(s.company_edit_blocked())
                        .on_press(|s: &mut State| s.company_edit(Edit::Undo)),
                ),
        );
    }
    let company = s
        .companies
        .selected
        .as_ref()
        .and_then(|id| s.companies.data.catalog.records.get(id));
    let Some(c) = company else {
        doc = doc.child(screen_header(
            rune::text("Companies").key("companies-title"),
            None,
            vec![
                button("Add company", "company-add", p)
                    .button_disabled(s.company_edit_blocked())
                    .on_press(|s: &mut State| {
                        s.companies.selected = None;
                        s.edit_company();
                    }),
            ],
            p,
        ));
        if s.companies.editing {
            doc = doc.child(editor(s, k, p));
        }
        if s.companies.data.catalog.records.is_empty() {
            if !read_failed && !s.edit_busy {
                doc = doc.child(empty_state(
                    "No companies yet",
                    "Add a company, then choose it for a person in People.",
                    None,
                    p,
                ));
            }
        } else {
            let mut panel = cards::panel(p);
            for (i, c) in s.companies.data.catalog.records.values().enumerate() {
                if i > 0 {
                    panel = panel.child(hairline(p));
                }
                let id = c.id.clone();
                panel = panel.child(
                    super::widgets::pressable(
                        cards::row_shell()
                            .child(cards::icon_tile(&icons::BUILDING_2, p))
                            .child(cards::copy(
                                roles::NAME.wrap(&c.name, p.ink).max_lines(2),
                                c.domain.as_deref().unwrap_or("Company"),
                                p,
                            )),
                    )
                    .key(format!("company-{}", c.id))
                    .on_press(move |s: &mut State| s.open_company(Some(id.clone()))),
                );
            }
            doc = doc.child(panel);
        }
        return col()
            .key("meeting-pane")
            .w_full()
            .grow(1.0)
            .min_h(crate::ui::kit::tokens::Space::X0)
            .child(ask::page_scroll(
                s,
                page_shell(doc, None, p),
                "companies-scroll",
            ))
            .children(ask::recording_dock(s, p));
    };
    doc = doc.child(super::widgets::breadcrumb(
        "People",
        &c.name,
        "company-breadcrumb",
        p,
        |s| s.open_people_tab(1),
    ));
    let data = core::companies::query(
        &c.id,
        &s.companies.data,
        &s.meetings,
        &s.tasks.teams,
        &s.tasks.all,
        &s.people.prefs,
        &s.people.affiliations,
    );
    doc = doc.child(screen_header(
        rune::text(&c.name).key("company-title").max_lines(2),
        Some(roles::META.wrap(
            format!(
                    "{} people \u{b7} {} meetings{} \u{b7} Last seen {} \u{b7} {} open",
                    data.people.len(),
                    data.meetings.len(),
                    c.domain
                        .as_ref()
                        .map(|d| format!(" · {d}"))
                        .unwrap_or_default(),
                    data.meetings
                        .first()
                        .and_then(|m| m.started)
                        .map(|d| d.format("%-d %b").to_string())
                        .unwrap_or_else(|| "Not yet".into()),
                    data.open.len()
                ),
            p.soft,
        )),
        vec![
            button("More", "company-more", p)
                .button_disabled(s.edit_busy)
                .on_press(|s: &mut State| s.edit_company()),
        ],
        p,
    ));
    if s.companies.editing {
        doc = doc.child(editor(s, k, p)).child(
            button("Merge companies", "company-merge-open", p)
                .button_disabled(s.edit_busy)
                .on_press(|s: &mut State| {
                    s.companies.editing = false;
                    s.companies.merging = true;
                    s.companies.merge_into = None;
                }),
        );
    }
    if s.companies.merging {
        doc = doc.child(cards::panel(p).child(merge_dialog(s, p)));
    }
    doc = doc.child(ask::overlay(s, k, p, "companies-scroll", layer));
    let mut shortcuts = row().key("company-shortcuts").w_full().flex_wrap().gap(6.0);
    for (i, q) in [
        "Where do things stand?",
        "What are they waiting on from us?",
        "Prep my next call",
    ]
    .iter()
    .enumerate()
    {
        let q = q.to_string();
        shortcuts = shortcuts.child(button(&q, &format!("company-ask-{i}"), p).on_press(
            move |s: &mut State| {
                s.question = TextEdit::new(&q);
                s.question.focused = true;
                s.ask_open = true;
            },
        ));
    }
    let company_tabs = tabs_row(
        ["Overview", "People", "Meetings", "Decisions"]
            .into_iter()
            .enumerate()
            .map(|(i, label)| {
                let selected = s.companies.tab == i;
                kit_tab("company-tabs", label, None::<String>, selected, p)
                    .key(format!("company-tab-{i}"))
                    .focus_selected(selected)
                    .focus_ring(Space::X2, Space::X1, p.accent)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.companies.tab = i;
                        tx.scroll_to_y("companies-scroll", 0.0);
                    })
            }),
    )
    .key("company-tabs")
    .role("tablist")
    .label("Company tabs")
    .focus_group();
    doc = doc.child(shortcuts).child(company_tabs);
    match s.companies.tab {
        1 => {
            if data.people.is_empty() {
                doc = doc.child(empty_state(
                    "No people linked yet",
                    "People linked to this company from new meetings will appear here.",
                    None,
                    p,
                ));
            } else {
                let compact = content_width < COLUMN;
                let mut panel = cards::panel(p);
                for (i, person) in data.people.iter().enumerate() {
                    if i > 0 {
                        panel = panel.child(hairline(p));
                    }
                    panel = panel.child(people::person_row(s, person, k, compact, p, layer));
                }
                doc = doc.child(people::heading(compact, None, p)).child(panel);
            }
        }
        2 => {
            if data.meetings.is_empty() {
                doc = doc.child(no_company_meetings(p));
            } else {
                let mut panel = cards::panel(p);
                for (i, m) in data.meetings.iter().enumerate() {
                    if i > 0 {
                        panel = panel.child(hairline(p));
                    }
                    panel = panel.child(meeting_row(
                        m,
                        &m.title,
                        &icons::MEETINGS,
                        format!("company-meeting-{}", m.id),
                        p,
                    ));
                }
                doc = doc.child(panel);
            }
        }
        3 => {
            let groups = core::companies::group_decisions(&data.decisions);
            if groups.is_empty() {
                doc = doc.child(empty_state(
                    "No decisions yet",
                    "Decisions from this company's meeting summaries will appear here.",
                    None,
                    p,
                ));
            } else {
                let mut panel = cards::panel(p);
                for (i, group) in groups.iter().enumerate() {
                    if i > 0 {
                        panel = panel.child(hairline(p));
                    }
                    panel = panel.child(decision_row(s, group, i, p));
                }
                doc = doc.child(panel);
            }
        }
        _ => {
            doc = doc.child(match c.notes.as_deref() {
                Some(notes) => col()
                    .gap(12.0)
                    .child(roles::SECTION.wrap("Who they are", p.ink))
                    .child(roles::SMALL.wrap(notes, p.soft)),
                None => empty_state(
                    "Who they are",
                    "Use More to add notes about this company.",
                    None,
                    p,
                ),
            });
            if let Some(m) = data.meetings.first() {
                doc = doc.child(cards::panel(p).child(meeting_row(
                    m,
                    "Last meeting",
                    &icons::MEETINGS,
                    "company-last-meeting".into(),
                    p,
                )));
            } else {
                doc = doc.child(no_company_meetings(p));
            }
            let known_external = data
                .people
                .iter()
                .all(|person| person.side == Some(core::people::Side::External));
            let theirs = task_group(
                if known_external {
                    format!("Waiting on {}", c.name)
                } else {
                    format!("Open items involving {}", c.name)
                },
                format!("Nothing waiting on {}.", c.name),
                &data.open,
                if known_external {
                    &icons::CIRCLE_PAUSE
                } else {
                    &icons::CIRCLE
                },
                p,
            );
            let ours = task_group(
                "Our tasks".into(),
                format!("No open tasks for {}.", c.name),
                &data.ours,
                &icons::CIRCLE,
                p,
            );
            doc = doc.child(if narrow {
                col().w_full().gap(18.0).child(theirs).child(ours)
            } else {
                row()
                    .w_full()
                    .gap(20.0)
                    .items_start()
                    .child(theirs.grow(1.0).min_w(0.0))
                    .child(ours.grow(1.0).min_w(0.0))
            });
        }
    }
    col()
        .key("meeting-pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(ask::page_scroll(
            s,
            page_shell(doc, None, p),
            "companies-scroll",
        ))
}

fn no_company_meetings(p: Palette) -> El {
    empty_state(
        "No meetings yet",
        "Meetings with this company will appear here.",
        None,
        p,
    )
}

pub fn scene(s: &mut State, tab: usize, empty: bool, merge: bool) {
    s.go_home();
    super::hex::scene(s, false);
    super::scene_agents(s, super::ALL_AGENTS);
    s.refresh_ask_model_input();
    let company = Company {
        id: "fixture-northwind".into(),
        name: "Northwind".into(),
        domain: Some("northwind.example".into()),
        notes: Some("Prototype workshop partner. Keep the next sample small.".into()),
        ..Default::default()
    };
    s.companies
        .data
        .catalog
        .records
        .insert(company.id.clone(), company.clone());
    s.companies.data.catalog.records.insert(
        "fixture-lumen".into(),
        Company {
            id: "fixture-lumen".into(),
            name: "Lumen".into(),
            ..Default::default()
        },
    );
    if !empty {
        for name in ["Dana Ortiz", "Leo Park"] {
            s.companies.data.catalog.people.insert(
                core::people::key(name),
                core::companies::PersonLink {
                    company_id: Some(company.id.clone()),
                    email: None,
                },
            );
        }
    }
    s.companies.open = true;
    s.companies.selected = Some(company.id);
    s.companies.tab = tab;
    s.companies.merging = merge;
    s.sidebar_open.set(s.app_w.get() > 820.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Event, edit_worker, refresh, theme};
    use rune::{Env, Runtime, text::TextSystem};
    use std::{fs, time::Duration};

    fn directory(root: &Path) -> Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.people = true;
        state.sidebar_open.set(false);
        state.store.root = root.into();
        state.companies = CompanyUi::default();
        state.open_company(None);
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            (360.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.25);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn shows(rt: &Runtime<State>, text: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(text))
    }

    fn refresh_catalog(rt: &mut Runtime<State>, companies: Option<Companies>) {
        rt.update(|s, _| {
            let options = s.refresh_options();
            let mut data = refresh::Data::read(options);
            data.companies = companies;
            s.apply_event(Event::Refreshed(refresh::Result {
                generation: core::mutation_generation(),
                options,
                data: Some(Box::new(data)),
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn background_read_failure_gates_save_until_catalog_recovers() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        tap(&mut rt, "company-add");
        let save_disabled = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some("company-save"))
                .unwrap()
                .inert
        };
        assert!(!save_disabled(&rt));
        refresh_catalog(&mut rt, None);
        assert!(shows(&rt, "Could not read companies"));
        assert!(save_disabled(&rt));

        refresh_catalog(&mut rt, Some(Companies::default()));
        assert!(rt.find("company-read-retry").is_none());
        assert!(!save_disabled(&rt));

        refresh_catalog(&mut rt, None);
        tap(&mut rt, "company-read-retry");
        assert!(!shows(&rt, "Could not read companies"));
        assert!(!save_disabled(&rt));
    }

    #[test]
    fn successful_company_edit_clears_a_catalog_read_error() {
        let root = tempfile::tempdir().unwrap();
        let state_root = root.path().join("state");
        fs::write(&state_root, "Blocked catalog path").unwrap();
        let mut rt = directory(&state_root);
        assert!(shows(&rt, "Could not read companies"));
        rt.update(|s, _| {
            s.apply_event(Event::Edited(edit_worker::Completion::Company(Ok(
                Box::default(),
            ))));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("company-read-retry").is_none());
        assert!(shows(&rt, "No companies yet"));
    }

    #[test]
    fn failed_migration_stays_blocked_until_retry_migrates() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("people.json");
        fs::write(&legacy, "{").unwrap();
        let mut rt = directory(root.path());
        rt.update(|s, _| {
            s.companies = CompanyUi::load(root.path());
            s.companies.open = true;
        });
        assert!(rt.state.company_edit_blocked());
        let data = Companies::load(root.path()).unwrap();
        assert!(!data.catalog.migrated);
        refresh_catalog(&mut rt, Some(data));
        assert!(shows(&rt, "Could not read companies"));
        assert!(rt.find("company-read-retry").is_some());
        assert!(rt.state.company_edit_blocked());
        let people = r#"{"people":[{"name":"Tamsin Vale","company":"Cedar"}]}"#;
        fs::write(&legacy, people).unwrap();
        tap(&mut rt, "company-read-retry");
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Could not read companies"));
        assert!(!rt.state.company_edit_blocked());
        assert!(shows(&rt, "Cedar"));
    }

    fn assert_catalog_retry(company: Option<&str>) {
        let root = tempfile::tempdir().unwrap();
        let catalog = root.path().join("state");
        let saved = root.path().join("saved");
        fs::create_dir(&catalog).unwrap();
        if let Some(name) = company {
            Companies::save_company(
                &catalog,
                Company {
                    name: name.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        fs::rename(&catalog, &saved).unwrap();
        fs::write(&catalog, "Blocked catalog path").unwrap();
        assert!(Companies::load(&catalog).is_err());

        let mut rt = directory(&catalog);
        assert!(!shows(&rt, "No companies yet"));
        assert!(shows(&rt, "Could not read companies"));
        tap(&mut rt, "company-read-retry");
        assert!(shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "No companies yet"));

        fs::remove_file(&catalog).unwrap();
        fs::rename(&saved, &catalog).unwrap();
        tap(&mut rt, "company-read-retry");
        assert!(rt.find("company-read-retry").is_none());
        assert!(!shows(&rt, "Could not read companies"));
        assert!(!shows(&rt, "Company error"));
        assert_eq!(shows(&rt, "No companies yet"), company.is_none());
        if let Some(name) = company {
            assert!(shows(&rt, name));
        }
    }

    #[test]
    fn retry_restores_a_saved_company_without_a_stale_read_error() {
        assert_catalog_retry(Some("Cedar"));
    }

    #[test]
    fn retry_shows_empty_only_after_a_successful_empty_read() {
        assert_catalog_retry(None);
    }

    #[test]
    fn first_company_save_shows_progress_without_the_empty_state() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        assert!(shows(&rt, "No companies yet"));
        tap(&mut rt, "company-add");
        rt.update(|s, _| s.companies.name = TextEdit::new("Cedar"));
        rt.frame(0.0);
        tap(&mut rt, "company-save");
        assert!(shows(&rt, "Saving changes..."));
        assert!(!shows(&rt, "No companies yet"));

        rt.update(|s, _| {
            while s.edit_busy {
                let event = s.events_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                s.apply_event(event);
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!shows(&rt, "Saving changes..."));
        assert!(shows(&rt, "Cedar"));
    }

    #[test]
    fn company_directory_and_overview_use_the_shared_shell_header_and_states() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = directory(root.path());
        assert_eq!(rt.presented("companies-title").unwrap().0[3], 32.0);
        assert!(rt.find("company-add").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("No companies yet"))
        );

        rt.update(|s, _| {
            let id = "fixture-cedar".to_owned();
            s.companies.data.catalog.records.insert(
                id.clone(),
                Company {
                    id: id.clone(),
                    name: "Cedar".into(),
                    ..Default::default()
                },
            );
            s.companies.selected = Some(id);
        });
        rt.frame(0.0);
        assert!(rt.find("page-frame").is_some());
        assert_eq!(rt.presented("company-title").unwrap().0[3], 32.0);
        assert!(rt.find("company-more").is_some());
        let elements = rt.elements();
        let rect = |text| {
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(text))
                .unwrap()
                .rect
        };
        let title = rect("No meetings yet");
        let body = rect("Meetings with this company will appear here.");
        assert_eq!(title[3], 20.0);
        assert_eq!(
            body[1] - (title[1] + title[3]),
            crate::ui::kit::tokens::Space::X6
        );
    }
}
