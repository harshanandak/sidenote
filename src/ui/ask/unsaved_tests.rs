//! An Ask answer whose save fails, through the real window. The save is made to fail by putting a
//! folder where the chat's lock file goes, so reads still work and no test waits on a clock.
use super::{
    State,
    dock_tests::{click, home, settle},
    unsaved::{RETRY, TITLE},
};
use crate::ui::{AskRun, isolated_process};
use rune::{Runtime, TextEdit};
use sidenote::core::{self, Message};
use std::{path::PathBuf, sync::mpsc};

const MARKER: &str = "SIDENOTE_ASK_UNSAVED_TEST";
const MEETING: &str = "1800000000000-1";
const QUESTION: &str = "When does the beta ship?";
const ANSWER: &str = "The beta ships on Friday.";

struct BlockedSaves(PathBuf);

impl BlockedSaves {
    fn new(s: &State, chat: &str) -> Self {
        let name = blake3::hash(format!("{chat}.json").as_bytes()).to_hex();
        let lock = s
            .store
            .root
            .join("local/locks")
            .join(format!("{name}.lock"));
        if lock.is_file() {
            std::fs::remove_file(&lock).unwrap();
        }
        std::fs::create_dir_all(&lock).unwrap();
        Self(lock)
    }

    fn release(self) {
        std::fs::remove_dir(self.0).unwrap();
    }
}

fn ask(s: &mut State, chat: &str) -> AskRun {
    let (saved, question) = s
        .store
        .append_message_identified(
            chat,
            Message {
                role: "user".into(),
                text: QUESTION.into(),
                ..Default::default()
            },
        )
        .unwrap();
    if s.ask_key() == chat {
        s.saved = saved;
    }
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(ANSWER.to_string())).unwrap();
    let mut run = AskRun::stand_in("Codex", &[], 0);
    run.submitted_message_id = Some(question);
    run.rx = rx;
    run
}

fn texts(s: &State, chat: &str) -> Vec<String> {
    let saved = s.store.load(chat).unwrap();
    saved.messages.into_iter().map(|m| m.text).collect()
}

fn count(rt: &Runtime<State>, text: &str) -> usize {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting && e.text.as_deref() == Some(text))
        .count()
}

fn write_meeting() {
    crate::test_paths::isolate();
    let folder = core::meetings_dir().join(MEETING);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("english-summary.json"),
        br#"{"title":"Synthetic planning"}"#,
    )
    .unwrap();
}

fn open_meeting(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        s.selected = Some(MEETING.into());
        s.load_saved();
    });
    settle(rt);
    assert_eq!(rt.state.ask_key(), MEETING);
}

#[test]
fn a_failed_save_keeps_the_answer_and_try_again_saves_it_once() {
    if isolated_process::run(
        MARKER,
        "ui::ask::unsaved_tests::a_failed_save_keeps_the_answer_and_try_again_saves_it_once",
        |_| {},
    ) {
        return;
    }
    let chat = core::ALL_KEY;
    let mut rt = home((1320.0, 800.0));
    let run = ask(&mut rt.state, chat);
    let blocked = BlockedSaves::new(&rt.state, chat);
    rt.update(|s, _| s.finish_ask(chat, run, None));
    settle(&mut rt);
    assert_eq!(texts(&rt.state, chat), [QUESTION]);
    assert_eq!((count(&rt, ANSWER), count(&rt, TITLE)), (1, 1));
    let shown = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(ANSWER))
        .unwrap();
    let [x, y, _, h] = shown.rect;
    rt.pointer_move(x + 2.0, y + h / 2.0);
    rt.pointer_down(x + 2.0, y + h / 2.0);
    rt.pointer_move(x + 80.0, y + h / 2.0);
    rt.pointer_up(x + 80.0, y + h / 2.0);
    settle(&mut rt);
    let selected = rt.selected_text().expect("the kept answer is selectable");
    assert!(
        !selected.is_empty() && ANSWER.contains(selected.as_str()),
        "{selected}"
    );

    click(&mut rt, RETRY);
    assert_eq!(texts(&rt.state, chat), [QUESTION]);
    assert_eq!((count(&rt, ANSWER), count(&rt, TITLE)), (1, 1));

    rt.update(|s, _| {
        s.question = TextEdit::new("And after that?");
        s.send("And after that?");
    });
    settle(&mut rt);
    assert!(rt.state.asks.is_empty(), "the next question went out");
    assert_eq!(rt.state.question.text, "And after that?");
    assert_eq!(texts(&rt.state, chat), [QUESTION]);
    assert_eq!(count(&rt, ANSWER), 1);

    blocked.release();
    click(&mut rt, RETRY);
    assert_eq!(texts(&rt.state, chat), [QUESTION, ANSWER]);
    assert_eq!((count(&rt, ANSWER), count(&rt, TITLE)), (1, 0));
    assert!(rt.find(RETRY).is_none());
    assert_eq!(
        rt.state.saved.messages.last().unwrap().runner.as_deref(),
        Some("Codex")
    );
    assert!(rt.state.save_unsaved_answer(chat));
    assert_eq!(texts(&rt.state, chat), [QUESTION, ANSWER]);
    isolated_process::acknowledge_pass();
}

