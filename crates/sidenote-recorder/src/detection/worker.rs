//! The background thread that looks for calls while detection is on.
//!
//! It reads which apps use audio, feeds [`CallDetector`] and [`CallEnd`], and
//! keeps only the prompts to show now. It cannot start or stop a recording, and
//! it logs nothing: a failed scan only means that nothing is known.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{CallDetector, CallEnd, CallId, EndId, OfferId, Sighting};
use crate::RecordingId;
use crate::call_apps::{self, CallApp};
use crate::capture::app_sessions::AudioSessions;

/// The wait between scans while there is nothing to time.
const IDLE_PACE: Duration = Duration::from_secs(2);
/// The wait while an app is waiting, a prompt is open, or a call is watched.
const ACTIVE_PACE: Duration = Duration::from_millis(500);
/// Scanning ends for good at this many panics, since the process's panic hook
/// may log each one.
const MAX_PANICS: u32 = 3;

/// What to ask the user now.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Prompts {
    /// Offer to record this app's call.
    pub offer: Option<(OfferId, CallId, CallApp)>,
    /// Ask whether this app's recorded call is over.
    pub call_over: Option<(EndId, CallId, CallApp)>,
}

/// The recording that keeps offers away.
#[derive(Default, Eq, PartialEq)]
enum Owner {
    #[default]
    Nobody,
    /// This offer was accepted and its recording has not begun.
    Starting(OfferId),
    Live(RecordingId),
}

#[derive(Default)]
struct State {
    detector: CallDetector,
    owner: Owner,
    end: Option<CallEnd>,
    paused: bool,
    locked: bool,
    /// Changes whenever a scan already under way stops being evidence about
    /// the end of any call.
    epoch: u64,
    panics: u32,
}

impl State {
    fn prompts(&self) -> Prompts {
        let question = |end: &CallEnd| {
            let call = self.detector.call(end.app())?;
            Some((end.open_question()?, call, end.app()))
        };
        Prompts {
            offer: self.detector.open_offer(),
            call_over: self.end.as_ref().and_then(question),
        }
    }

    /// The apps whose calls may be over.
    fn watched(&self) -> BTreeSet<CallApp> {
        let recorded = self.end.as_ref().map(CallEnd::app);
        self.detector.asked().chain(recorded).collect()
    }

    fn pace(&self) -> Duration {
        if self.end.is_some() || self.detector.is_timing() {
            ACTIVE_PACE
        } else {
            IDLE_PACE
        }
    }

    /// `recording` has begun, from an accepted offer for `app` or by hand.
    fn begin(&mut self, recording: RecordingId, app: Option<CallApp>) {
        self.owner = Owner::Live(recording.clone());
        self.paused = false;
        self.epoch += 1;
        self.end = app.map(|app| {
            let mut end = CallEnd::new(recording, app);
            end.hold(self.locked);
            end
        });
    }

    fn stopped(&mut self) {
        self.owner = Owner::Nobody;
        self.end = None;
        self.detector.recording_stopped();
    }

    fn hold(&mut self, paused: bool, locked: bool) {
        if locked != self.locked {
            self.interrupted();
        }
        let was_held = self.paused || self.locked;
        (self.paused, self.locked) = (paused, locked);
        let held = paused || locked;
        if held != was_held {
            self.epoch += 1;
            if let Some(end) = &mut self.end {
                end.hold(held);
            }
        }
    }

    fn interrupted(&mut self) {
        self.epoch += 1;
        self.detector.interrupted();
        if let Some(end) = &mut self.end {
            end.interrupted();
        }
    }
}

struct Shared {
    state: Mutex<State>,
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    /// Holds one wake, so sending never waits for the caller.
    wake: SyncSender<()>,
}

