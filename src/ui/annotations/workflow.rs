use super::*;
use crate::ui::widgets::ButtonDisabled;
use serde_json::{Value, json};
use sidenote::hex_engine::{AnnotationStage, AnnotationState, AnnotationStatus, HexError};
use sidenote::platform::CommandExt;
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(windows)]
pub(super) fn hex_program() -> Result<PathBuf, String> {
    let status = HexEngine::new()
        .status()
        .map_err(|_| "Hex is not answering. Open Hex to record an annotation.")?;
    if status.version.is_empty()
        || !status
            .version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
    {
        return Err("Hex did not report a supported version.".into());
    }
    let exe = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("hex/versions")
        .join(status.version)
        .join("hex.exe");
    exe.is_file()
        .then_some(exe)
        .ok_or_else(|| "The Hex Annotate command is unavailable. Update Hex and try again.".into())
}
#[cfg(not(windows))]
pub(super) fn hex_program() -> Result<PathBuf, String> {
    Err("Hex annotation recording is unavailable on Linux.".into())
}
pub(in crate::ui) fn new_button(s: &State, p: Palette, narrow: bool) -> El {
    use crate::ui::widgets::{ButtonRole, button, icon_button};
    let b = if narrow {
        icon_button(
            &crate::ui::icons::ANNOTATIONS,
            "New annotation",
            "new-annotation",
            ButtonRole::Primary,
            p,
        )
        .size(28.0, 28.0)
        .px(6.0)
    } else {
        button("New annotation", "new-annotation", ButtonRole::Primary, p)
    };
    if s.can_start_annotation() {
        b.help("Record your screen while you draw and talk in Hex")
            .on_press(|s: &mut State| s.start_annotation())
    } else {
        let reason = if s.mark_screen().is_some() {
            "Hex is already recording or saving the screen."
        } else {
            "Hex is not answering or Annotate is unavailable. Open Hex and refresh Annotations."
        };
        b.help(reason).button_disabled(true)
    }
}
const CAPTURE_POLL: Duration = Duration::from_secs(1);
/// Hex sets no limit on writing a capture, so Sidenote stops asking after this long.
const FINISHING_LIMIT: Duration = Duration::from_secs(10 * 60);
const FAILED_REPLIES: u8 = 3;
const SAVE_FAILED: &str = "Hex could not save the pictures. Try again.";
const STOP_FAILED: &str = "Hex did not stop the recording. Try again.";

/// What the Mark the screen control shows. The control is absent when Hex cannot record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum MarkScreen {
    Start,
    Starting,
    /// The time Hex last reported, as `0:42`.
    Recording(String),
    Finishing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum CapturePhase {
    #[default]
    Idle,
    Recording {
        bundle: PathBuf,
        elapsed_ms: u64,
    },
    Finishing {
        bundle: PathBuf,
        since: Instant,
    },
}

/// A press made in this session, and the capture Hex began for it once that is known.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Press {
    at_ms: i64,
    bundle: Option<PathBuf>,
}

/// Follows Hex's one screen recording by asking for its status, one request at a time.
#[derive(Default)]
pub(super) struct CaptureWatch {
    phase: CapturePhase,
    press: Option<Press>,
    /// Hex accepted a start and has not yet said what it is recording.
    awaiting: bool,
    generation: u64,
    in_flight: bool,
    sent_at: Option<Instant>,
    stop_wanted: bool,
    failures: u8,
    /// The newest start, stop or save failed, and `status` says why.
    refused: bool,
    gave_up: Option<PathBuf>,
    #[cfg(test)]
    sent: Vec<bool>,
}

pub struct CaptureReply {
    generation: u64,
    stop: bool,
    result: Result<AnnotationStatus, HexError>,
}

impl CaptureWatch {
    fn pressed(&mut self, at_ms: i64) {
        self.generation += 1;
        self.refused = false;
        self.press = Some(Press {
            at_ms,
            bundle: None,
        });
    }

    pub(super) fn started(&mut self, ok: bool) {
        self.awaiting = ok;
        self.refused = !ok;
        self.failures = 0;
        self.sent_at = None;
        if !ok {
            self.press = None;
        }
    }

    fn active(&self) -> bool {
        self.awaiting || self.phase != CapturePhase::Idle
    }

    fn starting(&self) -> bool {
        self.awaiting && (self.in_flight || self.failures > 0)
    }

    fn rest(&mut self) {
        self.phase = CapturePhase::Idle;
        self.press = None;
        self.awaiting = false;
        self.stop_wanted = false;
        self.failures = 0;
    }

    /// Takes one confirmed status, and returns true when the followed capture failed to save.
    fn follow(&mut self, status: AnnotationStatus, now: Instant) -> bool {
        self.failures = 0;
        let awaited = std::mem::take(&mut self.awaiting);
        if let (AnnotationState::Recording, Some(bundle), Some(elapsed_ms)) =
            (status.state, status.bundle.clone(), status.elapsed_ms)
        {
            if awaited {
                self.press = self.press.take().filter(|p| made_since(&bundle, p.at_ms));
                if let Some(press) = &mut self.press {
                    press.bundle = Some(bundle.clone());
                }
            }
            self.phase = CapturePhase::Recording { bundle, elapsed_ms };
            return false;
        }
        let (bundle, since) = match &self.phase {
            CapturePhase::Recording { bundle, .. } => (Some(bundle.clone()), now),
            CapturePhase::Finishing { bundle, since } => (Some(bundle.clone()), *since),
            CapturePhase::Idle if awaited => {
                let press = self.press.as_ref();
                (press.and_then(|p| first_since(&status, p.at_ms)), now)
            }
            CapturePhase::Idle => {
                let mut finishing = status.finishing.iter();
                let fresh = finishing.find(|bundle| self.gave_up.as_ref() != Some(*bundle));
                (fresh.cloned(), now)
            }
        };
        let Some(bundle) = bundle else {
            self.rest();
            return false;
        };
        if status.finishing.contains(&bundle) {
            if now.saturating_duration_since(since) < FINISHING_LIMIT {
                self.stop_wanted = false;
                self.phase = CapturePhase::Finishing { bundle, since };
            } else {
                self.gave_up = Some(bundle);
                self.rest();
            }
            return false;
        }
        self.rest();
        status
            .last
            .is_some_and(|last| last.bundle == bundle && last.stage == AnnotationStage::Failed)
    }
}

