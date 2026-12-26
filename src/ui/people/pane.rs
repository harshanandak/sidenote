use super::{
    CONFIRM_ICON, Side, answer_person, avatar_sized, company_name, confirm_button, confirm_reason,
    confirm_side_key, list, plain_enter, roster, side_control,
};
use crate::ui::{
    State, ask, companies, icons,
    kit::{
        ask_pill::ask_pill,
        chip::{ChipVariant, chip as kit_chip},
        list_row::{ListRowState, ListRowVariant, list_row},
        tokens::{Elevation, Radius, Size, Space, corner, row_height},
    },
    list::flat,
    nav, roles, tasks, teams,
    theme::Palette,
    widgets::{
        ButtonDisabled, ButtonRole, button, notice_bar, pane_edge, pane_layout, pressable,
        state::error_state,
    },
};
use chrono::{Datelike, NaiveDate};
use rune::{Color, El, TextEdit, Tx, col, row};
use rune_kit::Kit;
use sidenote::core::{
    Meeting, TaskItem, TaskStatus, Teams,
    people::{Affiliations, Person, key},
};
use std::collections::HashMap;

const DETAIL_SCROLL: &str = "people-detail-scroll";

impl State {
    pub(in crate::ui) fn scene_person_detail(&mut self) {
        self.people.detail = roster(self)
            .iter()
            .max_by_key(|person| person.open)
            .map(|person| key(&person.name));
    }
}

pub(in crate::ui) fn reveal_search(s: &mut State) {
    if s.people.covering.get() {
        s.people.detail = None;
        if s.people.team_editor_visible() {
            s.people.team_editor_hidden = true;
        }
    }
}

pub(in crate::ui) fn close_detail(s: &mut State, tx: &mut Tx) -> bool {
    let Some(id) = s.people.detail.take() else {
        return false;
    };
    if !tx.focused().is_some_and(|key| key.starts_with("ask-")) {
        let target = if s.people.opener_visible.get() {
            format!("person-open-{id}")
        } else {
            "people-search".into()
        };
        tx.focus(target, tx.by_keys() || tx.focus_visible());
    }
    true
}

/// Keeps the open card through a refresh whose list cannot be trusted.
pub(in crate::ui) fn hold_detail(s: &mut State) {
    let Some(id) = s.people.detail.as_deref() else {
        return;
    };
    let person = roster(s).into_iter().find(|person| key(&person.name) == id);
    if person.is_some() {
        s.people.held = person;
    }
}

/// Closes the open card when a trusted list no longer has its person.
pub(in crate::ui) fn close_vanished_detail(s: &mut State) {
    s.people.held = None;
    let Some(id) = s.people.detail.as_deref() else {
        return;
    };
    if !roster(s).iter().any(|person| key(&person.name) == id) {
        s.people.detail = None;
    }
}

/// Moves focus to the search box unless it is somewhere that outlives the person `id`.
pub(in crate::ui) fn focus_search_after(s: &State, id: &str, tx: &mut Tx) {
    let kept = tx.focused_path().is_some()
        && !tx.focus_within("people-panel")
        && !tx.focus_within(&format!("person-{id}"));
    if s.page() == nav::Page::People && !kept {
        tx.focus("people-search", tx.focus_visible());
        tx.scroll_into_view_in("people-scroll", "people-search");
    }
}

fn person_meetings<'a>(
    meetings: &'a [Meeting],
    affiliations: &Affiliations,
    teams: &Teams,
    id: &str,
) -> Vec<&'a Meeting> {
    let mut history: Vec<_> = meetings
        .iter()
        .filter(|m| {
            m.summary.people.iter().any(|name| {
                let normalized = key(name);
                // Apply the same speaker exclusions and team aliases as the People roster.
                !matches!(normalized.as_str(), "" | "you" | "me" | "them" | "unknown")
                    && !normalized.starts_with("speaker ")
                    && !normalized.starts_with("them-")
                    && key(&affiliations.owner_name(name, teams)) == id
            })
        })
        .collect();
    history.sort_by(|a, b| Meeting::cmp_newest_first(a, b));
    history
}

