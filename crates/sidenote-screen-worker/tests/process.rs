//! The real process over real pipes. It captures nothing.

use sidenote_screen_worker::{Incoming, Outgoing, Reply, Request, VERSION};
use std::process::{Command, Stdio};

fn worker(input: Stdio) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sidenote-screen-worker"));
    command.stdin(input).stdout(Stdio::piped());
    command
}

#[test]
fn started_by_hand_it_exits_without_a_word() {
    let flagged = worker(Stdio::null()).arg("--record").output().unwrap();
    assert_eq!(flagged.status.code(), Some(2));
    assert!(flagged.stdout.is_empty());
    let plain = worker(Stdio::null()).output().unwrap();
    assert!(plain.stdout.is_empty());
}

#[test]
fn it_answers_hello_and_exits_when_the_app_goes_away() {
    let mut child = worker(Stdio::piped()).spawn().unwrap();
    let mut asks = Outgoing::new(child.stdin.take().unwrap(), 7);
    let mut answers = Incoming::new(child.stdout.take().unwrap(), Some(7));
    let hello = Request::Hello {
        version: VERSION,
        app: std::process::id(),
    };
    asks.send(&hello).unwrap();
    let ready = Reply::Ready { version: VERSION };
    assert_eq!(answers.next_message().unwrap(), Some(ready));
    drop(asks);
    assert_eq!(answers.next_message::<Reply>().unwrap(), None);
    assert!(child.wait().unwrap().success());
}
