//! When to offer to record a call, from which apps are using the microphone.
//!
//! Adapted from Hex `src/meeting/detection.rs`, `src/meeting/detection/catalog.rs`,
//! and `src/meeting/detection/detector.rs` (MIT). The caller passes the time and
//! each scan's result. Only apps, times, and offer IDs are kept, in memory, and
//! nothing here can start or stop a recording.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::call_apps::CallApp;
use end::Absence;

mod end;
mod worker;

pub use end::{CallEnd, EndChange, EndId, Sighting};
pub use worker::{Accepted, CallScanner, Prompts};

/// How long an app that opens the microphone only for calls must hold it.
const STABLE_FOR: Duration = Duration::from_secs(2);
/// How long a browser or an app with voice notes must hold the microphone.
const LONG_STABLE_FOR: Duration = Duration::from_secs(20);
/// How long an app must be seen off the microphone and silent before the call
/// it was asked about is over. Longer than before asking whether a recorded
/// call is over, because here a wrong guess asks twice about one call.
const ABSENT_AFTER_ANSWER: Duration = Duration::from_secs(60);
/// How long an app nobody was asked about stays off the microphone after a
/// recording begun by hand, before it is offered.
const ABSENT_AFTER_RECORDING: Duration = Duration::from_secs(3);
/// Scans further apart than this say nothing about the time between them.
const MAX_OBSERVATION_GAP: Duration = Duration::from_secs(10);
/// An app back on the microphone within this keeps its time toward an offer.
const DROPOUT_GRACE: Duration = Duration::from_secs(2);

/// Desktop apps that also open the microphone for voice notes, audio clips, or
/// idle spaces, by [`CallApp::id`].
const LONG_WAIT: &[&str] = &[
    "com.tinyspeck.slackmacgap",
    "net.whatsapp.WhatsApp",
    "com.gather.GatherV2",
    "org.whispersystems.signal-desktop",
    "ru.keepcoder.Telegram",
    "com.tencent.xinWeChat",
    "jp.naver.line.mac",
    "im.riot.app",
    "com.electron.lark",
    "com.larksuite.larkApp",
    "com.alibaba.DingTalkMac",
    "com.tencent.WeWorkMac",
    "Mattermost.Desktop",
    "com.nextcloud.talk.mac",
    "com.viber.osx",
    "com.kakao.KakaoTalkMac",
    "com.vng.zalo",
];

fn required_stability(app: CallApp) -> Duration {
    if app.is_browser() || LONG_WAIT.contains(&app.id()) {
        LONG_STABLE_FOR
    } else {
        STABLE_FOR
    }
}

/// One offer. No two offers in a process share an ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OfferId(u64);

impl OfferId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// One call, as far as sound can tell. No two calls share an ID, and an
/// answered call keeps its ID until it is over. A call nobody answered may get
/// a new one if its app leaves the microphone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallId(u64);

impl CallId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// What the caller should do with its one offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// Ask whether to record `app`'s call.
    Offer {
        id: OfferId,
        call: CallId,
        app: CallApp,
    },
    /// Stop asking. The offer can no longer be answered.
    Withdraw { id: OfferId },
}

/// How long an app has held the microphone, by its sightings.
#[derive(Clone, Copy)]
struct Run {
    since: Instant,
    last: Instant,
}

impl Run {
    fn extend(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last) > MAX_OBSERVATION_GAP {
            self.since = now;
        }
        self.last = now;
    }

    fn held(self) -> Duration {
        self.last.saturating_duration_since(self.since)
    }
}

#[derive(Clone, Copy)]
enum State {
    Waiting(Run),
    Offered {
        id: OfferId,
        run: Run,
    },
    /// A recording begun by hand stopped while it waited.
    Quiet,
    /// Its offer was accepted and that recording has not stopped.
    Recording(Absence),
    /// Its offer was answered or ran out. Not offered again for this call.
    Asked(Absence),
}

