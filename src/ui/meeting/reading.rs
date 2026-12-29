//! Reading switches the main column between notes and transcript beside the action rail.
#[cfg(test)]
use super::note_frame::title_style;
use super::*;
use crate::ui::kit::tokens::{Radius, Space, corner, row_height};
use crate::ui::roles::{CONTROL, META, READ};
use crate::ui::{icons, kit::motion, list::flat, notes_status, rows, tasks, widgets};
use rune::KeyEvent;
use rune_kit::{Placement, Popover};
use sidenote::core::{self, TaskItem, TaskStatus, Urgency};
use std::{borrow::Cow, collections::BTreeSet, rc::Rc};

const SUMMARY_INDENT: f32 = 16.0;
const POINT_GAP: f32 = 9.0;
const RAIL_GROUP_CAP: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RailSection {
    EveryoneElse,
    People,
    Remembered,
}

#[derive(Default)]
pub(crate) struct RailVisit {
    your_done_open: bool,
    other_done_open: bool,
    open: Option<RailSection>,
    kept: BTreeSet<tasks::TaskIdentity>,
}

enum RailKey {
    Task(usize, tasks::TaskIdentity),
    More,
    YourDone,
    OtherDone,
    Toggle(RailSection),
    Link,
}

fn toggle_section(s: &mut State, target: RailSection) {
    let slot = &mut s.meeting_ui.rail.open;
    *slot = if *slot == Some(target) {
        None
    } else {
        Some(target)
    };
}

fn toggle_everyone(s: &mut State) {
    toggle_section(s, RailSection::EveryoneElse);
}

fn toggle_people(s: &mut State) {
    toggle_section(s, RailSection::People);
}

fn toggle_remembered(s: &mut State) {
    toggle_section(s, RailSection::Remembered);
}

pub fn return_key(origin: &str) -> String {
    if origin.starts_with("pt-") {
        format!("meeting-point-{origin}")
    } else if let Some(index) = origin.strip_prefix("todo-") {
        format!("meeting-task-{index}")
    } else {
        origin.into()
    }
}

pub fn menu_items(s: &State, m: &Meeting, menu: El, p: Palette) -> El {
    let id = m.id.clone();
    let has_transcript = !m.lines.is_empty();
    let template = if s.meeting_ui.instructions_pending {
        if s.ai_notes.pending.is_some() {
            "Loading..."
        } else {
            "Unavailable"
        }
    } else if s.meeting_ui.summary_template_is_standard(&m.id) {
        "Standard"
    } else {
        "Your instructions"
    };
    let move_row = (super::main_tab(s, m) == super::Tab::Steps)
        .then(|| {
            let trigger = format!("more-meeting-{}-button", m.id);
            crate::ui::annotations::move_note_meeting_row(s, &m.id, &trigger, p)
        })
        .flatten();
    menu.children(personal::summary::actions(s, m, p)).children(move_row)
    .children(m.timed().then(|| {
        widgets::menu_row("Go to time", p, None, None, None)
            .key("transcript-time-toggle")
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.more_menu = None;
                if s.meeting_tab != Tab::Transcript {
                    s.set_meeting_tab(Tab::Transcript);
                }
                s.meeting_ui.time_open = true;
                tx.focus("transcript-jump", true);
            })
    }))
    .children(crate::ui::screen_recording::entry(s, Some(&m.id), p))
    .child(
        widgets::menu_row("Copy transcript", p, None, None, None)
            .disabled(!has_transcript)
            .focusable(has_transcript)
            .layer_opacity(if has_transcript { 1.0 } else { 0.5 })
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.copy_transcript(&id, tx)),
    )
    .child(widgets::menu_row("Write an email", p, None, None, None).on_press(|s: &mut State| {
        s.more_menu = None;
        s.question = TextEdit::new(
            "Draft a short email about this meeting. Use only what was discussed and keep it ready to copy.",
        );
        s.question.focused = true;
    }))
    .child(widgets::menu_separator(p))
    .child(
        widgets::menu_row("Summary template", p, Some(template), None, None)
            .key("meeting-menu-summary-template")
            .on_press(|s: &mut State| {
                s.more_menu = None;
                s.open_hex();
                crate::ui::prompt_library::show(s, "meeting-summary");
            }),
    )
    .children(super::transcribe_again::menu_rows(s, m, p))
}

fn transcript_status(s: &State, m: &Meeting) -> core::retranscribe::TranscriptStatus {
    s.transcribe
        .status
        .as_ref()
        .filter(|(id, _)| id == &m.id && m.device.is_none())
        .map(|(_, status)| *status)
        .unwrap_or_default()
}

fn notes_fact(s: &State, m: &Meeting, p: Palette) -> Option<El> {
    use core::{
        meeting_parts::Phase,
        notes::{JobState, Request},
    };

    let job = s.ai_notes.jobs.get(&m.id).filter(|_| m.device.is_none());
    if m.device.is_none()
        && (job.is_some_and(|job| matches!(job.state, JobState::Queued | JobState::Running))
            || s.pending_notes_submissions.contains_key(&m.id))
    {
        return None;
    }
    let phase = transcript_status(s, m).phase;
    let (label, dot, ink) = match (phase, job) {
        (Some(Phase::Recording), _) => return None,
        (Some(Phase::Paused), _) => ("Paused", p.warn, p.ink),
        (_, Some(job)) if notes_status::is_failure(&job.state) => {
            let label = if matches!(job.request, Some(Request::SortAgain | Request::RedoTasks)) {
                notes_status::job_label(job)
            } else {
                "Notes failed"
            };
            (label, p.danger, p.ink)
        }
        (_, Some(job)) if notes_status::edits_need_confirm(job) => ("Edits kept", p.warn, p.ink),
        _ => return None,
    };
    let status = roles::Role {
        lh: roles::TITLE.lh,
        ..CONTROL.medium()
    };
    Some(
        row()
            .key("meeting-notes-state")
            .gap(6.0)
            .items_center()
            .child(widgets::dot(8.0, dot).a11y_hidden())
            .child(status.line(label, ink).key("meeting-notes-state-text")),
    )
}

fn meeting_facts(m: &Meeting, p: Palette) -> Option<El> {
    let date = m
        .started
        .map(|d| d.format("%a %-d %b, %H:%M").to_string())?;
    let name = format!("Date: {date}");
    Some(
        row()
            .key("meeting-facts")
            .min_h(Space::X20)
            .gap(14.0)
            .items_center()
            .role("text")
            .label(name)
            .focusable(true)
            .focus_ring(2.0, 1.0, p.accent)
            .child(
                row().key("meeting-date").child(
                    roles::COMPACT_SECTION
                        .regular()
                        .line(date, p.soft)
                        .a11y_hidden(),
                ),
            ),
    )
}

fn view_switch(s: &State, k: &Kit, m: &Meeting, p: Palette) -> El {
    let current = main_tab(s, m);
    let has_steps = !s.meeting_pictures(&m.id).is_empty();
    let tabs: Vec<(usize, Tab, &str, &str)> = [
        (0, Tab::Summary, MEETING_TAB_LABELS[0], READING_TAB_KEYS[0]),
        (3, Tab::Steps, MEETING_TAB_LABELS[3], READING_TAB_KEYS[3]),
        (1, Tab::Notes, MEETING_TAB_LABELS[1], READING_TAB_KEYS[1]),
        (
            2,
            Tab::Transcript,
            MEETING_TAB_LABELS[2],
            READING_TAB_KEYS[2],
        ),
    ]
    .into_iter()
    .filter(|(_, tab, _, _)| match tab {
        Tab::Steps => has_steps,
        Tab::Notes => !m.notes.is_empty(),
        _ => true,
    })
    .collect();
    let count = tabs.len();
    note_frame::tab_group(p)
        .h(26.0)
        .gap(1.0)
        .radius(corner(8.0))
        .key("meeting-view")
        .label("Meeting view")
        .children(
            tabs.into_iter()
                .enumerate()
                .map(|(pos, (index, tab, name, key))| {
                    let on = tab == current;
                    let enabled = tab != Tab::Transcript || super::transcript_available(s, m);
                    let mut control = row()
                        .key(key.to_owned())
                        .role("radio")
                        .label(name)
                        .position_in_set(pos + 1, count)
                        .disabled(!enabled)
                        .layer_opacity(if enabled { 1.0 } else { 0.5 })
                        .focusable(enabled)
                        .focus_selected(on)
                        .focus_ring(2.0, 1.0, p.accent)
                        .h(22.0)
                        .px(10.0)
                        .center()
                        .radius(corner(6.0))
                        .token_motion(k.motion.control)
                        .hover(p.button_hover)
                        .on_press(move |s: &mut State| {
                            s.set_meeting_tab(tab);
                        })
                        .child(
                            (if on { META.bold() } else { META })
                                .line(name, if on { p.ink } else { p.soft })
                                .key(format!("meeting-view-label-{index}"))
                                .a11y_hidden(),
                        );
                    if on {
                        control =
                            motion::selected_with(control, "meeting-view", 6.0, p.bg, |pill| {
                                pill.shadow(1.0, 2.0, p.shadow)
                            });
                    }
                    if enabled { control } else { control.inert() }
                }),
        )
}

const ENGLISH_ONLY: &str = "English-only transcript. Hindi or Telugu parts may be missing.";

fn english_only(s: &State, m: &Meeting) -> bool {
    main_tab(s, m) == Tab::Summary
        && m.has_summary()
        && m.summary_language == Some(core::notes::Language::EnglishOnly)
}

pub(super) fn status_chip(
    s: &State,
    k: &Kit,
    m: &Meeting,
    p: Palette,
    layer: &mut Vec<El>,
) -> Option<El> {
    let tab = main_tab(s, m);
    if let Some(message) = super::transcribe_again::missing_reason(s, m) {
        return Some(super::transcribe_again::missing_notice(s, m, message, p));
    }
    let status = transcript_status(s, m);
    let limited = m.interrupted || status.live_only.is_some() || status.missing.is_some();
    let warning = || {
        if let Some(audio) = status.live_only {
            let text = if audio {
                "This transcript uses live text only. Some words may be missing."
            } else {
                "Only the live transcript was saved. Some words may be missing."
            };
            return roles::SMALL.wrap(text, p.ink).key("meeting-live-only");
        }
        if let Some(side) = status.missing {
            use sidenote::core::retranscribe::MissingAudio;
            let text = match side {
                MissingAudio::Microphone => {
                    "Part of your microphone audio is missing from this transcript."
                }
                MissingAudio::System => "Part of the call audio is missing from this transcript.",
                MissingAudio::Unspecified => "Part of the audio is missing from this transcript.",
            };
            return roles::SMALL.wrap(text, p.ink).key("meeting-audio-missing");
        }
        roles::SMALL
            .wrap(core::export::INTERRUPTED, p.ink)
            .key("meeting-interrupted")
    };
    if tab != Tab::Summary {
        return (tab == Tab::Transcript && limited).then(warning);
    }
    let stale = || {
        core::export::stale_notes_notice(m)
            .map(|text| roles::SMALL.wrap(text, p.soft).key("meeting-stale-notes"))
    };
    let english = english_only(s, m);
    let engine = notes_status::meeting_engine_message(s, m);
    if !english && engine.is_none() {
        return limited.then(warning).or_else(stale);
    }
    fn toggle_status(s: &mut State, tx: &mut Tx) {
        s.meeting_ui.status_open = !s.meeting_ui.status_open;
        if s.meeting_ui.status_open && tx.by_keys() {
            tx.focus_when_shown("meeting-status-settings", true);
        }
    }
    let status_key = |s: &mut State, e: &KeyEvent, tx: &mut Tx| {
        if e.key == Key::Escape {
            if !s.meeting_ui.status_open {
                return false;
            }
            s.meeting_ui.status_open = false;
            tx.focus("meeting-status", true);
            return true;
        }
        if e.key != Key::Enter || e.mods != rune::Mods::default() {
            return false;
        }
        if !tx.key_repeat() {
            toggle_status(s, tx);
        }
        true
    };
    let name = if english {
        "Transcript status: English only"
    } else {
        "Transcript status"
    };
    let toggle = pressable(
        col()
            .w_full()
            .px(8.0)
            .py(4.0)
            .gap(2.0)
            .children(limited.then(warning).or_else(stale))
            .children(english.then(|| {
                roles::SMALL
                    .wrap(ENGLISH_ONLY, p.ink)
                    .key("meeting-english-only")
            }))
            .children(
                engine.map(|copy| roles::SMALL.wrap(copy, p.ink).key("meeting-engine-status")),
            ),
    )
    .key("meeting-status")
    .label(name)
    .help(name)
    .hover(p.chip)
    .focus_ring(2.0, 1.0, p.accent)
    .on_key(status_key)
    .on_press(toggle_status);
    let close_on_escape = |s: &mut State, e: &KeyEvent, tx: &mut Tx| {
        if e.key != Key::Escape || !s.meeting_ui.status_open {
            return false;
        }
        s.meeting_ui.status_open = false;
        tx.focus("meeting-status", true);
        true
    };
    let body = col()
        .w(274.0)
        .px(2.0)
        .gap(8.0)
        .on_key(close_on_escape)
        .child(
            quiet_button("Open language settings", "meeting-status-settings", p)
                .self_start()
                .on_press(|s: &mut State| {
                    s.meeting_ui.status_open = false;
                    s.open_hex();
                    s.hex.section = crate::ui::hex::Section::MeetingModels;
                }),
        );
    let mut kit = k.clone();
    kit.c.surface_raised = p.raised;
    kit.radius.md = corner(10.0);
    Some(
        Popover::new("meeting-status-popover")
            .label("Transcript status")
            .trigger(toggle)
            .open(s.meeting_ui.status_open)
            .placement(Placement::BottomStart)
            .on_close(|s: &mut State| s.meeting_ui.status_open = false)
            .child(body)
            .build(&kit, layer),
    )
}

fn side_panel_toggle(s: &State, m: &Meeting, p: Palette) -> Option<El> {
    if !wide(s) || !rail_content(s, m).has_content() {
        return None;
    }
    let open = s.meeting_ui.side_panel_open;
    let label = if open {
        "Close the panel"
    } else {
        "Show the side panel"
    };
    let icon = if open {
        &icons::PANEL_CLOSE
    } else {
        &icons::PANEL_OPEN
    };
    Some(
        widgets::icon_button(
            icon,
            label,
            "meeting-side-panel-toggle",
            widgets::ButtonRole::Ghost,
            p,
        )
        .size(28.0, 28.0)
        .expanded(open)
        .on_press(State::toggle_meeting_side_panel),
    )
}

fn header(
    s: &State,
    k: &Kit,
    m: &Meeting,
    frame: super::MeetingFrame,
    p: Palette,
    layer: &mut Vec<El>,
    sections: Option<El>,
) -> El {
    let menu = more::menu(s, k, m, "meeting", p, layer);
    let mut actions = Vec::new();
    actions.extend(crate::ui::list::mark_screen_button(
        s,
        "meeting-mark-screen",
        p,
    ));
    actions.extend(side_panel_toggle(s, m, p));
    let title_action = if actions.is_empty() {
        menu
    } else {
        row()
            .gap(Space::X4)
            .items_center()
            .children(actions)
            .child(menu)
    };
    let label = s
        .meeting_return
        .as_ref()
        .map_or("Back to Notes", |place| place.origin.label());
    let back = pressable(
        row()
            .size(30.0, 30.0)
            .center()
            .radius(corner(8.0))
            .hover(p.chip)
            .child(icons::draw(&icons::CHEVRON_LEFT, 18.0, p.soft).a11y_hidden()),
    )
    .label(label)
    .help(label)
    .focus_ring(2.0, 1.0, p.accent)
    .key("meeting-back")
    .on_press(State::back_to_notes)
    .on_key(|s: &mut State, event, tx| {
        if event.key != Key::Enter || event.mods != rune::Mods::default() {
            return false;
        }
        if !tx.key_repeat() {
            s.back_to_notes(tx);
        }
        true
    });
    let mut facts_items: Vec<_> = notes_fact(s, m, p).into_iter().collect();
    let date = meeting_facts(m, p);
    let project = project::reading_chip(s, k, &m.id, p, layer);
    if date.is_some() || project.is_some() {
        let divider = (date.is_some() && project.is_some()).then(|| {
            roles::COMPACT_SECTION
                .regular()
                .line("·", p.soft)
                .key("meeting-project-divider")
                .a11y_hidden()
        });
        facts_items.push(
            row()
                .min_w(0.0)
                .shrink()
                .max_w_full()
                .items_center()
                .gap(4.0)
                .children(date)
                .children(divider)
                .children(project.map(|item| item.shrink())),
        );
    }
    facts_items.extend(super::transcribe_again::progress(s, m, p));
    let title = flat(&m.title);
    note_frame::NoteFrame {
        key_prefix: "meeting",
        title: &title,
        back,
        title_action,
        align_action_to_top: frame.phone,
        back_overhang: frame.back_overhang,
        reading_rhythm: true,
        gutter: frame.side,
        facts: facts_items,
        tabs: view_switch(s, k, m, p),
        sections,
        status: status_chip(s, k, m, p, layer),
    }
    .build(p)
    .children(
        crate::ui::live::parts_status(s, p)
            .map(|status| status.mb(crate::ui::kit::tokens::Space::X16)),
    )
    .children(project::form(s, k, &m.id, p))
}

/// A summary line's mark: solid on a point, hollow on a reply. It stays on the first text line.
fn bullet(reply: bool, origin: &str, p: Palette) -> El {
    let mark = if reply {
        el().size(5.0, 5.0).radius(2.5).border(1.0, p.mark)
    } else {
        widgets::dot(5.0, p.mark)
    };
    let height = READ.style().line_height;
    el().size(SUMMARY_INDENT, height)
        .child(mark.key(format!("meeting-bullet-{origin}")).pin(
            Some(3.0),
            Some(10.0 * height / READ.lh),
            None,
            None,
        ))
}

fn point(s: &State, pt: &Point, origin: String, timed: bool, p: Palette) -> El {
    let key = format!("meeting-point-{origin}");
    let source_key = format!("meeting-source-{origin}");
    let decided = pt.kind == "decided";
    let reply = pt.kind == "response";
    let ink = if decided { p.ink } else { p.body };
    let body = (if decided { READ.bold() } else { READ })
        .wrap(&pt.text, ink)
        .key(format!("meeting-point-text-{origin}"))
        .selectable(true)
        .w_full();
    let mut line = row()
        .key(key)
        .w_full()
        .py(if reply { 1.0 } else { 2.0 })
        .pl(if reply { SUMMARY_INDENT } else { 0.0 })
        .radius(corner(6.0))
        .items_start()
        // Pointing at the line, or keyboard focus on its time, tints the row and shows the time.
        .hover(p.chip)
        .hover_group()
        .child(bullet(reply, &origin, p))
        .child(body.grow(1.0).min_w(0.0));
    if timed && let Some(at) = pt.at.iter().find(|at| core::seconds(at).is_some()) {
        let time = at.clone();
        let shown = crate::ui::widgets::recording_time(at);
        let back = origin.clone();
        let pill = pressable(roles::TIME.line(&shown, p.ink))
            .key(source_key)
            .label(format!("Open source at {shown}"))
            .help("Open this line in the transcript")
            .px(6.0)
            .py(2.0)
            .mt(1.0)
            .radius(corner(5.0))
            .fill(p.sel)
            .hover(p.chip)
            .focus_ring(2.0, 1.0, p.accent)
            .group_opacity(0.0, 1.0)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.jump(&time, back.clone(), tx);
            });
        // On a phone the hidden pill would still take its width from the text, so it floats over
        // the row's right end instead, 3 down (the row's 2 and the pill's 1) and 6 in.
        line = line.child(if super::phone(s) {
            pill.pin(None, Some(3.0), Some(6.0), None)
        } else {
            pill.ml(POINT_GAP).mr(6.0)
        });
    }
    if s.back.as_deref() == Some(&origin) {
        line = line.fill(p.sel);
    }
    line
}

fn partial_point(pt: &core::notes::partial::Point, origin: String, p: Palette) -> El {
    let decided = pt.kind == "decided";
    let reply = pt.kind == "response";
    let ink = if decided { p.ink } else { p.body };
    let body = (if decided { READ.bold() } else { READ })
        .wrap(&pt.text, ink)
        .key(format!("partial-point-text-{origin}"))
        .selectable(true)
        .w_full();
    row()
        .key(format!("partial-point-{origin}"))
        .w_full()
        .py(if reply { Space::X1 } else { Space::X2 })
        .pl(if reply { SUMMARY_INDENT } else { Space::X0 })
        .radius(corner(Radius::SEGMENT_COMPACT_ITEM))
        .items_start()
        .child(bullet(reply, &origin, p))
        .child(body.grow(1.0).min_w(Space::X0))
}

/// A topic's points as (summary index, point): decisions, then facts, then open points, each
/// group in the summary's order. A reply travels with the row before it, so a reply to a decision
/// stays under that decision. The index stays the summary's, so row keys and the way back from
/// the transcript do not move.
fn decisions_first(points: &[Point]) -> Vec<(usize, &Point)> {
    let group = |pt: &Point| match pt.kind.as_str() {
        "decided" => 0,
        "open" => 2,
        _ => 1,
    };
    let mut blocks: Vec<Vec<(usize, &Point)>> = Vec::new();
    for (i, pt) in points.iter().enumerate() {
        match blocks.last_mut() {
            Some(block) if pt.kind == "response" => block.push((i, pt)),
            _ => blocks.push(vec![(i, pt)]),
        }
    }
    blocks.sort_by_key(|block| group(block[0].1));
    blocks.into_iter().flatten().collect()
}

pub(in crate::ui) fn saved_generate_offered(s: &State, m: &Meeting) -> bool {
    if s.selected.as_deref() != Some(m.id.as_str())
        || s.notes_blocked_by_parts(&m.id)
        || m.device.is_some()
        || super::transcribe_again::notes_blocked(s, m)
        || (m.lines.is_empty()
            && !super::transcribe_again::words_saved(s, m)
            && !notes_status::ready_to_generate(s, m))
        || s.ai_notes.pending.is_some()
        || s.notes_request_problem().is_some()
        || notes_status::job_in_progress(s, m)
    {
        return false;
    }
    let draft = draft_summary(m);
    let summary = draft.as_ref().unwrap_or(&m.summary);
    let has_steps = next_steps(s, m).next().is_some();
    (!m.has_summary() && draft.is_none()) || !summary_has_content(summary, has_steps)
}

/// Whether the open tab shows a banner whose button writes this meeting's summary.
/// The reading page has its banner on the Summary tab only; the tabbed page always has it.
pub(in crate::ui) fn banner_generates(s: &State, m: &Meeting) -> bool {
    (s.meeting_ui.tabs || main_tab(s, m) == Tab::Summary)
        && notes_status::meeting_banner(s, m, crate::ui::theme::palette(false))
            .is_some_and(|banner| banner.generates)
}

fn empty_summary(s: &State, m: &Meeting, p: Palette) -> El {
    if let Some(device) = &m.device {
        return crate::ui::kit::empty_state::empty_state(
            "No summary yet",
            format!("This meeting was recorded on {device}. Make its notes there."),
            None,
            p,
        )
        .key("meeting-empty-summary");
    }
    if m.lines.is_empty() && !super::transcribe_again::words_saved(s, m) {
        return crate::ui::kit::empty_state::empty_state(
            "No summary yet",
            "There is no transcript to summarise yet.",
            None,
            p,
        )
        .key("meeting-empty-summary");
    }
    let action = (!saved_generate_offered(s, m)).then(|| {
        crate::ui::kit::button::button(
            "Choose an AI tool",
            crate::ui::kit::button::ButtonVariant::Neutral,
            p,
        )
        .key("meeting-empty-summary-choose-tool")
        .on_press(State::open_ai_notes_from_page)
    });
    crate::ui::kit::empty_state::empty_state(
        "No summary yet",
        "Your transcript is saved. Generate notes when you are ready, or choose an AI tool first.",
        action,
        p,
    )
    .key("meeting-empty-summary")
}

fn narrative(
    s: &State,
    m: &Meeting,
    p: Palette,
    visit: &sections::Visit,
    sections: &mut Vec<sections::Section>,
) -> El {
    let mut body = col().key("summary-top").w_full().gap(0.0);
    if main_tab(s, m) == Tab::Transcript {
        return body;
    }
    if main_tab(s, m) == Tab::Notes {
        return body
            .children(personal::action(s, m, p))
            .child(if m.notes.is_empty() {
                roles::READ.wrap("No personal notes for this meeting.", p.soft)
            } else {
                crate::ui::live::your_notes(&m.notes, p).key("sec-your-notes")
            });
    }
    body = body.children(
        to_close::in_summary(s, m)
            .then(|| to_close::section(s, m, false, p))
            .flatten()
            .map(|section| section.mb(Space::X16)),
    );
    let banner = notes_status::meeting_banner(s, m, p);
    let above_summary = banner.as_ref().is_some_and(|banner| banner.above_summary);
    let (top_banner, bottom_banner) = if above_summary {
        (banner.map(|banner| banner.element), None)
    } else {
        (None, banner.map(|banner| banner.element))
    };
    body = body.children(top_banner.map(|banner| banner.mb(crate::ui::kit::tokens::Space::X16)));
    if let Some(partial) = super::partial::shown(s, m) {
        body = body.child(
            roles::META
                .wrap(super::partial::UNFINISHED_NOTICE, p.soft)
                .key("partial-summary-notice")
                .role("status")
                .mb(Space::X12),
        );
        if let Some(title) = super::partial::preview_title(m, partial) {
            let has_body = !partial.context.is_empty() || !partial.topics.is_empty();
            body = body.child(
                roles::COMPACT_SECTION
                    .wrap(title, p.ink)
                    .key("partial-summary-title")
                    .selectable(true)
                    .mb(if has_body { Space::X12 } else { Space::X0 }),
            );
        }
        let mut first = true;
        let mut heading =
            |label: &str, key, first| visit.heading(sections, label, key, first, None, p);
        if !partial.context.is_empty() {
            body = body
                .child(heading("Context", "partial-sec-context".into(), first))
                .child(
                    READ.wrap(flat(&partial.context.join(" ")), p.body)
                        .key("partial-ctx-0")
                        .selectable(true),
                );
            first = false;
        }
        for (ti, topic) in partial.topics.iter().enumerate() {
            body = body.child(heading(
                &topic.title,
                format!("partial-topic-{}", ti + 1),
                first,
            ));
            first = false;
            for (pi, pt) in topic.points.iter().enumerate() {
                body = body.child(
                    partial_point(pt, format!("partial-pt-{ti}-{pi}"), p).mt(if pi == 0 {
                        Space::X0
                    } else {
                        Space::X4
                    }),
                );
            }
        }
        return body;
    }
    let draft = draft_summary(m);
    let summary = draft.as_ref().unwrap_or(&m.summary);
    let steps: Vec<_> = next_steps(s, m).collect();
    if draft.is_some() {
        body = body.child(
            roles::META
                .wrap(DRAFT_NOTICE, p.soft)
                .key("draft-summary-notice")
                .mb(12.0),
        );
    }
    if (!m.has_summary() && draft.is_none()) || !summary_has_content(summary, !steps.is_empty()) {
        if super::transcribe_again::missing_reason(s, m).is_some()
            || (m.lines.is_empty()
                && matches!(
                    s.hex.notes_error.get(&m.id).copied(),
                    Some(core::notes::queue::MISSING_TEXT | core::notes::queue::MISSING_AUDIO)
                ))
            || s.notes_blocked_by_parts(&m.id)
            || notes_status::job_in_progress(s, m)
            || above_summary
        {
            return body;
        }
        return body.child(bottom_banner.unwrap_or_else(|| empty_summary(s, m, p)));
    }
    let mut first = true;
    let mut heading =
        |label: &str, key, first, count| visit.heading(sections, label, key, first, count, p);
    if !summary.context.is_empty() {
        body = body
            .child(heading("Context", "sec-context".into(), first, None))
            .child(
                READ.wrap(flat(&summary.context.join(" ")), p.body)
                    .key("ctx-0")
                    .selectable(true),
            );
        first = false;
    }
    let timed = m.timed();
    for (ti, topic) in summary.topics.iter().enumerate() {
        body = body.child(heading(
            &topic.title,
            format!("topic-{}", ti + 1),
            first,
            None,
        ));
        first = false;
        let mut after_reply = false;
        for (i, (pi, pt)) in decisions_first(&topic.points).into_iter().enumerate() {
            let reply = pt.kind == "response";
            let gap = if i == 0 {
                0.0
            } else if after_reply && !reply {
                6.0
            } else {
                4.0
            };
            body = body.child(point(s, pt, format!("pt-{ti}-{pi}"), timed, p).mt(gap));
            after_reply = reply;
        }
    }
    if !summary.verify.is_empty() {
        body = body.child(heading(
            "Check before acting",
            "sec-verify".into(),
            first,
            None,
        ));
        first = false;
        for (i, line) in summary.verify.iter().enumerate() {
            body = body.child(
                READ.wrap(line, p.soft)
                    .key(format!("verify-{i}"))
                    .py(2.0)
                    .selectable(true),
            );
        }
    }
    if !summary.to_settle.is_empty() {
        let section = heading("Open questions", "sec-open-questions".into(), first, None);
        body = body
            .child(section)
            .children(summary.to_settle.iter().enumerate().map(|(i, question)| {
                let key = format!("summary-open-question-{i}");
                let waits_on = question
                    .waits_on
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .map(|name| {
                        META.wrap(format!("Waiting on {name}"), p.soft)
                            .wrap_anywhere()
                            .key(format!("{key}-waits-on"))
                            .selectable(true)
                    });
                let text = READ.wrap(&question.question, p.body).wrap_anywhere();
                row()
                    .w_full()
                    .items_start()
                    .py(2.0)
                    .child(bullet(false, &key, p))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text.key(key).selectable(true).w_full())
                            .children(waits_on),
                    )
            }));
        first = false;
    }
    if !steps.is_empty() {
        body = body.child(
            col()
                .w_full()
                .key("meeting-next-steps")
                .child(heading(
                    "Next steps",
                    "sec-next-steps".into(),
                    first,
                    Some(steps.len()),
                ))
                .children(steps.into_iter().map(|(task, todo)| {
                    let done = core::todo_done(todo, s.tasks.checked.get(&m.id));
                    let (mark, ink) = if done {
                        (&*icons::DONE, p.faint)
                    } else {
                        (&*icons::CIRCLE, p.soft)
                    };
                    let owner = if task.mine == Some(true) {
                        Some("You")
                    } else {
                        task.owner.as_deref()
                    };
                    row()
                        .key(format!("meeting-next-step-{}", task.index))
                        .w_full()
                        .items_start()
                        .gap(POINT_GAP)
                        .py(2.0)
                        .child(
                            icons::draw(mark, icons::ROW, ink)
                                .mt(3.0)
                                .key(format!("meeting-next-step-state-{}", task.index))
                                .role("img")
                                .label(if done { "Done" } else { "Open" }),
                        )
                        .children(owner.map(|name| {
                            roles::Role {
                                lh: roles::TITLE.lh,
                                ..CONTROL.medium()
                            }
                            .line(name, p.ink)
                            .max_w(144.0)
                            .shrink()
                            .help_when_truncated(name)
                            .px(6.0)
                            .radius(corner(6.0))
                            .fill(p.chip)
                            .key(format!("meeting-next-step-owner-{}", task.index))
                        }))
                        .child(
                            READ.wrap(tasks::flat_title(s, &task), p.body)
                                .wrap_anywhere()
                                .min_w(120.0)
                                .grow(1.0)
                                .selectable(true)
                                .key(format!("meeting-next-step-title-{}", task.index)),
                        )
                })),
        );
    }
    body
        // The rows have no gap of their own (column gap 0), so a bordered banner needs its own room.
        .children(
            bottom_banner
                .filter(|_| !notes_status::job_in_progress(s, m))
                .map(|banner| banner.mt(16.0)),
        )
        .children(crate::ui::notes_status::provenance(m, p))
}

