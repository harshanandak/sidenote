use super::*;
use kit::tokens::{Size, Space};
fn cancel(s: &mut State) {
    let slot = &mut s.screen_recording;
    if let Some((stamp, view)) = slot.current()
        && matches!(view.state, Phase::Choosing { .. })
    {
        slot.send(stamp, Press::Cancel);
    }
}

fn keep(s: &mut State) {
    s.screen_recording.discard = None;
}

pub(super) fn confirm(s: &mut State, stamp: Stamp) {
    let slot = &mut s.screen_recording;
    if slot.discard == Some(stamp) {
        slot.discard = None;
        if let Some((_, view)) = slot.current()
            && !view.stopping
            && matches!(view.state, Phase::Starting(_) | Phase::Recording { .. })
        {
            slot.send(stamp, Press::DiscardConfirmed);
        }
    }
}

pub(in crate::ui) fn overlay(s: &State, p: Palette, layer: &mut Vec<El>) {
    let slot = &s.screen_recording;
    let Some((stamp, view)) = slot.current() else {
        return;
    };
    if let Some(drawn) = slot.discard {
        let title = "Discard this screen recording?";
        kit::dialog::dialog(
            ("screen-confirm", title, "screen-discard"),
            [
                roles::SECTION.wrap(title, p.ink),
                row()
                    .justify_end()
                    .gap(Space::X8)
                    .child(widgets::quiet_button("Cancel", "screen-keep", p).on_press(keep))
                    .child(
                        button(
                            "Discard",
                            "screen-confirm-discard",
                            ButtonRole::Destructive,
                            p,
                        )
                        .on_press(move |s: &mut State| confirm(s, drawn)),
                    ),
            ],
            keep,
            p,
            layer,
        );
        return;
    }
    let Phase::Choosing {
        sources, mic_block, ..
    } = &view.state
    else {
        return;
    };
    let mut rows = col().w_full();
    let mut selected = None;
    for source in sources {
        if matches!(source.kind, Kind::Area(_)) && !view.can.area {
            continue;
        }
        let id = source.id;
        let chosen = slot.choice == Some(id);
        if chosen {
            selected = Some(id);
        }
        let mut item = widgets::menu_row(&source.label, p, None, None, None)
            .key(format!("screen-source-{}", id.0))
            .min_w(Space::X0)
            .w_full()
            .on_press(move |s: &mut State| {
                if s.screen_recording.matches(stamp) {
                    s.screen_recording.choice = Some(id);
                }
            });
        if chosen {
            item = item.fill(p.chip).child(roles::meta("Selected", p));
        }
        rows = rows.child(item);
    }
    let mic = slot.mic && mic_block.is_none();
    let mut body = vec![
        roles::SECTION.wrap("Record the screen", p.ink),
        col()
            .key("screen-sources")
            .w_full()
            .min_h(Space::X0)
            .min_w(Space::X0)
            .max_h(Size::ROW * 4.0)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(rows),
    ];
    if let Some(reason) = mic_block {
        body.push(roles::READ.wrap(reason, p.soft));
    } else {
        body.push(
            row()
                .items_center()
                .child(roles::READ.line("Microphone", p.ink).grow(1.0))
                .child(
                    kit::switch::switch(mic, p)
                        .key("screen-mic")
                        .label("Microphone")
                        .on_press(move |s: &mut State| {
                            if s.screen_recording.matches(stamp) {
                                s.screen_recording.mic = !mic;
                            }
                        }),
                ),
        );
    }
    for reason in [
        view.warning.as_ref(),
        view.can.record.as_ref().err(),
        slot.error.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        body.push(roles::READ.wrap(reason, p.warn));
    }
    let allowed = view.can.record.is_ok() && selected.is_some();
    body.push(
        row()
            .justify_end()
            .gap(Space::X8)
            .child(
                widgets::quiet_button("Cancel", "screen-cancel", p).on_press(
                    move |s: &mut State| {
                        s.screen_recording.send(stamp, Press::Cancel);
                    },
                ),
            )
            .child(
                button("Record", "screen-record", ButtonRole::Primary, p)
                    .on_press(move |s: &mut State| {
                        if allowed && let Some(id) = selected {
                            s.screen_recording.send(stamp, Press::Record(id, mic));
                        }
                    })
                    .button_disabled(!allowed),
            ),
    );
    kit::dialog::dialog(
        ("screen-picker", "Record the screen", &slot.trigger),
        body,
        cancel,
        p,
        layer,
    );
}

