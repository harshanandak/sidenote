//! The process that records the screen for one session. The app starts it, talks to it
//! over private pipes and always ends it. Started any other way, it exits.
#![cfg_attr(windows, windows_subsystem = "windows")]

use sidenote_screen_worker::{
    Bounds, Incoming, MAX_SOURCES, Outgoing, Reply, Request, Source, VERSION, refused,
};
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

const NO_CAPTURE: &str = "Recording the screen isn't available yet.";
const _: () = assert!(sidenote_screen::MAX_TARGETS <= MAX_SOURCES);

fn list(app: u32) -> Result<Vec<Source>, String> {
    let targets = sidenote_screen::list(app)?;
    Ok(targets
        .into_iter()
        .map(|target| Source {
            id: target.id,
            window: target.window,
            label: target.label,
            bounds: target.bounds.map(|b| Bounds {
                x: b.x,
                y: b.y,
                w: b.w,
                h: b.h,
            }),
        })
        .collect())
}

fn main() -> ExitCode {
    let (input, output) = (io::stdin(), io::stdout());
    if std::env::args_os().len() > 1 || input.is_terminal() || output.is_terminal() {
        return ExitCode::from(2);
    }
    match serve(input.lock(), output.lock(), list) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// One session from Hello to the end. Any message out of place is an error, and so ends
/// the process. `look` lists the sources, given the app's process id.
fn serve(
    input: impl Read,
    output: impl Write,
    look: impl Fn(u32) -> Result<Vec<Source>, String>,
) -> io::Result<()> {
    let mut input = Incoming::new(input, None);
    let app = match input.next_message()? {
        Some(Request::Hello { version, app }) if version == VERSION => app,
        None => return Ok(()),
        _ => return Err(refused("expected Hello")),
    };
    let mut output = Outgoing::new(output, input.session().unwrap_or_default());
    output.send(&Reply::Ready { version: VERSION })?;
    match input.next_message()? {
        Some(Request::List) => {}
        None => return Ok(()),
        _ => return Err(refused("expected List")),
    }
    let sources = match look(app) {
        Ok(sources) => sources,
        Err(reason) => return output.send(&Reply::Fault(reason)),
    };
    let ids: Vec<u64> = sources.iter().map(|source| source.id).collect();
    output.send(&Reply::Sources {
        sources,
        mic_block: None,
    })?;
    match input.next_message()? {
        Some(Request::Begin { source, .. }) if ids.contains(&source) => {}
        None => return Ok(()),
        _ => return Err(refused("expected Begin")),
    }
    output.send(&Reply::Fault(NO_CAPTURE.into()))?;
    let mut released = false;
    loop {
        match input.next_message()? {
            Some(Request::ReleaseMic) if !released => {
                released = true;
                output.send(&Reply::Mic(false))?;
            }
            Some(Request::Stop) => return output.send(&Reply::Closed),
            Some(Request::Discard) => {
                output.send(&Reply::Closed)?;
                return output.send(&Reply::Discarded);
            }
            None => return Ok(()),
            Some(_) => return Err(refused("already begun")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO: Request = Request::Hello {
        version: VERSION,
        app: 42,
    };
    const BEGIN: Request = Request::Begin {
        source: 1,
        mic: false,
    };

    fn sources() -> Vec<Source> {
        vec![Source {
            id: 1,
            window: true,
            label: "Editor".into(),
            bounds: None,
        }]
    }

    /// Whether the session ended without an error, and what was answered.
    fn talk(requests: &[Request]) -> (bool, Vec<Reply>) {
        let (mut asked, mut answered) = (Vec::new(), Vec::new());
        let mut out = Outgoing::new(&mut asked, 7);
        for request in requests {
            out.send(request).unwrap();
        }
        let clean = serve(asked.as_slice(), &mut answered, |app| {
            assert_eq!(app, 42);
            Ok(sources())
        })
        .is_ok();
        let mut input = Incoming::new(answered.as_slice(), Some(7));
        let replies = std::iter::from_fn(|| input.next_message().unwrap()).collect();
        (clean, replies)
    }

    #[test]
    fn a_session_lists_refuses_to_capture_and_closes() {
        let (clean, replies) = talk(&[HELLO, Request::List, BEGIN, Request::Stop]);
        assert!(clean);
        assert_eq!(
            replies,
            [
                Reply::Ready { version: VERSION },
                Reply::Sources {
                    sources: sources(),
                    mic_block: None,
                },
                Reply::Fault(NO_CAPTURE.into()),
                Reply::Closed,
            ]
        );
        let (clean, replies) = talk(&[
            HELLO,
            Request::List,
            BEGIN,
            Request::ReleaseMic,
            Request::Discard,
        ]);
        assert!(clean);
        assert_eq!(
            replies[3..],
            [Reply::Mic(false), Reply::Closed, Reply::Discarded]
        );
    }

    #[test]
    fn a_closed_pipe_ends_the_session_at_any_point() {
        let all = [HELLO, Request::List, BEGIN, Request::ReleaseMic];
        for count in 0..=all.len() {
            assert!(talk(&all[..count]).0, "{count}");
        }
    }

    #[test]
    fn a_message_out_of_place_ends_the_session() {
        let old = Request::Hello {
            version: VERSION + 1,
            app: 42,
        };
        let unknown = Request::Begin {
            source: 2,
            mic: false,
        };
        let release = Request::ReleaseMic;
        for requests in [
            vec![Request::List],
            vec![old],
            vec![HELLO, HELLO],
            vec![HELLO, BEGIN],
            vec![HELLO, Request::List, Request::List],
            vec![HELLO, Request::List, Request::Stop],
            vec![HELLO, Request::List, unknown],
            vec![HELLO, Request::List, BEGIN, BEGIN],
            vec![HELLO, Request::List, BEGIN, release.clone(), release],
        ] {
            assert!(!talk(&requests).0, "{requests:?}");
        }
    }
}
