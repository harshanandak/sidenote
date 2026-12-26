//! Quiet update notices and the device's Updates settings.
use super::{
    Event, State, hex, roles,
    theme::Palette,
    widgets::{ButtonDisabled, hairline},
};
use rune::{El, col, el, row};
use sidenote::core::{CHANNEL, Channel};
use sidenote::listener::heartbeat;
use sidenote::updates::{self, Phase, Status};
use std::cell::Cell;

const RESTARTING: &str = "Restarting to install the update…";
const CONFIRMATION_NOTICE: &str = "update-confirmation";
pub(super) const READY: &str = "Sidenote tries each update automatically at most once. Choose Install and restart to install or retry.";

pub struct InstallProblem {
    channel: Channel,
    version: String,
    refusal: updates::InstallRefusal,
}

pub enum InstallFailure {
    Startup(String),
    Refused(InstallProblem),
}

pub(super) type InstallRun = (
    Option<(Channel, String)>,
    Box<dyn FnOnce(&dyn Fn(Phase)) -> Result<(), InstallFailure> + Send>,
);

#[cfg(test)]
type TestInstaller = Box<dyn FnOnce(&dyn Fn(Phase)) -> Result<(), updates::InstallRefusal> + Send>;

pub struct Updates {
    pub status: Status,
    channel: Channel,
    listener: updates::ListenerStatus,
    listener_busy: bool,
    // A ready render clears the title-bar notice before it can consume another input.
    pub(super) listener_open: Cell<Option<&'static str>>,
    listener_probe_busy: bool,
    listener_probed: Option<std::time::Instant>,
    listener_heal_attempts: u8,
    listener_heal_due: Option<std::time::Instant>,
    recorder_gap: Option<heartbeat::Gap>,
    dismissed_gap: Option<heartbeat::Gap>,
    service: Option<std::sync::mpsc::Sender<updates::CheckRequest>>,
    dismissed: bool,
    notes_open: bool,
    scene: bool,
    pub(super) applying: bool,
    /// The startup update worker is running. It is not an install, so it must not block
    /// New meeting, but a second apply must wait for it.
    startup_update: bool,
    pub(super) summary_running: bool,
    updated_version: Option<String>,
    refusal: Option<InstallProblem>,
    #[cfg(test)]
    test_installers: std::collections::VecDeque<TestInstaller>,
}
impl Default for Updates {
    fn default() -> Self {
        Self {
            status: updates::load(),
            channel: if cfg!(test) && super::isolated() {
                Channel::DEFAULT_UPDATE
            } else {
                updates::channel()
            },
            listener: updates::listener_status(),
            listener_busy: false,
            listener_open: Cell::new(None),
            listener_probe_busy: false,
            listener_probed: None,
            listener_heal_attempts: 0,
            listener_heal_due: None,
            recorder_gap: None,
            dismissed_gap: None,
            service: None,
            dismissed: false,
            notes_open: false,
            scene: false,
            applying: false,
            startup_update: false,
            summary_running: false,
            updated_version: None,
            refusal: None,
            #[cfg(test)]
            test_installers: std::collections::VecDeque::new(),
        }
    }
}
pub(super) const LISTENER_HEAL_BACKOFFS_SECS: [u64; 4] = [10, 30, 60, 120];
pub(super) const LISTENER_HEAL_MAX_ATTEMPTS: u8 = 4;
pub(in crate::ui) const LISTENER_HEAL_STARTING: &str = "Starting the meeting listener…";

pub(super) fn listener_heal_backoff(attempt: u8) -> std::time::Duration {
    let secs = LISTENER_HEAL_BACKOFFS_SECS
        .get(usize::from(attempt))
        .copied()
        .unwrap_or(120);
    std::time::Duration::from_secs(secs)
}

/// Pure eligibility check for the listener self-heal. All inputs are passed in so
/// tests can drive it without touching the real listener or the updater service.
pub(super) fn listener_heal_eligible(
    preparing: bool,
    busy: bool,
    applying: bool,
    phase: &Phase,
    scene: bool,
    headless: bool,
) -> bool {
    !preparing
        && !busy
        && !applying
        && !matches!(phase, Phase::Preparing | Phase::StoppingListener)
        && !scene
        && !headless
}

