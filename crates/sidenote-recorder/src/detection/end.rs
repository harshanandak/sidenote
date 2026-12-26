//! When to ask whether a recorded call is over.
//!
//! Adapted from Hex `src/meeting/detection.rs`, `src/meeting/watcher.rs`, and
//! `src/meeting/watcher/call_end.rs` (MIT). Unlike Hex, time nobody observed
//! never counts as absence, and the only results are to ask or to withdraw the
//! question: nothing here can stop, trim, or delete a recording.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::MAX_OBSERVATION_GAP;
use crate::RecordingId;
use crate::call_apps::CallApp;

/// How long the app must be seen off the microphone and silent before asking.
const ABSENT_BEFORE_ASKING: Duration = Duration::from_secs(30);

/// One "Is the call over?" question, about one absence of one recording's app.
/// No two in a process share an ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EndId(u64);

impl EndId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// What the caller should do with its one question.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndChange {
    /// Ask whether the call is over.
    Ask { id: EndId },
    /// Stop asking. The question can no longer be answered.
    Withdraw { id: EndId },
}

/// What one successful scan found the watched app doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sighting {
    /// Using the microphone.
    OnMicrophone,
    /// Off the microphone but playing sound, as a muted call may be.
    Playing,
    /// Neither.
    Absent,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Question {
    Unasked,
    Open(EndId),
    /// Not asked again until the app has been present.
    Answered,
}

/// How long an app has been seen off the microphone and silent, scan after
/// scan. An unknown scan, or too long between two scans, starts it over.
#[derive(Clone, Copy, Default)]
pub(super) struct Absence {
    last_scan: Option<Instant>,
    since: Option<Instant>,
}

impl Absence {
    /// Takes one scan at `now`, or `None` when it says nothing about the app.
    pub(super) fn observe(&mut self, now: Instant, scan: Option<Sighting>) {
        if scan.is_none() || !self.is_fresh(now) {
            *self = Self::default();
        }
        if let Some(sighting) = scan {
            self.last_scan = Some(now);
            self.since = (sighting == Sighting::Absent).then(|| self.since.unwrap_or(now));
        }
    }

    pub(super) fn lasted(self) -> Duration {
        self.last_scan
            .zip(self.since)
            .map_or(Duration::ZERO, |(last, since)| {
                last.saturating_duration_since(since)
            })
    }

    fn is_fresh(self, now: Instant) -> bool {
        self.last_scan
            .is_some_and(|last| now.saturating_duration_since(last) <= MAX_OBSERVATION_GAP)
    }
}

/// Watches the app of one recording that began from an accepted offer.
pub struct CallEnd {
    recording: RecordingId,
    app: CallApp,
    /// The app was on the microphone since the recording began.
    joined: bool,
    held: bool,
    absence: Absence,
    question: Question,
}

impl CallEnd {
    /// Starts watching `app` for `recording`, which has begun.
    pub fn new(recording: RecordingId, app: CallApp) -> Self {
        Self {
            recording,
            app,
            joined: false,
            held: false,
            absence: Absence::default(),
            question: Question::Unasked,
        }
    }

    /// The watched app.
    pub fn app(&self) -> CallApp {
        self.app
    }

    /// The question to show now, if any.
    pub fn open_question(&self) -> Option<EndId> {
        match self.question {
            Question::Open(id) => Some(id),
            Question::Unasked | Question::Answered => None,
        }
    }

    /// Takes one scan at `now`, or `None` when any part of it failed.
    ///
    /// Asks once after 30 seconds of absence in a row, and only if the app has
    /// been on the microphone since the recording began. A failed scan, or more
    /// than ten seconds between scans, starts the absence over.
    pub fn observe(&mut self, now: Instant, scan: Option<Sighting>) -> Option<EndChange> {
        if self.held {
            return None;
        }
        let Some(sighting) = scan else {
            return self.interrupted();
        };
        let withdrawn = if self.absence.is_fresh(now) {
            None
        } else {
            self.interrupted()
        };
        self.absence.observe(now, scan);
        self.joined |= sighting == Sighting::OnMicrophone;
        if sighting != Sighting::Absent {
            let returned = self.withdraw();
            self.question = Question::Unasked;
            return withdrawn.or(returned);
        }
        if !self.joined
            || self.absence.lasted() < ABSENT_BEFORE_ASKING
            || self.question != Question::Unasked
        {
            return withdrawn;
        }
        let id = EndId::next();
        self.question = Question::Open(id);
        Some(EndChange::Ask { id })
    }

