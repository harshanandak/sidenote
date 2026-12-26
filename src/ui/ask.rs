//! The Ask pill keeps its place while prompts, scope, models and answers open above it.
//!
//! The panel and thread use Rune's shared motion tokens and follow the system's reduced motion setting.
use super::ask_settings::{AskOptionsSection, PickerGroup, local_picker, picker_groups};
use super::kit::line_input::LineInput;
use super::kit::tokens::{Space, corner};
use super::{
    AskRun, State, icons,
    list::flat,
    meeting::{self, COLUMN},
    nav::Page,
    roles,
    theme::Palette,
    widgets::{
        ASK_HEIGHT, ButtonDisabled, ButtonRole, COLUMN as READING_COLUMN, ORDINARY_ASK_WIDTH,
        button, hairline, menu_row, menu_row_base, pane_layout, pane_open, pressable, quiet_button,
        state::{error_state, loading_state},
    },
};
use regex::{Captures, Regex};
use rune::{
    Align, Color, El, Key, KeyEvent, Shadow, Side, Spring, SpringPair, Transition, Tx, col, el, row,
};
use rune_kit::{Kit, Markdown, MarkdownStyle, TextInput};
use rune_motion::tokens::{SNAP, pair};
use sidenote::core::{
    self, Meeting, Message, ask::SUGGESTIONS, ask_all, ask_options::Thinking, ask_scope::AskScope,
    runners::discovery,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::LazyLock,
};

#[cfg(test)]
mod dock_tests;
#[cfg(test)]
mod isolated_process_tests;
#[cfg(test)]
mod scroll_tests;
mod unsaved;
#[cfg(test)]
mod unsaved_tests;

static STAMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[((?:\d{1,2}:)?\d{1,2}:\d{2})\]").expect("stamp pattern"));

/// Turns `[mm:ss]` and `[hh:mm:ss]` into Markdown links the thread can press.
fn linkify(answer: &str) -> String {
    STAMP
        .replace_all(answer, |c: &Captures| {
            format!("[{}](stamp:{})", core::short(&c[1]), &c[1])
        })
        .into_owned()
}

/// `[[<meeting id>@mm:ss]]` and `[[<meeting id>]]`, as the home Ask is told to cite.
static CITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[\[(\d+-\d+)(?:@((?:\d{1,2}:)?\d{1,2}:\d{2}))?\]\]").expect("citation pattern")
});

/// A citation's time as shown. `mm:ss` stays as written; only a leading `00:` hour goes.
pub(super) fn cite_time(stamp: &str) -> &str {
    if stamp.matches(':').count() == 2 {
        core::short(stamp)
    } else {
        stamp
    }
}

/// The longest a meeting's title gets inside a citation link.
const CITE_TITLE: usize = 26;

/// A title short enough for a link, with the characters Markdown would act on escaped.
pub(super) fn short_title(title: &str) -> String {
    let title = flat(title);
    let cut = if title.chars().count() > CITE_TITLE {
        let head: String = title.chars().take(CITE_TITLE).collect();
        let head = head.rsplit_once(' ').map_or(head.as_str(), |(h, _)| h);
        format!(
            "{}\u{2026}",
            head.trim_end_matches([',', ';', ':', '-', ' '])
        )
    } else {
        title
    };
    let mut out = String::new();
    for c in cut.chars() {
        if "\\*_`[]<>".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Turns the home Ask's citations into Markdown links the thread can press: the short meeting
/// title, then the time when there is one. An id that is not a known meeting stays plain text.
pub(super) fn link_citations(answer: &str, meetings: &[Meeting]) -> String {
    resolve_citations(answer, |id| meetings.iter().find(|m| m.id == id))
}

fn thread_citations(s: &State, answer: &str) -> String {
    if s.page() != Page::Meetings || s.selected.is_some() {
        return link_citations(answer, &s.meetings);
    }
    resolve_citations(answer, |id| {
        s.list_meetings.get(id).and_then(|&i| s.meetings.get(i))
    })
}

fn resolve_citations<'a>(answer: &str, lookup: impl Fn(&str) -> Option<&'a Meeting>) -> String {
    CITE.replace_all(answer, |c: &Captures| {
        let id = &c[1];
        let Some(m) = lookup(id) else {
            return c[0].to_string();
        };
        let title = short_title(&m.title);
        match c.get(2) {
            Some(at) => format!(
                "[{title} \u{b7} {}](cite:{id}@{})",
                cite_time(at.as_str()),
                at.as_str()
            ),
            None => format!("[{title}](cite:{id})"),
        }
    })
    .into_owned()
}

/// One message. An answer past the saved ones exists only in memory, so its text can be selected
/// and copied.
fn message(s: &State, k: &Kit, i: usize, m: &Message, p: Palette) -> El {
    let key = s.msg_key(i);
    let user = m.role == "user";
    let body = if user {
        roles::TITLE.wrap(&m.text, p.ink)
    } else {
        let origin = key.clone();
        let all = s.ask_meeting_id().is_none() && !s.ask_current_live();
        Markdown::new(if all {
            thread_citations(s, &m.text)
        } else {
            linkify(&m.text)
        })
        .style(
            MarkdownStyle::from_kit(k)
                .text(p.ink)
                .muted(p.soft)
                .link(p.ink)
                .body_font(roles::READ.style()),
        )
        .selectable(i >= s.saved.messages.len())
        .on_link_tx(move |s: &mut State, url, tx| {
            if let Some(stamp) = url.strip_prefix("stamp:") {
                s.jump(stamp, origin.clone(), tx);
            } else if let Some(target) = url.strip_prefix("cite:") {
                s.open_citation(target, origin.clone(), tx);
            }
        })
        .build(k)
    };
    message_shell(s, i, m, p, body)
}

/// The question/answer block shell around a built body: key, back-highlight,
/// entry transition, the stopped marker and the answer label.
fn message_shell(s: &State, i: usize, m: &Message, p: Palette, body: El) -> El {
    let key = s.msg_key(i);
    let from = s.back.as_deref() == Some(key.as_str());
    let user = m.role == "user";
    // A question and its answer read as one block; the hairline goes above each question.
    col()
        .key(key)
        .w_full()
        .pt(if user { 14.0 } else { 4.0 })
        .pb(if user { 2.0 } else { 14.0 })
        .px(8.0)
        .radius(corner(8.0))
        .fill(if from { p.hit } else { p.card })
        .transition(if user {
            slide(8.0, pair::GLIDE)
        } else {
            Transition::opacity().springs(pair::SNAP)
        })
        .child(body)
        .children((!user && m.stopped).then(|| roles::META.wrap("Stopped", p.faint).mt(4.0)))
        .children((!user).then(|| answer_label(s, m)).flatten().map(|label| {
            roles::META
                .wrap(label, p.faint)
                .key(format!("answer-model-{i}"))
                .mt(4.0)
        }))
}

/// A finished saved message, reused across rebuilds until anything `message`
/// reads changes: its whole text (so a same-length edit still rebuilds), role,
/// stopped marker, the answer label (runner, model and fallback as resolved
/// against the current runners), the back-highlight target, its element key,
/// the citation modes plus a fingerprint of the meetings citations resolve
/// against, the palette and the font epoch. The streaming reply in `thread`
/// stays unmemoized so it keeps updating live.
fn saved_message(s: &State, k: &Kit, i: usize, m: &Message, p: Palette, citations: u64) -> El {
    let label = (m.role != "user").then(|| answer_label(s, m)).flatten();
    let key = s.msg_key(i);
    rune::memo::memo(
        key.clone(),
        (
            key,
            m.role.as_str(),
            m.text.as_str(),
            m.stopped,
            label.as_deref(),
            s.back.as_deref(),
            s.ask_meeting_id().is_some(),
            s.ask_current_live(),
            citations,
            super::theme::palette_epoch(&p),
            rune::text::font_epoch(),
        ),
        || message(s, k, i, m, p),
    )
}

/// The byte offset where the settled head of a streaming reply ends and its
/// still-arriving tail begins: the last paragraph break, when neither side is
/// part of a construct that continues across it (an open code fence, a quote
/// or table row, or a list whose numbering a separate document would reset).
/// The head then parses and builds once per completed paragraph (memoized
/// below, and by Rune's parse cache) instead of on every token.
fn stream_split(text: &str) -> Option<usize> {
    let at = text.rfind("\n\n")? + 2;
    if at >= text.len() {
        return None;
    }
    let (head, tail) = text.split_at(at);
    if head.matches("```").count() % 2 == 1 {
        return None;
    }
    let first = tail.trim_start();
    if first.starts_with('>') || first.starts_with('|') {
        return None;
    }
    if matches!(first.split_whitespace().next(), Some("-" | "*" | "+")) {
        return None;
    }
    if let Some(marker) = first.split(|c: char| c.is_whitespace()).next()
        && marker.len() > 1
        && marker.ends_with('.')
        && marker[..marker.len() - 1]
            .chars()
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let last = head.trim_end_matches('\n').lines().last().unwrap_or("");
    let last = last.trim_start();
    if last.starts_with('|') || last.starts_with('>') {
        return None;
    }
    Some(at)
}

/// The reply still streaming in, as a `message_shell` block. Finished
/// paragraphs are one memoized Markdown (keyed on their whole text, the
/// citation scope and fingerprint, the palette and the font epoch); only the
/// tail paragraph rebuilds per token. Without a safe split the whole reply
/// builds as before.
fn streaming_message(s: &State, k: &Kit, p: Palette, run: &super::AskRun, citations: u64) -> El {
    let i = s.saved.messages.len();
    let key = s.msg_key(i);
    let origin = key.clone();
    let all = s.ask_meeting_id().is_none() && !s.ask_current_live();
    let style = |k: &Kit| {
        MarkdownStyle::from_kit(k)
            .text(p.ink)
            .muted(p.soft)
            .link(p.ink)
            .body_font(roles::READ.style())
    };
    let body = match stream_split(&run.text) {
        Some(at) => {
            let (head, tail) = run.text.split_at(at);
            let origin_done = origin.clone();
            let done = rune::memo::memo(
                format!("{key}-settled"),
                (
                    head,
                    all,
                    citations,
                    super::theme::palette_epoch(&p),
                    rune::text::font_epoch(),
                ),
                || {
                    Markdown::new(if all {
                        thread_citations(s, head)
                    } else {
                        linkify(head)
                    })
                    .style(style(k))
                    .on_link_tx(move |s: &mut State, url, tx| {
                        if let Some(stamp) = url.strip_prefix("stamp:") {
                            s.jump(stamp, origin_done.clone(), tx);
                        } else if let Some(target) = url.strip_prefix("cite:") {
                            s.open_citation(target, origin_done.clone(), tx);
                        }
                    })
                    .build(k)
                },
            );
            let live = Markdown::new(if all {
                thread_citations(s, tail)
            } else {
                linkify(tail)
            })
            .style(style(k))
            .on_link_tx(move |s: &mut State, url, tx| {
                if let Some(stamp) = url.strip_prefix("stamp:") {
                    s.jump(stamp, origin.clone(), tx);
                } else if let Some(target) = url.strip_prefix("cite:") {
                    s.open_citation(target, origin.clone(), tx);
                }
            })
            .build(k);
            col().w_full().child(done).child(live)
        }
        None => Markdown::new(if all {
            thread_citations(s, &run.text)
        } else {
            linkify(&run.text)
        })
        .style(style(k))
        .on_link_tx(move |s: &mut State, url, tx| {
            if let Some(stamp) = url.strip_prefix("stamp:") {
                s.jump(stamp, origin.clone(), tx);
            } else if let Some(target) = url.strip_prefix("cite:") {
                s.open_citation(target, origin.clone(), tx);
            }
        })
        .build(k),
    };
    let label = Message {
        role: "assistant".into(),
        text: String::new(),
        runner: Some(run.runner.clone()),
        model: run.reported_model.clone(),
        requested_model: run.requested_model.clone(),
        fallback: run.fell_back,
        ..Default::default()
    };
    message_shell(s, i, &label, p, body).role("status")
}

/// Show the provider and the reported model when available. Older messages can lack both.
pub(super) fn answer_label(s: &State, m: &Message) -> Option<String> {
    let name = m.runner.as_deref()?;
    let runner = s.runners.iter().find(|r| r.name == name);
    let agent = runner.map_or_else(
        || short_runner(name).to_string(),
        |r| core::ask_options::agent_name(r).to_string(),
    );
    let fallback = if m.fallback { " \u{b7} fallback" } else { "" };
    Some(match (&m.model, runner) {
        (Some(id), Some(r)) => format!("{agent} \u{b7} {}{fallback}", model_label(r, Some(id))),
        (Some(id), None) => format!("{agent} \u{b7} {id}{fallback}"),
        (None, _) => format!("{agent}{fallback}"),
    })
}

#[derive(Clone, Copy)]
struct AskMotion {
    card: Spring,
    paint: Spring,
}

fn motion_policy(s: &State) -> AskMotion {
    if s.ask_settings.reduced_motion.get() {
        return AskMotion {
            card: Spring::NONE,
            paint: Spring::NONE,
        };
    }
    AskMotion {
        card: pair::SNAP.enter,
        paint: pair::SNAP.exit,
    }
}

/// Fades in while sliding up `rise` points, and out the same way.
pub(super) fn rise(rise: f32) -> Transition {
    slide(rise, pair::SNAP)
}

fn slide(rise: f32, springs: SpringPair) -> Transition {
    Transition::offset(0.0, rise)
        .combined(Transition::opacity())
        .springs(springs)
}

fn keep_question_focus(s: &mut State, tx: &mut Tx) {
    s.question.focused = true;
    tx.focus_when_shown("ask-input", tx.focus_visible());
}

/// While the question box has the caret, a mouse press on `control` leaves it there.
pub(super) fn keep_caret(s: &State, control: El) -> El {
    control.preserve_focus_on_press(s.question.focused)
}

/// Drops focus, unless the question box still has the caret.
pub(super) fn blur_other(tx: &mut Tx) {
    if !tx.focus_within("ask-input") {
        tx.blur();
    }
}

fn submit(s: &mut State, question: &str, tx: &mut Tx) {
    s.send(question);
    keep_question_focus(s, tx);
}

#[rustfmt::skip]
fn type_in_question(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    let typing = matches!(&e.key, Key::Text(t) if t != " ") && !((e.mods.cmd || e.mods.ctrl) && (cfg!(target_os = "macos") || !e.mods.alt)); // Space presses the focused row.
    if typing { s.ask_settings.scope_open = false; s.question.key(e, None); keep_question_focus(s, tx); } typing }

fn focus_in_ask(s: &State, tx: &Tx) -> bool {
    s.question.focused
        || tx.focused().is_some_and(|key| {
            matches!(
                key,
                "ask-endpoint-settings" | "ask-options" | "ask-send" | "ask-stop"
            ) || matches!(key, "meeting-pause" | "meeting-resume")
                || key.starts_with("ask-options-")
                || key.starts_with("ask-model-picker-")
        })
}

pub(super) fn focus_open(s: &mut State, tx: &mut Tx) -> bool {
    if (s.runner_open || s.ask_settings.scope_open)
        && s.page() != Page::Chats
        && no_agent(s, s.asks.contains_key(&s.ask_key()))
    {
        // The card renders its no-agent branch, which builds neither menu's anchor:
        // close both menus here so their dismissal never returns focus to a control
        // that is not built.
        s.ask_settings.runner_picker_dismissed = s.runner_open;
        close_model_picker(s);
        s.ask_settings.scope_open = false;
        tx.focus(no_agent_focus_key(s), true);
    }
    let open = focus_in_ask(s, tx);
    if open != s.ask_open {
        // Focus is reported by a later poll, after the input event that caused it.
        let reduced = s.ask_settings.reduced_motion.get();
        if reduced {
            tx.instant();
        } else {
            tx.animated();
        }
        let spring = if reduced {
            Spring::NONE
        } else if open {
            pair::SNAP.enter
        } else {
            pair::SNAP.exit
        };
        tx.motion(spring);
        tx.color_motion(spring);
    }
    open
}

/// Hiding never cancels a run: the thread and its pending answer stay in `asks` and
/// `saved` so showing again restores them. Focus inside Ask moves to the Show button
/// so it is never lost; showing always returns it to the box.
impl State {
    pub(super) fn toggle_ask_hidden(&mut self, tx: &mut Tx) {
        self.toggle_ask_hidden_focus(tx, false);
    }

    fn toggle_ask_hidden_inside(&mut self, tx: &mut Tx) {
        self.toggle_ask_hidden_focus(tx, true);
    }

    fn toggle_ask_hidden_focus(&mut self, tx: &mut Tx, focus_inside: bool) {
        self.ask_hidden = !self.ask_hidden;
        if self.ask_hidden {
            self.ask_settings.scope_open = false;
            close_model_picker(self);
            if focus_inside || self.question.focused {
                self.question.focused = false;
                tx.focus_when_shown("ask-show", true);
            }
        } else {
            self.question.focused = true;
            tx.focus_when_shown("ask-input", tx.focus_visible());
        }
    }
}

/// Ctrl+J reaching Ask's own tree means the focus is inside it, whatever key the
/// focused control or link reports to the window handler.
fn hide_toggle_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if !e.is_command('j') {
        return false;
    }
    s.toggle_ask_hidden_inside(tx);
    true
}