fn next_steps<'a>(
    s: &'a State,
    m: &'a Meeting,
) -> impl Iterator<Item = (Cow<'a, TaskItem>, &'a core::Todo)> {
    let cached: Vec<_> = s
        .tasks
        .all
        .iter()
        .filter(|t| t.meeting_id == m.id && !t.manual)
        .collect();
    let mut rebuilt = None;
    m.summary
        .todo
        .iter()
        .enumerate()
        .filter_map(move |(index, todo)| {
            if todo.text().trim().is_empty() {
                return None;
            }
            let matches =
                |t: &&TaskItem| t.index == index && t.stable_id == todo.id && t.task == todo.text();
            if let Some(task) = cached.iter().copied().find(matches) {
                return Some((Cow::Borrowed(task), todo));
            }
            let tasks = rebuilt.get_or_insert_with(|| {
                let mut overrides = core::Overrides::default();
                if let Some(edits) = s.tasks.overrides.tasks.get(&m.id) {
                    overrides.tasks.insert(m.id.clone(), edits.clone());
                }
                let mut tasks = core::build_tasks(
                    std::slice::from_ref(m),
                    &s.tasks.pipeline,
                    &s.tasks.projects,
                    &overrides,
                    &s.tasks.checked,
                );
                s.tasks.teams.apply(&mut tasks);
                tasks
            });
            let task = tasks.iter().find(matches)?;
            Some((Cow::Owned(task.clone()), todo))
        })
}

fn summary_has_content(summary: &core::Summary, has_steps: bool) -> bool {
    has_steps || summary.has_sections()
}

fn rail_section(gap: f32) -> El {
    col().w_full().gap(gap)
}

fn rail_label(name: &str, count: Option<usize>, open: Option<bool>, p: Palette) -> El {
    let icon = if open == Some(true) {
        &*icons::CHEVRON_DOWN
    } else {
        &*icons::CHEVRON_RIGHT
    };
    if open.is_some() {
        let name_role = if open == Some(true) {
            roles::COMPACT_SECTION
        } else {
            roles::COMPACT_SECTION.regular()
        };
        let name_ink = if open == Some(true) { p.ink } else { p.soft };
        let count_role = roles::Role {
            lh: roles::COMPACT_SECTION.lh,
            ..META
        };
        return row()
            .w_full()
            .h(Space::X32)
            .px(Space::X8)
            .radius(corner(Radius::ROW))
            .items_center()
            .gap(Space::X8)
            .child(name_role.line(name, name_ink))
            .child(el().grow(Space::X1))
            .children(count.map(|n| count_role.line(n.to_string(), p.faint)))
            .child(icons::draw(icon, Space::X12, p.faint).a11y_hidden());
    }
    let count_role = roles::Role {
        size: roles::COMPACT_SECTION.size,
        lh: roles::COMPACT_SECTION.lh,
        ..META
    };
    row()
        .w_full()
        .items_center()
        .gap(Space::X8)
        .px(Space::X8)
        .child(roles::COMPACT_SECTION.line(name, p.ink))
        .children(count.map(|n| count_role.line(n.to_string(), p.faint)))
        .role("heading")
        .level(3)
        .label(name)
}

fn rail_disclosure(label: El, name: &str, open: bool, p: Palette, toggle: fn(&mut State)) -> El {
    widgets::menu_trigger(pressable(label).label(name), open, p, toggle)
        .w_full()
        .radius(corner(Radius::ROW))
        .hover(p.chip)
        .focus_ring(Space::X2, Space::X1, p.accent)
}

fn open_tasks_page(s: &mut State) {
    s.go_home();
    s.view = tasks::View::Tasks;
}

/// Opens the Tasks page on this meeting, so the tasks the panel left out are in the list.
fn open_meeting_tasks(s: &mut State) {
    let Some(id) = s.selected.clone() else {
        return;
    };
    open_tasks_page(s);
    s.tasks.show_meeting(&id);
}

fn rail_more_row(count: usize, key: &'static str, p: Palette) -> El {
    let label = format!("{count} more in Tasks");
    pressable(
        row()
            .w_full()
            .h(row_height(Space::X32))
            .px(Space::X8)
            .radius(corner(Radius::ROW))
            .items_center()
            .child(META.line(label.clone(), p.faint)),
    )
    .label(label)
    .key(key)
    .hover(p.chip)
    .focus_ring(Space::X1, Space::X0, p.line)
    .on_press(open_meeting_tasks)
}

fn other_rail_task(s: &State, t: &TaskItem, p: Palette) -> El {
    let index = t.index;
    let (mark, ink) = if t.done {
        (&*icons::DONE, p.faint)
    } else {
        (&*icons::CIRCLE, p.soft)
    };
    let verb = if t.done { "open" } else { "done" };
    let title_str = tasks::flat_title(s, t);
    let late = t.is_overdue(s.tasks.today);
    let meta_text = match (t.owner.as_deref(), late) {
        (Some(owner), true) => Some((format!("{owner}, late"), p.warn)),
        (Some(owner), false) => Some((owner.to_owned(), p.faint)),
        (None, true) => Some(("Late".to_owned(), p.warn)),
        (None, false) => None,
    };
    let mut title_el = roles::COMPACT_SECTION
        .regular()
        .line(title_str.as_str(), if t.done { p.faint } else { p.body })
        .grow(Space::X1)
        .min_w(Space::X0)
        .shrink()
        .help_when_truncated(title_str.as_str())
        .key("title");
    if t.done {
        title_el = title_el.strike(0, title_str.len(), None);
    }
    let toggle_click = toggle_task_closure(t);
    let toggle_space = toggle_task_closure(t);
    let tick_btn = pressable(
        row()
            .size(Space::X16, Space::X16)
            .items_center()
            .justify_center()
            .child(icons::draw(mark, Space::X14, ink).a11y_hidden()),
    )
    .role("checkbox")
    .checked(t.done)
    .label(format!("Mark \"{title_str}\" {verb}"))
    .key(format!("meeting-task-{index}-toggle"))
    .focus_ring(Space::X1, Space::X0, p.line)
    .on_press(toggle_click);
    let open_id = t.meeting_id.clone();
    let identity = tasks::TaskIdentity::from(t);
    pressable(
        row()
            .w_full()
            .h(row_height(Space::X32))
            .px(Space::X8)
            .radius(corner(Radius::ROW))
            .items_center()
            .gap(Space::X8)
            .child(tick_btn)
            .child(title_el)
            .children(meta_text.map(|(label, color)| text(label).font(META.style()).color(color))),
    )
    .key(format!("meeting-task-{index}"))
    .hover(p.chip)
    .focus_fill(p.chip)
    .focus_ring(Space::X1, Space::X0, p.line)
    .on_press(move |s: &mut State| open_rail_task(s, &open_id, index, &identity))
    .on_key(move |s: &mut State, event, _| {
        if matches!(&event.key, Key::Text(key) if key == " ") {
            toggle_space(s);
            return true;
        }
        false
    })
}

fn toggle_task_closure(t: &TaskItem) -> impl Fn(&mut State) + 'static {
    let identity = tasks::TaskIdentity::from(t);
    let id = t.meeting_id.clone();
    let text_copy = t.task.clone();
    let keep = !t.done;
    move |s: &mut State| {
        if keep {
            s.meeting_ui.rail.kept.insert(identity.clone());
        }
        s.toggle_task_at(&id, &text_copy);
    }
}

fn open_rail_task(s: &mut State, id: &str, index: usize, identity: &tasks::TaskIdentity) {
    open_tasks_page(s);
    s.open_task_matching(id, index, Some(identity.clone()));
}

fn rail_task(s: &State, t: &TaskItem, width: f32, p: Palette) -> El {
    let waiting = t
        .waiting_label
        .as_deref()
        .map_or_else(|| "Waiting".into(), |who| format!("Waiting on {who}"));
    let status = match (t.done, t.status) {
        (true, _) => rows::Status::Done,
        (_, TaskStatus::Todo) => rows::Status::Open,
        (_, TaskStatus::Waiting) => rows::Status::Waiting(&waiting),
        (_, TaskStatus::Review) => rows::Status::Review,
    };
    let due = core::due_phrase(t, s.tasks.today);
    let date = t.due.as_deref().map(core::nice_date).unwrap_or_default();
    let due = due.as_ref().map(|(phrase, urgency)| {
        let label = match urgency {
            Urgency::Today => "Today",
            Urgency::Late => phrase,
            _ => &date,
        };
        (label, *urgency, t.due_default)
    });
    let index = t.index;
    let id = t.meeting_id.clone();
    let text = t.task.clone();
    let keep = !t.done;
    let identity = tasks::TaskIdentity::from(t);
    let toggle_identity = identity.clone();
    let toggle = Rc::new(move |s: &mut State| {
        if keep {
            s.meeting_ui.rail.kept.insert(toggle_identity.clone());
        }
        s.toggle_task_at(&id, &text);
    });
    let title = tasks::flat_title(s, t);
    let task = rows::Task {
        row: rows::Row {
            title: &title,
            interactive: true,
            ..rows::Row::default()
        },
        description: None,
        project: None,
        owner: if t.mine == Some(true) {
            Some("You")
        } else {
            t.owner.as_deref()
        },
        due,
        status,
        toggle: Some(toggle),
    };
    let id = t.meeting_id.clone();
    rows::task_row(
        task,
        rows::Density::MeetingRail,
        width,
        s.ask_settings.reduced_motion.get(),
        p,
    )
    .key(format!("meeting-task-{index}"))
    .on_press(move |s: &mut State| open_rail_task(s, &id, index, &identity))
}

fn rail_list(
    s: &State,
    list: El,
    tasks: &[impl std::ops::Deref<Target = TaskItem>],
    width: f32,
    p: Palette,
) -> El {
    list.gap(8.0)
        .children(tasks.iter().map(|task| rail_task(s, task, width, p)))
}

fn meeting_people(m: &Meeting) -> Vec<&str> {
    let mut people = Vec::new();
    for name in &m.summary.people {
        let name = name.trim();
        if !name.is_empty() && !people.contains(&name) {
            people.push(name);
        }
    }
    people
}

struct RailContent<'a> {
    to_close: usize,
    folded: Vec<Cow<'a, TaskItem>>,
    items: Vec<Cow<'a, TaskItem>>,
    task_notice: bool,
    people: Vec<&'a str>,
    memory: usize,
    suggestion: bool,
}

impl RailContent<'_> {
    fn has_content(&self) -> bool {
        self.to_close > 0
            || !self.items.is_empty()
            || !self.folded.is_empty()
            || self.task_notice
            || self.suggestion
            || !self.people.is_empty()
            || self.memory > 0
    }
}

fn rail_content<'a>(s: &'a State, m: &'a Meeting) -> RailContent<'a> {
    let visit = &s.meeting_ui.rail;
    let (folded, items) = next_steps(s, m)
        .map(|(task, _)| task)
        .partition(|t| t.done && !visit.kept.contains(&tasks::TaskIdentity::from(t.as_ref())));
    let to_close = if main_tab(s, m) == Tab::Transcript {
        0
    } else {
        to_close::pending(s, &m.id).len()
    };
    RailContent {
        to_close,
        folded,
        items,
        task_notice: notes_status::tasks_notice_shown(s, m),
        people: meeting_people(m),
        suggestion: speaker_names::hint(s, m).is_some(),
        memory: crate::ui::memory::settled::meeting_count(s, m),
    }
}

pub(super) fn rail(s: &State, m: &Meeting, p: Palette) -> El {
    let width = s.app_w.get();
    let visit = &s.meeting_ui.rail;
    let RailContent {
        folded,
        items,
        task_notice: notice,
        people,
        memory,
        ..
    } = rail_content(s, m);
    let task_notice = if notice {
        notes_status::tasks_notice(s, m, p)
    } else {
        None
    };
    let (your_items, other_items): (Vec<_>, Vec<_>) = items
        .iter()
        .map(Cow::as_ref)
        .partition(|t| t.mine == Some(true));
    let (your_folded, other_folded): (Vec<_>, Vec<_>) = folded
        .iter()
        .map(Cow::as_ref)
        .partition(|t| t.mine == Some(true));

    let mut keys: Vec<(String, RailKey)> = Vec::new();
    let task_key = |t: &TaskItem| {
        (
            format!("meeting-task-{}", t.index),
            RailKey::Task(t.index, tasks::TaskIdentity::from(t)),
        )
    };

    let has_your = !your_items.is_empty() || !your_folded.is_empty() || task_notice.is_some();
    let your_section = has_your.then(|| {
        let mut body = col().w_full().gap(Space::X4);
        body = body.children(task_notice);
        let shown: Vec<_> = your_items.iter().copied().take(RAIL_GROUP_CAP).collect();
        let more = your_items.len().saturating_sub(RAIL_GROUP_CAP);
        if !shown.is_empty() {
            let list = col().w_full().key("meeting-tasks");
            keys.extend(shown.iter().map(|t| task_key(t)));
            body = body.child(rail_list(s, list, &shown, width, p));
        }
        if more > 0 {
            let key = "meeting-your-more";
            keys.push((key.into(), RailKey::More));
            body = body.child(rail_more_row(more, key, p));
        }
        if !your_folded.is_empty() {
            let toggle = Rc::new(|s: &mut State| s.meeting_ui.rail.your_done_open ^= true);
            let key = "meeting-done";
            keys.push((key.into(), RailKey::YourDone));
            body = body.child(
                rows::done_line(your_folded.len(), visit.your_done_open, toggle, p).key(key),
            );
            if visit.your_done_open {
                keys.extend(your_folded.iter().map(|t| task_key(t)));
                let list = col().w_full().key("meeting-done-tasks");
                body = body.child(rail_list(s, list, &your_folded, width, p));
            }
        }
        rail_section(Space::X4)
            .key("meeting-tasks-card")
            .child(rail_label("Your tasks", None, None, p).key("meeting-task-count"))
            .child(body)
    });

    let has_other = !other_items.is_empty() || !other_folded.is_empty();
    let everyone_open = visit.open == Some(RailSection::EveryoneElse);
    let everyone_row = has_other.then(|| {
        let count = other_items.iter().filter(|t| !t.done).count();
        let label = rail_label("Everyone else", Some(count), Some(everyone_open), p);
        let toggle_key = "meeting-everyone-toggle";
        keys.push((
            toggle_key.into(),
            RailKey::Toggle(RailSection::EveryoneElse),
        ));
        let mut section = rail_section(Space::X2).key("meeting-everyone-card").child(
            rail_disclosure(label, "Everyone else", everyone_open, p, toggle_everyone)
                .key(toggle_key),
        );
        if everyone_open {
            let shown: Vec<_> = other_items.iter().copied().take(RAIL_GROUP_CAP).collect();
            let more = other_items.len().saturating_sub(RAIL_GROUP_CAP);
            let mut body = col().w_full().gap(Space::X2).key("meeting-everyone-list");
            for t in shown {
                keys.push(task_key(t));
                body = body.child(other_rail_task(s, t, p));
            }
            if more > 0 {
                let key = "meeting-other-more";
                keys.push((key.into(), RailKey::More));
                body = body.child(rail_more_row(more, key, p));
            }
            if !other_folded.is_empty() {
                let toggle = Rc::new(|s: &mut State| s.meeting_ui.rail.other_done_open ^= true);
                let key = "meeting-other-done";
                keys.push((key.into(), RailKey::OtherDone));
                body = body.child(
                    rows::done_line(other_folded.len(), visit.other_done_open, toggle, p).key(key),
                );
                if visit.other_done_open {
                    for t in &other_folded {
                        keys.push(task_key(t));
                    }
                    body = body.child(
                        col()
                            .w_full()
                            .gap(Space::X2)
                            .key("meeting-other-done-tasks")
                            .children(other_folded.iter().map(|t| other_rail_task(s, t, p))),
                    );
                }
            }
            section = section.child(body);
        }
        section
    });

    let people_open = visit.open == Some(RailSection::People);
    let people_card = (!people.is_empty()).then(|| {
        let label = rail_label("People", Some(people.len()), Some(people_open), p);
        let toggle_key = "meeting-people-toggle";
        keys.push((toggle_key.into(), RailKey::Toggle(RailSection::People)));
        rail_section(Space::X4)
            .key("meeting-people-card")
            .child(rail_disclosure(label, "People", people_open, p, toggle_people).key(toggle_key))
            .children(people_open.then(|| {
                col()
                    .w_full()
                    .gap(Space::X4)
                    .px(Space::X8)
                    .key("meeting-people-list")
                    .children(people.into_iter().enumerate().map(|(i, name)| {
                        META.line(name, p.soft)
                            .key(format!("meeting-person-{i}"))
                            .help_when_truncated(name)
                            .w_full()
                            .shrink()
                    }))
            }))
    });

    let memory_open = visit.open == Some(RailSection::Remembered);
    let memory_card = (memory > 0).then(|| {
        let label = rail_label("Remembered", Some(memory), Some(memory_open), p);
        let toggle_key = "meeting-memory-toggle";
        keys.push((toggle_key.into(), RailKey::Toggle(RailSection::Remembered)));
        if memory_open {
            keys.push(("meeting-settle-memory".into(), RailKey::Link));
        }
        rail_section(Space::X4)
            .key("meeting-memory-card")
            .child(
                rail_disclosure(label, "Remembered", memory_open, p, toggle_remembered)
                    .key(toggle_key),
            )
            .children(memory_open.then(|| crate::ui::memory::settled::meeting_link(m, memory, p)))
    });

    let has_closed_rows = everyone_row.is_some() || people_card.is_some() || memory_card.is_some();
    let closed_rows = has_closed_rows.then(|| {
        col()
            .w_full()
            .gap(Space::X2)
            .pt(Space::X8)
            .border_sides([Space::X1, Space::X0, Space::X0, Space::X0], p.line)
            .border_layout()
            .key("meeting-rail-closed")
            .children(everyone_row)
            .children(people_card)
            .children(memory_card)
    });

    let rail = col()
        .key("meeting-actions")
        .gap(Space::X20)
        .children(
            to_close::in_panel(s, m)
                .then(|| to_close::section(s, m, true, p))
                .flatten(),
        )
        .children(speaker_names::suggestion_chip(s, m, p))
        .children(your_section)
        .children(closed_rows);
    let id = m.id.clone();
    rail.on_key(move |s: &mut State, e, tx| {
        if e.mods != rune::Mods::default() {
            return false;
        }
        let focused = tx.focused();
        let is_task_toggle =
            focused.is_some_and(|k| k.starts_with("meeting-task-") && k.ends_with("-toggle"));
        let match_key = focused.map(|k| {
            if is_task_toggle {
                k.strip_suffix("-toggle").unwrap_or(k)
            } else {
                k
            }
        });
        let Some(at) = keys
            .iter()
            .position(|(key, _)| Some(key.as_str()) == match_key)
        else {
            return false;
        };
        let step = match e.key {
            Key::Up => -1,
            Key::Down => 1,
            Key::Enter if !is_task_toggle => {
                if !tx.key_repeat() {
                    match &keys[at].1 {
                        RailKey::Task(index, identity) => open_rail_task(s, &id, *index, identity),
                        RailKey::More => open_meeting_tasks(s),
                        RailKey::YourDone => s.meeting_ui.rail.your_done_open ^= true,
                        RailKey::OtherDone => s.meeting_ui.rail.other_done_open ^= true,
                        RailKey::Toggle(section) => toggle_section(s, *section),
                        RailKey::Link => return false,
                    }
                }
                return true;
            }
            _ => return false,
        };
        if let Some((key, _)) = at.checked_add_signed(step).and_then(|i| keys.get(i)) {
            tx.focus(key, true);
            tx.scroll_into_view(key);
        }
        true
    })
}

pub(super) const TIME_CONTROLS_MIN_HEIGHT: f32 = 256.0;

pub fn transcript_height(s: &State) -> f32 {
    // Leave room for transcript rows when the time controls wrap on a phone.
    let time_controls =
        super::phone(s) && s.meeting_ui.time_open && s.current().is_some_and(Meeting::timed);
    let minimum = if time_controls {
        TIME_CONTROLS_MIN_HEIGHT
    } else {
        124.0
    };
    (s.pane_h.get() * 0.34).clamp(minimum, 320.0)
}

pub(in crate::ui) fn stacked_transcript(s: &State) -> bool {
    if s.meeting_ui.tabs || wide(s) {
        return false;
    }
    let Some(m) = s.current() else {
        return false;
    };
    rail_content(s, m).has_content()
}

pub(in crate::ui) fn transcript_line_scroll(s: &State) -> &'static str {
    if stacked_transcript(s) {
        "transcript-lines-scroll"
    } else {
        "transcript-scroll"
    }
}

/// Room left below a stacked transcript card so the first rail heading shows.
const STACKED_RAIL_PEEK: f32 = 64.0;

/// A stacked card fills the visible page, leaving the rail heading in view below it.
fn stacked_card_height(s: &State) -> f32 {
    (measured_height("meeting-transcript-view") - STACKED_RAIL_PEEK).max(transcript_height(s))
}

fn measured_height(key: &str) -> f32 {
    rune::memo::layout_with(key, |rect| rect[3]).unwrap_or_default()
}

fn transcript_min_height() -> f32 {
    // Measure the chrome after flex wrapping so the viewport keeps room at any toolbar width.
    let chrome = measured_height("transcript-header") + measured_height("transcript-intro");
    chrome + 56.0
}

fn pane_room(s: &State) -> f32 {
    rune::memo::layout_with("meeting-pane", |rect| rect[3]).unwrap_or(s.pane_h.get())
        - measured_height(widgets::PAGE_NOTICES)
}

fn transcript_yields_thread(s: &State, room: f32, minimum: f32) -> bool {
    let dock = rune::memo::layout_with("meeting-bottom-bar", |rect| rect[3]);
    let slot = measured_height("ask-thread-slot");
    let compact = dock.map_or(0.0, |height| height - slot);
    // The thread stays measurable when its slot is out of flow.
    let full = compact + measured_height("ask-thread");
    let expanded = !s.thread_hidden || s.asks.contains_key(&s.ask_key());
    // A citation can enter from another page before the meeting dock has been measured.
    expanded && (dock.is_none() || room - full < minimum)
}

pub fn pane(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let Some(m) = s.current() else {
        return col();
    };
    let frame = super::MeetingFrame::new(s);
    let wide = frame.wide;
    let strip = frame.strip;
    let side = frame.side;
    let phone = frame.phone;
    let transcript = s.meeting_tab == Tab::Transcript && !super::transcribe_again::needs_check(m);
    let steps_open = main_tab(s, m) == Tab::Steps;
    let yield_thread = transcript
        && transcript_yields_thread(
            s,
            pane_room(s) - measured_height("meeting-header"),
            transcript_min_height(),
        );
    let overlay_thread = phone && !transcript && !s.thread_hidden && !s.saved.messages.is_empty();
    let bottom_pad = 16.0
        + if overlay_thread {
            s.overlay_h.get()
        } else {
            0.0
        };
    let (doc, marks, chip) = if transcript {
        (None, None, None)
    } else if steps_open {
        let pictures = s.meeting_pictures(&m.id);
        let width = (page_w(s) - 2.0 * side).clamp(1.0, READING_COLUMN);
        let selected = crate::ui::annotations::selected_capture_for(s, &pictures);
        let picker = crate::ui::annotations::capture_picker(s, &pictures, p);
        let switch = selected.map(|c| {
            crate::ui::annotations::view_switch_for(
                s,
                &crate::ui::annotations::capture_key_of(c),
                p,
            )
        });
        let mut doc = col()
            .key("meeting-steps-view")
            .w_full()
            .gap(Space::X14)
            .children(picker)
            .children(switch.map(|el| row().w_full().justify_end().child(el)))
            .children(selected.map(|c| crate::ui::annotations::steps_view(s, c, width, p, true)));
        if !wide {
            doc = doc.child(rail(s, m, p).mt(roles::SECTION_TOP));
        }
        (Some(doc), None, None)
    } else {
        let mut visit = s.meeting_ui.sections.borrow_mut();
        visit.sync(
            m,
            main_tab(s, m),
            strip,
            s.ask_settings.reduced_motion.get(),
        );
        let mut sections = Vec::new();
        let mut doc = narrative(s, m, p, &visit, &mut sections);
        visit.retain(&sections);
        let marks = (strip && sections.len() >= 3).then(|| visit.marks(&sections, p));
        let chip = (!strip && sections.len() >= 3).then(|| visit.chip(&sections, k, p, layer));
        if !wide {
            doc = doc.child(rail(s, m, p).mt(roles::SECTION_TOP));
        }
        if main_tab(s, m) == Tab::Summary && m.notes.is_empty() {
            doc = doc.children(personal::action(s, m, p).map(|action| action.mt(Space::X16)));
        }
        (Some(doc), marks, chip)
    };
    let mut main = col()
        .key("meeting-main")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0);
    let notes_frame = col()
        .key("meeting-scroll-frame")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0);
    // Rune caches only the layout keys the current view reads. Measure while notes are in flow.
    let notes_size = rune::memo::layout_size("meeting-scroll-frame");
    let notes_content_h = rune::memo::layout_with("summary-top", |rect| rect[3]);
    let notes_frame = if let Some(doc) = doc {
        Some(notes_frame.child(scroll(doc.px(side).pb(bottom_pad), "meeting-scroll")))
    } else {
        notes_size.zip(notes_content_h).map(|([w, h], content_h)| {
            // Keep the viewport and its scroll extent while the transcript owns the rail controls.
            notes_frame
                .pin(Some(0.0), Some(0.0), None, None)
                .size(w, h)
                .opacity(0.0)
                .inert()
                .a11y_hidden()
                .child(scroll(
                    el().key("summary-top").w_full().h(content_h),
                    "meeting-scroll",
                ))
        })
    };
    main = main.children(notes_frame);
    if transcript {
        let surface = col()
            .key("meeting-transcript-surface")
            .w_full()
            .child(transcript_panel(s, k, m, false, p));
        let view = col()
            .key("meeting-transcript-view")
            .focus_return("meeting-transcript")
            .w_full()
            .grow(1.0)
            .min_h(0.0);
        main = main.child(if stacked_transcript(s) {
            view.child(scroll(
                col()
                    .w_full()
                    .px(side)
                    .pb(bottom_pad)
                    .child(surface.h(stacked_card_height(s)))
                    .child(rail(s, m, p).mt(roles::SECTION_TOP)),
                "transcript-scroll",
            ))
        } else {
            view.px(side).child(surface.grow(1.0).min_h(0.0))
        });
    }
    let dock = col()
        .key("meeting-bottom-bar")
        .w_full()
        .child(ask::reading_overlay(
            s,
            k,
            p,
            layer,
            crate::ui::live::parts_control(s, p),
            ask::ReadingPlacement {
                gutter: side,
                yield_thread,
            },
        ));
    main = main.child(if overlay_thread {
        dock.pin(Some(0.0), None, Some(0.0), Some(0.0))
    } else {
        dock
    });
    let overhang = frame.back_overhang;
    let head = header(s, k, m, frame, p, layer, chip);
    let head = if strip {
        match overhang {
            Some(overhang) => head.ml(WIDE_GUTTER - overhang).w(READING_COLUMN + overhang),
            None => head.ml(WIDE_GUTTER).w(READING_COLUMN),
        }
    } else {
        head
    };
    let main = row()
        .w_full()
        .grow(1.0)
        .children(strip.then(|| {
            marks
                .unwrap_or_else(el)
                .key("meeting-grid-strip")
                .w(WIDE_GUTTER)
        }))
        .child(if strip { main.w(READING_COLUMN) } else { main });
    let notes = col().min_w(0.0).min_h(0.0).child(head).child(main);
    let mut body = row().key("meeting-grid").w_full().min_w(0.0);
    let rail_visible = wide && s.meeting_ui.side_panel_open && rail_content(s, m).has_content();
    let notes = if strip {
        let extra = frame.strip_extra();
        let width = frame.strip_body_w(rail_visible);
        let notes_w = frame.strip_notes_w();
        body = body
            .w(width)
            .min_w(width)
            .max_w(width)
            .ml(-WIDE_GUTTER / 2.0 - extra)
            .mr(WIDE_GUTTER / 2.0);
        notes.w(notes_w).min_w(notes_w).max_w(notes_w).pl(extra)
    } else {
        notes.grow(1.0)
    };
    // Keep the notes subtree in place when the rail stacks.
    body = body.child(notes);
    if rail_visible {
        let tasks = scroll(
            col().pb(24.0).child(
                col()
                    .key("meeting-tasks-column")
                    .w(RAIL)
                    .child(rail(s, m, p)),
            ),
            "meeting-rail-scroll",
        )
        .w(RAIL)
        .min_w(RAIL)
        .max_w(RAIL)
        .grow(0.0)
        .ml(RAIL_GAP)
        .mt(6.0);
        body = body.child(tasks);
    }
    let frame = row().w_full().min_w(0.0).justify_center();
    let columns = row()
        .key("meeting-columns")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(frame.child(body));
    let mut pane = col()
        .key("meeting-pane")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .fill(p.bg);
    pane = pane.children(page_notices(
        s.notice
            .as_ref()
            .map(|note| notice_bar(note, p).key("meeting-reading-notice")),
    ));
    pane.child(columns)
}