    /// Whether the recording is paused or the computer locked. No scan counts
    /// while it is, and the absence starts over each time this changes.
    pub fn hold(&mut self, held: bool) -> Option<EndChange> {
        if std::mem::replace(&mut self.held, held) == held {
            return None;
        }
        self.interrupted()
    }

    /// The computer slept, an audio device changed, or a scan failed: the
    /// absence starts over. An earlier "Keep recording" still holds.
    pub fn interrupted(&mut self) -> Option<EndChange> {
        self.absence = Absence::default();
        self.withdraw()
    }

    /// The user kept recording or dismissed the question. It is not asked again
    /// until the app has been present and left once more.
    pub fn keep(&mut self, id: EndId) {
        if self.open_question() == Some(id) {
            self.question = Question::Answered;
        }
    }

    /// The last check before the caller stops `recording`: whether `id` is still
    /// the open question about it, by a scan in the last ten seconds. True at
    /// most once for each question.
    #[must_use]
    pub fn confirm(&mut self, now: Instant, id: EndId, recording: &RecordingId) -> bool {
        let current = self.open_question() == Some(id)
            && self.recording == *recording
            && self.absence.is_fresh(now);
        if current {
            self.question = Question::Answered;
        }
        current
    }

    /// Closes an open question that nobody answered.
    fn withdraw(&mut self) -> Option<EndChange> {
        let id = self.open_question()?;
        self.question = Question::Unasked;
        Some(EndChange::Withdraw { id })
    }
}

#[cfg(test)]
mod tests {
    use super::Sighting::{Absent, OnMicrophone, Playing};
    use super::*;

    const STEP: Duration = Duration::from_millis(500);

    struct Watch {
        end: CallEnd,
        now: Instant,
    }

    impl Watch {
        fn new() -> Self {
            let app = CallApp::from_executable("zoom.exe").unwrap();
            Self {
                end: CallEnd::new(recording("1"), app),
                now: Instant::now(),
            }
        }

        /// A watch whose app was just seen on the microphone.
        fn joined() -> Self {
            let mut watch = Self::new();
            assert_eq!(watch.scan(Some(OnMicrophone)), None);
            watch
        }

        /// One scan half a second after the last.
        fn scan(&mut self, scan: Option<Sighting>) -> Option<EndChange> {
            self.now += STEP;
            self.end.observe(self.now, scan)
        }

        /// Scans whose first and last are `seconds` apart change nothing.
        fn silent(&mut self, sighting: Sighting, seconds: u32) {
            for step in 0..=seconds * 2 {
                assert_eq!(self.scan(Some(sighting)), None, "step {step}");
            }
        }

        /// The question comes on the scan that completes 30 seconds, not before.
        fn asks(&mut self) -> EndId {
            for step in 0..60 {
                assert_eq!(self.scan(Some(Absent)), None, "step {step}");
            }
            match self.scan(Some(Absent)) {
                Some(EndChange::Ask { id }) => id,
                other => panic!("not asked: {other:?}"),
            }
        }

        fn confirms(&mut self, id: EndId) -> bool {
            self.end.confirm(self.now, id, &recording("1"))
        }
    }

    fn recording(id: &str) -> RecordingId {
        RecordingId::new(id).unwrap()
    }

    #[test]
    fn it_asks_once_after_thirty_seconds_of_absence() {
        let mut watch = Watch::joined();
        let id = watch.asks();
        assert_eq!(watch.end.open_question(), Some(id));
        watch.silent(Absent, 300);
        assert_eq!(watch.end.open_question(), Some(id));
    }

    #[test]
    fn sound_still_playing_is_presence() {
        let mut watch = Watch::joined();
        watch.silent(Playing, 300);
        watch.asks();
    }