/// "Thinking, 12 s", then "Thinking, 1 min 5 s".
fn elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("Thinking, {secs} s")
    } else {
        format!("Thinking, {} min {} s", secs / 60, secs % 60)
    }
}

/// What a running Ask shows: a quiet line with the seconds so far and the step it is on.
fn status(run: &AskRun) -> (String, &'static str) {
    let phase = if run.cancel.stopped() {
        "Stopping...".to_string()
    } else if run.starting_codex {
        "Starting Codex\u{2026}".into()
    } else if !run.turn_started {
        run.steps
            .last()
            .cloned()
            .unwrap_or_else(|| "Reading the meeting...".into())
    } else {
        return (elapsed(run.started.elapsed().as_secs()), "group");
    };
    (phase, "status")
}
fn progress(run: &AskRun, s: &State, p: Palette) -> El {
    let (head, role) = status(run);
    let step = if run.starting_codex || !run.turn_started {
        String::new()
    } else {
        run.steps
            .last()
            .map(|s| format!("{}...", s.trim_end_matches('.')))
            .unwrap_or_default()
    };
    row()
        .key("ask-progress")
        .transition(rise(4.0))
        .w_full()
        .gap(8.0)
        .items_center()
        .px(8.0)
        .pt(4.0)
        .pb(14.0)
        .child(loading_state(&head, s, p).role(role))
        .child(
            roles::META
                .wrap(step, p.faint)
                .key("ask-step")
                .role("status")
                .min_w(0.0),
        )
}

pub(super) fn raised(e: El, p: Palette) -> El {
    e.fill(p.card)
        .border(1.0, p.line)
        .shadow(8.0, 28.0, p.shadow)
}

fn ask_pending(s: &State, id: &str) -> bool {
    match s.active_scoped_thread_id() {
        Some(tid) => s.chats.running.as_ref().is_some_and(|r| r.thread_id == tid),
        None if s.active_scoped_ask().is_some() => false,
        None => s.asks.contains_key(id),
    }
}

/// What follows the saved messages in a thread: the running reply (or its
/// progress placeholder), the unanswered notice, an error card and the
/// endpoint details, each when present.
fn thread_tail(s: &State, k: &Kit, id: &str, p: Palette, citations: u64) -> Vec<El> {
    let mut out = Vec::new();
    let pending = ask_pending(s, id);
    let unsaved = s.unsaved_answer(id);
    if let Some(answer) = unsaved {
        out.extend(unsaved::tail(s, k, id, answer, p));
    }
    if let Some(run) = s.asks.get(id) {
        out.push(if run.text.is_empty() {
            progress(run, s, p)
        } else {
            streaming_message(s, k, p, run, citations)
        });
    } else if pending
        && let Some(tid) = s.active_scoped_thread_id()
        && let Some(run) = s.chats.running.as_ref().filter(|r| r.thread_id == tid)
    {
        if run.text.is_empty() {
            out.push(
                row()
                    .key("ask-progress")
                    .w_full()
                    .px(8.0)
                    .pt(4.0)
                    .pb(14.0)
                    .child(loading_state(
                        &elapsed(run.started.elapsed().as_secs()),
                        s,
                        p,
                    )),
            );
        } else {
            let key = s.msg_key(s.saved.messages.len());
            let origin = key.clone();
            out.push(
                Markdown::new(thread_citations(s, &run.text))
                    .style(
                        MarkdownStyle::from_kit(k)
                            .text(p.ink)
                            .muted(p.soft)
                            .link(p.ink)
                            .body_font(roles::READ.style()),
                    )
                    .on_link_tx(move |s: &mut State, url, tx| {
                        if let Some(target) = url.strip_prefix("cite:") {
                            s.open_citation(target, origin.clone(), tx);
                        }
                    })
                    .build(k)
                    .key(key)
                    .px(8.0)
                    .pt(4.0)
                    .pb(14.0)
                    .role("status"),
            );
        }
    }
    let unanswered = !pending
        && unsaved.is_none()
        && !s.ask_errors.contains_key(id)
        && s.saved.messages.last().is_some_and(|m| m.role == "user");
    if unanswered {
        out.push(
            roles::META
                .wrap(
                    "No answer was saved for this question. Ask it again to retry.",
                    p.faint,
                )
                .px(Space::X8)
                .pb(Space::X14),
        );
    }
    if let Some(e) = s.ask_errors.get(id) {
        out.push(answer_error(s, id, e, p));
    }
    if let Some(details) = endpoint_details(s, id, p) {
        out.push(details);
    }
    out
}

/// Long threads virtualize saved messages, with the running reply, an error
/// and the endpoint details in one tail row. Short threads keep a plain
/// column so every element stays mounted (the endpoint recovery strip is
/// found and measured offscreen) and scroll anchoring inside a tall message
/// stays exact, which estimated virtual row heights miss at this Rune pin.
fn thread(s: &State, k: &Kit, id: &str, p: Palette) -> Option<El> {
    let run = s.asks.get(id);
    let pending = ask_pending(s, id);
    let error = s.ask_errors.get(id);
    let unsaved = s.unsaved_answer(id).is_some();
    if s.saved.messages.is_empty() && !pending && error.is_none() && !unsaved {
        return None;
    }
    let hidden = s.thread_hidden && !pending;
    if !hidden {
        super::response_time::visible_operation(
            run.map_or(s.ask_frame_response_time, |r| r.response_time),
        );
    }
    let mut actions = row().gap(2.0).items_center().child(
        quiet_button(if hidden { "Show" } else { "Hide" }, "ask-toggle", p)
            .on_press(|s: &mut State| s.thread_hidden = !s.thread_hidden),
    );
    if !pending {
        actions = actions.child(
            quiet_button("Clear", "ask-clear", p).on_press(|s: &mut State| s.clear_thread()),
        );
    }
    let asked = s.saved.messages.iter().filter(|m| m.role == "user").count();
    let about = if let Some(scope) = s.active_scoped_ask() {
        scoped_display_name(s, scope)
    } else if s.ask_meeting_id().is_some() || s.ask_current_live() {
        "this meeting".into()
    } else {
        "all your meetings".into()
    };
    let title = if s.ask_current_live() {
        "Asked about this meeting".into()
    } else if asked > 0 {
        format!(
            "Asked about {about} \u{b7} {asked} question{}",
            if asked == 1 { "" } else { "s" }
        )
    } else {
        format!("Ask about {about}")
    };
    let header = row()
        .w_full()
        .justify_between()
        .items_center()
        .pl(16.0)
        .pr(8.0)
        .py(8.0)
        .gap(8.0)
        // The caption takes what the actions leave and wraps; Hide and Clear keep their own room.
        .child(
            roles::META
                .medium()
                .wrap(&title, p.soft)
                .key("ask-caption")
                .grow(1.0)
                .min_w(0.0),
        )
        .child(actions);
    let panel = raised(
        col()
            .key("ask-thread")
            .w_full()
            .radius(corner(22.0))
            .transition(slide(12.0, pair::GLIDE))
            .child(header),
        p,
    );
    let panel = if s.on_live() {
        panel.min_h(0.0).shrink().clip_rounded(corner(22.0))
    } else {
        panel
    };
    if hidden {
        return Some(panel);
    }
    let citations = if s.page() == Page::Meetings && s.selected.is_none() {
        s.list_rev
    } else {
        let mut hash = super::theme::Fnv::new();
        for meeting in &s.meetings {
            hash.text(&meeting.id);
            hash.text(&meeting.title);
        }
        hash.finish()
    };
    let saved_count = s.saved.messages.len();
    let messages = if saved_count > 32 {
        let unanswered = !pending
            && error.is_none()
            && s.saved.messages.last().is_some_and(|m| m.role == "user");
        let has_tail = pending
            || error.is_some()
            || unanswered
            || unsaved
            || s.ask_settings.connection.labels.contains_key(id);
        let version = (
            saved_count,
            has_tail,
            unsaved,
            citations,
            s.ask_meeting_id().is_some(),
            s.ask_current_live(),
            super::theme::palette_epoch(&p),
            rune::text::font_epoch(),
        );
        let kit = k.clone();
        let tail_id = id.to_string();
        col()
            .w_full()
            .px(Space::X10)
            .py(Space::X2)
            .growth(rune::GrowthSpec::default())
            .virtual_rows(
                saved_count + usize::from(has_tail),
                120.0,
                move |s: &State, i| {
                    if i < saved_count {
                        std::borrow::Cow::Owned(s.msg_key(i))
                    } else {
                        std::borrow::Cow::Borrowed("ask-thread-tail")
                    }
                },
                move |s: &State, i| {
                    if i >= saved_count {
                        return col()
                            .w_full()
                            .children(thread_tail(s, &kit, &tail_id, p, citations));
                    }
                    let m = &s.saved.messages[i];
                    col()
                        .w_full()
                        .children((i > 0 && m.role == "user").then(|| hairline(p)))
                        .child(saved_message(s, &kit, i, m, p, citations))
                },
            )
            .virtual_rows_version(version)
    } else {
        let mut short = col()
            .w_full()
            .px(Space::X10)
            .py(Space::X2)
            .growth(rune::GrowthSpec::default());
        for (i, m) in s.saved.messages.iter().enumerate() {
            if i > 0 && m.role == "user" {
                short = short.child(hairline(p));
            }
            short = short.child(saved_message(s, k, i, m, p, citations));
        }
        short.children(thread_tail(s, k, id, p, citations))
    };
    // Leave room for the document and any open transcript above the dock.
    let max_h = if s.on_live() {
        (s.pane_h.get() * 0.5).clamp(180.0, 460.0)
    } else if s.meeting_tab == meeting::Tab::Transcript && !s.meeting_ui.tabs {
        (s.pane_h.get() * 0.22).clamp(96.0, 220.0)
    } else {
        (s.pane_h.get() * 0.5).clamp(180.0, 460.0)
    };
    let list = col()
        .key("thread-scroll")
        .w_full()
        .max_h(max_h)
        .min_h(0.0)
        .shrink()
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(messages);
    let list = keep_thread_place(s, list);
    let list = if matches!(s.page(), Page::Check | Page::Memory) {
        list.scroll_anchor()
    } else {
        list
    };
    Some(
        panel
            .max_w(COLUMN)
            .self_center()
            .child(hairline(p))
            .child(list),
    )
}

fn answer_error(s: &State, id: &str, error: &str, p: Palette) -> El {
    const TITLE: &str = "Could not answer.";
    const KEY: &str = "ask-answer-error";
    let local_actions = !s.ask_settings.connection.labels.contains_key(id);
    let retry = s
        .ask_settings
        .retry_questions
        .get(id)
        .filter(|_| local_actions)
        .map(|question| {
            let question = question.clone();
            button("Try again", "ask-retry", ButtonRole::Secondary, p)
                .button_disabled(!s.question.text.is_empty() && s.question.text != question.text)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.send_question(&question.text, question.id.as_deref());
                    keep_question_focus(s, tx);
                })
        });
    let choose_model = (local_actions && s.has_agent()).then(|| {
        button(
            "Choose a model",
            "ask-error-model",
            ButtonRole::Secondary,
            p,
        )
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            if s.ask_settings.connection.settings.enabled {
                s.open_connection_settings();
            } else {
                open_model_picker(s, tx);
            }
        })
    });
    let actions = (retry.is_some() || choose_model.is_some()).then(|| {
        row()
            .w_full()
            .flex_wrap()
            .gaps(8.0, 6.0)
            .children(retry)
            .children(choose_model)
    });
    let label = format!("{TITLE} {error}");
    let frame = col().w_full().px(8.0);
    if s.selected.is_some()
        && s.meeting_tab == meeting::Tab::Transcript
        && !s.meeting_ui.tabs
        && !s.on_live()
    {
        // The transcript and thread share the dock's height budget.
        return frame
            .py(4.0)
            .gap(6.0)
            .radius(corner(10.0))
            .fill(p.warnbg)
            .child(
                roles::META
                    .medium()
                    .wrap(&label, p.warn)
                    .key(KEY)
                    .role("alert")
                    .label(label),
            )
            .children(actions);
    }
    frame
        .pb(8.0)
        .child(error_state(TITLE, error, actions, p).key(KEY).label(label))
}

fn endpoint_details(s: &State, id: &str, p: Palette) -> Option<El> {
    let connection = &s.ask_settings.connection;
    let label = connection.labels.get(id)?;
    let recovery = super::cloud_ask::recovery(s, p);
    let recovering = recovery.is_some();
    let open = s.ask_settings.details_open.as_deref() == Some(id);
    let scope = id.to_string();
    let mut details = col().w_full().px(8.0).pb(8.0).children(recovery).child(
        button("Details", "ask-endpoint-details", ButtonRole::Secondary, p)
            .self_start()
            .expanded(open)
            .on_press(move |s: &mut State| {
                s.ask_settings.details_open = (!open).then(|| scope.clone())
            }),
    );
    if open {
        let selected = connection.settings.label();
        let previous =
            !s.asks.contains_key(id) && (!connection.settings.enabled || label != &selected);
        let label = if previous {
            format!("Last attempt: {label}")
        } else {
            label.clone()
        };
        details = details
            .child(roles::META.wrap(label, p.soft).key("ask-endpoint-label"))
            .children((previous && connection.settings.enabled).then(|| {
                roles::META
                    .wrap(format!("Next Ask: {selected}"), p.soft)
                    .key("ask-next-endpoint-label")
            }))
            .children(connection.metrics.get(id).map(|metrics| {
                let label = if recovering {
                    super::cloud_ask::known_metrics_label(metrics)
                } else {
                    metrics.label()
                };
                roles::META.wrap(label, p.faint).key("ask-endpoint-timing")
            }));
    }
    Some(details)
}