struct Tracked {
    call: CallId,
    state: State,
    /// Absence seen since the last sighting, without time across a failed scan.
    absent: Duration,
}

impl Tracked {
    fn is_over(&self) -> bool {
        match self.state {
            State::Waiting(_) => self.absent > DROPOUT_GRACE,
            State::Quiet => self.absent >= ABSENT_AFTER_RECORDING,
            State::Asked(absence) => absence.lasted() >= ABSENT_AFTER_ANSWER,
            State::Offered { .. } | State::Recording(_) => false,
        }
    }

    fn absence(&mut self) -> Option<&mut Absence> {
        match &mut self.state {
            State::Recording(absence) | State::Asked(absence) => Some(absence),
            State::Waiting(_) | State::Offered { .. } | State::Quiet => None,
        }
    }
}

/// Decides when to offer a recording, one offer at a time.
#[derive(Default)]
pub struct CallDetector {
    /// One entry per app, so never more than the known apps, and no app's
    /// entry can push out another's.
    apps: BTreeMap<CallApp, Tracked>,
    /// The previous scan, unless it failed.
    last_scan: Option<Instant>,
    /// The newest offer, until it is answered.
    latest: Option<(OfferId, CallId, CallApp)>,
    recording: bool,
}

impl CallDetector {
    /// Takes one scan: the apps on the microphone at `now`, or `None` when the
    /// scan failed, which changes no app's state. `sightings` says what each app
    /// in [`Self::asked`] is doing, and leaves out those it is unknown for.
    ///
    /// An app is offered once it has held the microphone long enough. Browsers
    /// wait while a desktop app is waiting. When two apps of the same kind are
    /// both ready, neither is offered until one leaves.
    pub fn observe(
        &mut self,
        now: Instant,
        scan: Option<&[CallApp]>,
        sightings: &BTreeMap<CallApp, Sighting>,
    ) -> Option<Change> {
        for (app, tracked) in &mut self.apps {
            if let Some(absence) = tracked.absence() {
                absence.observe(now, sightings.get(app).copied());
            }
        }
        let Some(heard) = scan else {
            self.last_scan = None;
            return None;
        };
        let gap = self
            .last_scan
            .replace(now)
            .map(|last| now.saturating_duration_since(last))
            .filter(|gap| *gap <= MAX_OBSERVATION_GAP)
            .unwrap_or_default();
        for (app, tracked) in &mut self.apps {
            if !heard.contains(app) {
                tracked.absent += gap;
            }
        }
        self.apps.retain(|_, tracked| !tracked.is_over());
        for app in heard {
            let run = Run {
                since: now,
                last: now,
            };
            let tracked = self.apps.entry(*app).or_insert_with(|| Tracked {
                call: CallId::next(),
                state: State::Waiting(run),
                absent: Duration::ZERO,
            });
            tracked.absent = Duration::ZERO;
            if let State::Waiting(run) | State::Offered { run, .. } = &mut tracked.state {
                run.extend(now);
            }
        }

        let ready = self.ready(heard);
        if let Some((.., open)) = self.open_offer() {
            let outranked = open.is_browser() && ready.is_some_and(|app| !app.is_browser());
            return if outranked || !heard.contains(&open) {
                self.withdraw()
            } else {
                None
            };
        }
        if self.recording {
            return None;
        }
        let app = ready?;
        let tracked = self.apps.get_mut(&app)?;
        let State::Waiting(run) = tracked.state else {
            return None;
        };
        let (id, call) = (OfferId::next(), tracked.call);
        tracked.state = State::Offered { id, run };
        self.latest = Some((id, call, app));
        Some(Change::Offer { id, call, app })
    }

    /// The user chose to record. Returns the app once, and `None` for an offer
    /// that is no longer open. Nothing is offered until
    /// [`Self::recording_stopped`], which the caller also calls if the
    /// recording could not start.
    pub fn accept(&mut self, id: OfferId) -> Option<CallApp> {
        let (.., app) = self.open_offer().filter(|(open, ..)| *open == id)?;
        self.apps.get_mut(&app)?.state = State::Recording(Absence::default());
        self.latest = None;
        self.recording = true;
        Some(app)
    }

