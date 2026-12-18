//! Live unfinished summary preview watched on the refresh worker while a notes job runs.
//! Kept apart from `Meeting` so exports, Ask, Memory, tasks and sync never see it.
use crate::ui::{State, notes_status, refresh};
use sidenote::core::{
    self, Meeting,
    notes::{attempt, partial},
};
use std::{
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(super) const UNFINISHED_NOTICE: &str =
    "Unfinished summary — still writing. Tasks and source links appear when it is checked.";
type Stamp = (u64, Option<SystemTime>);

/// Checks one meeting's partial summary file, reading it only when its metadata changes
/// and returning `Some(...)` only when the displayed text changes.
pub(in crate::ui) struct Probe<A = attempt::Identity> {
    root: PathBuf,
    id: String,
    stamp: Option<Stamp>,
    attempt: Option<A>,
    shown: Option<partial::Text>,
    reads: usize,
}
impl<A> Probe<A> {
    pub(in crate::ui) fn new(root: PathBuf, id: String) -> Self {
        Self {
            root,
            id,
            stamp: None,
            attempt: None,
            shown: None,
            reads: 0,
        }
    }
    #[cfg(test)]
    pub(in crate::ui) fn reads(&self) -> usize {
        self.reads
    }
    pub(in crate::ui) fn step_with(
        &mut self,
        read: impl FnOnce() -> Result<(Option<partial::Text>, Option<A>), ()>,
        live: impl FnOnce(&A) -> bool,
    ) -> Option<Option<partial::Text>> {
        let path = self
            .root
            .join("local/notes-partial")
            .join(format!("{}.json", self.id));
        let stamp = core::file_reads::checked_metadata(&path)
            .ok()
            .map(|m| (m.len(), m.modified().ok()));
        if stamp == self.stamp {
            if self.shown.is_some() && !self.attempt.as_ref().is_some_and(live) {
                (self.attempt, self.shown) = (None, None);
                return Some(None);
            }
            return None;
        }
        let (next, attempt) = if stamp.is_some() {
            self.reads += 1;
            match read() {
                Ok(value) => value,
                Err(()) => return None,
            }
        } else {
            (None, None)
        };
        self.stamp = stamp;
        self.attempt = attempt;
        (next != self.shown).then(|| {
            self.shown = next.clone();
            next
        })
    }
}
impl Probe<attempt::Identity> {
    pub(in crate::ui) fn step(&mut self) -> Option<Option<partial::Text>> {
        let (root, id) = (self.root.clone(), self.id.clone());
        let live = |r: &Path, i: &str| -> Result<Option<attempt::Identity>, ()> {
            let Some(a) = attempt::active(r, i).map_err(|_| ())? else {
                return Ok(None);
            };
            Ok((!a.cancelled(r).map_err(|_| ())?).then_some(a))
        };
        self.step_with(
            || {
                let text = match partial::read(&root, &id) {
                    Ok(text) => text,
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
                    Err(_) => return Err(()),
                };
                let active = live(&root, &id)?;
                Ok(match text.zip(active) {
                    Some((t, a)) => (Some(t), Some(a)),
                    None => (None, None),
                })
            },
            |expected| live(&root, &id).ok().flatten().as_ref() == Some(expected),
        )
    }
}

#[derive(Default)]
pub(in crate::ui) struct Preview {
    generation: u64,
    watching: Option<(String, PathBuf)>,
    shown: Option<(String, partial::Text)>,
}
impl Preview {
    pub(in crate::ui) fn sync(
        &mut self,
        target: Option<&str>,
        root: &Path,
        refresh: Option<&refresh::Handle>,
    ) -> bool {
        let Some(id) = target else {
            let had = self.shown.take().is_some();
            if self.watching.take().is_some() || had {
                self.generation = self.generation.wrapping_add(1);
                if let Some(handle) = refresh {
                    handle.watch_partial(None);
                }
            }
            return had;
        };
        if self
            .watching
            .as_ref()
            .is_some_and(|(w_id, w_root)| w_id == id && w_root == root)
        {
            return false;
        }
        let changed = self.shown.take_if(|(shown_id, _)| shown_id != id).is_some();
        self.watching = None;
        let Some(handle) = refresh else {
            return changed;
        };
        self.generation = self.generation.wrapping_add(1);
        handle.watch_partial(Some((id.to_owned(), root.to_path_buf(), self.generation)));
        self.watching = Some((id.to_owned(), root.to_path_buf()));
        changed
    }
    pub(in crate::ui) fn apply(
        &mut self,
        id: String,
        generation: u64,
        text: Option<partial::Text>,
    ) -> bool {
        if generation != self.generation
            || self.watching.as_ref().is_some_and(|(w_id, _)| w_id != &id)
        {
            return false;
        }
        let next = text.map(|t| (id, t));
        (next != self.shown).then(|| self.shown = next).is_some()
    }
    pub(in crate::ui) fn set_scene(&mut self, id: String, text: partial::Text) {
        self.shown = Some((id, text));
    }
    #[cfg(test)]
    pub(in crate::ui) fn watching_id(&self) -> Option<&str> {
        self.watching.as_ref().map(|(id, _)| id.as_str())
    }
}

pub(super) fn shown<'a>(s: &'a State, m: &Meeting) -> Option<&'a partial::Text> {
    if m.device.is_some() || !notes_status::job_running(s, m) {
        return None;
    }
    let (id, text) = s.meeting_ui.partial.shown.as_ref()?;
    (id == &m.id).then_some(text)
}

pub(super) fn preview_title<'a>(m: &Meeting, partial: &'a partial::Text) -> Option<&'a str> {
    let title = partial.title.trim();
    let has_body = !partial.context.is_empty() || !partial.topics.is_empty();
    (!title.is_empty() && (title != m.title.trim() || !has_body)).then_some(title)
}

pub(super) fn as_summary(partial: &partial::Text) -> core::Summary {
    let point = |pt: &partial::Point| core::Point {
        kind: if pt.kind.is_empty() {
            "fact".into()
        } else {
            pt.kind.clone()
        },
        text: pt.text.clone(),
        ..Default::default()
    };
    let topic = |t: &partial::Topic| core::Topic {
        title: t.title.clone(),
        points: t.points.iter().map(point).collect(),
    };
    core::Summary {
        title: partial.title.clone(),
        context: partial.context.clone(),
        topics: partial.topics.iter().map(topic).collect(),
        ..Default::default()
    }
}