fn recurring_meeting(history: &[&Meeting]) -> Option<String> {
    let titles = history
        .iter()
        .map(|m| m.diary_title.as_str())
        .filter(|title| !title.is_empty() && *title != "Untitled meeting");
    let mut counts = HashMap::new();
    for title in titles.clone() {
        *counts.entry(key(title)).or_insert(0) += 1;
    }
    // Use the latest repeated title and count its other recorded occurrences.
    titles.into_iter().find_map(|title| {
        let count = counts[&key(title)];
        (count > 1).then(|| format!("{} +{}", flat(title), count - 1))
    })
}

pub(super) fn short_day(date: NaiveDate, today: NaiveDate) -> String {
    match (today - date).num_days() {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        2..=7 => date.format("%a %-d %b").to_string(),
        _ if date.year() == today.year() => date.format("%-d %b").to_string(),
        _ => date.format("%-d %b %Y").to_string(),
    }
}

fn property(label: &str, value: String, p: Palette) -> El {
    property_row(
        label,
        roles::SMALL
            .medium()
            .wrap(value, p.ink)
            .min_w(0.0)
            .grow(1.0),
        p,
    )
}

fn property_row(label: &str, value: El, p: Palette) -> El {
    row()
        .w_full()
        .min_h(Size::CONTROL)
        .gap(Space::X10)
        .items_center()
        .child(roles::META.wrap(label, p.faint).w(78.0))
        .child(value.min_w(0.0))
}

#[derive(Default)]
pub(super) struct HistoryPages {
    person: Option<String>,
    shown: [usize; 3],
}

enum History {
    Tasks,
    Meetings,
    Pictures,
}

fn history_section(
    history: History,
    shown: [usize; 3],
    rows: impl ExactSizeIterator<Item = El>,
    p: Palette,
) -> Option<El> {
    let (title, noun, control, initial, slot) = match history {
        History::Tasks => ("Open tasks", "tasks", "people-pane-more-tasks", 2, 0),
        History::Meetings => (
            "Recent meetings",
            "meetings",
            "people-pane-more-meetings",
            4,
            1,
        ),
        History::Pictures => ("Pictures", "pictures", "people-pane-more-pictures", 3, 2),
    };
    let total = rows.len();
    let visible = shown[slot].max(initial);
    let more = total.saturating_sub(visible).min(initial);
    let row_key = move |index| format!("{control}-{index}");
    let control_button = (total > initial).then(|| {
        let (label, next) = if more == 0 {
            (format!("Show fewer {noun}"), initial)
        } else {
            let noun = if more == 1 {
                noun.trim_end_matches('s')
            } else {
                noun
            };
            (format!("Show {more} more {noun}"), visible + more)
        };
        let show = move |s: &mut State, tx: &mut Tx| {
            s.people.history_pages.get_mut().shown[slot] = next;
            if more == 0 {
                tx.focus(control, tx.by_keys() || tx.focus_visible());
                tx.scroll_into_view_in(DETAIL_SCROLL, control);
            } else {
                let first_new = row_key(visible);
                tx.focus(first_new.clone(), tx.by_keys() || tx.focus_visible());
                tx.scroll_key_to(format!("{DETAIL_SCROLL}/{first_new}"), 0.0);
            }
        };
        button(label, control, ButtonRole::Ghost, p)
            .on_press(show)
            .on_key(plain_enter(show))
    });
    let heading = row()
        .gap(Space::X6)
        .items_center()
        .mb(Space::X4)
        .child(roles::CAPTION.line(title.to_uppercase(), p.ink).shrink())
        .child(roles::META.line(total.to_string(), p.faint))
        .role("heading");
    let preview = rows.take(visible).enumerate();
    let rows = std::iter::once(heading).chain(preview.map(|(i, row)| row.key(row_key(i))));
    (total > 0).then(|| {
        col()
            .key(format!("person-history-{noun}"))
            .self_stretch()
            .mx(-Space::X10)
            .px(Space::X10)
            .gap(Space::X0)
            .children(rows.chain(control_button))
    })
}

fn wrap(role: roles::Role, text: impl Into<String>, ink: Color) -> El {
    role.wrap(text, ink).wrap_anywhere()
}