impl Updates {
    fn heal_reset(&mut self) {
        self.listener_heal_attempts = 0;
        self.listener_heal_due = None;
    }
    fn heal_armed(&self) -> bool {
        (self.listener_heal_due.is_some() || self.listener_heal_attempts > 0)
            && self.listener_heal_attempts < LISTENER_HEAL_MAX_ATTEMPTS
    }
    fn heal_exhausted(&self) -> bool {
        self.listener_heal_attempts >= LISTENER_HEAL_MAX_ATTEMPTS
    }
    /// True only once a retry has actually started and the episode is not spent, so a
    /// listener the heal can never touch (applying, scene, headless) still reads unavailable.
    pub(in crate::ui) fn listener_heal_unfinished(&self) -> bool {
        self.listener_heal_due.is_some()
            || self.listener_busy
            || (self.listener_heal_attempts > 0
                && self.listener_heal_attempts < LISTENER_HEAL_MAX_ATTEMPTS)
    }
    #[cfg(test)]
    pub(in crate::ui) fn arm_listener_heal_for_tests(&mut self) {
        self.heal_arm(std::time::Instant::now());
    }
    #[cfg(test)]
    pub(in crate::ui) fn spend_listener_heal_for_tests(&mut self, in_flight: bool) {
        self.listener_heal_attempts = LISTENER_HEAL_MAX_ATTEMPTS;
        self.listener_heal_due = None;
        self.listener_busy = in_flight;
    }
    fn heal_arm(&mut self, now: std::time::Instant) {
        if self.heal_exhausted() || self.listener_heal_due.is_some() {
            return;
        }
        self.listener_heal_due = Some(now + listener_heal_backoff(self.listener_heal_attempts));
    }
    /// Consume the pending heal deadline when due. Time is injected; no sleeps.
    fn heal_consume_due(&mut self, now: std::time::Instant) -> bool {
        match self.listener_heal_due {
            Some(due) if now >= due => {
                if self.heal_exhausted() {
                    self.listener_heal_due = None;
                    return false;
                }
                self.listener_heal_attempts += 1;
                self.listener_heal_due = if self.heal_exhausted() {
                    None
                } else {
                    Some(now + listener_heal_backoff(self.listener_heal_attempts))
                };
                true
            }
            _ => false,
        }
    }
}
impl Updates {
    pub(super) fn active_refusal(&self) -> Option<&updates::InstallRefusal> {
        let saved = self.refusal.as_ref()?;
        (saved.channel == self.channel
            && (saved.version == self.status.version
                || (self.status.version.is_empty() && self.status.phase == Phase::Checking)))
            .then_some(&saved.refusal)
    }
    pub(super) fn has_install_problem(&self) -> bool {
        !self.dismissed && self.active_refusal().is_some()
    }
    pub(super) fn refusal_heading(&self) -> String {
        let prefix = if self
            .active_refusal()
            .is_some_and(updates::InstallRefusal::retryable)
        {
            "Waiting to install"
        } else {
            "Could not install"
        };
        if self.status.version.is_empty() {
            prefix.into()
        } else {
            format!("{prefix} {}", self.status.version)
        }
    }
    fn feed_status(&mut self, status: Status) {
        if !status.version.is_empty()
            && self
                .refusal
                .as_ref()
                .is_some_and(|s| s.version != status.version || s.channel != self.channel)
        {
            self.refusal = None;
        }
        self.status = status;
        if let Some(msg) = self.active_refusal().map(|r| r.message().to_string()) {
            self.status.error = Some(msg);
        }
    }
    fn listener_probed(&mut self, status: Option<updates::ListenerStatus>) {
        self.listener_probe_busy = false;
        if !self.listener_busy
            && !self.applying
            && let Some(status) = status
        {
            self.listener = status;
        }
    }
}
struct FinishUpdate {
    events: std::sync::mpsc::Sender<Event>,
    wake: Option<rune::Waker>,
    target: Option<(Channel, String)>,
    done: bool,
}
impl FinishUpdate {
    fn send(&mut self, result: Result<Status, InstallFailure>) {
        self.done = true;
        let _ = self.events.send(Event::UpdateFinished(result));
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}
impl Drop for FinishUpdate {
    fn drop(&mut self) {
        if !self.done {
            let err = self.target.take().map_or_else(
                || InstallFailure::Startup("The update stopped unexpectedly.".into()),
                |(channel, version)| {
                    InstallFailure::Refused(InstallProblem {
                        channel,
                        version,
                        refusal: updates::InstallRefusal::ApplyFailed,
                    })
                },
            );
            self.send(Err(err));
        }
    }
}
#[cfg(test)]
thread_local! {
    /// What tests answer for `updates::installed` in `listener_tick`, so the
    /// tick can be driven on a build that is not installed.
    pub(in crate::ui) static LISTENER_INSTALLED_FOR_TESTS: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

fn listener_installed() -> bool {
    #[cfg(test)]
    if let Some(installed) = LISTENER_INSTALLED_FOR_TESTS.get() {
        return installed;
    }
    updates::installed()
}

impl State {
    pub fn listener_tick(&mut self, tx: &mut rune::Tx) {
        if !listener_installed() || self.updates.scene || rune::tooling::headless_run().is_some() {
            return;
        }
        let interval = std::time::Duration::from_secs(5);
        let elapsed = self
            .updates
            .listener_probed
            .map(|at| at.elapsed())
            .unwrap_or(interval);
        tx.wake_after(if elapsed < interval {
            interval - elapsed
        } else {
            interval
        });
        if elapsed < interval
            || self.updates.listener_busy
            || self.updates.listener_probe_busy
            || self.updates.applying
            || matches!(
                self.updates.status.phase,
                Phase::Preparing | Phase::StoppingListener
            )
        {
            return;
        }
        let heal_now = std::time::Instant::now();
        let _ = self.heal_fire_if_due(heal_now);
        self.updates.listener_probe_busy = true;
        self.updates.listener_probed = Some(std::time::Instant::now());
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        let root = self.store.root.clone();
        std::thread::spawn(move || {
            let running = sidenote::core::notes::queue::worker_running(&root);
            let _ = events.send(Event::SummaryWorkerProbed(running));
            let status = updates::probe_listener();
            let gap = heartbeat::pending_gap();
            let _ = events.send(Event::ListenerProbed(status, gap));
            if let Some(wake) = wake {
                wake();
            }
        });
    }
    pub fn listener_probed(
        &mut self,
        status: Option<updates::ListenerStatus>,
        gap: Option<heartbeat::Gap>,
    ) {
        if !self.updates.listener_busy && !self.updates.applying && status.is_some() {
            self.updates.recorder_gap =
                gap.filter(|gap| self.updates.dismissed_gap.as_ref() != Some(gap));
        }
        let probe = status.as_ref();
        if let Some(probe) = probe {
            if probe.ready {
                self.updates.heal_reset();
            } else if !probe.preparing
                && listener_heal_eligible(
                    probe.preparing,
                    self.updates.listener_busy,
                    self.updates.applying,
                    &self.updates.status.phase,
                    self.updates.scene,
                    rune::tooling::headless_run().is_some(),
                )
            {
                self.updates.heal_arm(std::time::Instant::now());
            }
        }
        self.updates.listener_probed(status);
    }
    pub fn updates_start(&mut self) {
        if !updates::installed() {
            return;
        }
        #[cfg(windows)]
        self.confirm_update(&updates::directory(), updates::VERSION);
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        self.start_pending_update(move |publish| {
            let send = |event| {
                let _ = events.send(event);
                if let Some(wake) = &wake {
                    wake();
                }
            };
            updates::window_start(
                publish,
                |status| send(Event::ListenerStartupStatus(status)),
                || {
                    let (answer, admitted) = std::sync::mpsc::channel();
                    send(Event::InstallAsked(answer));
                    admitted.recv().unwrap_or(false)
                },
            )
        });
    }
    pub(super) fn listener_startup_status(&mut self, status: updates::ListenerStatus) {
        self.updates.listener = status;
    }
    #[cfg(any(windows, test))]
    fn confirm_update(&mut self, directory: &std::path::Path, version: &str) {
        let target = std::fs::read(directory.join(updates::CONFIRMATION_TARGET))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<String>(&bytes).ok());
        if target.as_deref() == Some(version) && !self.update_seen_marker(version).exists() {
            self.updates.updated_version = target;
        }
    }
    fn update_seen_marker(&self, version: &str) -> std::path::PathBuf {
        self.store
            .root
            .join("local")
            .join(format!("updated-{version}.seen"))
    }
    fn start_pending_update(
        &mut self,
        run: impl FnOnce(&dyn Fn(Phase)) -> Result<(), String> + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        self.updates.listener_busy = true;
        self.updates.startup_update = true;
        self.update_worker(None, move |p| run(p).map_err(InstallFailure::Startup))
    }
    fn update_worker(
        &self,
        target: Option<(Channel, String)>,
        run: impl FnOnce(&dyn Fn(Phase)) -> Result<(), InstallFailure> + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        let status = self.updates.status.clone();
        std::thread::spawn(move || {
            let mut finish = FinishUpdate {
                events: events.clone(),
                wake: wake.clone(),
                target,
                done: false,
            };
            let result = run(&|phase| {
                let _ = events.send(Event::Update(Status {
                    phase,
                    ..status.clone()
                }));
                if let Some(wake) = &wake {
                    wake();
                }
            });
            finish.send(result.map(|_| updates::load()));
        })
    }
    pub fn update_status(&mut self, status: Status) {
        self.update_status_with_channel(status, updates::channel);
    }
    fn update_status_with_channel(&mut self, status: Status, selected: impl FnOnce() -> Channel) {
        if let Some(name) = status.channel.as_deref()
            && !name.eq_ignore_ascii_case(channel_label(self.updates.channel))
        {
            let current = selected();
            if !name.eq_ignore_ascii_case(channel_label(current)) {
                return;
            }
            self.updates.channel = current;
            self.updates.refusal = None;
        }
        let preparing = applying_phase(&status.phase);
        if self.updates.applying && !preparing {
            return;
        }
        if preparing {
            self.updates.applying = true;
        }
        if self.updates.status.version != status.version && !status.version.is_empty() {
            self.updates.dismissed = false;
        }
        self.updates.feed_status(status);
    }
    pub fn update_finished(&mut self, result: Result<Status, InstallFailure>) {
        self.updates.applying = false;
        self.updates.startup_update = false;
        self.updates.listener_busy = false;
        if updates::installed() {
            self.updates.listener = updates::listener_status();
        }
        if self.updates.service.is_none() && updates::installed() {
            let events = self.events_tx.clone();
            let wake = self.waker.clone();
            self.updates.service = updates::start(move |status| {
                let _ = events.send(Event::Update(status));
                if let Some(wake) = &wake {
                    wake();
                }
            });
        }
        match result {
            Ok(status) => {
                let stale =
                    status.channel.as_deref().is_some_and(|n| {
                        !n.eq_ignore_ascii_case(channel_label(self.updates.channel))
                    }) || (!self.updates.status.version.is_empty()
                        && !status.version.is_empty()
                        && status.version != self.updates.status.version);
                if !stale {
                    self.updates.refusal = None;
                    self.updates.status = status;
                }
            }
            // Ignore startup listener failures before an apply begins; listener UI surfaces them.
            Err(InstallFailure::Startup(_))
                if !self.updates.listener.ready && !applying_phase(&self.updates.status.phase) => {}
            Err(InstallFailure::Startup(error)) => {
                self.updates.status.phase = if self.updates.status.version.is_empty() {
                    Phase::Error
                } else {
                    Phase::Ready
                };
                self.updates.status.error = Some(error);
            }
            Err(InstallFailure::Refused(problem))
                if problem.channel == self.updates.channel
                    && problem.version == self.updates.status.version =>
            {
                self.updates.status.phase = if self.updates.status.version.is_empty() {
                    Phase::Error
                } else {
                    Phase::Ready
                };
                self.updates.dismissed = false;
                self.updates.status.error = Some(problem.refusal.message().into());
                self.updates.refusal = Some(problem);
            }
            Err(InstallFailure::Refused(_)) => {}
        }
    }
    pub fn listener_finished(&mut self, result: Result<(), String>) {
        let ok = result.is_ok();
        self.updates.listener_busy = false;
        self.updates.listener = updates::ListenerStatus {
            ready: ok,
            preparing: false,
            error: result.err(),
        };
        if ok {
            self.updates.heal_reset();
        } else if listener_heal_eligible(
            self.updates.listener.preparing,
            self.updates.listener_busy,
            self.updates.applying,
            &self.updates.status.phase,
            self.updates.scene,
            rune::tooling::headless_run().is_some(),
        ) {
            self.updates.heal_arm(std::time::Instant::now());
        }
    }
    pub(super) fn retry_listener(&mut self) -> Option<std::thread::JoinHandle<()>> {
        // A manual "Try again" starts a fresh self-heal episode.
        self.updates.heal_reset();
        self.spawn_listener_retry()
    }
    /// One automatic self-heal attempt when `due` is reached. Time is injected
    /// so tests can drive the backoff without sleeping. Returns true when a
    /// retry thread was started.
    pub(super) fn heal_fire_if_due(&mut self, now: std::time::Instant) -> bool {
        if !listener_heal_eligible(
            self.updates.listener.preparing,
            self.updates.listener_busy,
            self.updates.applying,
            &self.updates.status.phase,
            self.updates.scene,
            rune::tooling::headless_run().is_some(),
        ) {
            return false;
        }
        if !self.updates.heal_consume_due(now) {
            return false;
        }
        self.spawn_listener_retry().is_some()
    }
    fn spawn_listener_retry(&mut self) -> Option<std::thread::JoinHandle<()>> {
        if self.updates.scene
            || self.updates.listener_busy
            || self.updates.applying
            || rune::tooling::headless_run().is_some()
        {
            return None;
        }
        self.updates.listener_busy = true;
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        Some(std::thread::spawn(move || {
            let _ = events.send(Event::ListenerFinished(updates::ensure_listener()));
            if let Some(wake) = wake {
                wake();
            }
        }))
    }
    fn switch_update_channel(&mut self, channel: Channel) {
        if self.updates.applying || busy(&self.updates.status) {
            return;
        }
        if !self.updates.scene {
            if let Err(error) = updates::set_channel(channel) {
                self.updates.status.error = Some(error);
                self.updates.status.phase = Phase::Error;
                return;
            }
            self.updates.status = updates::load();
        }
        self.updates.channel = channel;
        self.updates.refusal = None;
        self.updates.notes_open = false;
        self.check_updates();
    }

    fn check_updates(&mut self) {
        if self.updates.scene
            || self.updates.applying
            || self.updates.status.phase == Phase::Manual
            || busy(&self.updates.status)
        {
            return;
        }
        if let Some(service) = &self.updates.service {
            if self.updates.status.phase == Phase::Error {
                self.updates.refusal = None;
            }
            self.updates.status.phase = Phase::Checking;
            self.updates.status.error = None;
            if service.send(updates::CheckRequest::Manual).is_err() {
                self.updates.status.phase = Phase::Error;
                self.updates.status.error =
                    Some("The update check stopped. Reopen Sidenote to try again.".into());
            }
        }
    }
    pub fn updates_focus(&mut self) {
        if !updates::installed()
            || self.updates.scene
            || self.updates.applying
            || busy(&self.updates.status)
            || !self
                .updates
                .status
                .checked
                .as_deref()
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .is_some_and(|checked| {
                    chrono::Utc::now().signed_duration_since(checked)
                        > chrono::Duration::seconds(updates::FOCUS_CHECK_AFTER.as_secs() as i64)
                })
        {
            return;
        }
        if let Some(service) = &self.updates.service {
            let _ = service.send(updates::CheckRequest::Focus);
        }
    }
    fn install_update(&mut self) {
        #[cfg(test)]
        if let Some(run) = self.updates.test_installers.pop_front() {
            let _ = self.install_refusal_box(run);
            return;
        }
        let _ = self.install_refusal_box(Box::new(|publish| {
            updates::apply_from_window(|phase| publish(phase))
        }));
    }
    fn install_refusal_box(
        &mut self,
        run: Box<dyn FnOnce(&dyn Fn(Phase)) -> Result<(), updates::InstallRefusal> + Send>,
    ) -> Option<std::thread::JoinHandle<()>> {
        let (channel, version) = (self.updates.channel, self.updates.status.version.clone());
        self.install_run((
            Some((channel, version.clone())),
            Box::new(move |publish| {
                run(publish).map_err(|refusal| {
                    InstallFailure::Refused(InstallProblem {
                        channel,
                        version,
                        refusal,
                    })
                })
            }),
        ))
    }
    pub(super) fn install_update_with(
        &mut self,
        run: impl FnOnce(&dyn Fn(Phase)) -> Result<(), String> + Send + 'static,
    ) -> Option<std::thread::JoinHandle<()>> {
        self.install_run((
            None,
            Box::new(move |publish| run(publish).map_err(InstallFailure::Startup)),
        ))
    }
    pub(super) fn install_run(&mut self, run: InstallRun) -> Option<std::thread::JoinHandle<()>> {
        if self.updates.scene
            || self.updates.status.phase != Phase::Ready
            || rune::tooling::headless_run().is_some()
            || self.install_blocker().is_some()
        {
            return None;
        }
        let next = super::tasks::AfterSave::Install(run);
        let Some(super::tasks::AfterSave::Install((target, run))) = self.drafts_settled(next)
        else {
            return None;
        };
        self.updates.applying = true;
        self.updates.status.phase = Phase::Preparing;
        self.updates.status.error = None;
        Some(self.update_worker(target, run))
    }
    pub(super) fn install_blocker(&self) -> Option<&'static str> {
        if self.updates.applying || self.updates.startup_update {
            Some("Sidenote is getting the update ready to install.")
        } else if self.hex_record_busy() || self.hex_start_unresolved(None) {
            Some("Waiting for the recording command.")
        } else if self.hex_recording() || (self.native_recording_active() && !self.native_paused())
        {
            Some("Stop the recording before installing.")
        } else if let Some(reason) = self.live_install_blocker() {
            Some(reason)
        } else if self
            .live_notes_requests
            .iter()
            .any(|request| request.strong_count() > 0)
        {
            Some("Waiting to queue the meeting summary.")
        } else if self.asks.values().any(|ask| ask.live) {
            Some("Waiting for Ask to finish.")
        } else if self.edit_busy {
            Some("Waiting for edits to save.")
        } else if self.annotations.working() {
            Some("Waiting for the annotation note to finish.")
        } else if self.ai_notes.pending.is_some() {
            Some("Waiting for the Meeting summary task.")
        } else if self.updates.summary_running {
            Some("Waiting for the meeting summary to finish.")
        } else {
            self.hex.installation_blocker()
        }
    }

