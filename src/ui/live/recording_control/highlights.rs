//! Marks a moment of the running meeting and shows the mark beside its words.
use super::super::*;
use crate::ui::icons;
use sidenote::core::{
    self,
    highlights::{self, Highlight},
};

/// The highlights of one meeting, read once and kept in step with what is saved.
pub(in crate::ui::live) type Known = std::cell::RefCell<Option<(String, Arc<[Highlight]>)>>;

const STARTING: &str = "The recording is still starting.";
const NOT_SAVED: &str = "The highlight could not be saved.";

impl Live {
    /// The highlighted moments of this meeting, in seconds from its start.
    pub(in crate::ui::live) fn highlight_times(&self) -> Vec<u64> {
        let Some(meeting) = &self.session else {
            return Vec::new();
        };
        let mut known = self.highlights.borrow_mut();
        if known.as_ref().is_none_or(|(id, _)| *id != meeting.id) {
            let saved = highlights::read(&core::state_dir(), &meeting.id);
            *known = Some((meeting.id.clone(), saved.into()));
        }
        known.as_ref().map_or_else(Vec::new, |(_, saved)| {
            highlights::times(saved, &meeting.parts)
        })
    }
}

/// The lines spoken around the highlighted moments.
pub(in crate::ui::live) fn lines(times: &[u64], lines: &[LiveLine]) -> BTreeSet<usize> {
    let words = |line: &LiveLine| line.text != "Recording resumed";
    let starts = lines.iter().map(|line| words(line).then_some(line.seconds));
    highlights::marked(times, starts)
}

/// The mark at the end of a highlighted transcript line.
pub(in crate::ui::live) fn mark(p: Palette) -> El {
    icons::draw(icons::HIGHLIGHT, icons::INLINE, p.warn)
        .key("live-transcript-highlight")
        .role("img")
        .label("Highlighted")
}

#[cfg_attr(not(windows), allow(dead_code))]
impl State {
    /// Saves a highlight at the present moment of the live meeting.
    pub(in crate::ui) fn highlight_now(&mut self) -> Result<(), &'static str> {
        let live = self.live.as_ref().ok_or(STARTING)?;
        let meeting = live.session.as_ref().ok_or(STARTING)?;
        let part = meeting.parts.last().ok_or(STARTING)?;
        let active = hex::recording_id(self).filter(|id| !id.is_empty());
        let running = match active {
            Some(id) if id == part.id => hex::part_elapsed_ms(self),
            Some(_) => return Err(STARTING),
            None => None,
        };
        let highlight = Highlight {
            part: part.id.clone(),
            offset_ms: running.unwrap_or(part.duration_ms),
        };
        highlights::add(&core::state_dir(), &meeting.id, highlight).map_err(|_| NOT_SAVED)?;
        live.highlights.replace(None);
        self.meeting_ui.highlights_changed();
        Ok(())
    }
}