fn task_row(task: &TaskItem, p: Palette) -> El {
    let title = flat(&task.title);
    let (mark, status_ink) = match (task.done, task.status) {
        (true, _) => (&icons::DONE, p.ok),
        (_, TaskStatus::Todo) => (&icons::CIRCLE, p.faint),
        (_, TaskStatus::Waiting) => (&icons::CIRCLE, p.warn),
        (_, TaskStatus::Review) => (&icons::CIRCLE_DOT, p.task_status),
    };
    let mut meta = row()
        .gap(4.0)
        .items_center()
        .child(roles::META.bold().line(task.status_label(), status_ink));
    if let Some(raw) = &task.due {
        let date = task
            .due_date
            .map_or_else(|| raw.clone(), |date| date.format("%a %-d %b").to_string());
        meta = meta
            .child(roles::META.line("·", p.faint))
            .child(roles::META.line(format!("Due {date}"), p.soft));
    }
    if !task.manual && !task.meeting_title.is_empty() {
        meta = meta
            .child(roles::META.line("·", p.faint))
            .child(roles::META.line(flat(&task.meeting_title), p.soft));
    }
    let id = task.meeting_id.clone();
    let index = task.index;
    let open = move |s: &mut State, _tx: &mut Tx| {
        s.go_home();
        s.view = tasks::View::Tasks;
        s.open_task(&id, index);
    };
    pressable(
        list_row(
            [
                icons::draw(mark, 16.0, status_ink),
                col()
                    .min_w(0.0)
                    .grow(1.0)
                    .gap(2.0)
                    .child(wrap(roles::SMALL.medium(), title.as_str(), p.ink))
                    .child(meta),
            ],
            ListRowVariant::Tall,
            ListRowState::Rest,
            p,
        )
        .px(Space::X0),
    )
    .label(format!("Open the task: {title}"))
    .focus_ring(1.0, 0.0, p.line)
    .hover(p.chip)
    .focus_fill(p.chip)
    .on_press(open.clone())
    .on_key(plain_enter(open))
}

fn meeting_row(meeting: &Meeting, today: NaiveDate, p: Palette) -> El {
    let id = meeting.id.clone();
    let full = flat(&meeting.diary_title);
    let open = move |s: &mut State, tx: &mut Tx| s.select(&id, tx);
    let date = meeting.started.map(|d| short_day(d.date_naive(), today));
    pressable(
        row()
            .min_h(row_height(Size::NAV))
            .gap(Space::X8)
            .items_center()
            .px(Space::X10)
            .mx(-Space::X10)
            .radius(corner(Radius::ROW))
            .children(date.map(|date| roles::META.line(date, p.soft).w(72.0)))
            .child(
                roles::SMALL
                    .line(full.clone(), p.ink)
                    .help(full.clone())
                    .min_w(0.0)
                    .grow(1.0),
            ),
    )
    .label(format!("Open {full}"))
    .focus_ring(1.0, 0.0, p.line)
    .hover(p.chip)
    .focus_fill(p.chip)
    .on_press(open.clone())
    .on_key(plain_enter(open))
}

fn focus_ask_input(_: &mut State, tx: &mut Tx) {
    tx.focus("ask-input", tx.by_keys() || tx.focus_visible());
}

fn prefill_ask(question: String) -> impl Fn(&mut State, &mut Tx) + Clone + 'static {
    move |s, tx| {
        // Like the Ask dock's own chips, never replace a draft the user is typing.
        if s.question.text.trim().is_empty() {
            s.question = TextEdit::new(&question);
        }
        s.question.focused = true;
        focus_ask_input(s, tx);
    }
}

fn confirm_box(
    s: &State,
    person: &Person,
    evidence: &sidenote::core::people::SuggestionEvidence,
    p: Palette,
) -> El {
    let name = person.name.clone();
    let reason = confirm_reason(evidence);
    let next = "people-panel-close";
    row()
        .key("people-pane-confirm-box")
        .w_full()
        .gap(Space::X10)
        .items_start()
        .px(Space::X12)
        .py(Space::X10)
        .radius(corner(Radius::CARD))
        .fill(p.card)
        .border(Elevation::RING_SPREAD, p.line)
        .role("group")
        .label(format!("Our team? for {}", person.name))
        .focusable(true)
        .focus_ring(2.0, 1.0, p.accent)
        .child(icons::draw(&CONFIRM_ICON, 15.0, p.warn).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(Space::X0)
                .gap(Space::X2)
                .child(roles::CONTROL.medium().line("Our team?", p.ink))
                .child(roles::META.wrap(reason, p.faint))
                .child(
                    row()
                        .flex_wrap()
                        .gap(Space::X6)
                        .mt(Space::X6)
                        .child(confirm_button(
                            s,
                            person,
                            "pane-confirm",
                            Side::OurTeam,
                            next,
                            p,
                        ))
                        .child(confirm_button(
                            s,
                            person,
                            "pane-confirm",
                            Side::External,
                            next,
                            p,
                        )),
                ),
        )
        .on_key(move |s: &mut State, event, tx| {
            if s.edit_busy || tx.key_repeat() {
                return false;
            }
            let Some(side) = confirm_side_key(event) else {
                return false;
            };
            answer_person(s, tx, &name, side, next);
            true
        })
}