    fn open_updates(&mut self) {
        self.open_hex();
        self.hex.section = hex::Section::Updates;
        self.hex.filter = rune::TextEdit::default();
    }
}
fn applying_phase(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Preparing | Phase::StoppingListener | Phase::Restarting
    )
}
fn busy(status: &Status) -> bool {
    matches!(
        status.phase,
        Phase::Checking
            | Phase::Downloading
            | Phase::Available
            | Phase::Preparing
            | Phase::StoppingListener
            | Phase::Restarting
    )
}
fn install(s: &State, p: Palette, footer: bool) -> El {
    let blocker = s.install_blocker();
    let ready = s.updates.status.phase == Phase::Ready && blocker.is_none();
    let title = match s.updates.status.phase {
        Phase::Preparing => "Preparing update",
        Phase::StoppingListener => "Stopping the listener",
        _ => "Install and restart",
    };
    let b = crate::ui::widgets::button(
        title,
        if footer {
            "update-footer-install"
        } else {
            "update-install"
        },
        crate::ui::widgets::ButtonRole::Primary,
        p,
    )
    .label(if ready {
        "Install update and restart Sidenote"
    } else {
        "Update progress"
    })
    .button_disabled(!ready);
    if ready {
        b.on_press(|s: &mut State| s.install_update())
    } else {
        b.help(blocker.unwrap_or("Sidenote is getting the update ready to install."))
    }
}
fn actions(s: &State, p: Palette, footer: bool) -> El {
    let mut actions = row().w_full().flex_wrap().gaps(10.0, 12.0).items_center();
    if matches!(
        s.updates.status.phase,
        Phase::Available
            | Phase::Downloading
            | Phase::Ready
            | Phase::Preparing
            | Phase::StoppingListener
    ) {
        if !matches!(
            s.updates.status.phase,
            Phase::Available | Phase::Downloading
        ) {
            actions = actions.child(install(s, p, footer));
        }
        if !s.updates.applying
            && !matches!(
                s.updates.status.phase,
                Phase::Preparing | Phase::StoppingListener
            )
        {
            actions = actions.child(
                crate::ui::widgets::action("Later", p)
                    .key(if footer {
                        "update-footer-later"
                    } else {
                        "update-later"
                    })
                    .on_press(|s: &mut State| s.updates.dismissed = true),
            );
        }
    }
    if !s.updates.status.notes.is_empty() {
        actions = actions.child(
            crate::ui::widgets::action(
                if s.updates.notes_open {
                    "Hide what changed"
                } else {
                    "What changed"
                },
                p,
            )
            .key(if footer {
                "update-footer-notes"
            } else {
                "update-notes"
            })
            .on_press(|s: &mut State| s.updates.notes_open = !s.updates.notes_open),
        );
    }
    actions
}
fn channel_label(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "Stable",
        Channel::Dev => "Dev",
        Channel::Latest => "Latest",
    }
}
pub(crate) fn channel_row_title(feed: Option<&std::path::Path>, channel: Channel) -> String {
    match feed {
        Some(folder) => format!("Updates come from a local folder: {}", folder.display()),
        None => format!("Get updates from · {}", channel_label(channel)),
    }
}

