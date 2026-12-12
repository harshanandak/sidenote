use super::{EngineState, HexError, Instant, Recording, StartOutcome, Tx};
use std::{cell::Cell, time::Duration};

// 10 s covers the lead's 2.694 s CLI delay and several 1.5 s + 750 ms status polls.
const STALE_LIMIT: Duration = Duration::from_secs(10);
/// How often a paused watcher re-reads `window_shown` on its next tick. The tick that
/// schedules this wake makes no Hex call while the window stays hidden.
const PAUSED_RECHECK: Duration = Duration::from_secs(1);
/// How long after a pause begins the recheck keeps running. A first launch can show the
/// window with no focus and no later frame; after this a hidden (tray) window takes no
/// wakes and resumes on focus or a frame, as before.
const PAUSED_RECHECK_FOR: Duration = Duration::from_secs(30);
pub(super) const UNKNOWN: &str =
    super::RecorderState::NeedsAttention(super::RecorderAction::Fix).label();
pub(super) const SLOW: &str = "The recorder is slow to answer, trying again";
pub(super) const RECOVERY_ATTEMPTS: u32 = 6;
#[cfg(test)]
const RECOVERY_WINDOW: Duration = Duration::from_secs(60);
/// Minimum gap between user-triggered re-probes while Hex is unreachable, so repeated
/// focus or hover events cannot storm the status sample path.
pub(super) const TRIGGER_PROBE_DEBOUNCE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(in crate::ui) struct Connection {
    good: Option<EngineState>,
    good_at: Option<Instant>,
    slow_at: Option<Instant>,
    paused_at: Option<Instant>,
    expiry_shown: bool,
    sampled_at: Option<Instant>,
    phase: &'static str,
    blocked: Cell<Option<&'static str>>,
    action: Option<u64>,
    recovering: bool,
    recovery_attempts: u32,
    recovery_delay: Duration,
    recovery_at: Option<Instant>,
    trigger_probe_at: Option<Instant>,
}

impl Connection {
    /// Ages the last good sample past STALE_LIMIT, as if polling stopped.
    #[cfg(test)]
    pub(in crate::ui) fn expire_for_tests(&mut self) {
        let old = Instant::now() - STALE_LIMIT - Duration::from_secs(1);
        self.good_at = Some(old);
        self.sampled_at = Some(old);
    }

    /// Counts finished recoveries to the cap, as if recovery had already run that long.
    #[cfg(test)]
    pub(in crate::ui) fn exhaust_recovery_for_tests(&mut self) {
        self.recovery_attempts = RECOVERY_ATTEMPTS;
    }

    /// Pushes the pause back, as if the window had stayed hidden that long.
    #[cfg(all(test, windows))]
    pub(in crate::ui) fn hide_for_tests(&mut self, hidden: Duration) {
        if let Some(at) = self.paused_at {
            self.paused_at = Some(at - hidden);
        }
    }

    /// A paused watcher sends no samples, so the last answer must not age out from under it.
    /// The pause freezes the ages (see `clock`), and clearing it moves the clock on by the
    /// pause, so the resume adds no time to them: the age after resume equals the age at
    /// pause. An answer already past `STALE_LIMIT` when the pause began therefore stays
    /// expired after the resume; `expired` reports it only once unpaused.
    pub(super) fn set_paused(&mut self, paused: bool, now: Instant) {
        if paused {
            if self.paused_at.is_none() {
                self.paused_at = Some(now);
            }
            return;
        }
        let Some(from) = self.paused_at.take() else {
            return;
        };
        let frozen = now.saturating_duration_since(from);
        for at in [&mut self.good_at, &mut self.slow_at, &mut self.sampled_at]
            .into_iter()
            .flatten()
        {
            *at = (*at + frozen).min(now);
        }
    }

    pub(crate) fn begin_action(&mut self) -> bool {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self::log_action(sequence, "entry");
        if self.action.is_some() {
            Self::log_action(sequence, "completed");
            return false;
        }
        self.action = Some(sequence);
        true
    }
    pub(super) fn log_action(sequence: u64, stage: &'static str) {
        sidenote::listener::log_process(&format!(
            "hex new_meeting action seq={sequence} stage={stage}"
        ));
    }
    pub(crate) fn action_stage(&self, stage: &'static str) {
        if let Some(sequence) = self.action {
            Self::log_action(sequence, stage);
        }
    }
    pub(crate) fn finish_action(&mut self) {
        self.action_stage("completed");
        self.action = None;
    }

    pub(super) fn take_action(&mut self) -> Option<u64> {
        self.action.take()
    }

