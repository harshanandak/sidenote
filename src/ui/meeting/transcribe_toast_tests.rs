//! Every result of transcribing again is shown, whatever else has something to say.
use super::*;
use crate::ui::isolated_process;
use std::time::Instant;

fn finish(s: &mut State, words: &str) {
    s.transcribe_message(Msg::Restored(Err(Failure::Failed(words.into()))));
}

/// Lets each toast run out in turn, and lists what was up after each poll.
fn shown(s: &mut State) -> Vec<String> {
    let mut shown = Vec::new();
    for _ in 0..8 {
        crate::ui::poll(s, 0.0, &mut Tx::default());
        let Some((words, _)) = &s.toast else {
            break;
        };
        let words = words.clone();
        crate::ui::poll(s, 0.0, &mut Tx::default());
        assert_eq!(
            s.toast.as_ref().map(|(shown, _)| shown.as_str()),
            Some(words.as_str()),
            "a live toast was replaced before it expired"
        );
        shown.push(words);
        s.toast.as_mut().unwrap().1 = Instant::now();
    }
    shown
}

/// `None` in the process that only starts the test in one of its own.
fn with_undo_up() -> Option<State> {
    if isolated_process::run(
        "SIDENOTE_TRANSCRIBE_TOAST_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return None;
    }
    crate::test_paths::isolate();
    let mut s = State::new_in(None, false);
    s.toast = Some(("Accepted 2.".into(), Instant::now() + TOAST_FOR));
    s.memory.bulk_toast_action = true;
    Some(s)
}

#[test]
fn two_results_behind_an_undo_toast_are_both_shown() {
    let Some(mut s) = with_undo_up() else {
        return;
    };
    finish(&mut s, "First result");
    finish(&mut s, "Second result");
    assert_eq!(
        shown(&mut s),
        ["Accepted 2.", "First result", "Second result"]
    );
    isolated_process::acknowledge_pass();
}

#[test]
fn a_result_and_the_memory_toasts_waiting_with_it_are_all_shown() {
    let Some(mut s) = with_undo_up() else {
        return;
    };
    finish(&mut s, "Result");
    s.memory.settle_pending_toast = Some(("Settled".into(), "id".into(), false));
    s.memory.bulk_pending_toast = Some(("Accepted 3.".into(), ToastKind::Done, true));
    let shown = shown(&mut s);
    for words in ["Accepted 2.", "Result", "Settled", "Accepted 3."] {
        assert!(shown.iter().any(|shown| shown == words), "{shown:?}");
    }
    isolated_process::acknowledge_pass();
}
