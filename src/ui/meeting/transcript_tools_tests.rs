//! Naming speakers and transcribing again, through the real window and the real files.
use super::*;
use crate::ui::{hex, isolated_process, theme, view};
use rune::{Env, Runtime, text::TextSystem};
use sidenote::core::graph::{PersonCore, PersonName, key};
use sidenote::core::retranscribe::{Language, NoLanguages};

const ID: &str = "1800000000244-1";
const TRANSCRIPT: &str = concat!(
    r#"{"source":"system","start_ms":1000,"end_ms":2000,"text":"Print the map."}"#,
    "\n",
    r#"{"source":"microphone","start_ms":60000,"end_ms":61000,"text":"Add the route."}"#,
    "\n",
    r#"{"source":"system","start_ms":120000,"end_ms":121000,"text":"Check the labels."}"#,
    "\n",
);
const READABLE: &str = "\
[00:00:01.000] Them (English): Print the map.
[00:01:00.000] You (English): Add the route.
[00:02:00.000] Them (English): Check the labels.
";

fn isolated() -> bool {
    if isolated_process::run(
        "SIDENOTE_TRANSCRIPT_TOOLS_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return true;
    }
    crate::test_paths::isolate();
    false
}

const MANIFEST: &str =
    r#"{"status":"complete","created_at_ms":1800000000244,"duration_ms":180000}"#;

fn page(audio: bool) -> Runtime<State> {
    page_of([MANIFEST, TRANSCRIPT, READABLE], audio)
}

/// A meeting with these files: its manifest, its rows and its readable transcript.
fn page_of([manifest, rows, readable]: [&str; 3], audio: bool) -> Runtime<State> {
    let folder = core::meetings_dir().join(ID);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), manifest).unwrap();
    std::fs::write(folder.join("transcript.ndjson"), rows).unwrap();
    std::fs::write(folder.join("english-transcript.md"), readable).unwrap();
    std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
    core::recording_guard::keep_in(&core::state_dir(), ID).unwrap();
    if audio {
        std::fs::write(folder.join("system.wav"), [0; 64]).unwrap();
    }
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut state = State::new_in(None, false);
    hex::SKIP_INSTALL_DETECT.set(detect);
    state.meeting_ui.tabs = false;
    state.meetings = core::scan().0;
    state.selected = Some(ID.into());
    state.load_saved();
    state.set_meeting_tab(Tab::Transcript);
    let mut rt = Runtime::with_text(
        state,
        view,
        (1320.0, 820.0),
        Env::default(),
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
    );
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    rt.settle_all();
    for _ in 0..100 {
        rt.frame(0.05);
        if !rt.elements().iter().any(|e| e.exiting) {
            break;
        }
    }
    rt.settle_all();
    rt.frame(0.0);
}

fn open_more(rt: &mut Runtime<State>) {
    tap(rt, &format!("more-meeting-{ID}-button"));
    await_actions(rt);
}

fn await_actions(rt: &mut Runtime<State>) {
    loop {
        if let crate::ui::Event::TranscribeAgain(msg @ transcribe_again::Msg::Actions(..)) = rt
            .state
            .events_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
        {
            rt.update(|s, _| s.transcribe_message(msg));
            settle(rt);
            return;
        }
    }
}

#[test]
fn finished_meeting_menu_supports_keyboard_navigation() {
    if isolated() {
        return;
    }
    let mut rt = page(true);
    let trigger = format!("more-meeting-{ID}-button");
    rt.update(|s, tx| {
        s.meetings[0].summary_raw = r#"{"context":["Northwind"]}"#.into();
        s.meetings[0].summary.context = vec!["Northwind".into()];
        tx.focus(trigger.as_str(), true);
    });
    settle(&mut rt);
    rt.key(Key::Enter.into());
    settle(&mut rt);
    await_actions(&mut rt);
    let labels: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "menuitem")
        .filter_map(|e| e.label)
        .collect();
    assert_eq!(
        labels,
        [
            "Copy summary",
            "Copy transcript",
            "Edit summary",
            "Transcribe in another language",
            "Export as Markdown",
            "Open meeting folder",
            "Delete"
        ]
    );
    rt.key(Key::Tab.into());
    settle(&mut rt);
    for _ in 0..labels.len() {
        if rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.focused && e.key.as_deref() == Some("transcribe-again"))
        {
            break;
        }
        rt.key(Key::Down.into());
        settle(&mut rt);
    }
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.focused && e.key.as_deref() == Some("transcribe-again"))
    );
    rt.key(Key::Enter.into());
    settle(&mut rt);
    assert!(rt.find("transcribe-dialog").is_some());
    isolated_process::acknowledge_pass();
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

