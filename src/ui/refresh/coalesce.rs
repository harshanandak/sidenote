use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(150);
const MAX_DELAY: Duration = Duration::from_millis(500);

pub(super) enum Hint {
    Root(PathBuf),
    AllRoots,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DirtyRoots {
    Roots(BTreeSet<PathBuf>),
    All,
}

impl Default for DirtyRoots {
    fn default() -> Self {
        Self::Roots(BTreeSet::new())
    }
}

impl DirtyRoots {
    fn add(&mut self, hint: Hint) {
        match hint {
            Hint::Root(root) => {
                if let Self::Roots(roots) = self {
                    roots.insert(root);
                }
            }
            Hint::AllRoots => *self = Self::All,
        }
    }

    fn merge(&mut self, other: Self) {
        match (self, other) {
            (target, Self::All) => *target = Self::All,
            (Self::Roots(roots), Self::Roots(other)) => roots.extend(other),
            (Self::All, Self::Roots(_)) => {}
        }
    }
}

struct Burst {
    first: Instant,
    last: Instant,
}

#[derive(Clone)]
pub(super) struct Scan {
    pub(super) id: u64,
    pub(super) roots: DirtyRoots,
}

#[derive(Default)]
pub(super) struct DirtySet {
    pending: DirtyRoots,
    burst: Option<Burst>,
    active: Option<Scan>,
    retry_at: Option<Instant>,
    last_id: u64,
}

impl DirtySet {
    pub(super) fn event(&mut self, now: Instant, hint: Hint) {
        self.pending.add(hint);
        self.burst
            .get_or_insert(Burst {
                first: now,
                last: now,
            })
            .last = now;
    }

    pub(super) fn has_pending(&self) -> bool {
        self.burst.is_some()
    }

    pub(super) fn due(&self) -> Option<Instant> {
        if self.active.is_some() {
            return None;
        }
        self.burst
            .as_ref()
            .map(|burst| {
                // Saturate at the event time: a clock near its limit scans at once instead of panicking.
                let quiet = burst.last.checked_add(QUIET).unwrap_or(burst.last);
                quiet.min(burst.first.checked_add(MAX_DELAY).unwrap_or(burst.first))
            })
            .into_iter()
            .chain(self.retry_at)
            .min()
    }

    pub(super) fn scan_started(&mut self, now: Instant) -> Option<Scan> {
        if now < self.due()? {
            return None;
        }
        self.start_scan()
    }

    pub(super) fn scan_started_now(&mut self) -> Option<Scan> {
        self.due()?;
        self.start_scan()
    }

    fn start_scan(&mut self) -> Option<Scan> {
        if self.active.is_some() {
            return None;
        }
        self.burst = None;
        self.retry_at = None;
        self.last_id += 1;
        let scan = Scan {
            id: self.last_id,
            roots: std::mem::take(&mut self.pending),
        };
        self.active = Some(scan.clone());
        Some(scan)
    }