pub fn section(s: &State, p: Palette) -> El {
    if cfg!(target_os = "linux") {
        return col().w_full().gap(12.0).key("updates-unavailable")
            .child(roles::SECTION.wrap("Updates and tray", p.ink))
            .child(roles::SMALL.wrap("Automatic updates and the tray indicator are unavailable on Linux. Close the window to quit Sidenote.", p.soft));
    }
    let status = &s.updates.status;
    let current_channel = s.updates.channel;
    let channel_help = match current_channel {
        Channel::Dev => {
            "Get prerelease builds. If you switch to Stable, this build stays installed until a newer stable release is available."
        }
        Channel::Stable if CHANNEL == Channel::Dev => {
            "This build stays installed until a newer stable release is available."
        }
        Channel::Stable => "Get stable releases.",
        Channel::Latest => "Get the newest build from main that passed its release checks.",
    };
    let checked = status
        .checked
        .as_deref()
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map_or_else(
            || "Not checked yet".into(),
            |d| format!("Last checked {}", d.format("%-d %b %Y at %H:%M")),
        );
    let mut application = super::hex::settings::panel(p).key("updates-section").child(
        super::hex::settings::setting_row(
            s,
            "update-version",
            &format!("Installed version · Sidenote {}", updates::VERSION),
            &checked,
            if status.phase == Phase::Manual {
                roles::SMALL.wrap("Updates are off for this manual install", p.soft)
            } else {
                crate::ui::widgets::button(
                    if status.phase == Phase::Checking {
                        "Checking…"
                    } else {
                        "Check now"
                    },
                    "update-check",
                    crate::ui::widgets::ButtonRole::Secondary,
                    p,
                )
                .disabled(busy(status))
                .on_press(|s: &mut State| s.check_updates())
            },
            false,
            p,
        ),
    );
    let channel_switch_disabled =
        status.phase == Phase::Manual || busy(status) || s.updates.applying;
    let channel_switches = [
        (Channel::Stable, "update-channel-stable"),
        (Channel::Dev, "update-channel-dev"),
        (Channel::Latest, "update-channel-latest"),
    ];
    let channel_control = row().items_center().gap(8.0).flex_wrap().children(
        channel_switches
            .into_iter()
            .filter(|(channel, _)| *channel != current_channel)
            .map(|(channel, key)| {
                super::widgets::button(
                    format!("Switch to {}", channel_label(channel)),
                    key,
                    super::widgets::ButtonRole::Secondary,
                    p,
                )
                .disabled(channel_switch_disabled)
                .on_press(move |s: &mut State| s.switch_update_channel(channel))
            }),
    );
    application = application
        .child(hairline(p))
        .child(super::hex::settings::setting_row(
            s,
            "update-channel",
            &channel_row_title(updates::feed().as_deref(), current_channel),
            channel_help,
            channel_control,
            false,
            p,
        ));
    let title = match status.phase {
        Phase::Manual => "Updates are off for this manual install".into(),
        Phase::Preparing => "Preparing update".into(),
        Phase::StoppingListener => "Stopping the listener".into(),
        Phase::Restarting => RESTARTING.into(),
        Phase::Idle => "Sidenote is up to date.".into(),
        Phase::Checking => "Checking the update folder...".into(),
        Phase::Available | Phase::Downloading | Phase::Ready => {
            format!("Update available: {}", status.version)
        }
        Phase::Error => "Could not update Sidenote.".into(),
    };
    let title = if s.updates.active_refusal().is_some() {
        s.updates.refusal_heading()
    } else {
        title
    };
    let mut card = col()
        .w_full()
        .padding(15.0)
        .gap(10.0)
        .child(roles::NAME.wrap(title, p.ink).role("status"));
    match status.phase {
        Phase::Available => {
            card =
                card.child(roles::SMALL.wrap("The download will start in the background.", p.soft));
        }
        Phase::Downloading => {
            let width =
                (s.app_w.get() - if s.narrow.get() { 140.0 } else { 430.0 }).clamp(180.0, 720.0);
            card = card
                .child(roles::CONTROL.wrap(format!("Downloading: {}%", status.progress), p.soft))
                .child(
                    el().w(width)
                        .max_w(width)
                        .h(5.0)
                        .radius(3.0)
                        .fill(p.line)
                        .child(
                            el().w(width * f32::from(status.progress) / 100.0)
                                .h(5.0)
                                .radius(3.0)
                                .fill(p.ink),
                        )
                        .role("progressbar")
                        .range_value(f64::from(status.progress), 0.0, 100.0)
                        .label(format!("Update download {} percent", status.progress)),
                );
        }
        Phase::Ready => {
            card = card.child(
                roles::SMALL
                    .wrap(s.install_blocker().unwrap_or(READY), p.soft)
                    .role("status"),
            );
        }
        _ => {}
    }
    if let Some((text, color, role)) = problem_text(s, p) {
        card = card.child(roles::CONTROL.wrap(text, color).role(role));
    }
    if status.phase == Phase::Error || problem_text(s, p).is_some() {
        let blocked = status.phase == Phase::Ready && s.install_blocker().is_some();
        let retry = crate::ui::widgets::action("Try again", p)
            .key("update-retry")
            .button_disabled(blocked)
            .help(s.install_blocker().unwrap_or(READY));
        card = card.child(if blocked {
            retry
        } else {
            retry.on_press(|s: &mut State| {
                if s.updates.status.phase == Phase::Ready {
                    s.install_update();
                } else {
                    s.check_updates();
                }
            })
        });
    }
    card = card.child(actions(s, p, false));
    if s.updates.dismissed {
        card = card.child(roles::META.wrap(
            "You can keep working and install when you're ready.",
            p.soft,
        ));
    }
    if s.updates.notes_open && !status.notes.is_empty() {
        card = card
            .child(hairline(p))
            .child(roles::SMALL.bold().wrap("What changed", p.ink))
            .child(roles::SMALL.wrap(&status.notes, p.soft));
    }
    if !matches!(status.phase, Phase::Idle | Phase::Manual) {
        application = application.child(hairline(p)).child(card);
    }
    col().w_full().mt(18.0).gap(8.0)
        .child(roles::GROUP.wrap("Application",p.soft)).child(application)
        .child(roles::META.wrap("Sidenote checks every 6 hours and checks for a downloaded update when you reopen it.",p.faint).mt(8.0))
}
pub(super) fn problem_text(s: &State, p: Palette) -> Option<(&str, rune::Color, &'static str)> {
    if let Some(r) = s.updates.active_refusal() {
        let (c, role) = if r.retryable() {
            (p.soft, "status")
        } else {
            (p.warn, "alert")
        };
        Some((r.message(), c, role))
    } else {
        s.updates
            .status
            .error
            .as_deref()
            .map(|e| (e, p.warn, "alert"))
    }
}
pub fn source(s: &State, p: Palette) -> El {
    if cfg!(target_os = "linux") {
        return roles::SMALL.wrap("Linux update packaging is not available yet.", p.soft);
    }
    col().w_full()
        .child(roles::SMALL.wrap(if s.updates.scene {
                "E:\\Sidenote updates".into()
            } else {
                updates::source_label()
            }, p.ink).wrap_anywhere())
        .child(roles::SMALL.wrap(if updates::feed().is_some() {
            "Anyone who can change files in this folder can change what gets installed. Use a folder only you can write to."
        } else {
            "Updates download from Sidenote's public GitHub Releases over HTTPS."
        }, p.soft))
}
pub fn footer(s: &State, p: Palette, wide: bool) -> Option<El> {
    let u = &s.updates;
    if u.dismissed || (u.status.phase != Phase::Ready && u.active_refusal().is_none()) {
        return None;
    }
    if !wide {
        return Some(
            super::widgets::action("?", p)
                .key("update-footer")
                .label("Update ready. Open Updates settings")
                .on_press(|s: &mut State| s.open_updates()),
        );
    }
    let blocker = s.install_blocker();
    Some(
        col()
            .w_full()
            .gap(3.0)
            .py(10.0)
            .child(roles::CONTROL.line(format!("Sidenote {} is ready", u.status.version), p.soft))
            .child(
                crate::ui::widgets::action("Restart to update", p)
                    .key("update-footer-install")
                    .on_press(|s: &mut State| s.install_update())
                    .button_disabled(blocker.is_some())
                    .help(blocker.unwrap_or("Restart to install the update.")),
            ),
    )
}
pub fn refusal_scene(s: &mut State, refusal: updates::InstallRefusal) {
    scene(s, Phase::Ready);
    s.updates.notes_open = false;
    s.updates.status.error = Some(refusal.message().into());
    s.updates.refusal = Some(InstallProblem {
        channel: s.updates.channel,
        version: s.updates.status.version.clone(),
        refusal,
    });
}
pub fn scene(s: &mut State, phase: Phase) {
    s.open_updates();
    hex::scene(s, false);
    s.updates.scene = true;
    s.updates.status = Status { version: if phase == Phase::Idle { String::new() } else { "0.2.0".into() },
        progress: if phase == Phase::Downloading { 40 } else { 100 },
        notes: "Updates now download in the background. Install when you are ready.\nYour meetings and notes stay on this device.".into(),
        checked: Some("2026-11-09T12:40:00+05:30".into()),
        error: (phase == Phase::Error).then(|| "Could not verify the update. Your current version is still running.".into()),
        phase, ..Default::default() };
    if s.updates.status.phase == Phase::Idle {
        s.updates.status.notes.clear();
    }
    s.updates.notes_open = s.updates.status.phase == Phase::Ready;
}
pub(super) fn settings_fixture(s: &mut State) {
    s.updates.scene = true;
    s.updates.status.phase = Phase::Idle;
}
pub fn settings_scene(s: &mut State) {
    s.open_updates();
}

/// Render scene: an unexpected recorder gap waiting on Home.
pub fn gap_scene(s: &mut State) {
    s.updates.recorder_gap = Some(heartbeat::Gap {
        from: 1_794_200_400,
        to: 1_794_204_000,
    });
}

pub(super) fn acknowledge_drawn_confirmation(rt: &rune::Runtime<State>) -> bool {
    let Some(version) = rt.state.updates.updated_version.as_deref() else {
        return false;
    };
    if rt.find(CONFIRMATION_NOTICE).is_none() {
        return false;
    }
    // A failed write is retried on the next frame, so a later launch does not repeat the notice.
    rt.state.mark_update_seen(version)
}

impl State {
    fn mark_update_seen(&self, version: &str) -> bool {
        // Only the marker may already exist: a file in place of the folder is also AlreadyExists.
        std::fs::create_dir_all(self.store.root.join("local")).is_ok()
            && match std::fs::File::create_new(self.update_seen_marker(version)) {
                Ok(_) => true,
                Err(e) => e.kind() == std::io::ErrorKind::AlreadyExists,
            }
    }
    fn dismiss_update_confirmation(&mut self) {
        // Dismissing ends the frame retries, so it makes one last attempt to save the marker.
        if let Some(version) = self.updates.updated_version.take() {
            self.mark_update_seen(&version);
        }
    }
}

pub fn notice(s: &State, p: Palette) -> Option<El> {
    let restarting = s.updates.status.phase == Phase::Restarting;
    let message = if restarting {
        roles::CONTROL.wrap(RESTARTING, p.ink)
    } else {
        let version = s.updates.updated_version.as_deref()?;
        roles::CONTROL
            .wrap(format!("Updated to {version}"), p.ink)
            .key(CONFIRMATION_NOTICE)
    };
    Some(
        col()
            .pin(Some(0.0), None, Some(0.0), Some(96.0))
            .px(12.0)
            .items_center()
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .px(16.0)
                    .py(8.0)
                    .radius(crate::ui::kit::tokens::corner(8.0))
                    .fill(p.card)
                    .border(1.0, p.line)
                    .shadow(4.0, 16.0, p.shadow)
                    .child(message.role("status"))
                    .children((!restarting).then(|| {
                        super::widgets::quiet_button("Dismiss", "update-notice-dismiss", p)
                            .on_press(State::dismiss_update_confirmation)
                    })),
            ),
    )
}

pub fn recorder_gap_notice(s: &State, p: Palette) -> Option<El> {
    if listener_problem(s).is_some() {
        return None;
    }
    let gap = s.updates.recorder_gap.as_ref()?;
    let dismiss = super::widgets::quiet_button("Dismiss", "recorder-gap-dismiss", p).on_press(
        |s: &mut State| {
            if let Some(gap) = s.updates.recorder_gap.clone()
                && heartbeat::dismiss(&gap).is_ok()
            {
                s.updates.dismissed_gap = Some(gap);
                s.updates.recorder_gap = None;
            }
        },
    );
    let pill = super::widgets::chip(gap.notice(), p)
        .role("status")
        .shrink();
    Some(
        row()
            .w_full()
            .px(24.0)
            .py(6.0)
            .gap(8.0)
            .items_center()
            .child(pill)
            .child(dismiss)
            .key("recorder-gap"),
    )
}

pub fn listener_problem(s: &State) -> Option<&str> {
    if cfg!(windows) {
        s.updates.listener.error.as_deref()
    } else {
        None
    }
}

pub(super) fn listener_preparing(s: &State) -> bool {
    cfg!(windows)
        && if s.updates.scene {
            s.updates.listener.preparing
        } else {
            updates::listener_status().preparing
        }
}

/// Sits in the title bar, which always has the room, so it never moves the page.
pub(super) fn listener_wait_notice(s: &State, p: Palette) -> Option<El> {
    listener_preparing(s).then(|| {
        roles::SMALL
            .line("Checking the meeting listener…", p.soft)
            .key("listener-startup-status")
            .role("status")
            .shrink()
            .min_w(0.0)
    })
}

pub(super) fn listener_notice_reason<'a>(s: &State, reason: &'a str, can_retry: bool) -> &'a str {
    if can_retry && s.updates.heal_armed() {
        LISTENER_HEAL_STARTING
    } else {
        reason
    }
}

pub(super) fn listener_retry_visible(s: &State, can_retry: bool) -> bool {
    can_retry && !s.updates.heal_armed()
}