/// What the picker says in place of its languages.
fn picker_words(rt: &Runtime<State>) -> String {
    let elements = rt.elements();
    let empty = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("transcribe-empty"));
    empty.and_then(|e| e.text.clone()).unwrap().to_string()
}

const OFFERED: [(&str, &str); 6] = [
    ("nl", "Dutch"),
    ("en", "English"),
    ("fr", "French"),
    ("hi", "Hindi"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
];

fn offer(rt: &mut Runtime<State>, languages: &[(&'static str, &'static str)]) {
    let languages = languages
        .iter()
        .map(|&(code, name)| Language { code, name })
        .collect();
    rt.update(|s, _| {
        s.transcribe_message(transcribe_again::Msg::Languages(Ok(languages)));
    });
    settle(rt);
}

/// The open picker with these languages in it.
fn picker(languages: &[(&'static str, &'static str)]) -> Runtime<State> {
    let mut rt = page(true);
    open_more(&mut rt);
    tap(&mut rt, "transcribe-again");
    offer(&mut rt, languages);
    rt
}

fn search_for(rt: &mut Runtime<State>, search: &str) {
    rt.update(|s, _| {
        s.transcribe.picker.as_mut().unwrap().search = TextEdit::new(search);
    });
    settle(rt);
}

/// The codes of the languages on show, from the top.
fn listed(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.as_deref()?.strip_prefix("transcribe-language-"))
        .map(str::to_owned)
        .collect()
}

fn disabled(rt: &Runtime<State>) -> bool {
    rt.elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("transcribe-start"))
        .unwrap()
        .disabled
}

fn speakers(rt: &mut Runtime<State>) -> Vec<String> {
    rt.update(|s, _| s.meetings = core::scan().0);
    settle(rt);
    let meeting = rt.state.current().unwrap();
    meeting.lines.iter().map(|line| line.who.clone()).collect()
}

fn name(rt: &mut Runtime<State>, row: &str, name: &str) {
    tap(rt, &format!("{row}/transcript-speaker"));
    assert!(rt.find("speaker-name").is_some());
    rt.update(|s, _| {
        s.meeting_ui.naming.as_mut().unwrap().edit = TextEdit::new(name);
    });
    settle(rt);
}

#[test]
fn a_speaker_is_named_everywhere_here_and_back_again() {
    if isolated() {
        return;
    }
    let mut rt = page(false);
    assert_eq!(speakers(&mut rt), ["Them", "You", "Them"]);

    name(&mut rt, "line-0", "Asha");
    assert!(rt.find("speaker-reset").is_none());
    tap(&mut rt, "speaker-save");
    assert!(rt.find("speaker-name").is_none());
    assert_eq!(speakers(&mut rt), ["Asha", "You", "Asha"]);

    name(&mut rt, "line-2", "Ravi");
    tap(&mut rt, "speaker-here");
    tap(&mut rt, "speaker-save");
    assert_eq!(speakers(&mut rt), ["Asha", "You", "Ravi"]);

    name(&mut rt, "line-0", "   ");
    tap(&mut rt, "speaker-save");
    assert!(rt.find("speaker-name-error").is_some());
    tap(&mut rt, "speaker-cancel");
    assert!(rt.find("speaker-name").is_none());

    name(&mut rt, "line-0", "");
    tap(&mut rt, "speaker-reset");
    assert_eq!(speakers(&mut rt)[0], "Them");
    for (file, kept) in [
        ("transcript.ndjson", TRANSCRIPT),
        ("english-transcript.md", READABLE),
    ] {
        let saved = std::fs::read_to_string(core::meetings_dir().join(ID).join(file));
        assert_eq!(saved.unwrap(), kept, "naming leaves {file} alone");
    }
    isolated_process::acknowledge_pass();
}

/// Two voices that voice separation numbered, and one line it was not sure of.
fn numbered_page() -> Runtime<State> {
    page_of(
        [
            r#"{"status":"complete","created_at_ms":1800000000244,"duration_ms":180000,"speakers":[
                {"id":"s1","name":"Speaker 1","from":"diarization"},
                {"id":"s2","name":"Speaker 2","from":"diarization"}]}"#,
            concat!(
                r#"{"source":"system","start_ms":1000,"end_ms":2000,"text":"Print the map.","speaker":"s1"}"#,
                "\n",
                r#"{"source":"system","start_ms":60000,"end_ms":61000,"text":"Add the route.","speaker":"s2"}"#,
                "\n",
                r#"{"source":"system","start_ms":120000,"end_ms":121000,"text":"Check the labels.","speaker":"s1"}"#,
                "\n",
                r#"{"source":"system","start_ms":150000,"end_ms":151000,"text":"Bring a spare."}"#,
                "\n",
            ),
            "\
[00:00:01.000] s1 (English): Print the map.
[00:01:00.000] s2 (English): Add the route.
[00:02:00.000] s1 (English): Check the labels.
[00:02:30.000] Them (English): Bring a spare.
",
        ],
        false,
    )
}

