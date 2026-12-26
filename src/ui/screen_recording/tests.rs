use super::*;
use rune::{Env, Key, KeyEvent, Runtime};

fn frame(ticks: Option<usize>) -> Runtime<State> {
    frame_at(ticks, (360.0, 800.0))
}

fn frame_at(ticks: Option<usize>, size: (f32, f32)) -> Runtime<State> {
    let mut state = State::new();
    state.hex_open = false;
    state.go_meetings();
    if let Some(n) = ticks {
        scene(&mut state, n);
    }
    let mut rt = Runtime::new(state, crate::ui::view, size, Env::default());
    rt.on_key = Some(crate::ui::on_key);
    rt.frame(0.0);
    rt
}

fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Default::default(),
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn has_text(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref() == Some(text))
}

#[test]
fn recording_screens_are_opt_in() {
    let _scoped = crate::test_paths::scoped();
    let rt = frame(None);
    for name in [
        "screen-bar",
        "screen-picker",
        "screen-choose",
        "screen-stop",
        "screen-dot",
    ] {
        assert!(rt.find(name).is_none());
    }
    for (ticks, element) in [
        (1, "screen-picker"),
        (2, "screen-dot"),
        (4, "screen-stop"),
        (5, "screen-dot"),
        (6, "screen-bar"),
        (7, "screen-open"),
        (3, "screen-dismiss"),
    ] {
        let rt = frame(Some(ticks));
        assert!(rt.find(element).is_some(), "{ticks} {element}");
        if ticks == 4 {
            assert!(has_text(&rt, "1:05"));
        }
        if ticks == 6 {
            assert!(has_text(&rt, "Saving…"));
        }
        if ticks == 3 {
            assert!(has_text(&rt, "Nothing was saved."));
            assert!(rt.find("screen-retry").is_none());
        }
    }
}

#[test]
fn warnings_and_blocked_record_fit_a_phone() {
    let _scoped = crate::test_paths::scoped();
    for ticks in [1, 4] {
        let mut rt = frame(Some(ticks));
        rt.update(|s, _| {
            let slot = &mut s.screen_recording;
            let mut view = slot.current().unwrap().1.clone();
            view.warning = Some("This window may appear in the video.".into());
            if let Phase::Choosing { sources, .. } = &mut view.state {
                sources[1].label = "Long window name ".repeat(120);
                slot.choice = Some(sources[1].id);
                view.can.record = Err("Recording is unavailable.".into());
            }
            slot.replace(Fake::new(view, []));
        });
        rt.frame(0.0);
        assert!(has_text(&rt, "This window may appear in the video."));
        let keys = if ticks == 1 {
            assert!(has_text(&rt, "Recording is unavailable."));
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some("screen-record") && e.disabled)
            );
            ["screen-record", "screen-cancel"]
        } else {
            ["screen-stop", "screen-discard"]
        };
        for name in keys {
            let [x, y, w, h] = rt.presented(name).unwrap().0;
            assert!(x >= 0.0 && x + w <= 360.0 && y >= 0.0 && y + h <= 800.0);
        }
    }
}

#[test]
fn stale_buttons_cannot_advance_the_fake() {
    let _scoped = crate::test_paths::scoped();
    let mut s = State::new();
    scene(&mut s, 1);
    let slot = &mut s.screen_recording;
    let (drawn, view) = slot.current().unwrap();
    let mut changed = view.clone();
    changed.revision += 1;
    slot.replace(Fake::new(changed.clone(), [View::idle(Ok(()))]));
    assert!(!slot.send(drawn, Press::Record(SourceId(1), false)));
    assert_eq!(slot.current().unwrap().1, &changed);
    scene(&mut s, 4);
    let slot = &mut s.screen_recording;
    let (drawn, view) = slot.current().unwrap();
    let mut changed = view.clone();
    changed.revision += 1;
    slot.discard = Some(drawn);
    slot.replace(Fake::new(changed.clone(), [View::idle(Ok(()))]));
    window_ui::confirm(&mut s, drawn);
    assert_eq!(s.screen_recording.current().unwrap().1, &changed);
    assert!(s.screen_recording.send(drawn, Press::Stop));
    assert!(matches!(
        s.screen_recording.current().unwrap().1.state,
        Phase::Idle
    ));
    scene(&mut s, 4);
    assert!(!s.screen_recording.send(drawn, Press::Stop));
}

/// Menus and dialogs are one Tab stop each. Arrow keys move inside them.
fn move_to(rt: &mut Runtime<State>, name: &str) {
    key(rt, Key::Tab);
    for _ in 0..20 {
        if rt
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(name) && e.focused)
        {
            return;
        }
        key(rt, Key::Down);
    }
    panic!("The arrow keys did not reach {name}");
}