fn prompts(s: &State) -> (&'static str, &'static [&'static str]) {
    if s.companies.open {
        (
            "Where do things stand?",
            &["What are they waiting on from us?", "Prep my next call"][..],
        )
    } else if s.on_live()
        && (s.ask_current_live() || s.ask_meeting_id().is_some())
        && s.live
            .as_ref()
            .is_some_and(|live| live.phase == super::live::Phase::Recording)
    {
        ("What did I miss", SUGGESTIONS)
    } else if s.ask_meeting_id().is_some() {
        ("What did we decide?", SUGGESTIONS)
    } else {
        use super::nav::{Filter, Page};

        let prompt = match s.page() {
            Page::Home => "What's on my plate this week?",
            Page::Tasks => "What is late this week?",
            Page::People => "Who am I waiting on?",
            Page::Memory => "What is in memory?",
            Page::Check => "Draft my daily update",
            Page::Annotations => "Find my notes about a project",
            Page::Meetings
                if s.config.features.projects
                    && matches!(s.filter, Filter::Area(_) | Filter::Areas) =>
            {
                "Which projects went quiet?"
            }
            _ => "List my tasks",
        };
        (prompt, ask_all::SUGGESTIONS)
    }
}

const OPTIONS_KEY: &str = "ask-options";
const PICKER_KEY: &str = "ask-model-picker";
const PICKER_DEFAULT_KEY: &str = "ask-model-picker-default";
const PICKER_RECOVERY: &str = "ask-model-picker-recovery";

pub(super) enum PickerPage {
    Agents,
    Models(&'static str),
    Effort(&'static str, Option<String>),
}

#[derive(Default)]
struct AskMenu {
    rows: Vec<El>,
    agents: Option<El>,
}

impl AskMenu {
    fn item(&mut self, row: El) {
        self.rows.push(row);
    }

    fn section(&mut self, label: impl Into<String>, p: Palette) {
        self.rows
            .push(roles::META.line(label, p.faint).px(8.0).pt(6.0).pb(3.0));
    }
}

fn ask_menu_row(name: impl Into<String>, p: Palette, detail: Option<&str>) -> El {
    let row = super::kit::menu::choice_item(name.into(), detail, p).focus_highlight(p.chip);
    ask_menu_focus(row, p)
}

/// Keep long model IDs on one line and expose the full ID to assistive tech and tooltips.
fn ask_model_row(name: impl Into<String>, p: Palette, detail: &str) -> El {
    use crate::ui::kit::tokens::{Radius, Size, Space};
    let name = name.into();
    let text = col()
        .grow(1.0)
        .shrink()
        .min_w(Space::X0)
        .gap(Space::X1)
        .a11y_hidden()
        .child(roles::NAV.line(name.clone(), p.ink).key("label"))
        .child(roles::META.choice_name(detail, p.faint).key("description"));
    let entry = row()
        .role("menuitem")
        .label(name)
        .description(detail)
        .radius(corner(Radius::MENU_ITEM))
        .px(Space::X10)
        .py(Space::X5)
        .gap(Space::X9)
        .min_h(Size::ROW)
        .min_w(Space::X0)
        .items_center()
        .focusable(true)
        .no_focus_ring()
        .cursor(rune::Cursor::Pointer)
        .child(text);
    ask_menu_focus(entry, p).focus_highlight(p.chip)
}

fn ask_menu_focus(row: El, p: Palette) -> El {
    row.focus_fill(p.sel).focus_ring(2.0, -2.0, p.accent)
}

fn ask_menu_selection(row: El, p: Palette, checked: bool) -> El {
    let row = row
        .role("menuitemcheckbox")
        .checked(checked)
        .focus_selected(checked);
    if checked { row.fill(p.sel) } else { row }
}

fn ask_menu_checked(row: El, p: Palette, checked: bool) -> El {
    let row = ask_menu_selection(row, p, checked);
    row.children(checked.then(|| icons::draw(&icons::CHECK, icons::INLINE, p.soft).a11y_hidden()))
}

fn ask_menu_disabled(row: El) -> El {
    row.disabled(true).focusable(false).layer_opacity(0.5)
}

fn menu_scroll(k: &Kit, id: &str, rows: El) -> El {
    let scroll = rune_kit::popover::fit_scroll(rows);
    rune_kit::scroll_bar(k, id, "scroll", scroll)
        .w_full()
        .shrink()
        .min_h(0.0)
}

fn mount_ask_menu(
    s: &State,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    menu: AskMenu,
    (key, label, anchor, gutter): (&'static str, &'static str, &'static str, f32),
    close: fn(&mut State),
) {
    let motion = if s.ask_settings.reduced_motion.get() {
        Transition::none()
    } else {
        Transition::opacity().springs(pair::SNAP)
    };
    let return_to = OPTIONS_KEY;
    let preferred: f32 = if key == PICKER_KEY || key == OPTIONS_KEY {
        240.0
    } else {
        300.0
    };
    let width = preferred.min((s.app_w.get() - 16.0).max(0.0));
    let width = if menu.agents.is_some() { 424.0 } else { width };
    let rows = col()
        .padding(if key == OPTIONS_KEY { 6.0 } else { 4.0 })
        .items_stretch()
        .children(menu.rows)
        .instant_changes();
    let rows = if let Some(agents) = menu.agents {
        row()
            .items_stretch()
            .child(agents)
            .child(el().w(1.0).fill(p.line).a11y_hidden())
            .child(rows.grow(1.0).min_w(0.0))
    } else {
        rows
    };
    let surface = col()
        .key(format!("{key}-menu"))
        .w(width)
        .min_h(0.0)
        .role("menu")
        .label(label.to_owned())
        .focus_group()
        .radius(corner(10.0))
        .fill(p.raised)
        .child(menu_scroll(k, &format!("{key}-scroll-area"), rows))
        .shadow(8.0, 24.0, p.shadow)
        .box_shadow(Shadow {
            spread: 1.0,
            color: p.line,
            ..Shadow::default()
        })
        .anchored_fit(anchor, Side::Top, Align::End, gutter)
        .transition(motion)
        .token_motion(k.motion.overlay)
        .focus_return(return_to)
        .on_key(move |s, e, tx| {
            hide_toggle_key(s, e, tx)
                || match key {
                    PICKER_KEY => picker_key(s, e, tx),
                    _ if s.page() == Page::Chats => false,
                    _ => type_in_question(s, e, tx),
                }
        })
        .modal(true, close);
    layer.push(rune_kit::scrim(format!("{key}-scrim"), close).fill(rune::Color::TRANSPARENT));
    layer.push(surface);
}

fn prompts_open(s: &State) -> bool {
    use AskOptionsSection::Prompts;
    s.ask_settings.scope_open && matches!(s.ask_settings.options_section, Some(Prompts))
}

pub(super) fn mount_ask_menus(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) {
    // The no-agent branch does not build the options trigger.
    let chat = s.page() == Page::Chats;
    let anchor = if chat { "chat-composer" } else { "ask-pill" };
    let no_agent = !chat && no_agent(s, s.asks.contains_key(&s.ask_key()));
    if s.runner_open
        && !no_agent
        && (!s.ask_settings.connection.settings.enabled || local_picker::configured(s))
    {
        mount_ask_menu(
            s,
            k,
            p,
            layer,
            runner_choice(s, p),
            (PICKER_KEY, "Ask model", anchor, 8.0),
            close_model_picker_keep_refresh,
        );
    } else if s.ask_settings.scope_open && !no_agent {
        let placement = if prompts_open(s) {
            ("ask-prompts", "Saved prompts", anchor, 8.0)
        } else {
            (OPTIONS_KEY, "Ask options", anchor, 8.0)
        };
        mount_ask_menu(s, k, p, layer, options_choices(s, p), placement, |s| {
            s.ask_settings.scope_open = false;
        });
    }
}

const EMAIL_PROMPT: &str = "Follow-up email";

fn choose_prompt(s: &mut State, prompt: &str, tx: &mut Tx) {
    if prompt == EMAIL_PROMPT && s.selected.is_some() {
        s.question = rune::TextEdit::new(
            "Draft a short email about this meeting. Use only what was discussed and keep it ready to copy.",
        );
        keep_question_focus(s, tx);
    } else {
        submit(s, prompt, tx);
    }
}

fn prompt_list(s: &State) -> Vec<&'static str> {
    let (prompt, more) = prompts(s);
    std::iter::once(prompt)
        .chain(s.selected.is_some().then_some(EMAIL_PROMPT))
        .chain(more.iter().copied().filter(|p| *p != prompt))
        .collect()
}

fn ask_menu_separator(p: Palette) -> El {
    el().h(1.0).w_full().fill(p.line).my(4.0).a11y_hidden()
}

fn current_agent_name(s: &State) -> Option<&'static str> {
    let name = s.ask_runner_name()?;
    s.runners
        .iter()
        .find(|r| r.name == name)
        .map(core::ask_options::agent_name)
}

fn first_options_focus_key(s: &State) -> String {
    if s.ask_settings.connection.settings.enabled {
        let agent = if local_picker::configured(s) {
            "Local"
        } else {
            "Cloud"
        };
        return format!("{OPTIONS_KEY}-agent-{agent}");
    }
    if let Some(group) = picker_groups(s).first() {
        return format!("{OPTIONS_KEY}-agent-{}", group.0);
    }
    if let Some(name) = missing_agents(s).first() {
        return format!("{OPTIONS_KEY}-agent-{name}");
    }
    format!("{OPTIONS_KEY}-agent-Local")
}

/// The model choices. A saved connection answers every question while it is on, so the agents are
/// left out, and one that is not on this PC shows its host.
fn unified_model_rows(s: &State, p: Palette, menu: &mut AskMenu) {
    let connection = &s.ask_settings.connection.settings;
    if connection.enabled {
        if !local_picker::configured(s) {
            let host = connection
                .endpoint()
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned));
            menu.item(
                ask_menu_checked(
                    ask_menu_focus(
                        menu_row_base(
                            host.as_deref().unwrap_or("Connection"),
                            p,
                            None,
                            Some(icons::provider_mark(options_provider(s))),
                            None,
                        )
                        .gap(Space::X10)
                        .hover(p.chip)
                        .h(DOCK_BUTTON),
                        p,
                    ),
                    p,
                    true,
                )
                .key(format!("{OPTIONS_KEY}-agent-Cloud"))
                .autofocus()
                .on_press(|s: &mut State| {
                    s.ask_settings.scope_open = false;
                    s.open_connection_settings();
                }),
            );
        }
    } else {
        agent_rows(s, p, menu);
    }
    local_row(s, p, menu);
}

fn agent_rows(s: &State, p: Palette, menu: &mut AskMenu) {
    let active_agent = current_agent_name(s);
    let mut first = true;
    for (agent, runner, models, _) in picker_groups(s) {
        let checked = active_agent == Some(agent);
        let default_model = models.first().and_then(|(_, id)| id.clone());
        let provider = agent_provider(agent);
        let item = ask_menu_checked(
            ask_menu_focus(
                menu_row_base(agent, p, None, Some(icons::provider_mark(provider)), None)
                    .gap(Space::X10)
                    .hover(p.chip)
                    .h(DOCK_BUTTON),
                p,
            ),
            p,
            checked,
        )
        .key(format!("{OPTIONS_KEY}-agent-{agent}"));
        let item = if first {
            first = false;
            item.autofocus()
        } else {
            item
        };
        menu.item(item.on_press(move |s: &mut State, tx: &mut Tx| {
            s.ask_settings.scope_open = false;
            s.choose_ask_pick_with_feedback(runner.clone(), default_model.clone(), tx);
        }));
    }
    for agent in missing_agents(s) {
        let provider = agent_provider(agent);
        let item = ask_menu_focus(
            menu_row_base(
                agent,
                p,
                Some("Not installed"),
                Some(icons::provider_mark(provider)),
                None,
            )
            .gap(Space::X10)
            .hover(p.chip)
            .h(DOCK_BUTTON),
            p,
        )
        .key(format!("{OPTIONS_KEY}-agent-{agent}"))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.ask_settings.scope_open = false;
            open_model_picker(s, tx);
            open_picker_models(s, tx, agent, 0);
        });
        let item = if first {
            first = false;
            item.autofocus()
        } else {
            item
        };
        menu.item(item);
    }
}

fn local_row(s: &State, p: Palette, menu: &mut AskMenu) {
    let first = menu.rows.is_empty();
    let local_item = ask_menu_checked(
        ask_menu_focus(
            menu_row_base(
                "On this PC",
                p,
                None,
                Some(icons::provider_mark("local")),
                None,
            )
            .gap(Space::X10)
            .hover(p.chip)
            .h(DOCK_BUTTON),
            p,
        ),
        p,
        local_picker::configured(s),
    )
    .key(format!("{OPTIONS_KEY}-agent-Local"))
    .on_press(|s: &mut State, tx: &mut Tx| {
        s.ask_settings.scope_open = false;
        if s.ask_settings.connection.settings.enabled && !local_picker::configured(s) {
            s.open_connection_settings();
        } else {
            open_model_picker(s, tx);
            open_picker_models(s, tx, "Local", 0);
        }
    });
    let local_item = if first {
        local_item.autofocus()
    } else {
        local_item
    };
    menu.item(local_item);
}

fn options_choices(s: &State, p: Palette) -> AskMenu {
    use AskOptionsSection::{Mode, Prompts};
    let mut menu = AskMenu::default();
    let open = |section, first| {
        move |s: &mut State, tx: &mut Tx| {
            s.ask_settings.options_section = Some(section);
            tx.focus_when_shown(first, tx.by_keys());
        }
    };
    match s.ask_settings.options_section {
        Some(Prompts) => prompt_choices(s, p, &mut menu),
        Some(Mode) => menu.item(
            ask_menu_checked(ask_menu_row("Read only", p, None), p, true)
                .key("ask-options-read-only")
                .on_press(|s: &mut State| s.ask_settings.scope_open = false),
        ),
        None => {
            unified_model_rows(s, p, &mut menu);
            menu.item(ask_menu_separator(p));
            if s.page() != Page::Chats {
                menu.section("Ask about", p);
                scope_choices(s, p, &mut menu);
                menu.item(ask_menu_separator(p));
            }
            let model = ask_model_row("More models", p, &picker_label(s)).key("ask-options-model");
            let connected = s.ask_settings.connection.settings.enabled;
            menu.item(if connected && s.asks.contains_key(&s.ask_key()) {
                ask_menu_disabled(model)
            } else {
                model.on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.ask_settings.scope_open = false;
                    if connected && !local_picker::configured(s) {
                        s.open_connection_settings();
                    } else {
                        open_model_picker(s, tx);
                    }
                })
            });
            if s.page() == Page::Chats {
                return menu;
            }
            menu.item(
                ask_menu_row("Mode", p, Some("Read only"))
                    .key("ask-options-mode")
                    .on_press(open(Mode, "ask-options-read-only")),
            );
            let first_prompt = prompt_list(s)
                .first()
                .map(|prompt| format!("{OPTIONS_KEY}-prompt-{prompt}"))
                .unwrap_or_else(|| "ask-options-all-prompts".to_owned());
            menu.item(
                ask_menu_row("Prompts", p, Some("Saved prompts"))
                    .key("ask-options-prompts")
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.ask_settings.options_section = Some(Prompts);
                        tx.focus_when_shown(first_prompt.clone(), tx.by_keys());
                    }),
            );
            let history = ask_menu_row("History", p, Some("Past chats")).key("ask-options-history");
            menu.item(if s.saved.messages.is_empty() {
                ask_menu_disabled(history)
            } else {
                history.on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.ask_settings.scope_open = false;
                    s.thread_hidden = false;
                    keep_question_focus(s, tx);
                })
            });
        }
    }
    menu
}