/// The dialog's box, and the names it offers to press.
fn offered(rt: &Runtime<State>) -> (String, Vec<String>) {
    let naming = rt.state.meeting_ui.naming.as_ref().unwrap();
    let mut keys: Vec<_> = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.clone())
        .map(|key| key.to_string())
        .filter(|key| {
            ["speaker-pick-", "speaker-person-", "speaker-create"]
                .iter()
                .any(|start| key.starts_with(start))
        })
        .collect();
    keys.dedup();
    (naming.edit.text.to_string(), keys)
}

#[test]
fn numbered_voices_show_as_two_people_with_their_own_colours() {
    if isolated() {
        return;
    }
    let mut rt = numbered_page();
    assert_eq!(
        speakers(&mut rt),
        ["Speaker 1", "Speaker 2", "Speaker 1", "Them"]
    );
    let elements = rt.elements();
    let ink = |row: &str| {
        let name = elements.iter().find(|e| {
            !e.exiting
                && e.key.as_deref() == Some("transcript-speaker")
                && e.path.split('/').any(|part| part == row)
        });
        name.unwrap_or_else(|| panic!("no name in {row}"))
            .text_color
            .unwrap()
    };
    let [one, two, again, them] = ["line-0", "line-1", "line-2", "line-3"].map(ink);
    assert_eq!(one, again);
    assert_ne!(one, two);
    assert!(![one, two].contains(&them));
    isolated_process::acknowledge_pass();
}

#[test]
fn a_numbered_voice_is_never_offered_or_filled_in_as_a_name() {
    if isolated() {
        return;
    }
    std::fs::create_dir_all(core::state_dir()).unwrap();
    let device = r#"{"id":"11111111111111111111111111111111","name":"fixture"}"#;
    std::fs::write(core::state_dir().join("device.json"), device).unwrap();
    let mut rt = numbered_page();
    rt.update(|s, _| {
        let store = &s.tasks.store;
        for (id, name) in [("p-real", "Mira Fennick"), ("p-number", "Speaker 2")] {
            store
                .update_graph(key::<PersonCore>(&[id]).unwrap(), |_| {})
                .unwrap();
            store
                .update_graph(key::<PersonName>(&[id]).unwrap(), |n| {
                    n.display_name = name.into();
                })
                .unwrap();
        }
        s.graph = store.graph_snapshot().unwrap();
    });
    for row in ["line-0", "line-1"] {
        tap(&mut rt, &format!("{row}/transcript-speaker"));
        assert!(rt.find("speaker-name").is_some());
        assert_eq!(offered(&rt), (String::new(), Vec::new()));
        tap(&mut rt, "speaker-here");
        assert_eq!(offered(&rt).1, ["speaker-pick-Them"]);
        tap(&mut rt, "speaker-cancel");
    }
    name(&mut rt, "line-0", "Speaker 2");
    assert_eq!(offered(&rt).1, Vec::<String>::new());
    tap(&mut rt, "speaker-cancel");
    name(&mut rt, "line-0", "e");
    assert_eq!(offered(&rt).1, ["speaker-person-p-real", "speaker-create"]);
    tap(&mut rt, "speaker-person-p-real");
    assert_eq!(
        speakers(&mut rt),
        ["Mira Fennick", "Speaker 2", "Mira Fennick", "Them"]
    );
    isolated_process::acknowledge_pass();
}

#[test]
fn a_continued_paragraph_can_be_named_on_its_own() {
    if isolated() {
        return;
    }
    let mut rt = page(false);
    name(&mut rt, "line-1", "Them");
    tap(&mut rt, "speaker-save");
    assert_eq!(speakers(&mut rt), ["Them", "Them", "Them"]);
    assert!(rt.find("line-2/transcript-speaker").is_none());

    rt.update(|_, tx| tx.focus_in("line-2", "transcript-name-line", true));
    settle(&mut rt);
    assert_eq!(rt.presented("line-2/transcript-name-line").unwrap().1, 1.0);
    rt.key(Key::Text(" ".into()).into());
    settle(&mut rt);
    assert!(rt.find("speaker-name").is_some());
    rt.key(Key::Escape.into());
    settle(&mut rt);
    assert!(rt.find("speaker-name").is_none());
    rt.update(|_, tx| {
        assert_eq!(tx.focused(), Some("transcript-name-line"));
        let path = tx.focused_path().unwrap();
        assert!(path.contains("line-2/"), "{path}");
    });
    tap(&mut rt, "line-2/transcript-name-line");
    assert!(rt.find("speaker-name").is_some());
    rt.update(|s, _| {
        s.meeting_ui.naming.as_mut().unwrap().edit = TextEdit::new("Ravi");
    });
    settle(&mut rt);
    tap(&mut rt, "speaker-here");
    tap(&mut rt, "speaker-save");
    assert_eq!(speakers(&mut rt), ["Them", "Them", "Ravi"]);
    isolated_process::acknowledge_pass();
}

