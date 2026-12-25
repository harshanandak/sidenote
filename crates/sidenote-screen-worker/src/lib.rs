//! The messages between the app and the screen recording process, which is separate so
//! that a graphics driver fault can't take the app or a meeting down.
//!
//! A message is a little-endian `u32` length and that many bytes of JSON. Each names
//! its session and carries the next number in its direction, starting at 0. Either
//! side ends the conversation at the first message that breaks a rule.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

/// Raise on any incompatible change. The process refuses other versions.
pub const VERSION: u32 = 1;
/// The largest message either side sends or accepts.
pub const MAX_BYTES: u32 = 512 * 1024;
/// The most screens and windows in one [`Reply::Sources`].
pub const MAX_SOURCES: usize = 256;

/// Only these fixed diagnostics can cross the worker boundary into the app.
pub const NO_CAPTURE: &str = "Recording the screen isn't available yet.";
pub const LIST_FAILED: &str = "Couldn't list the connected displays and open windows.";
pub const SOURCE_GONE: &str = sidenote_screen::windows::targets::SOURCE_GONE;

/// App to process.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    /// Always first. `app` is the app's process id, whose windows are never listed.
    Hello { version: u32, app: u32 },
    /// Once, after [`Reply::Ready`].
    List,
    /// Once, with an id from [`Reply::Sources`].
    Begin { source: u64, mic: bool },
    /// Close the microphone and keep capturing.
    ReleaseMic,
    /// Close capture and microphone, then finish the video.
    Stop,
    /// Close capture and microphone, then remove what this process wrote. May follow
    /// `Stop`.
    Discard,
}

/// Process to app.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub enum Reply {
    Ready {
        version: u32,
    },
    Sources {
        sources: Vec<Source>,
        mic_block: Option<String>,
    },
    /// The first picture was captured.
    FirstSample,
    Mic(bool),
    /// Recorded milliseconds. Sent at least once a second while recording.
    Progress(u64),
    Warning(String),
    /// Capture and microphone are both closed.
    Closed,
    /// Follows `Closed` after [`Request::Discard`].
    Discarded,
    /// A plain sentence to show.
    Fault(String),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: u64,
    pub window: bool,
    pub label: String,
    /// Always set for a display.
    pub bounds: Option<Bounds>,
}

/// Physical pixels on the whole desktop.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Frame<T> {
    session: u64,
    seq: u64,
    body: T,
}

/// Reads one direction, checking length, session and number.
pub struct Incoming<R> {
    input: R,
    session: Option<u64>,
    seq: u64,
}

impl<R: Read> Incoming<R> {
    /// Without a `session`, the first message sets it.
    pub fn new(input: R, session: Option<u64>) -> Self {
        Self {
            input,
            session,
            seq: 0,
        }
    }

    pub fn session(&self) -> Option<u64> {
        self.session
    }

    /// The next message, or `None` if the other side closed the pipe between messages.
    pub fn next_message<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        let mut size = [0; 4];
        loop {
            match self.input.read(&mut size[..1]) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.input.read_exact(&mut size[1..])?;
        let size = u32::from_le_bytes(size);
        if size > MAX_BYTES {
            return Err(refused("message too long"));
        }
        let mut bytes = vec![0; size as usize];
        self.input.read_exact(&mut bytes)?;
        let frame: Frame<T> =
            serde_json::from_slice(&bytes).map_err(|_| refused("invalid message"))?;
        if *self.session.get_or_insert(frame.session) != frame.session {
            return Err(refused("another session"));
        }
        if frame.seq != self.seq {
            return Err(refused("repeated or out of order"));
        }
        self.seq += 1;
        Ok(Some(frame.body))
    }
}

/// Writes one direction.
pub struct Outgoing<W> {
    output: W,
    session: u64,
    seq: u64,
}

impl<W: Write> Outgoing<W> {
    pub fn new(output: W, session: u64) -> Self {
        Self {
            output,
            session,
            seq: 0,
        }
    }

    pub fn send<T: Serialize>(&mut self, body: &T) -> io::Result<()> {
        let bytes = serde_json::to_vec(&Frame {
            session: self.session,
            seq: self.seq,
            body,
        })?;
        let size = u32::try_from(bytes.len())
            .ok()
            .filter(|size| *size <= MAX_BYTES)
            .ok_or_else(|| refused("message too long"))?;
        self.seq += 1;
        self.output.write_all(&size.to_le_bytes())?;
        self.output.write_all(&bytes)?;
        self.output.flush()
    }
}

/// The error for a message that breaks the rules.
pub fn refused(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: io::ErrorKind = io::ErrorKind::InvalidData;

    fn wire(session: u64, count: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut out = Outgoing::new(&mut bytes, session);
        for _ in 0..count {
            out.send(&Request::List).unwrap();
        }
        bytes
    }

    fn kind(bytes: &[u8], session: Option<u64>) -> io::ErrorKind {
        let mut input = Incoming::new(bytes, session);
        loop {
            match input.next_message::<Request>() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("every message was accepted"),
                Err(error) => return error.kind(),
            }
        }
    }

    #[test]
    fn messages_arrive_in_order_and_end_cleanly() {
        let bytes = wire(7, 2);
        let mut input = Incoming::new(bytes.as_slice(), None);
        for _ in 0..2 {
            assert_eq!(input.next_message().unwrap(), Some(Request::List));
        }
        assert_eq!(input.session(), Some(7));
        assert_eq!(input.next_message::<Request>().unwrap(), None);
    }

    #[test]
    fn repeated_skipped_and_foreign_messages_are_refused() {
        let one = wire(7, 1);
        let second = wire(7, 2).split_off(one.len());
        let foreign = wire(8, 2).split_off(one.len());
        assert_eq!(kind(&[one.clone(), one.clone()].concat(), None), REFUSED);
        assert_eq!(kind(&second, None), REFUSED);
        assert_eq!(kind(&one, Some(8)), REFUSED);
        assert_eq!(kind(&[one, foreign].concat(), None), REFUSED);
    }

    #[test]
    fn invalid_messages_do_not_echo_private_fields() {
        let mut bytes = Vec::new();
        Outgoing::new(&mut bytes, 7).send(&"private title").unwrap();
        let error = Incoming::new(bytes.as_slice(), None)
            .next_message::<Reply>()
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid message");
    }

    #[test]
    fn long_cut_and_unknown_messages_are_refused() {
        assert_eq!(kind(&(MAX_BYTES + 1).to_le_bytes(), None), REFUSED);
        let one = wire(7, 1);
        let cut = io::ErrorKind::UnexpectedEof;
        assert_eq!(kind(&one[..2], None), cut);
        assert_eq!(kind(&one[..one.len() - 1], None), cut);
        for json in [
            r#"{"session":7,"seq":0,"body":"Record"}"#,
            r#"{"session":7,"seq":0,"body":"List","path":"x"}"#,
            r#"{"session":7,"seq":0,"body":{"Begin":{"source":1,"mic":false,"path":"x"}}}"#,
        ] {
            let mut bytes = (json.len() as u32).to_le_bytes().to_vec();
            bytes.extend(json.as_bytes());
            assert_eq!(kind(&bytes, None), REFUSED, "{json}");
        }
        let long = Reply::Fault("x".repeat(MAX_BYTES as usize));
        assert!(Outgoing::new(Vec::new(), 7).send(&long).is_err());
    }
}