pub(in crate::ui) fn bar(s: &State, p: Palette) -> Option<El> {
    let slot = &s.screen_recording;
    let (stamp, view) = slot.current()?;
    let mut strip = col()
        .key("screen-bar")
        .w_full()
        .px(Space::X8)
        .gap(Space::X4);
    let actions = row().items_center().gap(Space::X8);
    let dismiss = || {
        button("Dismiss", "screen-dismiss", ButtonRole::Ghost, p).on_press(move |s: &mut State| {
            s.screen_recording.send(stamp, Press::Dismiss);
        })
    };
    if view.stopping || matches!(view.state, Phase::Starting(_) | Phase::Recording { .. }) {
        let seconds = match view.state {
            Phase::Recording { elapsed_ms, .. } => elapsed_ms / 1000,
            Phase::Starting(_) => 0,
            _ => slot.elapsed,
        };
        let mut line = actions
            .child(
                el().size(Space::X8, Space::X8)
                    .radius(Space::X4)
                    .fill(p.danger)
                    .key("screen-dot")
                    .label("Recording"),
            )
            .child(
                roles::READ
                    .line(format!("{}:{:02}", seconds / 60, seconds % 60), p.ink)
                    .grow(1.0),
            );
        if view.stopping {
            line = line.child(roles::meta("Stopping…", p));
        } else {
            line = line
                .child(
                    button("Stop", "screen-stop", ButtonRole::Primary, p).on_press(
                        move |s: &mut State| {
                            s.screen_recording.send(stamp, Press::Stop);
                        },
                    ),
                )
                .child(
                    button("Discard", "screen-discard", ButtonRole::Ghost, p).on_press(
                        move |s: &mut State| {
                            if s.screen_recording.matches(stamp) {
                                s.screen_recording.discard = Some(stamp);
                            }
                        },
                    ),
                );
        }
        strip = strip.child(line);
    } else {
        match &view.state {
            Phase::Choosing { .. } => return None,
            Phase::Idle if slot.error.is_none() => return None,
            Phase::Idle => {}
            Phase::Saving { percent, .. } => {
                let label = percent.map_or_else(|| "Saving…".into(), |n| format!("Saving… {n}%"));
                strip = strip.child(roles::READ.line(label, p.ink));
            }
            Phase::Saved { note, warning, .. } => {
                let note = note.clone();
                strip = strip.child(
                    actions
                        .child(roles::meta("Saved", p).grow(1.0))
                        .child(
                            button("Open note", "screen-open", ButtonRole::Primary, p).on_press(
                                move |s: &mut State, tx: &mut Tx| {
                                    if let Destination::Meeting(id) | Destination::Note(id) = &note
                                        && s.screen_recording.send(stamp, Press::Dismiss)
                                    {
                                        s.select(id, tx);
                                    }
                                },
                            ),
                        )
                        .child(dismiss()),
                );
                if let Some(text) = warning
                    && Some(text) != view.warning.as_ref()
                {
                    strip = strip.child(roles::READ.wrap(text, p.warn));
                }
            }
            Phase::Failed { reason, kept } => {
                let message = match kept {
                    Kept::Nothing => "Nothing was saved.",
                    Kept::Recovery(_) => {
                        "Some recording data was kept on this PC. It may be recoverable."
                    }
                    Kept::Playable(_) => {
                        "The video was saved on this PC but could not be added to the note."
                    }
                };
                strip = strip
                    .child(roles::READ.wrap(reason, p.warn))
                    .child(roles::READ.wrap(message, p.body))
                    .child(
                        actions
                            .children(matches!(kept, Kept::Playable(_)).then(|| {
                                button("Try again", "screen-retry", ButtonRole::Primary, p)
                                    .on_press(move |s: &mut State| {
                                        s.screen_recording.send(stamp, Press::RetryAttach);
                                    })
                            }))
                            .child(dismiss()),
                    );
            }
            Phase::Starting(_) | Phase::Recording { .. } => return None,
        }
    }
    for text in [view.warning.as_ref(), slot.error.as_ref()]
        .into_iter()
        .flatten()
    {
        strip = strip.child(roles::READ.wrap(text, p.warn));
    }
    Some(strip)
}