fn open_prompt_library(s: &mut State, tx: &mut Tx) {
    s.ask_settings.scope_open = false;
    s.open_hex();
    s.hex.section = super::hex::Section::PromptLibrary;
    super::scene_scroll(s, "agent-instructions");
    let focus_key =
        if super::prompt_library::single_pane(s) && s.ai_notes.library.selected.is_some() {
            "prompt-back"
        } else {
            "prompt-row-meeting-summary"
        };
    tx.focus_when_shown(focus_key, tx.by_keys());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputMenuAction {
    Pick,
    Handled,
}

fn input_menu_key(
    e: &KeyEvent,
    index: &Cell<usize>,
    total: usize,
    enabled: bool,
    tab_picks: bool,
    dismissed: &Cell<bool>,
) -> Option<InputMenuAction> {
    if e.mods != rune::Mods::default() {
        return None;
    }
    match e.key {
        Key::Down if enabled => {
            index.set((index.get() + 1).min(total - 1));
            Some(InputMenuAction::Handled)
        }
        Key::Up if enabled => {
            index.set(index.get().saturating_sub(1));
            Some(InputMenuAction::Handled)
        }
        Key::Enter if enabled => Some(InputMenuAction::Pick),
        Key::Tab if enabled && tab_picks => Some(InputMenuAction::Pick),
        Key::Escape => {
            dismissed.set(true);
            Some(InputMenuAction::Handled)
        }
        _ => None,
    }
}

fn input_menu_width(s: &State) -> f32 {
    280.0_f32.min((s.app_w.get() - Space::X16).max(Space::X0))
}

fn input_menu_row(
    key: String,
    label: impl Into<String>,
    icon: &'static rune::Icon,
    ink: Color,
    active: bool,
    p: Palette,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let label = label.into();
    super::widgets::scope_list_row(label.clone(), "", None, icon, active, ink, p)
        .key(key)
        .label(label)
        .focus_selected(active)
        .fill(if active { p.sel } else { p.raised })
        .preserve_focus_on_press(true)
        .focusable(false)
        .on_press(on_press)
}

fn input_menu_surface(
    key: &'static str,
    label: &'static str,
    scroll: &str,
    rows: El,
    width: f32,
    k: &Kit,
    p: Palette,
) -> El {
    col()
        .key(key)
        .w(width)
        .min_h(Space::X0)
        .role("listbox")
        .label(label)
        .radius(corner(crate::ui::kit::tokens::Radius::NOTICE))
        .fill(p.raised)
        .child(menu_scroll(k, scroll, rows))
        .shadow(10.0, 28.0, p.shadow)
        .box_shadow(Shadow {
            spread: 1.0,
            color: p.line,
            ..Shadow::default()
        })
        .anchored_fit("ask-pill", Side::Top, Align::Start, Space::X8)
}

fn slash_query(text: &str) -> Option<&str> {
    text.strip_prefix('/')
}

const SLASH_PROMPTS: [&str; 4] = [
    EMAIL_PROMPT,
    "My tasks",
    "What did we decide?",
    "Prep my next meeting",
];

fn slash_icon(prompt: &str) -> &'static rune::Icon {
    match prompt {
        EMAIL_PROMPT => &icons::ANNOTATIONS,
        "My tasks" => &icons::LIST_TODO,
        "What did we decide?" => &icons::MESSAGE_SQUARE,
        "Prep my next meeting" => &icons::CALENDAR_CHECK,
        _ => &icons::PROMPTS,
    }
}

fn slash_matches(s: &State) -> Vec<&'static str> {
    let Some(query) = slash_query(&s.question.text) else {
        return Vec::new();
    };
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return SLASH_PROMPTS.to_vec();
    }
    SLASH_PROMPTS
        .into_iter()
        .chain(
            prompt_list(s)
                .into_iter()
                .filter(|prompt| !SLASH_PROMPTS.contains(prompt)),
        )
        .filter(|prompt| prompt.to_ascii_lowercase().contains(&needle))
        .collect()
}

fn slash_menu_open(s: &State) -> bool {
    s.question.focused
        && slash_query(&s.question.text).is_some()
        && !s.ask_scroll.slash_dismissed.get()
        && !no_agent(s, s.asks.contains_key(&s.ask_key()))
        && !s.runner_open
        && !s.ask_settings.scope_open
}

fn mount_slash_menu(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) {
    if slash_query(&s.question.text).is_none() {
        s.ask_scroll.slash_dismissed.set(false);
        s.ask_scroll.slash_index.set(0);
        return;
    }
    if !slash_menu_open(s) {
        return;
    }
    let matches = slash_matches(s);
    let total = if matches.is_empty() {
        1
    } else {
        matches.len() + 1
    };
    let selected = s.ask_scroll.slash_index.get().min(total - 1);
    s.ask_scroll.slash_index.set(selected);
    let mut rows = col().padding(Space::X6).items_stretch();
    if matches.is_empty() {
        rows = rows.child(
            roles::META
                .line("No matching prompts", p.faint)
                .key("ask-slash-empty")
                .role("status")
                .px(Space::X10)
                .py(Space::X6),
        );
    } else {
        for (idx, prompt) in matches.iter().copied().enumerate() {
            rows = rows.child(input_menu_row(
                format!("ask-slash-{idx}"),
                prompt,
                slash_icon(prompt),
                p.ink,
                idx == selected,
                p,
                move |s: &mut State, tx: &mut Tx| {
                    choose_prompt(s, prompt, tx);
                },
            ));
        }
    }
    rows = rows.child(ask_menu_separator(p));
    let lib_active = !matches.is_empty() && selected == matches.len();
    rows = rows.child(input_menu_row(
        "ask-slash-library".into(),
        "Prompt library",
        &icons::PROMPTS,
        p.soft,
        lib_active,
        p,
        |s: &mut State, tx: &mut Tx| {
            s.question.clear();
            open_prompt_library(s, tx);
        },
    ));
    layer.push(input_menu_surface(
        "ask-slash-menu",
        "Saved prompts",
        "ask-slash-scroll-area",
        rows,
        input_menu_width(s),
        k,
        p,
    ));
}

fn at_query(edit: &rune::TextEdit) -> Option<(usize, usize, &str)> {
    let (start_sel, end_sel) = edit.range();
    if start_sel != end_sel {
        return None;
    }
    let before = &edit.text[..end_sel];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(index, c)| index + c.len_utf8());
    let query = before[start..end_sel].strip_prefix('@')?;
    Some((start, end_sel, query))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AtScopeEntry {
    scope: AskScope,
    name: String,
    kind: Option<&'static str>,
    disambig: Option<String>,
}

impl AtScopeEntry {
    fn id(&self) -> Option<&str> {
        match &self.scope {
            AskScope::Project(id) | AskScope::Person(id) | AskScope::Team(id) => Some(id.as_str()),
            _ => None,
        }
    }

    fn display_name(&self) -> String {
        match &self.disambig {
            Some(hint) => format!("{} \u{b7} {hint}", self.name),
            None => self.name.clone(),
        }
    }

    fn a11y_label(&self) -> String {
        match self.kind {
            Some(kind) => format!("{}, {kind}", self.display_name()),
            None => self.name.clone(),
        }
    }

    fn icon(&self) -> &'static rune::Icon {
        match &self.scope {
            AskScope::AllMeetings => &icons::MEMORY,
            AskScope::Meeting(_) => &icons::MEETINGS,
            AskScope::Project(_) => &icons::FOLDER,
            AskScope::Person(_) => &icons::USER,
            AskScope::Team(_) => &icons::PEOPLE,
            _ => &icons::MEMORY,
        }
    }
}

fn short_id_hint(id: &str) -> String {
    let clean: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let tail: String = clean
        .chars()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if tail.is_empty() {
        id.chars().take(6).collect()
    } else {
        tail
    }
}

fn scoped_display_name(s: &State, scope: &AskScope) -> String {
    let ws = meetings_domain::PERSONAL_WORKSPACE_ID;
    match scope {
        AskScope::Project(id) => super::projects_page::project_entries(s)
            .into_iter()
            .find(|p| p.id == *id)
            .map(|p| p.name)
            .unwrap_or_else(|| "Deleted project".into()),
        AskScope::Person(id) => s
            .graph
            .people
            .get(id)
            .filter(|r| r.workspace_id == ws && !r.data.hidden)
            .map(|_| {
                s.graph
                    .person_names
                    .get(id)
                    .map(|r| r.data.display_name.trim())
                    .filter(|n| !n.is_empty())
                    .unwrap_or("Unnamed person")
                    .to_owned()
            })
            .unwrap_or_else(|| "Deleted person".into()),
        AskScope::Team(id) => s
            .graph
            .teams
            .get(id)
            .filter(|r| r.workspace_id == ws && !r.data.archived)
            .map(|r| r.data.name.trim())
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "Deleted team".into()),
        AskScope::AllMeetings => "All notes".into(),
        AskScope::Meeting(_) => "This meeting".into(),
        AskScope::Organization(id) => id.clone(),
        AskScope::None => "No scope".into(),
    }
}

fn scoped_choice_name(s: &State, scope: &AskScope) -> String {
    ask_scope_entries(s)
        .into_iter()
        .find(|entry| entry.scope == *scope)
        .map_or_else(
            || scoped_display_name(s, scope),
            |entry| entry.display_name(),
        )
}

fn at_menu_row(
    idx: usize,
    entry: &AtScopeEntry,
    active: bool,
    p: Palette,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    super::widgets::scope_list_row(
        entry.display_name(),
        entry.kind.unwrap_or_default(),
        None,
        entry.icon(),
        active,
        p.ink,
        p,
    )
    .key(format!("ask-at-{idx}"))
    .label(entry.a11y_label())
    .focus_selected(active)
    .fill(if active { p.sel } else { p.raised })
    .preserve_focus_on_press(true)
    .focusable(false)
    .on_press(on_press)
}

fn at_matches(s: &State) -> Vec<AtScopeEntry> {
    let Some((_, _, query)) = at_query(&s.question) else {
        return Vec::new();
    };
    let needle = query.trim().to_ascii_lowercase();
    ask_scope_entries(s)
        .into_iter()
        .filter(|entry| {
            needle.is_empty()
                || entry.name.to_ascii_lowercase().contains(&needle)
                || entry.display_name().to_ascii_lowercase().contains(&needle)
                || entry
                    .kind
                    .is_some_and(|k| k.to_ascii_lowercase().contains(&needle))
        })
        .collect()
}

fn at_menu_open(s: &State) -> bool {
    s.question.focused
        && at_query(&s.question).is_some()
        && !s.ask_scroll.at_dismissed.get()
        && slash_query(&s.question.text).is_none()
        && !s.companies.open
        && !no_agent(s, s.asks.contains_key(&s.ask_key()))
        && !s.runner_open
        && !s.ask_settings.scope_open
}

fn remove_at_query(s: &mut State) {
    let Some((mut start, caret)) = at_query(&s.question).map(|(start, caret, _)| (start, caret))
    else {
        return;
    };
    let mut end = s.question.text[caret..]
        .char_indices()
        .find(|(_, c)| c.is_whitespace())
        .map_or(s.question.text.len(), |(index, _)| caret + index);
    if end == s.question.text.len() && start > 0 {
        start -= s.question.text[..start]
            .chars()
            .next_back()
            .filter(|c| c.is_whitespace())
            .map_or(0, |c| c.len_utf8());
    } else {
        end += s.question.text[end..]
            .chars()
            .next()
            .filter(|c| c.is_whitespace())
            .map_or(0, |c| c.len_utf8());
    }
    s.question.set_selection(start, end);
    s.question.insert("");
}

fn pick_at_scope(s: &mut State, scope: AskScope, tx: &mut Tx) {
    remove_at_query(s);
    s.set_ask_target(scope);
    s.ask_scroll.at_index.set(0);
    s.ask_scroll.at_dismissed.set(false);
    keep_question_focus(s, tx);
}

fn mount_at_menu(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) {
    let query = at_query(&s.question);
    if !matches!(query, Some((0, _, _))) {
        s.ask_scroll.options_at_suffix.take();
    }
    if query.is_none() {
        s.ask_scroll.at_dismissed.set(false);
        s.ask_scroll.at_index.set(0);
        return;
    }
    if !at_menu_open(s) {
        return;
    }
    let matches = at_matches(s);
    let selected = if matches.is_empty() {
        0
    } else {
        s.ask_scroll.at_index.get().min(matches.len() - 1)
    };
    s.ask_scroll.at_index.set(selected);
    let mut rows = col().padding(Space::X6).items_stretch();
    if matches.is_empty() {
        rows = rows.child(
            roles::META
                .line("No matching scopes", p.faint)
                .key("ask-at-empty")
                .role("status")
                .px(Space::X10)
                .py(Space::X6),
        );
    } else {
        for (idx, entry) in matches.iter().enumerate() {
            let scope = entry.scope.clone();
            rows = rows.child(at_menu_row(
                idx,
                entry,
                idx == selected,
                p,
                move |s: &mut State, tx: &mut Tx| pick_at_scope(s, scope.clone(), tx),
            ));
        }
    }
    layer.push(input_menu_surface(
        "ask-at-menu",
        "Ask scopes",
        "ask-at-scroll-area",
        rows,
        input_menu_width(s),
        k,
        p,
    ));
}

fn prompt_choices(s: &State, p: Palette, menu: &mut AskMenu) {
    for prompt in prompt_list(s) {
        menu.item(
            ask_menu_row(prompt, p, None)
                .key(format!("{OPTIONS_KEY}-prompt-{prompt}"))
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.ask_settings.scope_open = false;
                    choose_prompt(s, prompt, tx);
                }),
        );
    }
    menu.item(
        ask_menu_row("All prompts", p, None)
            .key("ask-options-all-prompts")
            .on_press(open_prompt_library),
    );
}

fn scope_label(all: bool) -> &'static str {
    if all { "All notes" } else { "This meeting" }
}

fn current_scope_all(s: &State) -> bool {
    !(s.ask_current_live() || s.ask_meeting_id().is_some())
}