fn person_card(s: &State, person: &Person, k: &Kit, p: Palette, shown: [usize; 3]) -> El {
    let id = key(&person.name);
    let teams = &s.tasks.teams;
    let affiliations = &s.people.affiliations;
    let email = companies::person_email(s, &person.name);
    let history = person_meetings(&s.meetings, affiliations, teams, &id);
    let own_tasks: Vec<_> = s
        .tasks
        .all
        .iter()
        .filter(|task| {
            let owner = task.owner.as_deref();
            s.config.features.tasks
                && owner.is_some_and(|owner| key(&affiliations.owner_name(owner, teams)) == id)
        })
        .collect();
    let tasks: Vec<_> = own_tasks.iter().copied().filter(|t| !t.done).collect();
    let today = chrono::Local::now().date_naive();
    let meetings = match person.last_seen {
        Some(date) => format!("{}, last seen {}", person.meetings, short_day(date, today)),
        None => person.meetings.to_string(),
    };
    let side = match person.side {
        Some(Side::OurTeam) => "Our team",
        Some(Side::External) => "External",
        None => "Relationship not set",
    };
    let chips = [
        person.team.as_ref().map(|team| team.name.clone()),
        Some(side.into()),
        recurring_meeting(&history),
    ];
    let recurring = chips[2].clone();
    let chips = chips
        .into_iter()
        .take(2)
        .flatten()
        .map(|text| {
            row()
                .min_h(Size::CHIP)
                .items_center()
                .px(Space::X10)
                .py(Space::X2)
                .radius(Radius::CHIP)
                .fill(p.chip)
                .child(
                    wrap(roles::META.medium(), text, p.soft)
                        .shrink()
                        .min_w(Space::X0),
                )
                .shrink()
                .min_w(Space::X0)
        })
        .chain(recurring.map(|text| {
            row()
                .min_h(Size::CHIP)
                .gap(Space::X5)
                .items_center()
                .px(Space::X10)
                .py(Space::X2)
                .radius(Radius::CHIP)
                .fill(p.chip)
                .child(icons::draw(&icons::DIARY, 12.0, p.soft))
                .child(wrap(roles::META, text, p.soft).shrink().min_w(Space::X0))
                .shrink()
                .min_w(Space::X0)
        }));
    let name = person.name.clone();
    let edit_company = move |s: &mut State, _: &mut Tx| s.edit_person_company(&name);
    let (company_text, company_palette) = match company_name(s, person) {
        Some(company) => (company.to_string(), p),
        None => {
            let mut faint = p;
            faint.ink = p.faint;
            ("No company".to_string(), faint)
        }
    };
    let company_label = format!(
        "Choose company for {}. Current company: {company_text}",
        person.name
    );
    let company = button(
        company_text.clone(),
        "person-card-company",
        ButtonRole::Ghost,
        company_palette,
    )
    .label(company_label)
    .help(company_text)
    .button_disabled(s.company_edit_blocked())
    .on_press(edit_company.clone())
    .on_key(plain_enter(edit_company));
    let title = wrap(roles::TITLE.bold(), &person.name, p.ink).w_full();
    let address = email.map(|email| wrap(roles::META, email, p.soft).key("person-email-address"));
    let mut picture_refs = Vec::new();
    for task in &own_tasks {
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
                r.status == sidenote::core::memory::RecordStatus::Active
                    && r.people
                        .iter()
                        .any(|name| key(&affiliations.owner_name(name, teams)) == id)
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
    let picture_rows: Vec<El> = picture_refs
        .into_iter()
        .enumerate()
        .map(|(i, reference)| s.picture_link_row(reference, format!("person-picture-{i}"), p))
        .collect();
    let task_rows = tasks.into_iter().map(|task| task_row(task, p));
    let meeting_rows = history
        .into_iter()
        .map(|meeting| meeting_row(meeting, today, p));
    let first = person
        .name
        .split_whitespace()
        .next()
        .unwrap_or(&person.name);
    let ask_field = pressable(ask_pill(
        [
            icons::draw(&icons::SEARCH, 13.0, p.faint),
            roles::CONTROL.line(format!("Ask about {first}"), p.soft),
        ],
        false,
        p,
    ))
    .key(format!("person-ask-{id}"))
    .label(format!("Ask about {}", person.name))
    .on_press(focus_ask_input)
    .on_key(plain_enter(focus_ask_input));
    let prompt = |label: String| {
        let ask = prefill_ask(label.clone());
        pressable(kit_chip(label.clone(), ChipVariant::Quiet, p))
            .key(format!("person-prompt-{}", label.to_lowercase()))
            .label(label)
            .on_press(ask.clone())
            .on_key(plain_enter(ask))
    };
    col()
        .key("person-card")
        .w_full()
        .items_start()
        .px(Space::X20)
        .pb(Space::X20)
        .gap(Space::X12)
        .child(
            row()
                .key("person-header")
                .w_full()
                .gap(Space::X12)
                .items_center()
                .child(avatar_sized(&person.name, 48.0, p))
                .child(
                    col()
                        .min_w(Space::X0)
                        .grow(1.0)
                        .gap(Space::X2)
                        .child(title.role("heading"))
                        .children(address.map(|line| line.w_full().selectable(true))),
                ),
        )
        .child(row().w_full().gap(Space::X6).flex_wrap().children(chips))
        .children(
            person
                .suggestion
                .as_ref()
                .filter(|_| s.config.ask_when_unsure)
                .map(|evidence| confirm_box(s, person, evidence, p)),
        )
        .children(
            s.people
                .notice
                .as_deref()
                .filter(|_| s.people.notice_in_card())
                .map(|message| error_state("Could not update People", message, None, p)),
        )
        .children(
            s.meeting_ui
                .memory_warning
                .as_deref()
                .filter(|warning| s.notice.as_deref() == Some(*warning))
                .map(|note| notice_bar(note, p).key("person-to-close-notice")),
        )
        .children(crate::ui::meeting::to_close::for_person(s, &person.name, p))
        .child(
            col()
                .key("person-properties")
                .w_full()
                .gap(Space::X2)
                .child(property_row("Company", company, p))
                .children(
                    (s.companies.person.as_deref() == Some(&person.name)).then(|| {
                        companies::person_editor(s, k, p, companies::company_notice(s, p))
                    }),
                )
                .child(property_row("Relationship", side_control(person, p), p))
                .child(property("Meetings", meetings, p))
                .children(
                    s.config
                        .features
                        .tasks
                        .then(|| property("Open tasks", person.open.to_string(), p)),
                )
                .children(
                    (!person.aliases.is_empty())
                        .then(|| property("Also known as", person.aliases.join(", "), p)),
                ),
        )
        .child(
            col().w_full().gap(Space::X8).child(ask_field).child(
                row()
                    .w_full()
                    .gap(Space::X6)
                    .flex_wrap()
                    .child(prompt(format!("Prep my next meeting with {first}")))
                    .child(prompt(format!("What am I waiting on from {first}?"))),
            ),
        )
        .children(history_section(History::Tasks, shown, task_rows, p))
        .children(history_section(History::Meetings, shown, meeting_rows, p))
        .children(history_section(
            History::Pictures,
            shown,
            picture_rows.into_iter(),
            p,
        ))
}

pub(in crate::ui) fn view(s: &State, k: &Kit, p: Palette, narrow: bool, layer: &mut Vec<El>) -> El {
    let people = roster(s);
    let person = s.people.detail.as_ref().and_then(|id| {
        people
            .iter()
            .chain(&s.people.held)
            .find(|person| key(&person.name) == *id)
    });
    let mut pages = s.people.history_pages.borrow_mut();
    let selected = person.and(s.people.detail.as_deref());
    if pages.person.as_deref() != selected {
        pages.person = selected.map(str::to_owned);
        pages.shown = [0; 3];
    }
    let shown = pages.shown;
    let team = s.people.team_editor_visible();
    let card_edit =
        person.is_some_and(|person| s.companies.person.as_deref() == Some(&person.name));
    let body = if team {
        Some(teams::editor(s, k, p))
    } else {
        person.map(|person| person_card(s, person, k, p, shown))
    };
    let width = (s.app_w.get() - nav::width(s)).max(0.0);
    let layout = pane_layout(width, s.app_h.get(), narrow, body.is_some());
    let covering = layout.list.is_none();
    s.people.covering.set(covering);
    let held = pane_layout(width, s.app_h.get(), narrow, true)
        .list
        .map(|list| {
            let left = ((width - Size::PAGE_MAX) / 2.0).max(0.0);
            list.width - left - 2.0 * Size::PAGE_GUTTER
        });
    let mut hidden_menus = Vec::new();
    let list_layer = if covering {
        &mut hidden_menus
    } else {
        &mut *layer
    };
    let list = list(
        s,
        k,
        p,
        (width, held, body.is_some()),
        &people,
        card_edit,
        list_layer,
    );
    let list = if covering {
        // Keep the list's scroll and focus targets mounted beneath the covering detail.
        list.opacity(0.0).inert().a11y_hidden()
    } else {
        list
    };
    let scroll = if covering {
        DETAIL_SCROLL
    } else {
        "people-scroll"
    };
    let primary = col()
        .key("people-primary")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(list)
        .child(ask::overlay(s, k, p, scroll, layer));
    let detail = layout.detail.zip(body).map(|(detail, body)| {
        let close_action = |s: &mut State, tx: &mut Tx| {
            if !close_detail(s, tx) {
                teams::cancel(s);
                tx.blur();
            }
        };
        let close_btn = crate::ui::widgets::icon_button(
            &icons::X,
            "Close",
            "people-panel-close",
            ButtonRole::Ghost,
            p,
        )
        .button_disabled(team && s.edit_busy)
        .on_press(close_action)
        .on_key(plain_enter(close_action));
        let top = row()
            .w_full()
            .h(Size::ASK)
            .px(Space::X16)
            .items_center()
            .justify_between()
            .child(if covering {
                pressable(
                    roles::CONTROL
                        .medium()
                        .icon_label("\u{2039}  People", p.soft),
                )
                .key("people-panel-back")
                .label("Back to People (Escape)")
                .px(Space::X8)
                .py(Space::X4)
                .radius(corner(Radius::ROW))
                .hover(p.chip)
                .on_press(close_action)
                .on_key(plain_enter(close_action))
            } else {
                roles::META.line(if team { "Team" } else { "Person" }, p.faint)
            })
            .child(close_btn);
        let scroll = ask::detail_scroll(s, body, DETAIL_SCROLL, covering);
        // A new person gets a fresh viewport without changing the Ask scroll scope.
        let person_key = selected.unwrap_or("team-editor");
        let viewport = col().key(person_key).grow(1.0).min_h(0.0);
        let panel = col()
            .key("people-panel")
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(p.card)
            .child(top)
            .child(viewport.child(scroll));
        if covering {
            // Match the live list height so a focused or expanded Ask stays below the detail.
            let height =
                rune::memo::layout_with("people-scroll", |rect| rect[3]).unwrap_or_default();
            panel.w_full().h(height).absolute(0.0, 0.0)
        } else {
            pane_edge(panel, p).w(detail.width).fill(p.card)
        }
    });
    let page = row()
        .key("people-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg);
    let covered_menu = s
        .more_menu
        .as_ref()
        .filter(|key| covering && key.starts_with("person-menu-"))
        .cloned();
    let team_editor_closed =
        s.people.team_editor.is_none() && s.people.team_editor_origin.is_some();
    let page = if covered_menu.is_some() || team_editor_closed {
        // Reconcile after layout, when the revealed list can accept focus.
        page.on_layout_tx(move |s: &mut State, _, tx| {
            if covered_menu.is_some() && s.more_menu == covered_menu {
                s.more_menu = None;
            }
            if team_editor_closed && s.people.team_editor.is_none() {
                teams::restore_editor_focus(s, tx);
            }
        })
    } else {
        page
    };
    if covering {
        page.children(detail).child(primary)
    } else {
        page.child(primary).children(detail)
    }
}

#[cfg(test)]
#[path = "pane_tests.rs"]
mod tests;