/// Hex names a capture folder `<start in ms>-<random>`.
fn made_at_ms(bundle: &Path) -> Option<i64> {
    let name = bundle.file_name()?.to_str()?;
    name.split_once('-')?.0.parse().ok()
}
fn made_since(bundle: &Path, at_ms: i64) -> bool {
    made_at_ms(bundle).is_some_and(|made| made >= at_ms)
}
/// The oldest stopped capture made at or after `at_ms`.
fn first_since(status: &AnnotationStatus, at_ms: i64) -> Option<PathBuf> {
    status
        .finishing
        .iter()
        .chain(status.last.as_ref().map(|last| &last.bundle))
        .filter(|bundle| made_since(bundle, at_ms))
        .min_by_key(|bundle| made_at_ms(bundle))
        .cloned()
}
/// Whether `status` says the capture this press began was cancelled. Unsure means no.
fn press_cancelled(status: &AnnotationStatus, press: &Press) -> bool {
    let Some(last) = &status.last else {
        return false;
    };
    let own = press.bundle.clone();
    last.stage == AnnotationStage::Cancelled
        && own.or_else(|| first_since(status, press.at_ms)).as_ref() == Some(&last.bundle)
}
/// Cancelling a capture on Hex's bar also drops its press, so a later capture cannot use it.
fn clear_cancelled_press(
    store: &sidenote::core::note_pictures::NotePicturesStore,
    result: &Result<AnnotationStatus, HexError>,
    press: Option<&Press>,
) -> Option<note_links::Reply> {
    let (Ok(status), Some(press)) = (result, press) else {
        return None;
    };
    if !press_cancelled(status, press) {
        return None;
    }
    store
        .cancel_pressed_at(press.at_ms)
        .is_err()
        .then_some(note_links::Reply::Error)
}
fn capture_clock(elapsed_ms: u64) -> String {
    let seconds = elapsed_ms / 1000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn run_hex_start() -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let mut child = Command::new(hex_program()?)
        .args(["annotate", "start"])
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not start Hex Annotate.")?;
    let job = match sidenote::platform::ProcessJob::attach(&child) {
        Ok(job) => job,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Could not contain the Hex command.".into());
        }
    };
    let start = Instant::now();
    let result = loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                break if s.success() {
                    Ok(())
                } else {
                    Err("Hex could not start the annotation. Check Hex and try again.".into())
                };
            }
            Err(_) => break Err("Could not check the Hex command.".into()),
            Ok(None) => {}
        }
        if start.elapsed() > Duration::from_secs(12) {
            break Err("Hex did not answer in time. Open Hex and try again.".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    drop(job);
    let _ = child.kill();
    let _ = child.wait();
    result
}
pub(super) fn save_latest(root: &Path, a: &ApprovedCapture) -> std::io::Result<()> {
    media::publish_latest(root, a)
}
pub(super) fn load_latest_note_link(folder: &Path) -> std::io::Result<Option<Arc<[u8]>>> {
    let bytes = match file_reads::read(&folder.join("latest.json"), 4096) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(bytes))
}
pub(super) fn load_note(
    root: &Path,
    c: &Capture,
) -> std::io::Result<Option<(ApprovedCapture, Value)>> {
    let folder = media::note_folder(root, c);
    let Some(bytes) = load_latest_note_link(&folder)? else {
        return Ok(None);
    };
    let latest: Value = serde_json::from_slice(&bytes)?;
    let leaf = latest["approved_folder"]
        .as_str()
        .ok_or_else(|| std::io::Error::other("Invalid saved annotation path"))?;
    if !leaf.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return Err(std::io::Error::other("Invalid saved annotation path"));
    }
    let folder = folder.join("approved").join(leaf);
    let approval = serde_json::from_slice(&file_reads::read(
        &folder.join("approval.json"),
        16 * 1024 * 1024,
    )?)?;
    let approved = ApprovedCapture { folder, approval };
    approved.verify()?;
    if media::source_fingerprint(c)? != approved.approval.source_fingerprint {
        return Ok(None);
    }
    let Some(note) = note::load(&approved.folder)? else {
        return Ok(None);
    };
    note::validate(&note, &approved).map_err(std::io::Error::other)?;
    Ok(Some((approved, note)))
}
pub(super) fn ensure_review_source_unchanged(
    capture: &Capture,
    expected: Option<&str>,
) -> Result<(), String> {
    if media::source_fingerprint(capture)
        .map_err(|e| e.to_string())?
        .as_str()
        != expected.unwrap_or("")
    {
        return Err("Capture changed since review. Open Write note and review it again.".into());
    }
    Ok(())
}

impl State {
    pub fn cancel_annotation_note(&mut self) {
        if let Some(t) = self.annotations.ticket.take() {
            t.cancel.stop();
        }
        self.annotations.epoch.invalidate();
        if self.annotations.busy {
            self.annotations.status = "Stopped. Drafts stay on this PC. Retry when ready.".into();
        }
        self.annotations.busy = false;
    }
    pub(super) fn annotation_job_current(&self, id: u64) -> bool {
        self.annotations
            .ticket
            .as_ref()
            .is_some_and(|t| t.id == id && t.current())
    }
    pub(super) fn annotation_options(&self) -> Result<generation::Options, String> {
        if !self.config.features.annotations {
            return Err("Annotations and pictures is off.".into());
        }
        if let Some(options) = &self.annotations.options {
            generation::available(options)?;
            return Ok(options.clone());
        }
        let s = self
            .ai_notes
            .settings
            .as_ref()
            .ok_or("Choose an agent and model in Models and agents.")?;
        let helper = s
            .helper
            .ok_or("Choose Claude Code or Codex in Models and agents.")?;
        let options = generation::Options {
            helper,
            model: if s.model.trim().is_empty() {
                helper.default_model().into()
            } else {
                s.model.clone()
            },
        };
        generation::available(&options)?;
        Ok(options)
    }
    pub fn load_annotation_options(&mut self) {
        let result = generation::load_options(&self.store.root).map_err(|_| ());
        self.apply_annotation_options(result);
    }
    pub(crate) fn apply_annotation_options(
        &mut self,
        result: Result<Option<generation::Options>, ()>,
    ) {
        match result {
            Ok(options) => {
                self.annotations.options = options;
                self.annotations.model = TextEdit::new(
                    self.annotations
                        .options
                        .as_ref()
                        .map(|o| o.model.as_str())
                        .unwrap_or("claude-sonnet-5-5"),
                );
            }
            Err(()) => {
                self.annotations.status =
                    "Could not read annotation agent settings. Choose the agent again in Models and agents.".into();
            }
        }
    }
    pub(crate) fn annotation_options_loaded(&self) -> bool {
        self.annotations.options.is_some()
    }
    fn choose_annotation_agent(&mut self, helper: sidenote::core::notes::Helper) {
        let model = if self
            .annotations
            .options
            .as_ref()
            .is_some_and(|o| o.helper == helper)
        {
            self.annotations.model.text.trim().to_owned()
        } else {
            helper.default_model().to_owned()
        };
        self.annotations.other_model = false;
        self.annotations.model_open = false;
        let options = generation::Options { helper, model };
        match generation::save_options(&self.store.root, &options) {
            Ok(()) => {
                self.annotations.model = TextEdit::new(&options.model);
                self.annotations.options = Some(options);
                self.annotations.status = "Annotation agent saved.".into();
            }
            Err(_) => {
                self.annotations.status = "Could not save the annotation agent. Try again.".into()
            }
        }
    }
    fn save_annotation_model(&mut self) {
        let Some(current) = self.annotations.options.as_ref() else {
            self.annotations.status = "Choose an annotation agent before saving a model.".into();
            return;
        };
        let options = generation::Options {
            helper: current.helper,
            model: self.annotations.model.text.trim().to_owned(),
        };
        match generation::save_options(&self.store.root, &options) {
            Ok(()) => {
                self.annotations.options = Some(options);
                self.annotations.other_model = false;
                self.annotations.status = "Annotation model saved.".into();
            }
            Err(e) => self.annotations.status = e.to_string(),
        }
    }
    pub(in crate::ui) fn can_start_annotation(&self) -> bool {
        self.config.features.annotations
            && self.annotations.can_record
            && self.hex.status.as_ref().is_some_and(Result::is_ok)
            && !self.annotations.record_busy
            && !self.annotations.capture.starting()
            && self.annotations.capture.phase == CapturePhase::Idle
    }

    /// Stop stays offered while Hex records, even when a new start would be refused.
    pub(in crate::ui) fn mark_screen(&self) -> Option<MarkScreen> {
        let capture = &self.annotations.capture;
        match &capture.phase {
            CapturePhase::Recording { elapsed_ms, .. } => {
                Some(MarkScreen::Recording(capture_clock(*elapsed_ms)))
            }
            CapturePhase::Finishing { .. } => Some(MarkScreen::Finishing),
            CapturePhase::Idle if self.annotations.record_busy || capture.starting() => {
                Some(MarkScreen::Starting)
            }
            CapturePhase::Idle => self.can_start_annotation().then_some(MarkScreen::Start),
        }
    }

