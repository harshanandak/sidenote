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

mod end;
mod worker;

pub use end::{CallEnd, EndChange, EndId, Sighting};
pub use worker::{Accepted, CallScanner, Prompts};

/// How long an app that opens the microphone only for calls must hold it.
const STABLE_FOR: Duration = Duration::from_secs(2);
/// How long a browser or an app with voice notes must hold the microphone.
const LONG_STABLE_FOR: Duration = Duration::from_secs(20);
/// How long an app stays quiet after "No", counted while it is off the microphone.
const ABSENT_AFTER_NO: Duration = Duration::from_secs(60);
/// The same after an unanswered offer or a stopped recording.
const ABSENT_AFTER_CALL: Duration = Duration::from_secs(3);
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

/// What the caller should do with its one offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// Ask whether to record `app`'s call.
    Offer { id: OfferId, app: CallApp },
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
    /// Not offered again until absent for this long.
    Quiet(Duration),
    /// Its offer was accepted and that recording has not stopped.
    Recording,
}

struct Tracked {
    state: State,
    /// Absence seen since the last sighting, without time across a failed scan.
    absent: Duration,
}

impl Tracked {
    fn is_over(&self) -> bool {
        match self.state {
            State::Waiting(_) => self.absent > DROPOUT_GRACE,
            State::Quiet(needed) => self.absent >= needed,
            State::Offered { .. } | State::Recording => false,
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
    recording: bool,
}

impl CallDetector {
    /// Takes one scan: the apps on the microphone at `now`, or `None` when the
    /// scan failed, which changes no app's state.
    ///
    /// An app is offered once it has held the microphone long enough. Browsers
    /// wait while a desktop app is waiting. When two apps of the same kind are
    /// both ready, neither is offered until one leaves.
    pub fn observe(&mut self, now: Instant, scan: Option<&[CallApp]>) -> Option<Change> {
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
            let tracked = self.apps.entry(*app).or_insert(Tracked {
                state: State::Waiting(run),
                absent: Duration::ZERO,
            });
            tracked.absent = Duration::ZERO;
            if let State::Waiting(run) | State::Offered { run, .. } = &mut tracked.state {
                run.extend(now);
            }
        }

        let ready = self.ready(heard);
        if let Some((open, _)) = self.open_offer() {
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
        let id = OfferId::next();
        tracked.state = State::Offered { id, run };
        Some(Change::Offer { id, app })
    }

    /// The user chose to record. Returns the app once, and `None` for an offer
    /// that is no longer open. Nothing is offered until
    /// [`Self::recording_stopped`], which the caller also calls if the
    /// recording could not start.
    pub fn accept(&mut self, id: OfferId) -> Option<CallApp> {
        let app = self.answer(id, State::Recording)?;
        self.recording = true;
        Some(app)
    }

    /// The user said no: the app stays quiet until it has been off the
    /// microphone for a minute.
    pub fn decline(&mut self, id: OfferId) {
        self.answer(id, State::Quiet(ABSENT_AFTER_NO));
    }

    /// Nobody answered: the app stays quiet until it leaves the microphone.
    pub fn time_out(&mut self, id: OfferId) {
        self.answer(id, State::Quiet(ABSENT_AFTER_CALL));
    }

    /// A recording started, by hand or from an offer. Withdraws an open offer,
    /// and nothing is offered until [`Self::recording_stopped`].
    pub fn recording_started(&mut self) -> Option<Change> {
        self.recording = true;
        self.withdraw()
    }

    /// The recording stopped. Its app is not offered again until it leaves the
    /// microphone. A recording started by hand has no known app, so that holds
    /// for every app waiting now. An earlier "No" keeps its full minute.
    pub fn recording_stopped(&mut self) {
        if !std::mem::take(&mut self.recording) {
            return;
        }
        let mut tracked = self.apps.values();
        let by_hand = !tracked.any(|tracked| matches!(tracked.state, State::Recording));
        for tracked in self.apps.values_mut() {
            let stopped = match tracked.state {
                State::Recording => true,
                State::Waiting(_) => by_hand,
                State::Offered { .. } | State::Quiet(_) => false,
            };
            if stopped {
                tracked.state = State::Quiet(ABSENT_AFTER_CALL);
            }
        }
        self.apps.retain(|_, tracked| !tracked.is_over());
    }

    /// Detection was turned off. Withdraws an open offer and forgets every app.
    pub fn turn_off(&mut self) -> Option<Change> {
        let withdrawn = self.withdraw();
        self.apps.clear();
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

    fn open_offer(&self) -> Option<(CallApp, OfferId)> {
        self.apps.iter().find_map(|(app, tracked)| {
            if let State::Offered { id, .. } = tracked.state {
                Some((*app, id))
            } else {
                None
            }
        })
    }

    fn answer(&mut self, id: OfferId, state: State) -> Option<CallApp> {
        let (app, _) = self.open_offer().filter(|(_, open)| *open == id)?;
        self.apps.get_mut(&app)?.state = state;
        Some(app)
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

        /// One scan at `at_ms` hearing `apps`, by executable; `?` is a failed scan.
        fn scan(&mut self, at_ms: u64, apps: &str) -> Option<Change> {
            let now = self.base + Duration::from_millis(at_ms);
            if apps == "?" {
                return self.detector.observe(now, None);
            }
            let heard: Vec<CallApp> = apps.split_whitespace().map(app).collect();
            self.detector.observe(now, Some(&heard))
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
                [(_, Change::Offer { id, app: found })] if *found == app(offered) => *id,
                other => panic!("{offered} was not offered: {other:?}"),
            }
        }

        /// The next scan withdraws `id`.
        fn withdraws(&mut self, apps: &str, id: OfferId) {
            let at = self.elapsed_ms;
            assert_eq!(self.run(apps, STEP_MS), [(at, Change::Withdraw { id })]);
        }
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
        watch.detector.decline(slack);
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
    fn no_lasts_until_a_minute_of_absence() {
        for (absent_ms, offered) in [(59_000, false), (60_000, true)] {
            let mut watch = Watch::new();
            let id = watch.offers("zoom", 2_000, "zoom");
            watch.detector.decline(id);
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
        watch.detector.decline(id);
        watch.elapsed_ms += 3_600_000;
        watch.silent("", 60_000);
        watch.silent("zoom", 10_000);
    }

    #[test]
    fn an_unanswered_offer_returns_after_three_seconds_of_absence() {
        let mut watch = Watch::new();
        let first = watch.offers("zoom", 2_000, "zoom");
        watch.silent("zoom", 30_000);
        watch.detector.time_out(first);
        watch.silent("zoom", 10_000);
        watch.silent("", 2_500);
        watch.silent("zoom", 10_000);
        watch.silent("", 3_000);
        let second = watch.offers("zoom", 2_000, "zoom");
        assert_ne!(second, first);

        watch.detector.time_out(first);
        assert_eq!(watch.detector.accept(first), None);
        watch.detector.decline(second);
        watch.detector.time_out(second);
        assert_eq!(watch.detector.accept(second), None);
        watch.silent("", 59_000);
        watch.silent("zoom", 10_000);
    }

    #[test]
    fn a_failed_scan_is_neither_absence_nor_an_offer() {
        let mut watch = Watch::new();
        watch.silent("zoom", 2_000);
        watch.silent("?", 5_000);
        let id = watch.offers("zoom", 0, "zoom");
        watch.silent("?", 120_000);
        watch.silent("zoom", 1_000);
        watch.detector.decline(id);
        watch.silent("", 30_000);
        watch.silent("?", 120_000);
        watch.silent("", 29_000);
        watch.silent("zoom", 10_000);
        watch.silent("", 30_000);
        watch.silent("?", 120_000);
        watch.silent("", 31_000);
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
        watch.detector.decline(zoom);
        let every: Vec<CallApp> = CallApp::every().collect();
        let mut now = watch.base + Duration::from_millis(watch.elapsed_ms);
        for other in every.iter().filter(|other| **other != app("zoom")) {
            let mut declined = 0;
            for _ in 0..=40 {
                let change = watch.detector.observe(now, Some(&[app("zoom"), *other]));
                now += Duration::from_millis(STEP_MS);
                if let Some(Change::Offer { id, app: offered }) = change {
                    assert_eq!(offered, *other);
                    watch.detector.decline(id);
                    declined += 1;
                }
            }
            assert_eq!(declined, 1, "{}", other.name());
        }
        for _ in 0..3 {
            watch.detector.observe(now, Some(&every));
            now += Duration::from_millis(STEP_MS);
            assert_eq!(watch.detector.apps.len(), every.len());
        }
        watch.base = now;
        watch.elapsed_ms = 0;
        watch.silent("zoom", 10_000);
    }
}