#[test]
fn another_devices_speakers_are_not_pressable() {
    if isolated() {
        return;
    }
    let mut rt = page(false);
    rt.update(|s, _| {
        s.meetings[0].device = Some("Studio".into());
        *s.meeting_ui.transcript_window.borrow_mut() = None;
    });
    settle(&mut rt);
    tap(&mut rt, "line-0/transcript-speaker");
    assert!(rt.state.meeting_ui.naming.is_none());
    isolated_process::acknowledge_pass();
}

#[test]
fn the_language_picker_needs_a_choice_and_narrows_as_you_type() {
    if isolated() {
        return;
    }
    let mut rt = page(true);
    open_more(&mut rt);
    tap(&mut rt, "transcribe-again");
    assert!(
        rt.find("transcribe-restore").is_none(),
        "nothing to restore"
    );
    assert!(rt.find("transcribe-dialog").is_some());
    offer(
        &mut rt,
        &[("hi", "Hindi"), ("ta", "Tamil"), ("te", "Telugu")],
    );
    assert!(disabled(&rt));
    tap(&mut rt, "transcribe-language-hi");
    assert!(!disabled(&rt));
    for (search, stopped) in [("t", true), ("tel", false), ("", false)] {
        search_for(&mut rt, search);
        assert_eq!(disabled(&rt), stopped, "searching {search:?}");
    }
    rt.key(Key::Escape.into());
    settle(&mut rt);
    assert!(rt.find("transcribe-dialog").is_none());
    isolated_process::acknowledge_pass();
}

#[test]
fn the_usual_languages_come_first_and_more_opens_the_rest() {
    if isolated() {
        return;
    }
    let mut rt = picker(&OFFERED);
    assert_eq!(listed(&rt), ["en", "hi", "te"]);
    tap(&mut rt, "transcribe-more");
    assert_eq!(listed(&rt), ["en", "hi", "te", "nl", "fr", "ta"]);
    assert!(rt.find("transcribe-more").is_none());
    rt.update(|_, tx| assert_eq!(tx.focused(), Some("transcribe-language-nl")));
    assert!(disabled(&rt), "opening the list picks nothing");
    tap(&mut rt, "transcribe-language-fr");
    assert!(!disabled(&rt));
    isolated_process::acknowledge_pass();
}

#[test]
fn only_offered_languages_are_listed_and_a_lone_usual_one_is_not_picked() {
    if isolated() {
        return;
    }
    let mut rt = picker(&[("nl", "Dutch"), ("en", "English"), ("te", "Telugu")]);
    assert_eq!(listed(&rt), ["en", "te"]);
    offer(&mut rt, &[("nl", "Dutch"), ("te", "Telugu")]);
    assert_eq!(listed(&rt), ["te"]);
    assert!(rt.find("transcribe-more").is_some());
    assert!(disabled(&rt), "Telugu is not picked for the user");
    offer(&mut rt, &[("en", "English"), ("hi", "Hindi")]);
    assert!(rt.find("transcribe-more").is_none(), "nothing more to show");
    offer(&mut rt, &[("nl", "Dutch"), ("fr", "French")]);
    assert_eq!(listed(&rt), ["nl", "fr"]);
    assert!(rt.find("transcribe-more").is_none());
    isolated_process::acknowledge_pass();
}