pub fn listener_popover(
    s: &State,
    trigger: El,
    block: Option<(&str, bool)>,
    p: Palette,
    layer: &mut Vec<El>,
    key: &'static str,
) -> El {
    use super::widgets;
    let popover = rune_kit::Popover::new(key);
    let open = s.updates.listener_open.get() == Some(key);
    let Some((reason, can_retry)) = block else {
        if open {
            s.updates.listener_open.set(None);
        }
        // Keep the anchor and give the ready button a different pointer path.
        return popover
            .build(&super::theme::kit(&p), layer)
            .child(row().key("ready").child(trigger));
    };
    // While automatic self-heal attempts remain, the notice reads as in
    // progress and the manual retry stays hidden. Once exhausted, the caller
    // reason returns with the "Try again" button.
    let reason = listener_notice_reason(s, reason, can_retry);
    let can_retry = listener_retry_visible(s, can_retry);
    let trigger = super::widgets::menu_trigger(trigger, open, p, move |s| {
        s.updates
            .listener_open
            .set((s.updates.listener_open.get() != Some(key)).then_some(key));
    });
    let retry = can_retry.then(|| {
        widgets::retry_action(
            widgets::notice_action(
                if s.updates.listener_busy {
                    "Trying again\u{2026}"
                } else {
                    "Try again"
                },
                p,
            )
            .key("listener-retry")
            .help("You can also reopen Sidenote to retry.")
            .self_start(),
            s.updates.listener_busy || s.updates.applying,
            |s: &mut State| {
                let _ = s.retry_listener();
            },
        )
    });
    let trigger = popover
        .trigger(trigger)
        .label("Cannot start recording")
        .open(open)
        .placement(rune_kit::Placement::BottomEnd)
        .on_close(|s: &mut State| s.updates.listener_open.set(None))
        .child(
            col()
                .w(270.0)
                .gap(8.0)
                .child(roles::NAME.wrap("Cannot start recording", p.ink))
                .child(roles::SMALL.wrap(reason, p.soft))
                .children(retry),
        )
        .build(&super::theme::kit(&p), layer);
    if open && can_retry {
        // Rune tries the inner popover's anchor first. Search remains when New unmounts.
        let surface = layer.pop().expect("open listener popover surface");
        layer.push(
            el().key("listener-focus-return")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .focus_return("nav-search")
                .child(surface),
        );
    }
    trigger
}
pub fn listener_error_scene(s: &mut State) {
    hex::scene(s, false);
    s.updates.scene = true;
    s.updates.listener = updates::ListenerStatus { ready: false,
            preparing: false, error: Some("Sidenote could not prepare its meeting listener. Try again. If this continues, reinstall Sidenote for your Windows account.".into()) };
}

pub fn listener_preparing_scene(s: &mut State) {
    hex::scene(s, false);
    s.updates.scene = true;
    s.updates.listener = updates::ListenerStatus {
        ready: false,
        preparing: true,
        error: None,
    };
}

pub(in crate::ui) const LISTENER_DOWN: &str =
    "Recording is unavailable. Restart Sidenote to retry.";
pub(in crate::ui) const LISTENER_UNSUPPORTED_LINUX: &str =
    "Recording is not available on Linux yet.";

pub(in crate::ui) fn listener_start_blocked_for_platform(
    s: &State,
    listener_unsupported: bool,
) -> Option<&'static str> {
    if s.updates.applying && applying_phase(&s.updates.status.phase) {
        return Some("Wait for Sidenote to finish installing the update.");
    }
    let status = if s.updates.scene {
        s.updates.listener.clone()
    } else {
        updates::listener_status()
    };
    if status.preparing {
        Some("Checking the meeting listener")
    } else if !status.ready {
        Some(if listener_unsupported {
            LISTENER_UNSUPPORTED_LINUX
        } else if s.updates.listener_heal_unfinished() {
            LISTENER_HEAL_STARTING
        } else {
            LISTENER_DOWN
        })
    } else {
        None
    }
}

pub fn listener_start_blocked(s: &State) -> Option<&'static str> {
    listener_start_blocked_for_platform(s, cfg!(target_os = "linux"))
}

pub fn listener_ready(s: &State) -> bool {
    if s.updates.scene {
        s.updates.listener.ready
    } else {
        updates::listener_ready()
    }
}

