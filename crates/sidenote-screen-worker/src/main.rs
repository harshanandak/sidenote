//! The process that records the screen for one session. The app starts it, talks to it
//! over private pipes and always ends it. Started any other way, it exits.
#![cfg_attr(windows, windows_subsystem = "windows")]

use sidenote_screen::windows::targets::{Catalog, DisplayInfo, WindowInfo};
use sidenote_screen_worker::{
    Bounds, Incoming, LIST_FAILED, MAX_SOURCES, NO_CAPTURE, Outgoing, Reply, Request, SOURCE_GONE,
    Source, VERSION, refused,
};
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

const _: () = assert!(sidenote_screen::MAX_TARGETS <= MAX_SOURCES);

fn snapshot() -> Result<(Vec<DisplayInfo>, Vec<WindowInfo>), String> {
    #[cfg(windows)]
    {
        Ok((
            sidenote_screen::windows::targets::enumerate_displays()?,
            sidenote_screen::windows::targets::enumerate_windows()?,
        ))
    }
    #[cfg(not(windows))]
    {
        Err(sidenote_screen::NOT_HERE.into())
    }
}

fn to_sources(targets: Vec<sidenote_screen::Target>) -> Vec<Source> {
    targets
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
        .collect()
}

fn main() -> ExitCode {
    let (input, output) = (io::stdin(), io::stdout());
    if std::env::args_os().len() > 1 || input.is_terminal() || output.is_terminal() {
        return ExitCode::from(2);
    }
    match serve(input.lock(), output.lock(), snapshot) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// One session from Hello to the end. Any message out of place is an error, and so ends
/// the process. `look` captures the current displays and windows.
fn serve(
    input: impl Read,
    output: impl Write,
    mut look: impl FnMut() -> Result<(Vec<DisplayInfo>, Vec<WindowInfo>), String>,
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
    let catalog = match look() {
        Ok((displays, windows)) => Catalog::from_snapshots(displays, windows, app),
        Err(_) => return output.send(&Reply::Fault(LIST_FAILED.into())),
    };
    let sources = to_sources(catalog.targets());
    output.send(&Reply::Sources {
        sources,
        mic_block: None,
    })?;
    let source = match input.next_message()? {
        Some(Request::Begin { source, .. }) => source,
        None => return Ok(()),
        _ => return Err(refused("expected Begin")),
    };
    let valid = catalog.identity(source).is_some()
        && look()
            .and_then(|(displays, windows)| catalog.validate(source, &displays, &windows))
            .is_ok();
    let diagnostic = if valid { NO_CAPTURE } else { SOURCE_GONE };
    output.send(&Reply::Fault(diagnostic.into()))?;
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
    use std::collections::VecDeque;

    const HELLO: Request = Request::Hello {
        version: VERSION,
        app: 42,
    };
    const BEGIN: Request = Request::Begin {
        source: 1,
        mic: false,
    };

    type Snapshot = Result<(Vec<DisplayInfo>, Vec<WindowInfo>), String>;

    fn display(handle: isize, device: &str, bounds: sidenote_screen::Bounds) -> DisplayInfo {
        DisplayInfo {
            handle,
            device: device.into(),
            bounds,
            primary: true,
        }
    }

    fn window(hwnd: isize, pid: u32, title: &str) -> WindowInfo {
        WindowInfo {
            hwnd,
            pid,
            title: title.into(),
            visible: true,
            cloaked: false,
            tool_window: false,
            app_window: false,
            has_owner: false,
        }
    }

    fn initial_windows() -> Vec<WindowInfo> {
        vec![window(10, 42, "SideNote"), window(20, 300, "Editor")]
    }

    fn expected_sources() -> Vec<Source> {
        vec![Source {
            id: 1,
            window: true,
            label: "Editor".into(),
            bounds: None,
        }]
    }

    /// Whether the session ended without an error, and what was answered.
    fn talk_with(requests: &[Request], snapshots: Vec<Snapshot>) -> (bool, Vec<Reply>) {
        let mut queue = VecDeque::from(snapshots);
        let (mut asked, mut answered) = (Vec::new(), Vec::new());
        let mut out = Outgoing::new(&mut asked, 7);
        for request in requests {
            out.send(request).unwrap();
        }
        let clean = serve(asked.as_slice(), &mut answered, || {
            queue
                .pop_front()
                .unwrap_or_else(|| Ok((Vec::new(), initial_windows())))
        })
        .is_ok();
        let mut input = Incoming::new(answered.as_slice(), Some(7));
        let replies = std::iter::from_fn(|| input.next_message().unwrap()).collect();
        (clean, replies)
    }

    fn talk(requests: &[Request]) -> (bool, Vec<Reply>) {
        talk_with(
            requests,
            vec![
                Ok((Vec::new(), initial_windows())),
                Ok((Vec::new(), initial_windows())),
            ],
        )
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
                    sources: expected_sources(),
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
    fn begin_rejects_vanished_unknown_reused_changed_and_failed_sources_safely() {
        let unknown = Request::Begin {
            source: 99,
            mic: false,
        };
        let (clean, replies) = talk_with(
            &[HELLO, Request::List, unknown, Request::Stop],
            vec![Ok((Vec::new(), initial_windows()))],
        );
        assert!(clean);
        assert_eq!(
            replies[2..],
            [Reply::Fault(SOURCE_GONE.into()), Reply::Closed]
        );

        let secret = "Private Secret Title";
        let reused = window(20, 404, secret);
        let changed_display = display(
            1,
            r"\\.\DISPLAY1",
            sidenote_screen::Bounds {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
        );
        let moved_display = display(
            1,
            r"\\.\DISPLAY1",
            sidenote_screen::Bounds {
                x: 100,
                y: 0,
                w: 2560,
                h: 1440,
            },
        );
        for (first, second) in [
            (
                Ok((Vec::new(), initial_windows())),
                Ok((Vec::new(), Vec::new())),
            ),
            (
                Ok((Vec::new(), initial_windows())),
                Ok((Vec::new(), vec![reused])),
            ),
            (
                Ok((vec![changed_display], Vec::new())),
                Ok((vec![moved_display], Vec::new())),
            ),
            (Ok((Vec::new(), initial_windows())), Err(secret.into())),
        ] {
            let (clean, replies) = talk_with(
                &[HELLO, Request::List, BEGIN, Request::Stop],
                vec![first, second],
            );
            assert!(clean);
            assert_eq!(
                replies[2..],
                [Reply::Fault(SOURCE_GONE.into()), Reply::Closed]
            );
            assert!(!format!("{:?}", replies[2]).contains(secret));
        }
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
        let release = Request::ReleaseMic;
        for requests in [
            vec![Request::List],
            vec![old],
            vec![HELLO, HELLO],
            vec![HELLO, BEGIN],
            vec![HELLO, Request::List, Request::List],
            vec![HELLO, Request::List, Request::Stop],
            vec![HELLO, Request::List, BEGIN, BEGIN],
            vec![HELLO, Request::List, BEGIN, release.clone(), release],
        ] {
            assert!(!talk(&requests).0, "{requests:?}");
        }
    }
}
