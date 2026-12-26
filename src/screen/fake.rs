use super::{
    Clip, Destination, Kept, Kind, Press, RectPx, Screen, Selection, Source, SourceId, State, View,
};
use std::collections::VecDeque;

/// Shows a fixed list of views, one per press or [`Fake::tick`]. It doesn't look at
/// which control was pressed; [`super::Machine`] holds the real rules.
#[derive(Clone, Debug)]
pub struct Fake {
    now: View,
    next: VecDeque<View>,
}

impl Fake {
    pub fn new(now: View, next: impl IntoIterator<Item = View>) -> Self {
        Self {
            now,
            next: next.into_iter().collect(),
        }
    }

    /// Moves to the next view. False at the end of the script.
    pub fn tick(&mut self) -> bool {
        match self.next.pop_front() {
            Some(view) => {
                self.now = view;
                true
            }
            None => false,
        }
    }

    /// A whole recording: Choose, Record, tick to 0:00, tick to 1:05, Stop, tick to
    /// Saving, tick to Saved, Dismiss.
    pub fn recording() -> Self {
        let active = selection();
        let recording = |elapsed_ms| State::Recording {
            active: active.clone(),
            elapsed_ms,
        };
        let stopping = View {
            stopping: true,
            ..view(4, recording(65_000))
        };
        let saving = State::Saving {
            active: active.clone(),
            percent: None,
        };
        let saved = State::Saved {
            note: active.note.clone(),
            clip: Clip {
                capture_id: "demo-1".into(),
                video: "demo-1.mp4".into(),
                duration_ms: 65_000,
                pictures: Vec::new(),
                marks: Vec::new(),
                comments: Vec::new(),
            },
            warning: None,
        };
        Self::new(
            view(0, State::Idle),
            [
                view(2, choosing()),
                view(3, State::Starting(active.clone())),
                view(3, recording(0)),
                view(3, recording(65_000)),
                stopping,
                view(5, saving),
                view(6, saved),
                view(7, State::Idle),
            ],
        )
    }

    /// Choose, then Cancel.
    pub fn cancelled() -> Self {
        Self::new(
            view(0, State::Idle),
            [view(2, choosing()), view(3, State::Idle)],
        )
    }

    /// Choose, Record, tick to a failure before anything was recorded, Dismiss.
    pub fn fails_starting() -> Self {
        let starting = view(3, State::Starting(selection()));
        let failed = State::Failed {
            reason: "That window closed. Choose another.".into(),
            kept: Kept::Nothing,
        };
        Self::new(
            view(0, State::Idle),
            [
                view(2, choosing()),
                starting,
                view(5, failed),
                view(6, State::Idle),
            ],
        )
    }
}

impl Screen for Fake {
    fn view(&self) -> &View {
        &self.now
    }

    fn press(&mut self, revision: u64, action: Press) -> Result<(), String> {
        let current = revision == self.now.revision || action == Press::Stop;
        if current && self.tick() {
            Ok(())
        } else {
            Err("Try again.".into())
        }
    }

    /// Always false, so a screen that polls every frame stays on its view.
    fn poll(&mut self) -> bool {
        false
    }
}

fn view(revision: u64, state: State) -> View {
    View {
        revision,
        state,
        ..View::idle(Ok(()))
    }
}

fn editor() -> Source {
    Source {
        id: SourceId(2),
        kind: Kind::Window,
        label: "Editor".into(),
        bounds: None,
    }
}

fn selection() -> Selection {
    Selection {
        note: Destination::Note("demo-note".into()),
        source: editor(),
        mic: false,
    }
}

fn choosing() -> State {
    let display = Source {
        id: SourceId(1),
        kind: Kind::Display,
        label: "Display 1".into(),
        bounds: Some(RectPx {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        }),
    };
    State::Choosing {
        note: selection().note,
        sources: vec![display, editor()],
        mic_block: None,
    }
}