    pub(super) fn scan_finished(&mut self, id: u64, retry_at: Option<Instant>) {
        let Some(scan) = self.active.take_if(|scan| scan.id == id) else {
            return;
        };
        if let Some(retry_at) = retry_at {
            self.pending.merge(scan.roots);
            self.retry_at = Some(retry_at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    fn root(path: &str) -> Hint {
        Hint::Root(PathBuf::from(path))
    }

    fn roots(paths: &[&str]) -> DirtyRoots {
        DirtyRoots::Roots(paths.iter().map(|path| PathBuf::from(*path)).collect())
    }

    #[test]
    fn burst_starts_one_scan_and_one_trailing_scan() {
        let start = Instant::now();
        let mut scheduler = DirtySet::default();
        scheduler.event(start, root("meetings"));
        scheduler.event(at(start, 20), root("peers"));
        scheduler.event(at(start, 50), root("meetings"));
        assert_eq!(scheduler.due(), Some(at(start, 200)));
        assert!(scheduler.scan_started(at(start, 199)).is_none());
        let first = scheduler.scan_started(at(start, 200)).unwrap();
        assert_eq!(first.roots, roots(&["meetings", "peers"]));
        let first_id = first.id;

        scheduler.event(at(start, 220), root("local"));
        scheduler.event(at(start, 250), root("local"));
        scheduler.event(at(start, 260), root("meetings"));
        assert_eq!(scheduler.due(), None);
        assert!(scheduler.scan_started(at(start, 430)).is_none());
        scheduler.scan_finished(first_id, None);
        assert_eq!(scheduler.due(), Some(at(start, 410)));
        scheduler.scan_finished(first_id, Some(at(start, 440)));

        let trailing = scheduler.scan_started(at(start, 430)).unwrap();
        assert_eq!(trailing.roots, roots(&["local", "meetings"]));
        let trailing_id = trailing.id;
        assert_ne!(first_id, trailing_id);
        scheduler.scan_finished(first_id, Some(at(start, 431)));
        assert!(scheduler.scan_started(at(start, 431)).is_none());
        scheduler.event(at(start, 440), root("peers"));
        scheduler.scan_finished(first_id, None);
        scheduler.scan_finished(trailing_id, None);
        assert_eq!(scheduler.due(), Some(at(start, 590)));
        let third = scheduler.scan_started(at(start, 590)).unwrap();
        assert_eq!(third.roots, roots(&["peers"]));
    }

    #[test]
    fn continuous_events_cannot_starve_max_deadline() {
        let start = Instant::now();
        let mut scheduler = DirtySet::default();
        for millis in (0..500).step_by(50) {
            let now = at(start, millis);
            scheduler.event(now, root("meetings"));
            assert!(scheduler.scan_started(now).is_none());
        }
        assert_eq!(scheduler.due(), Some(at(start, 500)));
        assert!(scheduler.scan_started(at(start, 499)).is_none());
        scheduler.event(at(start, 500), root("peers"));
        let scan = scheduler.scan_started(at(start, 500)).unwrap();
        assert_eq!(scan.roots, roots(&["meetings", "peers"]));
    }

    #[test]
    fn forced_scan_absorbs_pending_events_without_losing_later_events() {
        let start = Instant::now();
        let mut scheduler = DirtySet::default();
        assert!(scheduler.scan_started_now().is_none());
        scheduler.event(at(start, 0), root("a"));
        assert!(scheduler.scan_started(at(start, 50)).is_none());
        let forced = scheduler.scan_started_now().unwrap();
        assert_eq!(forced.roots, roots(&["a"]));
        scheduler.event(at(start, 60), root("b"));
        scheduler.scan_finished(forced.id, None);
        assert!(scheduler.scan_started(at(start, 209)).is_none());
        let trailing = scheduler.scan_started(at(start, 210)).unwrap();
        assert_eq!(trailing.roots, roots(&["b"]));
    }

    #[test]
    fn overflow_marks_all_roots_dirty() {
        let start = Instant::now();
        let mut scheduler = DirtySet::default();
        scheduler.event(start, root("meetings"));
        let initial = scheduler.scan_started(at(start, 150)).unwrap().id;

        scheduler.event(at(start, 160), root("old-rename-root"));
        scheduler.event(at(start, 170), Hint::AllRoots);
        scheduler.event(at(start, 180), root("new-rename-root"));
        scheduler.scan_finished(initial, None);
        assert_eq!(scheduler.due(), Some(at(start, 330)));
        let overflow = scheduler.scan_started(at(start, 330)).unwrap();
        assert_eq!(overflow.roots, DirtyRoots::All);
        let overflow_id = overflow.id;
        scheduler.event(at(start, 350), root("local"));
        scheduler.scan_finished(overflow_id, Some(at(start, 400)));
        assert_eq!(scheduler.due(), Some(at(start, 400)));
        assert!(scheduler.scan_started(at(start, 399)).is_none());
        let retry = scheduler.scan_started(at(start, 400)).unwrap();
        assert_eq!(retry.roots, DirtyRoots::All);
        let retry_id = retry.id;
        scheduler.scan_finished(retry_id, None);

        scheduler.event(at(start, 450), root("peers"));
        let next = scheduler.scan_started(at(start, 600)).unwrap();
        assert_eq!(next.roots, roots(&["peers"]));
    }

    #[test]
    fn failed_scan_requeues_roots_and_fresh_events_can_run_early() {
        let start = Instant::now();
        let mut scheduler = DirtySet::default();
        scheduler.event(start, root("meetings"));
        let first = scheduler.scan_started(at(start, 150)).unwrap().id;
        scheduler.scan_finished(first, Some(at(start, 1000)));
        assert_eq!(scheduler.due(), Some(at(start, 1000)));
        assert!(scheduler.scan_started(at(start, 200)).is_none());

        scheduler.event(at(start, 300), root("peers"));
        assert_eq!(scheduler.due(), Some(at(start, 450)));
        let retry = scheduler.scan_started(at(start, 450)).unwrap();
        assert_eq!(retry.roots, roots(&["meetings", "peers"]));
        let retry_id = retry.id;
        scheduler.event(at(start, 460), Hint::AllRoots);
        scheduler.scan_finished(retry_id, Some(at(start, 900)));
        let next = scheduler.scan_started(at(start, 610)).unwrap();
        assert_eq!(next.roots, DirtyRoots::All);
        let next_id = next.id;
        scheduler.scan_finished(next_id, None);
        assert_eq!(scheduler.due(), None);
    }
}
