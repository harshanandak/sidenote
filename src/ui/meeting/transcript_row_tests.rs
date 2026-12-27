use super::*;
use crate::ui::{
    hex, isolated_process,
    live::{Live, Phase},
    theme,
};
use rune::{Cx, Env, Runtime, text::TextSystem};
use sidenote::core::meeting_parts;

const ID: &str = "1800000000174-1";

fn line(seconds: Option<u64>, words: &str) -> core::Line {
    core::Line {
        at: seconds.map_or_else(String::new, |s| format!("0:{s:02}")),
        seconds,
        who: seconds.map_or("", |_| "You").into(),
        language: "English".into(),
        text: words.into(),
    }
}

fn full(s: &State, _: &mut Cx<State>) -> El {
    transcript_lines(s, &s.meetings[0], theme::palette(false)).0
}

fn isolated_row(s: &State, _: &mut Cx<State>) -> El {
    let m = &s.meetings[0];
    let parts = meeting_parts::read(&core::state_dir(), ID)
        .unwrap()
        .unwrap()
        .parts;
    let prepared = s.meeting_ui.transcript.borrow_mut().prepare(
        m.routed.as_ref(),
        paragraphs::TranscriptInput {
            id: ID.into(),
            routed_revision: m.routed_revision.as_str().into(),
            lines: Arc::clone(&m.lines),
            parts: Cow::Owned(parts),
            original: false,
            filter: "".into(),
            cited_line: s.highlight,
        },
    );
    let builder = TranscriptRowBuilder::new(
        s,
        m,
        &prepared.lines,
        "",
        m.timed(),
        prepared.has_speaker,
        theme::palette(false),
    );
    col().children(
        builder
            .paragraph(&prepared.paragraphs[2])
            .into_iter()
            .flatten(),
    )
}

/// A finished meeting of two parts: the first 7 seconds long, the second starting with line 3.
fn workshop() -> State {
    let skip = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut state = State::new_in(None, false);
    hex::SKIP_INSTALL_DETECT.set(skip);
    meeting_parts::Meeting {
        id: ID.into(),
        phase: meeting_parts::Phase::Ended,
        parts: [(ID, 0, 7_000), ("1800000007174-1", 7_000, 1_000)]
            .map(|(id, offset, duration_ms)| meeting_parts::Part {
                id: id.into(),
                started_ms: 1_800_000_000_174 + offset,
                duration_ms,
            })
            .into(),
        ..Default::default()
    }
    .save(&core::state_dir())
    .unwrap();
    let routed = serde_json::from_value(serde_json::json!({
        "schema": "test", "experimental": false, "input_checksum": "test",
        "segments": [{"route": "hi", "lang": "hi", "text_original": "नक्शा",
            "english_reading": "Map", "provider": "fixture", "model": "fixture",
            "status": "checked", "sources": [], "translate": true}],
        "english_reading": "Map", "wall_seconds": 0.0, "warnings": []
    }))
    .unwrap();
    let lines: Arc<[core::Line]> = [
        line(Some(0), "Map"),
        line(Some(1), &"Cartografía 地図 ".repeat(16)),
        line(Some(4), "Cited map"),
        line(Some(7), "Last route"),
    ]
    .into();
    state.meetings = vec![Meeting {
        source_device_id: None,
        id: ID.into(),
        folder: core::meetings_dir().join(ID),
        device: None,
        title: "Map workshop".into(),
        diary_title: String::new(),
        summary: Default::default(),
        summary_raw: String::new(),
        draft_raw: String::new(),
        transcript_raw: String::new(),
        routed: Some(routed),
        routed_revision: "test".into(),
        summary_language: None,
        interrupted: false,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines,
        started: None,
        minutes: None,
        export_path: None,
        tags: Vec::new(),
        search: Default::default(),
    }];
    state.meeting_ui.tabs = false;
    state.highlight = Some(2);
    state
}

