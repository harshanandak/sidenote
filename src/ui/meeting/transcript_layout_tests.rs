use super::*;
use crate::ui::{hex, isolated_process, scene_agents, theme, view};
use rune::{Color, ElementInfo, Env, Key, KeyEvent, Runtime, text::TextSystem};
use sidenote::core::meeting_parts;

const ID: &str = "1800000000144-998";

fn isolated() -> bool {
    if isolated_process::run(
        "SIDENOTE_TRANSCRIPT_LAYOUT_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return true;
    }
    crate::test_paths::isolate();
    false
}

fn line(seconds: Option<u64>, who: &str, words: &str) -> core::Line {
    core::Line {
        at: seconds.map_or_else(String::new, |s| format!("{}:{:02}", s / 60, s % 60)),
        seconds,
        who: who.into(),
        language: "English".into(),
        text: words.into(),
    }
}

fn meeting_page(
    lines: Vec<core::Line>,
    size: (f32, f32),
    dark: bool,
    summary: core::Summary,
) -> Runtime<State> {
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut state = State::new_in(None, false);
    hex::SKIP_INSTALL_DETECT.set(detect);
    state.meeting_ui.tabs = false;
    state.sidebar_open.set(size.0 >= 1000.0);
    state.theme_mode = core::ThemeMode::System;
    scene_agents(&mut state, &["codex"]);
    let summary_raw = if summary.has_sections() {
        serde_json::to_string(&summary).unwrap()
    } else {
        String::new()
    };
    state.meetings = vec![Meeting {
        source_device_id: None,
        id: ID.into(),
        folder: core::meetings_dir().join(ID),
        title: "Map workshop".into(),
        diary_title: "Map workshop".into(),
        device: None,
        summary,
        summary_raw,
        draft_raw: String::new(),
        transcript_raw: String::new(),
        routed: None,
        routed_revision: String::new(),
        summary_language: None,
        interrupted: false,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines: lines.into(),
        started: None,
        minutes: None,
        export_path: None,
        tags: Vec::new(),
        search: Default::default(),
    }];
    state.selected = Some(ID.into());
    state.load_saved();
    let mut rt = Runtime::with_text(
        state,
        view,
        size,
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    rt.on_key = Some(crate::ui::on_key);
    rt.set_system_dark(dark);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn page(lines: Vec<core::Line>, size: (f32, f32), dark: bool) -> Runtime<State> {
    let mut rt = meeting_page(lines, size, dark, core::Summary::default());
    rt.update(|s, _| s.toggle_transcript());
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn element(rt: &Runtime<State>, key: &str) -> ElementInfo {
    let (ancestor, key) = key.split_once('/').unwrap_or(("", key));
    rt.elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some(key)
                && (ancestor.is_empty() || e.path.split('/').any(|part| part == ancestor))
        })
        .unwrap_or_else(|| panic!("missing {key} under {ancestor:?}"))
}

fn timestamp_width(rt: &mut Runtime<State>, stamp: &str) -> f32 {
    let style = rune::TextStyle::new(TURN_TIME_SIZE, 400.0).features("'tnum' 1");
    rt.text.measure(stamp, style, 1.0).0
}

fn settle(rt: &mut Runtime<State>) {
    rt.settle_all();
    rt.frame(0.0);
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let [x, y, w, h] = element(rt, key).visible;
    assert!(w > 0.0 && h > 0.0, "{key} must be visible");
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    rt.pointer_move(x, y);
    rt.frame(0.2);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn press_transcript_shortcut(rt: &mut Runtime<State>) {
    rt.key(KeyEvent {
        key: Key::Text("t".into()),
        mods: rune::Mods::default(),
    });
    settle(rt);
}

fn cited_summary(stamp: &str) -> core::Summary {
    core::Summary {
        context: vec!["The route decision needs a citation.".into()],
        topics: vec![core::Topic {
            title: "Route".into(),
            points: vec![core::Point {
                kind: "decided".into(),
                text: "Choose the blue route.".into(),
                at: vec![stamp.into()],
                ..Default::default()
            }],
        }],
        ..Default::default()
    }
}

fn assert_fully_visible(element: &ElementInfo, label: &str) {
    assert!(
        element.visible[2] + 0.5 >= element.rect[2] && element.visible[3] + 0.5 >= element.rect[3],
        "{label} clipped: rect {:?}, visible {:?}",
        element.rect,
        element.visible
    );
}

fn assert_reading_transcript(rt: &Runtime<State>, column: [f32; 4], size: (f32, f32)) {
    assert_eq!(rt.state.meeting_tab, Tab::Transcript);
    assert!(rt.find("line-0").is_some());
    let surface = element(rt, "meeting-transcript-surface");
    assert_eq!(
        (surface.rect[0], surface.rect[2]),
        (column[0], column[2]),
        "transcript column at {size:?}"
    );
    let scroll = element(rt, "transcript-scroll");
    assert!(
        scroll.rect[3] >= 56.0,
        "transcript viewport at {size:?}: {:?}",
        scroll.rect
    );
    assert_eq!(scroll.visible, scroll.rect, "transcript viewport clipped");
    let dock = element(rt, "meeting-bottom-bar");
    assert!(
        surface.rect[1] + surface.rect[3] <= dock.rect[1],
        "Ask dock overlaps transcript at {size:?}: surface {:?}, dock {:?}",
        surface.rect,
        dock.rect
    );
    let ask = element(rt, "ask-pill");
    assert!(ask.rect[1] >= dock.rect[1]);
    assert!(ask.rect[1] + ask.rect[3] <= size.1);
    assert_eq!(ask.visible, ask.rect, "Ask pill clipped at {size:?}");
}

#[test]
fn transcript_tab_and_shortcut_open_the_reading_column_clear_of_the_ask_dock() {
    if isolated() {
        return;
    }
    let lines: Vec<core::Line> = (0..12)
        .map(|i| {
            line(
                Some(i * 6),
                if i % 2 == 0 { "Guide" } else { "You" },
                "A note on the map.",
            )
        })
        .collect();
    for size in [(1320.0, 800.0), (1320.0, 480.0)] {
        let mut rt = meeting_page(lines.clone(), size, false, cited_summary("0:06"));
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        let column = element(&rt, "sec-context").rect;

        press(&mut rt, "meeting-view/meeting-transcript");
        assert_reading_transcript(&rt, column, size);

        press(&mut rt, "meeting-view/segment0");
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        press_transcript_shortcut(&mut rt);
        assert_reading_transcript(&rt, column, size);
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn desktop_transcript_aligns_time_speaker_and_text_columns() {
    if isolated() {
        return;
    }
    let long = "Workshop facilitator from the imaginary northern branch ".repeat(4);
    let lines = vec![
        line(Some(12), &long, "Print the map."),
        line(Some(15), "You", "Add the route."),
        line(None, "Speaker 1", "Check the labels."),
        line(None, "", "Bring a spare."),
        line(Some(60_000), "Guest", "Wrap up."),
        line(Some(60_003), "Them", "Done."),
    ];
    assert_eq!(roles::COMPACT_READ.size, 13.0);
    for dark in [false, true] {
        let rt = page(lines.clone(), (1320.0, 820.0), dark);
        let p = theme::palette(dark);
        let [left, _, width, _] = element(&rt, "transcript-scroll").rect;
        let panel = element(&rt, "transcript-panel");
        assert_eq!(panel.fill, p.bg);
        for key in [
            "transcript-ask-tag",
            "transcript-ask-hint",
            "transcript-example",
        ] {
            assert!(rt.find(key).is_none(), "unexpected {key}");
        }
        assert!(rt.find("transcript-time-toggle").is_some());
        assert!(element(&rt, "transcript-counts").rect[3] <= 28.0);
        for key in [
            "transcript-top-rule",
            "transcript-bottom-rule",
            "transcript-copy",
        ] {
            assert!(rt.find(key).is_none(), "unexpected {key}");
        }
        assert!(
            element(&rt, "transcript-scroll").rect[1] + element(&rt, "transcript-scroll").rect[3]
                <= element(&rt, "ask-pill").rect[1]
        );
        let text_x = left + TURN_AVATAR_SIZE + Space::X12;
        for (i, line) in lines.iter().enumerate() {
            let key = format!("line-{i}");
            let row = element(&rt, &key);
            let body = element(&rt, &format!("{key}/transcript-words"));
            assert_eq!((row.rect[0], row.rect[2]), (left, width));
            assert_eq!(body.rect[0], text_x);
            assert_eq!(body.rect[2], width - (TURN_AVATAR_SIZE + Space::X12));
            assert_eq!(body.text_color, Some(p.body));
            if !line.who.is_empty() {
                let avatar = element(&rt, &format!("{key}/transcript-avatar"));
                let speaker = element(&rt, &format!("{key}/transcript-speaker"));
                let expected_ink = person_color(&line.who, p);
                let expected_fill = if is_unnamed_speaker(&core::people::key(&line.who)) {
                    p.chip
                } else {
                    mix_over(p.bg, expected_ink, AVATAR_TINT)
                };
                assert_eq!((avatar.rect[2], avatar.rect[3]), (24.0, 24.0));
                assert_eq!(avatar.fill, expected_fill);
                assert_eq!(avatar.radius, Radius::PILL);
                assert_eq!(speaker.text.as_deref(), Some(line.who.as_str()));
                assert_eq!(speaker.text_color, Some(expected_ink));
                assert_eq!(speaker.rect[0], text_x);
                assert!(body.rect[1] >= speaker.rect[1] + speaker.rect[3] - 0.5);
                if line.seconds.is_some() {
                    let time = element(&rt, &format!("{key}/transcript-time"));
                    assert_eq!(time.text.as_deref(), Some(line.at.as_str()));
                    assert_eq!(time.text_color, Some(p.faint));
                    assert!(time.rect[0] >= speaker.rect[0] + speaker.rect[2]);
                }
            }
            assert_eq!((row.fill, row.radius), (Color::TRANSPARENT, 0.0));
        }
        assert_eq!(
            element(&rt, "line-1/transcript-speaker").text_color,
            Some(p.people[5])
        );
        assert_eq!(
            element(&rt, "line-2/transcript-speaker").text_color,
            Some(p.people[0])
        );
        let speaker = element(&rt, "line-0/transcript-speaker");
        assert_eq!(speaker.help.as_deref(), Some(long.as_str()));
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn person_keeps_same_colour_across_meetings_with_different_speaking_order() {
    let p = theme::palette(false);
    assert_ne!(person_color("You", p), person_color("Them", p));
    assert_eq!(person_color("Me", p), person_color("You", p));
    assert_eq!(person_color(" them ", p), person_color("Them", p));
    let first = [
        line(Some(10), "Ravi Kumar", "Hello."),
        line(Some(20), "Priya Nair", "Hi."),
    ];
    let second = [
        line(Some(10), "Priya Nair", "Hi."),
        line(Some(20), "ravi  kumar", "Hello again."),
    ];
    assert_eq!(
        person_color(&first[0].who, p),
        person_color(&second[1].who, p)
    );
    assert_eq!(
        person_color(&first[1].who, p),
        person_color(&second[0].who, p)
    );
    let fill_a = mix_over(p.bg, person_color(&first[0].who, p), AVATAR_TINT);
    let fill_b = mix_over(p.bg, person_color(&first[1].who, p), AVATAR_TINT);
    assert_ne!(fill_a, fill_b);
    assert_eq!(
        fill_a,
        mix_over(p.bg, person_color(&second[1].who, p), AVATAR_TINT)
    );
    assert_eq!(person_color("You", p), p.people[5]);
    let voices: Vec<_> = (1..=p.people.len())
        .map(|n| person_color(&format!("Speaker {n}"), p))
        .collect();
    assert_eq!(voices, p.people);
    assert_eq!(person_color("speaker_2", p), voices[1]);
    assert_eq!(person_color("Speaker", p), p.soft);
    assert_eq!(person_color("Speaker A", p), p.soft);
    assert_eq!(person_color("Them", p), p.people[4]);
}

#[test]
fn consecutive_lines_by_one_person_show_one_name_and_avatar() {
    if isolated() {
        return;
    }
    let lines = vec![
        line(Some(0), "Ravi", "First point."),
        line(Some(45), "ravi", "Second point after a pause."),
        line(Some(60), "Priya", "Next speaker."),
    ];
    let rt = page(lines, (1320.0, 820.0), false);
    assert!(rt.find("line-0/transcript-speaker").is_some());
    assert!(rt.find("line-0/transcript-avatar").is_some());
    assert!(rt.find("line-1/transcript-speaker").is_none());
    assert!(rt.find("line-1/transcript-avatar").is_none());
    assert!(rt.find("line-2/transcript-speaker").is_some());
    assert!(rt.find("line-2/transcript-avatar").is_some());
    assert_eq!(
        element(&rt, "line-0/transcript-words").rect[0],
        element(&rt, "line-1/transcript-words").rect[0]
    );
    let window = rt.state.meeting_ui.transcript_window.borrow();
    assert_eq!(window.as_ref().unwrap().speakers, 2);
    isolated_process::acknowledge_pass();
}

#[test]
fn reading_counts_handles_singular_plural_and_missing_duration() {
    assert_eq!(reading_counts(1, Some(12)), "1 person \u{b7} 12 min");
    assert_eq!(reading_counts(4, Some(62)), "4 people \u{b7} 62 min");
    assert_eq!(reading_counts(2, None), "2 people");
    assert_eq!(reading_counts(1, None), "1 person");
    assert_eq!(reading_counts(0, Some(5)), "5 min");
    assert_eq!(reading_counts(0, None), "");
}

#[test]
fn transcript_rows_recolor_when_the_system_theme_changes() {
    if isolated() {
        return;
    }
    let lines = vec![
        line(Some(12), "You", "Print the map."),
        line(Some(15), "You", "Add the route."),
    ];
    let mut rt = page(lines, (1320.0, 820.0), false);
    assert_eq!(
        element(&rt, "line-0/transcript-words").text_color,
        Some(theme::palette(false).body)
    );
    super::virtual_transcript_tests::KEYS.with(|keys| keys.set(0));
    rt.update(|s, _| s.theme_mode = core::ThemeMode::Dark);
    rt.frame(0.0);
    assert!(
        super::virtual_transcript_tests::KEYS.with(|keys| keys.get()) > 0,
        "the palette change did not invalidate the transcript row version"
    );
    let mut frames = 0;
    while rt.frame(1.0 / 60.0) {
        frames += 1;
        assert!(frames < 120, "transcript theme transition did not settle");
    }
    assert_eq!(
        element(&rt, "line-0/transcript-words").text_color,
        Some(theme::palette(true).body),
        "mounted transcript rows kept the previous theme's colors"
    );
    isolated_process::acknowledge_pass();
}

#[test]
fn desktop_untimed_transcript_starts_at_the_row_edge() {
    if isolated() {
        return;
    }
    let lines = vec![line(None, "", "Bring a spare map.")];
    let rt = page(lines, (1320.0, 820.0), false);
    let body = element(&rt, "line-0/transcript-words");
    assert_eq!(body.rect[0], element(&rt, "line-0").rect[0]);
    isolated_process::acknowledge_pass();
}

#[test]
fn phone_transcript_stacks_speaker_and_time_above_text() {
    if isolated() {
        return;
    }
    let long = "Wide landscape workshop 地図案内役 ".repeat(24);
    let words = "Cartografía".repeat(10);
    let lines = vec![line(Some(12), &long, &words)];
    for size in [(390.0, 780.0), (360.0, 480.0)] {
        let mut rt = page(lines.clone(), size, false);
        let row = element(&rt, "line-0").rect;
        let avatar = element(&rt, "transcript-avatar").rect;
        let speaker = element(&rt, "transcript-speaker");
        let time = element(&rt, "transcript-time").rect;
        let words = element(&rt, "transcript-words");
        let [x, y, w, h] = row;
        let text_x = x + TURN_AVATAR_SIZE + Space::X12;
        assert_eq!((avatar[0], avatar[1]), (x, y + Space::X8));
        assert_eq!((avatar[2], avatar[3]), (24.0, 24.0));
        assert_eq!(speaker.rect[0], text_x);
        assert_eq!(speaker.help.as_deref(), Some(long.as_str()));
        assert!(time[0] >= speaker.rect[0] + speaker.rect[2]);
        assert!(time[2] >= timestamp_width(&mut rt, &lines[0].at));
        assert!(time[0] + time[2] <= x + w + 0.5);
        let [body_x, body_y, body_w, body_h] = words.rect;
        assert_eq!(
            (body_x, body_w),
            (text_x, w - (TURN_AVATAR_SIZE + Space::X12))
        );
        assert!(body_y >= speaker.rect[1] + speaker.rect[3] - 0.5);
        assert_eq!(body_y + body_h + Space::X7, y + h);
        assert!(body_h >= 42.0 && body_h % 21.0 == 0.0);
        assert_eq!(words.visible, words.rect);
        assert_eq!(words.text.as_deref(), Some(lines[0].text.as_str()));
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn wrapped_turns_align_timestamps_and_scroll_to_the_last_line() {
    if isolated() {
        return;
    }
    let words = "Trace the blue route around the northern harbor. ".repeat(4);
    for width in [1320.0, 360.0] {
        let lines = (0..80)
            .map(|i| {
                let who = if i % 2 == 0 { "Guide" } else { "Mapper" };
                line(Some(i), who, &words)
            })
            .collect();
        let mut rt = page(lines, (width, 900.0), false);
        let speaker = element(&rt, "line-0/transcript-speaker");
        let time = element(&rt, "line-0/transcript-time");
        let baseline = |e: &ElementInfo, style| {
            e.rect[1]
                + rune::text::measure_line_metrics(e.text.as_deref().unwrap(), style, None)[0]
                    .baseline
        };
        let name_y = baseline(&speaker, roles::COMPACT_SECTION.style());
        let time_y = baseline(&time, reading_time_style());
        assert!(
            (name_y - time_y).abs() <= 1.0,
            "{width}: {name_y} vs {time_y}"
        );
        assert!((time.rect[0] - speaker.rect[0] - speaker.rect[2] - Space::X8).abs() <= 0.5);
        let body = element(&rt, "line-0/transcript-words");
        assert_eq!(body.text_style.as_ref().unwrap().size, 13.5);
        assert!(body.rect[3] >= 42.0);
        assert!(body.rect[1] + body.rect[3] <= element(&rt, "line-1").rect[1]);
        rt.update(|_, tx| {
            tx.scroll_center_in_instant("transcript-scroll", "line-79/transcript-words");
        });
        settle(&mut rt);
        assert_fully_visible(&element(&rt, "line-79/transcript-words"), "last turn");
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn saved_transcript_words_follow_the_line_height_setting() {
    if isolated() {
        return;
    }
    for (size, usual, tallest) in [((1320.0, 820.0), 21.0, 26.0), ((390.0, 780.0), 21.0, 26.0)] {
        let mut rt = page(vec![line(Some(12), "Guide", "Print the map.")], size, false);
        assert_eq!(element(&rt, "transcript-words").rect[3], usual, "{size:?}");
        rt.update(|s, _| s.line_height_tenths = core::MAX_LINE_HEIGHT_TENTHS);
        rt.frame(0.0);
        settle(&mut rt);
        assert_eq!(
            element(&rt, "transcript-words").rect[3],
            tallest,
            "{size:?}"
        );
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn source_jump_still_targets_the_grouped_transcript_paragraph() {
    if isolated() {
        return;
    }
    meeting_parts::Meeting {
        id: ID.into(),
        phase: meeting_parts::Phase::Ended,
        parts: [(ID, 0, 23_000), ("1800000030144-998", 30_000, 25_000)]
            .map(|(id, offset, duration_ms)| meeting_parts::Part {
                id: id.into(),
                started_ms: 1_800_000_000_144 + offset,
                duration_ms,
            })
            .into(),
        ..Default::default()
    }
    .save(&core::state_dir())
    .unwrap();
    let lines: Vec<core::Line> = (0..48)
        .map(|i| {
            let (speaker, words) = match i {
                22 => ("Guide", "Before the break."),
                23 => ("Guide", "After the break."),
                24 => ("Guide", "Choose the blue route."),
                _ if i % 2 == 0 => ("You", "A note on the map."),
                _ => ("Guest", "Another note."),
            };
            line(Some(i), speaker, words)
        })
        .collect();
    for size in [(1320.0, 800.0), (1320.0, 480.0)] {
        let mut rt = meeting_page(lines.clone(), size, false, cited_summary("0:24"));
        press(&mut rt, "meeting-view/meeting-transcript");
        for (key, expected) in [
            ("meeting-gap-23", "Recording resumed"),
            ("line-22/transcript-words", "Before the break."),
        ] {
            assert_eq!(element(&rt, key).text.as_deref(), Some(expected));
        }
        assert!(rt.find("line-24").is_none());

        press(&mut rt, "meeting-view/segment0");
        press(&mut rt, "meeting-source-pt-0-0");
        assert_eq!(rt.state.meeting_tab, Tab::Transcript);
        assert_eq!(
            element(&rt, "line-23/transcript-words").text.as_deref(),
            Some("After the break.")
        );
        assert_eq!(rt.state.highlight, Some(24));
        assert_eq!(rt.state.back.as_deref(), Some("pt-0-0"));
        let hit = theme::palette(false).hit;
        assert_eq!(element(&rt, "line-24").fill, hit);
        let mut highlighted: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| e.fill == hit)
            .filter_map(|e| e.key)
            .filter(|key| {
                key.strip_prefix("line-")
                    .is_some_and(|index| index.parse::<usize>().is_ok())
            })
            .collect();
        highlighted.sort();
        highlighted.dedup();
        assert_eq!(highlighted, vec!["line-24".to_string()]);
        let target = element(&rt, "line-24/transcript-words");
        assert_eq!(target.text.as_deref(), Some("Choose the blue route."));
        assert_eq!(target.visible, target.rect);
        assert!(target.scrolled[1] > 0.0);
        let [x, y, _, h] = target.rect;
        rt.pointer_down(x + 2.0, y + h / 2.0);
        rt.pointer_move(x + 80.0, y + h / 2.0);
        rt.pointer_up(x + 80.0, y + h / 2.0);
        assert!(
            rt.selected_text()
                .is_some_and(|text| text.starts_with("Choose"))
        );

        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Back to the summary point"))
        );
        press(&mut rt, "back-to-summary");
        assert_eq!(rt.state.meeting_tab, Tab::Summary);
        assert_eq!(rt.state.back, None);
        let source = element(&rt, "meeting-point-pt-0-0");
        assert_fully_visible(
            &source,
            &format!("cited summary point after Back at {size:?}"),
        );
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn meeting_ask_timestamp_returns_to_the_answer() {
    if isolated() {
        return;
    }
    let mut rt = meeting_page(
        vec![line(Some(24), "Alex", "Blue route.")],
        (1320.0, 800.0),
        false,
        cited_summary("0:24"),
    );
    rt.update(|s, tx| {
        s.set_ask_scope(false);
        s.saved.messages.push(crate::ui::Message {
            role: "assistant".into(),
            text: "Blue route at 0:24".into(),
            ..Default::default()
        });
        s.jump("0:24", s.msg_key(0), tx);
        s.thread_hidden = true;
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Back to your answer"))
    );
    press(&mut rt, "back-to-summary");
    assert!(rt.state.back.is_none());
    assert_eq!(rt.state.pending_thread.as_ref().unwrap().key, "msg-0");
    assert!(element(&rt, "msg-0").visible[3] > 0.0);
    isolated_process::acknowledge_pass();
}

#[test]
fn transcript_time_button_requires_times_and_returns_focus() {
    if isolated() {
        return;
    }
    let trigger = format!("more-meeting-{ID}-button");
    let item = "transcript-time-toggle";
    for dark in [false, true] {
        for width in [360.0, 1320.0] {
            let size = (width, 820.0);
            let mut untimed = page(vec![line(None, "Guide", "Ready.")], size, dark);
            assert!(untimed.find(item).is_none());
            press(&mut untimed, &trigger);
            assert!(element(&untimed, &format!("more-meeting-{ID}-menu")).visible[3] > 0.0);
            assert!(untimed.find(item).is_none());
            for keyboard in [false, true] {
                let mut rt = page(vec![line(Some(6), "Guide", "Ready.")], size, dark);
                assert_fully_visible(&element(&rt, "transcript-counts"), "counts");
                for cancel in [true, false] {
                    assert!(rt.find("transcript-jump").is_none());
                    {
                        let key = item;
                        assert_fully_visible(&element(&rt, key), key);
                        if keyboard {
                            rt.update(|_, tx| tx.focus(key, true));
                            settle(&mut rt);
                            assert!(element(&rt, key).focused);
                            rt.key(Key::Enter.into());
                            settle(&mut rt);
                        } else {
                            press(&mut rt, key);
                        }
                    }
                    let field = element(&rt, "transcript-jump");
                    assert_fully_visible(&field, "time field");
                    let editor_focused = |rt: &Runtime<State>| {
                        let prefix = format!("{}/", element(rt, "transcript-jump").path);
                        rt.state.transcript_jump.focused
                            && rt.elements().iter().any(|e| {
                                !e.exiting
                                    && e.focused
                                    && e.path.starts_with(&prefix)
                                    && e.label.as_deref() == Some("Go to a time")
                            })
                    };
                    assert!(editor_focused(&rt));
                    if cancel {
                        rt.key(Key::Escape.into());
                    } else {
                        for ch in "0:09".chars() {
                            rt.key(Key::Text(ch.to_string()).into());
                        }
                        rt.key(Key::Enter.into());
                        settle(&mut rt);
                        assert_eq!(rt.state.notice.as_deref(), Some(JUMP_NOTICE));
                        assert!(editor_focused(&rt));
                        rt.key(Key::Backspace.into());
                        rt.key(Key::Text("6".into()).into());
                        rt.key(Key::Enter.into());
                    }
                    settle(&mut rt);
                    assert_eq!(rt.state.highlight, (!cancel).then_some(0));
                    assert!(rt.find("transcript-jump").is_none());
                    assert!(element(&rt, item).focused);
                }
            }
        }
    }
    isolated_process::acknowledge_pass();
}
