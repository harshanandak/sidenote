//! One screen session shared by the window, floating controls and tray.
use super::{State, window};
use sidenote::screen::{Screen, State as Phase};

#[derive(Default)]
pub(super) struct Slot {
    source: Option<Box<dyn Screen + Send + Sync>>,
    elapsed: u64,
    #[cfg(any(windows, test))]
    generation: u64,
    reported: Option<u64>,
}

impl Slot {
    #[cfg(test)]
    pub(super) fn install(&mut self, fake: sidenote::screen::Fake) {
        self.generation += 1;
        self.source = Some(Box::new(fake));
        self.elapsed = 0;
        self.reported = None;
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