/// Publication-arrival scene, confined to the renderer's invented meeting directory.
pub fn scene_publication(s: &mut State, home: bool) {
    assert!(crate::ui::isolated());
    crate::ui::scene_screens(s);
    let current = s.current().unwrap().clone();
    assert!(current.folder.starts_with(&s.store.root));
    let folder = if home {
        current.folder.parent().unwrap().join("2000000000000-2")
    } else {
        current.folder
    };
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), serde_json::json!({"title":"Meeting at 15:14","title_source":"default",
        "status":"complete","created_at_ms":chrono::Utc::now().timestamp_millis()-120_000,"duration_ms":60_000}).to_string()).unwrap();
    std::fs::write(
        folder.join("english-summary.json"),
        serde_json::json!({"title":"Latest workshop decisions",
        "context":["A synthetic meeting published while this window stays open."]})
        .to_string(),
    )
    .unwrap();
    let options = s.refresh_options();
    s.apply_event(crate::ui::Event::Refreshed(crate::ui::refresh::Result {
        transcript: None,
        generation: core::mutation_generation(),
        options,
        data: Some(Box::new(crate::ui::refresh::Data::read(options))),
    }));
    if home {
        s.go_meetings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{isolated_process, live, theme, view};
    use rune::{Env, Runtime, text::TextSystem};
    use sidenote::core::meeting_parts;
    use std::{
        collections::HashMap,
        sync::{LazyLock, Mutex},
    };

    #[test]
    fn meeting_typography_matches_design_sizes() {
        let sizes = (title_style().size, READ.size);
        assert_eq!(sizes, (26.0, 13.5));
    }

    #[test]
    fn meeting_header_and_notes_share_the_page_column() {
        if reading_test_in_parent("meeting_header_and_notes_share_the_page_column") {
            return;
        }
        let id = header_fixture(97, false, true, Some("routed"));
        let mut rt = reading_page(&id, 640.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        rt.update(|s, _| s.sidebar_open.set(false));
        rt.settle_all();
        rt.frame(0.0);

        let notes = element(&rt, "sec-context").rect;
        let header = rt
            .presented("screen-header")
            .map(|(rect, _)| (rect[0], rect[2]));
        assert_eq!(
            (header, (notes[0], notes[2])),
            (Some((16.0, 608.0)), (16.0, 608.0))
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn a_page_strip_leaves_a_gap_above_the_meeting() {
        if reading_test_in_parent("a_page_strip_leaves_a_gap_above_the_meeting") {
            return;
        }
        let id = header_fixture(8950, false, true, Some("routed"));
        let mut rt = reading_page(&id, 1320.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        let top = element(&rt, "meeting-pane").rect[1];
        let before = element(&rt, "meeting-grid").rect[1];
        assert_eq!(before, top);
        rt.update(|s, _| s.notice = Some("The example was not saved.".into()));
        settle_reading(&mut rt);
        let [_, strip, _, height] = element(&rt, "meeting-reading-notice").rect;
        assert_eq!(strip, top);
        let page = element(&rt, "meeting-grid").rect[1];
        assert!((page - strip - height - 12.0).abs() < 0.1);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn meeting_measure_has_equal_margins_with_sidebar_open_closed() {
        if reading_test_in_parent("meeting_measure_has_equal_margins_with_sidebar_open_closed") {
            return;
        }
        let id = header_fixture(91, true, true, None);
        for dark in [false, true] {
            let mut rt = reading_page(&id, 1320.0, None);
            assert_isolated_catalog(&rt, &[&id]);
            rt.set_system_dark(dark);
            rt.update(|s, _| s.meeting_ui.side_panel_open = true);
            for (width, open, margin, measure, rail) in [
                (1320.0, true, 69.5, 640.0, true),
                (1320.0, false, 172.0, 640.0, true),
                (1100.0, true, 127.5, 640.0, false),
                (1100.0, false, 62.0, 640.0, true),
                (900.0, true, 27.5, 640.0, false),
                (900.0, false, 130.0, 640.0, false),
                (390.0, false, 16.0, 358.0, false),
                (360.0, false, 16.0, 328.0, false),
            ] {
                rt.set_viewport((width, 600.0), 1.0);
                rt.update(|s, _| s.sidebar_open.set(open));
                rt.settle_all();
                rt.frame(0.0);
                let pane = element(&rt, "meeting-pane").rect;
                let notes = element(&rt, "meeting-point-pt-0-0").rect;
                let right = if rail {
                    let tasks = element(&rt, "meeting-tasks-column").rect;
                    assert_eq!(tasks[0] - notes[0] - notes[2], 48.0);
                    tasks[0] + tasks[2]
                } else {
                    assert!(rt.find("meeting-tasks-column").is_none());
                    notes[0] + notes[2]
                };
                assert_eq!(notes[2], measure, "{width}, sidebar {open}");
                assert_eq!(notes[0] - pane[0], margin, "{width}, sidebar {open}");
                assert_eq!(pane[0] + pane[2] - right, margin, "{width}, sidebar {open}");
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn live_and_saved_meeting_frames_match_at_each_width() {
        if reading_test_in_parent("live_and_saved_meeting_frames_match_at_each_width") {
            return;
        }
        let with_rail = header_fixture(120, true, true, Some("routed"));
        let without_rail = header_fixture(121, false, false, None);
        let mut rt = reading_page(&with_rail, 1440.0, None);
        assert_isolated_catalog(&rt, &[&with_rail, &without_rail]);
        let close = |a: f32, b: f32| (a - b).abs() <= 0.5;
        for width in [1440.0, 1320.0, 1100.0, 900.0, 640.0, 390.0, 360.0] {
            for sidebar in [true, false] {
                rt.set_viewport((width, 900.0), 1.0);
                let context = format!("{width}, sidebar {sidebar}");
                let mut with_rail_ref: Option<([f32; 4], [f32; 4], [f32; 4])> = None;
                let mut centered_ref: Option<([f32; 4], [f32; 4], [f32; 4])> = None;
                let check =
                    |rt: &Runtime<State>,
                     pane_key: &str,
                     back: &str,
                     title: &str,
                     body: &str,
                     name: &str,
                     centered: bool,
                     reference: &mut Option<([f32; 4], [f32; 4], [f32; 4])>| {
                        let body = element(rt, body);
                        let [left, _, right, _] = body.inset;
                        let [x, y, w, h] = body.rect;
                        let rects = (
                            element(rt, back).rect,
                            element(rt, title).rect,
                            [x + left, y, w - left - right, h],
                        );
                        if centered && w - left - right >= 639.5 {
                            let pane = element(rt, pane_key).rect;
                            let pane_center = pane[0] + pane[2] / 2.0;
                            let body_center = rects.2[0] + rects.2[2] / 2.0;
                            assert!(
                                close(body_center, pane_center),
                                "{context}, {name}: body center {body_center} != pane center {pane_center}"
                            );
                        }
                        if rt.find("ask-bar-row").is_some() && w - left - right >= 639.5 {
                            let ask_row = element(rt, "ask-bar-row").rect;
                            assert!(
                                close(ask_row[0], rects.2[0]) && close(ask_row[2], rects.2[2]),
                                "{context}, {name}: ask_row {ask_row:?} != body {:?}",
                                rects.2
                            );
                        }
                        match reference {
                            None => *reference = Some(rects),
                            Some((want_back, want_title, want_body)) => {
                                assert!(
                                    close(rects.0[0], want_back[0])
                                        && close(rects.0[1], want_back[1]),
                                    "{context}, {name}: back {:?} != {want_back:?}",
                                    rects.0
                                );
                                assert!(
                                    close(rects.1[0], want_title[0])
                                        && close(rects.1[1], want_title[1]),
                                    "{context}, {name}: title {:?} != {want_title:?}",
                                    rects.1
                                );
                                assert!(
                                    close(rects.2[0], want_body[0])
                                        && close(rects.2[2], want_body[2]),
                                    "{context}, {name}: body {:?} != {want_body:?}",
                                    rects.2
                                );
                            }
                        }
                    };
                for (id, has_rail) in [(&with_rail, true), (&without_rail, false)] {
                    rt.update(|s, _| {
                        s.sidebar_open.set(sidebar);
                        s.sidebar_sized.set(true);
                        s.drawer_open.set(false);
                        s.live = None;
                        s.live_open = false;
                        s.ai_notes.jobs.clear();
                        s.selected = Some(id.to_string());
                        s.load_saved();
                    });
                    settle_reading(&mut rt);
                    let target = if has_rail {
                        &mut with_rail_ref
                    } else {
                        &mut centered_ref
                    };
                    check(
                        &rt,
                        "meeting-pane",
                        "meeting-back",
                        "meeting-title",
                        "summary-top",
                        if has_rail {
                            "saved rail"
                        } else {
                            "saved no rail"
                        },
                        !has_rail,
                        target,
                    );
                }
                rt.update(|s, _| {
                    let job: crate::ui::notes_status::Job =
                        serde_json::from_str(r#"{"state":"running"}"#).unwrap();
                    s.ai_notes.jobs.insert(with_rail.clone(), job);
                    s.selected = Some(with_rail.clone());
                    s.load_saved();
                });
                settle_reading(&mut rt);
                check(
                    &rt,
                    "meeting-pane",
                    "meeting-back",
                    "meeting-title",
                    "summary-top",
                    "saved writing",
                    false,
                    &mut with_rail_ref,
                );
                rt.update(|s, _| s.ai_notes.jobs.clear());
                for (name, phase) in [
                    ("live recording", live::Phase::Recording),
                    ("live paused", live::Phase::Paused),
                ] {
                    rt.update(|s, _| {
                        s.sidebar_open.set(sidebar);
                        s.sidebar_sized.set(true);
                        s.drawer_open.set(false);
                        s.selected = None;
                        s.live =
                            Some(
                                live::Live::scene(phase, Some("Library open house"))
                                    .scene_feed(&[(0, false, "Bring the maps.")]),
                            );
                        s.live_open = true;
                    });
                    settle_reading(&mut rt);
                    check(
                        &rt,
                        "live-pane",
                        "live-back",
                        "live-title",
                        "live-editing",
                        name,
                        true,
                        &mut centered_ref,
                    );
                }
                for (name, status) in [
                    ("live finishing", "transcribing"),
                    ("live making", "complete"),
                ] {
                    rt.update(|s, _| {
                        s.sidebar_open.set(sidebar);
                        s.sidebar_sized.set(true);
                        s.drawer_open.set(false);
                        live::scene_making(s, status);
                        s.selected = None;
                        s.live_open = true;
                        s.live_notes.focused = false;
                    });
                    settle_reading(&mut rt);
                    check(
                        &rt,
                        "live-pane",
                        "live-back",
                        "live-title",
                        "live-making",
                        name,
                        true,
                        &mut centered_ref,
                    );
                }
                rt.update(|s, _| {
                    s.live.as_mut().unwrap().saving = live::Saving::Failed("disk full".into());
                });
                settle_reading(&mut rt);
                let [alert, body] =
                    ["live-save-failed", "live-making"].map(|key| element(&rt, key).rect[0]);
                assert!(
                    close(alert, body),
                    "{context}: alert {alert} != body {body}"
                );
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn meeting_sections_use_consistent_24_8_4_spacing() {
        if reading_test_in_parent("meeting_sections_use_consistent_24_8_4_spacing") {
            return;
        }
        let id = header_fixture(92, false, false, None);
        let summary = serde_json::json!({
            "title": "Library open house",
            "context": ["Set up the library open house."],
            "topics": [{"title": "Welcome", "points": [
                {"type": "open", "text": "How many maps should we print?"},
                {"type": "response", "text": "Use the small print run first, then count the maps."},
                {"type": "response", "text": "Keep a spare box at the desk."},
                {"type": "open", "text": "Who will staff the desk?"}
            ]}],
        });
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            summary.to_string(),
        )
        .unwrap();
        let mut rt = reading_page(&id, 1320.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        let gap = |above, below| {
            let [_, y, _, h] = element(&rt, above).rect;
            element(&rt, below).rect[1] - y - h
        };
        assert_eq!(gap("sec-context", "ctx-0"), 8.0);
        assert_eq!(gap("ctx-0", "topic-1"), 24.0);
        assert_eq!(gap("topic-1", "meeting-point-pt-0-0"), 8.0);
        assert_eq!(gap("meeting-point-pt-0-0", "meeting-point-pt-0-1"), 4.0);
        assert_eq!(gap("meeting-point-pt-0-1", "meeting-point-pt-0-2"), 4.0);
        assert_eq!(gap("meeting-point-pt-0-2", "meeting-point-pt-0-3"), 6.0);
        let text_x = |key| element(&rt, key).rect[0];
        assert_eq!(
            text_x("meeting-point-text-pt-0-1") - text_x("meeting-point-text-pt-0-0"),
            16.0
        );

        // At this width the reply fits on one line at 13 px and wraps at 13.5 px.
        rt.set_viewport((352.0, 600.0), 1.0);
        rt.update(|s, _| s.sidebar_open.set(false));
        rt.settle_all();
        rt.frame(0.0);
        let reply = element(&rt, "meeting-point-text-pt-0-1");
        assert_eq!(reply.rect[3], 44.0);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn saved_summary_keeps_markers_on_the_first_line_and_tasks_aligned() {
        if reading_test_in_parent("saved_summary_keeps_markers_on_the_first_line_and_tasks_aligned")
        {
            return;
        }
        let id = header_fixture(9821, false, false, None);
        let path = core::meetings_dir().join(&id).join("english-summary.json");
        let summary = serde_json::json!({
            "title": "Library open house",
            "topics": [{"title": "Welcome", "points": [
                {"type": "decided", "text": "Bring maps.", "at": ["00:06"]},
                {"type": "response", "text": "M ".repeat(65)}
            ]}],
            "todo": [{"owner": "Sam", "task": MAP_TASK}]
        });
        std::fs::write(path, summary.to_string()).unwrap();
        for width in [1320.0, 360.0] {
            let mut rt = reading_page_at(Some(&id), (width, 1200.0), None);
            rt.update(|s, _| await_next_steps(s));
            settle_reading(&mut rt);
            let rect = |key: &str| element(&rt, key).rect;
            let left = rect("meeting-point-pt-0-0")[0];
            for (i, indent) in [(0, 16.0), (1, 32.0)] {
                let text = rect(&format!("meeting-point-text-pt-0-{i}"));
                let [x, y, w, h] = rect(&format!("meeting-bullet-pt-0-{i}"));
                assert_eq!(text[0] - left, indent);
                assert_eq!((x - text[0], y - text[1], w, h), (-13.0, 10.0, 5.0, 5.0));
            }
            let [x, _, w, _] = rect("meeting-source-pt-0-0");
            assert!(x >= left && x + w <= width);
            assert_eq!(rect("meeting-next-step-state-0")[0], left);
            assert_eq!(rect("meeting-next-step-owner-0")[0] - left, 25.0);
            let [x, y, w, h] = rect("meeting-point-text-pt-0-1");
            assert!(h >= 44.0);
            let first_glyph = |line: f32| {
                rt.instances
                    .iter()
                    .filter(|g| {
                        g.params[1] == rune::render::KIND_GLYPH
                            && (x - 2.0..x + w).contains(&g.rect[0])
                            && (y + line..y + line + 22.0).contains(&g.rect[1])
                    })
                    .map(|g| g.rect[0])
                    .min_by(f32::total_cmp)
                    .unwrap()
            };
            assert_eq!(first_glyph(0.0), first_glyph(22.0));
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn meeting_long_title_and_17kb_summary_fit_at_390() {
        if reading_test_in_parent("meeting_long_title_and_17kb_summary_fit_at_390") {
            return;
        }
        let id = header_fixture(93, false, false, None);
        let text = "Bring a copy of the route map to the volunteer table before the doors open. "
            .repeat(4);
        let points = vec![serde_json::json!({"text": text}); 14];
        let topics: Vec<_> = (1..=4)
            .map(|i| serde_json::json!({"title": format!("Volunteer station {i}"), "points": points}))
            .collect();
        let title = "Library open house planning for the volunteer teams and their neighborhood partners and organizers.";
        let summary = serde_json::json!({"title": title, "topics": topics}).to_string();
        assert_eq!(title.chars().count(), 99);
        assert!((16_500..18_500).contains(&summary.len()));
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            summary,
        )
        .unwrap();
        let mut rt = reading_page(&id, 390.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        rt.update(|s, _| {
            let meeting = s.meetings.iter_mut().find(|m| m.id == id).unwrap();
            meeting.title = title.into();
        });
        for dark in [false, true] {
            rt.set_system_dark(dark);
            rt.settle_all();
            rt.frame(0.0);
            let title_rect = element(&rt, "meeting-title").rect;
            let menu = element(&rt, &format!("more-meeting-{id}-button")).rect;
            assert_eq!((title_rect[0], title_rect[3]), (54.0, 62.0));
            assert_eq!(title_rect[0] + title_rect[2] + 8.0, menu[0]);
            assert_eq!(menu[0] + menu[2], 374.0);
            let mut keys = BTreeSet::new();
            for element in rt.elements() {
                if let Some(key) = element.key.filter(|key| key.starts_with("meeting-")) {
                    assert!(keys.insert(key.clone()), "duplicate {key}");
                    assert!(element.rect[0] >= 0.0 && element.rect[0] + element.rect[2] <= 390.0);
                }
            }
            rt.update(|_, tx| tx.scroll_key_to("meeting-point-pt-3-13", 12.0));
            rt.settle_all();
            rt.frame(0.0);
            let last = element(&rt, "meeting-point-pt-3-13").rect;
            let scroll = element(&rt, "meeting-scroll").rect;
            assert_eq!((last[0], last[2]), (16.0, 358.0));
            assert!(last[1] >= scroll[1] && last[1] + last[3] <= scroll[1] + scroll[3]);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn edited_summary_confirmation_sits_above_the_long_summary() {
        if reading_test_in_parent("edited_summary_confirmation_sits_above_the_long_summary") {
            return;
        }
        let edited = header_fixture(9877, true, true, None);
        let plain = header_fixture(9878, true, true, None);
        let jobs = core::state_dir().join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let record = |message: &str| {
            serde_json::json!({"state": "needs_click", "message": message}).to_string()
        };
        std::fs::write(
            jobs.join(format!("{edited}.json")),
            record(core::notes::queue::EDITS_NEED_CONFIRM),
        )
        .unwrap();
        std::fs::write(jobs.join(format!("{plain}.json")), record("")).unwrap();
        let open_at = |id: &str| {
            let mut rt = reading_page_at(Some(id), (1280.0, 900.0), None);
            rt.update(|s, _| {
                await_next_steps(s);
                s.ai_notes.jobs = notes_status::read(&core::state_dir(), &s.meetings);
            });
            settle_reading(&mut rt);
            rt
        };

        let rt = open_at(&edited);
        let rect = |key: &str| element(&rt, key).rect;
        let scroll = rect("meeting-scroll");
        let banner = rect("notes-state-banner");
        let retry = rect("notes-state-retry");
        let first_point = rect("meeting-point-pt-0-0");
        assert_eq!(
            element(&rt, "meeting-notes-state-text").text.as_deref(),
            Some("Edits kept")
        );
        assert!(banner[1] < first_point[1]);
        assert!(banner[1] >= scroll[1] && banner[1] + banner[3] <= scroll[1] + scroll[3]);
        assert!(retry[1] >= scroll[1] && retry[1] + retry[3] <= scroll[1] + scroll[3]);
        assert!(retry[1] > banner[1] && retry[1] < first_point[1]);

        let rt = open_at(&plain);
        assert!(
            element(&rt, "notes-state-banner").rect[1]
                > element(&rt, "meeting-point-pt-0-0").rect[1]
        );
        section_absent(&rt, "meeting-notes-state-text");
        isolated_process::acknowledge_pass();
    }

    fn element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|element| !element.exiting && element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    fn text_under(rt: &Runtime<State>, key: &str) -> Vec<String> {
        let path = element(rt, key).path + "/";
        rt.elements()
            .into_iter()
            .filter(|item| item.path.starts_with(&path))
            .filter_map(|item| item.text)
            .collect()
    }

    fn assert_one_header_status(rt: &Runtime<State>, expected: &str) {
        assert_eq!(
            element(rt, "meeting-writing-notes").text.as_deref(),
            Some(expected)
        );
        let texts: Vec<_> = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect();
        assert_eq!(
            texts.iter().filter(|text| *text == expected).count(),
            1,
            "{expected} must appear once"
        );
        for other in ["Waiting for the transcript", "Writing notes"] {
            if other != expected {
                assert!(
                    !texts.iter().any(|text| text == other),
                    "{other} must not repeat the header status"
                );
            }
        }
        section_absent(rt, "notes-state-banner");
    }

    fn reading_page(id: &str, width: f32, session: Option<live::Live>) -> Runtime<State> {
        reading_page_at(Some(id), (width, 600.0), session)
    }

    fn reading_page_at(
        id: Option<&str>,
        size: (f32, f32),
        session: Option<live::Live>,
    ) -> Runtime<State> {
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.selected = id.map(str::to_owned);
        state.live = session;
        state.load_saved();
        let mut rt = Runtime::with_text(
            state,
            view,
            size,
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    const HEADER_VIEWPORTS: [(f32, f32); 2] = [(1334.0, 900.0), (390.0, 844.0)];

    fn header_fixture(index: u64, long: bool, summary: bool, stamp: Option<&str>) -> String {
        static CLAIMED: LazyLock<Mutex<HashMap<u64, String>>> = LazyLock::new(Mutex::default);
        let thread = std::thread::current();
        let test = thread.name().unwrap_or("<unnamed test>");
        let previous = CLAIMED.lock().unwrap().insert(index, test.to_owned());
        if let Some(previous) = previous {
            panic!("header_fixture index {index} reused by {test}, already claimed by {previous}");
        }

        let start = 1_800_001_000_000 + 60_000 * index;
        let id = format!("{start}-337");
        let folder = core::meetings_dir().join(&id);
        let title = if long {
            "Library open house planning for the volunteer teams and their neighborhood partners"
        } else {
            "Library open house"
        };
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            serde_json::json!({"title": title, "status": "complete", "created_at_ms": start, "duration_ms": 1_320_000}).to_string(),
        ).unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Bring the maps.\n".repeat(30),
        )
        .unwrap();
        if summary {
            let mut data = serde_json::json!({
                "title": title, "made_by": stamp.map(|stamp| serde_json::json!({"language_passes": stamp})),
                "context": ["Set up the library open house."],
                "topics": [{"title":"Welcome","points":[{"text":"Bring the maps."}]}],
                "to_settle": [{"question":"Who will bring extra maps?"}],
            });
            if long {
                data["people"] = serde_json::json!(["Volunteer coordinator ".repeat(8)]);
                data["topics"] = serde_json::json!(vec![data["topics"][0].clone(); 18]);
                data["todo"] = serde_json::json!([{"task":"Set up table","status":"done"}]);
                data["to_settle"] = serde_json::json!(vec![data["to_settle"][0].clone(); 24]);
            }
            std::fs::write(folder.join("english-summary.json"), data.to_string()).unwrap();
        }
        id
    }

    fn title_only_generate_fixture(index: u64) -> String {
        let id = header_fixture(index, false, false, None);
        let root = core::state_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            r#"{"title":"Library open house"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("config.json"),
            r#"{"version":1,"features":{"indic_engine":false},"notes":{"engine":"app","helper":"claude","auto":false,"enabled_at_ms":1}}"#,
        )
        .unwrap();
        id
    }

    /// A job file alone is not enough: a kept summary also writes one, already done.
    fn assert_notes_requested(id: &str) {
        let state = core::notes::status(id);
        assert!(
            state
                .as_ref()
                .is_some_and(|state| !matches!(state, core::notes::JobState::Done { .. })),
            "Generate notes kept the blank summary of {id}: {state:?}"
        );
    }

    fn configure_claude(rt: &mut Runtime<State>) {
        rt.update(|s, _| {
            s.ai_notes.settings = Some(core::notes::NotesSettings {
                helper: Some(core::notes::Helper::Claude),
                enabled_at_ms: Some(1),
                ..Default::default()
            });
        });
        settle_reading(rt);
    }

    fn header_list(
        size: (f32, f32),
        dark: bool,
        catalog_ids: &[&str],
        listed_id: Option<&str>,
    ) -> Runtime<State> {
        let mut rt = reading_page_at(None, size, None);
        assert_isolated_catalog(&rt, catalog_ids);
        rt.set_system_dark(dark);
        rt.update(|s, _| {
            if let Some(id) = listed_id {
                s.meetings.retain(|m| m.id == id);
            }
            s.config.features.projects = false;
            s.go_meetings();
            s.sidebar_open.set(size.0 > 390.0);
            while s.areas.refresh_pending {
                let event = s.events_rx.recv().expect("task fixture worker completion");
                s.apply_event(event);
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn header_status_update(rt: &mut Runtime<State>, id: &str) {
        rt.update(|s, _| {
            let options = s.refresh_options();
            let mut data = crate::ui::refresh::Data::read(options);
            let warning = serde_json::json!({
                "state": "done", "fallback": false, "tasks_failed": false,
                "transcript_revision": "a".repeat(64),
                "routing_fallbacks": [{"reason": {"cpu_language_models_missing": {"ready": 2}}}],
            });
            data.notes_jobs
                .insert(id.into(), serde_json::from_value(warning).unwrap());
            s.apply_event(crate::ui::Event::Refreshed(crate::ui::refresh::Result {
                transcript: None,
                generation: core::mutation_generation(),
                options,
                data: Some(Box::new(data)),
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    fn header_sections(rt: &mut Runtime<State>, wide: bool) {
        if wide {
            press_visible(rt, "section-mark-topic-1");
        } else {
            press_visible(rt, "meeting-sections");
            press_visible(rt, "section-item-topic-1");
        }
        section_landed(rt, "topic-1");
    }

    #[test]
    fn meeting_header_matches_design_without_extra_breadcrumb() {
        if reading_test_in_parent("meeting_header_matches_design_without_extra_breadcrumb") {
            return;
        }
        let short = header_fixture(1, false, true, Some("routed"));
        let short_dir = core::meetings_dir().join(&short);
        std::fs::write(
            short_dir.join("english-summary.json"),
            serde_json::json!({
                "title": "Library open house",
                "made_by": {"language_passes": "routed"},
                "context": ["Set up the library open house."],
                "topics": [{"title": "Welcome", "points": [{"text": "Bring the maps."}]}],
                "to_settle": [{"question": "Who will bring extra maps?"}],
                "todo": [{"task": "Bring the maps"}],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            short_dir.join("tasks.json"),
            serde_json::json!({"tasks": [{"i": 0, "mine": true}]}).to_string(),
        )
        .unwrap();
        let long = header_fixture(2, true, true, Some("routed"));
        for size in HEADER_VIEWPORTS {
            let wide = size.0 == 1334.0;
            for dark in [false, true] {
                let mut rt = header_list(size, dark, &[&short, &long], None);
                for id in [&short, &long] {
                    press_visible(&mut rt, &format!("meeting-{id}"));
                    if wide {
                        rt.update(|s, _| s.meeting_ui.side_panel_open = true);
                        settle_reading(&mut rt);
                    }
                    for open in [wide, !wide] {
                        assert_eq!(rt.state.sidebar_is_open(), open);
                        assert!(rt.elements().iter().all(|e| {
                            !e.key
                                .as_deref()
                                .unwrap_or_default()
                                .starts_with("meeting-breadcrumb")
                        }));
                        let rect = |key: &str| element(&rt, key).rect;
                        let bar = rect("page-header");
                        let title = rect("meeting-title");
                        let facts = rect("meeting-facts-row");
                        let views = rect("meeting-view");
                        let menu = rect(&format!("more-meeting-{id}-button"));
                        let scroll = rect("meeting-scroll");
                        assert_eq!((bar[1], bar[3]), (0.0, 48.0));
                        assert_eq!(title[1], 48.0);
                        assert_eq!(facts[1], title[1] + title[3] + 4.0);
                        assert_eq!((views[1], views[3]), (facts[1] + facts[3] + 14.0, 26.0));
                        assert!(title[0] + title[2] <= menu[0]);
                        let toggle = if wide && open {
                            "nav-collapse"
                        } else {
                            "sidebar-toggle"
                        };
                        let toggle_bounds = rect(toggle);
                        assert!(toggle_bounds[1] + toggle_bounds[3] <= title[1]);
                        assert_eq!(super::super::wide(&rt.state), wide);
                        if wide {
                            let rail = rect("meeting-rail-scroll");
                            assert_eq!(rail[2], 288.0);
                            assert_eq!(rail[1], 54.0);
                            if id == &short {
                                assert_eq!((title[3], facts[3], scroll[1]), (31.0, 20.0, 159.0));
                            }
                        } else {
                            section_absent(&rt, "meeting-rail-scroll");
                            let last = rect(if id == &short {
                                "meeting-point-pt-0-0"
                            } else {
                                "meeting-point-pt-17-0"
                            });
                            assert!(rect("meeting-actions")[1] >= last[1] + last[3]);
                            assert!(title[0] >= 0.0 && facts[0] + facts[2] <= size.0);
                            if id == &long {
                                assert_eq!(title[3], 62.0);
                                assert!(facts[3] > 16.0);
                                if !open {
                                    header_sections(&mut rt, false);
                                }
                            }
                        }
                        press_visible(&mut rt, toggle);
                    }
                    if !wide {
                        press_visible(&mut rt, "sidebar-toggle");
                    }
                    press_visible(&mut rt, "nav-meetings");
                    assert!(rt.state.selected.is_none());
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn blank_next_steps_do_not_make_notes_ready_or_shift_valid_rows() {
        if reading_test_in_parent("blank_next_steps_do_not_make_notes_ready_or_shift_valid_rows") {
            return;
        }
        let empty = header_fixture(150, false, false, None);
        let mixed = header_fixture(151, false, false, None);
        for (id, todo) in [
            (&empty, serde_json::json!([{}])),
            (
                &mixed,
                serde_json::json!([{"id":"blank","task":"  "},{"title":"Bring maps"}]),
            ),
        ] {
            let folder = core::meetings_dir().join(id);
            let summary = serde_json::json!({"title":"Library open house", "todo":todo});
            std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
            if id == &mixed {
                std::fs::write(
                    folder.join("tasks.json"),
                    serde_json::json!({"tasks":[{"i":1,"mine":true}]}).to_string(),
                )
                .unwrap();
            }
        }
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&empty, &mixed], None);
        press_visible(&mut rt, &format!("meeting-{empty}"));
        section_absent(&rt, "meeting-notes-state-text");
        section_absent(&rt, "meeting-next-steps");
        element(&rt, "meeting-empty-summary");
        press_visible(&mut rt, "meeting-back");
        press_visible(&mut rt, &format!("meeting-{mixed}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        section_absent(&rt, "meeting-next-step-0");
        section_absent(&rt, "meeting-task-0");
        assert_eq!(text_under(&rt, "meeting-task-1")[0], "Bring maps");
        assert_eq!(
            element(&rt, "meeting-next-step-title-1").text.as_deref(),
            Some("Bring maps")
        );
        section_absent(&rt, "meeting-notes-state-text");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn unowned_and_other_people_tasks_group_under_everyone_else() {
        if reading_test_in_parent("unowned_and_other_people_tasks_group_under_everyone_else") {
            return;
        }
        let id = header_fixture(152, false, false, None);
        let summary = serde_json::json!({
            "title": "Alias side sync",
            "todo": [{"id": "t1", "owner": "Avery R", "task": "Send draft"}],
        });
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            summary.to_string(),
        )
        .unwrap();
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&id], None);
        rt.update(|s, _| {
            s.tasks.teams = core::Teams::default();
            s.people.affiliations = core::people::Affiliations::with_roster(
                &s.config,
                "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
            );
            s.people.prefs.people_sides.clear();
        });
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        let inside = |rt: &Runtime<State>, key: &str| -> Vec<String> {
            let root = element(rt, key).path;
            rt.elements()
                .into_iter()
                .filter(|e| e.path.starts_with(&format!("{root}/")))
                .filter_map(|e| e.text)
                .collect()
        };
        assert_eq!(
            inside(&rt, "meeting-everyone-toggle"),
            ["Everyone else", "1"]
        );
        assert!(rt.find("meeting-tasks-card").is_none());
        assert!(rt.find("meeting-external-task-count").is_none());
        assert!(rt.find("meeting-ours-task-count").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn saved_meeting_facts_next_steps_and_rail_match_the_mock() {
        if reading_test_in_parent("saved_meeting_facts_next_steps_and_rail_match_the_mock") {
            return;
        }
        let ready = header_fixture(40, false, false, None);
        let questions_only = header_fixture(41, false, false, None);
        let title_only = header_fixture(42, false, false, None);
        let root = core::state_dir();
        std::fs::create_dir_all(root.join("local")).unwrap();
        std::fs::write(root.join("local/ui.json"), r#"{"meeting_tabs":true}"#).unwrap();
        let meetings = core::meetings_dir();
        let steps = [
            ("Sam", "Send the revised pricing sheet today"),
            (
                "Ravi, volunteer coordinator for the city library open house planning and visitor welcome team",
                "Confirm the delivery window with the courier",
            ),
        ];
        let questions = ["Who has maps?", "When do we meet?", "Who has keys?"];
        let summary_path = meetings.join(&ready).join("english-summary.json");
        let mut summary = serde_json::json!({
            "title": "Library open house",
            "made_by": {"language_passes": "routed"},
            "verify": ["Check the room capacity."],
            "to_settle": questions.map(|question| serde_json::json!({"question": question})),
            "todo": steps.map(|(owner, task)| serde_json::json!({"owner": owner, "task": task})),
        });
        let my_task = "Bring the visitor badges";
        summary["todo"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"task": my_task}));
        std::fs::write(&summary_path, summary.to_string()).unwrap();
        let path = meetings.join(&questions_only).join("english-summary.json");
        std::fs::write(
            path,
            r#"{"to_settle":[{"question":"Who has it?","waits_on":"Maya"}]}"#,
        )
        .unwrap();
        let jobs = root.join("local/notes-jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        std::fs::write(
            meetings.join(&title_only).join("english-summary.json"),
            r#"{"title":"Library open house"}"#,
        )
        .unwrap();
        let store = core::settle::Store::new(root, meetings);
        store
            .publish_projects(
                &ready,
                "Library open house",
                &serde_json::json!({"meeting_project":"Library","tasks":[]}),
            )
            .unwrap();

        let mut rt = header_list(
            HEADER_VIEWPORTS[0],
            false,
            &[&ready, &questions_only, &title_only],
            None,
        );
        rt.update(|s, _| {
            s.config.features.memory = true;
            s.memory.settled = store.history().unwrap();
            s.tasks.show_full_titles = true;
        });
        rt.settle_all();
        rt.frame(0.0);
        let shown = |rt: &Runtime<State>, key: &str, expected: &str| {
            assert_eq!(element(rt, key).text.as_deref(), Some(expected));
        };
        rt.update(|s, _| {
            s.ai_notes.settings = Some(core::notes::NotesSettings {
                helper: Some(core::notes::Helper::Claude),
                enabled_at_ms: Some(1),
                ..Default::default()
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        press_visible(&mut rt, &format!("meeting-{title_only}"));
        section_absent(&rt, "meeting-notes-state-text");
        section_absent(&rt, "meeting-next-steps");
        section_absent(&rt, "sec-open-questions");
        element(&rt, "meeting-empty-summary");
        let generate = element(&rt, "meeting-generate");
        assert_eq!(generate.label.as_deref(), Some("Generate notes"));
        rt.update(|s, _| s.meeting_tab = Tab::Steps);
        rt.settle_all();
        rt.frame(0.0);
        element(&rt, "meeting-generate");
        rt.update(|s, _| s.meeting_tab = Tab::Summary);
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("No summary is available for this meeting."))
        );
        press_visible(&mut rt, "meeting-back");
        rt.update(|s, _| {
            if let Some(settings) = &mut s.ai_notes.settings {
                settings.helper = None;
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        press_visible(&mut rt, &format!("meeting-{title_only}"));
        let choose = element(&rt, "meeting-empty-summary-choose-tool");
        assert_eq!(choose.label.as_deref(), Some("Choose an AI tool"));
        press_visible(&mut rt, "meeting-back");
        let open = |rt: &mut Runtime<State>, id: &str| {
            press_visible(rt, &format!("meeting-{id}"));
            section_absent(rt, "meeting-notes-state-text");
        };
        open(&mut rt, &questions_only);
        shown(&rt, "summary-open-question-0", "Who has it?");
        shown(&rt, "summary-open-question-0-waits-on", "Waiting on Maya");
        section_absent(&rt, "meeting-next-steps");
        press_visible(&mut rt, "meeting-back");
        let id = &ready;
        open(&mut rt, id);
        press_visible(&mut rt, "meeting-side-panel-toggle");
        press_visible(&mut rt, "meeting-everyone-toggle");
        let mut y = element(&rt, "sec-open-questions").rect[1];
        assert!(element(&rt, "verify-0").rect[1] < y);
        section_focus(&mut rt, "section-mark-sec-open-questions");
        for (i, question) in questions.into_iter().enumerate() {
            let key = format!("summary-open-question-{i}");
            let top = element(&rt, &key).rect[1];
            assert!(top > y);
            y = top;
            rt.update(|_, tx| tx.select_all_text(&key));
            rt.frame(0.0);
            assert_eq!(element(&rt, &key).selected.as_deref(), Some(question));
            section_absent(&rt, &format!("{key}-waits-on"));
        }
        assert!(element(&rt, "sec-next-steps").rect[1] > y);
        let task_copy = |rt: &Runtime<State>, i: usize, owner: &str, title: &str| {
            let steps = text_under(rt, &format!("meeting-next-step-{i}"));
            let rail = text_under(rt, &format!("meeting-task-{i}"));
            assert_eq!(steps, [owner, title]);
            assert_eq!(rail[0], title);
            assert_eq!(rail[1].split(" · ").next(), Some(owner));
        };
        shown(&rt, "sec-next-steps", "Next steps");
        shown(&rt, "next-steps-count", "3");
        for (i, (owner, title)) in steps.into_iter().enumerate() {
            task_copy(&rt, i, owner, title);
        }
        let rail = [
            ("meeting-everyone-toggle", "Everyone else"),
            ("meeting-memory-toggle", "Remembered"),
        ]
        .map(|(key, label)| {
            let item = element(&rt, key);
            assert_eq!(item.label.as_deref(), Some(label));
            item.rect[1]
        });
        assert!(rail[0] < rail[1]);
        section_absent(&rt, "meeting-questions-card");
        assert_eq!(element(&rt, "sec-next-steps").role, "heading");
        let marker = "meeting-next-step-state-0";
        assert_eq!(element(&rt, marker).label.as_deref(), Some("Open"));
        let save = |rt: &mut Runtime<State>, edit: &dyn Fn(&mut State)| {
            rt.update(|s, _| {
                edit(s);
                while s.edit_busy || s.areas.refresh_pending {
                    let event = s.events_rx.recv().expect("task update");
                    s.apply_event(event);
                }
            });
            rt.settle_all();
            rt.frame(0.0);
        };
        save(&mut rt, &|s| s.set_task_mine(id, steps.len(), true));
        let heading = element(&rt, "meeting-task-count");
        assert_eq!(heading.label.as_deref(), Some("Your tasks"));
        assert_eq!(heading.role, "heading");
        assert!(!heading.focusable && heading.expanded.is_none());
        task_copy(&rt, steps.len(), "You", my_task);
        for expected in ["Done", "Open"] {
            save(&mut rt, &|s| s.toggle_task_at(id, steps[0].1));
            assert_eq!(element(&rt, marker).label.as_deref(), Some(expected));
        }
        let (owner, title) = ("Jo", "Send the updated sheet");
        save(&mut rt, &|s| {
            assert!(s.open_task(id, 0));
            s.set_task_owner(id, 0, owner);
        });
        save(&mut rt, &|s| {
            s.tasks.inputs.title = rune::TextEdit::new(title);
            s.close_panel();
        });
        assert!(rt.state.tasks.panel.is_none());
        task_copy(&rt, 0, owner, title);
        press_visible(&mut rt, "meeting-back");
        open(&mut rt, id);
        press_visible(&mut rt, "meeting-everyone-toggle");
        task_copy(&rt, 0, owner, title);

        let refresh = |rt: &mut Runtime<State>| {
            save(rt, &|s| {
                let options = s.refresh_options();
                let data = Box::new(crate::ui::refresh::Data::read(options));
                s.apply_event(crate::ui::Event::Refreshed(crate::ui::refresh::Result {
                    transcript: None,
                    generation: core::mutation_generation(),
                    options,
                    data: Some(data),
                }));
            });
        };
        for (record, expected, facts_chip) in [
            (r#"{"state":"queued"}"#, "Summary queued", false),
            (
                r#"{"state":"queued","message":"waiting for transcript revision"}"#,
                "Waiting for the transcript",
                false,
            ),
            (r#"{"state":"running"}"#, "Writing notes", false),
            (
                r#"{"state":"backend_error","request":"sort_again"}"#,
                "Task sorting failed",
                true,
            ),
            (
                r#"{"state":"backend_error","request":"redo_tasks"}"#,
                "Summary failed",
                true,
            ),
            (
                r#"{"state":"done","fallback":false,"tasks_failed":false}"#,
                "",
                false,
            ),
        ] {
            std::fs::write(jobs.join(format!("{id}.json")), record).unwrap();
            let _claim = (expected == "Writing notes").then(|| {
                let claim = std::fs::File::create(jobs.join(format!("{id}.lock"))).unwrap();
                claim.lock().unwrap();
                claim
            });
            refresh(&mut rt);
            if facts_chip {
                shown(&rt, "meeting-notes-state-text", expected);
            } else if expected.is_empty() {
                section_absent(&rt, "meeting-notes-state-text");
                section_absent(&rt, "notes-state-banner");
            } else {
                section_absent(&rt, "meeting-notes-state-text");
                assert_one_header_status(&rt, expected);
            }
            if matches!(expected, "Summary failed" | "Task sorting failed") {
                let banner = text_under(&rt, "notes-state-banner");
                assert!(banner.iter().any(|text| text == expected));
            }
        }
        rt.set_viewport(HEADER_VIEWPORTS[1], 1.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(element(&rt, "meeting-next-step-owner-1").rect[2] <= 144.0);
        assert!(element(&rt, "meeting-next-step-title-1").visible[2] >= 120.0);
        // Meeting-derived tasks have no Delete control. Refresh the summary instead.
        summary["todo"].as_array_mut().unwrap().truncate(1);
        std::fs::write(&summary_path, summary.to_string()).unwrap();
        refresh(&mut rt);
        shown(&rt, "next-steps-count", "1");
        section_absent(&rt, "meeting-next-step-1");
        section_absent(&rt, "meeting-task-1");
        press_visible(&mut rt, "meeting-back");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn empty_summary_generate_queues_notes_for_a_title_only_saved_meeting() {
        if reading_test_in_parent(
            "empty_summary_generate_queues_notes_for_a_title_only_saved_meeting",
        ) {
            return;
        }
        let id = title_only_generate_fixture(43);
        let root = core::state_dir();
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        assert_isolated_catalog(&rt, &[&id]);
        configure_claude(&mut rt);
        let set_device = |rt: &mut Runtime<State>, device: Option<&str>| {
            rt.update(|s, _| {
                for m in s.meetings.iter_mut().filter(|m| m.id == id) {
                    m.device = device.map(Into::into);
                }
            });
            rt.settle_all();
            rt.frame(0.0);
        };
        set_device(&mut rt, Some("Pixel 9"));
        element(&rt, "meeting-empty-summary");
        section_absent(&rt, "meeting-empty-summary-generate");
        section_absent(&rt, "meeting-generate");
        section_absent(&rt, "meeting-empty-summary-choose-tool");
        set_device(&mut rt, None);
        assert_eq!(
            element(&rt, "meeting-generate").label.as_deref(),
            Some("Generate notes")
        );
        press_visible(&mut rt, "meeting-generate");
        finish_notes_request(&mut rt);
        assert_ne!(
            rt.state.hex.error,
            Some("This meeting is no longer available.")
        );
        let job = root.join("local/notes-jobs").join(format!("{id}.json"));
        assert!(
            job.is_file(),
            "Generate notes did not queue for {id}: pending={:?} error={:?}",
            rt.state.ai_notes.pending,
            rt.state.ai_notes.error
        );
        assert_notes_requested(&id);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn pill_generate_falls_back_to_a_saved_transcript_without_parts() {
        if reading_test_in_parent("pill_generate_falls_back_to_a_saved_transcript_without_parts") {
            return;
        }
        let id = title_only_generate_fixture(44);
        let root = core::state_dir();
        assert!(meeting_parts::read(&root, &id).unwrap().is_none());
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        assert_isolated_catalog(&rt, &[&id]);
        configure_claude(&mut rt);
        let job = root.join("local/notes-jobs").join(format!("{id}.json"));
        let set_device = |rt: &mut Runtime<State>, device: Option<&str>| {
            rt.update(|s, _| {
                for m in s.meetings.iter_mut().filter(|m| m.id == id) {
                    m.device = device.map(Into::into);
                }
            });
        };
        set_device(&mut rt, Some("Pixel 9"));
        rt.update(|s, _| s.meeting_generate_for(&id));
        settle_reading(&mut rt);
        assert!(
            !job.exists(),
            "peer meetings must not queue notes generation"
        );
        assert!(rt.state.hex.error.is_none());

        set_device(&mut rt, None);
        rt.update(|s, _| s.meeting_generate_for(&id));
        settle_reading(&mut rt);
        finish_notes_request(&mut rt);
        assert!(rt.state.hex.error.is_none());
        assert!(
            job.is_file(),
            "Generate notes did not queue for {id}: pending={:?} error={:?}",
            rt.state.ai_notes.pending,
            rt.state.ai_notes.error
        );
        assert_notes_requested(&id);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn empty_summary_generate_acts_on_its_own_meeting_while_another_records() {
        if reading_test_in_parent(
            "empty_summary_generate_acts_on_its_own_meeting_while_another_records",
        ) {
            return;
        }
        const OTHER: &str = "1800000000999-9";
        let id = title_only_generate_fixture(46);
        let part = |id: String| meeting_parts::Part {
            id,
            started_ms: 1,
            duration_ms: 60_000,
        };
        meeting_parts::Meeting {
            id: id.clone(),
            phase: meeting_parts::Phase::Paused,
            parts: vec![part(format!("{id}-1"))],
            ..Default::default()
        }
        .save(&core::state_dir())
        .unwrap();
        let mut live = live::Live::scene(live::Phase::Recording, None);
        live.session = Some(meeting_parts::Meeting {
            id: OTHER.into(),
            phase: meeting_parts::Phase::Recording,
            parts: vec![part(OTHER.into())],
            ..Default::default()
        });
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), Some(live));
        configure_claude(&mut rt);
        press_visible(&mut rt, "meeting-generate");
        finish_notes_request(&mut rt);
        let session = rt.state.live.as_ref().and_then(|l| l.session.as_ref());
        assert_eq!(
            session.map(|m| m.id.as_str()),
            Some(OTHER),
            "Generate must not retarget the live recording"
        );
        assert_eq!(
            rt.state.hex.notes_error.keys().next().map(String::as_str),
            Some(id.as_str()),
            "Generate must act on the shown meeting"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn empty_summary_shows_exactly_one_generate_action() {
        if reading_test_in_parent("empty_summary_shows_exactly_one_generate_action") {
            return;
        }
        let id = title_only_generate_fixture(45);
        let root = core::state_dir();
        meeting_parts::Meeting {
            id: id.clone(),
            phase: meeting_parts::Phase::Ended,
            parts: vec![meeting_parts::Part {
                id: format!("{id}-1"),
                started_ms: 1,
                duration_ms: 60_000,
            }],
            ..Default::default()
        }
        .save(&root)
        .unwrap();
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        assert_isolated_catalog(&rt, &[&id]);
        configure_claude(&mut rt);
        let generate_action_count = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .filter(|el| {
                    !el.exiting
                        && matches!(
                            el.key.as_deref(),
                            Some("meeting-empty-summary-generate")
                                | Some("meeting-generate")
                                | Some("notes-state-make")
                        )
                })
                .count()
        };
        assert_eq!(
            element(&rt, "meeting-generate").label.as_deref(),
            Some("Generate notes")
        );
        assert_eq!(
            generate_action_count(&rt),
            1,
            "Ask dock duplicates Generate"
        );
        section_absent(&rt, "meeting-empty-summary-generate");

        rt.update(|s, _| {
            s.hex.parts_unusable = true;
            s.hex.parts_notice = Some((
                id.clone(),
                "SideNote couldn't read the audio to generate notes.".into(),
            ));
        });
        settle_reading(&mut rt);
        assert_eq!(generate_action_count(&rt), 0);
        section_absent(&rt, "meeting-empty-summary");
        rt.update(|s, _| {
            s.hex.parts_notice = None;
            s.ask_hidden = true;
        });
        settle_reading(&mut rt);
        assert_eq!(
            element(&rt, "meeting-generate").label.as_deref(),
            Some("Generate notes")
        );
        assert_eq!(
            generate_action_count(&rt),
            1,
            "hidden Ask control duplicates Generate"
        );
        section_absent(&rt, "meeting-empty-summary-generate");

        rt.update(|s, _| s.set_meeting_tab(Tab::Notes));
        settle_reading(&mut rt);
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        section_absent(&rt, "segment1");
        assert_eq!(
            element(&rt, "meeting-generate").label.as_deref(),
            Some("Generate notes")
        );
        assert_eq!(
            generate_action_count(&rt),
            1,
            "selecting empty Your notes changed the generate action"
        );
        section_absent(&rt, "meeting-empty-summary-generate");

        rt.update(|s, _| s.set_meeting_tab(Tab::Summary));
        for (record, banner_retries) in [
            (r#"{"state":"input_blocked"}"#, false),
            (r#"{"state":"empty"}"#, false),
            (r#"{"state":"timed_out"}"#, true),
            (r#"{"state":"backend_error","exit":1}"#, true),
        ] {
            rt.update(|s, _| {
                let job: crate::ui::notes_status::Job = serde_json::from_str(record).unwrap();
                s.ai_notes.jobs.insert(id.clone(), job);
            });
            rt.settle_all();
            rt.frame(0.0);
            element(&rt, "notes-state-banner");
            let shown = |key: &str| {
                rt.elements()
                    .iter()
                    .any(|el| !el.exiting && el.key.as_deref() == Some(key))
            };
            assert_eq!(shown("notes-state-retry"), banner_retries, "{record}");
            assert_eq!(
                shown("meeting-generate"),
                !banner_retries,
                "the Summary tab needs exactly one way to write notes for {record}"
            );
            rt.update(|s, _| s.set_meeting_tab(Tab::Transcript));
            settle_reading(&mut rt);
            section_absent(&rt, "notes-state-retry");
            element(&rt, "meeting-generate");
            rt.update(|s, _| s.set_meeting_tab(Tab::Summary));
            settle_reading(&mut rt);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn ready_meeting_without_a_transcript_export_still_offers_generate() {
        if reading_test_in_parent("ready_meeting_without_a_transcript_export_still_offers_generate")
        {
            return;
        }
        let id = title_only_generate_fixture(47);
        let folder = core::meetings_dir().join(&id);
        std::fs::remove_file(folder.join("english-transcript.md")).unwrap();
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        assert_isolated_catalog(&rt, &[&id]);
        configure_claude(&mut rt);
        for (record, offered) in [
            (r#"{"state":"needs_click"}"#, true),
            (r#"{"state":"empty"}"#, false),
        ] {
            rt.update(|s, _| {
                let meeting = s.meetings.iter().find(|m| m.id == id).unwrap();
                assert!(meeting.lines.is_empty());
                let job: crate::ui::notes_status::Job = serde_json::from_str(record).unwrap();
                s.ai_notes.jobs.insert(id.clone(), job);
            });
            settle_reading(&mut rt);
            element(&rt, "notes-state-banner");
            if offered {
                assert_eq!(
                    element(&rt, "meeting-generate").label.as_deref(),
                    Some("Generate notes")
                );
            } else {
                section_absent(&rt, "meeting-generate");
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn meeting_header_fits_short_long_and_unicode_titles() {
        if reading_test_in_parent("meeting_header_fits_short_long_and_unicode_titles") {
            return;
        }
        let id = header_fixture(95, false, true, Some("routed"));
        let dir = core::meetings_dir().join(&id);
        std::fs::write(
            dir.join("english-summary.json"),
            serde_json::json!({
                "title": "Library open house",
                "made_by": {"language_passes": "routed"},
                "context": ["Set up the library open house."],
                "topics": [{"title": "Welcome", "points": [{"text": "Bring the maps."}]}],
                "to_settle": [{"question": "Who will bring extra maps?"}],
                "todo": [{"task": "Bring the maps"}],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("tasks.json"),
            serde_json::json!({"tasks": [{"i": 0, "mine": true}]}).to_string(),
        )
        .unwrap();
        let long = "Library open house planning for the volunteer teams and their neighborhood partners and organizers.";
        assert_eq!(long.chars().count(), 99);
        let unicode = "Préparer la réouverture de la bibliothèque et l’accueil des bénévoles, des élèves et de leurs familles";
        for (width, sidebar_open, _) in [
            (1320.0, true, true),
            (820.0, false, true),
            (820.0, true, false),
            (390.0, false, false),
            (360.0, false, false),
        ] {
            let mut rt = reading_page(&id, width, None);
            assert_isolated_catalog(&rt, &[&id]);
            for dark in [false, true] {
                rt.set_system_dark(dark);
                for (name, height) in [("Library open house", 31.0), (long, 62.0), (unicode, 62.0)]
                {
                    rt.update(|s, _| {
                        s.sidebar_open.set(sidebar_open);
                        s.meeting_ui.side_panel_open = width == 1320.0;
                        let meeting = s.meetings.iter_mut().find(|m| m.id == id).unwrap();
                        meeting.title = name.into();
                    });
                    rt.settle_all();
                    rt.frame(0.0);
                    let rect = |key: &str| element(&rt, key).rect;
                    let [row_x, row_y, _, row_h] = rect("meeting-title-row");
                    let title = element(&rt, "meeting-title");
                    assert_eq!(title.help.as_deref(), Some(name));
                    assert_eq!(title.label.as_deref(), Some(name));
                    assert_eq!(element(&rt, "meeting-back").radius, 8.0);
                    assert_eq!(title.rect[3], height, "{width}: {name}");
                    let back = element(&rt, "meeting-back");
                    let (back_x, title_x) = (row_x, row_x + 38.0);
                    assert_eq!(back.rect, [back_x, row_y + 1.0, 30.0, 30.0]);
                    assert_eq!(back.visible, back.rect);
                    assert_eq!(back.label.as_deref(), Some("Back to Notes"));
                    assert_eq!(back.help, back.label);
                    assert_eq!(title.rect[0], title_x);
                    let menu = rect(&format!("more-meeting-{id}-button"));
                    if width == 1320.0 {
                        let toggle = rect("meeting-side-panel-toggle");
                        assert_eq!(title_x + title.rect[2] + 8.0, toggle[0]);
                        assert_eq!(toggle[0] + toggle[2] + 4.0, menu[0]);
                    } else {
                        assert_eq!(title_x + title.rect[2] + 8.0, menu[0]);
                    }
                    assert!(menu[0] + menu[2] <= width);

                    let facts = rect("meeting-facts-row");
                    let views = rect("meeting-view-row");
                    assert_eq!(facts[1] - (row_y + row_h), 4.0);
                    assert_eq!(views[1] - (facts[1] + facts[3]), 14.0);
                    assert_eq!(rect("sec-context")[1] - (views[1] + views[3]), 16.0);

                    let rail = rect("meeting-actions");
                    section_absent(&rt, "meeting-questions-card");
                    section_absent(&rt, "meeting-rail-caption");
                    if width == 1320.0 {
                        let pane = rect("meeting-pane");
                        let [x, y, w, _] = rect("meeting-rail-scroll");
                        assert_eq!((x, y, w), (row_x + 726.0, pane[1] + 6.0, 288.0));
                    } else {
                        section_absent(&rt, "meeting-rail-scroll");
                        let point = rect("meeting-point-pt-0-0");
                        assert_eq!((rail[0], rail[2]), (point[0], point[2]));
                        assert!(rail[1] >= point[1] + point[3]);
                    }
                    if width == 360.0 || width == 1320.0 {
                        rt.update(|s, _| s.meeting_ui.side_panel_open = width == 360.0);
                        settle_reading(&mut rt);
                        let title = element(&rt, "meeting-title");
                        let facts = element(&rt, "meeting-facts-row").rect;
                        let switch = element(&rt, "meeting-view");
                        let more = element(&rt, &format!("more-meeting-{id}-button"));
                        assert_eq!(title.visible, title.rect);
                        assert_eq!(switch.visible, switch.rect);
                        assert_eq!(more.visible, more.rect);
                        assert!(title.rect[0] + title.rect[2] <= more.rect[0]);
                        assert!(facts[1] >= title.rect[1] + title.rect[3]);
                        assert!(switch.rect[1] >= facts[1] + facts[3]);
                    }
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn pending_notes_submission_hides_the_ready_fact() {
        if reading_test_in_parent("pending_notes_submission_hides_the_ready_fact") {
            return;
        }
        let id = header_fixture(105, false, true, Some("routed"));
        let mut rt = reading_page(&id, 1320.0, None);
        rt.update(|s, _| {
            s.pending_notes_submissions
                .insert(id.clone(), (std::sync::Arc::new(()), 0));
        });
        rt.settle_all();
        rt.frame(0.0);
        section_absent(&rt, "meeting-notes-state-text");
        let banner = text_under(&rt, "notes-state-banner");
        assert!(banner.iter().any(|text| text == "Preparing notes…"));
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn queued_and_running_notes_show_one_header_status_line() {
        if reading_test_in_parent("queued_and_running_notes_show_one_header_status_line") {
            return;
        }
        let id = header_fixture(106, false, true, Some("routed"));
        let mut rt = reading_page(&id, 1320.0, None);
        for (record, expected) in [
            (
                r#"{"state":"queued","message":"waiting for transcript revision"}"#,
                "Waiting for the transcript",
            ),
            (r#"{"state":"running"}"#, "Writing notes"),
        ] {
            rt.update(|s, _| {
                let job: crate::ui::notes_status::Job = serde_json::from_str(record).unwrap();
                s.ai_notes.jobs.insert(id.clone(), job);
            });
            rt.settle_all();
            rt.frame(0.0);
            assert_one_header_status(&rt, expected);
            let header = element(&rt, "meeting-writing-notes");
            assert_eq!(
                element(&rt, "sec-context").rect[1] - (header.rect[1] + header.rect[3]),
                crate::ui::kit::tokens::Space::X16
            );
        }
        for record in [
            r#"{"state":"done","fallback":false,"tasks_failed":false}"#,
            r#"{"state":"backend_error","exit":1}"#,
        ] {
            rt.update(|s, _| {
                let job: crate::ui::notes_status::Job = serde_json::from_str(record).unwrap();
                s.ai_notes.jobs.insert(id.clone(), job);
                s.pending_notes_submissions
                    .insert(id.clone(), (std::sync::Arc::new(()), 0));
            });
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                element(&rt, "meeting-writing-notes").text.as_deref(),
                Some("Writing notes"),
                "a pending resubmission must not show the old job {record}"
            );
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn refusal_banner_action_precedes_the_summary_narrative() {
        if reading_test_in_parent("refusal_banner_action_precedes_the_summary_narrative") {
            return;
        }
        let id = header_fixture(107, false, true, Some("routed"));
        let mut rt = reading_page(&id, 360.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        rt.update(|s, _| {
            s.ai_notes.jobs.insert(
                id.clone(),
                crate::ui::notes_status::Job {
                    state: core::notes::JobState::InputBlocked,
                    ..crate::ui::notes_status::Job::queued()
                },
            );
        });
        rt.settle_all();
        rt.frame(0.0);

        let banner = element(&rt, "notes-state-banner");
        let copy = text_under(&rt, "notes-state-banner");
        assert!(
            copy.iter()
                .any(|text| text.contains("Restore the original notes receipt")),
            "missing refusal action copy: {copy:?}"
        );
        let narrative = element(&rt, "sec-context");
        assert!(
            banner.rect[1] + banner.rect[3] <= narrative.rect[1],
            "refusal banner {:?} must finish above narrative section {:?}",
            banner.rect,
            narrative.rect
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn phone_meeting_back_works_with_keyboard_and_mouse() {
        if reading_test_in_parent("phone_meeting_back_works_with_keyboard_and_mouse") {
            return;
        }
        let id = header_fixture(96, false, true, Some("routed"));
        for width in [390.0, 360.0] {
            for dark in [false, true] {
                let mut rt = header_list((width, 844.0), dark, &[&id], None);
                let meeting = format!("meeting-{id}");
                for key in [Key::Enter, Key::Text(" ".into())] {
                    press_visible(&mut rt, &meeting);
                    section_focus(&mut rt, &format!("more-meeting-{id}-button"));
                    rt.key(KeyEvent {
                        key: Key::Tab,
                        mods: rune::Mods {
                            shift: true,
                            ..rune::Mods::default()
                        },
                    });
                    rt.settle_all();
                    rt.frame(0.0);
                    assert!(element(&rt, "meeting-back").focused);
                    section_key(&mut rt, key);
                    assert!(rt.state.page() == crate::ui::nav::Page::Meetings);
                    assert!(rt.state.selected.is_none());
                }
                press_visible(&mut rt, &meeting);
                press_visible(&mut rt, "meeting-back");
                assert!(rt.state.page() == crate::ui::nav::Page::Meetings);
                assert!(rt.state.selected.is_none());
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn desktop_meeting_positions_back_and_rail_in_summary_and_transcript() {
        if reading_test_in_parent(
            "desktop_meeting_positions_back_and_rail_in_summary_and_transcript",
        ) {
            return;
        }
        let id = header_fixture(94, true, true, Some("routed"));
        for dark in [false, true] {
            let mut rt = header_list((1320.0, 820.0), dark, &[&id], None);
            for open in [true, false] {
                assert_eq!(rt.state.sidebar_is_open(), open);
                press_visible(&mut rt, &format!("meeting-{id}"));
                rt.update(|s, _| s.meeting_ui.side_panel_open = true);
                settle_reading(&mut rt);
                for tab in ["segment0", "meeting-transcript"] {
                    press_visible(&mut rt, tab);
                    let rect = |key| element(&rt, key).rect;
                    let pane = rect("meeting-pane");
                    let [x, y, w, _] = rect("meeting-title-row");
                    let rail = rect("meeting-actions");
                    section_absent(&rt, "meeting-questions-card");
                    assert_eq!(rail[1] - pane[1], 6.0, "{tab}, sidebar open {open}");
                    assert_eq!((rail[0] - x - w, rail[2]), (48.0, 288.0));
                    assert_eq!(y - pane[1], 0.0);
                    let back = element(&rt, "meeting-back");
                    assert_eq!(back.fill, rune::Color::TRANSPARENT);
                    assert_eq!(back.rect, [x, y + 1.0, 30.0, 30.0]);
                    assert_eq!(element(&rt, "meeting-title").rect[0], x + 38.0);
                    assert_eq!(back.visible, back.rect);
                }
                press_visible(&mut rt, "meeting-back");
                assert!(rt.state.page() == crate::ui::nav::Page::Meetings);
                assert!(rt.state.selected.is_none());
                if open {
                    press_visible(&mut rt, "nav-collapse");
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_tab_uses_the_reading_column_and_points_search_to_ask() {
        if reading_test_in_parent("transcript_tab_uses_the_reading_column_and_points_search_to_ask")
        {
            return;
        }
        let id = header_fixture(99, false, true, Some("routed"));
        for (width, _) in HEADER_VIEWPORTS {
            let mut rt = reading_page(&id, width, None);
            assert_isolated_catalog(&rt, &[&id]);
            let viewport = element(&rt, "meeting-scroll").rect;
            press_visible(&mut rt, "meeting-transcript");
            section_absent(&rt, "transcript-filter");
            section_absent(&rt, "meeting-hide-transcript");
            let notes = element(&rt, "meeting-scroll");
            assert!(notes.inert && !notes.focusable && notes.opacity == 0.0);
            assert_eq!(notes.rect[2..], viewport[2..]);
            section_absent(&rt, "sec-context");
            section_absent(&rt, "transcript-ask-hint");
            press_visible(&mut rt, "meeting-transcript");
            assert_eq!(rt.state.meeting_tab, Tab::Transcript);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_is_a_real_main_column_tab_at_wide_and_phone_widths() {
        if reading_test_in_parent("transcript_is_a_real_main_column_tab_at_wide_and_phone_widths") {
            return;
        }
        let id = header_fixture(102, false, true, Some("routed"));
        for width in [1320.0, 360.0] {
            let mut rt = reading_page(&id, width, None);
            assert_isolated_catalog(&rt, &[&id]);
            if width == 1320.0 {
                let mut jumped = reading_page(&id, width, None);
                jumped.update(|s, tx| s.jump("0:06", "pt-0-0".into(), tx));
                assert_eq!(format!("{:?}", jumped.state.meeting_tab), "Transcript");
                jumped.settle_all();
                jumped.frame(0.0);
                assert!(
                    jumped.state.highlight.is_some() && element(&jumped, "line-0").visible[3] > 0.0
                );
            }
            let notes = element(&rt, "sec-context").rect;
            press_visible(&mut rt, "meeting-transcript");
            assert_eq!(format!("{:?}", rt.state.meeting_tab), "Transcript");
            assert!(element(&rt, "line-0").visible[3] > 0.0);
            let surface = element(&rt, "meeting-transcript-surface").rect;
            assert_eq!((surface[0], surface[2]), (notes[0], notes[2]));
            section_absent(&rt, "meeting-transcript-column");
            assert!(element(&rt, "meeting-scroll").inert);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn an_empty_transcript_disables_the_transcript_tab() {
        if reading_test_in_parent("an_empty_transcript_disables_the_transcript_tab") {
            return;
        }
        let id = header_fixture(104, false, true, Some("routed"));
        std::fs::remove_file(core::meetings_dir().join(&id).join("english-transcript.md")).unwrap();
        let rt = reading_page(&id, 1320.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        assert!(!element(&rt, "meeting-transcript").focusable);
        section_absent(&rt, "transcript-scroll");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn phone_transcript_stacks_tasks_below_the_card() {
        if reading_test_in_parent("phone_transcript_stacks_tasks_below_the_card") {
            return;
        }
        let id = header_fixture(103, false, true, Some("routed"));
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            r#"{"title":"Workshop","made_by":{"language_passes":"routed"},"topics":[{"title":"Venue","points":[{"type":"decided","text":"Book the hall.","at":["00:06"]}]}],"todo":[{"task":"Set up table"}]}"#,
        )
        .unwrap();
        std::fs::write(
            core::meetings_dir().join(&id).join("tasks.json"),
            serde_json::json!({"tasks": [{"i": 0, "mine": true}]}).to_string(),
        )
        .unwrap();
        let mut rt = header_list((360.0, 600.0), false, &[&id], Some(&id));
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-transcript");
        rt.settle_all();
        rt.frame(0.0);
        let card = element(&rt, "transcript-panel").rect;
        let view = element(&rt, "meeting-transcript-view").rect;
        assert!(
            card[3] >= view[3] - STACKED_RAIL_PEEK - 0.5,
            "The stacked card at {card:?} must fill the view at {view:?} down to the peek"
        );
        let heading = element(&rt, "meeting-task-count");
        assert_eq!(
            heading.visible, heading.rect,
            "The Tasks heading must peek below the card"
        );
        let tasks = heading.rect;
        let controls = element(&rt, "transcript-toolbar").rect;
        assert!(
            tasks[1] >= card[1] + card[3],
            "Tasks heading at {tasks:?} must start below the transcript card at {card:?}"
        );
        assert!(
            controls[0] >= card[0]
                && controls[1] >= card[1]
                && controls[0] + controls[2] <= card[0] + card[2]
                && controls[1] + controls[3] <= card[1] + card[3],
            "Transcript controls at {controls:?} must stay inside the transcript card at {card:?}"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn phone_jump_brings_the_stacked_card_back_into_view() {
        if reading_test_in_parent("phone_jump_brings_the_stacked_card_back_into_view") {
            return;
        }
        let id = header_fixture(104, false, true, Some("routed"));
        let todo = (0..12)
            .map(|i| format!(r#"{{"task":"Task {i}"}}"#))
            .collect::<Vec<_>>()
            .join(",");
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            format!(r#"{{"title":"Workshop","made_by":{{"language_passes":"routed"}},"topics":[],"todo":[{todo}]}}"#),
        )
        .unwrap();
        let mut rt = header_list((360.0, 600.0), false, &[&id], Some(&id));
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-transcript");
        assert!(stacked_transcript(&rt.state));
        rt.update(|_, tx| tx.scroll_to_bottom_instant("transcript-scroll"));
        rt.settle_all();
        rt.frame(0.0);
        let card = element(&rt, "transcript-panel");
        assert_ne!(
            card.visible, card.rect,
            "precondition: the card must be scrolled away"
        );

        rt.update(|s, tx| s.jump("0:06", "meeting-source".into(), tx));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.highlight.is_some());
        let card = element(&rt, "transcript-panel");
        assert_eq!(
            card.visible, card.rect,
            "the jump must show the whole transcript card"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn stacked_actions_are_reachable_from_both_reading_views_and_a_source_jump() {
        if reading_test_in_parent(
            "stacked_actions_are_reachable_from_both_reading_views_and_a_source_jump",
        ) {
            return;
        }
        let id = header_fixture(100, false, true, Some("routed"));
        let folder = core::meetings_dir().join(&id);
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Workshop","topics":[{"title":"Venue","points":[{"type":"decided","text":"Book the hall.","at":["00:06"]}]}],"to_settle":[{"question":"Who can open the hall?"}],"todo":[{"id":"t0","task":"Check the keys"}]}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("tasks.json"),
            serde_json::json!({"tasks":[{"i":0,"mine":true}]}).to_string(),
        )
        .unwrap();
        for (width, height) in [(900, 844), (640, 844), (390, 780), (360, 480)] {
            let size = (width as f32, height as f32);
            let mut rt = reading_page_at(Some(&id), size, None);
            assert_isolated_catalog(&rt, &[&id]);
            let mut summary = None;
            let mut check_actions = |rt: &mut Runtime<State>, viewport: &str| {
                rt.update(|_, tx| tx.scroll_to_bottom_instant(viewport));
                rt.settle_all();
                rt.frame(0.0);
                let task = element(rt, "meeting-task-0");
                // Rune snaps the scroll clip to device pixels (paint/build.rs:1207).
                const CLIP_SNAP: f32 = 0.5;
                let [x, y, w, h] = task.rect;
                let [vx, vy, vw, vh] = task.visible;
                assert_eq!((vy, vh), (y, h));
                assert!((vx - x).abs() <= CLIP_SNAP);
                assert!((vx + vw - (x + w)).abs() <= CLIP_SNAP);
                assert!(x >= 0.0 && x + w <= size.0);
                assert_eq!((x, w), *summary.get_or_insert((x, w)));
            };
            check_actions(&mut rt, "meeting-scroll");
            press_visible(&mut rt, "meeting-transcript");
            check_actions(&mut rt, "transcript-scroll");
            press_visible(&mut rt, "segment0");
            rt.update(|_, tx| tx.scroll_to_instant("meeting-scroll", 0.0, 0.0));
            rt.settle_all();
            rt.frame(0.0);
            press_visible(&mut rt, "meeting-source-pt-0-0");
            assert_eq!(rt.state.meeting_tab, Tab::Transcript);
            check_actions(&mut rt, "transcript-scroll");
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn stale_notes_only_warn_on_summary_and_yield_to_interruption() {
        let _scoped = crate::test_paths::scoped();
        let id = header_fixture(100101, false, true, None);
        for size in HEADER_VIEWPORTS {
            let mut rt = reading_page_at(Some(&id), size, None);
            press_visible(&mut rt, "segment0");
            assert_eq!(element(&rt, "meeting-status-slot").rect[3], 0.0);
            rt.update(|s, _| {
                let m = s.meetings.iter_mut().find(|m| m.id == id).unwrap();
                m.notes_freshness.summary = core::notes::freshness::Freshness::Stale {
                    made_from: "previous".into(),
                };
            });
            rt.settle_all();
            rt.frame(0.0);
            let line = element(&rt, "meeting-stale-notes");
            assert_eq!(
                line.text.as_deref(),
                Some("These notes were made before the transcript changed.")
            );
            let [x, _, width, height] = line.rect;
            assert!(x >= 0.0 && x + width <= size.0 + 1.0 && height > 0.0);
            press_visible(&mut rt, "meeting-transcript");
            section_absent(&rt, "meeting-stale-notes");
            press_visible(&mut rt, "segment0");
            rt.update(|s, _| {
                s.meetings
                    .iter_mut()
                    .find(|m| m.id == id)
                    .unwrap()
                    .interrupted = true;
            });
            rt.settle_all();
            rt.frame(0.0);
            element(&rt, "meeting-interrupted");
            section_absent(&rt, "meeting-stale-notes");
        }
    }

    #[test]
    fn interrupted_recording_offers_only_the_action_its_input_supports() {
        if reading_test_in_parent("interrupted_recording_offers_only_the_action_its_input_supports")
        {
            return;
        }
        use sidenote::core::notes::queue::{MISSING_AUDIO, MISSING_TEXT};
        for (index, audio, words, export, expected) in [
            (18731, true, false, false, Some(MISSING_TEXT)),
            (18732, false, false, false, Some(MISSING_AUDIO)),
            (18733, true, true, true, None),
            (18735, true, true, false, None),
        ] {
            let id = title_only_generate_fixture(index);
            let folder = core::meetings_dir().join(&id);
            std::fs::write(
                folder.join("manifest.json"),
                r#"{"status":"interrupted","duration_ms":60000,"title":"Library open house"}"#,
            )
            .unwrap();
            if audio {
                std::fs::write(folder.join("system.wav"), [0u8; 64]).unwrap();
            }
            if words {
                std::fs::write(
                    folder.join("transcript.ndjson"),
                    r#"{"text":"Bring the maps."}"#,
                )
                .unwrap();
            }
            if !export {
                std::fs::remove_file(folder.join("english-transcript.md")).unwrap();
            }
            let mut rt = reading_page_at(Some(&id), (1280.0, 900.0), None);
            configure_claude(&mut rt);
            if !export {
                rt.update(|s, _| s.finish_meeting_switch());
                settle_reading(&mut rt);
            }
            let check = |rt: &Runtime<State>| {
                let text = rt
                    .elements()
                    .into_iter()
                    .filter(|e| !e.exiting)
                    .filter_map(|e| e.text)
                    .collect::<Vec<_>>()
                    .join(" ");
                assert_eq!(text.contains("Your transcript is saved."), words, "{text}");
                assert_eq!(rt.find("meeting-generate").is_some(), words);
                assert_eq!(
                    rt.elements()
                        .iter()
                        .filter(|e| !e.exiting && e.key.as_deref() == Some("meeting-transcribe"))
                        .count(),
                    usize::from(audio && !words)
                );
                assert!(!text.contains("Checking the recording…"), "{text}");
                if let Some(reason) = expected {
                    let [_, y, _, h] = element(rt, "meeting-transcript").rect;
                    let [left, top, _, _] = element(rt, "meeting-missing-transcript").rect;
                    assert!(top - y - h >= crate::ui::kit::tokens::Space::X16);
                    if audio {
                        let [x, _, width, _] = element(rt, "meeting-transcribe").rect;
                        assert!((x - left).abs() < 1.0);
                        assert!(width < 240.0);
                    }
                    assert_eq!(text.matches(reason).count(), 1, "{text}");
                    assert!(!text.contains("Generate notes"), "{text}");
                } else {
                    assert_eq!(
                        element(rt, "meeting-generate").label.as_deref(),
                        Some("Generate notes")
                    );
                    assert!(text.contains(core::export::INTERRUPTED));
                }
            };
            check(&rt);
            if let Some(reason) = expected {
                press_visible(&mut rt, "meeting-transcript");
                assert_eq!(rt.state.meeting_tab, Tab::Transcript);
                check(&rt);
                rt.update(|s, _| {
                    s.hex.notes_error.insert(id.clone(), reason);
                    s.meetings.iter_mut().find(|m| m.id == id).unwrap().notes =
                        "Bring maps.".into();
                });
                settle_reading(&mut rt);
                check(&rt);
                rt.update(|s, _| s.set_meeting_tab(Tab::Notes));
                settle_reading(&mut rt);
                assert_eq!(rt.state.meeting_tab, Tab::Notes);
                check(&rt);
                if audio {
                    press_visible(&mut rt, "meeting-transcribe");
                    let dialog = "transcribe-dialog";
                    assert_eq!(
                        element(&rt, dialog).label.as_deref(),
                        Some("Transcribe meeting")
                    );
                    let copy = text_under(&rt, dialog).join(" ");
                    assert!(copy.contains("Transcribe meeting"));
                    assert!(copy.contains("Choose the recording’s language."));
                    assert!(!copy.contains("restore the current transcript"));
                    assert!(rt.state.transcribe.picker.is_some());
                }
            }
        }
        let id = title_only_generate_fixture(18736);
        let folder = core::meetings_dir().join(&id);
        std::fs::write(folder.join("manifest.json"), r#"{"status":"interrupted"}"#).unwrap();
        std::fs::create_dir(folder.join("transcript.ndjson")).unwrap();
        let status = core::retranscribe::recording_status(&id);
        assert_eq!(
            status.interruption,
            Some(core::notes::queue::INPUT_UNREADABLE)
        );
        assert!(!status.saved_words);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn multipart_interruption_keeps_the_recording_error() {
        if reading_test_in_parent("multipart_interruption_keeps_the_recording_error") {
            return;
        }
        let id = title_only_generate_fixture(18734);
        let folder = core::meetings_dir().join(&id);
        std::fs::remove_file(folder.join("english-transcript.md")).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"status":"interrupted","duration_ms":60000,"title":"Library open house"}"#,
        )
        .unwrap();
        let mut rt = reading_page_at(Some(&id), (1280.0, 900.0), None);
        rt.state.finish_meeting_switch();
        meeting_parts::Meeting {
            id: id.clone(),
            phase: meeting_parts::Phase::Ended,
            parts: (1..=2)
                .map(|i| meeting_parts::Part {
                    id: format!("{id}-{i}"),
                    started_ms: i,
                    duration_ms: 30000,
                })
                .collect(),
            ..Default::default()
        }
        .save(&core::state_dir())
        .unwrap();
        rt.update(|s, _| {
            s.begin_meeting_switch(&id);
            s.finish_meeting_switch();
            assert!(s.current().unwrap().interrupted);
            assert!(
                super::super::transcribe_again::missing_reason(s, s.current().unwrap()).is_none()
            );
        });
        configure_claude(&mut rt);
        section_absent(&rt, "meeting-generate");
        assert!(!rt.elements().iter().any(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("Your transcript is saved"))
        }));
        for reason in [
            core::notes::queue::MISSING_TEXT,
            core::notes::queue::MISSING_AUDIO,
        ] {
            rt.update(|s, _| {
                s.hex.notes_error.insert(id.clone(), reason);
            });
            settle_reading(&mut rt);
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|e| !e.exiting && e.text.as_deref() == Some(reason))
                    .count(),
                1
            );
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn interrupted_notice_on_both_reading_tabs() {
        let _scoped = crate::test_paths::scoped();
        let id = header_fixture(8901, false, true, None);
        let folder = core::meetings_dir().join(&id);
        let path = folder.join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for status in ["complete", "interrupted"] {
            manifest["status"] = status.into();
            std::fs::write(&path, manifest.to_string()).unwrap();
            let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
            for tab in ["segment0", "meeting-transcript"] {
                press_visible(&mut rt, tab);
                assert_eq!(
                    rt.find("meeting-interrupted").is_some(),
                    status == "interrupted"
                );
            }
        }
    }

    #[test]
    fn live_only_notice_tracks_saved_audio_and_replacement() {
        if reading_test_in_parent("live_only_notice_tracks_saved_audio_and_replacement") {
            return;
        }
        let refresh = |rt: &mut Runtime<State>| {
            rt.update(|s, _| {
                let options = s.refresh_options();
                s.apply_event(crate::ui::Event::Refreshed(crate::ui::refresh::Result {
                    transcript: None,
                    generation: core::mutation_generation(),
                    options,
                    data: Some(Box::new(crate::ui::refresh::Data::read(options))),
                }));
                s.refresh_transcript_status();
            });
            settle_reading(rt);
        };
        let id = header_fixture(1893, false, true, None);
        let folder = core::meetings_dir().join(&id);
        let path = folder.join("manifest.json");
        let original = serde_json::json!({"status": "complete"});
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        section_absent(&rt, "meeting-live-only");
        section_absent(&rt, "meeting-audio-missing");
        let mut manifest = original.clone();
        for (warnings, expected) in [
            (
                vec!["skipped 2 microphone audio chunks during transcription: system error"],
                "Part of your microphone audio is missing from this transcript.",
            ),
            (
                vec!["Skipped damaged track microphone.wav."],
                "Part of your microphone audio is missing from this transcript.",
            ),
            (
                vec!["Skipped damaged track system.wav."],
                "Part of the call audio is missing from this transcript.",
            ),
            (
                vec![
                    "Skipped damaged track system.wav.",
                    "Skipped damaged track microphone.wav.",
                ],
                "Part of the audio is missing from this transcript.",
            ),
            (
                vec!["unknown warning"],
                "Part of the audio is missing from this transcript.",
            ),
        ] {
            manifest["transcription_warnings"] = serde_json::json!(warnings);
            std::fs::write(&path, manifest.to_string()).unwrap();
            refresh(&mut rt);
            assert_eq!(
                element(&rt, "meeting-audio-missing").text.as_deref(),
                Some(expected)
            );
        }
        manifest[core::retranscribe::LIVE_ONLY] = true.into();
        std::fs::write(&path, manifest.to_string()).unwrap();
        std::fs::write(folder.join("system.wav"), b"audio").unwrap();
        refresh(&mut rt);
        section_absent(&rt, "meeting-audio-missing");
        assert_eq!(
            element(&rt, "meeting-live-only").text.as_deref(),
            Some("This transcript uses live text only. Some words may be missing.")
        );
        std::fs::remove_file(folder.join("system.wav")).unwrap();
        refresh(&mut rt);
        section_absent(&rt, "meeting-audio-missing");
        assert_eq!(
            element(&rt, "meeting-live-only").text.as_deref(),
            Some("Only the live transcript was saved. Some words may be missing.")
        );
        std::fs::write(path, original.to_string()).unwrap();
        refresh(&mut rt);
        section_absent(&rt, "meeting-live-only");
        section_absent(&rt, "meeting-audio-missing");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn english_only_notice_requires_an_explicit_stamp() {
        if reading_test_in_parent("english_only_notice_requires_an_explicit_stamp") {
            return;
        }
        let fixtures = [
            (Some("routed"), true),
            (Some("english_only"), true),
            (None, true),
            (Some("future_stamp"), true),
            (None, false),
        ];
        let mut catalog = Vec::new();
        for (i, (stamp, summary)) in fixtures.into_iter().enumerate() {
            catalog.push(header_fixture(3 + i as u64, false, summary, stamp));
            let ids: Vec<_> = catalog.iter().map(String::as_str).collect();
            let id = ids[i];
            for size in HEADER_VIEWPORTS {
                for dark in [false, true] {
                    let mut rt = header_list(size, dark, &ids, Some(id));
                    press_visible(&mut rt, &format!("meeting-{id}"));
                    for (tab, shown) in [
                        ("segment0", stamp == Some("english_only")),
                        ("meeting-transcript", false),
                    ] {
                        press_visible(&mut rt, tab);
                        assert_eq!(rt.find("meeting-english-only").is_some(), shown);
                        assert_eq!(element(&rt, "meeting-status-slot").rect[3] == 0.0, !shown);
                    }
                    section_absent(&rt, "segment1");
                    if stamp.is_none() && summary {
                        press_visible(&mut rt, "segment0");
                        header_status_update(&mut rt, id);
                        section_absent(&rt, "meeting-english-only");
                        element(&rt, "meeting-engine-status");
                        section_focus(&mut rt, "meeting-status");
                        for key in [Key::Enter, Key::Text(" ".into())] {
                            section_key(&mut rt, key);
                            assert!(element(&rt, "meeting-status-settings").focused);
                            section_key(&mut rt, Key::Escape);
                            assert!(element(&rt, "meeting-status").focused);
                            section_absent(&rt, "meeting-status-settings");
                        }
                        section_key(&mut rt, Key::Enter);
                        assert!(element(&rt, "meeting-status-settings").focused);
                        section_focus(&mut rt, "meeting-status");
                        rt.repeat_key(KeyEvent {
                            key: Key::Enter,
                            mods: rune::Mods::default(),
                        });
                        rt.settle_all();
                        rt.frame(0.0);
                        assert!(element(&rt, "meeting-status").focused);
                        element(&rt, "meeting-status-settings");
                        section_key(&mut rt, Key::Escape);
                        assert!(element(&rt, "meeting-status").focused);
                        section_absent(&rt, "meeting-status-settings");
                        press_visible(&mut rt, "meeting-status");
                        press_visible(&mut rt, "meeting-status-settings");
                        assert_eq!(rt.state.hex.section, crate::ui::hex::Section::MeetingModels);
                        assert!(rt.state.on_hex());
                    }
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    fn header_wheel(rt: &mut Runtime<State>, viewport: &str, delta: f32) {
        let [x, y, w, h] = element(rt, viewport).visible;
        rt.wheel(x + w / 2.0, y + h / 2.0, delta);
        rt.wheel_ended();
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn meeting_header_update_preserves_scroll_focus_and_rail_state() {
        if reading_test_in_parent("meeting_header_update_preserves_scroll_focus_and_rail_state") {
            return;
        }
        let id = header_fixture(8, true, true, Some("routed"));
        let folder = core::meetings_dir().join(&id);
        let summary_path = folder.join("english-summary.json");
        let mut summary: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&summary_path).unwrap()).unwrap();
        let (todo, mine): (Vec<_>, Vec<_>) = (0..30)
            .map(|i| {
                (
                    serde_json::json!({"task": format!("Set up table {i}"), "status": "done"}),
                    serde_json::json!({"i": i, "mine": true}),
                )
            })
            .unzip();
        summary["todo"] = todo.into();
        std::fs::write(&summary_path, summary.to_string()).unwrap();
        std::fs::write(
            folder.join("tasks.json"),
            serde_json::json!({"tasks": mine}).to_string(),
        )
        .unwrap();
        for size in HEADER_VIEWPORTS {
            let wide = size.0 == 1334.0;
            let rail = if wide {
                "meeting-rail-scroll"
            } else {
                "meeting-scroll"
            };
            for dark in [false, true] {
                let mut rt = header_list(size, dark, &[&id], None);
                press_visible(&mut rt, &format!("meeting-{id}"));
                if wide && !dark {
                    press_visible(&mut rt, "meeting-side-panel-toggle");
                }
                header_sections(&mut rt, wide);
                header_wheel(&mut rt, rail, -10_000.0);
                press_visible(&mut rt, "meeting-done");
                if wide {
                    header_wheel(&mut rt, rail, -10_000.0);
                    header_wheel(&mut rt, "meeting-scroll", -96.0);
                } else {
                    header_sections(&mut rt, false);
                }
                press_visible(&mut rt, "ask-input");
                let snapshot = |rt: &Runtime<State>| {
                    ["ctx-0", "meeting-done-tasks", "meeting-status-slot"].map(|key| {
                        let e = element(rt, key);
                        (e.path, e.scrolled[1])
                    })
                };
                let before = snapshot(&rt);
                assert!(before[0].1 > 0.0 && before[1].1 > 0.0);
                assert!(rt.state.question.focused);
                header_status_update(&mut rt, &id);
                element(&rt, "meeting-engine-status");
                assert_eq!(snapshot(&rt), before);
                assert!(rt.state.question.focused);
                let [x, y, _, _] = element(&rt, "meeting-title").rect;
                rt.pointer_move(x + 2.0, y + 2.0);
                section_key(&mut rt, Key::Text("Maps".into()));
                assert_eq!(rt.state.question.text, "Maps");
                let [x, _, w, _] = element(&rt, "ask-pill").rect;
                let [header_x, _, header_w, _] = element(&rt, "screen-header").rect;
                let head_gutter = if wide { 38.0 } else { 0.0 };
                assert_eq!((x, w), (header_x + head_gutter, header_w - head_gutter));
                assert!(!wide || x + w <= element(&rt, rail).rect[0]);
                press_visible(&mut rt, "meeting-transcript");
                press_visible(&mut rt, &format!("more-meeting-{id}-button"));
                press_visible(&mut rt, "transcript-time-toggle");
                press_visible(&mut rt, "transcript-jump");
                assert!(rt.state.transcript_jump.focused);
                header_status_update(&mut rt, &id);
                assert!(rt.state.transcript_jump.focused);
                section_key(&mut rt, Key::Text("0:06".into()));
                assert_eq!(rt.state.transcript_jump.text, "0:06");
                press_visible(&mut rt, "segment0");
                assert_ne!(rt.state.meeting_tab, Tab::Transcript);
                header_sections(&mut rt, wide);
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn legacy_transcript_search_keeps_focus_and_filters_rows_after_refresh() {
        if reading_test_in_parent(
            "legacy_transcript_search_keeps_focus_and_filters_rows_after_refresh",
        ) {
            return;
        }
        let id = header_fixture(98, false, true, Some("routed"));
        std::fs::write(
            core::meetings_dir().join(&id).join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Bring the maps.\n[00:00:27.000] Ravi (English): Open the hall.\n",
        )
        .unwrap();
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        assert_isolated_catalog(&rt, &[&id]);
        rt.update(|s, _| s.meeting_ui.tabs = true);
        rt.settle_all();
        rt.frame(0.0);
        press_visible(&mut rt, "tab-transcript");
        assert!(rt.find("line-0").is_some() && rt.find("line-1").is_some());
        press_visible(&mut rt, "transcript-filter");
        assert!(rt.state.transcript_filter.focused);
        assert!(rt.elements().iter().any(|item| {
            item.focused && item.label.as_deref() == Some("Search the transcript")
        }));
        header_status_update(&mut rt, &id);
        assert!(rt.state.transcript_filter.focused);
        section_key(&mut rt, Key::Text("maps".into()));
        assert!(rt.state.transcript_filter.focused);
        assert_eq!(rt.state.transcript_filter.text, "maps");
        assert!(rt.find("line-0").is_some());
        section_absent(&rt, "line-1");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn summary_fields_and_scroll_cue() {
        if reading_test_in_parent("summary_fields_and_scroll_cue") {
            return;
        }
        let id = header_fixture(2143, false, true, None);
        let path = core::meetings_dir().join(&id).join("english-summary.json");
        let mut data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        data["topics"] = serde_json::json!(vec![
            serde_json::json!({"title":"Northwind","points":[{"text":"Update"}]});
            8
        ]);
        data["verify"] = serde_json::json!([]);
        std::fs::write(path, data.to_string()).unwrap();
        for size in [(1280., 900.), (1280., 600.), (390., 844.)] {
            for mode in [core::ThemeMode::Light, core::ThemeMode::Dark] {
                let mut rt = reading_page_at(Some(&id), size, None);
                rt.update(|s, _| s.theme_mode = mode);
                settle_reading(&mut rt);
                press_visible(&mut rt, &format!("more-meeting-{id}-button"));
                press_visible(&mut rt, "summary-edit");
                let input = element(&rt, "summary-input-context-0");
                let parent = input.path.rsplit_once('/').unwrap().0;
                assert!(
                    rt.elements().into_iter().any(|e| !e.exiting
                        && e.path == parent
                        && e.fill != rune::Color::TRANSPARENT)
                );
                let [_, top, _, height] = element(&rt, "summary-edit-scroll").rect;
                let thumb = |rt: &Runtime<State>| {
                    rt.elements()
                        .into_iter()
                        .find(|e| {
                            !e.exiting
                                && e.key.as_deref() == Some("thumb")
                                && e.path.contains("personal")
                                && e.rect[3] > 0.
                        })
                        .unwrap()
                        .rect
                };
                let start = thumb(&rt);
                assert!(start[1] + start[3] < top + height - 8.);
                rt.update(|_, tx| tx.scroll_to_bottom_instant("summary-edit-scroll"));
                for _ in 0..30 {
                    rt.frame(0.05);
                }
                let end = thumb(&rt);
                assert!(end[1] > start[1] && end[1] + end[3] >= top + height - 8.);
                let [_, y, _, h] = element(&rt, "summary-input-point-7-0-0").rect;
                assert!(y >= top && y + h <= top + height + 0.5);
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn shift_return_in_a_summary_box_keeps_the_paragraph_count() {
        if reading_test_in_parent("shift_return_in_a_summary_box_keeps_the_paragraph_count") {
            return;
        }
        let id = header_fixture(2173, false, true, None);
        let folder = core::meetings_dir().join(&id);
        let path = folder.join("english-summary.json");
        let mut data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        data["context"] = serde_json::json!(["First paragraph.", "Second paragraph."]);
        std::fs::write(path, data.to_string()).unwrap();
        let boxes = |rt: &Runtime<State>| {
            let shown = rt.elements();
            (0..4)
                .map(|n| format!("summary-input-context-{n}"))
                .filter(|key| {
                    shown
                        .iter()
                        .any(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
                })
                .count()
        };
        let menu = format!("more-meeting-{id}-button");
        let mut rt = reading_page_at(Some(&id), (1280., 844.), None);
        press_visible(&mut rt, &menu);
        press_visible(&mut rt, "summary-edit");
        assert_eq!(boxes(&rt), 2);
        press_visible(&mut rt, "summary-input-context-0");
        section_key(&mut rt, Key::End);
        section_key(&mut rt, Key::Text(" Added".into()));
        for _ in 0..2 {
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: rune::Mods {
                    shift: true,
                    ..Default::default()
                },
            });
            settle_reading(&mut rt);
        }
        section_key(&mut rt, Key::Text(" here.".into()));
        let edited = "First paragraph. Added here.";
        rt.update(|s, _| {
            assert_eq!(s.personal.summary.as_mut().unwrap().first().text, edited);
        });
        press_visible(&mut rt, "personal-save");
        rt.update(|s, _| {
            while s.personal.busy {
                let event = s
                    .events_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                s.apply_event(event);
            }
        });
        settle_reading(&mut rt);
        assert_eq!(
            Meeting::load(&folder).unwrap().summary.context,
            [edited, "Second paragraph."]
        );
        press_visible(&mut rt, &menu);
        press_visible(&mut rt, "summary-edit");
        assert_eq!(boxes(&rt), 2);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn summary_editor_preserves_generated_notes_and_unsaved_text() {
        if reading_test_in_parent("summary_editor_preserves_generated_notes_and_unsaved_text") {
            return;
        }
        fn submit(rt: &mut Runtime<State>) {
            press_visible(rt, "personal-save");
            rt.update(|s, _| {
                while s.personal.busy {
                    let event = s
                        .events_rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    s.apply_event(event);
                }
            });
            settle_reading(rt);
        }
        fn change(rt: &mut Runtime<State>, text: &str) {
            rt.update(|s, _| *s.personal.summary.as_mut().unwrap().first() = TextEdit::new(text));
            settle_reading(rt);
        }
        let empty = header_fixture(848, false, false, None);
        let mut empty_page = reading_page_at(Some(&empty), (1280., 844.), None);
        press_visible(&mut empty_page, &format!("more-meeting-{empty}-button"));
        assert!(
            !empty_page
                .elements()
                .into_iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("summary-edit"))
        );
        drop(empty_page);
        let id = header_fixture(847, false, true, None);
        let folder = core::meetings_dir().join(&id);
        let path = folder.join("english-summary.json");
        let original = std::fs::read(&path).unwrap();
        let menu = format!("more-meeting-{id}-button");
        for width in [390., 1280.] {
            let mut rt = reading_page_at(Some(&id), (width, 844.), None);
            press_visible(&mut rt, &menu);
            assert!(
                !rt.elements()
                    .into_iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some("summary-revert"))
            );
            rt.update(|s, _| {
                s.ai_notes
                    .jobs
                    .insert(id.clone(), notes_status::Job::queued());
            });
            settle_reading(&mut rt);
            assert!(
                !rt.elements()
                    .into_iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some("summary-edit"))
            );
            rt.update(|s, _| {
                s.ai_notes.jobs.remove(&id);
            });
            settle_reading(&mut rt);
            press_visible(&mut rt, "summary-edit");
            for key in [
                "summary-input-context-0",
                "personal-cancel",
                "personal-save",
            ] {
                let [x, _, w, _] = element(&rt, key).rect;
                assert!(x >= 0. && w > 0. && x + w <= width + 0.5);
            }
            press_visible(&mut rt, "personal-cancel");
            assert!(rt.state.personal.summary.is_none());
            press_visible(&mut rt, &menu);
            press_visible(&mut rt, "summary-edit");
            change(&mut rt, "Discard this");
            rt.update(|s, _| assert!(!s.personal.allow_quit()));
            settle_reading(&mut rt);
            press_visible(&mut rt, "personal-keep");
            press_visible(&mut rt, "personal-cancel");
            press_visible(&mut rt, "personal-discard");
            assert_eq!(
                rt.state.current().unwrap().summary.context[0],
                "Set up the library open house."
            );
            press_visible(&mut rt, &menu);
            press_visible(&mut rt, "summary-edit");
            change(&mut rt, "  ");
            submit(&mut rt);
            assert!(rt.state.personal.dirty());
            change(&mut rt, "Northwind");
            submit(&mut rt);
            assert_eq!(rt.state.current().unwrap().summary.context[0], "Northwind");
            assert_eq!(
                Meeting::load(&folder).unwrap().summary.context[0],
                "Northwind"
            );
            assert_eq!(std::fs::read(&path).unwrap(), original);
            press_visible(&mut rt, &menu);
            press_visible(&mut rt, "summary-revert");
            assert_eq!(
                Meeting::load(&folder).unwrap().summary.context[0],
                "Northwind"
            );
            submit(&mut rt);
            assert!(Meeting::load(&folder).unwrap().summary.edited_raw.is_none());
            assert_eq!(std::fs::read(&path).unwrap(), original);
            press_visible(&mut rt, &menu);
            press_visible(&mut rt, "summary-edit");
            change(&mut rt, "Contoso");
            std::fs::remove_file(&path).unwrap();
            submit(&mut rt);
            rt.update(|s, _| {
                assert_eq!(s.personal.summary.as_mut().unwrap().first().text, "Contoso")
            });
            std::fs::write(&path, r#"{"context":["Fabrikam"]}"#).unwrap();
            submit(&mut rt);
            assert!(
                text_under(&rt, "personal-dialog")
                    .iter()
                    .any(|t| t.contains("notes changed"))
            );
            rt.update(|s, _| {
                assert_eq!(s.personal.summary.as_mut().unwrap().first().text, "Contoso")
            });
            assert_eq!(
                Meeting::load(&folder).unwrap().summary.context[0],
                "Fabrikam"
            );
            std::fs::write(&path, &original).unwrap();
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn personal_notes_editor_guards_saved_bytes() {
        if reading_test_in_parent("personal_notes_editor_guards_saved_bytes") {
            return;
        }
        let fixture = header_fixture(142, false, false, None);
        let id = fixture.as_str();
        let folder = core::meetings_dir().join(id);
        let path = folder.join("notes.md");
        let saved = || core::live::read_notes_for_edit(&folder).unwrap();
        let page = || {
            let mut rt = reading_page_at(Some(id), (1334., 900.), None);
            rt.update(|s, _| s.set_meeting_tab(Tab::Notes));
            settle_reading(&mut rt);
            rt
        };
        fn click(rt: &mut Runtime<State>, key: &str) {
            press_visible(rt, key);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            rt.update(|s, _| {
                while s.personal.busy {
                    let event = s
                        .events_rx
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                        .unwrap();
                    s.apply_event(event);
                }
            });
            settle_reading(rt);
        }
        fn draft(rt: &mut Runtime<State>, value: &str) {
            rt.update(|s, _| s.personal.draft = TextEdit::new(value));
            settle_reading(rt);
        }
        for summary in [false, true] {
            if summary {
                std::fs::write(
                    folder.join("english-summary.json"),
                    r#"{"title":"Review","verify":["Confirm date"]}"#,
                )
                .unwrap();
            }
            let mut rt = page();
            assert_eq!(
                element(&rt, "personal-open").label.as_deref(),
                Some("Add notes")
            );
            click(&mut rt, "personal-open");
            element(&rt, "personal-input");
            draft(&mut rt, "first");
            click(&mut rt, "personal-save");
            assert_eq!(saved().text().as_bytes(), b"first");
            std::fs::remove_file(&path).unwrap();
        }
        std::fs::write(&path, "  first\r\n").unwrap();
        let mut rt = page();
        assert_eq!(
            element(&rt, "personal-open").label.as_deref(),
            Some("Edit notes")
        );
        click(&mut rt, "personal-open");
        assert_eq!(rt.state.personal.draft.text, "  first\r\n");
        let exact = "  revised\r\nsecond line \n";
        draft(&mut rt, exact);
        click(&mut rt, "personal-save");
        assert_eq!(saved().text().as_bytes(), exact.as_bytes());
        click(&mut rt, "personal-open");
        draft(&mut rt, "discard me");
        click(&mut rt, "personal-cancel");
        click(&mut rt, "personal-keep");
        assert_eq!(rt.state.personal.draft.text, "discard me");
        click(&mut rt, "personal-cancel");
        click(&mut rt, "personal-discard");
        assert_eq!(saved().text().as_bytes(), exact.as_bytes());
        click(&mut rt, "personal-open");
        draft(&mut rt, "mine");
        std::fs::write(&path, "theirs").unwrap();
        click(&mut rt, "personal-save");
        assert_eq!(rt.state.personal.draft.text, "mine");
        click(&mut rt, "personal-reload");
        assert_eq!(rt.state.personal.draft.text, "theirs");
        draft(&mut rt, "");
        click(&mut rt, "personal-save");
        assert_eq!(saved().text().as_bytes(), b"theirs");
        click(&mut rt, "personal-clear");
        assert!(saved().text().is_empty());
        assert!(rt.state.personal.draft.text.is_empty());
        assert_eq!(
            element(&rt, "personal-open").label.as_deref(),
            Some("Add notes")
        );
        section_absent(&rt, "sec-your-notes");
        drop(rt);
        {
            use crate::ui::window::{close_accepted, request_close, reset_close_accepted};
            reset_close_accepted();
            let mut rt = page();
            click(&mut rt, "personal-open");
            draft(&mut rt, "unsaved");
            rt.update(|s, tx| assert!(!request_close(s, tx)));
            settle_reading(&mut rt);
            assert!(!close_accepted());
            click(&mut rt, "personal-keep");
            assert_eq!(rt.state.personal.draft.text, "unsaved");
            rt.update(|s, tx| assert!(!request_close(s, tx)));
            settle_reading(&mut rt);
            click(&mut rt, "personal-discard");
            assert!(close_accepted());
            assert!(saved().text().is_empty());
            reset_close_accepted();
            let mut clean = page();
            click(&mut clean, "personal-open");
            clean.update(|s, tx| assert!(request_close(s, tx)));
            assert!(close_accepted());
            reset_close_accepted();
        }
        let inputs = meeting_parts::inputs(&core::state_dir()).join(id);
        std::fs::create_dir_all(&inputs).unwrap();
        std::fs::write(inputs.join("notes.md"), "Combined notes").unwrap();
        let parts = core::state_dir().join("local/meeting-parts");
        std::fs::create_dir_all(&parts).unwrap();
        let record = serde_json::json!({"id":id,"phase":"Ended","parts":[
            {"id":"1800000000142-1","started_ms":1,"duration_ms":10},
            {"id":"1800000000142-2","started_ms":11,"duration_ms":10}
        ]});
        std::fs::write(parts.join(format!("{id}.json")), record.to_string()).unwrap();
        let rt = page();
        element(&rt, "summary-top");
        section_absent(&rt, "personal-open");
        isolated_process::acknowledge_pass();
    }
    #[test]
    fn reading_labels_its_views_and_returns_to_notes_from_transcript() {
        const ID: &str = "1800000000142-997";
        const LAST_NOTE: &str = "Review the last question.";
        if reading_test_in_parent("reading_labels_its_views_and_returns_to_notes_from_transcript") {
            return;
        }
        let folder = core::meetings_dir().join(ID);
        std::fs::create_dir_all(&folder).unwrap();
        let summary = serde_json::json!({
            "title": "Launch review",
            "verify": vec!["Check the launch date with the team."; 30],
        });
        std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Check the schedule.
",
        )
        .unwrap();
        let notes = format!("{}\n{LAST_NOTE}", "Check the schedule.\n".repeat(80));
        std::fs::write(folder.join("notes.md"), notes).unwrap();

        for width in [390.0, 1334.0] {
            let height = if width == 1334.0 { 900.0 } else { 600.0 };
            let mut rt = reading_page_at(Some(ID), (width, height), None);
            assert_isolated_catalog(&rt, &[ID]);
            assert_eq!(element(&rt, "segment0").label.as_deref(), Some("Summary"));
            assert_eq!(
                element(&rt, "segment1").label.as_deref(),
                Some("Your notes")
            );

            let last_note = |rt: &Runtime<State>| {
                rt.elements()
                    .into_iter()
                    .find(|item| item.text.as_deref() == Some(LAST_NOTE))
                    .unwrap()
            };
            for tab in [Tab::Summary, Tab::Notes] {
                rt.update(|s, _| s.set_meeting_tab(tab));
                rt.frame(0.0);
                rt.update(|_, tx| tx.scroll_to_bottom_instant("meeting-scroll"));
                rt.settle_all();
                rt.frame(0.0);
                let last_line = if tab == Tab::Summary {
                    element(&rt, "verify-29")
                } else {
                    last_note(&rt)
                };
                let viewport = element(&rt, "meeting-scroll");
                let dock = element(&rt, "ask-overlay");
                assert!(last_line.rect[1] >= viewport.rect[1]);
                assert!(
                    last_line.rect[1] + last_line.rect[3] <= viewport.rect[1] + viewport.rect[3]
                );
                assert!(last_line.rect[1] + last_line.rect[3] <= dock.rect[1]);
            }

            let offset = last_note(&rt).scrolled[1];
            assert!(offset > 0.0);
            press_visible(&mut rt, "meeting-transcript");
            assert_eq!(
                element(&rt, "meeting-transcript").label.as_deref(),
                Some("Transcript")
            );
            let notes = element(&rt, "segment1");
            let surface = element(&rt, "meeting-transcript-surface");
            assert!(notes.focusable);
            assert_eq!(notes.visible, notes.rect);
            assert!(notes.rect[1] + notes.rect[3] <= surface.rect[1]);
            section_focus(&mut rt, "segment1");
            section_key(&mut rt, Key::Text(" ".into()));
            assert_ne!(rt.state.meeting_tab, Tab::Transcript);
            assert_eq!(rt.state.meeting_tab, Tab::Notes);
            assert!(element(&rt, "segment1").focused);
            let returned = last_note(&rt);
            assert!(returned.visible[3] > 0.0, "{width}");
            assert_eq!(returned.scrolled[1], offset);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn meeting_without_notes_hides_the_notes_tab() {
        if reading_test_in_parent("meeting_without_notes_hides_the_notes_tab") {
            return;
        }
        let mut catalog = Vec::new();
        for (index, notes) in [(300, None), (301, Some(" \r\n\t"))] {
            let id = header_fixture(index, false, true, Some("routed"));
            if let Some(notes) = notes {
                std::fs::write(core::meetings_dir().join(&id).join("notes.md"), notes).unwrap();
            }
            catalog.push(id.clone());
            let ids: Vec<_> = catalog.iter().map(String::as_str).collect();
            let rt = reading_page(&id, 1334.0, None);
            assert_isolated_catalog(&rt, &ids);
            assert_eq!(rt.state.meeting_tab, Tab::Summary);
            assert_eq!(
                main_tab(&rt.state, rt.state.current().unwrap()),
                Tab::Summary
            );
            section_absent(&rt, "segment1");
            element(&rt, "sec-context");
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn meeting_with_notes_opens_them_from_the_tab() {
        if reading_test_in_parent("meeting_with_notes_opens_them_from_the_tab") {
            return;
        }
        let id = header_fixture(302, false, true, Some("routed"));
        std::fs::write(
            core::meetings_dir().join(&id).join("notes.md"),
            "Bring paper maps.\n",
        )
        .unwrap();
        let mut rt = reading_page(&id, 1334.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        assert_eq!(
            element(&rt, "segment1").label.as_deref(),
            Some("Your notes")
        );
        press_visible(&mut rt, "segment1");
        assert_eq!(rt.state.meeting_tab, Tab::Notes);
        assert_eq!(main_tab(&rt.state, rt.state.current().unwrap()), Tab::Notes);
        element(&rt, "sec-your-notes");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn clearing_notes_hides_the_tab_and_returns_to_summary() {
        if reading_test_in_parent("clearing_notes_hides_the_tab_and_returns_to_summary") {
            return;
        }
        fn click(rt: &mut Runtime<State>, key: &str) {
            press_visible(rt, key);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            rt.update(|s, _| {
                while s.personal.busy {
                    let event = s
                        .events_rx
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                        .unwrap();
                    s.apply_event(event);
                }
            });
            settle_reading(rt);
        }

        let id = header_fixture(303, false, true, Some("routed"));
        let folder = core::meetings_dir().join(&id);
        std::fs::write(folder.join("notes.md"), "Bring paper maps.\n").unwrap();
        let mut rt = reading_page(&id, 1334.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        press_visible(&mut rt, "segment1");
        assert_eq!(rt.state.meeting_tab, Tab::Notes);
        click(&mut rt, "personal-open");
        element(&rt, "personal-input");
        rt.update(|s, _| s.personal.draft = TextEdit::new(""));
        settle_reading(&mut rt);
        click(&mut rt, "personal-save");
        click(&mut rt, "personal-clear");
        assert!(
            core::live::read_notes_for_edit(&folder)
                .unwrap()
                .text()
                .is_empty()
        );
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        section_absent(&rt, "segment1");
        element(&rt, "sec-context");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn first_note_save_selects_notes_tab() {
        if reading_test_in_parent("first_note_save_selects_notes_tab") {
            return;
        }
        fn click(rt: &mut Runtime<State>, key: &str) {
            press_visible(rt, key);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            rt.update(|s, _| {
                while s.personal.busy {
                    let event = s
                        .events_rx
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                        .unwrap();
                    s.apply_event(event);
                }
            });
            settle_reading(rt);
        }

        let id = header_fixture(306, false, true, Some("routed"));
        let folder = core::meetings_dir().join(&id);
        let mut rt = reading_page(&id, 1334.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        section_absent(&rt, "segment1");

        click(&mut rt, "personal-open");
        element(&rt, "personal-input");
        rt.update(|s, _| s.personal.draft = TextEdit::new("Bring paper maps.\n"));
        settle_reading(&mut rt);
        click(&mut rt, "personal-save");

        assert_eq!(
            core::live::read_notes_for_edit(&folder).unwrap().text(),
            "Bring paper maps.\n"
        );
        assert_eq!(rt.state.meeting_tab, Tab::Notes);
        assert_eq!(main_tab(&rt.state, rt.state.current().unwrap()), Tab::Notes);
        assert_eq!(
            element(&rt, "segment1").label.as_deref(),
            Some("Your notes")
        );
        element(&rt, "sec-your-notes");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn saving_empty_or_failed_first_note_stays_on_summary() {
        if reading_test_in_parent("saving_empty_or_failed_first_note_stays_on_summary") {
            return;
        }
        fn click(rt: &mut Runtime<State>, key: &str) {
            press_visible(rt, key);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            rt.update(|s, _| {
                while s.personal.busy {
                    let event = s
                        .events_rx
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                        .unwrap();
                    s.apply_event(event);
                }
            });
            settle_reading(rt);
        }

        let id = header_fixture(307, false, true, Some("routed"));
        let mut rt = reading_page(&id, 1334.0, None);
        assert_isolated_catalog(&rt, &[&id]);

        click(&mut rt, "personal-open");
        rt.update(|s, _| s.personal.draft = TextEdit::new("   \n\t"));
        settle_reading(&mut rt);
        click(&mut rt, "personal-save");
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        section_absent(&rt, "segment1");
        element(&rt, "sec-context");

        click(&mut rt, "personal-open");
        rt.update(|s, _| {
            s.personal.draft = TextEdit::new("Keep me");
            personal::finish(
                s,
                personal::ResultMsg::Saved(Err(core::live::SaveNotesError::DeletedOrNotFound)),
            );
        });
        settle_reading(&mut rt);
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        assert_eq!(rt.state.personal.draft.text, "Keep me");
        section_absent(&rt, "segment1");
        element(&rt, "sec-context");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn first_note_save_does_not_pull_user_back_after_switch() {
        if reading_test_in_parent("first_note_save_does_not_pull_user_back_after_switch") {
            return;
        }
        let first = header_fixture(308, false, true, Some("routed"));
        let second = header_fixture(309, false, true, Some("routed"));
        let first_folder = core::meetings_dir().join(&first);
        let second_folder = core::meetings_dir().join(&second);
        let mut rt = reading_page(&first, 1334.0, None);
        assert_isolated_catalog(&rt, &[&first, &second]);

        rt.update(|s, _| {
            s.set_meeting_tab(Tab::Transcript);
            assert_eq!(s.meeting_tab, Tab::Transcript);
            personal::finish(
                s,
                personal::ResultMsg::Saved(Ok((first_folder.clone(), "First note".into()))),
            );
            assert_eq!(s.meeting_tab, Tab::Transcript);
            assert_eq!(s.current().unwrap().notes, "First note");
        });

        rt.update(|s, _| {
            s.set_meeting_tab(Tab::Summary);
            assert_eq!(s.meeting_tab, Tab::Summary);
            personal::finish(
                s,
                personal::ResultMsg::Saved(Ok((first_folder.clone(), "Updated note".into()))),
            );
            assert_eq!(s.meeting_tab, Tab::Summary);
            assert_eq!(s.current().unwrap().notes, "Updated note");
        });

        rt.update(|s, _| {
            personal::finish(
                s,
                personal::ResultMsg::Saved(Ok((second_folder, "Other note".into()))),
            );
            assert_eq!(s.selected.as_deref(), Some(first.as_str()));
            assert_eq!(s.meeting_tab, Tab::Summary);
        });
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn switching_meetings_does_not_carry_notes_selection() {
        if reading_test_in_parent("switching_meetings_does_not_carry_notes_selection") {
            return;
        }
        let with_notes = header_fixture(304, false, true, Some("routed"));
        std::fs::write(
            core::meetings_dir().join(&with_notes).join("notes.md"),
            "Bring paper maps.\n",
        )
        .unwrap();
        let without_notes = header_fixture(305, false, true, Some("routed"));
        let mut rt = reading_page(&with_notes, 1334.0, None);
        assert_isolated_catalog(&rt, &[&with_notes, &without_notes]);
        press_visible(&mut rt, "segment1");
        assert_eq!(rt.state.meeting_tab, Tab::Notes);
        rt.update(|s, tx| s.select(&without_notes, tx));
        settle_reading(&mut rt);
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        section_absent(&rt, "segment1");
        element(&rt, "sec-context");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn saved_tabs_stay_anchored_at_every_width() {
        if reading_test_in_parent("saved_tabs_stay_anchored_at_every_width") {
            return;
        }
        let id = header_fixture(101, false, true, Some("routed"));
        std::fs::write(
            core::meetings_dir().join(&id).join("notes.md"),
            "Bring paper maps.\n",
        )
        .unwrap();
        for size in HEADER_VIEWPORTS {
            let mut rt = reading_page_at(Some(&id), size, None);
            assert_isolated_catalog(&rt, &[&id]);
            let tab_keys = &READING_TAB_KEYS[..3];
            assert!(
                rt.elements()
                    .iter()
                    .all(|el| el.key.as_deref() != Some(READING_TAB_KEYS[3])),
                "meeting without pictures must not show meeting-steps at {size:?}"
            );
            for (key, label) in
                tab_keys
                    .iter()
                    .copied()
                    .zip(["Summary", "Your notes", "Transcript"])
            {
                assert_eq!(element(&rt, key).label.as_deref(), Some(label));
            }
            // The selected label is bold, so the row's width may change; its anchor must not.
            let anchor = |rt: &Runtime<State>| {
                let r = element(rt, "meeting-view").rect;
                (r[0], r[1], r[3])
            };
            let title = element(&rt, "meeting-title").rect;
            let tabs = element(&rt, "meeting-view").rect;
            assert!(tabs[1] >= title[1] + title[3], "tab row at {size:?}");
            let column = element(&rt, "sec-context").rect;
            for tab in tab_keys.iter().copied() {
                press_visible(&mut rt, tab);
                let view = element(&rt, "meeting-view").rect;
                let moved = format!("{tab} moves the tab row at {size:?}");
                assert_eq!(anchor(&rt), (tabs[0], tabs[1], tabs[3]), "{moved}");
                assert!(view[1] >= title[1] + title[3], "{tab} at {size:?}");
            }
            assert_eq!(rt.state.meeting_tab, Tab::Transcript);
            let transcript = element(&rt, "meeting-transcript-surface").rect;
            assert_eq!(
                (transcript[0], transcript[2]),
                (column[0], column[2]),
                "transcript column at {size:?}"
            );
            rt.update(|_, tx| tx.scroll_to_bottom_instant("transcript-scroll"));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(anchor(&rt), (tabs[0], tabs[1], tabs[3]));
            press_visible(&mut rt, READING_TAB_KEYS[0]);
            assert_ne!(rt.state.meeting_tab, Tab::Transcript);
            rt.update(|_, tx| tx.scroll_to_bottom_instant("meeting-scroll"));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(anchor(&rt), (tabs[0], tabs[1], tabs[3]));
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn missing_phase_shows_notes_ready_not_paused() {
        if reading_test_in_parent("missing_phase_shows_notes_ready_not_paused") {
            return;
        }
        let missing = header_fixture(895, false, true, Some("routed"));
        let paused = header_fixture(896, false, true, Some("routed"));
        let parts_dir = core::state_dir().join("local/meeting-parts");
        std::fs::create_dir_all(&parts_dir).unwrap();
        std::fs::write(
            parts_dir.join(format!("{missing}.json")),
            format!(
                r#"{{"id":"{missing}","parts":[{{"id":"{missing}-1","started_ms":1,"duration_ms":60000}}]}}"#
            ),
        )
        .unwrap();
        std::fs::write(
            parts_dir.join(format!("{paused}.json")),
            format!(
                r#"{{"id":"{paused}","phase":"Paused","parts":[{{"id":"{paused}-1","started_ms":1,"duration_ms":60000}}]}}"#
            ),
        )
        .unwrap();
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&missing, &paused], None);
        press_visible(&mut rt, &format!("meeting-{missing}"));
        rt.update(|s, _| s.finish_meeting_switch());
        settle_reading(&mut rt);
        section_absent(&rt, "meeting-notes-state-text");
        press_visible(&mut rt, "meeting-back");
        press_visible(&mut rt, &format!("meeting-{paused}"));
        rt.update(|s, _| s.finish_meeting_switch());
        settle_reading(&mut rt);
        assert_eq!(
            element(&rt, "meeting-notes-state-text").text.as_deref(),
            Some("Paused")
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn header_draw_uses_refreshed_phase_without_reading_parts() {
        if reading_test_in_parent("header_draw_uses_refreshed_phase_without_reading_parts") {
            return;
        }
        let id = header_fixture(18001, false, true, Some("routed"));
        let mut rt = reading_page(&id, 1320.0, None);
        let dir = core::state_dir().join("local/meeting-parts");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{id}.json"));
        let draw = |s: &State, paused: bool| {
            let m = s.current().unwrap();
            let scope = core::file_reads::Scope::begin();
            assert_eq!(notes_fact(s, m, theme::palette(false)).is_some(), paused);
            assert_eq!(scope.stats().reads, 0);
        };
        rt.update(|s, _| {
            for phase in [Some("Paused"), None, Some("Recording"), Some("Paused")] {
                let mut record = serde_json::json!({"id":id});
                if let Some(value) = phase {
                    record["phase"] = value.into();
                }
                std::fs::write(&path, record.to_string()).unwrap();
                s.refresh_transcript_status();
                draw(s, phase == Some("Paused"));
            }
            s.transcribe.status.as_mut().unwrap().0.push('1');
            draw(s, false);
            std::fs::remove_file(&path).unwrap();
            s.refresh_transcript_status();
            draw(s, false);
        });
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn ordinary_notes_failure_offers_details_and_retry() {
        if reading_test_in_parent("ordinary_notes_failure_offers_details_and_retry") {
            return;
        }
        let id = header_fixture(898, false, true, Some("routed"));
        let mut rt = reading_page(&id, 1320.0, None);
        rt.update(|s, _| {
            let job = serde_json::from_str(r#"{"state":"backend_error","exit":1}"#).unwrap();
            s.ai_notes.jobs.insert(id.clone(), job);
        });
        settle_reading(&mut rt);
        assert_eq!(
            element(&rt, "meeting-notes-state-text").text.as_deref(),
            Some("Notes failed")
        );
        let banner = text_under(&rt, "notes-state-banner");
        assert!(banner.iter().any(|text| text == "Summary failed"));
        element(&rt, "notes-error-details");
        element(&rt, "notes-state-retry");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn first_pending_submission_shows_preparing_notes() {
        if reading_test_in_parent("first_pending_submission_shows_preparing_notes") {
            return;
        }
        let id = header_fixture(899, false, false, None);
        let mut rt = reading_page(&id, 1320.0, None);
        rt.update(|s, _| {
            s.pending_notes_submissions
                .insert(id.clone(), (std::sync::Arc::new(()), 0));
        });
        settle_reading(&mut rt);
        assert_eq!(text_under(&rt, "notes-state-banner"), ["Preparing notes…"]);
        section_absent(&rt, "meeting-notes-state-text");
        section_absent(&rt, "meeting-empty-summary");
        isolated_process::acknowledge_pass();
    }

    const MAP_TASK: &str = "Send the maps so that volunteers can find the library";

    fn next_step_fixture(index: u64, topic: bool) -> String {
        let id = header_fixture(index, false, false, None);
        let mut summary = serde_json::json!({
            "title": "Library open house",
            "made_by": {"language_passes": "routed"},
            "context": ["Plan the open house."],
            "todo": [{"owner": "Sam", "task": MAP_TASK}],
        });
        if topic {
            summary["topics"] = serde_json::json!([{"title": "Welcome"}]);
        }
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            summary.to_string(),
        )
        .unwrap();
        std::fs::write(
            core::meetings_dir().join(&id).join("tasks.json"),
            serde_json::json!({"tasks":[{"i":0,"mine":true}]}).to_string(),
        )
        .unwrap();
        id
    }

    fn await_next_steps(s: &mut State) {
        while s.edit_busy || s.areas.refresh_pending {
            let event = s.events_rx.recv().expect("task fixture loaded");
            s.apply_event(event);
        }
    }

    #[test]
    fn refreshed_todo_only_summary_agrees_with_rail_before_and_after_areas() {
        if reading_test_in_parent(
            "refreshed_todo_only_summary_agrees_with_rail_before_and_after_areas",
        ) {
            return;
        }
        use crate::ui::{Event, refresh};

        let id = header_fixture(905, false, false, None);
        let write_summary = |task: &str| {
            let folder = core::meetings_dir().join(&id);
            let summary = serde_json::json!({
                "title": "Library open house",
                "todo": [{"task": "   "}, {"owner": "Sam", "task": task}],
            });
            std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
            std::fs::write(
                folder.join("tasks.json"),
                serde_json::json!({"tasks":[{"i":1,"mine":true}]}).to_string(),
            )
            .unwrap();
        };
        write_summary(MAP_TASK);
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&id], None);
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        rt.update(|s, _| await_next_steps(s));
        let replacement = "Book the room";
        write_summary(replacement);
        rt.update(|s, _| {
            let options = s.refresh_options();
            let data = refresh::Data::read(options);
            s.apply_event(Event::Refreshed(refresh::Result {
                transcript: None,
                generation: core::mutation_generation(),
                options,
                data: Some(Box::new(data)),
            }));
            assert!(s.areas.refresh_pending);
            assert_eq!(s.current().unwrap().summary.todo[1].text(), replacement);
        });
        for expected_cache in [MAP_TASK, replacement] {
            if expected_cache == replacement {
                assert!(
                    rt.state
                        .tasks
                        .items
                        .iter()
                        .any(|t| { t.meeting_id == id && t.index == 1 && t.task == MAP_TASK })
                );
                press_visible(&mut rt, "meeting-task-1");
                assert!(rt.state.tasks.panel.is_none());
                rt.update(|s, tx| {
                    await_next_steps(s);
                    assert_eq!(s.tasks.panel, Some(tasks::Panel::Task((id.clone(), 1))));
                    assert_eq!(s.tasks.edit_item.as_ref().unwrap().task, replacement);
                    assert!(s.close_panel());
                    s.select(&id, tx);
                });
            }
            settle_reading(&mut rt);
            assert_eq!(rt.state.selected.as_deref(), Some(id.as_str()));
            let cached = rt
                .state
                .tasks
                .all
                .iter()
                .find(|t| t.meeting_id == id && t.index == 1)
                .unwrap();
            assert_eq!(cached.task, expected_cache);
            section_absent(&rt, "meeting-next-step-0");
            section_absent(&rt, "meeting-task-0");
            assert_eq!(text_under(&rt, "meeting-next-step-1"), ["You", replacement]);
            assert_eq!(text_under(&rt, "meeting-task-1")[0], replacement);
            section_absent(&rt, "meeting-notes-state-text");
            section_absent(&rt, "meeting-empty-summary");
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn completed_next_step_switches_from_soft_circle_to_faint_done() {
        if reading_test_in_parent("completed_next_step_switches_from_soft_circle_to_faint_done") {
            return;
        }
        let id = next_step_fixture(900, false);
        let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
        state.selected = Some(id.clone());
        state.load_saved();
        await_next_steps(&mut state);
        let mut rt = Runtime::with_text(
            state,
            |s: &State, _| {
                let p = theme::palette(false);
                let doc = narrative(
                    s,
                    s.current().unwrap(),
                    p,
                    &sections::Visit::default(),
                    &mut Vec::new(),
                );
                col().items_start().child(doc).child(
                    row()
                        .child(icons::draw(&icons::CIRCLE, icons::ROW, p.soft).key("circle"))
                        .child(icons::draw(&icons::DONE, icons::ROW, p.faint).key("done")),
                )
            },
            (800.0, 600.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        let paint = |rt: &mut Runtime<State>, key: &str| {
            rt.paint_subtree_at_scale(key, 1.0)
                .unwrap()
                .instances
                .into_iter()
                .map(|instance| (instance.uv, instance.fill))
                .collect::<Vec<_>>()
        };
        let marker = "meeting-next-step-state-0";
        for (label, reference) in [("Open", "circle"), ("Done", "done")] {
            if label == "Done" {
                rt.update(|s, _| {
                    s.tasks
                        .checked
                        .entry(id.clone())
                        .or_default()
                        .insert(MAP_TASK.into());
                });
            }
            settle_reading(&mut rt);
            assert_eq!(element(&rt, marker).label.as_deref(), Some(label));
            let expected = paint(&mut rt, reference);
            assert!(!expected.is_empty());
            assert_eq!(paint(&mut rt, marker), expected);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn compact_task_title_matches_in_next_steps_and_rail() {
        if reading_test_in_parent("compact_task_title_matches_in_next_steps_and_rail") {
            return;
        }
        let id = next_step_fixture(901, false);
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&id], None);
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        for (full, title) in [(true, MAP_TASK), (false, "Send the maps")] {
            rt.update(|s, _| s.tasks.show_full_titles = full);
            settle_reading(&mut rt);
            assert_eq!(text_under(&rt, "meeting-next-step-0"), ["You", title]);
            assert_eq!(text_under(&rt, "meeting-task-0")[0], title);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn counted_next_steps_is_the_third_phone_section() {
        if reading_test_in_parent("counted_next_steps_is_the_third_phone_section") {
            return;
        }
        for (index, topic) in [(903, false), (904, true)] {
            let id = next_step_fixture(index, topic);
            let mut rt = reading_page(&id, 390.0, None);
            rt.update(|s, _| await_next_steps(s));
            settle_reading(&mut rt);
            assert_eq!(element(&rt, "next-steps-count").text.as_deref(), Some("1"));
            if !topic {
                section_absent(&rt, "meeting-sections");
                continue;
            }
            section_focus(&mut rt, "meeting-sections");
            section_key(&mut rt, Key::Enter);
            for (key, label) in [
                ("sec-context", "Context"),
                ("topic-1", "Welcome"),
                ("sec-next-steps", "Next steps"),
            ] {
                let item = element(&rt, &format!("section-item-{key}"));
                assert_eq!(item.label.as_deref(), Some(label));
            }
        }
        isolated_process::acknowledge_pass();
    }

    fn section_fixture() -> serde_json::Value {
        serde_json::json!({
            "title": "Library open house",
            "made_by": {"language_passes": "routed"},
            "context": ["Plan the library open house and check what each group will bring. ".repeat(125)],
            "topics": [
                {"title": "Workshop"},
                {"title": "Workshop", "points": vec![serde_json::json!({"text":"Bring a map."}); 35]},
            ],
        })
    }

    fn section_key(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    fn section_focus(rt: &mut Runtime<State>, key: &str) {
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        assert!(element(rt, key).focused);
    }

    fn section_absent(rt: &Runtime<State>, key: &str) {
        assert!(rt.find(key).is_none(), "{key}");
    }

    fn section_landed(rt: &Runtime<State>, key: &str) {
        let y = element(rt, key).rect[1];
        let top = element(rt, "meeting-scroll").rect[1];
        assert!((y - top - 12.0).abs() < 2.0, "{key}");
    }

    #[test]
    fn section_controls_follow_rendered_headings_and_restore_focus() {
        const THREE: &str = "1800000000144-999";
        const TWO: &str = "1800000000145-999";
        if reading_test_in_parent("section_controls_follow_rendered_headings_and_restore_focus") {
            return;
        }
        for id in [THREE, TWO] {
            let folder = core::meetings_dir().join(id);
            std::fs::create_dir_all(&folder).unwrap();
            let mut summary = section_fixture();
            if id == TWO {
                summary["topics"].as_array_mut().unwrap().pop();
            }
            std::fs::write(folder.join("english-summary.json"), summary.to_string()).unwrap();
            std::fs::write(folder.join("notes.md"), "Bring paper maps.").unwrap();
        }
        for width in [390.0, 1334.0] {
            let mut rt = reading_page(THREE, width, None);
            assert_isolated_catalog(&rt, &[THREE, TWO]);
            let desktop = width == 1334.0;
            let variant = if desktop { "mark" } else { "item" };
            let context = format!("section-{variant}-sec-context");
            let first = format!("section-{variant}-topic-1");
            let last = format!("section-{variant}-topic-2");
            if desktop {
                section_absent(&rt, "meeting-sections");
                section_focus(&mut rt, &context);
            } else {
                section_absent(&rt, "meeting-status");
                section_absent(&rt, "meeting-people");
                section_absent(&rt, &format!("meeting-project-{THREE}"));
                section_focus(&mut rt, "meeting-sections");
                section_key(&mut rt, Key::Enter);
                assert!(element(&rt, &context).focused);
                section_key(&mut rt, Key::Escape);
                section_absent(&rt, &context);
                assert!(element(&rt, "meeting-sections").focused);
                section_key(&mut rt, Key::Enter);
            }
            for key in [&first, &last] {
                assert_eq!(element(&rt, key).label.as_deref(), Some("Workshop"));
            }
            section_key(&mut rt, Key::Down);
            let (choice, heading) = if desktop {
                section_key(&mut rt, Key::Down);
                (last, "topic-2")
            } else {
                (first, "topic-1")
            };
            assert!(element(&rt, &choice).focused);
            section_key(&mut rt, Key::Enter);
            section_landed(&rt, heading);
            if desktop {
                assert!(element(&rt, &choice).focused);
            } else {
                section_absent(&rt, &choice);
                assert!(element(&rt, "meeting-sections").focused);
            }

            section_focus(&mut rt, "segment0");
            section_key(&mut rt, Key::Right);
            element(&rt, "sec-your-notes");
            section_absent(&rt, &context);
            section_absent(&rt, "meeting-sections");
            rt.update(|s, _| s.set_meeting_tab(Tab::Summary));
            rt.frame(0.0);
            if !desktop {
                section_focus(&mut rt, "meeting-sections");
                section_key(&mut rt, Key::Enter);
                assert!(element(&rt, &context).focused);
            }
            rt.update(|s, tx| s.select(TWO, tx));
            rt.frame(0.0);
            element(&rt, "topic-1");
            section_absent(&rt, &context);
            section_absent(&rt, "meeting-sections");
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn finished_summary_replaces_the_open_draft_index() {
        const ID: &str = "1800000000146-999";
        if reading_test_in_parent("finished_summary_replaces_the_open_draft_index") {
            return;
        }
        let folder = core::meetings_dir().join(ID);
        let drafts = core::state_dir().join("local/draft-summaries");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&drafts).unwrap();
        std::fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
        std::fs::write(
            drafts.join(format!("{ID}.json")),
            section_fixture().to_string(),
        )
        .unwrap();
        let key = "section-item-topic-1";
        let mut rt = reading_page(ID, 390.0, None);
        assert_isolated_catalog(&rt, &[ID]);
        section_focus(&mut rt, "meeting-sections");
        section_key(&mut rt, Key::Enter);
        assert_eq!(element(&rt, key).label.as_deref(), Some("Workshop"));

        let mut published = section_fixture();
        published["topics"][0]["title"] = "Reading schedule".into();
        std::fs::write(folder.join("english-summary.json"), published.to_string()).unwrap();
        rt.update(|s, _| {
            let options = s.refresh_options();
            let data = Box::new(crate::ui::refresh::Data::read(options));
            s.apply_event(crate::ui::Event::Refreshed(crate::ui::refresh::Result {
                transcript: None,
                generation: core::mutation_generation(),
                options,
                data: Some(data),
            }));
        });
        rt.frame(0.0);
        section_absent(&rt, "draft-summary-notice");
        section_absent(&rt, key);
        section_focus(&mut rt, "meeting-sections");
        section_key(&mut rt, Key::Enter);
        assert_eq!(element(&rt, key).label.as_deref(), Some("Reading schedule"));
        section_key(&mut rt, Key::Down);
        section_key(&mut rt, Key::Enter);
        section_landed(&rt, "topic-1");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn opening_go_to_time_leaves_transcript_room_on_a_short_phone() {
        if reading_test_in_parent("opening_go_to_time_leaves_transcript_room_on_a_short_phone") {
            return;
        }
        const ID: &str = "1800000000144-998";
        let folder = core::meetings_dir().join(ID);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("english-summary.json"), b"{}").unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Ready?\n[00:00:27.000] Tom (English): Start the review.\n",
        )
        .unwrap();
        let mut rt = reading_page(ID, 360.0, None);
        assert_isolated_catalog(&rt, &[ID]);
        rt.update(|s, _| s.toggle_transcript());
        rt.settle_all();
        rt.frame(0.0);
        press_visible(&mut rt, &format!("more-meeting-{ID}-button"));
        let [x, y, w, h] = element(&rt, "transcript-time-toggle").rect;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        rt.settle_all();
        rt.frame(0.0);

        let is_jump =
            |e: rune::ElementInfo| e.focusable && e.label.as_deref() == Some("Go to a time");
        assert!(rt.elements().into_iter().any(is_jump));
        let scroll = element(&rt, "transcript-scroll").rect;
        assert!(scroll[3] >= 56.0, "Transcript viewport: {scroll:?}");
        section_absent(&rt, "transcript-copy");
        let dock = element(&rt, "meeting-bottom-bar").rect;
        assert!(scroll[1] + scroll[3] <= dock[1]);
        isolated_process::acknowledge_pass();
    }

    fn reading_test_in_parent(name: &str) -> bool {
        // State::new scans the whole catalog. A sibling fixture being written can add a banner.
        let name = format!("ui::meeting::reading::tests::{name}");
        if isolated_process::run("SIDENOTE_READING_TEST", &name, |_| {}) {
            return true;
        }
        crate::test_paths::isolate();
        false
    }

    fn assert_isolated_catalog(rt: &Runtime<State>, ids: &[&str]) {
        let errors = &rt.state.scan_errors;
        assert!(errors.is_empty(), "Unexpected catalog errors: {errors:?}");
        let mut actual: Vec<_> = rt.state.meetings.iter().map(|m| m.id.as_str()).collect();
        let mut expected = ids.to_vec();
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }

    fn press_visible(rt: &mut Runtime<State>, key: &str) {
        let [x, y, w, h] = element(rt, key).visible;
        assert!(w > 0.0 && h > 0.0, "{key} must be visible");
        rt.pointer_move(x + w / 2.0, y + h / 2.0);
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle_reading(rt);
    }

    /// The notes request runs on a worker thread, so settling the page does not wait for it.
    fn finish_notes_request(rt: &mut Runtime<State>) {
        rt.update(|s, _| {
            while s.ai_notes.pending.is_some() {
                let event = s.events_rx.recv().expect("notes request completed");
                s.apply_event(event);
            }
        });
        settle_reading(rt);
    }

    fn settle_reading(rt: &mut Runtime<State>) {
        rt.settle_all();
        rt.frame(0.0);
        for _ in 0..200 {
            if !rt.elements().iter().any(|e| e.exiting) {
                break;
            }
            rt.frame(0.05);
        }
        rt.settle_all();
        rt.frame(0.0);
    }

    fn citation_on_reading_page(name: &str, size: (f32, f32), from_ask: bool, with_thread: bool) {
        use std::fmt::Write;

        if reading_test_in_parent(name) {
            return;
        }
        let (width, height) = size;
        let id = "1800000000147-1".to_owned();
        let folder = core::meetings_dir().join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Workshop","topics":[{"title":"Venue","points":[{"type":"decided","text":"Book the hall.","at":["00:27"]}]}]}"#,
        )
        .unwrap();
        let mut transcript = String::new();
        for second in 0..55 {
            let words = if second == 27 {
                "Book the hall."
            } else {
                "Discuss the workshop."
            };
            writeln!(
                transcript,
                "[00:00:{second:02}.000] Maya (English): {words}"
            )
            .unwrap();
        }
        std::fs::write(folder.join("english-transcript.md"), transcript).unwrap();
        let routed = core::state_dir().join("local/transcripts").join(&id);
        std::fs::create_dir_all(&routed).unwrap();
        std::fs::write(
            routed.join("transcript.segments.v1.json"),
            serde_json::json!({
                "schema": "transcript.segments.v1",
                "experimental": false,
                "input_checksum": "",
                "segments": [{
                    "start": 27.0, "end": 28.0, "route": "en", "lang": "en",
                    "text_original": "Book the hall.", "english_reading": "Book the hall.",
                    "provider": "fixture", "model": "fixture", "status": "ok",
                    "sources": [], "translate": false,
                }],
                "english_reading": "Book the hall.",
                "wall_seconds": 0,
                "warnings": [],
            })
            .to_string(),
        )
        .unwrap();

        let meeting_thread = core::Saved {
            messages: (0..12)
                .map(|i| core::Message {
                    role: "assistant".into(),
                    text: format!("Workshop answer {i}."),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let store = if from_ask {
            core::StateStore::new(routed.join("ask"))
        } else {
            core::StateStore::default()
        };
        if with_thread {
            store.save(&id, &meeting_thread).unwrap();
        }
        let mut rt = reading_page_at((!from_ask).then_some(id.as_str()), size, None);
        assert_isolated_catalog(&rt, &[&id]);
        let thread_offset = |rt: &Runtime<State>| element(rt, "msg-0").scrolled[1];
        let offset_before = (with_thread && !from_ask).then(|| {
            rt.update(|_, tx| tx.scroll_to_y("thread-scroll", 80.0));
            rt.settle_all();
            rt.frame(0.0);
            let offset = thread_offset(&rt);
            assert!(offset > 0.0, "Meeting Ask thread must overflow");
            offset
        });
        if from_ask {
            rt.update(|s, _| {
                s.store = store;
                s.saved.messages.push(core::Message {
                    role: "assistant".into(),
                    text: format!("[[{id}@00:27]]"),
                    ..Default::default()
                });
                s.store.save(core::ALL_KEY, &s.saved).unwrap();
            });
            rt.settle_all();
            rt.frame(0.0);
            press_visible(&mut rt, &format!("cite:{id}@00:27"));
            rt.update(|s, tx| {
                s.pending_scroll = None;
                s.finish_meeting_switch();
                crate::ui::poll(s, 0.0, tx);
            });
            rt.settle_all();
            rt.frame(0.0);
        } else {
            section_focus(&mut rt, "meeting-source-pt-0-0");
            section_key(&mut rt, Key::Text(" ".into()));
        }

        assert_eq!(rt.state.meeting_tab, Tab::Transcript);
        assert!(!rt.state.meeting_ui.time_open);
        assert_eq!(rt.state.highlight, Some(27));
        section_absent(&rt, "transcript-ask-hint");
        let language = element(&rt, "transcript-language-view");
        assert_eq!(language.visible, language.rect);
        section_absent(&rt, "transcript-time-toggle");
        let menu = element(&rt, &format!("more-meeting-{id}-button"));
        assert_eq!(menu.visible, menu.rect);
        assert!(menu.rect[1] + menu.rect[3] <= language.rect[1]);
        let scroll = element(&rt, "transcript-scroll").rect;
        assert!(scroll[3] >= 56.0, "Transcript viewport: {scroll:?}");
        let words = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.key.as_deref() == Some("transcript-words")
                    && e.text.as_deref() == Some("Book the hall.")
            })
            .expect("cited transcript text");
        assert_eq!(words.visible, words.rect, "Cited text: {words:?}");
        let assert_ask_below_transcript = |rt: &Runtime<State>, key: &str| {
            let [x, y, w, h] = element(rt, "meeting-transcript-surface").rect;
            let control = element(rt, key);
            let [left, top, width_used, height_used] = control.rect;
            assert!(
                top >= y + h
                    && top + height_used <= height
                    && left >= 0.0
                    && left + width_used <= width,
                "{key} at {:?} must fit below the surface at {:?} in {size:?}",
                control.rect,
                [x, y, w, h]
            );
            assert_eq!(control.visible, control.rect, "{key} is clipped");
        };
        assert_ask_below_transcript(&rt, "ask-pill");
        press_visible(&mut rt, "ask-input");
        rt.update(|s, tx| s.ask_open = ask::focus_open(s, tx));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.ask_open && rt.find("ask-chip-row").is_none());
        assert_ask_below_transcript(&rt, "ask-pill");

        let [x, y, w, h] = element(&rt, "meeting-transcript-surface").rect;
        for key in ["transcript-toolbar", "back-to-summary"] {
            let control = element(&rt, key);
            let [left, top, width, height] = control.rect;
            assert!(
                left >= x && top >= y && left + width <= x + w && top + height <= y + h,
                "{key} is outside the transcript surface"
            );
            assert_eq!(control.visible, control.rect, "{key} is clipped");
        }
        let header_visible = |rt: &Runtime<State>| {
            rt.elements().iter().any(|e| {
                e.key.as_deref() == Some("meeting-header") && e.opacity > 0.0 && e.visible[3] > 0.0
            })
        };
        assert!(header_visible(&rt));
        assert!(
            rt.elements().iter().all(|element| {
                element.key.as_deref() != Some("meeting-scroll") || element.inert
            })
        );
        section_absent(&rt, "sec-context");
        if with_thread {
            let visible = element(&rt, "ask-thread").opacity > 0.0;
            if visible {
                let transcript = element(&rt, "meeting-transcript-surface").rect;
                let minimum = element(&rt, "transcript-header").rect[3]
                    + element(&rt, "transcript-intro").rect[3]
                    + 56.0;
                assert!(
                    transcript[3] >= minimum,
                    "size={size:?}: visible thread squeezed transcript to {} (< {minimum})",
                    transcript[3]
                );
            } else {
                assert_eq!(
                    height, 480.0,
                    "size={size:?}: tall window must keep the expanded thread visible"
                );
            }
        }
        let hide = with_thread && width == 1334.0 && height == 480.0;
        press_visible(&mut rt, if hide { "segment0" } else { "back-to-summary" });
        assert_ne!(rt.state.meeting_tab, Tab::Transcript);
        if from_ask && !hide {
            assert!(rt.state.selected.is_none());
            rt.update(|s, _| s.finish_meeting_switch());
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find(&format!("cite:{id}@00:27")).is_some());
            rt.update(|s, tx| {
                s.select(&id, tx);
                s.finish_meeting_switch();
            });
            rt.settle_all();
            rt.frame(0.0);
        }
        assert!(header_visible(&rt));
        if with_thread {
            let thread = element(&rt, "thread-scroll");
            assert!(thread.visible[3] >= 96.0, "Restored thread: {thread:?}");
            assert!(
                rt.elements().into_iter().any(|e| {
                    e.text.as_deref() == Some("Workshop answer 4.") && e.visible[3] > 0.0
                }),
                "Missing restored thread text"
            );
            if let Some(before) = offset_before {
                assert_eq!(thread_offset(&rt), before, "Restored thread offset");
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn summary_source_keeps_transcript_room_on_short_phone() {
        citation_on_reading_page(
            "summary_source_keeps_transcript_room_on_short_phone",
            (360.0, 480.0),
            false,
            false,
        );
    }

    #[test]
    fn summary_source_keeps_transcript_room_on_short_desktop() {
        citation_on_reading_page(
            "summary_source_keeps_transcript_room_on_short_desktop",
            (1334.0, 480.0),
            false,
            false,
        );
    }

    #[test]
    fn ask_citation_keeps_transcript_room_on_short_phone() {
        citation_on_reading_page(
            "ask_citation_keeps_transcript_room_on_short_phone",
            (360.0, 480.0),
            true,
            false,
        );
    }

    #[test]
    fn ask_citation_keeps_transcript_room_on_short_desktop() {
        citation_on_reading_page(
            "ask_citation_keeps_transcript_room_on_short_desktop",
            (1334.0, 480.0),
            true,
            false,
        );
    }

    #[test]
    fn expanded_thread_yields_to_summary_source_on_short_phone() {
        citation_on_reading_page(
            "expanded_thread_yields_to_summary_source_on_short_phone",
            (360.0, 480.0),
            false,
            true,
        );
    }

    #[test]
    fn expanded_thread_yields_to_summary_source_on_short_desktop() {
        citation_on_reading_page(
            "expanded_thread_yields_to_summary_source_on_short_desktop",
            (1334.0, 480.0),
            false,
            true,
        );
    }

    #[test]
    fn expanded_thread_yields_to_ask_citation_on_short_phone() {
        citation_on_reading_page(
            "expanded_thread_yields_to_ask_citation_on_short_phone",
            (360.0, 480.0),
            true,
            true,
        );
    }

    #[test]
    fn expanded_thread_yields_to_ask_citation_on_short_desktop() {
        citation_on_reading_page(
            "expanded_thread_yields_to_ask_citation_on_short_desktop",
            (1334.0, 480.0),
            true,
            true,
        );
    }

    #[test]
    fn tall_reading_page_keeps_header_alongside_transcript() {
        citation_on_reading_page(
            "tall_reading_page_keeps_header_alongside_transcript",
            (1334.0, 900.0),
            false,
            true,
        );
    }

    #[test]
    fn saved_recording_bar_shares_the_note_column() {
        if reading_test_in_parent("saved_recording_bar_shares_the_note_column") {
            return;
        }
        let id = header_fixture(99, false, true, Some("routed"));
        for scene in ["recording", "paused"] {
            let mut rt = reading_page(&id, 1320.0, None);
            rt.update(|s, _| {
                live::parts_scene(s, scene);
                s.live_open = false;
                s.meeting_ui.side_panel_open = false;
            });
            settle_reading(&mut rt);
            let main = element(&rt, "meeting-main").rect;
            let ask = element(&rt, "ask-pill").rect;
            let capsule = element(&rt, "recording-logo-pill").rect;
            assert_eq!((ask[0], ask[2]), (main[0], main[2]));
            assert_eq!((ask[2], ask[3]), (640.0, 48.0));
            assert!(capsule[0] >= ask[0] && capsule[0] + capsule[2] <= ask[0] + ask[2]);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn paused_meeting_transcript_controls_fit_a_narrow_sheet() {
        if reading_test_in_parent("paused_meeting_transcript_controls_fit_a_narrow_sheet") {
            return;
        }
        const ID: &str = "1800000000143-998";
        let folder = core::meetings_dir().join(ID);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Paused launch review","context":["Check the launch date."]}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:06.000] Maya (English): Check the launch date.
",
        )
        .unwrap();

        for width in [360.0, 390.0] {
            let mut live = live::Live::scene(live::Phase::Paused, None);
            live.session = Some(meeting_parts::Meeting {
                id: ID.into(),
                phase: meeting_parts::Phase::Paused,
                parts: vec![meeting_parts::Part {
                    id: ID.into(),
                    started_ms: 1_800_000_000_143,
                    duration_ms: 60_000,
                }],
                ..Default::default()
            });
            let mut rt = reading_page(ID, width, Some(live));
            assert_isolated_catalog(&rt, &[ID]);
            rt.update(|s, _| s.toggle_transcript());
            rt.settle_all();
            rt.frame(0.0);

            let [left, top, w, h] = element(&rt, "meeting-transcript-surface").rect;
            let pill = element(&rt, "ask-pill").rect;
            assert_eq!((left, w), (pill[0], pill[2]));
            assert!(top + h <= pill[1]);
            let [x, y, button_w, button_h] = element(&rt, "meeting-resume").rect;
            assert!(
                x >= left && x + button_w <= left + w,
                "meeting-resume at {width}"
            );
            assert!(
                y >= pill[1] && y + button_h <= pill[1] + pill[3],
                "meeting-resume at {width}"
            );
            let [x, y, button_w, button_h] = element(&rt, "meeting-generate").rect;
            assert!(
                x >= left && x + button_w <= left + w,
                "meeting-generate at {width}"
            );
            assert!(
                y + button_h <= pill[1],
                "meeting-generate floats above the bar at {width}"
            );
            let notes = element(&rt, "segment0");
            let [_, y, _, h] = notes.rect;
            assert_eq!(notes.visible, notes.rect);
            assert!(
                y + h <= top,
                "Summary tab overlaps the transcript at {width}"
            );
            rt.update(|s, _| {
                let session = &mut s.live.as_mut().unwrap().session;
                session.as_mut().unwrap().phase = meeting_parts::Phase::Ended;
            });
            rt.frame(0.0);
            section_absent(&rt, "meeting-resume");
            let generate = element(&rt, "meeting-generate").rect;
            assert!(generate[0] >= left && generate[0] + generate[2] <= left + w);
            assert!(generate[1] + generate[3] <= pill[1]);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn partial_summary_shows_while_running_and_replaces_with_checked_summary() {
        if reading_test_in_parent(
            "partial_summary_shows_while_running_and_replaces_with_checked_summary",
        ) {
            return;
        }
        let id = header_fixture(210, false, false, None);
        let mut rt = reading_page(&id, 1320.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        let draft_text = core::notes::partial::Text {
            title: "Lantern workshop prep".into(),
            context: vec!["The paper rolls arrived early.".into()],
            topics: vec![core::notes::partial::Topic {
                title: "Supplies".into(),
                points: vec![
                    core::notes::partial::Point {
                        kind: "decided".into(),
                        text: "Use cedar frames for the first batch.".into(),
                    },
                    core::notes::partial::Point {
                        kind: "fact".into(),
                        text: "Glue dries in twenty minutes.".into(),
                    },
                ],
            }],
        };
        rt.update(|s, _| {
            s.ai_notes.jobs.insert(
                id.clone(),
                crate::ui::notes_status::Job {
                    state: core::notes::JobState::Running,
                    ..crate::ui::notes_status::Job::queued()
                },
            );
            s.meeting_ui
                .partial
                .set_scene(id.clone(), draft_text.clone());
        });
        rt.settle_all();
        rt.frame(0.0);

        assert_eq!(
            element(&rt, "meeting-writing-notes").text.as_deref(),
            Some("Writing notes")
        );
        assert_eq!(
            element(&rt, "partial-summary-notice").text.as_deref(),
            Some(super::partial::UNFINISHED_NOTICE)
        );
        assert_eq!(
            element(&rt, "partial-summary-title").text.as_deref(),
            Some("Lantern workshop prep")
        );
        assert_eq!(
            element(&rt, "partial-ctx-0").text.as_deref(),
            Some("The paper rolls arrived early.")
        );
        assert_eq!(
            element(&rt, "partial-point-text-partial-pt-0-0")
                .text
                .as_deref(),
            Some("Use cedar frames for the first batch.")
        );
        assert_eq!(
            element(&rt, "partial-point-text-partial-pt-0-0").rect[0]
                - element(&rt, "partial-point-partial-pt-0-0").rect[0],
            super::SUMMARY_INDENT
        );
        section_absent(&rt, "meeting-next-steps");
        section_absent(&rt, "meeting-tasks-column");
        assert!(
            rt.elements().iter().all(|el| el
                .key
                .as_deref()
                .is_none_or(|k| !k.starts_with("meeting-source-"))),
            "partial summary must not render source links"
        );
        let meeting = rt.state.meetings.iter().find(|m| m.id == id).unwrap();
        assert!(!meeting.has_summary());
        assert!(meeting.summary.topics.is_empty());
        assert!(rt.state.tasks.all.iter().all(|t| t.meeting_id != id));
        let exported = core::export::notes_markdown(meeting);
        assert!(!exported.contains("Lantern workshop prep"));
        assert!(!exported.contains("cedar frames"));

        let checked_raw = serde_json::json!({
            "title": "Lantern workshop plan",
            "context": ["Checked context after review."],
            "topics": [{
                "title": "Final schedule",
                "points": [{"type": "decided", "text": "Open doors at ten."}]
            }]
        })
        .to_string();
        let checked_summary: core::Summary = serde_json::from_str(&checked_raw).unwrap();
        rt.update(|s, _| {
            s.ai_notes.jobs.insert(
                id.clone(),
                crate::ui::notes_status::Job {
                    state: core::notes::JobState::Done {
                        fallback: false,
                        tasks_failed: false,
                    },
                    ..crate::ui::notes_status::Job::queued()
                },
            );
            let meeting = s.meetings.iter_mut().find(|m| m.id == id).unwrap();
            meeting.title = checked_summary.title.clone();
            meeting.summary = checked_summary.clone();
            meeting.summary_raw = checked_raw.clone();
        });
        rt.settle_all();
        rt.frame(0.0);

        section_absent(&rt, "partial-summary-notice");
        section_absent(&rt, "partial-summary-title");
        section_absent(&rt, "partial-point-partial-pt-0-0");
        assert_eq!(
            element(&rt, "ctx-0").text.as_deref(),
            Some("Checked context after review.")
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn partial_summary_disappears_on_failure_and_keeps_earlier_saved_summary() {
        if reading_test_in_parent(
            "partial_summary_disappears_on_failure_and_keeps_earlier_saved_summary",
        ) {
            return;
        }
        let id = header_fixture(211, false, true, None);
        let mut rt = reading_page(&id, 1320.0, None);
        assert_isolated_catalog(&rt, &[&id]);
        let original_context = rt
            .state
            .meetings
            .iter()
            .find(|m| m.id == id)
            .unwrap()
            .summary
            .context
            .clone();
        rt.update(|s, _| {
            s.ai_notes.jobs.insert(
                id.clone(),
                crate::ui::notes_status::Job {
                    state: core::notes::JobState::Running,
                    ..crate::ui::notes_status::Job::queued()
                },
            );
            s.meeting_ui.partial.set_scene(
                id.clone(),
                core::notes::partial::Text {
                    title: "Temporary rewrite".into(),
                    context: vec!["Unfinished rerun line.".into()],
                    topics: Vec::new(),
                },
            );
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            element(&rt, "partial-ctx-0").text.as_deref(),
            Some("Unfinished rerun line.")
        );

        rt.update(|s, _| {
            s.ai_notes.jobs.insert(
                id.clone(),
                crate::ui::notes_status::Job {
                    state: core::notes::JobState::BackendError {
                        next_try_ms: None,
                        exit: Some(1),
                    },
                    ..crate::ui::notes_status::Job::queued()
                },
            );
        });
        rt.settle_all();
        rt.frame(0.0);

        section_absent(&rt, "partial-summary-notice");
        section_absent(&rt, "partial-ctx-0");
        let meeting = rt.state.meetings.iter().find(|m| m.id == id).unwrap();
        assert_eq!(meeting.summary.context, original_context);
        assert!(element(&rt, "ctx-0").text.is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn partial_summary_probe_skips_unchanged_reads_and_clears_on_cancel_and_crash() {
        let dir = std::env::temp_dir().join(format!(
            "sidenote-partial-probe-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let partial_dir = dir.join("local/notes-partial");
        std::fs::create_dir_all(&partial_dir).unwrap();
        let id = "1800000000212-1";
        let path = partial_dir.join(format!("{id}.json"));

        let mut probe = super::partial::Probe::<u64>::new(dir.clone(), id.into());
        for _ in 0..5 {
            assert_eq!(probe.step_with(|| Ok((None, None)), |_| true), None);
        }
        assert_eq!(probe.reads(), 0);

        let first = core::notes::partial::Text {
            title: "Bridge review".into(),
            context: vec!["Load checks started.".into()],
            topics: Vec::new(),
        };
        std::fs::write(&path, br#"{"step":1}"#).unwrap();
        assert_eq!(probe.step_with(|| Err(()), |_| true), None);
        assert_eq!(probe.reads(), 1);
        assert_eq!(
            probe.step_with(|| Ok((Some(first.clone()), Some(7))), |_| true),
            Some(Some(first.clone()))
        );
        assert_eq!(probe.reads(), 2);

        for _ in 0..5 {
            assert_eq!(
                probe.step_with(|| panic!("must not re-read unchanged file"), |a| *a == 7),
                None
            );
        }
        assert_eq!(probe.reads(), 2);

        std::fs::write(&path, br#"{"step":1,"pad":"longer"}"#).unwrap();
        assert_eq!(
            probe.step_with(|| Ok((Some(first.clone()), Some(7))), |_| true),
            None
        );
        assert_eq!(probe.reads(), 3);

        let second = core::notes::partial::Text {
            title: "Bridge review".into(),
            context: vec!["Load checks started.".into(), "Deck bolts verified.".into()],
            topics: Vec::new(),
        };
        std::fs::write(&path, br#"{"step":2,"pad":"longer-still"}"#).unwrap();
        assert_eq!(
            probe.step_with(|| Ok((Some(second.clone()), Some(7))), |_| true),
            Some(Some(second.clone()))
        );
        assert_eq!(probe.reads(), 4);

        assert_eq!(
            probe.step_with(|| panic!("cancel must clear without re-reading"), |_| false),
            Some(None)
        );
        assert_eq!(probe.reads(), 4);

        let mut real_probe = super::partial::Probe::new(dir.clone(), id.into());
        assert_eq!(real_probe.step(), None);
        assert_eq!(real_probe.reads(), 1);

        let mut preview = super::partial::Preview::default();
        assert!(!preview.sync(None, &dir, None));
        assert!(preview.watching_id().is_none());
        assert!(preview.apply(id.into(), 0, Some(first.clone())));
        assert!(!preview.apply(id.into(), 0, Some(first.clone())));
        assert!(!preview.apply(id.into(), 99, Some(second)));
        assert!(preview.sync(None, &dir, None));
        assert!(preview.watching_id().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_line_shows_only_date_and_project_and_keeps_running_failed_and_short_states() {
        if reading_test_in_parent(
            "title_line_shows_only_date_and_project_and_keeps_running_failed_and_short_states",
        ) {
            return;
        }
        let ready = header_fixture(981, false, true, Some("routed"));
        let short_id = header_fixture(982, false, false, None);
        let store = core::settle::Store::new(core::state_dir(), core::meetings_dir());
        store
            .publish_projects(
                &ready,
                "Library open house",
                &serde_json::json!({
                    "meeting_project": "Very long pilot rollout planning workspace name that must truncate on one line",
                    "tasks": [],
                }),
            )
            .unwrap();

        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&ready, &short_id], None);
        rt.update(|s, _| {
            s.config.features.projects = true;
            s.refresh_areas();
            while s.areas.refresh_pending {
                let event = s.events_rx.recv().expect("task fixture worker completion");
                s.apply_event(event);
            }
        });
        settle_reading(&mut rt);
        press_visible(&mut rt, &format!("meeting-{ready}"));
        element(&rt, "meeting-date");
        section_absent(&rt, "meeting-duration");
        section_absent(&rt, "meeting-people");
        section_absent(&rt, "meeting-notes-state-text");
        let project_key = format!("meeting-project-{ready}");
        element(&rt, &project_key);
        let full_size = element(&rt, "meeting-project-suggestion").rect;

        rt.set_viewport((360.0, 600.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let pane = element(&rt, "meeting-pane").rect;
        let chip = element(&rt, &project_key).rect;
        assert!(chip[0] + chip[2] <= pane[0] + pane[2]);
        assert_eq!(chip[3], 20.0);

        assert_eq!(chip[1], element(&rt, "meeting-date").rect[1]);
        let suggestion = element(&rt, "meeting-project-suggestion");
        assert_eq!(suggestion.text.as_deref(), Some("Suggested"));
        let bounds = suggestion.rect;
        assert_eq!(bounds[2..], full_size[2..]);
        for axis in [0, 1] {
            assert!(bounds[axis] >= chip[axis]);
            assert!(bounds[axis] + bounds[axis + 2] <= chip[axis] + chip[axis + 2]);
        }
        for assigned in [true, false] {
            if !assigned {
                rt.update(|s, _| {
                    s.areas.meeting_projects.get_mut(&ready).unwrap().name = None;
                });
                settle_reading(&mut rt);
                assert_eq!(
                    element(&rt, &project_key).label.as_deref(),
                    Some("Add this meeting to a project")
                );
            }
            for keyboard in [false, true] {
                if keyboard {
                    section_focus(&mut rt, &project_key);
                    section_key(&mut rt, Key::Enter);
                } else {
                    press_visible(&mut rt, &project_key);
                }
                assert_eq!(rt.state.project_menu.as_deref(), Some(ready.as_str()));
                section_key(&mut rt, Key::Escape);
                assert!(rt.state.project_menu.is_none());
            }
        }

        section_absent(&rt, "meeting-project-suggestion");
        rt.update(|s, _| {
            let project = s.areas.meeting_projects.get_mut(&ready).unwrap();
            project.name = Some("Northwind".into());
            project.confirmed = true;
        });
        settle_reading(&mut rt);
        element(&rt, &project_key);
        section_absent(&rt, "meeting-project-suggestion");

        rt.update(|s, _| s.config.features.projects = false);
        settle_reading(&mut rt);
        element(&rt, "meeting-date");
        section_absent(&rt, &project_key);

        rt.update(|s, _| {
            let job = serde_json::from_str(r#"{"state":"running"}"#).unwrap();
            s.ai_notes.jobs.insert(ready.clone(), job);
        });
        settle_reading(&mut rt);
        section_absent(&rt, "meeting-notes-state-text");
        assert_one_header_status(&rt, "Writing notes");

        rt.update(|s, _| {
            let job = serde_json::from_str(r#"{"state":"backend_error","exit":1}"#).unwrap();
            s.ai_notes.jobs.insert(ready.clone(), job);
        });
        settle_reading(&mut rt);
        assert_eq!(
            element(&rt, "meeting-notes-state-text").text.as_deref(),
            Some("Notes failed")
        );
        element(&rt, "notes-state-retry");
        element(&rt, "notes-error-details");

        rt.update(|s, _| {
            s.ai_notes.jobs.remove(&ready);
            s.meeting_ui.custom = false;
        });
        press_visible(&mut rt, &format!("more-meeting-{ready}-button"));
        assert!(
            text_under(&rt, "meeting-menu-summary-template")
                .iter()
                .any(|t| t == "Standard")
        );
        press_visible(&mut rt, "meeting-menu-summary-template");
        assert!(rt.state.hex_open);
        assert_eq!(rt.state.hex.section, crate::ui::hex::Section::PromptLibrary);

        let guard_dir = core::state_dir().join("local/recording-guard");
        std::fs::create_dir_all(&guard_dir).unwrap();
        std::fs::write(
            guard_dir.join(format!("{short_id}.json")),
            r#"{"short":true,"detected_at":null,"kept":false}"#,
        )
        .unwrap();
        rt.update(|s, tx| {
            s.hex_open = false;
            s.select(&short_id, tx);
        });
        settle_reading(&mut rt);
        section_absent(&rt, "meeting-notes-state-text");
        assert!(
            text_under(&rt, "notes-state-banner")
                .iter()
                .any(|t| t == "Too short for notes")
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn summary_template_label_respects_per_meeting_override() {
        if reading_test_in_parent("summary_template_label_respects_per_meeting_override") {
            return;
        }
        let overridden = header_fixture(985, false, true, Some("routed"));
        let plain = header_fixture(986, false, true, Some("routed"));
        let unknown = header_fixture(987, false, true, Some("routed"));
        let root = core::state_dir();
        let mut prefs = core::UiPrefs::load(&root);
        prefs
            .meeting_summary_templates
            .insert(overridden.clone(), "standard".into());
        prefs
            .meeting_summary_templates
            .insert(unknown.clone(), "unexpected".into());
        prefs.save(&root).unwrap();

        let mut rt = header_list(
            HEADER_VIEWPORTS[0],
            false,
            &[&overridden, &plain, &unknown],
            None,
        );
        rt.update(|s, _| s.meeting_ui.custom = true);

        press_visible(&mut rt, &format!("meeting-{overridden}"));
        press_visible(&mut rt, &format!("more-meeting-{overridden}-button"));
        assert!(
            text_under(&rt, "meeting-menu-summary-template")
                .iter()
                .any(|t| t == "Standard")
        );
        rt.update(|s, _| s.more_menu = None);
        settle_reading(&mut rt);

        press_visible(&mut rt, "meeting-back");
        press_visible(&mut rt, &format!("meeting-{plain}"));
        press_visible(&mut rt, &format!("more-meeting-{plain}-button"));
        assert!(
            text_under(&rt, "meeting-menu-summary-template")
                .iter()
                .any(|t| t == "Your instructions")
        );
        rt.update(|s, _| s.more_menu = None);
        settle_reading(&mut rt);

        press_visible(&mut rt, "meeting-back");
        press_visible(&mut rt, &format!("meeting-{unknown}"));
        press_visible(&mut rt, &format!("more-meeting-{unknown}-button"));
        assert!(
            text_under(&rt, "meeting-menu-summary-template")
                .iter()
                .any(|t| t == "Your instructions")
        );
        rt.update(|s, _| s.more_menu = None);
        settle_reading(&mut rt);

        let mut prefs = core::UiPrefs::load(&rt.state.store.root);
        prefs
            .meeting_summary_templates
            .insert(unknown.clone(), "standard".into());
        prefs.save(&rt.state.store.root).unwrap();
        press_visible(&mut rt, &format!("more-meeting-{unknown}-button"));
        assert!(
            text_under(&rt, "meeting-menu-summary-template")
                .iter()
                .any(|t| t == "Standard")
        );
        rt.update(|s, _| s.more_menu = None);
        settle_reading(&mut rt);

        let mut prefs = core::UiPrefs::load(&rt.state.store.root);
        prefs.meeting_summary_templates.remove(&unknown);
        prefs.save(&rt.state.store.root).unwrap();
        press_visible(&mut rt, &format!("more-meeting-{unknown}-button"));
        assert!(
            text_under(&rt, "meeting-menu-summary-template")
                .iter()
                .any(|t| t == "Your instructions")
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn rail_people_section_deduplicates_toggles_and_truncates_narrow() {
        const LONG_PERSON: &str =
            "Priya Subramanian, Regional Operations and Pilot Rollout Coordinator for South Asia";
        if reading_test_in_parent("rail_people_section_deduplicates_toggles_and_truncates_narrow") {
            return;
        }
        let with_people = header_fixture(983, false, false, None);
        let without_people = header_fixture(984, false, true, Some("routed"));
        let summary = serde_json::json!({
            "title": "Library open house",
            "context": ["Plan the open house."],
            "people": ["  Sam  ", "", "Sam", "   ", "Ravi", LONG_PERSON, "Ravi"],
            "to_settle": [{"question": "Who opens up?"}],
            "todo": [{"owner": "Sam", "task": "Send the map"}],
        });
        std::fs::write(
            core::meetings_dir()
                .join(&with_people)
                .join("english-summary.json"),
            summary.to_string(),
        )
        .unwrap();
        std::fs::write(
            core::meetings_dir().join(&with_people).join("tasks.json"),
            serde_json::json!({"tasks": [{"i": 0, "mine": true}]}).to_string(),
        )
        .unwrap();

        let mut rt = header_list(
            HEADER_VIEWPORTS[0],
            false,
            &[&with_people, &without_people],
            None,
        );
        press_visible(&mut rt, &format!("meeting-{without_people}"));
        section_absent(&rt, "meeting-people-card");
        section_absent(&rt, "meeting-people-toggle");

        press_visible(&mut rt, "meeting-back");
        press_visible(&mut rt, &format!("meeting-{with_people}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        let toggle = element(&rt, "meeting-people-toggle");
        assert_eq!(toggle.label.as_deref(), Some("People"));
        assert_eq!(toggle.expanded, Some(false));
        assert!(element(&rt, "meeting-task-count").rect[1] < toggle.rect[1]);
        assert_eq!(text_under(&rt, "meeting-people-toggle"), ["People", "3"]);
        section_absent(&rt, "meeting-people-list");

        press_visible(&mut rt, "meeting-people-toggle");
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(true));
        assert_eq!(
            text_under(&rt, "meeting-people-list"),
            ["Sam", "Ravi", LONG_PERSON]
        );

        press_visible(&mut rt, "meeting-people-toggle");
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(false));
        section_absent(&rt, "meeting-people-list");

        section_focus(&mut rt, "meeting-people-toggle");
        section_key(&mut rt, Key::Enter);
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(true));
        assert_eq!(
            text_under(&rt, "meeting-people-list"),
            ["Sam", "Ravi", LONG_PERSON]
        );

        rt.set_viewport((360.0, 600.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let pane = element(&rt, "meeting-pane").rect;
        let person = element(&rt, "meeting-person-2");
        assert!(person.rect[0] + person.rect[2] <= pane[0] + pane[2]);
        assert_eq!(person.rect[3], 16.0);
        assert_eq!(person.help.as_deref(), Some(LONG_PERSON));

        section_focus(&mut rt, "meeting-people-toggle");
        section_key(&mut rt, Key::Enter);
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(false));
        section_absent(&rt, "meeting-people-list");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn rail_caps_your_tasks_groups_everyone_else_and_excludes_questions_only() {
        if reading_test_in_parent(
            "rail_caps_your_tasks_groups_everyone_else_and_excludes_questions_only",
        ) {
            return;
        }
        let questions_only = header_fixture(985, false, true, Some("routed"));
        std::fs::write(
            core::meetings_dir()
                .join(&questions_only)
                .join("english-summary.json"),
            serde_json::json!({
                "title": "Questions only sync",
                "context": ["Open question left unresolved."],
                "to_settle": [{"question": "Which date works?"}],
            })
            .to_string(),
        )
        .unwrap();
        let grouped = header_fixture(986, false, true, Some("routed"));
        let grouped_dir = core::meetings_dir().join(&grouped);
        std::fs::write(
            grouped_dir.join("english-summary.json"),
            serde_json::json!({
                "title": "Grouped panel sync",
                "context": ["Reviewed milestones."],
                "people": ["Ravi", "Priya"],
                "to_settle": [{"question": "Which date works?"}],
                "todo": [
                    {"id": "t0", "owner": "You", "task": "Send draft A"},
                    {"id": "t1", "owner": "You", "task": "Send draft B"},
                    {"id": "t2", "owner": "You", "task": "Send draft C"},
                    {"id": "t3", "owner": "You", "task": "Send draft D"},
                    {"id": "t4", "owner": "Ravi", "task": "Confirm slot", "due": "2026-11-20"},
                    {"id": "t5", "task": "Check archive"},
                ],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            grouped_dir.join("tasks.json"),
            serde_json::json!({
                "tasks": [
                    {"i": 0, "mine": true},
                    {"i": 1, "mine": true},
                    {"i": 2, "mine": true},
                    {"i": 3, "mine": true},
                ]
            })
            .to_string(),
        )
        .unwrap();

        let mut rt = header_list(
            HEADER_VIEWPORTS[0],
            false,
            &[&questions_only, &grouped],
            None,
        );
        rt.update(|s, _| s.tasks.today = chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap());
        press_visible(&mut rt, &format!("meeting-{questions_only}"));
        section_absent(&rt, "meeting-side-panel-toggle");
        section_absent(&rt, "meeting-rail-scroll");
        section_absent(&rt, "meeting-tasks-column");
        section_absent(&rt, "meeting-questions-card");
        element(&rt, "sec-open-questions");

        press_visible(&mut rt, "meeting-back");
        press_visible(&mut rt, &format!("meeting-{grouped}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        section_absent(&rt, "meeting-questions-card");
        element(&rt, "sec-open-questions");
        assert_eq!(text_under(&rt, "meeting-task-count"), ["Your tasks"]);
        let first_rect = element(&rt, "meeting-task-0").rect;
        element(&rt, "meeting-task-1");
        element(&rt, "meeting-task-2");
        section_absent(&rt, "meeting-task-3");
        assert_eq!(text_under(&rt, "meeting-your-more"), ["1 more in Tasks"]);
        section_absent(&rt, "meeting-task-4");
        section_absent(&rt, "meeting-task-5");

        section_focus(&mut rt, "meeting-task-0");
        section_key(&mut rt, Key::Text(" ".into()));
        rt.update(|s, _| await_next_steps(s));
        settle_reading(&mut rt);
        assert_eq!(element(&rt, "meeting-task-0").rect, first_rect);
        section_absent(&rt, "meeting-task-3");

        let everyone = element(&rt, "meeting-everyone-toggle");
        assert_eq!(everyone.expanded, Some(false));
        assert_eq!(
            text_under(&rt, "meeting-everyone-toggle"),
            ["Everyone else", "2"]
        );
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(false));
        section_absent(&rt, "meeting-memory-card");

        section_focus(&mut rt, "meeting-your-more");
        section_key(&mut rt, Key::Down);
        assert!(element(&rt, "meeting-everyone-toggle").focused);
        section_key(&mut rt, Key::Enter);
        assert_eq!(element(&rt, "meeting-everyone-toggle").expanded, Some(true));
        let p = theme::palette(false);
        let ravi_row = element(&rt, "meeting-task-4");
        let ravi_late = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.path.starts_with(&format!("{}/", ravi_row.path))
                    && e.text.as_deref() == Some("Ravi, late")
            })
            .expect("Ravi, late label");
        assert_eq!(ravi_late.text_color, Some(p.warn));
        rt.update(|s, _| s.tasks.today = chrono::NaiveDate::from_ymd_opt(2026, 11, 19).unwrap());
        settle_reading(&mut rt);
        let ravi_row = element(&rt, "meeting-task-4");
        let ravi_on_time = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.path.starts_with(&format!("{}/", ravi_row.path))
                    && e.text.as_deref() == Some("Ravi")
            })
            .expect("Ravi label");
        assert_eq!(ravi_on_time.text_color, Some(p.faint));
        let ravi_tick = rt
            .elements()
            .into_iter()
            .find(|e| e.path.starts_with(&format!("{}/", ravi_row.path)) && e.role == "checkbox")
            .expect("Everyone else checkbox");
        let [tx, ty, tw, th] = ravi_tick.rect;
        rt.pointer_move(tx + tw / 2.0, ty + th / 2.0);
        rt.pointer_down(tx + tw / 2.0, ty + th / 2.0);
        rt.pointer_up(tx + tw / 2.0, ty + th / 2.0);
        rt.update(|s, _| await_next_steps(s));
        settle_reading(&mut rt);
        assert_eq!(element(&rt, "meeting-task-4").rect, ravi_row.rect);

        section_focus(&mut rt, "meeting-task-5");
        let archive_rect = element(&rt, "meeting-task-5").rect;
        section_key(&mut rt, Key::Text(" ".into()));
        rt.update(|s, _| await_next_steps(s));
        settle_reading(&mut rt);
        assert_eq!(element(&rt, "meeting-task-5").rect, archive_rect);

        section_focus(&mut rt, "meeting-everyone-toggle");
        section_key(&mut rt, Key::Down);
        assert!(element(&rt, "meeting-task-4").focused);
        section_key(&mut rt, Key::Down);
        assert!(element(&rt, "meeting-task-5").focused);
        section_key(&mut rt, Key::Down);
        assert!(element(&rt, "meeting-people-toggle").focused);
        section_key(&mut rt, Key::Enter);
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(true));
        assert_eq!(
            element(&rt, "meeting-everyone-toggle").expanded,
            Some(false)
        );
        section_absent(&rt, "meeting-everyone-list");

        press_visible(&mut rt, "meeting-everyone-toggle");
        assert_eq!(element(&rt, "meeting-everyone-toggle").expanded, Some(true));
        assert_eq!(element(&rt, "meeting-people-toggle").expanded, Some(false));

        rt.update(|s, _| {
            s.tasks.who = core::Who::Mine;
            s.tasks.done = core::DoneFilter::Done;
            s.tasks.meeting = Some(questions_only.clone());
            s.tasks.search = TextEdit::new("nothing matches this");
        });
        settle_reading(&mut rt);
        section_focus(&mut rt, "meeting-your-more");
        section_key(&mut rt, Key::Enter);
        assert_eq!(rt.state.view, tasks::View::Tasks);
        let listed = rt.state.tasks.arranged();
        assert_eq!(listed.groups.iter().map(|g| g.rows.len()).sum::<usize>(), 6);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn side_panel_starts_closed_and_remembers_choice() {
        if reading_test_in_parent("side_panel_starts_closed_and_remembers_choice") {
            return;
        }
        let first = header_fixture(990, false, true, None);
        let second = header_fixture(991, false, true, None);
        for id in [&first, &second] {
            let dir = core::meetings_dir().join(id);
            std::fs::write(
                dir.join("english-summary.json"),
                serde_json::json!({
                    "title": "Library open house",
                    "context": ["Set up the library open house."],
                    "topics": [{"title": "Welcome", "points": [{"text": "Bring the maps."}]}],
                    "to_settle": [{"question": "Who will bring extra maps?"}],
                    "todo": [{"task": "Bring the maps"}],
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                dir.join("tasks.json"),
                serde_json::json!({"tasks": [{"i": 0, "mine": true}]}).to_string(),
            )
            .unwrap();
        }
        let root = core::state_dir();
        assert!(!core::UiPrefs::load(&root).meeting_side_panel_open);

        let mut rt = header_list((1280.0, 820.0), false, &[&first, &second], None);
        press_visible(&mut rt, &format!("meeting-{first}"));

        let toggle = element(&rt, "meeting-side-panel-toggle");
        assert_eq!(toggle.label.as_deref(), Some("Show the side panel"));
        assert_eq!(toggle.expanded, Some(false));
        section_absent(&rt, "meeting-rail-scroll");
        section_absent(&rt, "meeting-tasks-column");
        let closed_main = element(&rt, "meeting-main").rect;
        let closed_ask = element(&rt, "ask-pill").rect;
        assert_eq!(closed_main[2], closed_ask[2]);
        assert_eq!(closed_main[0], closed_ask[0]);

        press_visible(&mut rt, "meeting-side-panel-toggle");
        let toggle = element(&rt, "meeting-side-panel-toggle");
        assert_eq!(toggle.label.as_deref(), Some("Close the panel"));
        assert_eq!(toggle.expanded, Some(true));
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("meeting-side-panel-toggle")));
        element(&rt, "meeting-rail-scroll");
        element(&rt, "meeting-tasks-column");
        let open_main = element(&rt, "meeting-main").rect;
        let open_ask = element(&rt, "ask-pill").rect;
        assert_eq!(open_main[2], closed_main[2]);
        assert_eq!(open_ask[2], closed_ask[2]);
        assert_eq!(open_main[0], open_ask[0]);
        assert!(core::UiPrefs::load(&root).meeting_side_panel_open);

        drop(rt);
        let mut reloaded = header_list((1280.0, 820.0), false, &[&first, &second], None);
        press_visible(&mut reloaded, &format!("meeting-{second}"));
        assert_eq!(
            element(&reloaded, "meeting-side-panel-toggle")
                .label
                .as_deref(),
            Some("Close the panel")
        );
        element(&reloaded, "meeting-rail-scroll");

        section_focus(&mut reloaded, "meeting-side-panel-toggle");
        section_key(&mut reloaded, Key::Enter);
        assert_eq!(
            element(&reloaded, "meeting-side-panel-toggle")
                .label
                .as_deref(),
            Some("Show the side panel")
        );
        assert_eq!(
            element(&reloaded, "meeting-side-panel-toggle").expanded,
            Some(false)
        );
        reloaded.update(|_, tx| assert_eq!(tx.focused(), Some("meeting-side-panel-toggle")));
        section_absent(&reloaded, "meeting-rail-scroll");
        assert!(!core::UiPrefs::load(&root).meeting_side_panel_open);

        reloaded.set_viewport((390.0, 820.0), 1.0);
        reloaded.settle_all();
        reloaded.frame(0.0);
        section_absent(&reloaded, "meeting-side-panel-toggle");
        section_absent(&reloaded, "meeting-rail-scroll");
        element(&reloaded, "meeting-actions");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn mark_screen_button_on_saved_and_personal_note() {
        if reading_test_in_parent("mark_screen_button_on_saved_and_personal_note") {
            return;
        }
        let id = header_fixture(995, false, true, None);
        for width in [390.0, 1280.0] {
            for dark in [false, true] {
                let mut rt = header_list((width, 820.0), dark, &[&id], None);
                press_visible(&mut rt, &format!("meeting-{id}"));
                element(&rt, "meeting-title");
                section_absent(&rt, "meeting-mark-screen");
                rt.update(|s, _| {
                    s.config.features.annotations = true;
                    s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
                    s.annotation_recording_available(true);
                });
                rt.settle_all();
                rt.frame(0.0);
                assert!(
                    rt.state.can_start_annotation(),
                    "width={width} dark={dark} on={} busy={} status={:?}",
                    rt.state.config.features.annotations,
                    rt.state.annotation_record_busy(),
                    rt.state.hex.status.as_ref().map(Result::is_ok)
                );
                let mark = element(&rt, "meeting-mark-screen");
                assert_eq!(mark.label.as_deref(), Some("Mark the screen"));
                assert_eq!(mark.help.as_deref(), Some("Mark the screen"));
                let back = element(&rt, "meeting-back").rect;
                let more = element(&rt, &format!("more-meeting-{id}-button")).rect;
                assert!(back[0] + back[2] <= mark.rect[0]);
                if rt.find("meeting-side-panel-toggle").is_some() {
                    let toggle = element(&rt, "meeting-side-panel-toggle").rect;
                    assert!(mark.rect[0] + mark.rect[2] <= toggle[0]);
                    assert!(toggle[0] + toggle[2] <= more[0]);
                } else {
                    assert!(mark.rect[0] + mark.rect[2] <= more[0]);
                }
                assert!(more[0] + more[2] <= width);
            }
        }
        let mut rt = header_list((1280.0, 820.0), false, &[&id], None);
        press_visible(&mut rt, &format!("meeting-{id}"));
        rt.update(|s, _| {
            s.config.features.annotations = false;
            s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
            s.annotation_recording_available(true);
        });
        rt.settle_all();
        rt.frame(0.0);
        section_absent(&rt, "meeting-mark-screen");
        rt.update(|s, _| {
            s.config.features.annotations = true;
            s.hex.status = None;
        });
        rt.settle_all();
        rt.frame(0.0);
        section_absent(&rt, "meeting-mark-screen");
        rt.update(|s, _| {
            s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.state.annotation_record_busy());
        press_visible(&mut rt, "meeting-mark-screen");
        assert!(rt.state.annotation_record_busy());
        assert!(element(&rt, "meeting-mark-screen").disabled);
        for key in [Key::Enter, Key::Text(" ".into())] {
            rt.update(|s, _| {
                s.apply_event(crate::ui::Event::Annotations(
                    crate::ui::annotations::Msg::Recording(Ok(())),
                ));
            });
            rt.settle_all();
            rt.frame(0.0);
            assert!(!rt.state.annotation_record_busy());
            section_focus(&mut rt, "meeting-mark-screen");
            section_key(&mut rt, key);
            assert!(rt.state.annotation_record_busy());
            assert!(element(&rt, "meeting-mark-screen").disabled);
        }
        rt.update(|s, _| {
            s.apply_event(crate::ui::Event::Annotations(
                crate::ui::annotations::Msg::Recording(Ok(())),
            ));
            if let Some(m) = s.meetings.iter_mut().find(|m| m.id == id) {
                m.summary = Default::default();
                m.lines = Default::default();
                m.notes = "Personal note body".into();
            }
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            element(&rt, "meeting-mark-screen").label.as_deref(),
            Some("Mark the screen")
        );
        for width in [1280.0, 390.0] {
            rt.set_viewport((width, 820.0), 1.0);
            for (elapsed_ms, label) in [
                (Some(42_000), "Stop marking the screen"),
                (None, "Saving the pictures…"),
            ] {
                rt.update(|s, _| s.annotation_capture_fixture(elapsed_ms));
                rt.settle_all();
                rt.frame(0.0);
                let mark = element(&rt, "meeting-mark-screen");
                assert_eq!(mark.label.as_deref(), Some(label));
                assert_eq!(mark.disabled, elapsed_ms.is_none());
                let back = element(&rt, "meeting-back").rect;
                let more = element(&rt, &format!("more-meeting-{id}-button")).rect;
                assert!(back[0] + back[2] <= mark.rect[0]);
                assert!(mark.rect[0] + mark.rect[2] <= more[0]);
                assert!(more[0] + more[2] <= width);
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn other_rail_checkbox_shares_its_rows_arrow_navigation() {
        if reading_test_in_parent("other_rail_checkbox_shares_its_rows_arrow_navigation") {
            return;
        }
        let id = header_fixture(996, false, false, None);
        let summary = serde_json::json!({
            "title": "Library open house",
            "todo": [
                {"owner": "Sam", "task": "Send the map"},
                {"owner": "Ravi", "task": "Book the hall"},
            ],
        });
        std::fs::write(
            core::meetings_dir().join(&id).join("english-summary.json"),
            summary.to_string(),
        )
        .unwrap();
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&id], None);
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        press_visible(&mut rt, "meeting-everyone-toggle");
        element(&rt, "meeting-task-0-toggle");

        section_focus(&mut rt, "meeting-task-0-toggle");
        section_key(&mut rt, Key::Down);
        assert!(element(&rt, "meeting-task-1").focused);

        section_focus(&mut rt, "meeting-task-1-toggle");
        section_key(&mut rt, Key::Up);
        assert!(element(&rt, "meeting-task-0").focused);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn rail_kept_tracks_task_identity_across_summary_rewrites() {
        if reading_test_in_parent("rail_kept_tracks_task_identity_across_summary_rewrites") {
            return;
        }
        use crate::ui::{Event, refresh};

        let id = header_fixture(997, false, false, None);
        let folder = core::meetings_dir().join(&id);
        let summary_path = folder.join("english-summary.json");
        std::fs::write(
            &summary_path,
            serde_json::json!({
                "title": "Library open house",
                "todo": [{"id": "t1", "task": "Send the map"}],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join("tasks.json"),
            serde_json::json!({"tasks":[{"i":0,"mine":true}]}).to_string(),
        )
        .unwrap();
        let mut rt = header_list(HEADER_VIEWPORTS[0], false, &[&id], None);
        press_visible(&mut rt, &format!("meeting-{id}"));
        press_visible(&mut rt, "meeting-side-panel-toggle");
        section_focus(&mut rt, "meeting-task-0");
        section_key(&mut rt, Key::Text(" ".into()));
        rt.update(|s, _| await_next_steps(s));
        settle_reading(&mut rt);
        assert_eq!(text_under(&rt, "meeting-task-0")[0], "Send the map");

        std::fs::write(
            &summary_path,
            serde_json::json!({
                "title": "Library open house",
                "todo": [{"id": "t2", "task": "Order chairs", "status": "done"}],
            })
            .to_string(),
        )
        .unwrap();
        rt.update(|s, _| {
            let options = s.refresh_options();
            let data = refresh::Data::read(options);
            s.apply_event(Event::Refreshed(refresh::Result {
                transcript: None,
                generation: core::mutation_generation(),
                options,
                data: Some(Box::new(data)),
            }));
            await_next_steps(s);
        });
        settle_reading(&mut rt);
        section_absent(&rt, "meeting-task-0");
        element(&rt, "meeting-done");
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn summary_template_menu_row_selects_meeting_summary_on_wide_and_narrow_layouts() {
        let _scoped = crate::test_paths::scoped();
        let id = header_fixture(998, false, true, Some("routed"));
        let catalog = core::prompt_library::catalog();
        let summary_index = catalog
            .iter()
            .position(|entry| entry.id == "meeting-summary")
            .expect("meeting-summary in catalog");
        let other_index = catalog
            .iter()
            .position(|entry| entry.id == "memory-proposals")
            .expect("memory-proposals in catalog");
        let unsaved_draft = "Keep this unsaved draft intact.";

        for (size, narrow) in [((1334.0, 900.0), false), ((760.0, 900.0), true)] {
            let mut rt = reading_page_at(Some(&id), size, None);
            rt.update(|s, _| {
                s.hex_open = false;
                s.ai_notes.editors[1].text = rune::TextEdit::new(unsaved_draft);
                crate::ui::prompt_library::select(s, other_index);
            });
            settle_reading(&mut rt);
            assert_eq!(rt.state.ai_notes.library.selected, Some(other_index));

            press_visible(&mut rt, &format!("more-meeting-{id}-button"));
            press_visible(&mut rt, "meeting-menu-summary-template");
            settle_reading(&mut rt);

            assert!(rt.state.hex_open);
            assert_eq!(rt.state.hex.section, crate::ui::hex::Section::PromptLibrary);
            assert_eq!(rt.state.ai_notes.library.selected, Some(summary_index));
            assert_eq!(rt.state.ai_notes.editors[1].text.text, unsaved_draft);
            element(&rt, "prompt-panel-meeting-summary");
            section_absent(&rt, "prompt-panel-memory-proposals");
            if narrow {
                element(&rt, "prompt-back");
                section_absent(&rt, "prompt-list-scroll");
            } else {
                element(&rt, "prompt-list-pane");
            }
        }
    }

    #[test]
    fn meeting_page_flattens_title_and_opening_paragraph_line_breaks() {
        let _scoped = crate::test_paths::scoped();
        let id = header_fixture(999, false, true, None);
        let mut rt = reading_page_at(Some(&id), (1334.0, 900.0), None);
        for (raw_title, raw_summary) in [
            ("Supplier\ncatch up", "Call\nthe\nsupplier about lamps"),
            (
                "Supplier\r\ncatch up",
                "Call\r\nthe\r\nsupplier about lamps",
            ),
        ] {
            rt.update(|s, _| {
                let meeting = s.meetings.iter_mut().find(|m| m.id == id).unwrap();
                meeting.title = raw_title.into();
                meeting.summary.context = vec![raw_summary.into()];
            });
            settle_reading(&mut rt);

            let elements = rt.elements();
            let title = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("meeting-title"))
                .expect("missing meeting-title");
            assert_eq!(title.text.as_deref(), Some("Supplier catch up"));
            assert_eq!(title.help.as_deref(), Some("Supplier catch up"));
            assert_eq!(title.rect[3], 31.0);

            let ctx = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("ctx-0"))
                .expect("missing ctx-0");
            assert_eq!(ctx.text.as_deref(), Some("Call the supplier about lamps"));
            assert!(ctx.rect[3] <= READ.lh + 1.0, "{:?}", ctx.rect);

            let saved = rt.state.meetings.iter().find(|m| m.id == id).unwrap();
            assert_eq!(saved.title, raw_title);
            assert_eq!(saved.summary.context, vec![raw_summary.to_string()]);
        }
    }
}