    pub(super) fn finish_start(
        sequence: Option<u64>,
        outcome: &StartOutcome,
        status: Option<&EngineState>,
    ) {
        let Some(sequence) = sequence else {
            return;
        };
        let protocol = outcome
            .reported_protocol()
            .or_else(|| status.map(|status| status.protocol))
            .map_or_else(|| "unknown".into(), |protocol| protocol.to_string());
        let version = status
            .map(|status| status.version.as_str())
            .filter(|version| version.len() <= 80 && semver::Version::parse(version).is_ok())
            .unwrap_or("unknown");
        sidenote::listener::log_process(&format!(
            "hex new_meeting action seq={sequence} stage={} protocol={protocol} app_version={version}",
            outcome.stage()
        ));
    }

    /// The instant the ages count up to: the pause while the watcher is quiet, so an answer
    /// cannot age while no sample is due.
    fn clock(&self) -> Instant {
        self.paused_at.unwrap_or_else(Instant::now)
    }

    /// Age since `at`, counted to the clock or the last sample, whichever is later. A sample
    /// that lands while paused counts only up to the pause, so it cannot age the frozen clock.
    fn age_since(&self, at: Instant) -> Duration {
        let sampled = self.sampled_at.unwrap_or(at);
        let sampled = self.paused_at.map_or(sampled, |paused| sampled.min(paused));
        self.clock()
            .saturating_duration_since(at)
            .max(sampled.saturating_duration_since(at))
    }

    fn age(&self) -> Duration {
        self.good_at.map_or(Duration::ZERO, |at| self.age_since(at))
    }

    fn limit_age(&self) -> Option<Duration> {
        self.good_at.or(self.slow_at).map(|at| self.age_since(at))
    }
    pub(super) fn expired(&self) -> bool {
        self.paused_at.is_none() && self.limit_age().is_some_and(|age| age > STALE_LIMIT)
    }
    /// Hex answered that it is not running. Unlike a slow or stale answer, this
    /// is definitive: only a relaunch can bring the recorder back.
    pub(in crate::ui) fn stopped(&self) -> bool {
        self.phase == "not_running"
    }
    /// When the last debounced user-triggered probe was requested, if any.
    #[cfg(test)]
    pub(in crate::ui) fn trigger_probe_at(&self) -> Option<Instant> {
        self.trigger_probe_at
    }
    /// Admits one immediate re-probe while unreachable, at most one per debounce window.
    /// The caller supplies `now` so tests inject time; the regular retry cadence is untouched.
    pub(super) fn request_trigger_probe(&mut self, now: Instant, unreachable: bool) -> bool {
        if !unreachable {
            return false;
        }
        if self
            .trigger_probe_at
            .is_some_and(|at| now.saturating_duration_since(at) < TRIGGER_PROBE_DEBOUNCE)
        {
            return false;
        }
        self.trigger_probe_at = Some(now);
        true
    }
    pub(super) fn begin_recovery(&mut self, now: Instant, tx: &mut Tx) -> bool {
        if self.recovering {
            return false;
        }
        if let Some(at) = self.recovery_at.filter(|&at| at > now) {
            tx.wake_after(at - now);
            return false;
        }
        self.recovering = true;
        true
    }

    /// Recovery never stops itself: past the cap or the window it keeps retrying and only the
    /// label changes. The window is the paused-aware age, so a hide and show cannot restart it.
    #[cfg(test)]
    pub(super) fn recovery_exhausted(&self) -> bool {
        self.recovery_attempts >= RECOVERY_ATTEMPTS
            || (self.expired()
                && self
                    .limit_age()
                    .is_some_and(|age| age > STALE_LIMIT + RECOVERY_WINDOW))
    }

    pub(super) fn finish_recovery(&mut self, now: Instant) -> Duration {
        self.recovering = false;
        self.recovery_attempts = self.recovery_attempts.saturating_add(1);
        if self.recovery_attempts == RECOVERY_ATTEMPTS {
            sidenote::listener::log(&format!(
                "hex connection recovery exhausted attempts={RECOVERY_ATTEMPTS}"
            ));
        }
        self.recovery_delay =
            (self.recovery_delay * 2).clamp(Duration::from_secs(1), Duration::from_secs(16));
        self.recovery_at = Some(now + self.recovery_delay);
        self.recovery_delay
    }

    pub(super) fn reset_recovery_backoff(&mut self) {
        self.recovery_at = None;
        self.recovery_delay = Duration::ZERO;
        self.recovery_attempts = 0;
    }