    /// Why the newest start, stop or save failed.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(in crate::ui) fn mark_screen_refusal(&self) -> Option<&str> {
        let refused = self.annotations.capture.refused;
        refused.then_some(self.annotations.status.as_str())
    }

    pub(in crate::ui) fn stop_annotation(&mut self) {
        let capture = &mut self.annotations.capture;
        if matches!(capture.phase, CapturePhase::Recording { .. }) {
            capture.stop_wanted = true;
            capture.refused = false;
            if !capture.in_flight {
                self.send_capture_request();
            }
        }
    }

    /// Asks once, so a recording started from Hex shows here too.
    pub(in crate::ui) fn check_annotation_recording(&mut self) {
        if self.config.features.annotations
            && (cfg!(windows) || cfg!(test))
            && rune::tooling::headless_run().is_none()
            && !self.annotations.record_busy
            && !self.annotations.capture.active()
            && !self.annotations.capture.in_flight
        {
            self.send_capture_request();
        }
    }

    /// Asks once a second while Hex records or saves, and never otherwise. The wake it asks for
    /// also comes while the window is minimised.
    pub(in crate::ui) fn annotation_capture_tick(&mut self, tx: &mut rune::Tx) {
        if let Some(left) = self.capture_request_due(Instant::now()) {
            if left.is_zero() {
                self.send_capture_request();
            } else {
                tx.wake_after(left);
            }
        }
    }

    /// While a meeting runs, its nub and tray menu show the capture without the window.
    fn capture_request_due(&self, now: Instant) -> Option<Duration> {
        let capture = &self.annotations.capture;
        if !capture.active()
            || capture.in_flight
            || rune::tooling::headless_run().is_some()
            || !(hex::window_shown() || self.live.is_some())
        {
            return None;
        }
        Some(match capture.sent_at {
            Some(at) if !capture.stop_wanted => {
                CAPTURE_POLL.saturating_sub(now.saturating_duration_since(at))
            }
            _ => Duration::ZERO,
        })
    }

    fn send_capture_request(&mut self) {
        let capture = &mut self.annotations.capture;
        let stop = std::mem::take(&mut capture.stop_wanted);
        capture.in_flight = true;
        capture.sent_at = Some(Instant::now());
        #[cfg(test)]
        capture.sent.push(stop);
        if cfg!(test) {
            return;
        }
        let generation = capture.generation;
        let press = capture.press.clone();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            let engine = HexEngine::new();
            let result = if stop {
                engine.annotation_stop()
            } else {
                engine.annotation_status()
            };
            let store = sidenote::core::note_pictures::NotePicturesStore::new(root);
            if let Some(reply) = clear_cancelled_press(&store, &result, press.as_ref()) {
                let _ = sender.send(Event::Annotations(Msg::NoteLinks(reply)));
            }
            let _ = sender.send(Event::Annotations(Msg::CaptureStatus(CaptureReply {
                generation,
                stop,
                result,
            })));
            if let Some(wake) = wake {
                wake();
            }
        });
        if spawned.is_err() {
            self.annotations.capture.in_flight = false;
        }
    }

    pub(super) fn apply_capture_reply(&mut self, reply: CaptureReply, now: Instant) {
        let capture = &mut self.annotations.capture;
        capture.in_flight = false;
        if reply.generation != capture.generation {
            return;
        }
        let message = match reply.result {
            Ok(status) => capture.follow(status, now).then_some(SAVE_FAILED),
            Err(error) => {
                capture.failures += 1;
                if !capture.active()
                    || capture.failures >= FAILED_REPLIES
                    || matches!(error, HexError::Unsupported(_))
                {
                    capture.rest();
                }
                reply.stop.then_some(STOP_FAILED)
            }
        };
        if let Some(message) = message {
            self.annotations.capture.refused = true;
            self.annotations.status = message.into();
            if !self.annotations.open {
                self.annotation_start_notice = Some(message.into());
                self.notice = Some(message.into());
            }
        }
    }

    #[cfg(test)]
    pub(in crate::ui) fn annotation_capture_fixture(&mut self, elapsed_ms: Option<u64>) {
        let bundle = PathBuf::from("/synthetic/1-a.hexannotation");
        self.annotations.capture.phase = match elapsed_ms {
            Some(elapsed_ms) => CapturePhase::Recording { bundle, elapsed_ms },
            None => CapturePhase::Finishing {
                bundle,
                since: Instant::now(),
            },
        };
    }

    #[cfg(test)]
    pub(in crate::ui) fn annotation_capture_requests(&self) -> &[bool] {
        &self.annotations.capture.sent
    }

    pub(in crate::ui) fn should_follow_up_annotation_probe(&self) -> bool {
        matches!(self.hex.status, Some(Ok(_)))
            && (self.more_menu.as_deref() == Some(crate::ui::list::TITLE_MENU)
                || self.selected.is_some()
                || self.live_open)
    }

    pub(in crate::ui) fn probe_annotation_recording(&mut self) {
        if !cfg!(windows)
            || !self.config.features.annotations
            || self.hex.annotation_probe_pending
            || rune::tooling::headless_run().is_some()
        {
            return;
        }
        if !matches!(self.hex.status, Some(Ok(_))) {
            self.hex_check_settings();
            return;
        }
        if self.annotations.can_record {
            return;
        }
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        self.hex.annotation_probe_pending = std::thread::Builder::new()
            .spawn(move || {
                let _ = sender.send(Event::AnnotationRecordingAvailable(hex_program().is_ok()));
                if let Some(wake) = wake {
                    wake();
                }
            })
            .is_ok();
    }

    pub(in crate::ui) fn annotation_recording_available(&mut self, available: bool) {
        self.hex.annotation_probe_pending = false;
        self.annotations.can_record |= available;
    }

    #[cfg(test)]
    pub(in crate::ui) fn annotation_record_busy(&self) -> bool {
        self.annotations.record_busy
    }

    pub(in crate::ui) fn start_annotation(&mut self) {
        self.start_annotation_on(note_links::open_note_id(self));
    }
    /// Starts a capture whose pictures belong to `meeting`, whatever page is open.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(in crate::ui) fn start_annotation_for(&mut self, meeting: &str) {
        self.start_annotation_on(Some(sidenote::core::note_catalog::meeting_id(meeting)));
    }
    fn start_annotation_on(&mut self, note_id: Option<String>) {
        if !self.can_start_annotation() || rune::tooling::headless_run().is_some() {
            return;
        }
        self.annotations.record_busy = true;
        let root = self.store.root.clone();
        let pressed_at_ms = note_links::now_ms();
        self.annotations.capture.pressed(pressed_at_ms);
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let store = sidenote::core::note_pictures::NotePicturesStore::new(root);
            let (result, reply) =
                note_links::start_with(&store, note_id.as_deref(), pressed_at_ms, run_hex_start);
            let _ = sender.send(Event::Annotations(Msg::Recording(result)));
            let _ = sender.send(Event::Annotations(Msg::NoteLinks(reply)));
            if let Some(w) = wake {
                w();
            }
        });
    }
    pub(super) fn review_annotation(&mut self) {
        self.cancel_annotation_note();
        let Some(c) = self
            .annotations
            .captures
            .iter()
            .find(|c| Some(&c.folder) == self.annotations.selected.as_ref())
        else {
            return;
        };
        if self.annotations.source_fingerprint.is_none() {
            self.annotations.errors.push(
                "Frame images are still loading or changed. Refresh this capture before review."
                    .into(),
            );
            return;
        }
        self.annotations.review_source = self.annotations.source_fingerprint.clone();
        self.annotations.review = Some(
            c.data
                .keyframes
                .iter()
                .map(|f| ReviewFrame {
                    index: f.index,
                    included: true,
                    masks: Vec::new(),
                })
                .collect(),
        );
        self.annotations.status.clear();
        self.annotations.editing.clear();
        self.prepare_annotation_preview();
    }
    pub(super) fn prepare_annotation_preview(&mut self) {
        self.annotations.preview = None;
        self.annotations.preview_images.clear();
        let Some(review) = &self.annotations.review else {
            return;
        };
        if !review.iter().any(|f| f.included) {
            return;
        }
        let Some(c) = self
            .annotations
            .captures
            .iter()
            .find(|c| Some(&c.folder) == self.annotations.selected.as_ref())
        else {
            return;
        };
        let result = (|| {
            let preview = media::prepare(c, review, &self.store.root)?;
            let cache = ImageCache::new(self.waker.clone().unwrap_or_else(|| Arc::new(|| {})));
            for frame in &preview.approval.frames {
                let bytes = file_reads::read(
                    &preview.folder.join(&frame.marked),
                    annotations::IMAGE_MAX_BYTES,
                )?;
                if blake3::hash(&bytes).to_hex().as_str()
                    != preview.approval.file_hashes[&frame.marked]
                {
                    return Err(std::io::Error::other("Review image changed."));
                }
                let image = cache.load(bytes);
                image
                    .wait()
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                self.annotations.preview_images.insert(frame.index, image);
            }
            preview.verify_preview()?;
            Ok::<_, std::io::Error>(preview)
        })();
        match result {
            Ok(preview) => self.annotations.preview = Some(preview),
            Err(e) => self.annotations.status = e.to_string(),
        }
    }
    fn send_annotation(&mut self, retry: bool) {
        if rune::tooling::headless_run().is_some() {
            return;
        }
        let options = match self.annotation_options() {
            Ok(o) => o,
            Err(e) => {
                self.annotations.status = e;
                return;
            }
        };
        let Some(capture) = self
            .annotations
            .captures
            .iter()
            .find(|c| Some(&c.folder) == self.annotations.selected.as_ref())
            .cloned()
        else {
            return;
        };
        let review = self
            .annotations
            .review
            .clone()
            .or_else(|| self.annotations.last_review.clone());
        let previous = if retry {
            self.annotations.approved.clone()
        } else {
            None
        };
        let preview = self.annotations.preview.clone();
        if previous.is_none()
            && preview
                .as_ref()
                .is_none_or(|p| Some(&p.approval.review) != review.as_ref())
        {
            self.annotations.status = "Wait for the baked review images, then send again.".into();
            return;
        }
        if previous.is_none()
            && review
                .as_ref()
                .is_none_or(|frames| !frames.iter().any(|f| f.included))
        {
            self.annotations.status = "Choose at least one frame.".into();
            return;
        }
        let expected = self.annotations.review_source.clone();
        self.annotations.last_review = review.clone();
        let preparing = previous.is_none();
        let ticket = self.begin_annotation_note();
        let id = ticket.id;
        self.annotations.note_open = true;
        self.annotations.review = None;
        self.annotations.note = None;
        self.annotations.drafts.clear();
        self.annotations.stream.clear();
        self.annotations.status = "Preparing the approved images...".into();
        let _ = self.spawn_annotation_note(id, move |guard| {
            let result = (|| {
                ticket.check()?;
                if preparing {
                    ensure_review_source_unchanged(&capture, expected.as_deref())?;
                }
                let approved = if let Some(a) = previous {
                    a
                } else {
                    media::approve_preview(
                        &capture,
                        preview.ok_or("Review the baked images before sending.")?,
                        review
                            .as_deref()
                            .ok_or("Review the frames before sending.")?,
                    )
                    .map_err(|e| e.to_string())?
                };
                ticket.check()?;
                guard.send(Msg::Approved {
                    id,
                    approved: approved.clone(),
                });
                generation::run(&capture, &approved, &options, &ticket, |progress| {
                    guard.send(Msg::Progress { id, progress });
                })?;
                Ok(())
            })();
            guard.finish(Msg::Finished { id, result });
        });
    }
    pub(super) fn load_annotation_note_images(&mut self) {
        let Some(a) = &self.annotations.approved else {
            return;
        };
        let cache = ImageCache::new(self.waker.clone().unwrap_or_else(|| Arc::new(|| {})));
        for f in &a.approval.frames {
            if let Ok(bytes) =
                file_reads::read(&a.folder.join(&f.marked), annotations::IMAGE_MAX_BYTES)
            {
                let image = cache.load(bytes);
                if rune::tooling::headless_run().is_some() {
                    let _ = image.wait();
                }
                self.annotations.note_images.insert(f.index, image);
            }
        }
    }
    fn edit_annotation_note(&mut self) {
        let Some(note) = &self.annotations.note else {
            return;
        };
        let mut fields = BTreeMap::new();
        editable_fields(note, "", &mut fields);
        self.annotations.editing = fields;
    }
    fn save_annotation_edits(&mut self) {
        let Some(mut note) = self.annotations.note.clone() else {
            return;
        };
        let Some(approved) = &self.annotations.approved else {
            return;
        };
        for (path, text) in &self.annotations.editing {
            if let Some(value) = note.pointer_mut(path) {
                *value = json!(text.text);
            }
        }
        match note::validate(&note, approved).and_then(|()| {
            note::save(&approved.folder, &note)
                .and_then(|()| save_latest(&self.store.root, approved))
                .map_err(|_| "Could not save these edits. Your text is still here.".into())
        }) {
            Ok(()) => {
                self.annotations.note = Some(note);
                self.annotations.editing.clear();
                self.annotations.status = "Your edits are saved on this PC.".into();
            }
            Err(e) => self.annotations.status = e,
        }
    }
}
impl Drop for Annotations {
    fn drop(&mut self) {
        if let Some(t) = &self.ticket {
            t.cancel.stop();
        }
        self.epoch.invalidate();
    }
}
pub(super) fn editable_fields(v: &Value, path: &str, out: &mut BTreeMap<String, TextEdit>) {
    const TEXT: &[&str] = &[
        "title",
        "summary",
        "heading",
        "caption",
        "label",
        "explanation",
        "uncertainty",
        "action",
        "owner",
        "due_date",
    ];
    match v {
        Value::Object(obj) => {
            for (key, value) in obj {
                let next = format!("{path}/{key}");
                if TEXT.contains(&key.as_str()) && value.is_string() {
                    out.insert(next, TextEdit::new(value.as_str().unwrap()));
                } else if value.is_array() || value.is_object() {
                    editable_fields(value, &next, out);
                }
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let next = format!("{path}/{i}");
                if item.is_string() && (path.ends_with("/paragraphs") || path == "/open_questions")
                {
                    out.insert(next, TextEdit::new(item.as_str().unwrap()));
                } else {
                    editable_fields(item, &next, out);
                }
            }
        }
        _ => {}
    }
}
pub(super) fn review_page(
    s: &State,
    c: &Capture,
    width: f32,
    p: Palette,
    mut page: El,
    header: El,
) -> El {
    let frames = s.annotations.review.as_ref().unwrap();
    let selected = frames.iter().filter(|f| f.included).count();
    let marks: usize = frames
        .iter()
        .filter(|f| f.included)
        .map(|f| {
            c.data
                .marks
                .iter()
                .filter(|m| c.frame_for_mark(m).is_some_and(|kf| kf.index == f.index))
                .count()
        })
        .sum();
    let included: Vec<_> = c
        .data
        .marks
        .iter()
        .filter(|m| {
            c.frame_for_mark(m)
                .is_some_and(|f| frames.iter().any(|r| r.index == f.index && r.included))
        })
        .collect();
    let words: usize = included.iter().map(|m| c.words_for_mark(m).len()).sum();
    let crops = included
        .iter()
        .filter(|m| m.box_norm.and_then(media::normalized_box).is_some())
        .count();
    page = page.child(
        col()
            .w_full()
            .child(header)
            .child(roles::SECTION.wrap("Review before sending", p.ink)),
    );
    page=page.child(roles::SMALL.wrap("Drag on a frame to black out an area. Untick frames to leave them out.",p.soft))
        .child(roles::META.wrap(format!("Sends: {selected} original PNGs, {selected} marked PNGs, {crops} crops; {marks} marks, {words} timed words; app and window title."),p.ink).key("annotation-send-disclosure"));
    if let Ok(options) = s.annotation_options() {
        page=page.child(roles::META.wrap(format!("Via {} using {}. Crops include 15% padding. PNGs are at most 1568 px on the long edge.",options.helper.name(),options.model),p.soft));
    }
    if s.annotations.notebooks.pending.is_some() {
        page=page.child(roles::SMALL.wrap("This capture needs a note for the notebook. Review its images, then send for the capture note.",p.soft).key("notebook-capture-review-context"));
    }
    let mut controls = row().gap(12.0).items_center().flex_wrap();
    let images_ready = s
        .annotations
        .preview
        .as_ref()
        .is_some_and(|preview| preview.approval.review == *frames)
        && frames.iter().filter(|f| f.included).all(|f| {
            s.annotations
                .preview_images
                .get(&f.index)
                .is_some_and(|i| i.size().is_some())
        });
    let allowed = frames.iter().any(|f| f.included)
        && images_ready
        && s.annotations.dragging.is_none()
        && s.annotation_options().is_ok();
    let send = crate::ui::widgets::button(
        "Send for note",
        "annotation-send",
        crate::ui::widgets::ButtonRole::Primary,
        p,
    );
    controls = controls
        .child(if allowed {
            send.on_press(|s: &mut State| s.send_annotation(false))
        } else {
            send.disabled(true)
                .help(if s.annotations.dragging.is_some() {
                    "Finish drawing the black-out box before sending.".into()
                } else if !images_ready {
                    "Wait for the selected frame images to load, or untick unavailable frames."
                        .into()
                } else {
                    s.annotation_options()
                        .err()
                        .unwrap_or_else(|| "Choose at least one frame.".into())
                })
        })
        .child(
            crate::ui::widgets::action("Cancel", p)
                .key("annotation-review-cancel")
                .on_press(|s: &mut State| {
                    s.annotations.review = None;
                    if let Some(id) = s.annotations.notebooks.pending.take() {
                        s.open_notebook(&id);
                    }
                }),
        )
        .child(
            link("Models and agents", p)
                .key("annotation-agent-settings")
                .on_press(|s: &mut State| {
                    s.open_hex();
                    s.hex.section = hex::Section::Connect;
                    s.load_annotation_options();
                }),
        );
    page = page.child(controls);
    if let Err(error) = s.annotation_options() {
        page = page.child(roles::SMALL.wrap(error, p.soft).role("status"));
    }
    if !s.annotations.status.is_empty() {
        page = page.child(
            roles::SMALL
                .wrap(&s.annotations.status, p.warn)
                .role("status"),
        );
    }
    for (i, frame) in c.data.keyframes.iter().enumerate() {
        let Some(review) = frames.iter().find(|r| r.index == frame.index) else {
            continue;
        };
        let index = frame.index;
        let included = review.included;
        let toggle = rune_kit::Checkbox::new(included)
            .label(format!(
                "Frame {}: {}",
                i + 1,
                frame.reason.as_deref().unwrap_or("Captured frame")
            ))
            .on_toggle(move |s: &mut State| {
                if let Some(frames) = &mut s.annotations.review
                    && let Some(frame) = frames.iter_mut().find(|f| f.index == index)
                {
                    frame.included = !frame.included;
                }
                s.prepare_annotation_preview();
            })
            .build(&theme::kit(&p))
            .key(format!("review-include-{index}"));
        page = page.child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(toggle)
                .child(roles::META.wrap(
                    format!(
                        "{} black-out {}",
                        review.masks.len(),
                        if review.masks.len() == 1 {
                            "box"
                        } else {
                            "boxes"
                        }
                    ),
                    p.soft,
                ))
                .child(
                    crate::ui::widgets::action("Undo box", p)
                        .key(format!("review-undo-{index}"))
                        .button_disabled(review.masks.is_empty())
                        .on_press(move |s: &mut State| {
                            if let Some(frames) = &mut s.annotations.review
                                && let Some(frame) = frames.iter_mut().find(|f| f.index == index)
                            {
                                frame.masks.pop();
                            }
                            s.prepare_annotation_preview();
                        }),
                ),
        );
        if !included {
            continue;
        }
        let image = s.annotations.preview_images.get(&index);
        let height = image
            .and_then(Image::size)
            .map_or(width * 0.5625, |[w, h]| width * h as f32 / w as f32);
        let mut canvas = el()
            .key(format!("review-image-{index}"))
            .w(width)
            .h(height)
            .role("img")
            .label("Baked redacted frame with numbered marks");
        if let Some(image) = image {
            canvas = canvas.pixels(image.pixels());
        }
        if let Some((dragging, b)) = s.annotations.dragging
            && dragging == index
        {
            canvas = canvas.child(
                el().absolute(b[0] * width, b[1] * height)
                    .w(b[2] * width)
                    .h(b[3] * height)
                    .fill(rune::Color::BLACK),
            );
        }
        canvas = canvas.on_drag(move |s: &mut State, d: &mut rune::Drag, _| {
            let Some(b) = media::box_from_display([d.start_x, d.start_y], [d.x, d.y], [d.w, d.h])
            else {
                s.annotations.dragging = None;
                return;
            };
            if d.phase == rune::Phase::Up {
                if !d.cancelled()
                    && b[2] * d.w >= 3.0
                    && b[3] * d.h >= 3.0
                    && let Some(frames) = &mut s.annotations.review
                    && let Some(frame) = frames.iter_mut().find(|f| f.index == index)
                {
                    frame.masks.push(b);
                }
                s.annotations.dragging = None;
                s.prepare_annotation_preview();
            } else {
                s.annotations.dragging = Some((index, b));
            }
        });
        page = page.child(canvas);
        for (n, m) in c.data.marks.iter().enumerate() {
            if c.frame_for_mark(m).is_some_and(|f| f.index == index) {
                page = page.child(callout(c, n + 1, m, p));
            }
        }
    }
    page
}
fn note_image(s: &State, index: u64, width: f32, p: Palette) -> El {
    if let Some(image) = s.annotations.note_images.get(&index)
        && let Some([w, h]) = image.size()
    {
        return el()
            .key(format!("note-image-{index}"))
            .w(width)
            .h(width * h as f32 / w as f32)
            .pixels(image.pixels())
            .role("img")
            .label("Approved redacted frame with numbered marks");
    }
    roles::SMALL.wrap("Loading approved frame...", p.soft)
}
pub(super) fn note_page(s: &State, width: f32, p: Palette, mut page: El) -> El {
    let mut actions = row().gap(12.0).items_center().flex_wrap().child(
        link("Back to capture", p)
            .key("annotation-note-back")
            .on_press(|s: &mut State| {
                s.cancel_annotation_note();
                s.annotations.note_open = false;
            }),
    );
    if s.annotations.busy {
        actions = actions.child(
            super::super::area::button("Cancel", "annotation-note-cancel", p)
                .on_press(|s: &mut State| s.cancel_annotation_note()),
        );
    } else if s.annotations.note.is_none()
        && (s.annotations.approved.is_some() || s.annotations.last_review.is_some())
    {
        actions = actions.child(
            super::super::area::button("Retry", "annotation-note-retry", p)
                .help(
                    "Resend the same approved frames and words using the selected agent and model",
                )
                .on_press(|s: &mut State| s.send_annotation(true)),
        );
    } else if s.annotations.note.is_some() {
        actions = actions.child(
            super::super::area::button(
                if s.annotations.editing.is_empty() {
                    "Edit note"
                } else {
                    "Save changes"
                },
                "annotation-note-edit",
                p,
            )
            .on_press(|s: &mut State| {
                if s.annotations.editing.is_empty() {
                    s.edit_annotation_note();
                } else {
                    s.save_annotation_edits();
                }
            }),
        );
    }
    if s.annotations.note.is_some() && !s.annotations.busy && s.annotations.editing.is_empty() {
        actions = actions.child(
            super::super::area::button("Share", "share-capture", p)
                .on_press(|s: &mut State| s.share_annotation(false)),
        );
    }
    let status = if s.annotations.busy {
        loading_state(&s.annotations.status, s, p)
    } else {
        roles::META.wrap(&s.annotations.status, p.soft)
    };
    page = page
        .child(actions)
        .child(status.key("annotation-note-status").role("status"));
    if !s.annotations.editing.is_empty() {
        let kit = theme::kit(&p);
        let mut fields: Vec<_> = s.annotations.editing.iter().collect();
        fields.sort_by_key(|(path, _)| {
            if path.as_str() == "/title" {
                0
            } else if path.as_str() == "/summary" {
                1
            } else if path.starts_with("/sections/") {
                2
            } else if path.starts_with("/figures/") {
                3
            } else if path.starts_with("/open_questions/") {
                4
            } else {
                5
            }
        });
        for (path, input) in fields {
            let key = path.clone();
            page = page
                .child(roles::GROUP.wrap(
                    edit_label(path, s.annotations.note.as_ref().unwrap()),
                    p.soft,
                ))
                .child(
                    TextArea::new(input)
                        .rows(3)
                        .width(None)
                        .label(edit_label(path, s.annotations.note.as_ref().unwrap()))
                        .on_edit(move |s: &mut State| s.annotations.editing.get_mut(&key).unwrap())
                        .build(&kit)
                        .key(format!("note-edit-{path}"))
                        .w_full(),
                );
        }
        return page;
    }
    let Some(note) = &s.annotations.note else {
        page = page.child(
            roles::SECTION
                .wrap("Draft", p.ink)
                .key("annotation-draft-label"),
        );
        let preview = generation::stream_preview(&s.annotations.stream);
        if !preview.is_empty() {
            page = page.child(
                roles::READ
                    .wrap(preview, p.ink)
                    .key("annotation-note-stream")
                    .selectable(true),
            );
        }
        if let Some(a) = &s.annotations.approved
            && (generation::uses_frame_drafts(a.approval.frames.len())
                || !s.annotations.drafts.is_empty())
        {
            for f in &a.approval.frames {
                if let Some(d) = s.annotations.drafts.get(&f.index) {
                    page = page.child(hex::settings::card(
                        &format!("Frame {} draft", f.index),
                        col()
                            .gap(10.0)
                            .padding(14.0)
                            .child(roles::READ.wrap(d["summary"].as_str().unwrap_or(""), p.ink))
                            .children(d["callouts"].as_array().unwrap_or(&Vec::new()).iter().map(
                                |c| {
                                    roles::SMALL.wrap(
                                        format!(
                                            "{}. {}",
                                            c["mark_number"],
                                            c["explanation"].as_str().unwrap_or("")
                                        ),
                                        p.soft,
                                    )
                                },
                            )),
                        p,
                    ));
                } else {
                    page = page.child(roles::SMALL.wrap(
                        format!("Frame {}: waiting for its draft...", f.index),
                        p.soft,
                    ));
                }
            }
        }
        if let Some(a) = &s.annotations.approved
            && !generation::uses_frame_drafts(a.approval.frames.len())
            && s.annotations.drafts.is_empty()
        {
            for frame in &a.approval.frames {
                page = page.child(note_image(s, frame.index, width, p));
            }
        }
        return page;
    };
    let title = note["title"].as_str().unwrap_or("Annotation note");
    page = page
        .child(screen_header(
            text(title)
                .max_lines(2)
                .help(title)
                .key("annotation-note-title"),
            None,
            Vec::new(),
            p,
        ))
        .child(
            roles::READ
                .wrap(note["summary"].as_str().unwrap_or(""), p.ink)
                .key("annotation-note-summary")
                .selectable(true),
        );
    for section in note["sections"].as_array().unwrap() {
        page = page.child(
            roles::SECTION
                .wrap(section["heading"].as_str().unwrap(), p.ink)
                .mt(16.0),
        );
        for id in section["figure_refs"].as_array().unwrap() {
            let Some(figure) = note["figures"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| &f["figure_id"] == id)
            else {
                continue;
            };
            let index = figure["keyframe_index"].as_u64().unwrap();
            let side = width >= 860.0;
            let image_width = if side { width - 320.0 } else { width };
            let mut callouts = col().w(if side { 300.0 } else { width }).gap(10.0);
            for callout in figure["callouts"].as_array().unwrap() {
                let n = callout["mark_number"].as_u64().unwrap() as usize;
                let mut text = col()
                    .gap(8.0)
                    .padding(12.0)
                    .radius(crate::ui::kit::tokens::corner(8.0))
                    .border(1.0, p.line)
                    .fill(p.card)
                    .child(
                        row()
                            .gap(8.0)
                            .items_center()
                            .child(number(n, p))
                            .child(roles::NAME.wrap(callout["label"].as_str().unwrap(), p.ink)),
                    )
                    .child(
                        roles::SMALL
                            .wrap(callout["explanation"].as_str().unwrap(), p.ink)
                            .selectable(true),
                    );
                if let Some(unclear) = callout["uncertainty"].as_str() {
                    text = text.child(roles::SMALL.wrap(unclear, p.soft));
                }
                callouts = callouts.child(text.key(format!("note-callout-{n}")));
            }
            let image = note_image(s, index, image_width, p);
            page = page
                .child(if side {
                    row().w_full().gap(20.0).child(image).child(callouts)
                } else {
                    col().w_full().gap(12.0).child(image).child(callouts)
                })
                .child(roles::META.wrap(figure["caption"].as_str().unwrap(), p.soft));
        }
        for paragraph in section["paragraphs"].as_array().unwrap() {
            page = page.child(
                roles::READ
                    .wrap(paragraph.as_str().unwrap(), p.ink)
                    .selectable(true),
            );
        }
    }
    page = page.child(roles::SECTION.wrap("Open questions", p.ink).mt(16.0));
    for q in note["open_questions"].as_array().unwrap() {
        page = page.child(roles::READ.wrap(q.as_str().unwrap(), p.ink));
    }
    if note["open_questions"].as_array().unwrap().is_empty() {
        page = page.child(roles::SMALL.wrap("No open questions.", p.soft));
    }
    page = page.child(roles::SECTION.wrap("To-dos", p.ink).mt(16.0));
    for todo in note["todos"].as_array().unwrap() {
        page = page.child(roles::READ.wrap(todo["action"].as_str().unwrap(), p.ink));
    }
    if note["todos"].as_array().unwrap().is_empty() {
        page = page.child(roles::SMALL.wrap("No explicit to-dos.", p.soft));
    }
    page
}
fn edit_label(path: &str, note: &Value) -> String {
    let p: Vec<_> = path.trim_start_matches('/').split('/').collect();
    let number = |s: &str| s.parse::<usize>().unwrap_or(0) + 1;
    match p.as_slice() {
        ["title"] => "Title".into(),
        ["summary"] => "Summary".into(),
        ["open_questions", n] => format!("Open question {}", number(n)),
        ["sections", n, "heading"] => format!("Section {} heading", number(n)),
        ["sections", n, "paragraphs", paragraph] => {
            format!("Section {}, paragraph {}", number(n), number(paragraph))
        }
        ["figures", n, "caption"] => format!("Frame {} caption", number(n)),
        ["figures", n, "callouts", c, field] => {
            let mark = note
                .pointer(&format!("/figures/{n}/callouts/{c}/mark_number"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            format!("Callout {mark}: {field}")
        }
        ["todos", n, field] => format!("To-do {}: {}", number(n), field.replace('_', " ")),
        _ => "Note text".into(),
    }
}

pub(in crate::ui) fn agents_section(
    s: &State,
    k: &rune_kit::Kit,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    use super::super::{
        ask_settings::model_menu,
        hex::settings::{row_field_kit, setting_row, short_select_width},
        widgets::row_action,
    };
    use sidenote::core::{ask_options, ask_session, notes::Helper};
    let k = &row_field_kit(k, p);
    let selected = s.annotations.options.as_ref().map(|o| o.helper);
    let helper = selected.unwrap_or(Helper::Claude);
    let runner = s
        .runners
        .iter()
        .find(|r| ask_options::agent_name(r) == helper.name());
    let models = runner.map(ask_session::models).unwrap_or_default();
    let current = s.annotations.model.text.as_str();
    let other = s.annotations.other_model || !models.iter().any(|m| m.id == current);
    let mut choices = row().gap(10.0).flex_wrap();
    for helper in [Helper::Claude, Helper::Codex] {
        choices = choices.child(
            row_action(
                helper.name(),
                &format!("annotation-agent-{}", helper.name()),
                p,
            )
            .fill(if selected == Some(helper) {
                p.sel
            } else {
                p.card
            })
            .on_press(move |s: &mut State| s.choose_annotation_agent(helper)),
        );
    }
    let select = model_menu(
        "annotation-model-menu",
        "Annotation model",
        &models,
        Some(current),
        other,
    )
    .width(short_select_width(s, 220.0))
    .disabled(runner.is_none())
    .open(s.annotations.model_open)
    .on_toggle(|s: &mut State| s.annotations.model_open = !s.annotations.model_open)
    .on_close(|s: &mut State| s.annotations.model_open = false)
    .on_choose(|s: &mut State, value: &str, _| {
        s.annotations.model_open = false;
        if value == "Other\u{2026}" {
            s.annotations.other_model = true;
            return;
        }
        let helper = s
            .annotations
            .options
            .as_ref()
            .map_or(Helper::Claude, |o| o.helper);
        if let Some(runner) = s
            .runners
            .iter()
            .find(|r| ask_options::agent_name(r) == helper.name())
            && let Some(model) = ask_session::models(runner)
                .into_iter()
                .find(|m| m.name == value)
        {
            s.annotations.model = TextEdit::new(&model.id);
            s.save_annotation_model();
        }
    })
    .build(k, layer);
    let mut model = col().gap(8.0).child(select);
    if other {
        model = model.child(
            row()
                .gap(8.0)
                .items_center()
                .flex_wrap()
                .child(
                    rune_kit::TextInput::new(&s.annotations.model)
                        .label("Other annotation model")
                        .placeholder("Model name")
                        .height(30.0)
                        .on_edit(|s: &mut State| &mut s.annotations.model)
                        .on_submit(|s: &mut State, _| s.save_annotation_model())
                        .build(k)
                        .key("annotation-model")
                        .w(205.0),
                )
                .child(
                    row_action("Save", "annotation-save-model", p)
                        .on_press(|s: &mut State| s.save_annotation_model()),
                ),
        );
    }
    let mut body = col().w_full()
        .child(setting_row(s, "annotation-agent-row", "Agent", "Images and words are sent only after Send for note. Image input for OpenCode is not supported in this version.", choices, true, p))
        .child(setting_row(s, "annotation-model-row", "Model", "Choose an offered model, or choose Other to enter a model name.", model, true, p));
    if !s.annotations.status.is_empty() {
        body = body.child(
            roles::META
                .wrap(&s.annotations.status, p.soft)
                .role("status"),
        );
    }
    hex::settings::card("Annotation notes", body, p)
}

#[test]
fn annotation_model_save_keeps_the_agent_after_reenabling() {
    use sidenote::core::{Feature, notes::Helper, state_dir};

    const ISOLATED: &str = "SIDENOTE_ANNOTATION_OPTIONS_TEST";
    if std::env::var_os(ISOLATED).is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ui::annotations::workflow::annotation_model_save_keeps_the_agent_after_reenabling",
                "--nocapture",
            ])
            .env(ISOLATED, "1")
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    crate::test_paths::isolate();
    let root = state_dir();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("config.json"),
        r#"{"version":1,"features":{"annotations":true},"notes":{}}"#,
    )
    .unwrap();
    let mut state = State::new();
    state.choose_annotation_agent(Helper::Codex);
    state.annotations.model = TextEdit::new("synthetic-original-model");
    state.save_annotation_model();
    state.toggle_feature(Feature::Annotations);
    drop(state);

    let mut restarted = State::new();
    assert!(!restarted.config.features.annotations);
    assert!(restarted.annotations.options.is_none());
    restarted.annotations.model = TextEdit::new("synthetic-unloaded-model");
    restarted.save_annotation_model();
    let saved = generation::load_options(&root).unwrap().unwrap();
    assert_eq!(saved.helper, Helper::Codex);
    assert_eq!(saved.model, "synthetic-original-model");

    restarted.toggle_feature(Feature::Annotations);
    assert!(restarted.config.features.annotations);
    assert_eq!(restarted.annotations.model.text, "synthetic-original-model");
    restarted.annotations.model = TextEdit::new("synthetic-replacement-model");
    restarted.save_annotation_model();
    let saved = generation::load_options(&root).unwrap().unwrap();
    assert_eq!(saved.helper, Helper::Codex);
    assert_eq!(saved.model, "synthetic-replacement-model");
}

