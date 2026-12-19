use super::*;
use crate::ui::{
    kit::{motion, tokens::Space},
    widgets::{ButtonRole, WIDE_WIDTH, button, panel_frame},
};

/// The page shell shrinks when the inspector opens. Keep measuring the unsplit pane.
pub(super) fn wide() -> bool {
    rune::memo::layout_with("notes-split", |rect| rect[2] >= WIDE_WIDTH)
        .unwrap_or_else(shell_is_wide)
}

pub(super) fn view(s: &State, p: Palette) -> Option<El> {
    let id = s.notes_inspector.clone()?;
    let m = s.meetings.iter().find(|m| m.id == id)?;
    let date = m.started.map(|t| {
        t.with_timezone(&chrono::Local)
            .format("%b %e, %Y")
            .to_string()
    });
    let duration = m.minutes.map(|n| format!("{n} min"));
    let when = date
        .into_iter()
        .chain(duration)
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    let open = s
        .tasks
        .all
        .iter()
        .filter(|t| !t.done && t.meeting_id == id)
        .map(|t| t.index)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let decisions = m.points().filter(|point| point.kind == "decided").count();
    let counts = format!(
        "{} \u{b7} {}",
        plural(open, "open task", "open tasks"),
        plural(decisions, "decision", "decisions")
    );
    let top = row()
        .w_full()
        .items_center()
        .px(Space::X16)
        .py(Space::X8)
        .child(roles::TITLE.line("Note", p.ink).grow(1.0))
        .child(
            quiet_button("Close", "notes-inspector-close", p)
                .on_press(|s: &mut State| s.notes_inspector = None),
        );
    let people = attendees(m);
    let lead = m
        .summary
        .context
        .iter()
        .find(|line| !line.trim().is_empty());
    let body = col()
        .w_full()
        .px(Space::X16)
        .gap(Space::X12)
        .child(
            roles::GROUP
                .wrap(flat(&m.title), p.ink)
                .key("notes-inspector-title"),
        )
        .children((!when.is_empty()).then(|| roles::META.wrap(when, p.faint)))
        .children((!people.is_empty()).then(|| roles::SMALL.wrap(people, p.ink)))
        .children(lead.map(|line| roles::READ.wrap(flat(line), p.ink)))
        .child(roles::META.wrap(counts, p.faint));
    let foot = row().px(Space::X16).py(Space::X12).child(
        button("Open note", "notes-inspector-open", ButtonRole::Primary, p)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| s.select(&id, tx)),
    );
    Some(
        panel_frame(
            "notes-inspector",
            top,
            ask::detail_scroll(s, body, "notes-inspector-scroll", false),
            foot,
            p,
        )
        .transition(motion::drawer()),
    )
}