#[test]
fn keyboard_chooses_and_returns_to_more_actions() {
    for with_note in [false, true] {
        choose_and_cancel(with_note);
    }
}

fn choose_and_cancel(with_note: bool) {
    let _scoped = crate::test_paths::scoped();
    let mut rt = frame(Some(0));
    rt.update(|s, tx| {
        s.meetings.clear();
        s.note_catalog.rows.clear();
        if with_note {
            let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tools/ui-fixtures/screens/meetings/1793955600000-1");
            s.meetings
                .push(sidenote::core::Meeting::load(&folder).unwrap());
        }
        s.refresh_list();
        s.screen_recording.install(Fake::cancelled());
        tx.focus("meetings-title-more", true);
    });
    rt.frame(0.0);
    assert_eq!(rt.find("meetings-empty-state").is_none(), with_note);
    key(&mut rt, Key::Enter);
    move_to(&mut rt, "screen-choose");
    key(&mut rt, Key::Text(" ".into()));
    move_to(&mut rt, "screen-source-2");
    key(&mut rt, Key::Text(" ".into()));
    move_to(&mut rt, "screen-mic");
    key(&mut rt, Key::Text(" ".into()));
    assert!(rt.state.screen_recording.mic);
    move_to(&mut rt, "screen-record");
    key(&mut rt, Key::Escape);
    assert!(matches!(
        rt.state.screen_recording.current().unwrap().1.state,
        Phase::Idle
    ));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("meetings-title-more") && e.focused),
        "Cancel returns to the button that opened the menu"
    );
}

#[test]
fn only_a_playable_video_can_be_attached_again() {
    let _scoped = crate::test_paths::scoped();
    let mut rt = frame(Some(7));
    let Phase::Saved { clip, .. } = &rt.state.screen_recording.current().unwrap().1.state else {
        panic!("expected saved video");
    };
    let clip = clip.clone();
    for kept in [Kept::Recovery("demo".into()), Kept::Playable(clip)] {
        let retry = matches!(kept, Kept::Playable(_));
        rt.update(move |s, _| {
            let mut view = View::idle(Ok(()));
            view.state = Phase::Failed {
                reason: "The note is unavailable.".into(),
                kept,
            };
            s.screen_recording.install(Fake::new(view, []));
        });
        rt.frame(0.0);
        assert_eq!(rt.find("screen-retry").is_some(), retry);
        assert!(has_text(&rt, "The note is unavailable."));
    }
}

#[test]
fn picker_sources_have_bounded_height_and_select_on_click() {
    let _scoped = crate::test_paths::scoped();
    let max_h = kit::tokens::Size::ROW * 4.0;
    for size in [(1280.0, 900.0), (420.0, 640.0)] {
        let mut rt = frame_at(Some(1), size);
        rt.settle_all();
        rt.frame(0.0);
        let [_, list_y, list_w, list_h] = rt.presented("screen-sources").unwrap().0;
        assert!(
            list_w > 0.0 && list_h > 0.0,
            "{size:?} list {list_w}x{list_h}"
        );
        assert!(
            list_h <= max_h + 0.5,
            "{size:?} list height {list_h} > {max_h}"
        );
        for key in ["screen-source-1", "screen-source-2"] {
            let [_, row_y, row_w, row_h] = rt.presented(key).unwrap().0;
            assert!(row_w > 0.0 && row_h > 0.0, "{size:?} {key} {row_w}x{row_h}");
            assert!(
                row_y >= list_y - 0.5 && row_y + row_h <= list_y + list_h + 0.5,
                "{size:?} {key} outside screen-sources"
            );
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("screen-record") && e.disabled)
        );
        rt.click("screen-source-2");
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.screen_recording.choice, Some(SourceId(2)));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("screen-record") && !e.disabled)
        );
        rt.update(|s, _| {
            let slot = &mut s.screen_recording;
            let mut view = slot.current().unwrap().1.clone();
            if let Phase::Choosing { sources, .. } = &mut view.state {
                *sources = (1..=6)
                    .map(|i| sidenote::screen::Source {
                        id: SourceId(i),
                        kind: Kind::Window,
                        label: format!("Window {i}"),
                        bounds: None,
                    })
                    .collect();
            }
            slot.replace(Fake::new(view, []));
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let [_, _, capped_w, capped_h] = rt.presented("screen-sources").unwrap().0;
        assert!(
            capped_w > 0.0 && capped_h > 0.0,
            "{size:?} capped {capped_w}x{capped_h}"
        );
        assert!(
            capped_h <= max_h + 0.5,
            "{size:?} capped height {capped_h} > {max_h}"
        );
    }
}
