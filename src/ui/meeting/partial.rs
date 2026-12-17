//! Live unfinished summary preview watched in the background while a notes job runs.
//! Kept apart from `Meeting` so exports, Ask, Memory, tasks and sync never see it.
use crate::ui::{Event, State, notes_status};
use rune::Waker;
use sidenote::core::{
    self, Meeting,
    notes::{attempt, partial},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, mpsc::Sender},
    time::{Duration, SystemTime},
};

pub(super) const UNFINISHED_NOTICE: &str =
    "Unfinished summary — still writing. Tasks and source links appear when it is checked.";
const CHECK_EVERY: Duration = Duration::from_millis(250);
type Stamp = (u64, Option<SystemTime>);

struct Watch {
    id: String,
    root: PathBuf,
    stop: Arc<(Mutex<bool>, Condvar)>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        *self.stop.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.stop.1.notify_all();
    }
}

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
        read: impl FnOnce() -> (Option<partial::Text>, Option<A>),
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
        self.stamp = stamp;
        let (next, attempt) = if stamp.is_some() {
            self.reads += 1;
            read()
        } else {
            (None, None)
        };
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
        let live = |r: &Path, i: &str| {
            attempt::active(r, i)
                .ok()
                .flatten()
                .filter(|a| !a.cancelled(r).unwrap_or(true))
        };
        self.step_with(
            || match partial::read(&root, &id)
                .ok()
                .flatten()
                .zip(live(&root, &id))
            {
                Some((t, a)) => (Some(t), Some(a)),
                None => (None, None),
            },
            |expected| live(&root, &id).as_ref() == Some(expected),
        )
    }
}

#[derive(Default)]
pub(in crate::ui) struct Preview {
    generation: u64,
    watching: Option<Watch>,
    shown: Option<(String, partial::Text)>,
}
impl Preview {
    pub(in crate::ui) fn sync(
        &mut self,
        target: Option<&str>,
        root: &Path,
        events: &Sender<Event>,
        waker: Option<&Waker>,
    ) -> bool {
        let Some(id) = target else {
            let had = self.shown.take().is_some();
            if self.watching.take().is_some() || had {
                self.generation = self.generation.wrapping_add(1);
            }
            return had;
        };
        if self
            .watching
            .as_ref()
            .is_some_and(|w| w.id == id && w.root == root)
        {
            return false;
        }
        let changed = self.shown.take_if(|(shown_id, _)| shown_id != id).is_some();
        self.watching = None;
        let Some(waker) = waker.cloned() else {
            return changed;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let (w_stop, w_root, w_id, tx) = (
            stop.clone(),
            root.to_path_buf(),
            id.to_owned(),
            events.clone(),
        );
        let _ = std::thread::Builder::new()
            .name("sidenote-partial".into())
            .spawn(move || {
                let mut probe = Probe::new(w_root, w_id.clone());
                loop {
                    if let Some(text) = probe.step() {
                        if tx
                            .send(Event::PartialSummary(w_id.clone(), generation, text))
                            .is_err()
                        {
                            break;
                        }
                        waker();
                    }
                    let g = w_stop.0.lock().unwrap_or_else(|e| e.into_inner());
                    if *g
                        || *w_stop
                            .1
                            .wait_timeout(g, CHECK_EVERY)
                            .unwrap_or_else(|e| e.into_inner())
                            .0
                    {
                        break;
                    }
                }
            });
        self.watching = Some(Watch {
            id: id.to_owned(),
            root: root.to_path_buf(),
            stop,
        });
        changed
    }
    pub(in crate::ui) fn apply(
        &mut self,
        id: String,
        generation: u64,
        text: Option<partial::Text>,
    ) -> bool {
        if generation != self.generation || self.watching.as_ref().is_some_and(|w| w.id != id) {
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
        self.watching.as_ref().map(|w| w.id.as_str())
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