impl Shared {
    fn new(clock: impl Fn() -> Instant + Send + Sync + 'static) -> (Arc<Self>, Receiver<()>) {
        let (wake, wakes) = mpsc::sync_channel(1);
        let shared = Self {
            state: Mutex::default(),
            clock: Box::new(clock),
            wake,
        };
        (Arc::new(shared), wakes)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the state at the time now, and wakes the caller if that changed
    /// the prompts.
    fn update<T>(&self, change: impl FnOnce(&mut State, Instant) -> T) -> T {
        let mut state = self.lock();
        let before = state.prompts();
        let result = change(&mut state, (self.clock)());
        let changed = state.prompts() != before;
        drop(state);
        if changed {
            let _ = self.wake.try_send(());
        }
        result
    }

    /// Scans once, without holding the state while Windows is asked. Returns
    /// the wait until the next scan, or `None` to end scanning.
    fn scan(&self, sessions: &impl AudioSessions) -> Option<Duration> {
        let (watched, epoch) = {
            let state = self.lock();
            (state.watched(), state.epoch)
        };
        let found = catch_unwind(AssertUnwindSafe(|| look(sessions, &watched)));
        let panicked = found.is_err();
        let (heard, mut sightings) = found.unwrap_or_default();
        self.update(|state, now| {
            let current = state.epoch == epoch;
            if !current || state.locked {
                sightings.clear();
            }
            let heard = heard.as_deref();
            state.detector.observe(now, heard, &sightings);
            if current && let Some(end) = &mut state.end {
                end.observe(now, sightings.get(&end.app()).copied());
            }
            state.panics += u32::from(panicked);
            if state.panics >= MAX_PANICS {
                state.detector.turn_off();
                state.end = None;
                return None;
            }
            Some(state.pace())
        })
    }
}

/// The apps on the microphone, or `None` when unknown, and what each `watched`
/// app is doing, without those it is unknown for. Playback is read only for a
/// watched app that is off the microphone.
fn look(
    sessions: &impl AudioSessions,
    watched: &BTreeSet<CallApp>,
) -> (Option<Vec<CallApp>>, BTreeMap<CallApp, Sighting>) {
    let Ok(heard) = call_apps::on_microphone(sessions) else {
        return (None, BTreeMap::new());
    };
    let sighting = |app: CallApp| {
        if heard.contains(&app) {
            return Some(Sighting::OnMicrophone);
        }
        match call_apps::is_playing(sessions, app) {
            Ok(true) => Some(Sighting::Playing),
            Ok(false) => Some(Sighting::Absent),
            Err(_) => None,
        }
    };
    let watched = watched.iter();
    let sightings = watched
        .filter_map(|app| Some((*app, sighting(*app)?)))
        .collect();
    (Some(heard), sightings)
}

/// Looks for calls on one thread for as long as it exists. Make one only while
/// detection is on. Dropping it ends the thread at once if it is waiting, or
/// after the scan under way, and returns when the thread has ended.
pub struct CallScanner {
    shared: Arc<Shared>,
    /// Never sent on: dropping it ends the thread's wait.
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl CallScanner {
    /// Starts scanning this computer's audio sessions. See [`Self::start_with`].
    #[cfg(windows)]
    pub fn start() -> std::io::Result<(Self, Receiver<()>)> {
        Self::start_with(crate::capture::app_sessions::WindowsSessions, Instant::now)
    }

    /// Starts scanning `sessions`, timed by `clock`. The receiver gets a wake
    /// after [`Self::prompts`] changes; changes before the caller takes it
    /// share one wake.
    pub fn start_with(
        sessions: impl AudioSessions + Send + 'static,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> std::io::Result<(Self, Receiver<()>)> {
        let (shared, wakes) = Shared::new(clock);
        let (stop, stopped) = mpsc::channel();
        let scans = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("call-scanner".to_owned())
            .spawn(move || {
                while let Some(pace) = scans.scan(&sessions) {
                    if stopped.recv_timeout(pace) != Err(RecvTimeoutError::Timeout) {
                        break;
                    }
                }
            })?;
        let scanner = Self {
            shared,
            stop: Some(stop),
            thread: Some(thread),
        };
        Ok((scanner, wakes))
    }

    /// What to ask the user now.
    pub fn prompts(&self) -> Prompts {
        self.shared.lock().prompts()
    }

    /// The user chose to record. `None` if the offer is no longer open.
    pub fn accept(&self, id: OfferId) -> Option<Accepted> {
        let app = self.shared.update(|state, _| {
            let app = state.detector.accept(id)?;
            state.owner = Owner::Starting(id);
            Some(app)
        })?;
        Some(Accepted {
            shared: Arc::clone(&self.shared),
            offer: id,
            app,
        })
    }

    /// The user said no, closed the offer, or let its time run out. See
    /// [`CallDetector::dismiss`].
    pub fn dismiss(&self, id: OfferId) {
        self.shared.update(|state, _| state.detector.dismiss(id));
    }

    /// A recording began by hand, or was already running. It is never asked
    /// about. One begun from an offer goes to [`Accepted::started`] instead.
    pub fn recording_started(&self, recording: RecordingId) {
        self.shared.update(|state, _| {
            if !matches!(&state.owner, Owner::Live(live) if *live == recording) {
                state.detector.recording_started();
                state.begin(recording, None);
            }
        });
    }

    /// `recording` stopped, however it began. Nothing is offered until this is
    /// called. Does nothing if another recording has begun since.
    pub fn recording_stopped(&self, recording: &RecordingId) {
        self.shared.update(|state, _| {
            if matches!(&state.owner, Owner::Live(live) if live == recording) {
                state.stopped();
            }
        });
    }

    /// The live recording was paused or resumed.
    pub fn set_paused(&self, paused: bool) {
        self.shared
            .update(|state, _| state.hold(paused, state.locked));
    }

    /// The computer was locked or unlocked.
    pub fn set_locked(&self, locked: bool) {
        self.shared
            .update(|state, _| state.hold(state.paused, locked));
    }

    /// The computer slept or an audio device changed.
    pub fn interrupted(&self) {
        self.shared.update(|state, _| state.interrupted());
    }

    /// The user kept recording or dismissed the question.
    pub fn keep_recording(&self, id: EndId) {
        self.shared.update(|state, _| {
            if let Some(end) = &mut state.end {
                end.keep(id);
            }
        });
    }

    /// The last check before the caller stops `recording` because the user
    /// said the call is over. See [`CallEnd::confirm`].
    #[must_use]
    pub fn confirm_over(&self, id: EndId, recording: &RecordingId) -> bool {
        self.shared.update(|state, now| {
            let end = state.end.as_mut();
            end.is_some_and(|end| end.confirm(now, id, recording))
        })
    }
}

impl Drop for CallScanner {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// An accepted offer whose recording has not begun. Dropping it without
/// [`Self::started`] says the recording could not start, so that a failed start
/// never blocks later offers.
#[must_use = "dropping this says that the recording could not start"]
pub struct Accepted {
    shared: Arc<Shared>,
    offer: OfferId,
    app: CallApp,
}

impl Accepted {
    /// The app whose call to record.
    pub fn app(&self) -> CallApp {
        self.app
    }