    #[test]
    fn an_app_never_on_the_microphone_is_not_missed() {
        let mut watch = Watch::new();
        watch.silent(Absent, 60);
        watch.silent(Playing, 60);
        watch.silent(Absent, 60);
        assert_eq!(watch.scan(Some(OnMicrophone)), None);
        watch.asks();
    }

    #[test]
    fn a_return_after_29_seconds_starts_the_absence_over() {
        for back in [OnMicrophone, Playing] {
            let mut watch = Watch::joined();
            watch.silent(Absent, 29);
            assert_eq!(watch.scan(Some(back)), None);
            watch.asks();
        }
    }

    #[test]
    fn a_return_withdraws_the_question_and_a_second_absence_asks_anew() {
        for back in [OnMicrophone, Playing] {
            let mut watch = Watch::joined();
            let first = watch.asks();
            let withdrawn = Some(EndChange::Withdraw { id: first });
            assert_eq!(watch.scan(Some(back)), withdrawn);
            assert!(!watch.confirms(first));
            assert_ne!(watch.asks(), first);
        }
    }

    #[test]
    fn whatever_breaks_the_evidence_starts_the_absence_over() {
        type Break = fn(&mut Watch) -> Option<EndChange>;
        let breaks: [(&str, Break); 4] = [
            ("failed scan", |watch| watch.scan(None)),
            ("gap", |watch| {
                watch.now += Duration::from_millis(9_501);
                watch.scan(Some(Absent))
            }),
            ("pause or lock", |watch| {
                let change = watch.end.hold(true);
                watch.silent(Absent, 60);
                assert_eq!(watch.end.hold(false), None);
                change
            }),
            ("sleep or device change", |watch| watch.end.interrupted()),
        ];
        for (name, break_evidence) in breaks {
            let mut watch = Watch::joined();
            watch.silent(Absent, 29);
            assert_eq!(break_evidence(&mut watch), None, "{name}");
            watch.silent(Absent, 29);

            let mut watch = Watch::joined();
            let id = watch.asks();
            let withdrawn = Some(EndChange::Withdraw { id });
            assert_eq!(break_evidence(&mut watch), withdrawn, "{name}");
            assert!(!watch.confirms(id), "{name}");
            watch.silent(Absent, 29);
        }
    }

    #[test]
    fn a_gap_of_ten_seconds_still_counts() {
        let mut watch = Watch::joined();
        assert_eq!(watch.scan(Some(Absent)), None);
        for asked in [false, false, true] {
            watch.now += Duration::from_millis(9_500);
            assert_eq!(watch.scan(Some(Absent)).is_some(), asked);
        }
    }

    #[test]
    fn repeating_the_same_hold_changes_nothing() {
        let mut watch = Watch::joined();
        watch.silent(Absent, 29);
        assert_eq!(watch.end.hold(false), None);
        assert_eq!(watch.scan(Some(Absent)), None);
        assert!(watch.scan(Some(Absent)).is_some());
    }

    #[test]
    fn keep_recording_lasts_until_the_app_was_present_again() {
        let mut watch = Watch::joined();
        let first = watch.asks();
        watch.end.keep(first);
        watch.silent(Absent, 300);
        assert_eq!(watch.scan(None), None);
        watch.silent(Absent, 300);
        assert!(!watch.confirms(first));
        assert_eq!(watch.scan(Some(OnMicrophone)), None);
        let second = watch.asks();
        watch.end.keep(first);
        assert_eq!(watch.end.open_question(), Some(second));
    }

    #[test]
    fn only_the_open_question_about_this_recording_is_confirmed_and_once() {
        let mut watch = Watch::joined();
        let first = watch.asks();
        watch.scan(Some(OnMicrophone));
        let second = watch.asks();
        assert!(!watch.confirms(first));
        assert!(!watch.end.confirm(watch.now, second, &recording("2")));
        let late = watch.now + Duration::from_millis(10_001);
        assert!(!watch.end.confirm(late, second, &recording("1")));
        assert!(watch.confirms(second));
        assert!(!watch.confirms(second));
        watch.silent(Absent, 300);
    }
}