fn ask_scope_entries(s: &State) -> Vec<AtScopeEntry> {
    let mut entries = Vec::new();
    if s.selected.is_some() || s.live_scope_available() {
        entries.push(AtScopeEntry {
            scope: AskScope::Meeting(
                s.selected
                    .clone()
                    .unwrap_or_else(|| s.ask_settings.live_chat.clone()),
            ),
            name: "This meeting".into(),
            kind: None,
            disambig: None,
        });
    }
    for project in super::projects_page::project_entries(s) {
        entries.push(AtScopeEntry {
            scope: AskScope::Project(project.id),
            name: project.name,
            kind: Some("Project"),
            disambig: None,
        });
    }
    let ws = meetings_domain::PERSONAL_WORKSPACE_ID;
    let mut people: Vec<(String, String)> = s
        .graph
        .people
        .iter()
        .filter(|(id, r)| {
            r.workspace_id == ws
                && !r.data.hidden
                && s.graph.resolve_person_id(id) == ((*id).clone(), false)
        })
        .map(|(id, _)| {
            let name = s
                .graph
                .person_names
                .get(id)
                .map(|r| r.data.display_name.trim())
                .filter(|n| !n.is_empty())
                .unwrap_or("Unnamed person")
                .to_owned();
            (id.clone(), name)
        })
        .collect();
    people.sort_by(|a, b| {
        a.1.to_ascii_lowercase()
            .cmp(&b.1.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    for (id, name) in people {
        entries.push(AtScopeEntry {
            scope: AskScope::Person(id),
            name,
            kind: Some("Person"),
            disambig: None,
        });
    }
    let mut teams: Vec<(String, String)> = s
        .graph
        .teams
        .iter()
        .filter(|(_, r)| r.workspace_id == ws && !r.data.archived)
        .map(|(id, r)| (id.clone(), r.data.name.clone()))
        .collect();
    teams.sort_by(|a, b| {
        a.1.to_ascii_lowercase()
            .cmp(&b.1.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    for (id, name) in teams {
        entries.push(AtScopeEntry {
            scope: AskScope::Team(id),
            name,
            kind: Some("Team"),
            disambig: None,
        });
    }
    entries.push(AtScopeEntry {
        scope: AskScope::AllMeetings,
        name: "All notes".into(),
        kind: None,
        disambig: None,
    });
    let mut counts: std::collections::HashMap<(Option<&'static str>, String), usize> =
        std::collections::HashMap::new();
    for entry in &entries {
        if entry.kind.is_some() {
            *counts
                .entry((entry.kind, entry.name.to_ascii_lowercase()))
                .or_insert(0) += 1;
        }
    }
    for entry in &mut entries {
        if entry.kind.is_some()
            && counts
                .get(&(entry.kind, entry.name.to_ascii_lowercase()))
                .copied()
                .unwrap_or(0)
                > 1
            && let Some(id) = entry.id()
        {
            entry.disambig = Some(short_id_hint(id));
        }
    }
    entries
}

fn page_scope_all(s: &State) -> bool {
    !(s.selected.is_some() || s.live_scope_available())
}

fn scope_token_all(s: &State) -> Option<bool> {
    if s.active_scoped_ask().is_some() {
        return None;
    }
    let page = page_scope_all(s);
    let current = current_scope_all(s);
    (!s.companies.open && current != page).then_some(current)
}

fn open_scope_search(s: &mut State, tx: &mut Tx) {
    s.ask_settings.scope_open = false;
    if at_query(&s.question).is_none() || s.question.text.starts_with('/') {
        let prefix = if s.question.text.is_empty() {
            "@"
        } else {
            "@ "
        };
        s.question.set_selection(0, 0);
        s.question.insert(prefix);
        s.question.set_selection(1, 1);
        s.ask_scroll
            .options_at_suffix
            .replace(Some(s.question.text[1..].to_owned()));
    }
    s.ask_scroll.at_index.set(0);
    s.ask_scroll.at_dismissed.set(false);
    keep_question_focus(s, tx);
}

fn scope_choices(s: &State, p: Palette, menu: &mut AskMenu) {
    if !s.companies.open {
        let scoped = s.active_scoped_ask();
        let this = scoped.is_none() && (s.ask_current_live() || s.ask_meeting_id().is_some());
        if s.selected.is_some() || s.live_scope_available() {
            menu.item(
                ask_menu_checked(
                    ask_menu_focus(
                        menu_row("This meeting", p, None, Some(&icons::MEETINGS), None),
                        p,
                    ),
                    p,
                    this,
                )
                .key("ask-options-this-meeting")
                .gap(Space::X10)
                .h(DOCK_BUTTON)
                .on_press(|s: &mut State| s.set_ask_scope(false)),
            );
        }
        if let Some(scope) = scoped {
            let name = scoped_choice_name(s, scope);
            let kind = match scope {
                AskScope::Project(_) => Some("Project"),
                AskScope::Person(_) => Some("Person"),
                AskScope::Team(_) => Some("Team"),
                _ => None,
            };
            menu.item(
                ask_menu_checked(ask_menu_row(name, p, kind), p, true)
                    .key("ask-options-scoped")
                    .h(DOCK_BUTTON)
                    .on_press(|s: &mut State| s.ask_settings.scope_open = false),
            );
        }
        menu.item(
            ask_menu_checked(
                ask_menu_focus(
                    menu_row("All notes", p, None, Some(&icons::MEMORY), None),
                    p,
                ),
                p,
                scoped.is_none() && !this,
            )
            .key("ask-options-all-meetings")
            .gap(Space::X10)
            .h(DOCK_BUTTON)
            .on_press(|s: &mut State| s.set_ask_scope(true)),
        );
        if !no_agent(s, s.asks.contains_key(&s.ask_key())) {
            menu.item(
                ask_menu_focus(
                    menu_row("Something else", p, None, Some(&icons::SEARCH), Some("@")),
                    p,
                )
                .key("ask-options-something-else")
                .gap(Space::X10)
                .h(DOCK_BUTTON)
                .on_press(open_scope_search),
            );
        }
    } else {
        menu.item(
            ask_menu_checked(ask_menu_row("This company", p, None), p, true)
                .key("ask-options-this-company")
                .h(DOCK_BUTTON)
                .on_press(|s: &mut State| s.ask_settings.scope_open = false),
        );
    }
}

pub(super) fn close_model_picker(s: &mut State) {
    s.ask_settings.local_picker.invalidate();
    discard_runner_refresh(s);
    s.runner_open = false;
}

/// Escape/outside-click dismissal of the picker menu: close without discarding
/// a pending discovery, so its result still applies on the next poll
/// (poll_runner_refresh takes a finished result before discarding).
fn close_model_picker_keep_refresh(s: &mut State) {
    s.ask_settings.local_picker.invalidate();
    s.runner_open = false;
}

pub(super) fn discard_runner_refresh(s: &mut State) {
    s.ask_settings.runner_refresh.discard();
}

fn open_model_picker(s: &mut State, tx: &mut Tx) {
    close_model_picker(s);
    s.ask_settings.scope_open = false;
    s.ask_settings.picker_page = PickerPage::Agents;
    s.runner_open = true;
    if !local_picker::configured(s) {
        start_runner_refresh(s, tx);
    }
    tx.focus_when_shown(PICKER_DEFAULT_KEY, tx.by_keys());
}

#[cfg(test)]
pub(super) type RunnerProbe = std::sync::Arc<dyn Fn() -> discovery::Outcome + Send + Sync>;

// Real discovery runs as a child the worker can kill at its deadline. Unit tests stay in-process:
// their binary has no `--discover-runners`.
#[cfg(not(test))]
fn begin_discovery(
    s: &mut State,
    now: f64,
    wake: impl FnOnce() + Send + 'static,
) -> Result<Option<f64>, String> {
    let program = std::env::current_exe()
        .map_err(|error| format!("Could not start runner discovery: {error}"))?;
    let mut command = std::process::Command::new(program);
    command
        .arg("--discover-runners")
        .arg("--data-dir")
        .arg(core::state_dir());
    s.ask_settings
        .runner_refresh
        .start_child(now, command, wake)
}

#[cfg(test)]
fn begin_discovery(
    s: &mut State,
    now: f64,
    wake: impl FnOnce() + Send + 'static,
) -> Result<Option<f64>, String> {
    let probe = s.ask_settings.runner_probe.clone();
    let load = move || {
        probe.map_or_else(
            || super::discover_runners(discovery::snapshot()),
            |probe| probe(),
        )
    };
    s.ask_settings.runner_refresh.start(now, load, wake)
}

fn start_runner_refresh(s: &mut State, tx: &mut Tx) {
    let waker = s.waker.clone();
    match begin_discovery(s, tx.clock(), move || {
        if let Some(wake) = waker {
            wake();
        }
    }) {
        Ok(Some(deadline)) => {
            s.runner_error = None;
            tx.wake_at(deadline);
        }
        Ok(None) => {}
        Err(error) => s.apply_runner_discovery(Err(error)),
    }
}

pub(super) fn poll_runner_refresh(s: &mut State, tx: &mut Tx) -> bool {
    let visible = checking_runners(s) && !local_picker::configured(s);
    let defer = visible && tx.input_waiting();
    if defer {
        // Let queued input reach the picker before its focused row can disappear.
        tx.wake_after(std::time::Duration::ZERO);
    }
    let result = match s.ask_settings.runner_refresh.poll(tx.clock(), defer) {
        Some(discovery::Update::Finished(result)) => result,
        Some(discovery::Update::Restart) => {
            start_runner_refresh(s, tx);
            return true;
        }
        None => {
            if !visible {
                discard_runner_refresh(s);
            }
            return false;
        }
    };
    if !visible && result.is_err() {
        return false;
    }
    s.apply_runner_discovery(result);
    if let PickerPage::Models(agent) = s.ask_settings.picker_page
        && tx.focused() == Some(PICKER_RECOVERY)
        && s.runner_error.is_none()
        && picker_group(s, agent).is_some()
    {
        tx.focus_when_shown(model_key(0), tx.by_keys());
    }
    true
}

fn checking_runners(s: &State) -> bool {
    s.runner_open && s.ask_settings.runner_refresh.pending()
}

fn no_agent(s: &State, pending: bool) -> bool {
    !s.has_agent()
        && !pending
        && !s.launch_runners_pending
        && s.runner_error.is_none()
        && !checking_runners(s)
}

fn agent_provider(agent: &str) -> &'static str {
    match agent {
        "Claude Code" => "claude",
        "Codex" => "codex",
        "OpenCode" => "opencode",
        _ => "local",
    }
}

fn options_provider(s: &State) -> &'static str {
    let connection = &s.ask_settings.connection.settings;
    if connection.enabled {
        return match connection.endpoint() {
            Ok(url) if core::provider::is_local(&url) => "local",
            Ok(url) if url.host_str() == Some("openrouter.ai") => "openrouter",
            Ok(_) => "chat-completions",
            Err(_) => "auto",
        };
    }
    current_agent_name(s).map_or("auto", agent_provider)
}

pub(super) fn options_button(s: &State, p: Palette) -> El {
    let scope = if s.page() == Page::Chats {
        s.chats
            .active
            .as_ref()
            .map(|t| super::chats::scope_short_label(&t.meta.scope).to_owned())
            .unwrap_or_default()
    } else {
        scope_text(s)
    };
    let model = picker_label(s);
    let toggle = |s: &mut State, tx: &mut Tx| {
        s.ask_settings.scope_open = !s.ask_settings.scope_open;
        s.ask_settings.options_section = None;
        if s.ask_settings.scope_open {
            tx.focus_when_shown(first_options_focus_key(s), tx.by_keys());
        }
    };
    pressable(
        row().items_center().justify_center().child(
            icons::draw(
                icons::provider_mark(options_provider(s)),
                icons::ROW,
                p.soft,
            )
            .key("ask-options-provider")
            .a11y_hidden(),
        ),
    )
    .key(OPTIONS_KEY)
    .fill(if s.ask_settings.scope_open {
        p.sel
    } else {
        Color::TRANSPARENT
    })
    .label(format!("Ask model: {model}"))
    .description(scope.clone())
    .help(format!("{model} \u{b7} {scope}"))
    .help_above()
    .size(DOCK_BUTTON, DOCK_BUTTON)
    .radius(DOCK_BUTTON / 2.0)
    .hover(p.button_hover)
    .preserve_focus_on_press(true)
    .tab_always(true)
    .expanded(s.ask_settings.scope_open)
    .focus_ring(1.0, 0.0, p.line)
    .on_press(toggle)
    .on_key(move |s, event, tx| {
        if event.key != Key::Enter || event.mods != rune::Mods::default() {
            return false;
        }
        if !tx.key_repeat() {
            toggle(s, tx);
        }
        true
    })
}

fn short_model(s: &State) -> String {
    let connection = &s.ask_settings.connection.settings;
    if connection.enabled {
        let model = connection.model.trim();
        return if model.is_empty() {
            "Set up a model"
        } else {
            model
        }
        .into();
    }
    let name = s.ask_runner_name().unwrap_or("Choose a model");
    s.runners.iter().find(|r| r.name == name).map_or_else(
        || short_runner(name).to_owned(),
        |r| model_label(r, s.ask_model().as_deref()),
    )
}

/// "Claude Sonnet (answer only)" reads as "Sonnet": the picker stays small. What the
/// suffix said moves to a tooltip.
fn short_runner(name: &str) -> &str {
    let name = name.strip_prefix("Claude ").unwrap_or(name);
    name.strip_suffix(" (answer only)").unwrap_or(name)
}

/// A model's menu name; a helper that lists none shows its own name.
fn model_label(runner: &core::Runner, model: Option<&str>) -> String {
    model
        .map(|id| {
            core::ask_session::models(runner)
                .into_iter()
                .find(|m| m.id == id)
                .map_or_else(|| id.to_string(), |m| m.name)
        })
        .unwrap_or_else(|| short_runner(&runner.name).to_string())
}

/// What the picker's button says: the helper and model the next question uses. While an answer
/// runs and the choice has changed since it started, it says "Next answer: ...", so the
/// answer on screen is never mistaken for the new choice.
pub(super) fn picker_label(s: &State) -> String {
    if s.ask_settings.connection.settings.enabled {
        return short_model(s);
    }
    let current = choice_label(s, s.ask_runner_name(), s.ask_model().as_deref());
    if s.page() == Page::Chats {
        return if s.runners.iter().any(|r| {
            Some(r.name.as_str()) == s.ask_runner_name() && core::ask_options::supports_thinking(r)
        }) {
            format!("{current} · {}", s.ask_thinking().label())
        } else {
            current
        };
    }
    match s.asks.get(&s.ask_key()) {
        Some(run)
            if Some(run.runner.as_str()) != s.ask_runner_name() || run.model != s.ask_model() =>
        {
            format!("Next answer: {current}")
        }
        _ => current,
    }
}

/// "Codex \u{b7} GPT-6.1-Sol", or "Codex \u{b7} provider default" when no model is set.
pub(super) fn choice_label(s: &State, name: Option<&str>, model: Option<&str>) -> String {
    let Some(name) = name else {
        return "Choose a model".into();
    };
    let Some(runner) = s.runners.iter().find(|r| r.name == name) else {
        return name.to_string();
    };
    let agent = core::ask_options::agent_name(runner);
    match model {
        Some(id) => format!("{agent} \u{b7} {}", model_label(runner, Some(id))),
        None => format!("{agent} \u{b7} provider default"),
    }
}

fn picker_choice(name: &str, p: Palette, detail: Option<&str>, checked: bool) -> El {
    // The pointer can still be over a row when the options menu becomes the picker.
    let row = menu_row_base(name, p, detail, None, None).hover(p.chip);
    ask_menu_checked(ask_menu_focus(row, p), p, checked)
}

pub(super) fn picker_model_row(label: &str, p: Palette, chosen: bool) -> El {
    // Rune checks truncation on the help element itself. Let the row draw its label.
    let row = roles::NAV
        .choice_name(label, p.ink)
        .label(label)
        .h(30.0)
        .px(8.0)
        .py(5.0)
        .radius(corner(6.0))
        .focusable(true)
        .no_focus_ring()
        .hover(p.chip)
        .focus_within_flat();
    let row = ask_menu_selection(ask_menu_focus(row, p), p, chosen);
    if chosen {
        row.pr(32.0).child(
            icons::draw(&icons::CHECK, icons::INLINE, p.soft)
                .a11y_hidden()
                .pin(None, Some(8.0), Some(8.0), None),
        )
    } else {
        row
    }
}

fn picker_group(s: &State, agent: &str) -> Option<PickerGroup> {
    if agent == "Local" {
        return None;
    }
    picker_groups(s).into_iter().find(|group| group.0 == agent)
}

fn model_key(index: usize) -> String {
    format!("{PICKER_KEY}-model-{index}")
}

fn effort_key(level: Thinking) -> String {
    format!("{PICKER_KEY}-thinking-{}", level.label())
}

fn effort_index(group: &PickerGroup, model: Option<&str>) -> Option<usize> {
    group.3.then_some(())?;
    group.2.iter().position(|(_, id)| id.as_deref() == model)
}

fn open_picker_models(s: &mut State, tx: &mut Tx, agent: &'static str, index: usize) {
    s.ask_settings.picker_page = PickerPage::Models(agent);
    let key = if agent == "Local" {
        local_picker::FOCUS_KEY.to_owned()
    } else {
        s.ask_settings.local_picker.invalidate();
        picker_group(s, agent)
            .filter(|_| s.runner_error.is_none())
            .map_or_else(|| PICKER_RECOVERY.to_owned(), |_| model_key(index))
    };
    tx.focus_when_shown(key, tx.by_keys());
}

fn picker_back(s: &mut State, tx: &mut Tx) -> bool {
    let agent = match &s.ask_settings.picker_page {
        PickerPage::Effort(agent, id) => {
            let agent = *agent;
            let index = picker_group(s, agent).and_then(|g| effort_index(&g, id.as_deref()));
            if let Some(index) = index {
                open_picker_models(s, tx, agent, index);
                return true;
            }
            agent
        }
        PickerPage::Models(agent) => *agent,
        PickerPage::Agents => return false,
    };
    s.ask_settings.local_picker.invalidate();
    s.ask_settings.picker_page = PickerPage::Agents;
    tx.focus_when_shown(format!("{PICKER_KEY}-agent-{agent}"), tx.by_keys());
    true
}

fn picker_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.mods != rune::Mods::default() {
        return false;
    }
    match (&s.ask_settings.picker_page, &e.key) {
        (_, Key::Left | Key::Backspace) => return picker_back(s, tx),
        (PickerPage::Effort(..), Key::Text(key)) => {
            let level = match key.as_str() {
                "1" => Thinking::Low,
                "2" => Thinking::Medium,
                "3" => Thinking::High,
                _ => return false,
            };
            tx.focus_when_shown(effort_key(level), true);
        }
        _ => return false,
    }
    true
}

fn picker_press(row: El, key: Key, press: impl Fn(&mut State, &mut Tx) + Clone + 'static) -> El {
    row.on_press(press.clone()).on_key(move |s, e, tx| {
        if e.key != key || e.mods != rune::Mods::default() {
            return false;
        }
        press(s, tx);
        true
    })
}

fn picker_agents(s: &State, p: Palette, selected: Option<&str>) -> AskMenu {
    let overridden = if s.ask_live_meeting() {
        s.ask_settings.meeting_override.is_some()
    } else {
        s.ask_settings.pick.is_some()
    };
    let mut menu = AskMenu::default();
    let local = local_picker::configured(s);
    let default = if local {
        picker_label(s)
    } else {
        let (default_runner, default_model) = super::ask_settings::default_choice(s);
        choice_label(s, default_runner.as_deref(), default_model.as_deref())
    };
    let auto = picker_choice("Auto", p, Some(&default), !overridden);
    let auto = if overridden {
        auto
    } else {
        auto.focus_within_flat()
    };
    let initial = selected.is_none();
    let auto = if initial { auto.autofocus() } else { auto };
    menu.item(
        auto.key(PICKER_DEFAULT_KEY)
            .child(icons::draw(icons::provider_mark("auto"), 16.0, p.soft).a11y_hidden())
            .on_press(|s: &mut State, tx: &mut Tx| s.choose_ask_default_with_feedback(tx)),
    );
    if checking_runners(s) && s.runner_found.is_empty() {
        menu.item(
            roles::META
                .wrap("Checking for agents…", p.soft)
                .px(8.0)
                .py(4.0)
                .role("status"),
        );
    }
    let mut agents = Vec::new();
    if !local {
        agents.extend(picker_groups(s).into_iter().map(|g| (g.0, None)));
        agents.extend(
            missing_agents(s)
                .into_iter()
                .map(|name| (name, Some("Not installed"))),
        );
    }
    agents.push(("Local", Some(local_picker::agent_detail(s))));
    for (agent, detail) in agents {
        let provider = agent_provider(agent);
        let mut item = ask_menu_focus(
            menu_row_base(agent, p, detail, Some(icons::provider_mark(provider)), None)
                .hover(p.chip)
                .child(icons::draw(&icons::CHEVRON_RIGHT, 12.0, p.faint).a11y_hidden()),
            p,
        );
        if selected == Some(agent) {
            item = item.fill(p.sel);
        }
        let item = item.key(format!("{PICKER_KEY}-agent-{agent}"));
        menu.item(picker_press(item, Key::Right, move |s, tx| {
            open_picker_models(s, tx, agent, 0)
        }));
    }
    menu
}

fn runner_choice(s: &State, p: Palette) -> AskMenu {
    let (agent, effort) = match &s.ask_settings.picker_page {
        PickerPage::Agents => return picker_agents(s, p, None),
        PickerPage::Models(agent) => (*agent, None),
        PickerPage::Effort(agent, model) => (*agent, Some(model)),
    };
    let mut menu = AskMenu::default();
    let group = picker_group(s, agent).filter(|_| s.runner_error.is_none());
    if group.is_some() && checking_runners(s) {
        menu.section("Checking for agents…", p);
    }
    if let Some((model, group)) = effort.zip(group.as_ref())
        && let Some(index) = effort_index(group, model.as_deref())
    {
        menu.section(format!("Effort for {}", group.2[index].0), p);
        let current = s.ask_thinking();
        let details = ["Quick answers", "Speed and care", "More time to check"];
        for (level, detail) in Thinking::ALL.into_iter().zip(details) {
            let model = model.clone();
            let selected = level == current;
            let fill = if selected { p.sel } else { p.button_hover };
            menu.item(
                picker_choice(level.label(), p, Some(detail), selected)
                    .focus_within_flat()
                    .hover(fill)
                    .focus_fill(fill)
                    .key(effort_key(level))
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        if checking_runners(s) || s.runner_error.is_some() {
                            return;
                        }
                        let Some(group) = picker_group(s, agent)
                            .filter(|g| effort_index(g, model.as_deref()).is_some())
                        else {
                            open_picker_models(s, tx, agent, 0);
                            return;
                        };
                        s.choose_ask_pick_with_feedback(group.1, model.clone(), tx);
                        if level != s.ask_thinking() {
                            s.set_ask_thinking(level);
                        }
                    }),
            );
        }
        menu.item(picker_back_row("Back to models", p));
        menu.section("1–3 Jump · Enter Apply", p);
        return menu;
    }
    if s.app_w.get() >= 456.0 {
        menu.agents = Some(
            col()
                .w(166.0)
                .padding(4.0)
                .role("menu")
                .label("Agents")
                .focus_group()
                .children(picker_agents(s, p, Some(agent)).rows),
        );
    } else {
        menu.item(picker_back_row("Back to agents", p));
    }
    menu.section(format!("{agent} models"), p);
    if agent == "Local" {
        menu.rows.extend(local_picker::rows(s, p));
    } else if let Some((_, runner, models, thinks)) = group {
        let current = s.ask_model();
        for (index, (label, id)) in models.into_iter().enumerate() {
            let chosen = s.ask_runner_name() == Some(runner.as_str()) && current == id;
            #[cfg(test)]
            let label = dock_tests::MODEL_LABELS
                .get()
                .get(index)
                .copied()
                .map_or(label, str::to_owned);
            let row = picker_model_row(&label, p, chosen);
            let row = if thinks {
                picker_press(row, Key::Text("e".into()), move |s, tx| {
                    s.ask_settings.picker_page = PickerPage::Effort(agent, id.clone());
                    tx.focus_when_shown(effort_key(s.ask_thinking()), tx.by_keys());
                })
            } else {
                let runner = runner.clone();
                row.on_press(move |s: &mut State, tx: &mut Tx| {
                    if !checking_runners(s) && s.runner_error.is_none() {
                        s.choose_ask_pick_with_feedback(runner.clone(), id.clone(), tx);
                    }
                })
            };
            menu.item(row.key(model_key(index)).autofocus());
        }
        if thinks {
            menu.section("E Effort · ← Back", p);
        }
    } else {
        let (message, color) = if checking_runners(s) {
            ("Checking for agents…", p.soft)
        } else if let Some(error) = &s.runner_error {
            (error.as_str(), p.warn)
        } else {
            (
                "This agent is unavailable. Check that it is installed.",
                p.warn,
            )
        };
        let status = roles::META.wrap(message, color).px(8.0).py(4.0);
        menu.item(status.role("status"));
        menu.item(
            ask_menu_row("Try again", p, None)
                .key(PICKER_RECOVERY)
                .autofocus()
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    start_runner_refresh(s, tx);
                    open_picker_models(s, tx, agent, 0);
                }),
        );
        menu.item(
            ask_menu_row("Use Auto", p, None)
                .key(format!("{PICKER_KEY}-use-auto"))
                .on_press(|s: &mut State, tx: &mut Tx| s.choose_ask_default_with_feedback(tx)),
        );
    }
    menu
}