    /// The user said no, closed the offer, or let its time run out: its app is
    /// not offered again until this call is over. That also holds for the newest
    /// offer if it was withdrawn just before. An answered offer does nothing.
    pub fn dismiss(&mut self, id: OfferId) {
        let Some((_, call, app)) = self.latest.take_if(|(latest, ..)| *latest == id) else {
            return;
        };
        let tracked = self.apps.entry(app).or_insert(Tracked {
            call,
            state: State::Quiet,
            absent: Duration::ZERO,
        });
        tracked.state = State::Asked(Absence::default());
    }

    /// The apps whose calls were answered, which must be watched to know when
    /// those calls are over.
    pub fn asked(&self) -> impl Iterator<Item = CallApp> + '_ {
        self.apps.iter().filter_map(|(app, tracked)| {
            matches!(tracked.state, State::Recording(_) | State::Asked(_)).then_some(*app)
        })
    }

    /// The call `app` is in, if it is known.
    pub fn call(&self, app: CallApp) -> Option<CallId> {
        self.apps.get(&app).map(|tracked| tracked.call)
    }

    /// The computer slept or was locked, or an audio device changed: every
    /// absence of an answered call starts over.
    pub fn interrupted(&mut self) {
        for absence in self.apps.values_mut().filter_map(Tracked::absence) {
            *absence = Absence::default();
        }
    }

    /// A recording started, by hand or from an offer. Withdraws an open offer,
    /// and nothing is offered until [`Self::recording_stopped`].
    pub fn recording_started(&mut self) -> Option<Change> {
        self.recording = true;
        self.withdraw()
    }

    /// The recording stopped. Its app is not offered again until its call is
    /// over. A recording started by hand has no known app, so every app waiting
    /// now must leave the microphone first.
    pub fn recording_stopped(&mut self) {
        if !std::mem::take(&mut self.recording) {
            return;
        }
        let mut tracked = self.apps.values();
        let by_hand = !tracked.any(|tracked| matches!(tracked.state, State::Recording(_)));
        for tracked in self.apps.values_mut() {
            tracked.state = match tracked.state {
                State::Recording(absence) => State::Asked(absence),
                State::Waiting(_) if by_hand => State::Quiet,
                state => state,
            };
        }
        self.apps.retain(|_, tracked| !tracked.is_over());
    }

    /// Detection was turned off. Withdraws an open offer and forgets every app,
    /// answered calls included: if detection is turned on again during such a
    /// call, it is asked about once more.
    pub fn turn_off(&mut self) -> Option<Change> {
        let withdrawn = self.withdraw();
        self.apps.clear();
        self.latest = None;
        self.last_scan = None;
        withdrawn
    }

    /// Whether an app is waiting to be offered or an offer is open, so that
    /// scans must come often. Nothing waits during a recording.
    pub fn is_timing(&self) -> bool {
        let mut tracked = self.apps.values();
        !self.recording
            && tracked
                .any(|tracked| matches!(tracked.state, State::Waiting(_) | State::Offered { .. }))
    }

    /// The one app that may be offered now, if there is exactly one.
    fn ready(&self, heard: &[CallApp]) -> Option<CallApp> {
        let waiting = self.apps.iter().filter_map(|(app, tracked)| {
            if let State::Waiting(run) = tracked.state {
                Some((*app, run))
            } else {
                None
            }
        });
        let only_browsers = waiting.clone().all(|(app, _)| app.is_browser());
        let mut ready = waiting.filter(|(app, run)| {
            app.is_browser() == only_browsers && run.held() >= required_stability(*app)
        });
        let (app, _) = ready.next()?;
        (ready.next().is_none() && heard.contains(&app)).then_some(app)
    }

    fn open_offer(&self) -> Option<(OfferId, CallId, CallApp)> {
        self.apps.iter().find_map(|(app, tracked)| {
            if let State::Offered { id, .. } = tracked.state {
                Some((id, tracked.call, *app))
            } else {
                None
            }
        })
    }

    /// Closes the open offer. Nobody answered it, so its app waits again.
    fn withdraw(&mut self) -> Option<Change> {
        self.apps.values_mut().find_map(|tracked| {
            let State::Offered { id, run } = tracked.state else {
                return None;
            };
            tracked.state = State::Waiting(run);
            Some(Change::Withdraw { id })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The watcher's pace while an app is on the microphone.
    const STEP_MS: u64 = 500;

    struct Watch {
        detector: CallDetector,
        base: Instant,
        elapsed_ms: u64,
    }

    impl Watch {
        fn new() -> Self {
            Self {
                detector: CallDetector::default(),
                base: Instant::now(),
                elapsed_ms: 0,
            }
        }

        /// One scan at `at_ms` hearing `apps`, by executable; `?` is a failed
        /// scan, and `~` marks an app that only plays sound.
        fn scan(&mut self, at_ms: u64, apps: &str) -> Option<Change> {
            let now = self.base + Duration::from_millis(at_ms);
            if apps == "?" {
                return self.detector.observe(now, None, &BTreeMap::new());
            }
            let (playing, heard): (Vec<&str>, Vec<&str>) = apps
                .split_whitespace()
                .partition(|name| name.starts_with('~'));
            let playing: Vec<CallApp> = playing.iter().map(|name| app(&name[1..])).collect();
            let heard: Vec<CallApp> = heard.into_iter().map(app).collect();
            let sightings = sightings(&self.detector, &heard, &playing);
            self.detector.observe(now, Some(&heard), &sightings)
        }

        /// Scans every `step_ms` for `ms`; returns when each change came.
        fn run_every(&mut self, apps: &str, ms: u64, step_ms: u64) -> Vec<(u64, Change)> {
            let end = self.elapsed_ms + ms;
            let mut changes = Vec::new();
            while self.elapsed_ms < end {
                let at = self.elapsed_ms;
                changes.extend(self.scan(at, apps).map(|change| (at, change)));
                self.elapsed_ms += step_ms;
            }
            changes
        }

        fn run(&mut self, apps: &str, ms: u64) -> Vec<(u64, Change)> {
            self.run_every(apps, ms, STEP_MS)
        }

        /// Nothing changes for `ms`.
        fn silent(&mut self, apps: &str, ms: u64) {
            let changes = self.run(apps, ms);
            assert!(changes.is_empty(), "{apps}: {changes:?}");
        }

        /// Nothing changes for `ms`, then the next scan offers `offered`.
        fn offers(&mut self, apps: &str, ms: u64, offered: &str) -> OfferId {
            self.silent(apps, ms);
            let changes = self.run(apps, STEP_MS);
            match changes.as_slice() {
                [(_, Change::Offer { id, app: found, .. })] if *found == app(offered) => *id,
                other => panic!("{offered} was not offered: {other:?}"),
            }
        }

        /// The next scan withdraws `id`.
        fn withdraws(&mut self, apps: &str, id: OfferId) {
            let at = self.elapsed_ms;
            assert_eq!(self.run(apps, STEP_MS), [(at, Change::Withdraw { id })]);
        }
    }

    fn sightings(
        detector: &CallDetector,
        heard: &[CallApp],
        playing: &[CallApp],
    ) -> BTreeMap<CallApp, Sighting> {
        let sighting = |app: CallApp| {
            if heard.contains(&app) {
                Sighting::OnMicrophone
            } else if playing.contains(&app) {
                Sighting::Playing
            } else {
                Sighting::Absent
            }
        };
        detector.asked().map(|app| (app, sighting(app))).collect()
    }

    fn app(executable: &str) -> CallApp {
        CallApp::from_executable(executable).expect(executable)
    }

    #[test]
    fn an_app_is_offered_once_when_its_wait_ends() {
        for (name, wait_ms) in [
            ("zoom", 2_000),
            ("teams", 2_000),
            ("discord", 2_000),
            ("slack", 20_000),
            ("telegram", 20_000),
            ("chrome", 20_000),
        ] {
            let mut watch = Watch::new();
            watch.silent(name, wait_ms);
            assert_eq!(watch.scan(wait_ms - 1, name), None, "{name}");
            let offer = watch.scan(wait_ms, name);
            assert!(matches!(offer, Some(Change::Offer { .. })), "{name}");
            watch.elapsed_ms = wait_ms + STEP_MS;
            watch.silent(name, 120_000);
        }
    }

    #[test]
    fn every_long_wait_app_is_a_known_desktop_app() {
        for id in LONG_WAIT {
            let known = CallApp::every().find(|app| app.id() == *id);
            assert!(known.is_some_and(|app| !app.is_browser()), "{id}");
        }
    }

    #[test]
    fn a_missed_check_does_not_restart_the_wait_but_a_release_does() {
        let mut watch = Watch::new();
        watch.silent("whatsapp", 10_000);
        watch.silent("", 500);
        watch.offers("whatsapp", 9_500, "whatsapp");

        let mut watch = Watch::new();
        assert!(watch.run_every("whatsapp", 9_900, 900).is_empty());
        assert!(watch.run_every("", 1_800, 900).is_empty());
        assert!(watch.run_every("whatsapp", 9_000, 900).is_empty());
        assert_eq!(watch.run_every("whatsapp", 900, 900).len(), 1);

        let mut watch = Watch::new();
        watch.silent("whatsapp", 10_000);
        watch.silent("", 3_000);
        watch.offers("whatsapp", 20_000, "whatsapp");

        for (back_ms, kept) in [(2_000, true), (2_001, false)] {
            let mut watch = Watch::new();
            watch.scan(0, "zoom");
            watch.scan(back_ms, "");
            let change = watch.scan(back_ms + 1, "zoom");
            assert_eq!(change.is_some(), kept, "{back_ms}");
        }
    }

    #[test]
    fn a_gap_over_ten_seconds_restarts_the_wait() {
        for (gap_ms, offered) in [(10_000, true), (10_001, false)] {
            let mut watch = Watch::new();
            watch.scan(0, "chrome");
            watch.scan(10_000, "chrome");
            let change = watch.scan(10_000 + gap_ms, "chrome");
            assert_eq!(change.is_some(), offered, "{gap_ms}");
        }
    }

    #[test]
    fn a_desktop_app_goes_before_a_browser() {
        let mut watch = Watch::new();
        let slack = watch.offers("chrome slack", 20_000, "slack");
        watch.detector.dismiss(slack);
        let chrome = watch.offers("chrome slack", 0, "chrome");
        watch.silent("chrome slack zoom", 2_000);
        watch.withdraws("chrome slack zoom", chrome);
        watch.offers("chrome slack zoom", 0, "zoom");
        watch.silent("chrome slack zoom", 30_000);
    }

    #[test]
    fn two_apps_ready_together_are_not_offered_until_one_leaves() {
        for (both, one, wait_ms) in [
            ("zoom teams", "teams", 2_000),
            ("chrome firefox", "firefox", 20_000),
        ] {
            let mut watch = Watch::new();
            watch.silent(both, wait_ms + 10_000);
            watch.offers(one, 2_000, one);
        }
        let mut watch = Watch::new();
        watch.silent("slack", 5_000);
        watch.offers("slack zoom", 2_000, "zoom");
        watch.silent("slack zoom", 30_000);
    }

    #[test]
    fn a_dismissed_call_is_over_after_a_minute_of_absence() {
        for (absent_ms, offered) in [(60_000, false), (60_500, true)] {
            let mut watch = Watch::new();
            let id = watch.offers("zoom", 2_000, "zoom");
            watch.detector.dismiss(id);
            watch.silent("zoom", 120_000);
            watch.silent("", absent_ms);
            let changes = watch.run("zoom", 2_500);
            assert_eq!(!changes.is_empty(), offered, "{absent_ms}");
        }
    }

    #[test]
    fn a_gap_between_scans_is_not_observed_absence() {
        let mut watch = Watch::new();
        let id = watch.offers("zoom", 2_000, "zoom");
        watch.detector.dismiss(id);
        watch.silent("", 30_000);
        watch.elapsed_ms += 3_600_000;
        watch.silent("", 60_000);
        watch.silent("zoom", 10_000);
    }

    #[test]
    fn a_dismissed_call_stays_quiet_while_its_window_closes_or_it_is_muted() {
        let mut watch = Watch::new();
        let first = watch.offers("zoom", 2_000, "zoom");
        let call = watch.detector.call(app("zoom"));
        watch.silent("zoom", 30_000);
        watch.detector.dismiss(first);
        for _ in 0..3 {
            watch.silent("", 60_000);
            watch.silent("zoom", 10_000);
            watch.silent("~zoom", 600_000);
            watch.silent("zoom", 10_000);
        }
        assert_eq!(watch.detector.call(app("zoom")), call);

        watch.silent("", 60_500);
        let second = watch.offers("zoom", 2_000, "zoom");
        assert_ne!(second, first);
        assert_ne!(watch.detector.call(app("zoom")), call);
        watch.detector.dismiss(first);
        assert_eq!(watch.detector.accept(first), None);
        watch.detector.dismiss(second);
        assert_eq!(watch.detector.accept(second), None);
        watch.silent("", 60_000);
        watch.silent("zoom", 10_000);
        watch.offers("zoom teams", 2_000, "teams");
    }

    #[test]
    fn a_withdrawn_offer_was_not_dismissed_unless_its_answer_was_only_late() {
        for (absent_ms, late) in [(500, false), (500, true), (5_000, false), (5_000, true)] {
            let mut watch = Watch::new();
            let id = watch.offers("zoom", 2_000, "zoom");
            watch.withdraws("", id);
            watch.silent("", absent_ms);
            if late {
                watch.detector.dismiss(id);
            }
            let offered = !watch.run("zoom", 10_000).is_empty();
            assert_eq!(offered, !late, "{absent_ms}");
        }
    }

    #[test]
    fn a_withdrawn_offer_comes_back_for_the_same_call() {
        let mut watch = Watch::new();
        let first = watch.offers("chrome", 20_000, "chrome");
        let call = watch.detector.call(app("chrome"));
        watch.silent("chrome zoom", 2_000);
        watch.withdraws("chrome zoom", first);
        let zoom = watch.offers("chrome zoom", 0, "zoom");
        watch.detector.dismiss(zoom);
        assert_ne!(watch.offers("chrome zoom", 0, "chrome"), first);
        assert_eq!(watch.detector.call(app("chrome")), call);
    }

    #[test]
    fn a_recorded_call_is_not_offered_again_until_it_is_over() {
        let mut watch = Watch::new();
        let id = watch.offers("zoom", 2_000, "zoom");
        assert_eq!(watch.detector.accept(id), Some(app("zoom")));
        watch.detector.dismiss(id);
        watch.silent("zoom", 10_000);
        watch.detector.recording_stopped();
        watch.silent("zoom", 10_000);
        watch.silent("", 60_000);
        watch.silent("zoom", 10_000);
        watch.silent("", 60_500);
        let id = watch.offers("zoom", 2_000, "zoom");

        watch.detector.accept(id);
        watch.silent("", 60_500);
        watch.detector.recording_stopped();
        watch.offers("zoom", 2_000, "zoom");
    }

    #[test]
    fn a_failed_scan_is_neither_absence_nor_an_offer() {
        let mut watch = Watch::new();
        watch.silent("zoom", 2_000);
        watch.silent("?", 5_000);
        let id = watch.offers("zoom", 0, "zoom");
        watch.silent("?", 120_000);
        watch.silent("zoom", 1_000);
        watch.detector.dismiss(id);
        watch.silent("", 30_000);
        watch.silent("?", 120_000);
        watch.silent("", 60_000);
        watch.silent("zoom", 10_000);
        watch.silent("", 30_000);
        watch.silent("?", 500);
        watch.silent("", 60_500);
        watch.offers("zoom", 2_000, "zoom");
    }

    #[test]
    fn an_offer_ends_when_its_app_leaves() {
        let mut watch = Watch::new();
        let first = watch.offers("zoom", 2_000, "zoom");
        watch.withdraws("", first);
        assert_eq!(watch.detector.accept(first), None);
        let second = watch.offers("zoom", 0, "zoom");
        watch.withdraws("", second);
        watch.silent("", 2_500);
        watch.offers("zoom", 2_000, "zoom");
    }

    #[test]
    fn nothing_is_offered_during_a_recording_or_until_its_app_leaves() {
        let mut watch = Watch::new();
        let id = watch.offers("zoom", 2_000, "zoom");
        assert_eq!(watch.detector.accept(id), Some(app("zoom")));
        assert_eq!(watch.detector.accept(id), None);
        assert_eq!(watch.detector.recording_started(), None);
        watch.silent("zoom teams", 10_000);
        watch.detector.recording_stopped();
        watch.offers("zoom teams", 0, "teams");

        let mut watch = Watch::new();
        let id = watch.offers("zoom", 2_000, "zoom");
        let withdrawn = Some(Change::Withdraw { id });
        assert_eq!(watch.detector.recording_started(), withdrawn);
        watch.silent("zoom", 60_000);
        watch.detector.recording_stopped();
        watch.silent("zoom", 60_000);
        watch.silent("", 3_000);
        watch.offers("zoom", 2_000, "zoom");
    }

    #[test]
    fn turning_off_withdraws_the_offer_and_forgets_every_app() {
        let mut watch = Watch::new();
        let id = watch.offers("zoom", 2_000, "zoom");
        assert_eq!(watch.detector.turn_off(), Some(Change::Withdraw { id }));
        assert_eq!(watch.detector.turn_off(), None);
        assert_eq!(watch.detector.accept(id), None);
        assert!(watch.detector.apps.is_empty());
        assert_ne!(watch.offers("zoom", 2_000, "zoom"), id);
    }

    #[test]
    fn other_apps_cannot_erase_a_no() {
        let mut watch = Watch::new();
        let zoom = watch.offers("zoom", 2_000, "zoom");
        watch.detector.dismiss(zoom);
        let every: Vec<CallApp> = CallApp::every().collect();
        let mut now = watch.base + Duration::from_millis(watch.elapsed_ms);
        for other in every.iter().filter(|other| **other != app("zoom")) {
            let mut declined = 0;
            for _ in 0..=40 {
                let heard = [app("zoom"), *other];
                let sightings = sightings(&watch.detector, &heard, &[]);
                let change = watch.detector.observe(now, Some(&heard), &sightings);
                now += Duration::from_millis(STEP_MS);
                if let Some(Change::Offer {
                    id, app: offered, ..
                }) = change
                {
                    assert_eq!(offered, *other);
                    watch.detector.dismiss(id);
                    declined += 1;
                }
            }
            assert_eq!(declined, 1, "{}", other.name());
        }
        for _ in 0..3 {
            let sightings = sightings(&watch.detector, &every, &[]);
            watch.detector.observe(now, Some(&every), &sightings);
            now += Duration::from_millis(STEP_MS);
            assert_eq!(watch.detector.apps.len(), every.len());
        }
        watch.base = now;
        watch.elapsed_ms = 0;
        watch.silent("zoom", 10_000);
    }
}
