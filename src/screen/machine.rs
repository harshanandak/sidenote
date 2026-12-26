use super::{Clip, Destination, Kept, Press, Selection, Source, SourceId, State, View};

const STALE: &str = "That changed a moment ago. Try again.";
const BUSY: &str = "A recording is already in progress.";
const MEETING_BLOCK: &str = "A meeting is using the microphone.";
const MEETING_TOOK_MIC: &str =
    "A meeting took the microphone. The rest of this recording has no voice.";

/// One trip through the chooser and what follows it. The caller picks the number and
/// never uses one twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session(pub u64);

/// What the worker or the engine reports about one session.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The current choices. Send again when they change.
    Sources {
        sources: Vec<Source>,
        /// Why the microphone can't be used, apart from meetings.
        mic_block: Option<String>,
    },
    /// The first picture was captured.
    FirstSample,
    /// The microphone opened or closed. Shown as reported, even if it should be closed.
    Mic(bool),
    /// Recorded time in milliseconds.
    Progress(u64),
    Warning(String),
    /// Capture and microphone are both closed, or their process is dead.
    Closed,
    /// The video file is whole and checked. `Closed` must come first; before it, this
    /// is ignored.
    Finalized(Clip),
    /// The files and their link to `note` are stored for good.
    Committed {
        note: Destination,
        clip: Clip,
        warning: Option<String>,
    },
    /// Everything a discarded recording left is removed.
    Discarded,
    /// Listing, capture, saving or attaching failed. `Closed` must still follow if
    /// capture had begun.
    Fault {
        reason: String,
        kept: Kept,
    },
}

/// What the engine must do next.
#[derive(Clone, Debug, PartialEq)]
pub enum Order {
    List(Session),
    /// Show the new view before capture starts.
    Begin(Session, Selection),
    /// Close the microphone now and keep capturing.
    ReleaseMic(Session),
    /// Close capture and microphone, then finish the video.
    Stop(Session),
    /// Close capture and microphone, then remove only this session's files.
    Discard(Session),
    /// Store the clip in the note, making the note first for `NewNote`. A repeat
    /// with the same capture id must not make a second note.
    Attach(Session, Destination, Clip),
}

#[derive(Debug)]
pub struct Step<'a> {
    pub view: &'a View,
    /// Whether `view` differs from the one before.
    pub changed: bool,
    pub order: Option<Order>,
}

/// The rules of screen recording, without capture, files or a clock.
#[derive(Clone, Debug)]
pub struct Machine {
    view: View,
    meeting: bool,
    run: Run,
}

#[derive(Clone, Debug, Default)]
struct Run {
    session: Option<Session>,
    /// The revision at Record. An older Stop belongs to an earlier recording.
    began: Option<u64>,
    active: Option<Selection>,
    mic_block: Option<String>,
    mic_taken: bool,
    closed: bool,
    discarding: bool,
    discarded: bool,
    attaching: bool,
    fault: Option<(String, Kept)>,
}

impl Machine {
    /// `record` is `Err` with a plain reason where recording can't work.
    pub fn new(record: Result<(), String>) -> Self {
        Self {
            view: View::idle(record),
            meeting: false,
            run: Run::default(),
        }
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    /// `fresh` becomes the session if this press opens the chooser.
    pub fn press(
        &mut self,
        revision: u64,
        action: Press,
        fresh: Session,
    ) -> Result<Step<'_>, String> {
        let before = self.view.revision;
        if action != Press::Stop && revision != before {
            return Err(STALE.into());
        }
        let order = match action {
            Press::Choose(note) => self.choose(note, fresh)?,
            Press::Cancel => {
                if !matches!(self.view.state, State::Choosing { .. }) {
                    return Err("There is nothing to cancel.".into());
                }
                self.idle();
                None
            }
            Press::Record(source, mic) => self.record(source, mic)?,
            Press::Stop => self.stop(revision)?,
            Press::DiscardConfirmed => self.discard()?,
            Press::Dismiss => {
                if !matches!(self.view.state, State::Saved { .. } | State::Failed { .. }) {
                    return Err("There is nothing to dismiss.".into());
                }
                self.idle();
                None
            }
            Press::RetryAttach => self.retry()?,
            Press::Area(..) => return Err("Recording an area isn't available yet.".into()),
            Press::Pause | Press::Resume => return Err("Pausing isn't available yet.".into()),
            Press::Add(_) | Press::Undo(_) => return Err("Marks aren't available yet.".into()),
            Press::BeginComment(_) | Press::EndComment(_) => {
                return Err("Voice comments aren't available yet.".into());
            }
        };
        Ok(Step {
            changed: self.view.revision != before,
            view: &self.view,
            order,
        })
    }