fn missing_agents(s: &State) -> Vec<&'static str> {
    // Helpers that are not installed stay listed, marked, so a missing one is not a mystery.
    let mut missing: Vec<&str> = s
        .runners
        .iter()
        .filter(|r| !s.runner_found.contains(&r.name))
        .map(core::ask_options::agent_name)
        .filter(|agent| {
            !s.runners.iter().any(|r| {
                s.runner_found.contains(&r.name) && core::ask_options::agent_name(r) == *agent
            })
        })
        .collect();
    missing.sort_unstable();
    missing.dedup();
    missing
}

fn picker_back_row(label: &str, p: Palette) -> El {
    ask_menu_row(label, p, None)
        .key(format!("{PICKER_KEY}-back"))
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            picker_back(s, tx);
        })
}

pub(super) const DOCK_BUTTON: f32 = 32.0;
/// Gap between the floating recording capsule and the Ask bar beside it.
const CAPSULE_GAP: f32 = Space::X12;
pub(super) const FADE_CLEAR: f32 = 190.0;

const TOKEN_H: f32 = Space::X20 + Space::X4;
const TOKEN_CLOSE: f32 = Space::X20;
const TOKEN_CHROME: f32 = Space::X8 + Space::X4 + Space::X20 + Space::X4;

fn scope_token(s: &State, p: Palette, max_width: f32) -> Option<El> {
    let scope = if let Some(scoped) = s.active_scoped_ask() {
        scoped_choice_name(s, scoped)
    } else {
        scope_label(scope_token_all(s)?).to_owned()
    };
    let label = format!("@{scope}");
    let close_label = format!("Remove {scope} scope");
    let text_width = (max_width - TOKEN_CHROME).max(Space::X32);
    let close = pressable(
        row()
            .size(TOKEN_CLOSE, TOKEN_CLOSE)
            .center()
            .child(icons::draw(&icons::X, icons::INLINE, p.soft).a11y_hidden()),
    )
    .key("ask-scope-token-clear")
    .role("button")
    .label(close_label.clone())
    .help(close_label)
    .radius(TOKEN_CLOSE / 2.0)
    .hover(p.chip)
    .preserve_focus_on_press(true)
    .focusable(false)
    .on_press(|s: &mut State, tx: &mut Tx| {
        s.set_ask_scope(page_scope_all(s));
        keep_question_focus(s, tx);
    });
    Some(
        row()
            .key("ask-scope-token")
            .role("group")
            .label(format!("Ask scope: {scope}"))
            .h(TOKEN_H)
            .max_w(max_width)
            .shrink()
            .pl(Space::X8)
            .pr(Space::X4)
            .gap(Space::X4)
            .items_center()
            .radius(crate::ui::kit::tokens::Radius::CARD)
            .fill(p.sel)
            .child(
                roles::NAV
                    .medium()
                    .line(label, p.ink)
                    .max_w(text_width)
                    .a11y_hidden(),
            )
            .child(close),
    )
}

fn scope_text(s: &State) -> String {
    if s.companies.open {
        "This company".into()
    } else if let Some(scope) = s.active_scoped_ask() {
        scoped_display_name(s, scope)
    } else {
        scope_label(current_scope_all(s)).into()
    }
}

/// The single source for the Ask input's placeholder and accessibility label, matching
/// the scope `send_question` and `all_context` actually send.
fn ask_context_label(s: &State) -> String {
    if s.companies.open {
        s.companies
            .selected
            .as_ref()
            .and_then(|id| s.orgs.orgs.get(&s.orgs.resolve_org_id(id).0))
            .map(|org| org.data.name.trim())
            .filter(|name| !name.is_empty())
            .map(|name| format!("Ask about {name}"))
            .unwrap_or_else(|| "Ask about this company".into())
    } else if let Some(scope) = s.active_scoped_ask() {
        format!("Ask about {}", scoped_display_name(s, scope))
    } else if s.ask_current_live() || s.ask_meeting_id().is_some() {
        "Ask about this meeting".into()
    } else if s.on_memory() {
        "Ask about Memory".into()
    } else {
        "Ask anything".into()
    }
}

pub(super) fn card_open(s: &State) -> bool {
    s.ask_open || !s.question.text.trim().is_empty()
}

/// Whether `thread` would draw a panel above the dock: a saved message, a running
/// answer, or a saved error for this scope, while Ask itself is not hidden.
pub(super) fn thread_shown(s: &State) -> bool {
    if s.ask_hidden {
        return false;
    }
    let id = s.ask_key();
    !s.saved.messages.is_empty()
        || ask_pending(s, &id)
        || s.ask_errors.contains_key(&id)
        || s.unsaved_answer(&id).is_some()
}

/// Where the reader left the Ask thread. The thread mounts again on every page, so the place is
/// kept here, for one conversation at a time.
struct ThreadPlace {
    key: ThreadKey,
    y: f32,
    /// The reader scrolled to the end, so the thread opens at its end even if it has grown.
    end: bool,
}

/// The Ask scope, its chat and that chat's first message.
type ThreadKey = (String, Option<String>, Option<String>);

fn thread_key(s: &State) -> ThreadKey {
    (
        s.ask_key(),
        s.active_scoped_thread_id().map(str::to_string),
        s.saved.messages.first().and_then(|m| m.id.clone()),
    )
}

fn keep_thread_place(s: &State, list: El) -> El {
    let place = s.ask_scroll.thread.clone();
    let key = thread_key(s);
    list.chain_scroll_offset(move |at| {
        if at.source == rune::ScrollSource::None {
            return;
        }
        let (y, max) = (at.offset[1], at.max[1]);
        let mut place = place.borrow_mut();
        let by_reader = at.source != rune::ScrollSource::Programmatic;
        let was_end = place.as_ref().is_some_and(|p| p.end && p.key == key);
        *place = Some(ThreadPlace {
            key: key.clone(),
            y,
            end: max > 0.0 && y >= max - 1.0 && (by_reader || was_end),
        });
    })
    .on_mount(|s: &mut State, tx: &mut Tx| {
        if s.pending_thread.is_some() {
            return;
        }
        let key = thread_key(s);
        match &*s.ask_scroll.thread.borrow() {
            Some(place) if place.key == key && place.end => {
                tx.scroll_to_bottom_instant("thread-scroll");
            }
            Some(place) if place.key == key && place.y > 0.0 => {
                tx.scroll_to_instant("thread-scroll", 0.0, place.y);
            }
            _ => {}
        }
    })
}

#[derive(Default)]
pub(super) struct DockScroll {
    thread: Rc<RefCell<Option<ThreadPlace>>>,
    slash_index: Cell<usize>,
    slash_dismissed: Cell<bool>,
    at_index: Cell<usize>,
    at_dismissed: Cell<bool>,
    options_at_suffix: RefCell<Option<String>>,
}

pub(super) fn forget_thread_place(s: &State) {
    s.ask_scroll.thread.take();
}

/// Where focus goes when the menus close because the card renders its no-agent branch:
/// whichever control that branch builds (`ask-open` when the setup prompt shows, else
/// the recheck button).
fn no_agent_focus_key(s: &State) -> &'static str {
    if super::ai_notes::setup_visible(s) && !s.ai_notes.ask_setup_open {
        "ask-open"
    } else {
        "ask-recheck"
    }
}

const VOICE_INPUT_AVAILABLE: bool = false;