    /// Reports an expiry flip and schedules the next look at it. While paused the clock is
    /// frozen, so there is no expiry deadline to wake for; instead schedule a cheap recheck.
    /// The recheck tick re-reads `window_shown` (in `hex_connection_tick`) before calling
    /// this and resumes the watcher if the window is shown, so a window first shown without
    /// focus or a later frame still resumes within `PAUSED_RECHECK`, for the first
    /// `PAUSED_RECHECK_FOR` of the pause. While the window stays hidden the recheck makes no
    /// Hex call.
    pub(super) fn tick(&mut self, tx: &mut Tx, now: Instant) -> bool {
        let expired = self.expired();
        if let Some(paused) = self.paused_at {
            if let Some(wait) = recheck_wait(now.saturating_duration_since(paused)) {
                tx.wake_after(wait);
            }
        } else if !expired && let Some(age) = self.limit_age() {
            tx.wake_after(STALE_LIMIT.saturating_sub(age) + Duration::from_millis(1));
        }
        let changed = self.expiry_shown != expired;
        self.expiry_shown = expired;
        changed
    }
    pub(super) fn state(&self) -> Option<&EngineState> {
        (self.phase == "stale" && self.age() <= STALE_LIMIT)
            .then_some(self.good.as_ref())
            .flatten()
    }

    // An expired observation cannot confirm availability, but must leave Stop accessible.
    pub(super) fn recording(&self) -> Option<&Recording> {
        self.good
            .as_ref()
            .and_then(|state| state.recording.as_ref())
    }

    pub(super) fn slow(&self, status: &Option<Result<EngineState, HexError>>) -> bool {
        matches!(
            status,
            Some(Err(HexError::Timeout | HexError::Failed { .. }))
        )
    }

    pub(super) fn message(&self) -> String {
        if self.expired() {
            return UNKNOWN.into();
        }
        match self.good_at {
            Some(_) => format!("{SLOW} (last answer {} s ago)", self.age().as_secs()),
            None => SLOW.into(),
        }
    }

    pub(super) fn apply(
        &mut self,
        previous: &Option<Result<EngineState, HexError>>,
        result: &Result<EngineState, HexError>,
        now: Instant,
    ) {
        let interval = self
            .sampled_at
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        self.sampled_at = Some(now);
        if matches!(result, Err(HexError::Timeout | HexError::Failed { .. })) {
            self.slow_at.get_or_insert(now);
        }
        let (phase, reason) = match result {
            Ok(_) => ("ok", "answer"),
            Err(HexError::HexNotRunning) => ("not_running", "not_running"),
            Err(HexError::Unsupported(_)) => ("unavailable", "unsupported"),
            Err(error) => {
                if let Some(Ok(state)) = previous {
                    self.good = Some(state.clone());
                }
                (
                    if self.good_at.is_some() && self.age() > STALE_LIMIT {
                        "expired"
                    } else {
                        "stale"
                    },
                    if matches!(error, HexError::Timeout) {
                        "timeout"
                    } else {
                        "transport"
                    },
                )
            }
        };
        if phase != self.phase {
            let compatibility = match result {
                Err(HexError::Unsupported(detail)) => {
                    format!(" compatibility={}", serde_json::json!(detail))
                }
                _ => String::new(),
            };
            sidenote::listener::log(&format!(
                "hex connection {} -> {phase} reason={reason} last_ok_age_ms={} sample_interval_ms={}{compatibility}",
                self.phase,
                self.age().as_millis(),
                interval.as_millis()
            ));
        }
        self.phase = phase;
        match result {
            Ok(_) => {
                self.recovery_attempts = 0;
                self.good = None;
                self.good_at = Some(now);
                self.slow_at = None;
            }
            Err(HexError::HexNotRunning | HexError::Unsupported(_)) => {
                self.good = None;
                self.good_at = None;
                self.slow_at = None;
            }
            Err(_) => {}
        }
    }

    pub(super) fn log_blocked(&self, reason: Option<&'static str>) {
        if self.blocked.replace(reason) != reason
            && let Some(reason) = reason
        {
            sidenote::listener::log_process(&format!(
                "hex new_meeting availability reason={reason} last_ok_age_ms={}",
                self.age().as_millis()
            ));
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stop_tests;

/// The wait to the next window recheck, on a grid anchored at the pause, so ticks woken by
/// anything else ask for the same deadline instead of starting another 1 s chain. None once
/// the pause has lasted `PAUSED_RECHECK_FOR`.
fn recheck_wait(paused_for: Duration) -> Option<Duration> {
    let step = PAUSED_RECHECK.as_millis();
    let next = u64::try_from((paused_for.as_millis() / step + 1) * step).ok()?;
    let next = Duration::from_millis(next);
    (next <= PAUSED_RECHECK_FOR).then(|| next - paused_for)
}