#[test]
fn annotation_probe_follow_up_matches_open_note_or_title_menu() {
    let mut state = State::new();
    assert!(!state.should_follow_up_annotation_probe());
    state.selected = Some("saved-meeting".into());
    assert!(!state.should_follow_up_annotation_probe());
    state.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
    assert!(state.should_follow_up_annotation_probe());
    state.selected = None;
    assert!(!state.should_follow_up_annotation_probe());
    state.live_open = true;
    assert!(state.should_follow_up_annotation_probe());
    state.live_open = false;
    state.more_menu = Some(crate::ui::list::TITLE_MENU.into());
    assert!(state.should_follow_up_annotation_probe());
}

#[cfg(windows)]
#[test]
fn opening_saved_or_personal_note_probes_annotation_recording_when_enabled() {
    crate::test_paths::isolate();
    let mut tx = rune::Tx::default();
    let mut state = State::new();
    state.config.features.annotations = false;
    state.hex.status = None;
    state.select("saved-meeting", &mut tx);
    assert!(!state.hex.settings_status_pending);

    let mut enabled = State::new();
    enabled.config.features.annotations = true;
    enabled.hex.status = None;
    enabled.select("saved-meeting", &mut tx);
    assert!(enabled.hex.settings_status_pending);

    let mut personal = State::new();
    personal.config.features.annotations = true;
    personal.hex.status = None;
    personal.select("personal-note", &mut tx);
    assert!(personal.hex.settings_status_pending);

    let mut personal_off = State::new();
    personal_off.config.features.annotations = false;
    personal_off.hex.status = None;
    personal_off.select("personal-note", &mut tx);
    assert!(!personal_off.hex.settings_status_pending);
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    use sidenote::core::note_pictures::NotePicturesStore;
    use sidenote::hex_engine::{AnnotationOutcome, CompatibilityReason};

    const NOTE: &str = "meeting:100-1";

    fn bundle(name: &str) -> PathBuf {
        PathBuf::from(format!("/synthetic/{name}.hexannotation"))
    }

    fn recording(name: &str, elapsed_ms: u64) -> AnnotationStatus {
        AnnotationStatus {
            state: AnnotationState::Recording,
            bundle: Some(bundle(name)),
            elapsed_ms: Some(elapsed_ms),
            finishing: Vec::new(),
            last: None,
        }
    }

    fn idle(finishing: &[&str], last: Option<(&str, AnnotationStage)>) -> AnnotationStatus {
        AnnotationStatus {
            state: AnnotationState::Idle,
            bundle: None,
            elapsed_ms: None,
            finishing: finishing.iter().map(|name| bundle(name)).collect(),
            last: last.map(|(name, stage)| AnnotationOutcome {
                bundle: bundle(name),
                stage,
            }),
        }
    }

    fn ready() -> (tempfile::TempDir, State) {
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::new_in(
            Some(sidenote::core::StateStore::new(dir.path().to_path_buf())),
            false,
        );
        s.config.features.annotations = true;
        s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        s.annotation_recording_available(true);
        (dir, s)
    }

    /// A press at 1000 ms that Hex accepted, before Hex says what it records.
    fn started() -> (tempfile::TempDir, State) {
        let (dir, mut s) = ready();
        s.annotations.record_busy = true;
        s.annotations.capture.pressed(1_000);
        assert_eq!(s.mark_screen(), Some(MarkScreen::Starting));
        s.apply_annotations(Msg::Recording(Ok(())));
        (dir, s)
    }

    fn answer(s: &mut State, result: Result<AnnotationStatus, HexError>) {
        let reply = CaptureReply {
            generation: s.annotations.capture.generation,
            stop: false,
            result,
        };
        s.apply_capture_reply(reply, Instant::now());
    }

    fn shows(s: &State, time: &str) -> bool {
        s.mark_screen() == Some(MarkScreen::Recording(time.into()))
    }

    #[test]
    fn a_start_then_a_stop_on_hex_saves_and_returns_to_the_button() {
        let (_dir, mut s) = started();
        s.send_capture_request();
        assert_eq!(s.mark_screen(), Some(MarkScreen::Starting));
        assert!(!s.can_start_annotation());
        answer(&mut s, Ok(recording("1005-a", 42_900)));
        assert!(shows(&s, "0:42"));
        assert!(!s.can_start_annotation());
        s.hex.status = None;
        assert!(shows(&s, "0:42"));
        s.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));

        answer(&mut s, Ok(idle(&["1005-a"], None)));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Finishing));
        let done = Some(("1005-a", AnnotationStage::Done));
        answer(&mut s, Ok(idle(&[], done)));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert!(s.notice.is_none());
    }

    #[test]
    fn marking_is_followed_in_a_meeting_with_the_window_hidden_and_the_nub_off() {
        let (_dir, mut s) = started();
        s.config.meeting_icon_enabled = false;
        s.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Recording,
            None,
        ));
        let shown = crate::ui::hex::TEST_WINDOW_SHOWN.replace(Some(false));
        s.annotation_capture_tick(&mut rune::Tx::default());
        assert_eq!(s.annotation_capture_requests(), [false]);
        assert_eq!(s.mark_screen(), Some(MarkScreen::Starting));

        answer(&mut s, Ok(recording("1005-a", 42_900)));
        assert!(shows(&s, "0:42"), "the tray offers Stop now");
        let sent = s.annotations.capture.sent_at.unwrap();
        assert_eq!(s.capture_request_due(sent), Some(CAPTURE_POLL));
        s.stop_annotation();
        assert_eq!(s.annotation_capture_requests(), [false, true]);
        answer(&mut s, Ok(idle(&[], None)));
        assert_eq!(s.capture_request_due(Instant::now()), None, "nothing runs");
        crate::ui::hex::TEST_WINDOW_SHOWN.set(shown);
    }

    #[test]
    fn requests_go_one_at_a_time_and_only_while_hex_is_busy() {
        let (_dir, mut s) = ready();
        let now = Instant::now();
        assert_eq!(s.capture_request_due(now), None);
        s.check_annotation_recording();
        s.check_annotation_recording();
        assert_eq!(s.annotation_capture_requests(), [false]);
        answer(&mut s, Ok(idle(&[], None)));
        assert_eq!(s.capture_request_due(Instant::now()), None);

        s.check_annotation_recording();
        answer(&mut s, Ok(recording("5-hex", 1_000)));
        assert!(shows(&s, "0:01"));
        let sent = s.annotations.capture.sent_at.unwrap();
        assert_eq!(s.capture_request_due(sent), Some(CAPTURE_POLL));
        assert_eq!(
            s.capture_request_due(sent + CAPTURE_POLL),
            Some(Duration::ZERO)
        );
        let shown = crate::ui::hex::TEST_WINDOW_SHOWN.replace(Some(false));
        assert_eq!(s.capture_request_due(sent + CAPTURE_POLL), None);
        s.live = Some(crate::ui::live::Live::scene(
            crate::ui::live::Phase::Recording,
            None,
        ));
        s.config.meeting_icon_enabled = true;
        assert_eq!(
            s.capture_request_due(sent + CAPTURE_POLL),
            Some(Duration::ZERO),
            "the nub still shows the time"
        );
        s.live = None;
        crate::ui::hex::TEST_WINDOW_SHOWN.set(shown);

        s.send_capture_request();
        s.stop_annotation();
        assert_eq!(s.annotation_capture_requests(), [false, false, false]);
        answer(&mut s, Ok(recording("5-hex", 2_000)));
        assert_eq!(s.capture_request_due(Instant::now()), Some(Duration::ZERO));
        s.send_capture_request();
        assert_eq!(s.annotation_capture_requests().last(), Some(&true));
        answer(&mut s, Ok(idle(&[], None)));
        assert_eq!(s.capture_request_due(Instant::now()), None);
    }

    #[test]
    fn a_failed_save_says_so_and_an_older_outcome_does_not() {
        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("1005-a", 1_000)));
        let mut older = idle(&["1005-a"], Some(("900-old", AnnotationStage::Failed)));
        answer(&mut s, Ok(older.clone()));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Finishing));
        assert!(s.notice.is_none());
        older.finishing.clear();
        answer(&mut s, Ok(older));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert!(s.notice.is_none());

        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("1005-a", 1_000)));
        let failed = Some(("1005-a", AnnotationStage::Failed));
        answer(&mut s, Ok(idle(&[], failed)));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert_eq!(s.notice.as_deref(), Some(SAVE_FAILED));
    }

    #[test]
    fn one_failed_reply_keeps_the_time_and_three_drop_it_silently() {
        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("1005-a", 7_000)));
        answer(&mut s, Err(HexError::Timeout));
        assert!(shows(&s, "0:07"));
        answer(&mut s, Ok(recording("1005-a", 9_000)));
        answer(&mut s, Err(HexError::Timeout));
        answer(&mut s, Err(HexError::Timeout));
        assert!(shows(&s, "0:09"));
        answer(&mut s, Err(HexError::Timeout));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert_eq!(s.capture_request_due(Instant::now()), None);
        assert!(s.notice.is_none());
    }

    #[test]
    fn a_hex_without_the_command_leaves_the_plain_button() {
        let (_dir, mut s) = started();
        s.send_capture_request();
        let unknown = HexError::unsupported(CompatibilityReason::ServerUnknownCommand);
        answer(&mut s, Err(unknown));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert_eq!(s.capture_request_due(Instant::now()), None);
        assert!(s.notice.is_none());
    }

    #[test]
    fn a_refused_stop_is_reported_and_stop_stays() {
        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("1005-a", 7_000)));
        let reply = CaptureReply {
            generation: s.annotations.capture.generation,
            stop: true,
            result: Err(HexError::Timeout),
        };
        s.apply_capture_reply(reply, Instant::now());
        assert!(shows(&s, "0:07"));
        assert_eq!(s.notice.as_deref(), Some(STOP_FAILED));
        assert_eq!(s.mark_screen_refusal(), Some(STOP_FAILED));
        s.stop_annotation();
        assert_eq!(s.mark_screen_refusal(), None);
    }

    #[test]
    fn a_reply_from_before_the_newest_press_is_dropped() {
        let (_dir, mut s) = ready();
        s.check_annotation_recording();
        let late = CaptureReply {
            generation: s.annotations.capture.generation,
            stop: false,
            result: Ok(recording("5-old", 60_000)),
        };
        s.annotations.capture.pressed(1_000);
        s.apply_annotations(Msg::Recording(Ok(())));
        s.apply_capture_reply(late, Instant::now());
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert_eq!(s.capture_request_due(Instant::now()), Some(Duration::ZERO));
    }

    #[test]
    fn saving_is_followed_for_ten_minutes_and_not_picked_up_again() {
        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("1005-a", 1_000)));
        answer(&mut s, Ok(idle(&["1005-a"], None)));
        let late = CaptureReply {
            generation: s.annotations.capture.generation,
            stop: false,
            result: Ok(idle(&["1005-a"], None)),
        };
        s.apply_capture_reply(late, Instant::now() + FINISHING_LIMIT);
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        answer(&mut s, Ok(idle(&["1005-a"], None)));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
    }

    #[test]
    fn only_the_cancelled_capture_clears_its_own_press() {
        let dir = tempfile::tempdir().unwrap();
        let store = NotePicturesStore::new(dir.path().to_path_buf());
        let waits = || store.load().unwrap().waiting().is_some();
        let press = |name: Option<&str>| Press {
            at_ms: 1_000,
            bundle: name.map(bundle),
        };
        let cancelled = |name| Ok(idle(&[], Some((name, AnnotationStage::Cancelled))));
        store.begin(NOTE, 1_000).unwrap();

        let known = press(Some("1005-a"));
        let unknown = press(None);
        let done = Ok(idle(&[], Some(("1005-a", AnnotationStage::Done))));
        for (result, press) in [
            (&cancelled("900-old"), Some(&known)),
            (&cancelled("1200-later"), Some(&known)),
            (&cancelled("900-old"), Some(&unknown)),
            (&cancelled("unnamed"), Some(&unknown)),
            (&cancelled("1005-a"), None),
            (&done, Some(&known)),
            (&Err(HexError::Timeout), Some(&known)),
        ] {
            assert_eq!(clear_cancelled_press(&store, result, press), None);
            assert!(waits());
        }

        clear_cancelled_press(&store, &cancelled("1005-a"), Some(&known));
        assert!(!waits());
        store.begin(NOTE, 1_000).unwrap();
        clear_cancelled_press(&store, &cancelled("1005-a"), Some(&unknown));
        assert!(!waits());
        store.begin(NOTE, 2_000).unwrap();
        clear_cancelled_press(&store, &cancelled("1005-a"), Some(&known));
        assert!(waits(), "a newer press stays");
    }

    #[test]
    fn a_press_while_hex_already_records_is_not_tied_to_that_capture() {
        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("900-old", 60_000)));
        assert!(shows(&s, "1:00"));
        assert_eq!(s.annotations.capture.press, None);
    }

    #[test]
    fn a_cancelled_capture_returns_to_the_button_without_a_message() {
        let (_dir, mut s) = started();
        answer(&mut s, Ok(recording("1005-a", 1_000)));
        let press = s.annotations.capture.press.clone().unwrap();
        assert_eq!(press.bundle, Some(bundle("1005-a")));
        let cancelled = Some(("1005-a", AnnotationStage::Cancelled));
        answer(&mut s, Ok(idle(&[], cancelled)));
        assert_eq!(s.mark_screen(), Some(MarkScreen::Start));
        assert!(s.notice.is_none());
    }

    #[test]
    fn the_time_reads_as_minutes_then_hours() {
        assert_eq!(capture_clock(0), "0:00");
        assert_eq!(capture_clock(42_999), "0:42");
        assert_eq!(capture_clock(600_000), "10:00");
        assert_eq!(capture_clock(3_661_000), "1:01:01");
    }
}
