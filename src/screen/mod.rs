//! SideNote's own screen recording: what the screens show and may press, the
//! state machine the capture engine drives, and a scripted stand-in for scenes.
//! The machine is pure. The store handles finished local recordings.

mod attach;
mod bundle;
mod fake;
mod machine;
pub mod store;
mod supervisor;
#[cfg(test)]
mod tests;

pub use fake::Fake;
pub use machine::{Event, Machine, Order, Session, Step};
use std::path::PathBuf;
pub use supervisor::{Supervisor, available};

/// Where the finished clip goes. Fixed by [`Press::Choose`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Note(String),
    Meeting(String),
    NewNote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MarkId(pub u64);

/// Physical pixels on the whole desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RectPx {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// Coordinates run from 0 to 1 across the full picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Ink(Vec<[f32; 2]>),
    /// Two opposite corners: x0, y0, x1, y1.
    Highlight([f32; 4]),
    Pin([f32; 2]),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub id: MarkId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub shape: Shape,
    /// Index into [`Clip::pictures`]. `None` until saved, or if no picture fits.
    pub picture: Option<usize>,
}

/// A voice comment on one mark.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub mark: MarkId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub audio: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub at_ms: u64,
    pub png: PathBuf,
}

/// A finished, playable video. The paths are for reading on this computer only.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub capture_id: String,
    pub video: PathBuf,
    pub duration_ms: u64,
    pub pictures: Vec<Picture>,
    pub marks: Vec<Mark>,
    pub comments: Vec<Comment>,
}

/// What is left after a failure.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    Nothing,
    /// The video is whole but isn't in the note; [`Press::RetryAttach`] tries again.
    Playable(Clip),
    /// An id for local material that may be recoverable. It is not a playable file.
    Recovery(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Display,
    Window,
    Area(RectPx),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: SourceId,
    pub kind: Kind,
    pub label: String,
    /// Always set for a display.
    pub bounds: Option<RectPx>,
}

/// `mic` is what the person asked for; [`View::mic_live`] is what is happening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub note: Destination,
    pub source: Source,
    pub mic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Choosing {
        note: Destination,
        sources: Vec<Source>,
        /// Why the microphone can't be used, if it can't.
        mic_block: Option<String>,
    },
    Starting(Selection),
    Recording {
        active: Selection,
        elapsed_ms: u64,
    },
    /// `percent` is `None` unless the progress is really measured.
    Saving {
        active: Selection,
        percent: Option<u8>,
    },
    /// `note` is the note or meeting that holds the clip, never `NewNote`.
    Saved {
        note: Destination,
        clip: Clip,
        warning: Option<String>,
    },
    Failed {
        reason: String,
        kept: Kept,
    },
}

/// Which controls work. Hide a control whose flag is false.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Can {
    /// `Err` is a plain reason to show.
    pub record: Result<(), String>,
    pub area: bool,
    pub pause: bool,
    pub marks: bool,
    pub comments: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// Changes when the possible actions or the choices change, never with time.
    pub revision: u64,
    pub state: State,
    pub can: Can,
    /// True from Stop or Discard until capture and microphone are closed. Keep the
    /// recording indicator up while it is.
    pub stopping: bool,
    pub mic_live: bool,
    pub paused: bool,
    pub marks: Vec<Mark>,
    /// The mark whose voice comment is being recorded.
    pub commenting: Option<MarkId>,
    pub warning: Option<String>,
}

impl View {
    /// The first view. Of the controls in [`Can`], only `record` can be on for now.
    pub fn idle(record: Result<(), String>) -> Self {
        Self {
            revision: 0,
            state: State::Idle,
            can: Can {
                record,
                area: false,
                pause: false,
                marks: false,
                comments: false,
            },
            stopping: false,
            mic_live: false,
            paused: false,
            marks: Vec::new(),
            commenting: None,
            warning: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Choose(Destination),
    /// Works only while choosing.
    Cancel,
    /// The source, and whether to record the microphone.
    Record(SourceId, bool),
    /// Saves the clip. Accepted with an old revision of the same recording.
    Stop,
    /// Send only after the person confirmed.
    DiscardConfirmed,
    Dismiss,
    /// Puts a playable clip in its note again. Never records again.
    RetryAttach,
    Area(SourceId, RectPx),
    Pause,
    Resume,
    Add(Shape),
    Undo(MarkId),
    BeginComment(MarkId),
    EndComment(MarkId),
}

/// The one screen session that every window shares.
pub trait Screen {
    fn view(&self) -> &View;
    /// `revision` is the one the pressed control was drawn from. An error is a
    /// plain sentence to show, and means nothing changed.
    fn press(&mut self, revision: u64, action: Press) -> Result<(), String>;
    /// Takes in what happened since the last call without waiting. True on change.
    fn poll(&mut self) -> bool;
}
