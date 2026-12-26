//! One screen session shared by the window, floating controls and tray.
use super::{State, window};
use sidenote::screen::{Screen, State as Phase};

#[derive(Default)]
pub(super) struct Slot {
    source: Option<Box<dyn Screen + Send + Sync>>,
    elapsed: u64,
    generation: u64,
    choice: Option<SourceId>,
    mic: bool,
    trigger: String,
    discard: Option<Stamp>,
    error: Option<String>,
    reported: Option<u64>,
}

impl Slot {
    pub(super) fn install(&mut self, fake: sidenote::screen::Fake) {
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
        self.source = Some(Box::new(fake));
    }

    /// The same recording, further along.
    #[cfg(test)]
    pub(super) fn replace(&mut self, fake: sidenote::screen::Fake) {
        self.source = Some(Box::new(fake));
    }
}

impl State {
    pub(super) fn poll_screen_recording(&mut self) -> bool {
        let slot = &mut self.screen_recording;
        let Some(source) = &mut slot.source else {
            return false;
        };
        let changed = source.poll();
        let view = source.view();
        match &view.state {
            Phase::Starting(_) => slot.elapsed = 0,
            Phase::Recording { elapsed_ms, .. } => slot.elapsed = elapsed_ms / 1000,
            Phase::Failed { reason, .. }
                if slot.reported != Some(view.revision) && !window::can_show_screen_sign() =>
            {
                slot.reported = Some(view.revision);
                self.notice = Some(format!("Screen recording failed. {reason}"));
                return true;
            }
            _ => {}
        }
        changed
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sign {
    generation: u64,
    revision: u64,
    pub elapsed: u64,
    pub saving: bool,
    pub warning: Option<String>,
    pub failure: Option<String>,
}

#[cfg(any(windows, test))]
impl Sign {
    pub(super) fn active(&self) -> bool {
        self.failure.is_none() || self.saving
    }

    pub(super) fn id(&self) -> String {
        format!("{}:{}", self.generation, self.revision)
    }
}

#[cfg(any(windows, test))]
impl Slot {
    pub(super) fn sign(&self) -> Option<Sign> {
        let view = self.source.as_ref()?.view();
        let mut sign = Sign {
            generation: self.generation,
            revision: view.revision,
            elapsed: self.elapsed,
            saving: view.stopping,
            warning: view.warning.clone(),
            failure: None,
        };
        match &view.state {
            Phase::Starting(_) => sign.elapsed = 0,
            Phase::Recording { elapsed_ms, .. } => sign.elapsed = elapsed_ms / 1000,
            Phase::Saving { .. } => sign.saving = true,
            Phase::Failed { reason, .. } => sign.failure = Some(reason.clone()),
            _ if !view.stopping => return None,
            _ => {}
        }
        Some(sign)
    }
}

#[cfg(any(windows, test))]
impl State {
    /// Stops the recording `id` was drawn for. The revision it was drawn at goes along, because
    /// Stop still counts when something else changed since; the engine refuses one from an
    /// earlier recording.
    pub(super) fn stop_screen(&mut self, id: &str) {
        let drawn = id.split_once(':').and_then(|(generation, revision)| {
            Some((
                generation.parse::<u64>().ok()?,
                revision.parse::<u64>().ok()?,
            ))
        });
        let slot = &mut self.screen_recording;
        if let Some((generation, revision)) = drawn
            && let Some(sign) = slot.sign()
            && sign.active()
            && !sign.saving
            && sign.generation == generation
            && let Some(source) = &mut slot.source
        {
            slot.elapsed = sign.elapsed;
            if let Err(reason) = source.press(revision, sidenote::screen::Press::Stop) {
                self.notice = Some(reason);
            }
        }
    }
}

use super::{
    kit, roles,
    theme::Palette,
    widgets::{self, ButtonDisabled, ButtonRole, button},
};
use rune::{El, Tx, col, el, row};
use sidenote::screen::{Destination, Fake, Kept, Kind, Press, SourceId, View};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp(u64, u64);

impl Slot {
    fn current(&self) -> Option<(Stamp, &View)> {
        let view = self.source.as_ref()?.view();
        Some((Stamp(self.generation, view.revision), view))
    }

    fn matches(&self, stamp: Stamp) -> bool {
        self.current().is_some_and(|(now, _)| now == stamp)
    }

    fn send(&mut self, stamp: Stamp, press: Press) -> bool {
        let Some((now, view)) = self.current() else {
            return false;
        };
        if stamp != now
            && !(press == Press::Stop
                && stamp.0 == now.0
                && stamp.1 < now.1
                && matches!(view.state, Phase::Starting(_) | Phase::Recording { .. })
                && !view.stopping)
        {
            return false;
        }
        let Some(source) = &mut self.source else {
            return false;
        };
        self.error = source.press(stamp.1, press).err();
        self.error.is_none()
    }
}

pub(super) fn entry(s: &State, id: Option<&str>, p: Palette) -> Option<El> {
    let (stamp, view) = s.screen_recording.current()?;
    if !matches!(view.state, Phase::Idle) {
        return None;
    }
    let (note, trigger) = match id {
        Some(id) => {
            let note = if id
                .parse::<sidenote::core::personal_notes::PersonalNoteId>()
                .is_ok()
            {
                Destination::Note(id.into())
            } else {
                Destination::Meeting(id.into())
            };
            (note, format!("more-meeting-{id}-button"))
        }
        None => (Destination::NewNote, "meetings-title-more".into()),
    };
    Some(
        widgets::menu_row("Record the screen", p, None, None, None)
            .key("screen-choose")
            .on_press(move |s: &mut State| {
                let slot = &mut s.screen_recording;
                if !slot.matches(stamp) {
                    return;
                }
                s.more_menu = None;
                slot.trigger.clone_from(&trigger);
                slot.choice = None;
                slot.mic = false;
                if slot.send(stamp, Press::Choose(note.clone())) {
                    slot.generation += 1;
                }
            }),
    )
}

mod window_ui;
pub(super) use window_ui::{bar, overlay};

pub(super) fn scene(s: &mut State, ticks: usize) {
    s.hex_open = false;
    s.go_meetings();
    let mut fake = if ticks == 3 {
        Fake::fails_starting()
    } else {
        Fake::recording()
    };
    for _ in 0..ticks {
        fake.tick();
    }
    s.screen_recording.install(fake);
    s.screen_recording.trigger = "meetings-title-more".into();
}

#[cfg(test)]
mod tests;