    /// The recording began, so watch for the end of the call. Does nothing if
    /// a recording begun by hand has taken over.
    pub fn started(self, recording: RecordingId) {
        self.shared.update(|state, _| {
            if state.owner == Owner::Starting(self.offer) {
                state.begin(recording, Some(self.app));
            }
        });
    }
}

impl Drop for Accepted {
    fn drop(&mut self) {
        self.shared.update(|state, _| {
            if state.owner == Owner::Starting(self.offer) {
                state.stopped();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::app_sessions::{Flow, RunningProcess};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread::ThreadId;

    const ZOOM: u32 = 10;
    const CHROME: u32 = 20;

    #[derive(Default)]
    struct Sound {
        microphone: Vec<u32>,
        playback: Vec<u32>,
        failing: Option<Flow>,
        panicking: bool,
        playback_reads: u32,
        /// Interrupted during the next playback read, as by a device change.
        interrupts: Option<Arc<Shared>>,
        scans: Option<Sender<ThreadId>>,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Sound>>);

    impl Fake {
        fn sound(&self) -> MutexGuard<'_, Sound> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl AudioSessions for Fake {
        fn active_pids(&self, flow: Flow) -> Result<Vec<u32>, String> {
            let mut sound = self.sound();
            assert!(!sound.panicking, "a scan panics");
            if flow == Flow::Playback {
                sound.playback_reads += 1;
                if let Some(shared) = sound.interrupts.take() {
                    shared.update(|state, _| state.interrupted());
                }
            } else if let Some(scans) = &sound.scans {
                scans.send(thread::current().id()).unwrap();
            }
            if sound.failing == Some(flow) {
                return Err("no sessions".into());
            }
            Ok(match flow {
                Flow::Microphone => sound.microphone.clone(),
                Flow::Playback => sound.playback.clone(),
            })
        }

        fn processes(&self) -> Result<Vec<RunningProcess>, String> {
            let apps = [(ZOOM, "zoom.exe"), (CHROME, "chrome.exe")];
            let processes = apps.map(|(pid, name)| RunningProcess {
                pid,
                parent: 4,
                name: name.into(),
                started: Some(1),
            });
            Ok(processes.to_vec())
        }

        fn started(&self, _pid: u32) -> Option<u64> {
            None
        }

        fn app_id(&self, _pid: u32) -> Option<String> {
            None
        }

        fn own_pid(&self) -> u32 {
            9_000
        }
    }

    /// A scanner with no thread: the test makes each scan, half a second of
    /// fake time after the last.
    struct Rig {
        scanner: CallScanner,
        wakes: Receiver<()>,
        fake: Fake,
        elapsed_ms: Arc<AtomicU64>,
    }

    impl Rig {
        fn new() -> Self {
            let elapsed_ms = Arc::new(AtomicU64::new(0));
            let (base, elapsed) = (Instant::now(), Arc::clone(&elapsed_ms));
            let (shared, wakes) =
                Shared::new(move || base + Duration::from_millis(elapsed.load(Ordering::Relaxed)));
            Self {
                scanner: CallScanner {
                    shared,
                    stop: None,
                    thread: None,
                },
                wakes,
                fake: Fake::default(),
                elapsed_ms,
            }
        }

        fn scan(&self) -> Option<Duration> {
            self.elapsed_ms.fetch_add(500, Ordering::Relaxed);
            self.scanner.shared.scan(&self.fake)
        }

        /// Scans `count` times with these apps; returns the last wait.
        fn hear(&self, microphone: &[u32], playback: &[u32], count: u32) -> Option<Duration> {
            let mut sound = self.fake.sound();
            sound.microphone = microphone.to_vec();
            sound.playback = playback.to_vec();
            drop(sound);
            let mut wait = None;
            for _ in 0..count {
                wait = self.scan();
            }
            wait
        }

        fn woken(&self) -> bool {
            self.wakes.try_recv().is_ok()
        }

        fn offer(&self) -> OfferId {
            self.hear(&[ZOOM], &[], 5);
            let (id, _, app) = self.scanner.prompts().offer.expect("an offer");
            assert_eq!(app.name(), "zoom.us");
            id
        }

        /// Records the offered call and sees its app on the microphone.
        fn record(&self) {
            let accepted = self.scanner.accept(self.offer()).unwrap();
            assert_eq!(accepted.app().name(), "zoom.us");
            accepted.started(recording("1"));
            self.hear(&[ZOOM], &[], 1);
        }

        /// The question comes on the scan that completes 30 seconds.
        fn asks(&self) -> EndId {
            self.hear(&[], &[], 60);
            assert_eq!(self.scanner.prompts().call_over, None);
            self.scan();
            self.scanner.prompts().call_over.expect("a question").0
        }
    }

    fn recording(id: &str) -> RecordingId {
        RecordingId::new(id).unwrap()
    }

    #[test]
    fn scans_are_quick_only_while_something_is_timed() {
        let (idle, active) = (Some(IDLE_PACE), Some(ACTIVE_PACE));
        let rig = Rig::new();
        assert_eq!(rig.hear(&[], &[], 1), idle);
        assert_eq!(rig.hear(&[ZOOM], &[], 1), active);
        let id = rig.offer();
        assert_eq!(rig.scan(), active);
        rig.scanner.dismiss(id);
        assert_eq!(rig.scan(), idle);

        let rig = Rig::new();
        rig.record();
        assert_eq!(rig.scan(), active);
        rig.asks();
        assert_eq!(rig.scan(), active);
        rig.scanner.recording_stopped(&recording("1"));
        assert_eq!(rig.scan(), idle);

        rig.scanner.recording_started(recording("2"));
        assert_eq!(rig.hear(&[CHROME], &[], 1), idle);
    }

    #[test]
    fn playback_is_read_only_while_the_watched_app_is_off_the_microphone() {
        let rig = Rig::new();
        rig.hear(&[], &[ZOOM], 5);
        rig.record();
        rig.hear(&[ZOOM, CHROME], &[ZOOM], 5);
        assert_eq!(rig.fake.sound().playback_reads, 0);
        rig.hear(&[CHROME], &[ZOOM], 5);
        assert_eq!(rig.fake.sound().playback_reads, 5);
    }

    #[test]
    fn a_muted_call_is_not_over_until_its_sound_ends_too() {
        let rig = Rig::new();
        rig.record();
        rig.hear(&[], &[ZOOM], 200);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        let first = rig.asks();
        rig.scanner.keep_recording(first);
        rig.hear(&[], &[], 200);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        rig.hear(&[ZOOM], &[], 1);
        let second = rig.asks();
        assert!(!rig.scanner.confirm_over(first, &recording("1")));
        assert!(!rig.scanner.confirm_over(second, &recording("2")));
        assert!(rig.scanner.confirm_over(second, &recording("1")));
        assert!(!rig.scanner.confirm_over(second, &recording("1")));
        assert_eq!(rig.scanner.prompts(), Prompts::default());
    }

    #[test]
    fn an_unread_scan_a_pause_a_lock_and_an_interruption_start_the_absence_over() {
        let breaks: [fn(&Rig); 5] = [
            |rig| {
                rig.fake.sound().failing = Some(Flow::Microphone);
                rig.scan();
                rig.fake.sound().failing = None;
            },
            |rig| {
                rig.fake.sound().failing = Some(Flow::Playback);
                rig.scan();
                rig.fake.sound().failing = None;
            },
            |rig| {
                rig.scanner.set_paused(true);
                rig.scanner.set_locked(true);
                rig.scanner.set_paused(false);
                rig.hear(&[], &[], 100);
                rig.scanner.set_locked(false);
            },
            |rig| rig.scanner.interrupted(),
            |rig| {
                rig.fake.sound().interrupts = Some(Arc::clone(&rig.scanner.shared));
                rig.scan();
            },
        ];
        for break_evidence in breaks {
            let rig = Rig::new();
            rig.record();
            rig.hear(&[], &[], 60);
            break_evidence(&rig);
            rig.asks();
            break_evidence(&rig);
            assert_eq!(rig.scanner.prompts().call_over, None);
        }
    }

    #[test]
    fn a_lock_from_before_the_recording_still_holds() {
        let rig = Rig::new();
        rig.scanner.set_locked(true);
        rig.record();
        rig.hear(&[], &[], 100);
        rig.scanner.set_locked(false);
        rig.hear(&[ZOOM], &[], 1);
        rig.asks();
    }

    #[test]
    fn a_recording_started_by_hand_is_never_asked_about() {
        let rig = Rig::new();
        let id = rig.offer();
        rig.scanner.recording_started(recording("1"));
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        assert!(rig.scanner.accept(id).is_none());
        rig.hear(&[ZOOM], &[], 10);
        rig.hear(&[], &[], 200);
        rig.hear(&[CHROME], &[], 100);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        assert_eq!(rig.fake.sound().playback_reads, 0);
    }

    #[test]
    fn a_recording_that_did_not_start_does_not_block_offers() {
        let rig = Rig::new();
        drop(rig.scanner.accept(rig.offer()));
        rig.hear(&[ZOOM], &[], 10);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        rig.hear(&[], &[], 121);
        rig.offer();
    }

    #[test]
    fn a_dismissed_call_is_over_only_when_its_sound_ends_too() {
        let rig = Rig::new();
        let first = rig.offer();
        let call = rig.scanner.prompts().offer.map(|(_, call, _)| call);
        rig.scanner.dismiss(first);
        rig.hear(&[], &[ZOOM], 400);
        rig.hear(&[ZOOM], &[], 10);
        rig.hear(&[], &[], 120);
        rig.hear(&[ZOOM], &[], 10);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        rig.hear(&[], &[], 121);
        assert_ne!(rig.offer(), first);
        let next = rig.scanner.prompts().offer.map(|(_, call, _)| call);
        assert_ne!(next, call);
    }

    #[test]
    fn unknown_playback_a_lock_and_an_interruption_keep_a_dismissed_call_quiet() {
        let breaks: [fn(&Rig); 3] = [
            |rig| {
                rig.fake.sound().failing = Some(Flow::Playback);
                rig.scan();
                rig.fake.sound().failing = None;
            },
            |rig| {
                rig.scanner.set_locked(true);
                rig.hear(&[], &[], 200);
                rig.scanner.set_locked(false);
            },
            |rig| rig.scanner.interrupted(),
        ];
        for break_evidence in breaks {
            let rig = Rig::new();
            rig.scanner.dismiss(rig.offer());
            rig.hear(&[], &[], 120);
            break_evidence(&rig);
            rig.hear(&[], &[], 120);
            rig.hear(&[ZOOM], &[], 10);
            assert_eq!(rig.scanner.prompts(), Prompts::default());
        }
    }

    #[test]
    fn the_question_is_about_the_call_that_was_offered() {
        let rig = Rig::new();
        rig.offer();
        let offered = rig.scanner.prompts().offer.map(|(_, call, _)| call);
        rig.record();
        rig.asks();
        let ended = rig.scanner.prompts().call_over.map(|(_, call, _)| call);
        assert_eq!(ended, offered);
    }

    #[test]
    fn a_recording_by_hand_replaces_an_accepted_one() {
        let rig = Rig::new();
        let accepted = rig.scanner.accept(rig.offer()).unwrap();
        rig.scanner.recording_started(recording("2"));
        accepted.started(recording("1"));
        rig.hear(&[ZOOM], &[], 1);
        rig.hear(&[], &[], 100);
        rig.scanner.recording_stopped(&recording("1"));
        rig.hear(&[ZOOM], &[], 10);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
        rig.scanner.recording_stopped(&recording("2"));
        rig.hear(&[], &[], 121);
        rig.offer();
    }

    #[test]
    fn a_caller_that_never_looks_gets_one_wake_and_the_latest_prompts() {
        let rig = Rig::new();
        rig.hear(&[ZOOM], &[], 4);
        assert!(!rig.woken());
        for _ in 0..50 {
            rig.hear(&[], &[], 10);
            rig.offer();
        }
        let latest = rig.scanner.prompts();
        assert!(latest.offer.is_some());
        assert!(rig.woken());
        assert!(!rig.woken());
        rig.scan();
        assert!(!rig.woken());
        rig.hear(&[], &[], 1);
        assert!(rig.woken());
        assert_eq!(rig.scanner.prompts(), Prompts::default());
    }

    #[test]
    fn a_panicking_scan_is_unknown_and_the_third_ends_scanning() {
        let rig = Rig::new();
        rig.offer();
        rig.fake.sound().panicking = true;
        assert_eq!(rig.scan(), Some(ACTIVE_PACE));
        assert_eq!(rig.scan(), Some(ACTIVE_PACE));
        assert!(rig.scanner.prompts().offer.is_some());
        assert_eq!(rig.scan(), None);
        assert_eq!(rig.scanner.prompts(), Prompts::default());
    }

    #[test]
    fn one_thread_scans_until_the_scanner_is_dropped_even_during_a_wait() {
        let fake = Fake::default();
        let (scans, scanned) = mpsc::channel();
        fake.sound().scans = Some(scans);
        let (scanner, wakes) = CallScanner::start_with(fake.clone(), Instant::now).unwrap();
        let scanning = scanner.thread.as_ref().unwrap().thread().id();
        let first = scanned.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first, scanning);
        assert_ne!(first, thread::current().id());

        let stopping = Instant::now();
        drop(scanner);
        assert!(stopping.elapsed() < IDLE_PACE / 2);
        assert_eq!(Arc::strong_count(&fake.0), 1);
        assert!(scanned.try_iter().all(|thread| thread == scanning));
        assert_eq!(wakes.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}