#[cfg(test)]
mod listener_tests {
    use super::*;
    #[test]
    fn unexpected_gap_renders_as_quiet_chip_and_dismiss_clears_it() {
        crate::test_paths::isolate();
        let mut rt = notice_window();
        rt.update(|s, _| {
            s.updates.recorder_gap = Some(heartbeat::Gap { from: 100, to: 500 });
        });
        rt.frame(0.0);
        assert!(rt.find("recorder-gap").is_some());
        assert!(rt.find("recorder-gap-dismiss").is_some());
        let gap_text: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("Recorder was off"))
            })
            .collect();
        assert!(!gap_text.is_empty());
        assert!(gap_text.iter().all(|e| e.role == "status"));
        let (x, y) = rt.find("recorder-gap-dismiss").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("recorder-gap").is_none());
        assert!(rt.state.updates.recorder_gap.is_none());
    }
    #[test]
    fn background_recovery_clears_the_error_and_later_death_restores_it() {
        let mut updates = Updates {
            listener: updates::ListenerStatus {
                ready: false,
                preparing: false,
                error: Some("The meeting listener did not start.".into()),
            },
            listener_probe_busy: true,
            ..Default::default()
        };
        updates.listener_probed(Some(updates::ListenerStatus {
            ready: true,
            preparing: false,
            error: None,
        }));
        assert!(updates.listener.ready);
        assert!(updates.listener.error.is_none());
        assert!(!updates.listener_probe_busy);
        updates.listener_probed(Some(updates::ListenerStatus {
            ready: false,
            preparing: false,
            error: Some("The meeting listener is not running. Try again.".into()),
        }));
        assert!(!updates.listener.ready);
        assert!(updates.listener.error.is_some());
    }
    #[test]
    fn stale_probe_results_do_not_override_retry_or_apply() {
        for applying in [false, true] {
            let mut updates = Updates {
                listener_busy: !applying,
                applying,
                listener: updates::ListenerStatus {
                    ready: false,
                    preparing: false,
                    error: Some("retry in progress".into()),
                },
                ..Default::default()
            };
            updates.listener_probed(Some(updates::ListenerStatus {
                ready: true,
                preparing: false,
                error: None,
            }));
            assert!(!updates.listener.ready);
            assert_eq!(updates.listener.error.as_deref(), Some("retry in progress"));
        }
    }
    #[test]
    fn ready_update_with_listener_catch_up_activity_never_blocks_new_meeting() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = true;
        state.updates.status.phase = Phase::Ready;
        state.updates.listener = updates::ListenerStatus {
            ready: true,
            preparing: false,
            error: None,
        };
        state.updates.applying = true;
        assert_eq!(listener_start_blocked(&state), None);

        state.updates.listener.ready = false;
        assert_ne!(
            listener_start_blocked(&state),
            Some("Wait for Sidenote to finish installing the update.")
        );
        while state.events_rx.try_recv().is_ok() {}
    }
    #[test]
    fn real_apply_blocks_new_meeting() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = true;
        state.updates.status.phase = Phase::Preparing;
        state.updates.listener = updates::ListenerStatus {
            ready: true,
            preparing: false,
            error: None,
        };
        state.updates.applying = true;
        assert_eq!(
            listener_start_blocked(&state),
            Some("Wait for Sidenote to finish installing the update.")
        );
        while state.events_rx.try_recv().is_ok() {}
    }
    #[test]
    fn applying_clears_when_the_update_fails() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.status = Status {
            phase: Phase::Preparing,
            version: "0.2.0".into(),
            ..Default::default()
        };
        state.updates.applying = true;
        state.update_finished(Err(InstallFailure::Startup("Apply failed".into())));
        assert!(!state.updates.applying);
        assert_eq!(state.updates.status.phase, Phase::Ready);
        while state.events_rx.try_recv().is_ok() {}
    }
    #[test]
    fn applying_clears_when_the_update_is_abandoned() {
        let mut rt = notice_window();
        let attempt = rt.state.start_pending_update(|publish| {
            publish(Phase::Preparing);
            panic!("abandoned update");
        });
        assert!(attempt.join().is_err());
        while let Ok(event) = rt.state.events_rx.try_recv() {
            rt.state.apply_event(event);
        }
        assert!(!rt.state.updates.applying);
    }
    #[test]
    fn install_waits_for_the_startup_update_worker() {
        let mut rt = notice_window();
        rt.state.updates.status.phase = Phase::Ready;
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let startup = rt.state.start_pending_update(move |_| {
            let _ = wait.recv();
            Ok(())
        });
        assert!(!rt.state.updates.applying);
        assert_ne!(
            listener_start_blocked(&rt.state),
            Some("Wait for Sidenote to finish installing the update.")
        );
        assert_eq!(
            rt.state.install_blocker(),
            Some("Sidenote is getting the update ready to install.")
        );
        assert!(rt.state.install_update_with(|_| Ok(())).is_none());
        let _ = release.send(());
        startup.join().unwrap();
        while let Ok(event) = rt.state.events_rx.try_recv() {
            rt.state.apply_event(event);
        }
        assert!(!rt.state.updates.startup_update);
        assert_ne!(
            rt.state.install_blocker(),
            Some("Sidenote is getting the update ready to install.")
        );
    }
    #[test]
    fn install_action_waits_for_a_verified_download() {
        use sidenote::hex_engine::{HexError, sample_status};

        crate::test_paths::isolate();
        // Missing Hex opens setup and queues a summary load on Windows startup.
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        state.hex.parts_restore_checked = true;
        state.hex_apply(hex::Msg::ObservedStatus(sample_status(|| {
            Err(HexError::HexNotRunning)
        })));
        hex::SKIP_INSTALL_DETECT.set(detect);
        assert!(
            state.live.is_none(),
            "no meeting was restored into the update fixture"
        );
        state.updates.status.phase = Phase::Available;
        let mut rt = rune::Runtime::new(
            state,
            |s, _| actions(s, super::super::theme::palette(false), false),
            (390.0, 180.0),
            rune::Env::default(),
        );
        for phase in [Phase::Available, Phase::Downloading, Phase::Ready] {
            let ready = phase == Phase::Ready;
            rt.update(|s, _| s.updates.status.phase = phase);
            rt.frame(0.0);
            assert_eq!(rt.find("update-install").is_some(), ready);
            assert!(rt.find("update-later").is_some());
        }
        assert!(rt.elements().iter().any(|e| {
            e.key.as_deref() == Some("update-install")
                && e.label.as_deref() == Some("Install update and restart Sidenote")
        }));
    }

    #[test]
    fn install_now_shows_the_restart_notice() {
        let mut rt = notice_window();
        rt.state.updates.status.phase = Phase::Ready;
        rt.state
            .install_update_with(simulated_handoff)
            .unwrap()
            .join()
            .unwrap();
        assert_restart_notice(&mut rt);
    }

    #[test]
    fn idle_startup_apply_shows_the_restart_notice() {
        let mut rt = notice_window();
        rt.state.updates.dismissed = true;
        rt.state
            .start_pending_update(simulated_handoff)
            .join()
            .unwrap();
        assert_restart_notice(&mut rt);
    }

    #[test]
    fn failed_apply_relaunch_does_not_show_update_confirmation() {
        let root = tempfile::tempdir().unwrap();
        write_confirmation_target(root.path(), "2.0.0");
        let mut old_window = launch_after_update(root.path(), "1.9.0");
        assert_update_confirmation(&mut old_window, None);
    }

    #[test]
    fn update_confirmation_survives_a_crash_before_the_first_frame() {
        let root = tempfile::tempdir().unwrap();
        write_confirmation_target(root.path(), "2.0.0");
        drop(launch_after_update(root.path(), "2.0.0"));

        let mut next = launch_after_update(root.path(), "2.0.0");
        assert_update_confirmation(&mut next, Some("Updated to 2.0.0"));
        assert!(acknowledge_drawn_confirmation(&next));
        assert_update_confirmation(&mut launch_after_update(root.path(), "2.0.0"), None);

        write_confirmation_target(root.path(), "2.0.1");
        assert_update_confirmation(
            &mut launch_after_update(root.path(), "2.0.1"),
            Some("Updated to 2.0.1"),
        );
    }

    #[test]
    fn failed_seen_marker_write_is_retried_through_dismiss() {
        let root = tempfile::tempdir().unwrap();
        write_confirmation_target(root.path(), "2.0.0");
        std::fs::write(root.path().join("local"), b"").unwrap();
        let mut window = launch_after_update(root.path(), "2.0.0");
        assert_update_confirmation(&mut window, Some("Updated to 2.0.0"));
        assert!(!acknowledge_drawn_confirmation(&window));

        std::fs::remove_file(root.path().join("local")).unwrap();
        window.update(|s, _| s.dismiss_update_confirmation());
        // The dismissed notice fades out, so check the state rather than the next frame.
        assert_eq!(window.state.updates.updated_version, None);
        assert_update_confirmation(&mut launch_after_update(root.path(), "2.0.0"), None);
    }

    #[test]
    fn missing_confirmation_target_shows_no_notice() {
        let root = tempfile::tempdir().unwrap();
        assert_update_confirmation(&mut launch_after_update(root.path(), "2.0.0"), None);
    }

    fn write_confirmation_target(root: &std::path::Path, version: &str) {
        std::fs::write(
            root.join(updates::CONFIRMATION_TARGET),
            serde_json::to_vec(version).unwrap(),
        )
        .unwrap();
    }

    fn launch_after_update(root: &std::path::Path, version: &str) -> rune::Runtime<State> {
        let mut rt = notice_window();
        rt.update(|s, _| {
            s.store.root = root.into();
            s.listener_finished(Err("Synthetic listener recovery error".into()));
            s.confirm_update(root, version);
        });
        rt
    }

    fn assert_update_confirmation(rt: &mut rune::Runtime<State>, expected: Option<&str>) {
        rt.frame(0.0);
        let elements = rt.elements();
        let notice = elements.iter().find_map(|e| {
            e.text
                .as_deref()
                .filter(|text| text.starts_with("Updated to "))
        });
        assert_eq!(notice, expected);
        #[cfg(windows)]
        assert_eq!(
            listener_problem(&rt.state),
            Some("Synthetic listener recovery error")
        );
    }

    fn notice_window() -> rune::Runtime<State> {
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let state = State::new();
        hex::SKIP_INSTALL_DETECT.set(detect);
        rune::Runtime::new(
            state,
            super::super::view,
            super::super::DEFAULT_SIZE,
            rune::Env::default(),
        )
    }

    fn simulated_handoff(publish: &dyn Fn(Phase)) -> Result<(), String> {
        publish(Phase::Preparing);
        publish(Phase::StoppingListener);
        publish(Phase::Restarting);
        Ok(())
    }

    fn assert_restart_notice(rt: &mut rune::Runtime<State>) {
        rt.update(|s, _| {
            // A successful handoff exits the old process before it can send UpdateFinished.
            while let Ok(event) = s.events_rx.try_recv() {
                if matches!(event, Event::UpdateFinished(_)) {
                    break;
                }
                s.apply_event(event);
            }
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Restarting to install the update…"))
        );
    }

    #[test]
    fn feed_checks_never_clear_a_listener_failure() {
        let mut updates = Updates {
            listener: updates::ListenerStatus {
                ready: false,
                preparing: false,
                error: Some("mismatched task".into()),
            },
            ..Default::default()
        };
        for phase in [
            Phase::Checking,
            Phase::Downloading,
            Phase::Idle,
            Phase::Ready,
            Phase::Error,
        ] {
            updates.feed_status(Status {
                phase,
                ..Default::default()
            });
            assert!(!updates.listener.ready);
            assert_eq!(updates.listener.error.as_deref(), Some("mismatched task"));
        }
    }
    #[test]
    fn lost_channel_finishes_check_but_a_previous_channels_reply_is_ignored() {
        crate::test_paths::isolate();
        let mut state = State::new();
        let fallback = Channel::DEFAULT_UPDATE;
        let choice = if fallback == Channel::Dev {
            Channel::Stable
        } else {
            Channel::Dev
        };
        state.updates.channel = choice;
        state.updates.status.phase = Phase::Checking;
        let reply = || Status {
            channel: Some(channel_label(fallback).to_ascii_lowercase()),
            phase: Phase::Idle,
            ..Status::default()
        };

        state.update_status_with_channel(reply(), || choice);
        assert_eq!(state.updates.channel, choice);
        assert_eq!(state.updates.status.phase, Phase::Checking);

        state.update_status_with_channel(reply(), || fallback);
        assert_eq!(state.updates.channel, fallback);
        assert_eq!(state.updates.status.phase, Phase::Idle);
        assert!(!busy(&state.updates.status));
    }

    #[test]
    fn channel_row_names_the_local_feed_override() {
        let folder = std::path::Path::new("E:/Sidenote updates");
        let title = channel_row_title(Some(folder), Channel::Dev);
        assert!(
            title.starts_with("Updates come from a local folder:"),
            "{title}"
        );
        assert!(title.contains("E:/Sidenote updates"), "{title}");
        assert_eq!(
            channel_row_title(None, Channel::Dev),
            "Get updates from · Dev"
        );
    }

    #[test]
    fn update_finished_surfaces_apply_errors_while_preserving_startup_listener_errors() {
        crate::test_paths::isolate();
        let mut rt = notice_window();
        rt.state
            .listener_finished(Err("Synthetic listener error".into()));
        rt.state.updates.status = Status {
            phase: Phase::Idle,
            ..Default::default()
        };
        rt.state.update_finished(Err(InstallFailure::Startup(
            "Synthetic listener error".into(),
        )));
        assert_eq!(rt.state.updates.status.phase, Phase::Idle);
        assert_eq!(rt.state.updates.status.error, None);

        for phase in [Phase::Preparing, Phase::StoppingListener] {
            rt.state.updates.status = Status {
                phase,
                version: "0.2.0".into(),
                ..Default::default()
            };
            rt.state
                .update_finished(Err(InstallFailure::Startup("Apply failed".into())));
            assert_eq!(rt.state.updates.status.phase, Phase::Ready);
            assert_eq!(
                rt.state.updates.status.error.as_deref(),
                Some("Apply failed")
            );
        }
    }
    #[test]
    fn heal_first_not_ready_arms_ten_seconds_not_immediately() {
        let t0 = std::time::Instant::now();
        let mut updates = Updates {
            status: Status {
                phase: Phase::Idle,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!updates.heal_armed());
        updates.heal_arm(t0);
        assert_eq!(updates.listener_heal_attempts, 0);
        let due = updates
            .listener_heal_due
            .expect("first probe arms a deadline");
        assert_eq!(due, t0 + std::time::Duration::from_secs(10));
        // No tight loop: the deadline is not due immediately.
        assert!(!updates.heal_consume_due(t0));
        assert!(!updates.heal_consume_due(t0 + std::time::Duration::from_secs(9)));
        assert_eq!(updates.listener_heal_attempts, 0);
        assert!(updates.heal_consume_due(due));
        assert_eq!(updates.listener_heal_attempts, 1);
    }

    #[test]
    fn listener_down_copy_reflects_platform_support() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = true;
        state.updates.status.phase = Phase::Idle;
        state.updates.listener = updates::ListenerStatus {
            ready: false,
            preparing: false,
            error: Some("Synthetic listener down".into()),
        };
        let linux =
            listener_start_blocked_for_platform(&state, true).expect("listener blocks start");
        assert_eq!(linux, LISTENER_UNSUPPORTED_LINUX);
        assert!(!linux.contains("Restart"), "{linux}");
        assert_eq!(
            listener_start_blocked_for_platform(&state, false),
            Some(LISTENER_DOWN),
            "a transient listener failure keeps the restart guidance"
        );
        let current_platform = if cfg!(target_os = "linux") {
            LISTENER_UNSUPPORTED_LINUX
        } else {
            LISTENER_DOWN
        };
        assert_eq!(listener_start_blocked(&state), Some(current_platform));
        state.updates.arm_listener_heal_for_tests();
        assert_eq!(
            listener_start_blocked_for_platform(&state, true),
            Some(LISTENER_UNSUPPORTED_LINUX),
            "platform support takes precedence over a futile retry"
        );
        assert_eq!(
            listener_start_blocked_for_platform(&state, false),
            Some(LISTENER_HEAL_STARTING)
        );
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn listener_failure_arms_the_heal_before_the_next_probe() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        state.listener_finished(Err("Synthetic listener down".into()));
        assert_eq!(
            state.updates.listener.error.as_deref(),
            Some("Synthetic listener down")
        );
        assert!(state.updates.listener_heal_unfinished());
        assert!(state.updates.heal_armed());
        state.updates.scene = true;
        assert_eq!(
            listener_start_blocked_for_platform(&state, false),
            Some(LISTENER_HEAL_STARTING)
        );
        state.updates.spend_listener_heal_for_tests(false);
        assert!(state.updates.heal_exhausted());
        assert_eq!(
            listener_start_blocked_for_platform(&state, false),
            Some(LISTENER_DOWN)
        );
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn heal_backoff_sequence_stops_after_four_attempts() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        state.listener_finished(Err("Synthetic listener down".into()));
        let mut due = state
            .updates
            .listener_heal_due
            .expect("a failure arms the first deadline");
        let mut fired = 0u8;
        for wait in [30u64, 60, 120] {
            assert!(state.heal_fire_if_due(due), "attempt {}", fired + 1);
            fired += 1;
            assert_eq!(state.updates.listener_heal_attempts, fired);
            state.listener_finished(Err("Synthetic listener down".into()));
            let next = state
                .updates
                .listener_heal_due
                .expect("the next deadline stays armed");
            assert_eq!(
                next.duration_since(due),
                std::time::Duration::from_secs(wait)
            );
            due = next;
        }
        assert!(state.heal_fire_if_due(due), "attempt 4");
        fired += 1;
        assert_eq!(fired, LISTENER_HEAL_MAX_ATTEMPTS);
        assert!(state.updates.heal_exhausted());
        assert!(state.updates.listener_heal_due.is_none());
        state.listener_finished(Err("Synthetic listener down".into()));
        assert!(
            state.updates.listener_heal_due.is_none(),
            "an exhausted episode is not re-armed"
        );
        // A fifth deadline never arms and never fires.
        state
            .updates
            .heal_arm(due + std::time::Duration::from_secs(120));
        assert!(!state.heal_fire_if_due(due + std::time::Duration::from_secs(3600)));
        assert_eq!(
            state.updates.listener_heal_attempts,
            LISTENER_HEAL_MAX_ATTEMPTS
        );
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn heal_ready_probe_and_ok_finish_reset_the_episode() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        let down = || updates::ListenerStatus {
            ready: false,
            preparing: false,
            error: Some("Synthetic listener down".into()),
        };
        let up = || updates::ListenerStatus {
            ready: true,
            preparing: false,
            error: None,
        };
        state.listener_probed(Some(down()), None);
        assert!(state.updates.heal_armed());
        assert_eq!(state.updates.listener_heal_attempts, 0);
        state.listener_probed(Some(up()), None);
        assert!(!state.updates.heal_armed());
        assert!(!state.updates.heal_exhausted());
        state.listener_probed(Some(down()), None);
        let due = state.updates.listener_heal_due.expect("re-armed");
        assert!(state.heal_fire_if_due(due));
        assert_eq!(state.updates.listener_heal_attempts, 1);
        state.listener_finished(Ok(()));
        assert!(!state.updates.heal_armed());
        assert_eq!(state.updates.listener_heal_attempts, 0);
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn heal_never_fires_while_applying_or_updater_phases_active() {
        let idle = Phase::Idle;
        assert!(!listener_heal_eligible(
            true, false, false, &idle, false, false
        ));
        assert!(!listener_heal_eligible(
            false, true, false, &idle, false, false
        ));
        assert!(!listener_heal_eligible(
            false, false, true, &idle, false, false
        ));
        assert!(!listener_heal_eligible(
            false, false, false, &idle, true, false
        ));
        assert!(!listener_heal_eligible(
            false, false, false, &idle, false, true
        ));
        for phase in [Phase::Preparing, Phase::StoppingListener] {
            assert!(!listener_heal_eligible(
                false, false, false, &phase, false, false
            ));
        }
        assert!(listener_heal_eligible(
            false, false, false, &idle, false, false
        ));

        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        let down = || updates::ListenerStatus {
            ready: false,
            preparing: false,
            error: Some("Synthetic listener down".into()),
        };
        // Probes while applying or in an updater phase do not arm.
        state.updates.applying = true;
        state.listener_probed(Some(down()), None);
        assert!(!state.updates.heal_armed());
        state.updates.applying = false;
        state.updates.status.phase = Phase::Preparing;
        state.listener_probed(Some(down()), None);
        assert!(!state.updates.heal_armed());
        state.updates.status.phase = Phase::StoppingListener;
        state.listener_probed(Some(down()), None);
        assert!(!state.updates.heal_armed());
        // Preparing probes do not arm either.
        state.updates.status.phase = Phase::Idle;
        let prepping = || updates::ListenerStatus {
            ready: false,
            preparing: true,
            error: None,
        };
        state.listener_probed(Some(prepping()), None);
        assert!(!state.updates.heal_armed());
        // An armed deadline does not fire while guards are active.
        state.listener_probed(Some(down()), None);
        let due = state.updates.listener_heal_due.expect("armed");
        state.updates.applying = true;
        assert!(!state.heal_fire_if_due(due + std::time::Duration::from_secs(1)));
        assert_eq!(state.updates.listener_heal_attempts, 0);
        state.updates.applying = false;
        state.updates.status.phase = Phase::Preparing;
        assert!(!state.heal_fire_if_due(due + std::time::Duration::from_secs(1)));
        assert_eq!(state.updates.listener_heal_attempts, 0);
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn heal_try_again_after_exhaustion_restarts_the_episode() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        let down = || updates::ListenerStatus {
            ready: false,
            preparing: false,
            error: Some("Synthetic listener down".into()),
        };
        state.listener_probed(Some(down()), None);
        let mut due = state.updates.listener_heal_due.expect("armed");
        for _ in 0..LISTENER_HEAL_MAX_ATTEMPTS {
            assert!(state.heal_fire_if_due(due));
            state.listener_finished(Err("Synthetic listener down".into()));
            due = state
                .updates
                .listener_heal_due
                .unwrap_or(due + std::time::Duration::from_secs(120));
        }
        assert!(state.updates.heal_exhausted());
        assert!(listener_retry_visible(&state, true));
        // Manual "Try again" keeps its key and starts a fresh episode.
        let worker = state.retry_listener().expect("manual retry");
        worker.join().expect("manual retry thread");
        assert!(!state.updates.heal_exhausted());
        assert!(!state.updates.heal_armed());
        state.listener_finished(Err("Synthetic listener down".into()));
        state.listener_probed(Some(down()), None);
        assert!(state.updates.heal_armed());
        assert_eq!(state.updates.listener_heal_attempts, 0);
        assert!(state.updates.listener_heal_due.is_some());
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn hidden_window_listener_tick_still_schedules_wake_and_arms_heal() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        let down = || updates::ListenerStatus {
            ready: false,
            preparing: false,
            error: Some("Synthetic listener down".into()),
        };
        state.listener_probed(Some(down()), None);
        assert!(state.updates.heal_armed(), "a down probe arms the heal");
        state.updates.listener_heal_due = Some(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .expect("one second ago"),
        );
        LISTENER_INSTALLED_FOR_TESTS.set(Some(true));
        hex::TEST_WINDOW_SHOWN.set(Some(false));
        let mut tx = rune::Tx::default();
        state.listener_tick(&mut tx);
        LISTENER_INSTALLED_FOR_TESTS.set(None);
        hex::TEST_WINDOW_SHOWN.set(None);

        let mut expected = rune::Tx::default();
        expected.wake_after(std::time::Duration::from_secs(5));
        assert_eq!(
            format!("{tx:?}"),
            format!("{expected:?}"),
            "a hidden window keeps the 5 s listener cadence"
        );
        assert!(
            state.updates.listener_probe_busy,
            "a hidden window launches a listener probe"
        );
        assert_eq!(
            state.updates.listener_heal_attempts, 1,
            "a hidden window fires the due heal when the listener is down"
        );
        assert!(
            state.updates.heal_armed() && state.updates.listener_heal_due.is_some(),
            "the heal re-arms its next backoff"
        );
        while state.events_rx.try_recv().is_ok() {}
    }

    #[test]
    fn heal_in_progress_and_exhausted_copy() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.updates.scene = false;
        state.updates.status.phase = Phase::Idle;
        let reason = "Sidenote could not prepare its meeting listener.";
        // While attempts remain, the notice reads as starting and hides retry.
        state.updates.listener_heal_due =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
        assert!(state.updates.heal_armed());
        assert!(!state.updates.heal_exhausted());
        assert_eq!(
            listener_notice_reason(&state, reason, true),
            LISTENER_HEAL_STARTING
        );
        assert!(!listener_retry_visible(&state, true));
        // Non-listener blocks keep their own copy.
        assert_eq!(listener_notice_reason(&state, reason, false), reason);
        assert!(!listener_retry_visible(&state, false));
        // After exhaustion the existing reason returns with "Try again".
        state.updates.listener_heal_attempts = LISTENER_HEAL_MAX_ATTEMPTS;
        state.updates.listener_heal_due = None;
        assert!(state.updates.heal_exhausted());
        assert!(!state.updates.heal_armed());
        assert_eq!(listener_notice_reason(&state, reason, true), reason);
        assert!(listener_retry_visible(&state, true));
        assert_eq!(LISTENER_HEAL_STARTING, "Starting the meeting listener…");
    }
}