#[test]
fn an_answer_that_fails_to_save_in_another_chat_is_saved_under_its_own_chat() {
    if isolated_process::run(
        MARKER,
        "ui::ask::unsaved_tests::an_answer_that_fails_to_save_in_another_chat_is_saved_under_its_own_chat",
        |_| {},
    ) {
        return;
    }
    write_meeting();
    let mut rt = home((1320.0, 800.0));
    open_meeting(&mut rt);
    let run = ask(&mut rt.state, MEETING);
    rt.update(|s, _| {
        s.go_home();
        s.load_saved();
    });
    settle(&mut rt);
    assert_eq!(rt.state.ask_key(), core::ALL_KEY);
    let blocked = BlockedSaves::new(&rt.state, MEETING);
    rt.update(|s, _| s.finish_ask(MEETING, run, None));
    settle(&mut rt);
    assert_eq!(count(&rt, ANSWER), 0);
    assert!(rt.find(RETRY).is_none());
    assert!(rt.state.notice.is_some());

    blocked.release();
    assert!(rt.state.save_unsaved_answer(MEETING));
    assert_eq!(rt.state.notice, None);
    assert_eq!(texts(&rt.state, MEETING), [QUESTION, ANSWER]);
    assert!(texts(&rt.state, core::ALL_KEY).is_empty());
    assert!(rt.state.saved.messages.is_empty());
    isolated_process::acknowledge_pass();
}

#[test]
fn a_kept_answer_waits_in_its_chat_until_the_user_returns() {
    if isolated_process::run(
        MARKER,
        "ui::ask::unsaved_tests::a_kept_answer_waits_in_its_chat_until_the_user_returns",
        |_| {},
    ) {
        return;
    }
    write_meeting();
    let mut rt = home((1320.0, 800.0));
    let run = ask(&mut rt.state, MEETING);
    let blocked = BlockedSaves::new(&rt.state, MEETING);
    rt.update(|s, _| s.finish_ask(MEETING, run, None));
    open_meeting(&mut rt);
    assert_eq!((count(&rt, ANSWER), count(&rt, TITLE)), (1, 1));

    blocked.release();
    click(&mut rt, RETRY);
    assert_eq!(texts(&rt.state, MEETING), [QUESTION, ANSWER]);
    assert_eq!((count(&rt, ANSWER), count(&rt, TITLE)), (1, 0));
    isolated_process::acknowledge_pass();
}

#[test]
fn a_kept_answer_is_never_saved_twice_and_goes_with_its_chat() {
    if isolated_process::run(
        MARKER,
        "ui::ask::unsaved_tests::a_kept_answer_is_never_saved_twice_and_goes_with_its_chat",
        |_| {},
    ) {
        return;
    }
    let chat = core::ALL_KEY;
    let mut rt = home((1320.0, 800.0));
    let s = &mut rt.state;
    let run = ask(s, chat);
    let blocked = BlockedSaves::new(s, chat);
    s.finish_ask(chat, run, None);
    blocked.release();
    let kept = s.ask_settings.unsaved_answers[chat].clone();
    assert!(kept.id.is_some() && kept.at.is_some());
    s.saved.messages.push(Message::default());
    s.ask_settings.unsaved_answers.get_mut(chat).unwrap().id = None;
    assert!(s.unsaved_answer(chat).is_some());
    s.ask_settings
        .unsaved_answers
        .insert(chat.into(), kept.clone());
    s.store.append_message(chat, kept).unwrap();
    assert!(s.save_unsaved_answer(chat));
    assert_eq!(texts(s, chat), [QUESTION, ANSWER]);

    let run = ask(s, chat);
    let blocked = BlockedSaves::new(s, chat);
    s.finish_ask(chat, run, None);
    s.clear_thread();
    assert!(s.ask_settings.unsaved_answers.contains_key(chat));
    blocked.release();
    s.clear_thread();
    assert!(s.ask_settings.unsaved_answers.is_empty());
    assert!(texts(s, chat).is_empty());

    let run = ask(s, MEETING);
    let blocked = BlockedSaves::new(s, MEETING);
    s.finish_ask(MEETING, run, None);
    blocked.release();
    std::fs::write(
        s.store.root.join("local/deleted-meeting-ids.json"),
        format!(r#"{{"{MEETING}":"synthetic"}}"#),
    )
    .unwrap();
    assert!(s.save_unsaved_answer(MEETING));
    assert!(s.ask_settings.unsaved_answers.is_empty());
    assert_eq!(texts(s, MEETING), [QUESTION]);
    isolated_process::acknowledge_pass();
}