    /// An event from any session but the current one changes nothing.
    pub fn event(&mut self, session: Session, event: Event) -> Step<'_> {
        let (changed, order) = if self.run.session == Some(session) {
            self.handle(session, event)
        } else {
            (false, None)
        };
        Step {
            view: &self.view,
            changed,
            order,
        }
    }

    /// Call when a meeting starts or ends, recording or not. A meeting that starts
    /// takes the microphone, and the recording doesn't get it back. `mic_live` stays
    /// true until the engine reports the microphone closed.
    pub fn meeting(&mut self, running: bool) -> Step<'_> {
        self.meeting = running;
        let mut order = None;
        let changed = if self.capturing() {
            let take = running && self.wants_mic();
            if take {
                self.run.mic_taken = true;
                self.warn(MEETING_TOOK_MIC);
                order = self.run.session.map(Order::ReleaseMic);
            }
            take
        } else {
            self.refresh(None)
        };
        Step {
            view: &self.view,
            changed,
            order,
        }
    }

    fn choose(&mut self, note: Destination, fresh: Session) -> Result<Option<Order>, String> {
        match &self.view.state {
            State::Idle
            | State::Saved { .. }
            | State::Failed {
                kept: Kept::Nothing,
                ..
            } => {}
            State::Choosing { .. } => return Err("Finish or cancel the open choice first.".into()),
            State::Failed { .. } => return Err("Dismiss the last recording first.".into()),
            _ => return Err(BUSY.into()),
        }
        self.view.can.record.clone()?;
        self.idle();
        self.run.session = Some(fresh);
        self.view.state = State::Choosing {
            note,
            sources: Vec::new(),
            mic_block: self.mic_block(),
        };
        Ok(Some(Order::List(fresh)))
    }

    fn record(&mut self, id: SourceId, mic: bool) -> Result<Option<Order>, String> {
        let State::Choosing {
            note,
            sources,
            mic_block,
        } = &self.view.state
        else {
            return Err(if self.capturing() {
                BUSY.into()
            } else {
                "Choose what to record first.".into()
            });
        };
        let Some(source) = sources.iter().find(|source| source.id == id) else {
            return Err("That screen or window is gone. Choose another.".into());
        };
        if let (true, Some(reason)) = (mic, mic_block) {
            return Err(reason.clone());
        }
        let active = Selection {
            note: note.clone(),
            source: source.clone(),
            mic,
        };
        self.view.warning = None;
        self.go(State::Starting(active.clone()));
        self.run.began = Some(self.view.revision);
        self.run.active = Some(active.clone());
        Ok(self
            .run
            .session
            .map(|session| Order::Begin(session, active)))
    }

    fn stop(&mut self, revision: u64) -> Result<Option<Order>, String> {
        match self.run.began {
            None => Err("Nothing is being recorded.".into()),
            Some(began) if !(began..=self.view.revision).contains(&revision) => Err(STALE.into()),
            Some(_) => Ok(self.close()),
        }
    }

    /// Starts closing capture, once.
    fn close(&mut self) -> Option<Order> {
        if !self.capturing() || self.view.stopping {
            return None;
        }
        self.view.stopping = true;
        self.view.revision += 1;
        self.run.session.map(Order::Stop)
    }

    fn discard(&mut self) -> Result<Option<Order>, String> {
        if !self.capturing() || self.run.discarding {
            return Err("There is no recording to discard.".into());
        }
        self.run.discarding = true;
        self.run.fault = None;
        self.view.stopping = true;
        self.view.revision += 1;
        Ok(self.run.session.map(Order::Discard))
    }

    fn retry(&mut self) -> Result<Option<Order>, String> {
        let (
            State::Failed {
                kept: Kept::Playable(clip),
                ..
            },
            Some(active),
            Some(session),
        ) = (&self.view.state, &self.run.active, self.run.session)
        else {
            return Err("There is no finished video to add.".into());
        };
        let order = Order::Attach(session, active.note.clone(), clip.clone());
        let active = active.clone();
        self.run.attaching = true;
        self.go(State::Saving {
            active,
            percent: None,
        });
        Ok(Some(order))
    }

    fn handle(&mut self, session: Session, event: Event) -> (bool, Option<Order>) {
        let capturing = self.capturing();
        let saving = matches!(self.view.state, State::Saving { .. });
        let choosing = matches!(self.view.state, State::Choosing { .. });
        let changed = match event {
            Event::Sources { sources, mic_block } if choosing => {
                self.run.mic_block = mic_block;
                self.refresh(Some(sources))
            }
            Event::FirstSample => {
                let State::Starting(active) = &self.view.state else {
                    return (false, None);
                };
                self.view.state = State::Recording {
                    active: active.clone(),
                    elapsed_ms: 0,
                };
                true
            }
            Event::Mic(open) if capturing && !self.run.closed => {
                let changed = std::mem::replace(&mut self.view.mic_live, open) != open;
                let release = open && !self.wants_mic();
                return (changed, release.then_some(Order::ReleaseMic(session)));
            }
            Event::Progress(now) => match &mut self.view.state {
                State::Recording { elapsed_ms, .. } if now > *elapsed_ms => {
                    *elapsed_ms = now;
                    true
                }
                _ => false,
            },
            Event::Warning(text) if choosing || capturing || saving => self.warn(&text),
            Event::Closed if capturing && !self.run.closed => {
                self.run.closed = true;
                let mic_was_live = std::mem::replace(&mut self.view.mic_live, false);
                self.settle() || mic_was_live
            }
            Event::Discarded if capturing && self.run.discarding => {
                self.run.discarded = true;
                self.settle()
            }
            Event::Finalized(clip) if saving && !self.run.attaching => {
                self.run.attaching = true;
                let note = self.run.active.as_ref().map(|active| active.note.clone());
                return (false, note.map(|note| Order::Attach(session, note, clip)));
            }
            Event::Committed {
                note,
                clip,
                warning,
            } if saving && self.run.attaching => {
                self.commit(note, clip, warning);
                true
            }
            Event::Fault { reason, kept } if capturing => {
                match &mut self.run.fault {
                    Some((_, old)) if kept != Kept::Nothing => *old = kept,
                    Some(_) => {}
                    none => *none = Some((reason, kept)),
                }
                if !self.run.closed {
                    let order = self.close();
                    return (order.is_some(), order);
                }
                self.settle()
            }
            Event::Fault { reason, kept } if choosing || saving => {
                self.fail(reason, kept);
                true
            }
            _ => false,
        };
        (changed, None)
    }

    /// Leaves the recording once capture and microphone are closed.
    fn settle(&mut self) -> bool {
        if !self.run.closed {
            return false;
        }
        if let Some((reason, kept)) = self.run.fault.take() {
            self.fail(reason, kept);
        } else if self.run.discarding {
            if !self.run.discarded {
                return false;
            }
            self.idle();
        } else if let State::Recording { active, .. } = &self.view.state {
            let active = active.clone();
            self.go(State::Saving {
                active,
                percent: None,
            });
        } else {
            self.fail(
                "The recording stopped before it began.".into(),
                Kept::Nothing,
            );
        }
        true
    }

    /// The clip counts as saved only in the note that was chosen, or in a real new one.
    fn commit(&mut self, note: Destination, clip: Clip, warning: Option<String>) {
        let right = match self.run.active.as_ref().map(|active| &active.note) {
            Some(Destination::NewNote) => matches!(note, Destination::Note(_)),
            chosen => chosen == Some(&note),
        };
        if !right {
            self.fail(
                "The video is finished but couldn't be added to the note.".into(),
                Kept::Playable(clip),
            );
            return;
        }
        if let Some(text) = warning {
            self.warn(&text);
        }
        let warning = self.view.warning.take();
        self.go(State::Saved {
            note,
            clip,
            warning,
        });
    }

    fn capturing(&self) -> bool {
        matches!(
            self.view.state,
            State::Starting(_) | State::Recording { .. }
        )
    }

    /// Whether this recording asked for the microphone and may still have it.
    fn wants_mic(&self) -> bool {
        let asked = self.run.active.as_ref().is_some_and(|active| active.mic);
        asked && !self.run.mic_taken && !self.run.closed
    }

    fn mic_block(&self) -> Option<String> {
        if self.meeting {
            Some(MEETING_BLOCK.into())
        } else {
            self.run.mic_block.clone()
        }
    }

    /// Updates the open chooser, with new sources if given.
    fn refresh(&mut self, new: Option<Vec<Source>>) -> bool {
        let block = self.mic_block();
        let State::Choosing {
            sources, mic_block, ..
        } = &mut self.view.state
        else {
            return false;
        };
        let new = new.unwrap_or_else(|| sources.clone());
        if *sources == new && *mic_block == block {
            return false;
        }
        *sources = new;
        *mic_block = block;
        self.view.revision += 1;
        true
    }

    fn warn(&mut self, text: &str) -> bool {
        match &mut self.view.warning {
            Some(shown) if shown.contains(text) => return false,
            Some(shown) => {
                shown.push(' ');
                shown.push_str(text);
            }
            none => *none = Some(text.to_owned()),
        }
        true
    }

    /// Moves to a state in which nothing is being closed and no microphone is open.
    fn go(&mut self, state: State) {
        self.view.state = state;
        self.view.stopping = false;
        self.view.mic_live = false;
        self.view.revision += 1;
    }

    fn fail(&mut self, reason: String, kept: Kept) {
        self.run.attaching = false;
        self.go(State::Failed { reason, kept });
    }

    fn idle(&mut self) {
        self.run = Run::default();
        self.view.warning = None;
        self.go(State::Idle);
    }
}