#[test]
fn transcript_row_trees_preserve_source_order_and_metadata() {
    if isolated_process::run(
        "SIDENOTE_TRANSCRIPT_ROW_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let state = workshop();
    let lines = Arc::clone(&state.meetings[0].lines);
    let palette = theme::palette(false);
    let fonts = || TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable"));
    let size = (390.0, 820.0);
    state.app_w.set(size.0);
    let mut rt = Runtime::with_text(state, full, size, Env::default(), fonts());
    let all = "line-0 line-2 meeting-gap-3 line-3";
    let imported = [line(None, "Imported")].into();
    let empty = Arc::default();
    for (tabs, original, filter, source, shown, keys, words) in [
        (false, false, "", &lines, 4, all, "Cited map"),
        (
            true,
            false,
            "cited",
            &lines,
            1,
            "line-2 meeting-gap-3",
            "Cited map",
        ),
        (
            true,
            false,
            "none",
            &lines,
            0,
            "meeting-gap-3",
            "No transcript lines match.",
        ),
        (true, true, "", &lines, 1, "line-0", "Hindi (fixture)"),
        (false, true, "", &lines, 1, "line-0", "नक्शा"),
        (false, false, "", &lines, 4, all, "Cited map"),
        (false, false, "", &imported, 1, "line-0", "Imported"),
        (
            false,
            false,
            "",
            &empty,
            0,
            "",
            "No transcript for this meeting.",
        ),
    ] {
        rt.update(|s, _| {
            s.meeting_ui.tabs = tabs;
            s.transcript_original = original;
            s.transcript_filter.text = filter.into();
            s.meetings[0].lines = Arc::clone(source);
        });
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        if std::env::var_os("SIDENOTE_TRANSCRIPT_TREE").is_some() {
            eprintln!("TRANSCRIPT_TREE {elements:?}");
        }
        let row_keys: Vec<_> = elements
            .iter()
            .filter_map(|e| e.key.as_deref())
            .filter(|k| k.starts_with("line-") || k.starts_with("meeting-gap-"))
            .collect();
        assert_eq!(row_keys, keys.split_whitespace().collect::<Vec<_>>());
        assert!(elements.iter().any(|e| e.text.as_deref() == Some(words)));
        let (_, count, authoritative) = transcript_lines(&rt.state, &rt.state.meetings[0], palette);
        assert_eq!(count, shown);
        if !original {
            assert!(Arc::ptr_eq(&authoritative, source));
        }
    }
    let mut state = rt.state;
    state.meetings[0].lines = lines;
    state.meeting_ui.tabs = false;
    let mut rt = Runtime::with_text(state, isolated_row, size, Env::default(), fonts());
    rt.settle_all();
    rt.frame(0.0);
    let elements = rt.elements();
    let mut row_keys: Vec<_> = elements
        .iter()
        .filter_map(|e| e.key.as_deref())
        .filter(|k| k.starts_with("line-") || k.starts_with("meeting-gap-"))
        .collect();
    row_keys.dedup();
    assert_eq!(row_keys, ["meeting-gap-3", "line-3"]);
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some("transcript-speaker"))
    );
    assert!(elements.iter().any(|e| e.text.as_deref() == Some("0:07")));
    assert!(
        elements
            .iter()
            .any(|e| e.text.as_deref() == Some("Last route"))
    );
    rt.update(|s, _| s.meeting_ui.tabs = true);
    rt.settle_all();
    rt.frame(0.0);
    let elements = rt.elements();
    let keys: Vec<_> = elements.iter().filter_map(|e| e.key.as_deref()).collect();
    assert_eq!(keys, ["meeting-gap-3", "line-3", "transcript-speaker"]);
    assert_eq!(
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some("line-3"))
            .unwrap()
            .fill,
        palette.chip
    );
    isolated_process::acknowledge_pass();
}

fn drawn(state: State) -> Runtime<State> {
    let size = (390.0, 820.0);
    state.app_w.set(size.0);
    let fonts = TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable"));
    let mut rt = Runtime::with_text(state, full, size, Env::default(), fonts);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

/// The transcript's rows and highlight marks, in the order they are drawn. A marked row shares its
/// key with the box around it, so the pair counts once.
fn rows_and_marks(rt: &Runtime<State>) -> Vec<String> {
    let shown = |key: &str| {
        ["line-", "meeting-gap-", "transcript-highlight"]
            .iter()
            .any(|start| key.starts_with(start))
    };
    let elements = rt.elements();
    for mark in elements
        .iter()
        .filter(|e| e.key.as_deref() == Some("transcript-highlight"))
    {
        assert_eq!(mark.label.as_deref(), Some("Highlighted"));
    }
    let mut keys: Vec<String> = elements
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.as_deref())
        .filter(|key| shown(key))
        .map(str::to_owned)
        .collect();
    keys.dedup();
    keys
}

#[test]
fn a_highlighted_paragraph_shows_the_mark_and_a_gap_never_does() {
    if isolated_process::run(
        "SIDENOTE_TRANSCRIPT_HIGHLIGHT_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let highlight = |part: &str, offset_ms| {
        let highlight = core::highlights::Highlight {
            part: part.into(),
            offset_ms,
        };
        core::highlights::add(&core::state_dir(), ID, highlight).unwrap();
    };
    assert_eq!(
        rows_and_marks(&drawn(workshop())),
        ["line-0", "line-2", "meeting-gap-3", "line-3"],
        "no highlights file"
    );
    highlight("1800000007174-1", 500);
    assert_eq!(
        rows_and_marks(&drawn(workshop())),
        [
            "line-0",
            "line-2",
            "meeting-gap-3",
            "line-3",
            "transcript-highlight"
        ],
        "half a second into the second part"
    );
    highlight(ID, 5_000);
    assert_eq!(
        rows_and_marks(&drawn(workshop())),
        [
            "line-0",
            "line-2",
            "transcript-highlight",
            "meeting-gap-3",
            "line-3",
            "transcript-highlight"
        ],
        "and one in the first part"
    );
    isolated_process::acknowledge_pass();
}

#[test]
fn a_highlight_shows_on_a_transcript_that_is_already_drawn() {
    if isolated_process::run(
        "SIDENOTE_TRANSCRIPT_NEW_HIGHLIGHT_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    let mut state = workshop();
    state.meeting_ui.tabs = true;
    let mut live = Live::scene(Phase::Paused, None);
    live.session = meeting_parts::read(&core::state_dir(), ID).unwrap();
    state.live = Some(live);
    let mut rt = drawn(state);
    let rows = ["line-0", "line-2", "meeting-gap-3", "line-3"];
    assert_eq!(rows_and_marks(&rt), rows);
    rt.update(|s, _| s.highlight_now().unwrap());
    rt.frame(0.1);
    assert_eq!(
        rows_and_marks(&rt),
        [rows.as_slice(), &["transcript-highlight"]].concat()
    );
    isolated_process::acknowledge_pass();
}