static MICROPHONE: rune::Icon = rune::Icon {
    name: "ask-microphone",
    view: 24.0,
    body: r#"<rect x="9" y="3.5" width="6" height="11" rx="3" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};

// A disabled child cannot receive a press. Catch it before it hits the composer.
fn keep_disabled_press(container: El) -> El {
    container
        .preserve_focus_on_press(true)
        .on_press(|_: &mut State| {})
        .focusable(false)
}

fn microphone(p: Palette) -> El {
    keep_disabled_press(col()).child(
        super::widgets::icon_button(&MICROPHONE, "Microphone", "ask-mic", ButtonRole::Ghost, p)
            .size(DOCK_BUTTON, DOCK_BUTTON)
            .radius(DOCK_BUTTON / 2.0)
            .help("Voice input is unavailable in Ask")
            .help_above()
            .disabled(true)
            .focusable(false),
    )
}

fn action(s: &State, p: Palette, pending: bool, empty: bool) -> El {
    let motion = motion_policy(s);
    let slot = col()
        .key("ask-action")
        .size(DOCK_BUTTON, DOCK_BUTTON)
        .shrink()
        .motion(motion.card);
    let replace = Transition::blur_replace().springs(pair::SNAP);
    let quiet = Palette {
        button_fill: p.chip,
        button_ink: p.ink,
        button_primary_hover: p.button_hover,
        button_primary_pressed: p.button_pressed,
        ..p
    };
    if pending {
        let run = s.asks.get(&s.ask_key());
        let stopping = run.is_some_and(|r| r.cancel.stopped());
        let who = run.map_or("the answer", |r| short_runner(&r.runner));
        return slot.child(
            super::widgets::icon_button(
                &super::icons::STOP,
                "Stop",
                "ask-stop",
                super::widgets::ButtonRole::Primary,
                quiet,
            )
            .help(format!("Stop {who}"))
            .help_above()
            .size(DOCK_BUTTON, DOCK_BUTTON)
            .radius(DOCK_BUTTON / 2.0)
            .focus_ring(1.0, 1.0, p.faint)
            .preserve_focus_on_press(true)
            .transition(replace)
            .opacity_motion(SNAP)
            .dim(if stopping { 0.5 } else { 1.0 })
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.stop_ask();
                keep_question_focus(s, tx);
            }),
        );
    }
    // A stable key keeps the action's existing paint transition and keyboard target.
    let send = super::widgets::icon_button(
        &icons::ARROW_UP,
        "Ask (Enter)",
        "ask-send",
        super::widgets::ButtonRole::Primary,
        if empty {
            Palette {
                button_ink: p.faint,
                ..quiet
            }
        } else {
            p
        },
    )
    .size(DOCK_BUTTON, DOCK_BUTTON)
    .radius(DOCK_BUTTON / 2.0)
    .focus_ring(1.0, 1.0, p.faint)
    .preserve_focus_on_press(true)
    .help("Send")
    .help_above()
    .transition(replace)
    // Eligibility is synchronous; only the paint catches up.
    .motion(motion.paint);
    if empty {
        slot.child(send.disabled(true).inert())
    } else {
        slot.child(send.on_press(|s: &mut State, tx: &mut rune::Tx| {
            let q = s.question.text.clone();
            submit(s, &q, tx);
        }))
    }
}

/// While hidden the dock mounts no pill, prompt row or thread. The same corner keeps a
/// compact Show button (beside the live recording pill, when there is one) that sits in
/// the layout instead of covering the page.
fn hidden_bar(s: &State, p: Palette, lead: Option<El>, gutter: f32, bottom_inset: f32) -> El {
    let show = quiet_button("Show Ask", "ask-show", p)
        .label("Show Ask")
        .help("Show Ask (Ctrl+J)")
        .help_above()
        .preserve_focus_on_press(true)
        .on_press(|s: &mut State, tx: &mut rune::Tx| s.toggle_ask_hidden(tx));
    let capsule_gap = if lead.is_some() && s.app_w.get() - super::nav::width(s) >= 600.0 {
        CAPSULE_GAP
    } else {
        Space::X8
    };
    let bar = row()
        .key("ask-hidden-bar")
        .w_full()
        .items_center()
        .justify_end()
        .gap(capsule_gap)
        .children(lead)
        .child(show);
    let stack = col()
        .key("ask-stack")
        .w_full()
        .items_end()
        .px(gutter)
        .gap(6.0)
        .child(bar);
    place(s, stack, bottom_inset)
}

/// The recording pill alone, pinned to the bottom corner where the Ask bar
/// sits, for pages that mount no Ask bar (Settings).
pub(super) fn recording_dock(s: &State, p: Palette) -> Option<El> {
    let lead = super::live::parts_control(s, p)?;
    let bar = row()
        .key("ask-bar-row")
        .w_full()
        .items_center()
        .justify_end()
        .child(lead);
    let stack = col()
        .key("ask-stack")
        .w_full()
        .items_end()
        .px(16.0)
        .child(bar);
    Some(
        col()
            .key("ask-overlay")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .items_center()
            .pb(SAVED_MEETING_ASK_INSET)
            .child(stack.min_h(0.0).shrink()),
    )
}

/// Pinned to the bottom of the meeting pane or the home page, over what is behind it.
/// The recording pill rides beside the bar on every page (issue 1175, rule 3),
/// gated on a live session, a selected meeting or the recorder running so idle
/// pages neither build it nor read a meeting file for it.
pub fn overlay(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let lead = super::live::parts_control(s, p);
    overlay_at(s, k, p, layer, lead, None, None)
}

/// The bar with room for more: `lead` sits beside the pill, and
/// `above` floats over the thread. The live page puts its recording pill and transcript here.
pub fn overlay_with(
    s: &State,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    lead: Option<El>,
    above: Option<El>,
) -> El {
    overlay_at(s, k, p, layer, lead, above, None)
}

pub(super) struct ReadingPlacement {
    pub gutter: f32,
    pub yield_thread: bool,
}

const SAVED_MEETING_ASK_INSET: f32 = 20.0;
const STACK_GAP: f32 = 6.0;
/// The space the next-step pill keeps above what the dock draws, as on the live page.
const ABOVE_GAP: f32 = Space::X10;
/// The page stops this far above a dock that sits below it, so its last visible line is never
/// cut against the pill. A window too short to spare it gives the room to the page.
const PAGE_CLEARANCE: f32 = Space::X10;
const CLEARANCE_MIN_WINDOW: f32 = 600.0;

pub(super) fn reading_overlay(
    s: &State,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    lead: Option<El>,
    placement: ReadingPlacement,
) -> El {
    let above = super::live::generate_pill_in_stack(s, p);
    overlay_at(s, k, p, layer, lead, above, Some(placement))
}

fn overlay_at(
    s: &State,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    lead: Option<El>,
    above: Option<El>,
    reading: Option<ReadingPlacement>,
) -> El {
    if s.ask_hidden {
        let bottom_inset = if reading.is_some() || s.on_live() {
            SAVED_MEETING_ASK_INSET
        } else if s.companies.open {
            0.0
        } else if s.selected.is_some() {
            8.0
        } else {
            14.0
        };
        let gutter = if let Some(placement) = &reading {
            placement.gutter
        } else if s.companies.open {
            0.0
        } else if s.selected.is_some() && !s.meeting_ui.tabs {
            super::meeting::gutter(s)
        } else {
            16.0
        };
        return hidden_bar(s, p, lead, gutter, bottom_inset);
    }
    let id = s.ask_key();
    let pending = ask_pending(s, &id);
    let pane_width = s.app_w.get() - super::nav::width(s);
    let compact = pane_width < 600.0;
    let page = s.page();
    // Check and Memory mount Ask across the page. Tasks and tabbed Meetings mount it in the list.
    let pane = pane_layout(
        pane_width,
        s.pane_h.get(),
        compact,
        matches!(page, Page::Check | Page::Memory) && pane_open(s),
    );
    let ask_width = if reading.is_some() {
        READING_COLUMN
    } else if page == Page::Home {
        ORDINARY_ASK_WIDTH.min((pane_width - 2.0 * super::meeting::PHONE_SIDE).max(0.0))
    } else {
        pane.ask.width
    };
    let gutter = if let Some(placement) = &reading {
        placement.gutter
    } else if s.companies.open {
        0.0
    } else if s.selected.is_some() && !s.meeting_ui.tabs {
        super::meeting::gutter(s)
    } else {
        16.0
    };
    let stack_width = COLUMN.max(ask_width) + 2.0 * gutter;
    let (stack_width, detail_width) = pane
        .list
        .zip(pane.detail)
        .map_or((stack_width, 0.0), |(list, detail)| {
            (stack_width.min(list.width), detail.width)
        });
    let mut stack = col()
        .key("ask-stack")
        .w_full()
        .max_w(stack_width)
        .mr(detail_width)
        .px(gutter)
        .gap(STACK_GAP);
    if s.back.is_some()
        && !(s.selected.is_some()
            && !s.meeting_ui.tabs
            && s.meeting_tab == meeting::Tab::Transcript)
    {
        stack = stack.child(
            row().w_full().justify_end().child(
                super::widgets::button(
                    if s.returns_to_answer() {
                        "\u{2039} Back to your answer"
                    } else {
                        "\u{2191} Back to the summary point"
                    },
                    "back-to-summary",
                    super::widgets::ButtonRole::Primary,
                    p,
                )
                .on_press(|s: &mut State, tx: &mut rune::Tx| s.go_back(tx)),
            ),
        );
    }
    if let Some(panel) = above {
        stack = stack.child(
            panel
                .max_w(ask_width)
                .self_center()
                .mb(ABOVE_GAP - STACK_GAP),
        );
    }
    if let Some(mut panel) = thread(s, k, &id, p) {
        if reading.is_some() {
            panel = panel.max_w(READING_COLUMN);
        }
        if s.selected.is_some() && !s.meeting_ui.tabs && !s.on_live() {
            let mut slot = col().key("ask-thread-slot").w_full();
            if reading
                .as_ref()
                .is_some_and(|placement| placement.yield_thread)
            {
                // Keep the scroll node mounted so closing the transcript restores its offset.
                slot = slot.h(0.0);
                panel = panel
                    .pin(Some(0.0), Some(0.0), Some(0.0), None)
                    .opacity(0.0)
                    .inert();
            }
            panel = slot.child(panel);
        }
        stack = stack.child(panel);
    }
    if let Some(notice) = &s.ask_settings.fallback_notice {
        stack = stack.child(
            roles::META
                .wrap(notice, p.soft)
                .key("ask-fallback-notice")
                .role("status")
                .w_full()
                .px(14.0)
                .py(8.0)
                .radius(corner(10.0))
                .fill(p.card)
                .border(1.0, p.line),
        );
    }
    let no_agent = no_agent(s, pending);
    let open = !no_agent && card_open(s);
    let empty = s.question.text.trim().is_empty();
    let paused_live = s.on_live()
        && s.live
            .as_ref()
            .is_some_and(|l| l.phase == super::live::Phase::Paused);
    let lead_width = if lead.is_none() {
        0.0
    } else if paused_live || s.selected.is_some() {
        125.0
    } else {
        80.0
    };
    let compact_lead = compact && lead.is_some();
    let (left, right, gap) = if no_agent {
        let left = if lead.is_some() {
            Space::X8
        } else {
            Space::X16
        };
        (left, Space::X8, Space::X8)
    } else if compact_lead {
        (Space::X8, Space::X8, Space::X4)
    } else if compact {
        (Space::X16, Space::X8, Space::X4)
    } else if lead.is_some() {
        (Space::X8, Space::X8, Space::X8)
    } else {
        (20.0, 8.0, 4.0)
    };
    let show_mic = VOICE_INPUT_AVAILABLE && open && empty && !pending;
    let mic_room = if show_mic { DOCK_BUTTON + gap } else { 0.0 };
    let editor_min = if compact_lead {
        let field_overhead = left + right + 3.0 * gap + DOCK_BUTTON + mic_room;
        let room = ask_width.min(pane_width - 2.0 * gutter) - lead_width - field_overhead;
        (room - DOCK_BUTTON).clamp(0.0, 90.0)
    } else {
        0.0
    };
    let lead_room = if lead.is_some() {
        lead_width + gap
    } else {
        0.0
    };
    let input_room = ask_width.min(pane_width - 2.0 * gutter)
        - left
        - right
        - lead_room
        - mic_room
        - 2.0 * (gap + DOCK_BUTTON);
    let motion = motion_policy(s);
    let field = row()
        .key("ask-field")
        .h(ASK_HEIGHT)
        .items_center()
        .gap(gap)
        .pl(left)
        .pr(right)
        .motion(motion.card);
    let wrap = col()
        .key("ask-wrap")
        .w_full()
        .max_w(ask_width)
        .self_center()
        .radius(ASK_HEIGHT / 2.0)
        .motion(motion.card);
    let pill = col()
        .key("ask-pill")
        .w_full()
        .radius(crate::ui::kit::tokens::Radius::ASK)
        .pixel_snap(false);
    let dock = col().key("ask-controls").self_stretch();
    let bottom_inset = if reading.is_some() || s.on_live() {
        SAVED_MEETING_ASK_INSET
    } else if s.companies.open {
        0.0
    } else if s.selected.is_some() {
        8.0
    } else {
        14.0
    };
    mount_ask_menus(s, k, p, layer);
    mount_slash_menu(s, k, p, layer);
    mount_at_menu(s, k, p, layer);
    if no_agent {
        let field = field.children(lead);
        let field = if super::ai_notes::setup_visible(s) && !s.ai_notes.ask_setup_open {
            field.child(
                super::widgets::action("Ask anything", p)
                    .key("ask-open")
                    .h(DOCK_BUTTON)
                    .on_press(|s: &mut State| s.ai_notes.ask_setup_open = true),
            )
        } else {
            let status = if s.agents_rechecked {
                "Still no AI tool"
            } else {
                "No AI tool found"
            };
            field.child(roles::CONTROL.line(status, p.ink).grow(1.0))
                .child(
                    super::widgets::action("Check again", p)
                        .key("ask-recheck")
                        .h(DOCK_BUTTON)
                        .description("Ask works with Claude Code, Codex or OpenCode. Meeting summaries need Claude Code.")
                        .help("If you just installed an AI tool, check again or restart Sidenote.")
                        .on_press(|s: &mut State| s.refresh_ai_notes()),
                )
        };
        let pill = pill
            .fill(p.card)
            .border(1.0, p.line)
            .shadow(2.0, 12.0, p.shadow)
            .child(field);
        let dock = dock.child(wrap.child(pill));
        return place(s, stack.child(dock), bottom_inset);
    }
    let mut ask_label = ask_context_label(s);
    let input_style = || roles::control_style(rune::TextStyle::new(13.5, 400.0).lh(20.0));
    let token_width = (input_room.max(0.0) / 3.0).min(ORDINARY_ASK_WIDTH / 4.0);
    let scoped = s.active_scoped_ask();
    let has_token = scoped.is_some() || scope_token_all(s).is_some();
    let fits = |label: &str, room: f32| {
        rune::text::measure_line_metrics(label, input_style(), Some(room.max(1.0))).len() == 1
    };
    let room = input_room - Space::X12;
    let (pill, input_token) = if has_token && !fits(&ask_label, room - token_width) {
        if !fits(&ask_label, room) {
            ask_label = match scoped {
                Some(AskScope::Project(_)) => "Ask about this project",
                _ => "Ask here",
            }
            .into();
        }
        let token_row = row()
            .w_full()
            .pl(left)
            .pr(right)
            .pt(Space::X8)
            .children(scope_token(s, p, input_room.max(0.0)));
        (pill.child(token_row), None)
    } else {
        (pill, scope_token(s, p, token_width))
    };
    let placeholder =
        if lead.is_some() && (s.ask_current_live() || has_token) && !fits(&ask_label, room) {
            "Ask here"
        } else {
            ask_label.as_str()
        };
    let input = TextInput::new(&s.question)
        .plain()
        .placeholder(format!("\u{2009}{placeholder}"))
        .label(ask_label)
        .height(DOCK_BUTTON)
        .animate_edit_layout()
        .text_style(input_style())
        .on_line_edit(|s: &mut State| &mut s.question)
        .on_change(|s: &mut State, tx| {
            if at_menu_open(s) {
                s.ask_scroll.at_index.set(0);
                tx.scroll_into_view_in("ask-at-scroll-area", "ask-at-0");
            }
            if slash_menu_open(s) {
                s.ask_scroll.slash_index.set(0);
                tx.scroll_into_view_in("ask-slash-scroll-area", "ask-slash-0");
            }
        })
        .on_submit(|s: &mut State, tx| {
            let q = s.question.text.clone();
            submit(s, &q, tx);
        })
        .on_key(|s: &mut State, e: &KeyEvent, tx: &mut Tx| {
            if e.key == Key::Backspace
                && e.mods == rune::Mods::default()
                && (s.active_scoped_ask().is_some() || scope_token_all(s).is_some())
                && s.question.range() == (0, 0)
            {
                s.set_ask_scope(page_scope_all(s));
                return true;
            }
            if at_menu_open(s) {
                let matches = at_matches(s);
                if let Some(action) = input_menu_key(
                    e,
                    &s.ask_scroll.at_index,
                    matches.len(),
                    !matches.is_empty(),
                    true,
                    &s.ask_scroll.at_dismissed,
                ) {
                    if action == InputMenuAction::Pick {
                        let selected = s.ask_scroll.at_index.get().min(matches.len() - 1);
                        pick_at_scope(s, matches[selected].scope.clone(), tx);
                    } else if e.key == Key::Escape
                        && let Some(suffix) = s.ask_scroll.options_at_suffix.take()
                        && matches!(at_query(&s.question), Some((0, _, _)))
                        && s.question
                            .text
                            .trim_start_matches(|c: char| !c.is_whitespace())
                            == suffix
                    {
                        remove_at_query(s);
                        keep_question_focus(s, tx);
                    } else if matches!(e.key, Key::Up | Key::Down) {
                        let selected = s.ask_scroll.at_index.get();
                        tx.scroll_into_view_in("ask-at-scroll-area", format!("ask-at-{selected}"));
                    }
                    return true;
                }
            }
            if slash_menu_open(s) {
                let matches = slash_matches(s);
                let total = if matches.is_empty() {
                    1
                } else {
                    matches.len() + 1
                };
                if let Some(action) = input_menu_key(
                    e,
                    &s.ask_scroll.slash_index,
                    total,
                    !matches.is_empty(),
                    false,
                    &s.ask_scroll.slash_dismissed,
                ) {
                    if action == InputMenuAction::Pick {
                        let selected = s.ask_scroll.slash_index.get().min(total - 1);
                        if selected < matches.len() {
                            choose_prompt(s, matches[selected], tx);
                        } else {
                            s.question.clear();
                            open_prompt_library(s, tx);
                        }
                    } else if matches!(e.key, Key::Up | Key::Down) {
                        let selected = s.ask_scroll.slash_index.get();
                        let key = if selected == matches.len() {
                            "ask-slash-library".into()
                        } else {
                            format!("ask-slash-{selected}")
                        };
                        tx.scroll_into_view_in("ask-slash-scroll-area", key);
                    }
                    return true;
                }
            }
            if e.key != Key::Escape {
                return false;
            }
            if s.ask_settings.scope_open {
                s.ask_settings.scope_open = false;
            } else if s.runner_open {
                close_model_picker(s);
                s.ask_settings.thinking_open = false;
            } else {
                tx.blur();
            }
            true
        });
    let input = match input_token {
        Some(token) => input.leading(token),
        None => input,
    };
    let input = input.build(k).key("ask-input").grow(1.0).min_w(editor_min);
    let stack = stack.children(s.runner_error.as_ref().map(|error| {
        roles::META
            .wrap(format!("Could not load Ask models. {error}"), p.warn)
            .role("alert")
    }));
    let error = s.ask_errors.contains_key(&id);
    let pill = if error {
        pill.border(1.0, p.warn)
    } else {
        pill.focus_within_ring(1.5, -1.5, p.accent)
            .focus_within_flat()
    };
    let field = field
        .children(lead)
        .child(input)
        .children(show_mic.then(|| microphone(p)))
        .child(options_button(s, p))
        .child(action(s, p, pending, empty));
    let pill = pill
        .fill(p.card)
        .shadow(2.0, 12.0, p.shadow)
        .hover(if open { p.card } else { p.chip })
        .motion(motion.card)
        .child(field);
    let wrap = wrap
        .on_press(|_: &mut State, tx: &mut rune::Tx| tx.focus("ask-input", false))
        .child(pill);
    place(s, stack.child(dock.child(wrap)), bottom_inset)
}