#[cfg(all(test, windows))]
pub(super) mod install_tests {
    use super::*;
    use crate::ui::{
        AskRun,
        live::{Live, Phase as LivePhase},
    };
    use sidenote::{
        core::{
            AskProgress,
            notes::{self, JobState},
        },
        hex_engine::HexError,
    };

    pub(in crate::ui) fn ready_card() -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let detect = hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        hex::SKIP_INSTALL_DETECT.set(detect);
        state.updates.status.phase = Phase::Ready;
        rune::Runtime::new(
            state,
            |s, _| section(s, super::super::theme::palette(false)),
            (690.0, 800.0),
            rune::Env::default(),
        )
    }

    pub(in crate::ui) fn assert_install(rt: &mut rune::Runtime<State>, copy: &str) {
        let ready = copy == READY;
        rt.update(|_, _| {});
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some("update-install") && e.focusable == ready)
        );
        assert!(elements.iter().any(|e| e.text.as_deref() == Some(copy)));
        if !ready {
            assert!(!elements.iter().any(|e| e.text.as_deref() == Some(READY)));
            assert!(rt.state.install_update_with(|_| Ok(())).is_none());
        }
    }

    #[test]
    fn persisted_summary_states_yield_to_the_worker_lifetime() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = ready_card();
        let dir = rt.state.store.root.join("local/notes-jobs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100-1.json"), r#"{"state":"queued"}"#).unwrap();
        let record = notes::status_record(&rt.state.store.root, "100-1").unwrap();
        assert_eq!(record.state, JobState::Queued);
        rt.state.ai_notes.jobs.insert("100-1".into(), record);
        assert_install(&mut rt, READY);
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(dir.join("worker.lock"))
            .unwrap();
        let probe = |s: &mut State| {
            s.apply_event(Event::SummaryWorkerProbed(notes::queue::worker_running(
                &s.store.root,
            )));
        };
        probe(&mut rt.state);
        assert_install(&mut rt, "Waiting for the meeting summary to finish.");
        drop(lock);
        probe(&mut rt.state);
        assert_install(&mut rt, READY);
    }

    #[test]
    fn failed_start_and_retained_meeting_page_allow_install_when_safe() {
        let _scoped = crate::test_paths::scoped();
        let mut rt = ready_card();
        rt.state.live = Some(Live::scene(LivePhase::Starting, None));
        assert_install(
            &mut rt,
            "Waiting for the built-in recorder to start recording.",
        );
        let failed = hex::Msg::Done(hex::Action::Start, Err(HexError::HexNotRunning));
        rt.state.hex_apply(failed);
        assert!(rt.state.live.is_none());
        assert_install(&mut rt, READY);

        let root = sidenote::core::state_dir();
        let id = "100-1";
        let mut session = sidenote::core::meeting_parts::Meeting::begin(&root, id, 100).unwrap();
        session.phase = sidenote::core::meeting_parts::Phase::Ended;
        session.requested_parts = 1;
        session.save(&root).unwrap();
        let mut live = Live::scene(LivePhase::Making, None);
        live.session = Some(session);
        rt.state.live = Some(live);
        rt.state.live_notes = rune::TextEdit::new("Draft");
        assert_install(&mut rt, "Save your meeting notes before installing.");
        rt.state.live_notes = rune::TextEdit::default();
        let request = std::sync::Arc::new(());
        rt.state
            .pending_notes_submissions
            .insert(id.into(), (request.clone(), 1));
        rt.state.hex_apply(hex::Msg::NotesRequested {
            id: id.into(),
            request,
            result: Err(HexError::unsupported(
                sidenote::hex_engine::CompatibilityReason::NotesRequestUnavailable,
            )),
        });
        assert_eq!(rt.state.live.as_ref().unwrap().phase, LivePhase::Paused);
        assert_install(&mut rt, READY);
    }

    #[test]
    fn applying_freezes_live_input_and_start_until_failure() {
        use sidenote::hex_engine::{Feature, Support, sample_status};

        let mut s = ready_card().state;
        (s.events_tx, s.events_rx) = std::sync::mpsc::channel();
        let status = hex::notes_stop_tests::status(false);
        let caps = [(Feature::RecordStart, Support::Supported)].into();
        s.hex_apply(hex::Msg::Caps(status.version.clone(), Ok(caps)));
        s.live = Some(Live::scene(LivePhase::Paused, None));
        s.hex_apply(hex::Msg::ObservedStatus(sample_status(|| Ok(status))));
        struct NativeReady;
        impl Drop for NativeReady {
            fn drop(&mut self) {
                sidenote::recorder::set_native_ready_for_tests(None);
            }
        }
        sidenote::recorder::set_native_ready_for_tests(Some(true));
        let _native_ready = NativeReady;
        assert!(hex::start_blocked(&s).is_none());
        s.live_open = true;
        s.live.as_mut().unwrap().generate_after_pause = true;
        let mut rt = rune::Runtime::new(s, crate::ui::view, (1334.0, 900.0), rune::Env::default());
        let attempt = rt.state.install_update_with(|_| Err("Apply failed".into()));
        rt.update(|s, _| {
            s.new_meeting();
            s.meeting_resume();
            assert!(s.live.as_ref().unwrap().generate_after_pause);
            assert!(!s.hex_record_busy());
        });
        let type_notes = |rt: &mut rune::Runtime<State>| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find("live-notes-input").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.key(rune::Key::Text("Draft".into()).into());
            rt.key(rune::Key::Enter.into());
            rt.frame(0.0);
        };
        type_notes(&mut rt);
        assert!(rt.state.live_notes.text.is_empty());
        attempt.unwrap().join().unwrap();
        let event = rt.state.events_rx.try_recv().unwrap();
        assert!(matches!(event, Event::UpdateFinished(Err(_))));
        rt.update(|s, _| s.apply_event(event));
        type_notes(&mut rt);
        assert_eq!(rt.state.live_notes.text, "Draft\n");
    }

    #[test]
    fn an_ask_failure_releases_install() {
        let mut rt = ready_card();
        let id = rt.state.ask_key();
        let mut ask = AskRun::stand_in("Test", &[], 0);
        ask.live = true;
        rt.state.asks.insert(id.clone(), ask);
        assert_install(&mut rt, "Waiting for Ask to finish.");
        let event = AskProgress::Failed {
            message: "Ask could not start".into(),
        };
        rt.state.apply_event(Event::Progress {
            id,
            generation: 0,
            event,
        });
        assert_install(&mut rt, READY);
    }

    #[test]
    fn refused_manual_install_with_not_ready_listener_offers_install_again() {
        let mut rt = ready_card();
        rt.state.updates.status.version = "0.2.0".into();
        rt.state
            .listener_finished(Err("Synthetic listener error".into()));
        assert!(!rt.state.updates.listener.ready);

        let message = "Stop the recording before installing.";
        let attempt = rt.state.install_update_with(move |_| Err(message.into()));
        assert_eq!(rt.state.updates.status.phase, Phase::Preparing);
        attempt.unwrap().join().unwrap();

        let mut finished = false;
        rt.update(|s, _| {
            while let Ok(event) = s.events_rx.try_recv() {
                finished |= matches!(event, Event::UpdateFinished(Err(_)));
                s.apply_event(event);
            }
        });
        assert!(finished);
        assert!(!rt.state.updates.listener.ready);
        assert_eq!(rt.state.updates.status.phase, Phase::Ready);
        assert_eq!(rt.state.updates.status.error.as_deref(), Some(message));
        assert_install(&mut rt, READY);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(message))
        );
    }

    #[test]
    fn install_blocker_refuses_while_native_recorder_captures_and_allows_idle_or_paused() {
        struct FakeNativeRecorder {
            status: std::sync::Mutex<sidenote_recorder::RecorderStatus>,
            paused: std::sync::atomic::AtomicBool,
        }

        impl sidenote_recorder::RecorderBackend for FakeNativeRecorder {
            fn kind(&self) -> sidenote_recorder::BackendKind {
                sidenote_recorder::BackendKind::Native
            }

            fn availability(&self) -> sidenote_recorder::Availability {
                sidenote_recorder::Availability::Ready
            }

            fn start(
                &self,
                _request: &sidenote_recorder::StartRequest,
            ) -> Result<sidenote_recorder::RecordingId, sidenote_recorder::RecorderError>
            {
                Err(sidenote_recorder::RecorderError::NotRecording)
            }

            fn stop(
                &self,
                _id: &sidenote_recorder::RecordingId,
            ) -> Result<sidenote_recorder::StopReport, sidenote_recorder::RecorderError>
            {
                Err(sidenote_recorder::RecorderError::NotRecording)
            }

            fn is_paused(&self, _id: &sidenote_recorder::RecordingId) -> bool {
                self.paused.load(std::sync::atomic::Ordering::Acquire)
            }

            fn status(
                &self,
            ) -> Result<sidenote_recorder::RecorderStatus, sidenote_recorder::RecorderError>
            {
                Ok(self
                    .status
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone())
            }

            fn levels(
                &self,
            ) -> Result<Option<sidenote_recorder::Levels>, sidenote_recorder::RecorderError>
            {
                Ok(None)
            }
        }

        let id = sidenote_recorder::RecordingId::new("100-1").unwrap();
        let fake = std::sync::Arc::new(FakeNativeRecorder {
            status: std::sync::Mutex::new(sidenote_recorder::RecorderStatus::Idle),
            paused: std::sync::atomic::AtomicBool::new(false),
        });
        let _scoped = crate::test_paths::scoped();
        let mut rt = ready_card();
        rt.state.hex.native_recorder = Some(fake.clone());
        assert_ne!(
            rt.state.install_blocker(),
            Some("Stop the recording before installing.")
        );

        *fake.status.lock().unwrap() = sidenote_recorder::RecorderStatus::Recording {
            id: id.clone(),
            started_at_ms: 100,
        };
        assert_eq!(
            rt.state.install_blocker(),
            Some("Stop the recording before installing.")
        );

        fake.paused
            .store(true, std::sync::atomic::Ordering::Release);
        assert_ne!(
            rt.state.install_blocker(),
            Some("Stop the recording before installing.")
        );
        assert_eq!(rt.state.install_blocker(), None);
    }

    mod wait_tests;
}