#[test]
fn a_search_finds_every_language_and_keeps_what_it_picked() {
    if isolated() {
        return;
    }
    let mut rt = picker(&OFFERED);
    search_for(&mut rt, "h");
    assert_eq!(listed(&rt), ["en", "hi", "nl", "fr"]);
    assert!(rt.find("transcribe-more").is_none());
    search_for(&mut rt, "tam");
    assert_eq!(listed(&rt), ["ta"]);
    assert!(!disabled(&rt), "the only one a search leaves is picked");
    search_for(&mut rt, "");
    assert_eq!(listed(&rt), ["en", "hi", "te"]);
    assert!(disabled(&rt), "a language only searched for is not kept");

    search_for(&mut rt, "tam");
    tap(&mut rt, "transcribe-language-ta");
    search_for(&mut rt, "h");
    assert!(disabled(&rt), "Tamil is picked but not on show");
    rt.update(|s, _| {
        s.transcribe.picker.as_mut().unwrap().search.focused = true;
    });
    settle(&mut rt);
    rt.key(Key::Enter.into());
    settle(&mut rt);
    assert!(rt.find("transcribe-dialog").is_some(), "nothing started");

    search_for(&mut rt, "");
    assert_eq!(listed(&rt), ["en", "hi", "te", "ta"]);
    assert!(!disabled(&rt));
    tap(&mut rt, "transcribe-more");
    assert_eq!(listed(&rt), ["en", "hi", "te", "nl", "fr", "ta"]);
    rt.update(|_, tx| assert_eq!(tx.focused(), Some("transcribe-language-nl")));
    assert!(!disabled(&rt), "Tamil is still picked");
    isolated_process::acknowledge_pass();
}

/// Nothing sits beside the test binary, so the real lookup finds no speech worker.
#[test]
fn the_language_picker_says_why_it_is_empty() {
    if isolated() {
        return;
    }
    let mut rt = page(true);
    open_more(&mut rt);
    tap(&mut rt, "transcribe-again");
    let found = loop {
        let wait = std::time::Duration::from_secs(30);
        if let crate::ui::Event::TranscribeAgain(found) =
            rt.state.events_rx.recv_timeout(wait).unwrap()
        {
            break found;
        }
    };
    rt.update(|s, _| s.transcribe_message(found));
    settle(&mut rt);
    let words = picker_words(&rt);
    assert!(words.contains("speech worker is missing"), "{words}");
    for (reason, said) in [
        (NoLanguages::NoModel, "No speech model is downloaded"),
        (NoLanguages::Unknown, "Could not check your speech models"),
    ] {
        rt.update(|s, _| s.transcribe_message(transcribe_again::Msg::Languages(Err(reason))));
        settle(&mut rt);
        let words = picker_words(&rt);
        assert!(words.contains(said), "{reason:?}: {words}");
    }
    isolated_process::acknowledge_pass();
}

#[test]
fn restore_is_available_beside_the_language_choices() {
    if isolated() {
        return;
    }
    let mut rt = page(true);
    rt.set_viewport((390.0, 844.0), 1.0);
    settle(&mut rt);
    std::fs::write(
        core::meetings_dir()
            .join(ID)
            .join("previous-transcript.json"),
        "{}",
    )
    .unwrap();
    open_more(&mut rt);
    tap(&mut rt, "transcribe-again");
    offer(&mut rt, &OFFERED);
    let restore = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("transcribe-restore"))
        .unwrap();
    assert_eq!(restore.visible, restore.rect);
    assert!(rt.find("transcribe-start").is_some());
    tap(&mut rt, "transcribe-restore");
    assert!(rt.find("transcribe-dialog").is_none());
    isolated_process::acknowledge_pass();
}

#[test]
fn a_meeting_without_its_recording_can_only_restore() {
    if isolated() {
        return;
    }
    let mut rt = page(false);
    let previous = core::meetings_dir()
        .join(ID)
        .join("previous-transcript.json");
    std::fs::write(previous, "{}").unwrap();
    open_more(&mut rt);
    assert!(rt.find("transcribe-restore").is_none());
    let row = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("transcribe-again"))
        .unwrap();
    assert_eq!(row.label.as_deref(), Some("Restore previous transcript"));
    tap(&mut rt, "transcribe-again");
    assert!(rt.find("transcribe-start").is_none());
    assert!(rt.find("transcribe-restore").is_some());
    rt.update(|_, tx| tx.focus("transcribe-restore", true));
    settle(&mut rt);
    rt.key(Key::Enter.into());
    settle(&mut rt);
    assert!(rt.find("transcribe-dialog").is_none());
    isolated_process::acknowledge_pass();
}

#[test]
fn speakers_without_times_are_not_pressable() {
    if isolated() {
        return;
    }
    let mut rt = page(false);
    rt.update(|s, _| {
        let mut lines = s.meetings[0].lines.to_vec();
        for line in &mut lines {
            line.seconds = None;
            line.who = "Speaker A".into();
        }
        s.meetings[0].lines = lines.into();
    });
    settle(&mut rt);
    tap(&mut rt, "line-0/transcript-speaker");
    assert!(rt.state.meeting_ui.naming.is_none());
    isolated_process::acknowledge_pass();
}