fn place(s: &State, stack: El, bottom_inset: f32) -> El {
    let overlay = if s.on_live() {
        col()
            .key("ask-overlay")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .items_center()
            .child(stack.min_h(0.0).shrink())
    } else if !s.companies.open && (s.selected.is_none() || !s.meeting_ui.tabs) {
        let floating_notes = s.page() == Page::Meetings && s.selected.is_none() && !s.on_live();
        col()
            .key("ask-overlay")
            .w_full()
            .min_h(0.0)
            .shrink()
            .items_center()
            .pt(
                if !floating_notes && s.app_h.get() >= CLEARANCE_MIN_WINDOW {
                    PAGE_CLEARANCE
                } else {
                    0.0
                },
            )
            .child(stack.min_h(0.0).shrink())
    } else if s.companies.open {
        col().key("company-ask").w_full().min_w(0.0).child(stack)
    } else {
        col()
            .key("ask-overlay")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .items_center()
            .child(stack)
    };
    overlay.on_key(hide_toggle_key).pb(bottom_inset)
}

#[cfg(test)]
mod meeting_agent_tests {
    use super::*;
    #[test]
    fn local_endpoint_failure_shows_recovery_before_the_known_metrics() {
        use sidenote::core::provider::{Metrics, Settings};

        crate::test_paths::isolate();
        let mut state = State::new();
        state.app_w.set(360.0);
        let id = state.ask_key();
        state
            .ask_errors
            .insert(id.clone(), "Endpoint failed".into());
        let connection = &mut state.ask_settings.connection;
        connection.settings = Settings {
            enabled: true,
            ..Settings::local()
        };
        connection
            .labels
            .insert(id.clone(), connection.settings.label());
        connection.metrics.insert(
            id,
            Metrics {
                total_ms: 750,
                completion_tokens: Some(0),
                ..Metrics::default()
            },
        );
        let mut runtime = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                overlay(s, &super::super::theme::kit(&p), p, &mut Vec::new())
            },
            (360.0, 900.0),
            rune::Env::default(),
        );
        runtime.frame(0.0);
        let elements = runtime.elements();
        let by_key = |key| elements.iter().find(|e| e.key.as_deref() == Some(key));
        let retry = by_key("ask-connection-recovery-0").unwrap();
        assert_eq!(retry.label.as_deref(), Some("Try again with Local"));
        assert!(by_key("ask-connection-recovery-1").is_none());
        let settings = by_key("ask-connection-recovery-2").unwrap();
        let details = by_key("ask-endpoint-details").unwrap();
        assert!(by_key("ask-endpoint-timing").is_none());
        let [x, y, w, h] = details.rect;
        runtime.pointer_down(x + w / 2.0, y + h / 2.0);
        runtime.pointer_up(x + w / 2.0, y + h / 2.0);
        runtime.frame(0.0);
        let opened = runtime.elements();
        let metrics = opened
            .iter()
            .find(|e| e.key.as_deref() == Some("ask-endpoint-timing"))
            .unwrap();
        assert!(retry.rect[1] + retry.rect[3] <= metrics.rect[1]);
        assert!(settings.rect[1] + settings.rect[3] <= metrics.rect[1]);
        assert_eq!(
            metrics.text.as_deref(),
            Some("Total 0.75s \u{b7} 0 output tokens")
        );
    }

    #[test]
    fn catalog_names_replace_ids_and_unknown_ids_remain_unchanged() {
        let runner =
            serde_json::from_str::<Vec<core::Runner>>(include_str!("../../default-runners.json"))
                .unwrap()
                .into_iter()
                .find(|r| r.name == "Codex")
                .unwrap();
        assert_eq!(model_label(&runner, Some("gpt-6.1-terra")), "GPT-6.1 Terra");
        assert_eq!(
            model_label(&runner, Some("unlisted-custom-model")),
            "unlisted-custom-model"
        );
    }
    #[test]
    fn company_scope_offers_only_the_current_company() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.companies.open = true;
        let mut menu = AskMenu::default();
        scope_choices(&state, super::super::theme::palette(false), &mut menu);
        assert_eq!(menu.rows.len(), 1);
    }

    #[test]
    fn options_provider_mark_follows_the_explicit_pick() {
        crate::test_paths::isolate();
        let mut state = State::new();
        let runners: Vec<core::Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        state.runner_found = runners.iter().map(|r| r.name.clone()).collect();
        state.runners = runners;
        state.ask_settings.connection.settings.enabled = false;

        state.runner = None;
        assert_eq!(options_provider(&state), "auto");
        state.ask_settings.pick = Some(("Codex".into(), Some("gpt-6.1-terra".into())));
        assert_eq!(options_provider(&state), "codex");
        state.ask_settings.pick = None;
        assert_eq!(options_provider(&state), "auto");
        state.runner = Some("Codex".into());
        assert_eq!(options_provider(&state), "codex");
        state.ask_settings.connection.settings = core::provider::Settings::openrouter();
        state.ask_settings.connection.settings.enabled = true;
        assert_eq!(options_provider(&state), "openrouter");
        state.ask_settings.connection.settings.base_url = core::provider::LOCAL_URL.into();
        assert_eq!(options_provider(&state), "local");
        state.ask_settings.connection.settings.base_url.clear();
        assert_eq!(options_provider(&state), "auto");
    }

    #[test]
    fn warming_and_started_turn_have_one_distinct_status() {
        let mut run = AskRun::stand_in("Codex", &[], 14);
        run.starting_codex = true;
        run.turn_started = false;
        assert_eq!(
            status(&run),
            ("Starting Codex\u{2026}".to_owned(), "status")
        );
        run.starting_codex = false;
        run.turn_started = true;
        assert!(status(&run).0.starts_with("Thinking,"));
    }

    #[test]
    fn ask_tab_order_visits_more_prompts_and_history_and_reverses() {
        crate::test_paths::isolate();
        let mut state = State::new();
        let runners: Vec<core::Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        state.runner_found = runners.iter().map(|r| r.name.clone()).collect();
        state.runners = runners;
        state.ask_open = true;
        state.thread_hidden = true;
        state.question = rune::TextEdit::new("");
        state.question.focused = true;
        state.saved.messages.push(core::Message {
            role: "user".into(),
            text: "hi".into(),
            ..Default::default()
        });
        let mut runtime = rune::Runtime::new(
            state,
            |s: &State, _| {
                let p = super::super::theme::palette(true);
                col()
                    .child(
                        el().key("before-ask")
                            .role("button")
                            .label("Before")
                            .size(80.0, 24.0)
                            .focusable(true),
                    )
                    .child(overlay(
                        s,
                        &super::super::theme::kit(&p),
                        p,
                        &mut Vec::new(),
                    ))
                    .child(
                        el().key("after-ask")
                            .role("button")
                            .label("After")
                            .size(80.0, 24.0)
                            .focusable(true),
                    )
            },
            (1280.0, 900.0),
            rune::Env::default(),
        );
        runtime.frame(0.0);
        let elements = runtime.elements();
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("ask-chip-row")),
            "prompt chip row must not render above the pill"
        );
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("ask-more-prompts")
                    && e.key.as_deref() != Some("ask-history")),
            "prompt and history buttons belong inside the model menu"
        );

        let focused_key = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.focused)
                .and_then(|e| e.key)
        };
        let shift_tab = KeyEvent {
            key: Key::Tab,
            mods: rune::Mods {
                shift: true,
                ..rune::Mods::default()
            },
        };
        let tab = KeyEvent {
            key: Key::Tab,
            mods: rune::Mods::default(),
        };

        runtime.update(|_, tx| tx.focus("before-ask", true));
        runtime.frame(0.0);
        let mut forward = vec!["before-ask".to_owned()];
        for _ in 0..12 {
            runtime.key(tab.clone());
            runtime.frame(0.0);
            let key =
                focused_key(&runtime).unwrap_or_else(|| panic!("focus dropped after {forward:?}"));
            let done = key == "after-ask";
            forward.push(key);
            if done {
                break;
            }
        }
        assert_eq!(
            forward.last().map(String::as_str),
            Some("after-ask"),
            "Tab from History must reach next control: {forward:?}"
        );
        let pos = |target: &str| {
            forward
                .iter()
                .position(|k| k == target)
                .unwrap_or_else(|| panic!("forward Tab skipped {target}: {forward:?}"))
        };
        let toggle_pos = pos("ask-toggle");
        let clear_pos = pos("ask-clear");
        let input_pos = pos("input");
        let options_pos = pos("ask-options");
        assert!(
            toggle_pos < clear_pos && clear_pos < input_pos && input_pos < options_pos,
            "Tab order violated: {forward:?}"
        );

        let mut backward = vec!["after-ask".to_owned()];
        for _ in 0..12 {
            runtime.key(shift_tab.clone());
            runtime.frame(0.0);
            let key = focused_key(&runtime)
                .unwrap_or_else(|| panic!("focus dropped while reversing after {backward:?}"));
            let done = key == "before-ask";
            backward.push(key);
            if done {
                break;
            }
        }
        backward.reverse();
        assert_eq!(
            backward, forward,
            "Shift+Tab must be exact reverse of forward Tab"
        );
    }

    #[test]
    fn ask_options_model_row_truncates_256_byte_id_to_one_line() {
        let model_id = format!("provider/{}", "m".repeat(247));
        assert_eq!(model_id.len(), 256);
        let text_system = rune::text::TextSystem::new(
            super::super::theme::fonts(),
            (super::super::theme::SANS, "Inter"),
        );
        let mut runtime = rune::Runtime::with_text(
            model_id.clone(),
            |id: &String, _| {
                let p = super::super::theme::palette(false);
                col().child(
                    col().key("model-menu").w(200.0).child(
                        ask_model_row("Model", p, id)
                            .key("ask-options-model")
                            .h(42.0),
                    ),
                )
            },
            (240.0, 200.0),
            rune::Env::default(),
            text_system,
        );
        runtime.frame(0.0);
        let elements = runtime.elements();
        let menu = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("model-menu"))
            .unwrap();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("ask-options-model"))
            .unwrap();
        let desc = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("description"))
            .unwrap();
        assert_eq!(row.label.as_deref(), Some("Model"));
        assert_eq!(row.description.as_deref(), Some(model_id.as_str()));
        assert_eq!(desc.help.as_deref(), Some(model_id.as_str()));
        assert_eq!(
            menu.rect[2], 200.0,
            "menu container widened beyond 200 px: {:?}",
            menu.rect
        );
        assert!(
            row.rect[2] <= menu.rect[2] + 0.5,
            "row overflowed width: row={:?} menu={:?}",
            row.rect,
            menu.rect
        );
        assert_eq!(row.rect[3], 42.0, "row height changed: {:?}", row.rect);
        assert!(
            desc.rect[3] <= 18.0,
            "long model id wrapped past one line: {:?}",
            desc.rect
        );
        assert!(
            desc.rect[0] + desc.rect[2] <= row.rect[0] + row.rect[2] + 0.5,
            "description overflowed row horizontally: desc={:?} row={:?}",
            desc.rect,
            row.rect
        );
        assert!(
            desc.rect[1] + desc.rect[3] <= row.rect[1] + row.rect[3] + 0.5,
            "description overflowed row vertically: desc={:?} row={:?}",
            desc.rect,
            row.rect
        );
    }

    #[test]
    fn citation_links_put_the_meeting_title_on_one_line() {
        for raw in crate::ui::list::BROKEN_TITLES {
            assert_eq!(short_title(raw), "Supplier catch up", "{raw:?}");
        }
    }
}

#[cfg(test)]
mod stream_split_tests {
    use super::stream_split;

    #[test]
    fn splits_before_the_last_paragraph() {
        let text = "First para.\n\nSecond para.\n\nThird still arriving";
        assert_eq!(
            stream_split(text),
            Some(text.len() - "Third still arriving".len())
        );
    }

    #[test]
    fn refuses_constructs_that_continue_across_the_break() {
        assert_eq!(stream_split("```\ncode\n\nmore code"), None);
        assert_eq!(stream_split("Intro.\n\n> quoted tail"), None);
        assert_eq!(stream_split("Intro.\n\n| a | b |"), None);
        assert_eq!(stream_split("Intro.\n\n- item tail"), None);
        assert_eq!(stream_split("Intro.\n\n3. third item"), None);
        assert_eq!(stream_split("| a |\n|---|\n| 1 |\n\ntail text"), None);
    }

    #[test]
    fn refuses_no_break_and_empty_tail() {
        assert_eq!(stream_split("only one paragraph"), None);
        assert_eq!(stream_split("para.\n\n"), None);
        assert_eq!(stream_split(""), None);
    }
}
