use super::meeting_state;
#[cfg(test)]
use super::meeting_state::recording_elapsed_secs;
use super::*;
use crate::ui::{
    ask::DOCK_BUTTON,
    kit::tokens::{Size, Space},
    widgets::{ButtonDisabled, ButtonRole, button},
};
use rune_motion::{Beat, Easing, Sequence, StepPosition};
use sidenote::core::{
    self,
    live::{RECOVERY_START_TOLERANCE_MS, STOP_START_TOLERANCE_MS},
    meeting_parts::{self, Phase as SavedPhase, TerminalReason},
    notes::JobState,
};

const COMPUTER_SILENT: &str = "No computer sound for 5 minutes";

#[path = "recording_control/highlights.rs"]
pub(super) mod highlights;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
#[path = "recording_control/nub.rs"]
pub(in crate::ui) mod nub;
#[path = "pill.rs"]
mod pill;

impl State {
    pub(in crate::ui) fn apply_hex_recording_end(&mut self, meeting: meeting_parts::Meeting) {
        let Some(live) = &mut self.live else {
            return;
        };
        live.session = Some(meeting);
        live.phase = Phase::Paused;
        live.stopped = Some(Instant::now());
        live.pause_feed();
        self.request_refresh();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum RecordingStatus {
    Starting,
    Recording,
    Paused,
    Unknown,
    Ended,
    Stopped,
    StartFailed,
    Unidentified,
}

impl RecordingStatus {
    pub(in crate::ui) fn for_live(s: &State, live: Option<&Live>) -> Self {
        let starting = s.pending_recording_start();
        let observed = starting && s.hex_start_recording_observed();
        // Transcript lines arriving now mean the recorder is running even when a status
        // probe just missed, or the observation names a different id than the live part
        // (explicit vs inferred). A transient miss must never override that evidence.
        let evidenced = live.is_some_and(|live| {
            live.phase == Phase::Recording && live.transcript_evidence_recent()
        });
        match live {
            Some(l) if l.start_failed && s.hex_start_was_unidentified() => Self::Unidentified,
            Some(l) if l.start_failed => Self::StartFailed,
            Some(_) if observed => Self::Recording,
            Some(live)
                if live
                    .session
                    .as_ref()
                    .is_some_and(|m| m.phase == SavedPhase::Ended) =>
            {
                Self::Ended
            }
            Some(live) if live.phase == Phase::Paused => Self::Paused,
            Some(live) if live.phase == Phase::Making => Self::Stopped,
            Some(_) if s.native_paused() => Self::Paused,
            Some(_)
                if s.native_live_snapshot().is_some_and(|live| {
                    matches!(
                        live.live,
                        sidenote_recorder::watcher::LiveStatus::Recording { .. }
                    )
                }) =>
            {
                Self::Recording
            }
            Some(_)
                if s.native_live_snapshot().is_some_and(|live| {
                    matches!(
                        live.live,
                        sidenote_recorder::watcher::LiveStatus::Transcribing
                    )
                }) =>
            {
                Self::Stopped
            }
            Some(live)
                if live.phase == Phase::Recording
                    && (!s.hex_running() || !live.owns_observation(s))
                    && !evidenced =>
            {
                Self::Unknown
            }
            _ if s.hex_status_unknown() && !evidenced => Self::Unknown,
            Some(live) if live.phase == Phase::Starting => Self::Starting,
            _ if (starting && !observed) || s.hex_has_starting_target() => Self::Starting,
            _ if s.native_live_snapshot().is_some_and(|live| {
                matches!(live.live, sidenote_recorder::watcher::LiveStatus::Starting)
            }) =>
            {
                Self::Starting
            }
            _ => Self::Recording,
        }
    }

    pub(in crate::ui) fn label(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Recording => "Recording",
            Self::Paused => "Paused",
            Self::Unknown => "Checking the recording\u{2026}",
            Self::Ended => "Ended",
            Self::Stopped => "Recording stopped",
            Self::StartFailed => "Recording did not start",
            Self::Unidentified => "Recording could not be linked",
        }
    }
}

impl Live {
    pub(in crate::ui) fn owns_observation(&self, s: &State) -> bool {
        let Some(part) = self.session.as_ref().and_then(|m| m.parts.last()) else {
            return true;
        };
        match hex::recording_id(s).filter(|id| !id.is_empty()) {
            Some(id) => id == part.id,
            None => {
                let tolerance = if self.audio_recovered_part.as_deref() == Some(part.id.as_str()) {
                    RECOVERY_START_TOLERANCE_MS
                } else {
                    STOP_START_TOLERANCE_MS
                };
                hex::recording_start_ms(s)
                    .is_some_and(|start| start.abs_diff(part.started_ms) <= tolerance)
            }
        }
    }
}

fn session(s: &State) -> Option<meeting_parts::Meeting> {
    s.live
        .as_ref()
        .and_then(|l| l.session.as_ref())
        .filter(|m| s.selected.as_ref().is_none_or(|id| id == &m.id))
        .cloned()
        .or_else(|| {
            s.selected
                .as_deref()
                .and_then(|id| meeting_parts::read(&core::state_dir(), id).ok().flatten())
        })
}
/// Whether `pane` mounts the live page's Ask bar, which carries the
/// recording nub: it stays while the transcript finishes, except on the page
/// that asks to save notes first. While Making it needs a focused question or
/// a session already on disk.
pub(in crate::ui) fn live_ask_bar_mounted(s: &State) -> bool {
    let saving_first =
        s.hex_stop_pending() && s.live.as_ref().is_some_and(|live| live.close_failed);
    !saving_first
        && (s.live.as_ref().map_or(Phase::Recording, |live| live.phase) != Phase::Making
            || s.question.focused
            || s.live.as_ref().is_some_and(|live| live.session.is_some()))
}
fn shown_meeting_id(s: &State) -> Option<String> {
    s.selected.clone().or_else(|| {
        s.live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .map(|m| m.id.clone())
    })
}

fn meeting_views(
    s: &State,
) -> (
    meeting_state::MeetingView,
    Option<meeting_state::MeetingView>,
) {
    let id = shown_meeting_id(s);
    let shown = meeting_state::derive(s, id.as_deref());
    let other = meeting_state::elsewhere(s, shown.id.as_deref());
    (shown, other)
}

fn page_controls(
    s: &State,
    shown: &meeting_state::MeetingView,
    elsewhere: Option<&meeting_state::MeetingView>,
) -> Vec<meeting_state::Control> {
    let mut controls = meeting_state::controls(shown, elsewhere);
    if matches!(
        shown.state,
        meeting_state::MeetingState::Idle
            | meeting_state::MeetingState::NotesReady { stale: false }
    ) && let Some(id) = &shown.id
        && s.meetings
            .iter()
            .any(|m| &m.id == id && crate::ui::meeting::reading::saved_generate_offered(s, m))
    {
        controls.push(meeting_state::Control::Generate(id.clone()));
    }
    controls
}

fn generate_control_blocked(s: &State, control: &meeting_state::Control) -> bool {
    let meeting_state::Control::Generate(id) = control else {
        return false;
    };
    if s.notes_blocked_by_parts(id)
        || s.current().is_some_and(|m| {
            &m.id == id && crate::ui::meeting::transcribe_again::notes_blocked(s, m)
        })
    {
        return true;
    }
    if let Some(saved) = s.meetings.iter().find(|m| &m.id == id)
        && (saved.device.is_some()
            || s.selected.as_ref() == Some(id)
                && crate::ui::meeting::reading::banner_generates(s, saved))
    {
        return true;
    }
    s.on_live()
        && session(s).is_some_and(|session| session.id == *id)
        && super::live_banner(s, crate::ui::theme::palette(false))
            .is_some_and(|banner| banner.generates)
}

fn control_status(s: &State, view: &meeting_state::MeetingView) -> RecordingStatus {
    match view.state {
        meeting_state::MeetingState::Starting => RecordingStatus::Starting,
        meeting_state::MeetingState::Recording => {
            let live_matches = s.live.as_ref().is_some_and(|live| {
                live.session
                    .as_ref()
                    .is_some_and(|session| Some(&session.id) == view.id.as_ref())
            });
            if live_matches
                && RecordingStatus::for_live(s, s.live.as_ref()) == RecordingStatus::Unknown
            {
                RecordingStatus::Unknown
            } else {
                RecordingStatus::Recording
            }
        }
        _ => RecordingStatus::Paused,
    }
}

fn elapsed_text(view: &meeting_state::MeetingView) -> String {
    view.elapsed
        .map(|elapsed| stamp(elapsed.as_secs()))
        .unwrap_or_else(|| "—".into())
}

fn open_live_timer(s: &State, view: &meeting_state::MeetingView) -> pill::TimeTap {
    let open = !s.on_live()
        && s.live.as_ref().is_some_and(|live| {
            live.session.as_ref().map(|session| &session.id) == view.id.as_ref()
        });
    if open {
        pill::TimeTap::OpenLive
    } else {
        pill::TimeTap::KeepFocus
    }
}

/// The capsule's logo without the button's own fill and edge, so the capsule
/// reads as one shape inside the Ask bar. Its hover follows the capsule's end.
fn flat_logo(logo: El) -> El {
    const END: f32 = crate::ui::kit::tokens::Radius::LIVE_PILL;
    logo.fill(rune::Color::TRANSPARENT)
        .border(0.0, rune::Color::TRANSPARENT)
        .corners([END, 0.0, 0.0, END])
}

const STEP: Easing = Easing::Steps(1, StepPosition::End);

const WAVE_FPS: f32 = 25.0;
const WAVE_STEP: f64 = 1.0 / WAVE_FPS as f64;
const WAVE_CYCLE: f64 = frame_time(pill::WAVE_FRAME_COUNT);

const fn frame_time(i: usize) -> f64 {
    (i as f64) * WAVE_STEP
}

/// Both sides of a handoff use the same 40 ms interval so Rune rounds
/// their step progress identically, including the last-to-first handoff.
const fn wave_beats(i: usize) -> [Beat; 5] {
    let off = Beat::new(WAVE_CYCLE).opacity(0.0).easing(STEP);
    if i == 0 {
        [
            Beat::new(0.0).opacity(1.0),
            Beat::new(frame_time(1)).opacity(0.0).easing(STEP),
            Beat::new(frame_time(pill::WAVE_FRAME_COUNT - 1)).opacity(0.0),
            Beat::new(WAVE_CYCLE).opacity(1.0).easing(STEP),
            off,
        ]
    } else {
        [
            Beat::new(0.0).opacity(0.0),
            Beat::new(frame_time(i - 1)).opacity(0.0),
            Beat::new(frame_time(i)).opacity(1.0).easing(STEP),
            Beat::new(frame_time(i + 1)).opacity(0.0).easing(STEP),
            off,
        ]
    }
}

const fn build_wave_beats() -> [[Beat; 5]; pill::WAVE_FRAME_COUNT] {
    let mut table = [wave_beats(0); pill::WAVE_FRAME_COUNT];
    let mut i = 1;
    while i < pill::WAVE_FRAME_COUNT {
        table[i] = wave_beats(i);
        i += 1;
    }
    table
}

static WAVE_FRAME_BEATS: [[Beat; 5]; pill::WAVE_FRAME_COUNT] = build_wave_beats();

fn wave_sequence(i: usize) -> Sequence {
    let start = usize::from(i == 1);
    let end = if i == 0 || i == pill::WAVE_FRAME_COUNT - 1 {
        4
    } else {
        5
    };
    Sequence::new(&WAVE_FRAME_BEATS[i][start..end])
        .repeating()
        .fps(WAVE_FPS)
}

const TIP_PULSE: &[Beat] = &[
    Beat::new(0.0).opacity(0.55),
    Beat::new(0.72).opacity(1.0).easing(Easing::EASE_IN_OUT),
    Beat::new(2.4).opacity(0.55).easing(Easing::EASE_IN_OUT),
];

/// The recording mark on its own keyed layer so only the wave frames travel
/// across the benchmark 2.4 s cycle while the capsule, hover surface, and focus
/// ring hold still. Reduced motion and `Unknown` hold frame 0.
fn wave_graphic(p: Palette, status: RecordingStatus, reduced_motion: bool) -> El {
    if !matches!(
        status,
        RecordingStatus::Recording | RecordingStatus::Unknown
    ) {
        return pill::held_logo(p, status).a11y_hidden().inert();
    }
    let animate = status == RecordingStatus::Recording && !reduced_motion;
    let mut wave = el()
        .key("recording-pill-wave-motion")
        .size(pill::MARK_SIZE, pill::MARK_SIZE)
        .a11y_hidden()
        .inert();
    if animate {
        for i in 0..pill::WAVE_FRAME_COUNT {
            let icon = pill::wave_frame(i, p, status)
                .sequence(wave_sequence(i))
                .absolute(0.0, 0.0);
            wave = wave.child(icon);
        }
    } else {
        wave = wave.child(pill::wave_icon(p, status).absolute(0.0, 0.0));
    }
    let tip = pill::tip_icon(p, status);
    let tip = if animate {
        tip.sequence(Sequence::new(TIP_PULSE).repeating().fps(WAVE_FPS))
    } else {
        tip
    };
    el().size(Size::LIVE_PILL, Size::LIVE_PILL)
        .a11y_hidden()
        .inert()
        .child(
            el().key("recording-pill-mark")
                .size(pill::MARK_SIZE, pill::MARK_SIZE)
                .a11y_hidden()
                .inert()
                .child(wave.absolute(0.0, 0.0))
                .child(tip.absolute(0.0, 0.0))
                .absolute(pill::LEADING, (Size::LIVE_PILL - pill::MARK_SIZE) / 2.0),
        )
}

/// [`pill::logo`]'s pause button: shows the wave at rest and swaps to filled
/// pause bars in the same space when pointing at the capsule.
fn pause_logo(p: Palette, status: RecordingStatus, reduced_motion: bool) -> El {
    let graphic = wave_graphic(p, status, reduced_motion)
        .group_opacity(1.0, 0.0)
        .absolute(0.0, (pill::CAPSULE_HEIGHT - Size::LIVE_PILL) / 2.0);
    let hover_pause = pill::pause_bars(p).group_opacity(0.0, 1.0).absolute(
        pill::LEADING,
        (pill::CAPSULE_HEIGHT - pill::MARK_SIZE) / 2.0,
    );
    button("", "meeting-pause", ButtonRole::Ghost, p)
        .size(Size::LIVE_PILL, pill::CAPSULE_HEIGHT)
        .px(Space::X0)
        .label("Pause recording")
        .help("Pause")
        .help_above()
        .child(graphic)
        .child(hover_pause)
}

fn pause_capsule(s: &State, p: Palette, view: &meeting_state::MeetingView, id: String) -> El {
    let status = control_status(s, view);
    let reduced = s.ask_settings.reduced_motion.get();
    let wire_id = crate::ui::hex::recording_id(s);
    let start_ms = crate::ui::hex::recording_start_ms(s);
    let pause = flat_logo(pause_logo(p, status, reduced)).focus_return("live-title");
    let unavailable = if s.native_backend_owns() {
        super::super::hex::stop_blocked(s)
    } else {
        super::super::hex::stop_blocked(s).filter(|_| !s.hex_running() && !s.hex_recording())
    };
    let pause = if status == RecordingStatus::Unknown {
        pause.description(RecordingStatus::Unknown.label())
    } else {
        pause
    };
    let pause = if let Some(reason) = unavailable {
        pause.help_row(reason).button_disabled(true)
    } else {
        let rendered_id = (!id.is_empty()).then(|| id.clone());
        pause
            .button_disabled(view.busy)
            .on_press(move |s: &mut State| {
                s.meeting_pause_for(rendered_id.as_deref(), wire_id.clone(), start_ms);
            })
    };
    pill::view(
        p,
        status,
        elapsed_text(view),
        pause,
        open_live_timer(s, view),
    )
    .hover_group()
}

fn resume_capsule(
    s: &State,
    p: Palette,
    view: &meeting_state::MeetingView,
    elsewhere: Option<&meeting_state::MeetingView>,
    id: String,
) -> El {
    let another_records = elsewhere.is_some_and(|other| {
        matches!(
            other.state,
            meeting_state::MeetingState::Recording | meeting_state::MeetingState::Starting
        )
    });
    let resume = flat_logo(pill::logo(p, true, RecordingStatus::Paused));
    let can_resume = !another_records && !view.busy;
    let resume = if another_records {
        resume
            .help_row("Another meeting is recording")
            .button_disabled(true)
    } else {
        let rendered_id = id.clone();
        resume
            .button_disabled(view.busy)
            .on_press(move |s: &mut State| {
                if let Some(live) = s.live.as_mut() {
                    live.generate_refused = None;
                }
                s.meeting_resume_for(Some(rendered_id.as_str()));
            })
    };
    let tap = match open_live_timer(s, view) {
        pill::TimeTap::KeepFocus if can_resume => pill::TimeTap::Resume(id),
        other => other,
    };
    pill::view(p, RecordingStatus::Paused, elapsed_text(view), resume, tap)
}

fn held_capsule(s: &State, p: Palette, view: &meeting_state::MeetingView) -> El {
    let status = if s.hex_stop_pending() {
        RecordingStatus::Paused
    } else {
        control_status(s, view)
    };
    let capsule = pill::view(
        p,
        status,
        elapsed_text(view),
        wave_graphic(p, status, s.ask_settings.reduced_motion.get()),
        open_live_timer(s, view),
    );
    if status == RecordingStatus::Unknown {
        capsule
            .label(RecordingStatus::Unknown.label())
            .help(RecordingStatus::Unknown.label())
            .help_above()
    } else {
        capsule
    }
}

fn writing_capsule(s: &State, p: Palette, view: &meeting_state::MeetingView) -> El {
    held_capsule(s, p, view).label(format!("Recorded {}, writing notes", elapsed_text(view)))
}

fn start_capsule(p: Palette) -> El {
    pill::logo_only(
        pill::start_logo(p)
            .fill(rune::Color::TRANSPARENT)
            .border(0.0, rune::Color::TRANSPARENT)
            .on_press(|s: &mut State| s.new_meeting()),
        p,
    )
}

fn elsewhere_capsule(
    p: Palette,
    view: &meeting_state::MeetingView,
    id: String,
    reduced_motion: bool,
) -> El {
    use crate::ui::widgets::pressable;
    let starting = view.state == meeting_state::MeetingState::Starting;
    let is_recording = matches!(
        view.state,
        meeting_state::MeetingState::Recording | meeting_state::MeetingState::Starting
    );
    let status = match view.state {
        meeting_state::MeetingState::Starting => RecordingStatus::Starting,
        meeting_state::MeetingState::Recording => RecordingStatus::Recording,
        _ => RecordingStatus::Paused,
    };
    let elapsed = if starting {
        "Starting".into()
    } else {
        elapsed_text(view)
    };
    let open_id = id.clone();
    pressable(row().child(pill::view(
        p,
        status,
        elapsed,
        wave_graphic(p, status, reduced_motion),
        pill::TimeTap::PassThrough,
    )))
    .key("recording-elsewhere-pill")
    .label("Open the active meeting")
    .help("Open the active meeting")
    .help_above()
    .focus_ring(2.0, 2.0, p.accent)
    .transition(Transition::none())
    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
        let owns_live = s
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|session| session.id == open_id);
        if owns_live || (is_recording && s.live.is_none() && s.hex_can_adopt_live()) {
            s.open_live();
        } else {
            s.select(&open_id, tx);
        }
    })
}

fn foreign_stop_shown(s: &State, shown: &meeting_state::MeetingView) -> bool {
    let adopted = s
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .is_some_and(|m| !m.parts.is_empty());
    if !s.on_live()
        || shown.state == meeting_state::MeetingState::Recording
        || (shown.state == meeting_state::MeetingState::Starting && adopted)
        || (!s.hex_recording() && !s.native_recording_active())
    {
        return false;
    }
    if let Some(active) = crate::ui::hex::recording_id(s).filter(|id| !id.is_empty()) {
        let live_owns = s
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|m| {
                m.pending_start_id.as_deref() == Some(active.as_str())
                    || m.parts.iter().any(|part| part.id == active)
            });
        if live_owns {
            return false;
        }
        return !matches!(
            meeting_parts::owner(&core::state_dir(), &active),
            Ok(Some(_))
        );
    }
    !s.live
        .as_ref()
        .is_some_and(|live| live.session.is_some() && live.owns_observation(s))
}

pub(in crate::ui) fn parts_control(s: &State, p: Palette) -> Option<El> {
    use crate::ui::{
        icons,
        widgets::{ButtonRole, icon_button},
    };
    let (shown, elsewhere) = meeting_views(s);
    let controls = page_controls(s, &shown, elsewhere.as_ref());
    let foreign_stop = foreign_stop_shown(s, &shown);
    let icons_only = matches!(
        shown.state,
        meeting_state::MeetingState::Recording | meeting_state::MeetingState::Paused
    );
    let compact = s.app_w.get() - crate::ui::nav::width(s) < 600.0;
    let mut control = row()
        .key("meeting-recording-control")
        .items_center()
        .gap(8.0)
        .mr(if icons_only && compact { 8.0 } else { 0.0 });
    let mut visible = false;
    let mut shown_capsule = None;
    let mut other_capsule = None;
    let mut extra_controls = Vec::new();
    for item in controls {
        match item {
            meeting_state::Control::StartingPill => {
                let status = control_status(s, &shown);
                shown_capsule = Some(pill::view(
                    p,
                    status,
                    "Starting".into(),
                    pill::held_logo(p, status),
                    open_live_timer(s, &shown),
                ));
            }
            meeting_state::Control::Pause(_) if s.on_live() && s.hex_stop_pending() => {
                shown_capsule = Some(held_capsule(s, p, &shown));
            }
            meeting_state::Control::Pause(id) => {
                shown_capsule = Some(pause_capsule(s, p, &shown, id));
            }
            meeting_state::Control::Resume(id) => {
                shown_capsule = Some(resume_capsule(s, p, &shown, elsewhere.as_ref(), id));
            }
            meeting_state::Control::Held => {
                if shown.state == meeting_state::MeetingState::Idle {
                    if s.on_live() && !foreign_stop {
                        shown_capsule = Some(start_capsule(p));
                    }
                } else {
                    shown_capsule = Some(held_capsule(s, p, &shown));
                }
            }
            meeting_state::Control::WritingNotes => {
                if shown.elapsed.is_some_and(|elapsed| !elapsed.is_zero()) {
                    shown_capsule = Some(writing_capsule(s, p, &shown));
                }
            }
            meeting_state::Control::OpenElsewhere(id) => {
                if let Some(other) = elsewhere
                    .as_ref()
                    .filter(|other| other.id.as_deref() == Some(id.as_str()))
                {
                    other_capsule = Some(elsewhere_capsule(
                        p,
                        other,
                        id,
                        s.ask_settings.reduced_motion.get(),
                    ));
                }
            }
            item @ (meeting_state::Control::Generate(_) | meeting_state::Control::Update(_))
                if s.ask_hidden && !s.on_live() =>
            {
                if !generate_control_blocked(s, &item) {
                    extra_controls.push(generate_button(p, &shown, &item));
                }
            }
            meeting_state::Control::Generate(_) | meeting_state::Control::Update(_) => {}
        }
    }
    let single_capsule = match (shown_capsule, other_capsule) {
        (Some(own), Some(other)) => {
            let shown_capturing = matches!(
                shown.state,
                meeting_state::MeetingState::Recording | meeting_state::MeetingState::Starting
            );
            let other_capturing = elsewhere.as_ref().is_some_and(|view| {
                matches!(
                    view.state,
                    meeting_state::MeetingState::Recording | meeting_state::MeetingState::Starting
                )
            });
            let on_meeting = s.selected.is_some() || s.on_live();
            if shown_capturing
                || (!other_capturing
                    && (shown.state == meeting_state::MeetingState::Generating
                        || (shown.state == meeting_state::MeetingState::Paused && on_meeting)))
            {
                Some(own)
            } else {
                Some(other)
            }
        }
        (Some(own), None) => Some(own),
        (None, Some(other)) => Some(other),
        (None, None) => None,
    };
    if let Some(capsule) = single_capsule {
        control = control.child(capsule);
        visible = true;
    }
    for extra in extra_controls {
        control = control.child(extra);
        visible = true;
    }
    if foreign_stop {
        let wire_id = crate::ui::hex::recording_id(s);
        let start_ms = crate::ui::hex::recording_start_ms(s);
        let stop = if compact {
            icon_button(&icons::STOP, "Stop", "hex-stop", ButtonRole::Ghost, p)
                .size(DOCK_BUTTON, DOCK_BUTTON)
                .help_above()
        } else {
            quiet_button("Stop", "hex-stop", p).h(DOCK_BUTTON)
        };
        let stop = if super::super::hex::stop_blocked(s).is_some() {
            stop.button_disabled(true)
        } else {
            stop.on_press(move |s: &mut State| {
                s.hex_stop_observed(wire_id.clone(), start_ms);
            })
        };
        control = control.child(stop);
        visible = true;
    }
    visible.then_some(control)
}

fn next_step(s: &State) -> Option<(meeting_state::MeetingView, meeting_state::Control)> {
    let (shown, elsewhere) = meeting_views(s);
    page_controls(s, &shown, elsewhere.as_ref())
        .into_iter()
        .find_map(|control| {
            if matches!(
                control,
                meeting_state::Control::Generate(_) | meeting_state::Control::Update(_)
            ) && !generate_control_blocked(s, &control)
            {
                Some((shown.clone(), control))
            } else {
                None
            }
        })
}

/// The meeting whose next step the pill offers, ignoring where Ask leaves room
/// for it.
fn generate_meeting_eligible(
    s: &State,
) -> Option<(meeting_state::MeetingView, meeting_state::Control)> {
    next_step(s)
}

/// The meeting whose next step the floating pill offers, when that pill should
/// float: never while the Ask card, its answer thread, an Ask models alert or
/// the fallback notice covers the space above the bar (a hidden Ask does not).
fn generate_meeting(s: &State) -> Option<(meeting_state::MeetingView, meeting_state::Control)> {
    let above_dock = !s.ask_hidden
        && (crate::ui::ask::card_open(s)
            || s.runner_error.is_some()
            || s.ask_settings.fallback_notice.is_some());
    if above_dock || crate::ui::ask::thread_shown(s) {
        return None;
    }
    generate_meeting_eligible(s)
}

/// Whether the next-step pill floats above the Ask bar on the live page.
pub(in crate::ui) fn generate_pill_shown(s: &State) -> bool {
    s.on_live() && generate_meeting(s).is_some()
}

/// The next-step pill floating above the Ask bar on the live page.
pub(in crate::ui) fn generate_pill(s: &State, p: Palette) -> Option<El> {
    let (m, control) = generate_meeting(s)?;
    Some(generate_button(p, &m, &control))
}

/// The next-step pill drawn inside the Ask stack, above the thread and every
/// other panel the dock draws. On the live page it yields to the floating pill;
/// saved pages have no floating mount, so the stack always carries it.
pub(in crate::ui) fn generate_pill_in_stack(s: &State, p: Palette) -> Option<El> {
    if s.ask_hidden || (s.on_live() && generate_meeting(s).is_some()) {
        return None;
    }
    let (m, control) = generate_meeting_eligible(s)?;
    Some(generate_button(p, &m, &control))
}

fn generate_button(
    p: Palette,
    view: &meeting_state::MeetingView,
    control: &meeting_state::Control,
) -> El {
    use crate::ui::{icons, widgets::pressable};
    let (label, id) = match control {
        meeting_state::Control::Generate(id) => ("Generate notes", id),
        meeting_state::Control::Update(id) => ("Update notes", id),
        _ => unreachable!("next-step control"),
    };
    let ink = p.button_ink;
    let rendered_id = id.clone();
    pressable(
        crate::ui::kit::live_pill::next_step_pill(
            [
                icons::draw(&icons::SUMMARY, icons::INLINE, ink)
                    .key("meeting-generate-icon")
                    .a11y_hidden(),
                icons::styled(label, roles::CONTROL.bold().style(), ink).max_lines(1),
            ],
            p,
        )
        .px(14.0)
        .gap(6.0)
        .center()
        .fill(p.button_fill)
        .shadow(4.0, 18.0, p.shadow),
    )
    .key("meeting-generate")
    .label(label)
    .help(label)
    .hover(p.button_primary_hover)
    .press(p.button_primary_pressed)
    .focus_ring(2.0, 2.0, p.accent)
    .button_disabled(view.busy)
    .on_press(move |s: &mut State| generate_pressed(s, &rendered_id))
}

/// Asks for the notes. On the live page a refusal stays beside the meeting's
/// status instead of crossing the window as a banner.
fn generate_pressed(s: &mut State, id: &str) {
    let earlier = s.hex.error;
    s.meeting_generate_for(id);
    if !s.on_live() {
        return;
    }
    let refused = s.hex.notes_error.remove(id).or_else(|| {
        s.hex
            .error
            .take_if(|error| Some(*error) != earlier && *error != hex::stop::FINISHING)
    });
    if let Some(live) = s.live.as_mut() {
        live.generate_refused = refused;
    }
}

/// Why the last Generate press on this page was refused, while it still applies.
pub(super) fn generate_refused(s: &State, p: Palette) -> Option<El> {
    let refused = s.live.as_ref()?.generate_refused?;
    next_step(s)?;
    Some(
        roles::SMALL
            .wrap(refused, p.warn)
            .key("live-generate-refused")
            .role("alert"),
    )
}

pub(in crate::ui) fn status(s: &State, p: Palette) -> Option<El> {
    let (shown, elsewhere) = meeting_views(s);
    let controls = meeting_state::controls(&shown, elsewhere.as_ref());
    if controls
        .iter()
        .any(|control| matches!(control, meeting_state::Control::WritingNotes))
    {
        let label = shown
            .id
            .as_deref()
            .and_then(|id| s.ai_notes.jobs.get(id))
            .filter(|job| matches!(job.state, JobState::Queued | JobState::Running))
            .map(crate::ui::notes_status::job_label)
            .unwrap_or_else(|| crate::ui::notes_status::label(&JobState::Running));
        return Some(
            roles::SMALL
                .wrap(label, p.soft)
                .key("meeting-writing-notes")
                .role("status"),
        );
    }
    let m = session(s)?;
    if m.phase == SavedPhase::Ended {
        return (s.on_live() && m.terminal_reason == Some(TerminalReason::EndedInHex)).then(|| {
            roles::SMALL
                .wrap("Recording ended outside Sidenote.", p.soft)
                .key("meeting-ended-in-hex")
        });
    }
    if !matches!(
        shown.state,
        meeting_state::MeetingState::Paused | meeting_state::MeetingState::NotesReady { .. }
    ) {
        return None;
    }
    let elapsed = shown
        .elapsed
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_else(|| m.elapsed_ms() / 1000);
    let mut c = col().gap(8.0).child(
        roles::META
            .line(
                format!("Paused \u{00b7} {} recorded", stamp(elapsed)),
                p.soft,
            )
            .key("meeting-recorded-time"),
    );
    if s.hex_finishing_transcript(&m.id) {
        c = c.child(
            roles::SMALL
                .wrap(hex::stop::FINISHING, p.soft)
                .key("meeting-finishing-transcript")
                .role("status"),
        );
    } else if s.hex_finishing_failed(&m.id) {
        c = c.child(super::finishing_failed_notice(s, p));
    }
    if matches!(
        shown.state,
        meeting_state::MeetingState::NotesReady { stale: true }
    ) || m.stale()
    {
        c = c.child(
            roles::SMALL
                .wrap("New audio since these notes", p.soft)
                .key("meeting-notes-stale"),
        );
    }
    Some(c)
}

/// The live page's one status line: the most recent activity, with the recorded
/// time after it when known, in a slot that is one line high in every phase.
pub(in crate::ui) fn live_status_line(s: &State, p: Palette) -> El {
    let (shown, elsewhere) = meeting_views(s);
    let controls = meeting_state::controls(&shown, elsewhere.as_ref());
    let live_session = session(s);
    let elapsed = shown
        .elapsed
        .map(|elapsed| elapsed.as_secs())
        .or_else(|| live_session.as_ref().map(|m| m.elapsed_ms() / 1000));
    let with_time = |text: &str| match elapsed {
        Some(seconds) if seconds > 0 => {
            format!("{text} \u{b7} {} recorded", stamp(seconds))
        }
        _ => text.to_owned(),
    };
    let id = shown.id.as_deref();
    let text = if id.is_some_and(|id| s.hex_finishing_failed(id)) {
        Some(
            roles::SMALL
                .wrap(hex::stop::FINISHING_FAILED, p.warn)
                .key("meeting-finishing-failed")
                .role("alert"),
        )
    } else if s.on_live()
        && live_session.as_ref().is_some_and(|m| {
            m.phase == SavedPhase::Ended && m.terminal_reason == Some(TerminalReason::EndedInHex)
        })
    {
        Some(
            roles::SMALL
                .wrap("Recording ended outside Sidenote.", p.soft)
                .key("meeting-ended-in-hex")
                .role("status"),
        )
    } else if id.is_some_and(|id| s.hex_finishing_transcript(id)) {
        Some(
            roles::SMALL
                .wrap(with_time(hex::stop::FINISHING), p.soft)
                .key("meeting-finishing-transcript")
                .role("status"),
        )
    } else if controls
        .iter()
        .any(|control| matches!(control, meeting_state::Control::WritingNotes))
    {
        let label = id
            .and_then(|id| s.ai_notes.jobs.get(id))
            .filter(|job| matches!(job.state, JobState::Queued | JobState::Running))
            .map(crate::ui::notes_status::job_label)
            .unwrap_or_else(|| {
                if id.is_some_and(|id| s.pending_notes_submissions.contains_key(id)) {
                    "Preparing notes\u{2026}"
                } else {
                    crate::ui::notes_status::label(&JobState::Running)
                }
            });
        Some(
            roles::SMALL
                .wrap(with_time(label), p.soft)
                .key("meeting-writing-notes")
                .role("status"),
        )
    } else if live_session.as_ref().is_some_and(|m| m.stale())
        && matches!(
            shown.state,
            meeting_state::MeetingState::Paused | meeting_state::MeetingState::NotesReady { .. }
        )
    {
        Some(
            roles::SMALL
                .wrap("New audio since these notes", p.soft)
                .key("meeting-notes-stale"),
        )
    } else {
        match shown.state {
            meeting_state::MeetingState::Recording if s.on_live() && s.microphone_silent() => Some(
                roles::SMALL
                    .wrap(with_time("Microphone is silent"), p.warn)
                    .key("live-microphone-silent")
                    .role("status"),
            ),
            meeting_state::MeetingState::Recording if s.on_live() && s.computer_silent() => Some(
                roles::SMALL
                    .wrap(with_time(COMPUTER_SILENT), p.warn)
                    .key("live-computer-silent")
                    .role("status"),
            ),
            meeting_state::MeetingState::Recording => None,
            meeting_state::MeetingState::Paused => Some(
                roles::SMALL
                    .wrap(with_time("Paused"), p.soft)
                    .key("meeting-recorded-time"),
            ),
            meeting_state::MeetingState::Ended => Some(
                roles::SMALL
                    .wrap(with_time("Recording stopped"), p.soft)
                    .key("live-status-text")
                    .role("status"),
            ),
            _ => None,
        }
    };
    col()
        .key("live-status")
        .w_full()
        .min_h(roles::SMALL.lh)
        .children(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Event::Hex, isolated_process, nav, theme, view};
    use rune::{Env, Runtime, text::TextSystem};

    #[test]
    fn live_scene_recording_pill_uses_the_scene_clock() {
        const TEST: &str =
            "ui::live::recording_control::tests::live_scene_recording_pill_uses_the_scene_clock";
        if isolated_process::run("SIDENOTE_LIVE_SCENE_CLOCK_TEST", TEST, |state| {
            std::fs::write(
                state.join("hex-fixture.json"),
                include_str!("../../../tools/ui-fixtures/hex.json"),
            )
            .unwrap();
        }) {
            return;
        }
        let spec = crate::ui::spec();
        let scenes = ["u2-recording", "live-panel", "ask-in-meeting"].map(|scene| {
            spec.scenes
                .iter()
                .find(|(name, _)| *name == scene)
                .unwrap_or_else(|| panic!("{scene} is not registered"))
                .1
        });
        let render = |scene: fn(&mut State)| {
            let mut s = State::new();
            scene(&mut s);
            let scene_now = s
                .live
                .as_ref()
                .expect("the scene has a live page")
                .wall_now();
            let recording = s
                .hex
                .status
                .as_mut()
                .and_then(|status| status.as_mut().ok())
                .and_then(|status| status.recording.as_mut())
                .expect("the scene has a Hex recording");
            recording.since =
                Some(std::time::SystemTime::from(scene_now) - Duration::from_secs(754));
            recording.elapsed_seconds = None;
            let mut rt = Runtime::with_text(
                s,
                view,
                (1320.0, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            let clock = crate::ui::hex::recording_clock(&rt.state);
            let palette = theme::palette(false);
            let indicator = crate::ui::hex::short_status(&rt.state, palette).1;
            rt.frame(0.0);
            let elements = rt.elements();
            let chip = elements
                .iter()
                .find(|element| element.key.as_deref() == Some("recording-pill-time"))
                .and_then(|element| element.text.clone());
            let title = elements
                .iter()
                .find(|element| element.key.as_deref() == Some("recording-open"))
                .and_then(|element| element.label.clone());
            let header = elements
                .iter()
                .find(|element| element.key.as_deref() == Some("live-recording-clock"))
                .and_then(|element| element.text.clone());
            (chip, title, header, clock, indicator)
        };
        let rendered: Vec<_> = scenes.into_iter().map(|scene| render(scene)).collect();
        for (_, _, _, clock, indicator) in &rendered {
            assert_eq!(clock.as_deref(), Some("12:34"));
            assert!(
                indicator.contains("12:34"),
                "the indicator must use the scene clock, not wall time: {indicator:?}"
            );
        }
        let expected = vec![
            (
                Some("12:34".into()),
                None,
                None,
                Some("12:34".into()),
                "Recording 12:34".into(),
            ),
            (
                Some("12:34".into()),
                None,
                None,
                Some("12:34".into()),
                "Recording 12:34".into(),
            ),
            (
                Some("12:34".into()),
                None,
                None,
                Some("12:34".into()),
                "Recording 12:34".into(),
            ),
        ];
        assert_eq!(
            rendered, expected,
            "the scene clocks must use their fixed values, not wall time"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn live_document_uses_the_shared_shell_and_keeps_ask_at_the_bottom() {
        let _scoped = crate::test_paths::scoped();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.live = Some(Live::scene(Phase::Recording, None));
        state.live_open = true;
        assert!(state.on_live());
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        for phase in [Phase::Recording, Phase::Paused] {
            let recording = phase == Phase::Recording;
            rt.update(|s, _| {
                super::super::parts_scene(s, if recording { "recording" } else { "paused" });
                s.hex.status =
                    recording.then(|| Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
            });
            let sizes = [900.0, 480.0].into_iter().flat_map(|height| {
                [1320.0, 900.0, 820.0, 640.0, 360.0].map(|width| (width, height))
            });
            for (width, height) in sizes {
                rt.set_viewport((width, height), 1.0);
                for open in [false, true] {
                    rt.update(|s, _| {
                        s.sidebar_open.set(open);
                        s.drawer_open.set(open && width < 820.0);
                        s.live.as_mut().unwrap().tab = LiveTab::Notes;
                    });
                    rt.settle_all();
                    rt.frame(0.0);
                    let rect = |key| {
                        rt.presented(key)
                            .unwrap_or_else(|| panic!("missing {key}"))
                            .0
                    };
                    let pane = rect("live-pane");
                    let header = rect("screen-header");
                    let ask = rect("ask-pill");
                    let notes = rect("live-notes");
                    let context = format!("{phase:?} at {width}x{height} with sidebar open={open}");
                    assert_eq!(
                        rt.state.sidebar_docked(),
                        open && width >= 820.0,
                        "{context}"
                    );
                    assert_eq!(pane[2], width - nav::width(&rt.state), "{context}");
                    let pane_w = pane[2];
                    let wide = pane_w >= 1040.0;
                    let strip = pane_w >= 704.0;
                    let side = if strip {
                        0.0
                    } else {
                        16.0f32.max((pane_w - 640.0) / 2.0)
                    };
                    let column_w = if strip {
                        640.0
                    } else {
                        (pane_w - 2.0 * side).max(0.0)
                    };
                    let lead = if pane_w < 600.0 || (!strip && side < 30.0) {
                        0.0
                    } else if wide {
                        ((pane_w - 1040.0) / 2.0 + 32.0).min(38.0)
                    } else if strip {
                        ((pane_w - 640.0) / 2.0).min(38.0)
                    } else {
                        side.min(38.0)
                    };
                    let rail_slot = 0.0;
                    let body_x = if strip {
                        pane[0] + (pane_w - 640.0) / 2.0
                    } else {
                        pane[0] + side
                    };
                    assert_eq!(header[0], body_x - lead, "{context}");
                    assert_eq!(header[2], column_w + lead, "{context}");
                    assert_eq!(notes[0], body_x, "{context}");
                    assert_eq!(notes[2], column_w, "{context}");
                    if strip {
                        let pane_center = pane[0] + pane_w / 2.0;
                        let notes_center = notes[0] + notes[2] / 2.0;
                        assert_eq!(
                            notes_center, pane_center,
                            "{context}: note column truly centred"
                        );
                    }
                    assert!(ask[2] <= (pane[2] - 32.0).min(640.0), "{context}");
                    assert!(rt.find("live-transcript-surface").is_none(), "{context}");
                    assert!(
                        (ask[0] + ask[2]
                            - (pane[0] + pane[2] / 2.0 + (pane[2] - 32.0).min(640.0) / 2.0
                                - rail_slot / 2.0))
                            .abs()
                            <= 1.0,
                        "{context}: ask {ask:?} pane {pane:?}"
                    );
                    if strip {
                        assert_eq!(ask[0], notes[0], "{context}: Ask bar shares left edge");
                        assert_eq!(ask[2], notes[2], "{context}: Ask bar shares right edge");
                    }
                    assert!(
                        (pane[1] + pane[3] - ask[1] - ask[3] - 20.0).abs() <= 1.0,
                        "{context}"
                    );
                    rt.update(|s, _| {
                        s.live.as_mut().unwrap().tab = LiveTab::Transcript;
                    });
                    rt.settle_all();
                    rt.frame(0.0);
                    let rect = |key| {
                        rt.presented(key)
                            .unwrap_or_else(|| panic!("missing {key}"))
                            .0
                    };
                    let surface = rect("live-transcript-surface");
                    let context = format!(
                        "{phase:?} transcript at {width}x{height} with sidebar open={open}"
                    );
                    assert_eq!(surface[0], header[0] + lead, "{context}");
                    assert!(surface[1] >= header[1] + header[3], "{context}");
                    assert!(rt.find("live-notes").is_none(), "{context}");
                    let surface_el = transcript_element(&rt, "live-transcript-surface");
                    assert!(!surface_el.path.contains("ask-overlay"), "{context}");
                    let ask = rect("ask-pill");
                    assert!(
                        (ask[0] + ask[2]
                            - (pane[0] + pane[2] / 2.0 + (pane[2] - 32.0).min(640.0) / 2.0
                                - rail_slot / 2.0))
                            .abs()
                            <= 1.0,
                        "{context}: ask {ask:?} pane {pane:?}"
                    );
                    assert!(
                        (pane[1] + pane[3] - ask[1] - ask[3] - 20.0).abs() <= 1.0,
                        "{context}"
                    );
                }
            }
        }
    }

    #[test]
    fn live_transcript_is_automatic_without_a_disclosure_at_minimum_size() {
        crate::test_paths::isolate();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.live = Some(Live::new(Phase::Recording, Default::default()));
        state.live_open = true;
        state.live_notes = TextEdit::new("An invented note.\n".repeat(80));
        state.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        let mut rt = Runtime::with_text(
            state,
            view,
            (360.0, 480.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("live-tx-empty").is_some());
        rt.update(|_, tx| tx.focus("ask-input", true));
        rt.frame(0.0);
        assert!(rt.state.question.focused);
        rt.key(rune::Key::Escape.into());
        rt.settle_all();
        rt.frame(0.0);
        assert!(!rt.state.question.focused);
        assert!(rt.find("live-tx-empty").is_some());

        rt.update(|s, _| {
            s.saved.messages.push(core::Message {
                role: "assistant".into(),
                text: "An earlier answer.\n\n".repeat(40),
                ..Default::default()
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let surface = transcript_element(&rt, "live-transcript-surface");
        assert!(!surface.path.contains("ask-overlay"));
        assert!(elements.iter().all(|e| {
            !matches!(
                e.key.as_deref(),
                Some("meeting-transcript" | "live-panel-hide")
            ) && !matches!(
                e.label.as_deref(),
                Some("Show transcript" | "Hide transcript")
            )
        }));
        for key in ["thread-scroll", "meeting-pause", "ask-input"] {
            assert!(
                elements
                    .iter()
                    .any(|e| e.key.as_deref() == Some(key) && e.visible[3] > 0.0),
                "{key} is out of reach"
            );
        }

        let answer = rt.state.saved.messages.clone();
        rt.update(|_, tx| tx.focus("ask-toggle", true));
        rt.frame(0.0);
        rt.key(rune::Key::Text(" ".into()).into());
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.thread_hidden);
        assert_eq!(rt.state.saved.messages, answer);
        rt.update(|_, tx| tx.scroll_to_bottom_instant("live-scroll"));
        settle_transcript(&mut rt);
        let elements = rt.elements();
        for key in [
            "live-tx-empty",
            "live-panel-note",
            "ask-toggle",
            "ask-input",
        ] {
            assert!(
                elements
                    .iter()
                    .any(|e| e.key.as_deref() == Some(key) && e.visible[3] > 0.0),
                "{key} is out of reach after hiding the answer"
            );
        }
    }

    #[test]
    fn empty_live_transcript_uses_the_motion_aware_loading_state() {
        crate::test_paths::isolate();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.live = Some(Live::scene(Phase::Recording, None).scene_feed(&[]));
        state.live_open = true;
        let mut rt = Runtime::with_text(
            state,
            view,
            (360.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        for reduced in [false, true] {
            rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
            rt.set_system_reduced_motion(reduced);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let panel = elements
                .iter()
                .find(|el| el.key.as_deref() == Some("live-transcript-surface"))
                .unwrap();
            let in_panel = |key| {
                elements
                    .iter()
                    .any(|el| el.key.as_deref() == Some(key) && el.path.starts_with(&panel.path))
            };
            assert!(in_panel("live-panel-note"));
            assert_eq!(in_panel("loading-spinner"), !reduced);
        }
    }

    fn settle_transcript(rt: &mut Runtime<State>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    /// Plays a second of real frames. `settle_all` sends a list that follows its end back to it,
    /// so it cannot be used once a reader has scrolled away.
    fn play_second(rt: &mut Runtime<State>) {
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn tabbed_live(lines: &[(u64, bool, &str)]) -> Runtime<State> {
        crate::test_paths::isolate();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.live = Some(Live::scene(Phase::Recording, None).scene_feed(lines));
        state.live_open = true;
        state.live_notes = TextEdit::new("An invented draft");
        let mut rt = Runtime::with_text(
            state,
            view,
            (900.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn live_page_opens_on_your_notes_without_the_transcript() {
        let rt = tabbed_live(&[(4, false, "Morning everyone, thanks for joining.")]);
        assert!(rt.find("live-view").is_some());
        assert!(rt.find("live-view-notes").is_some());
        assert!(rt.find("live-view-transcript").is_some());
        assert!(rt.find("live-notes-input").is_some());
        assert!(rt.find("live-transcript-surface").is_none());
        assert!(rt.find("live-tx-rows").is_none());
    }

    #[test]
    fn live_transcript_tab_shows_rows_without_the_editor() {
        let mut rt = tabbed_live(&[(4, false, "Morning everyone, thanks for joining.")]);
        click(&mut rt, "live-view-transcript");
        assert!(rt.find("live-notes-input").is_none());
        assert!(rt.find("live-transcript-surface").is_some());
        assert!(rt.find("live-tx-rows").is_some());
    }

    #[test]
    fn live_transcript_rows_are_flat_in_the_reading_column() {
        let mut rt = tabbed_live(&[(64, false, "Short body.")]);
        click(&mut rt, "live-view-transcript");
        for (width, dark) in [(1320.0, false), (360.0, true)] {
            rt.set_viewport((width, 900.0), 1.0);
            rt.update(|s, _| {
                s.theme_mode = if dark {
                    sidenote::core::ThemeMode::Dark
                } else {
                    sidenote::core::ThemeMode::Light
                };
            });
            settle_transcript(&mut rt);
            let surface = transcript_element(&rt, "live-transcript-surface");
            assert_eq!(surface.radius, 0.0);
            assert_eq!(surface.fill, rune::Color::TRANSPARENT);
            assert!(rt.find("live-panel").is_none());
            assert!(rt.find("live-panel-title").is_none());
            assert!(rt.find("transcript-ask-hint").is_none());
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| { el.text.as_deref() == Some("2 words · 1 speaker · 2 min") })
            );
            let time = transcript_element(&rt, "live-transcript-time");
            let speaker = transcript_element(&rt, "live-transcript-speaker");
            let body = transcript_element(&rt, "live-transcript-words");
            let p = theme::palette(dark);
            assert_eq!(time.text.as_deref(), Some("1:04"));
            assert_eq!(time.text_color, Some(p.link.unwrap_or(p.ink)));
            assert_eq!(speaker.text.as_deref(), Some("Others"));
            assert_eq!(speaker.text_color, Some(p.ink));
            assert_eq!(time.rect[0], surface.rect[0]);
            assert_eq!((time.rect[2], speaker.rect[2]), (42.0, 78.0));
            assert_eq!(speaker.rect[0], time.rect[0] + time.rect[2] + 14.0);
            assert_eq!(body.rect[0], speaker.rect[0] + speaker.rect[2] + 14.0);
            assert_eq!(
                (time.rect[3], speaker.rect[3], body.rect[3]),
                (21.0, 21.0, 21.0)
            );
            let page = transcript_element(&rt, "live-scroll").rect;
            let scroll = transcript_element(&rt, TRANSCRIPT_SCROLL).rect;
            assert!((scroll[1] + scroll[3] - page[1] - page[3] + 88.0).abs() <= 1.0);
        }
    }

    #[test]
    fn live_transcript_rows_follow_a_new_text_size_without_new_lines() {
        let mut rt = tabbed_live(&[(64, false, "Short body.")]);
        click(&mut rt, "live-view-transcript");
        settle_transcript(&mut rt);
        let height = |rt: &Runtime<State>| transcript_element(rt, "live-transcript-words").rect[3];
        let before = height(&rt);
        rt.update(|s, _| s.text_size_tenths = sidenote::core::MAX_TEXT_SIZE_TENTHS);
        settle_transcript(&mut rt);
        assert!(height(&rt) > before);
    }

    #[test]
    fn live_transcript_time_column_widens_past_one_hour() {
        let mut rt = tabbed_live(&[(3725, true, "Past the hour.")]);
        click(&mut rt, "live-view-transcript");
        settle_transcript(&mut rt);
        let time = transcript_element(&rt, "live-transcript-time");
        assert_eq!(time.text.as_deref(), Some("1:02:05"));
        let p = theme::palette(rt.state.theme_mode.is_dark(rt.env().system_dark));
        assert_eq!(time.text_color, Some(p.link.unwrap_or(p.ink)));
        let style = roles::Role {
            lh: 21.0,
            ..roles::TIME.medium()
        }
        .style();
        assert_eq!(style.weight, 500.0);
        assert_eq!(roles::NAME.bold().style().weight, 600.0);
        assert!(time.rect[2] >= rune::text::advance("1:02:05", style).ceil());
        assert!(time.rect[2] > 42.0);
        let speaker = transcript_element(&rt, "live-transcript-speaker");
        assert_eq!(speaker.rect[0], time.rect[0] + time.rect[2] + 14.0);
    }

    #[test]
    fn live_transcript_elapsed_stamp_has_no_plus_prefix() {
        assert_eq!(elapsed_stamp(4), "0:04");
        assert_eq!(elapsed_stamp(64), "1:04");
        assert_eq!(elapsed_stamp(3725), "1:02:05");
    }

    #[test]
    fn transcript_stats_are_memoised_on_recording_and_version() {
        let mut feed = Feed {
            lines: vec![LiveLine {
                seconds: 4,
                subsec_ms: None,
                you: true,
                speaker: None,
                text: "one two".into(),
            }],
            ..Default::default()
        };
        assert_eq!(transcript_stats(&mut feed, 7), (2, 1, Some(1)));
        feed.lines[0].text = "one two three four".into();
        assert_eq!(transcript_stats(&mut feed, 7), (2, 1, Some(1)));
        assert_eq!(transcript_stats(&mut feed, 8), (4, 1, Some(1)));
        feed.lines[0].text = "one".into();
        assert_eq!(transcript_stats(&mut feed, 8), (4, 1, Some(1)));
        feed.version += 1;
        assert_eq!(transcript_stats(&mut feed, 8), (1, 1, Some(1)));
    }

    #[test]
    fn live_transcript_min_height_at_small_window_and_empty_hugs_content() {
        assert_eq!(TRANSCRIPT_MIN_HEIGHT, 175.0);
        let mut rt = tabbed_live(&[(4, false, "Morning everyone, thanks for joining.")]);
        click(&mut rt, "live-view-transcript");
        rt.set_viewport((360.0, 480.0), 1.0);
        settle_transcript(&mut rt);
        let region = transcript_element(&rt, TRANSCRIPT_SCROLL);
        assert!(
            region.rect[3] >= TRANSCRIPT_MIN_HEIGHT,
            "rows region at 360x480 was {}",
            region.rect[3]
        );
        let mut rt = tabbed_live(&[]);
        click(&mut rt, "live-view-transcript");
        settle_transcript(&mut rt);
        let region = transcript_element(&rt, TRANSCRIPT_SCROLL);
        let note = transcript_element(&rt, "live-panel-note");
        assert!(region.rect[3] >= note.rect[3]);
        assert!(
            region.rect[3] < TRANSCRIPT_MIN_HEIGHT,
            "empty region was {}",
            region.rect[3]
        );
    }

    #[test]
    fn long_live_transcript_builds_a_window_and_follows_only_at_bottom() {
        let wrapped = "An invented sentence about a blue garden gate. ".repeat(9);
        let lines = (0..4000)
            .map(|i| {
                (
                    i,
                    true,
                    if i % 3 == 0 {
                        wrapped.as_str()
                    } else {
                        "Short."
                    },
                )
            })
            .collect::<Vec<_>>();
        let mut rt = tabbed_live(&lines);
        rt.update(|_, tx| tx.scroll_into_view("live-view-transcript"));
        settle_transcript(&mut rt);
        TRANSCRIPT_BUILDS.set(0);
        click(&mut rt, "live-view-transcript");
        let builds = TRANSCRIPT_BUILDS.get();
        assert!((1..512).contains(&builds), "{builds} row builds");
        let append = |rt: &mut Runtime<State>| {
            rt.update(|s, _| {
                let live = s.live.as_mut().unwrap();
                let mut feed = live.feed.lock().unwrap();
                let seconds = feed.lines.len() as u64;
                feed.lines.push(LiveLine {
                    seconds,
                    subsec_ms: Some(0),
                    you: true,
                    speaker: None,
                    text: format!("New words at {seconds}"),
                });
                feed.version += 1;
                live.shown_version = feed.version;
            });
        };
        assert_eq!(rt.scroll_at_bottom(TRANSCRIPT_SCROLL), Some(true));
        append(&mut rt);
        play_second(&mut rt);
        assert_eq!(rt.scroll_at_bottom(TRANSCRIPT_SCROLL), Some(true));
        let last = transcript_element(&rt, "live-line-4000-true-false-ms0-0");
        assert!(last.visible[3] >= last.rect[3] - 0.5 && last.rect[3] > 0.0);
        rt.update(|_, tx| tx.focus(TRANSCRIPT_SCROLL, true));
        settle_transcript(&mut rt);
        for wheel in [false, true] {
            rt.update(|_, tx| tx.scroll_to_bottom_instant(TRANSCRIPT_SCROLL));
            settle_transcript(&mut rt);
            assert_eq!(rt.scroll_pinned(TRANSCRIPT_SCROLL), Some(true));
            if wheel {
                let [x, y, w, h] = transcript_element(&rt, TRANSCRIPT_SCROLL).visible;
                rt.wheel(x + w / 2.0, y + h / 2.0, 300.0);
            } else {
                rt.key(rune::Key::PageUp.into());
            }
            play_second(&mut rt);
            assert_eq!(
                rt.scroll_pinned(TRANSCRIPT_SCROLL),
                Some(false),
                "wheel {wheel}"
            );
            assert_eq!(rt.scroll_at_bottom(TRANSCRIPT_SCROLL), Some(false));
            let anchor = rt
                .elements()
                .into_iter()
                .find(|el| {
                    !el.exiting
                        && el.visible[3] > 0.0
                        && el
                            .key
                            .as_deref()
                            .is_some_and(|k| k.starts_with("live-line-"))
                })
                .unwrap();
            append(&mut rt);
            play_second(&mut rt);
            assert_eq!(rt.scroll_at_bottom(TRANSCRIPT_SCROLL), Some(false));
            let after = transcript_element(&rt, anchor.key.as_deref().unwrap());
            assert!((after.rect[1] - anchor.rect[1]).abs() < 0.5);
        }
    }

    #[test]
    fn live_transcript_follows_bottom_after_window_resize() {
        let lines: Vec<(u64, bool, &str)> = (0..40)
            .map(|i| (i, i % 2 == 0, "An invented transcript line"))
            .collect();
        let mut rt = tabbed_live(&lines);
        click(&mut rt, "live-view-transcript");
        settle_transcript(&mut rt);
        rt.update(|_, tx| tx.scroll_to_bottom_instant(TRANSCRIPT_SCROLL));
        settle_transcript(&mut rt);
        assert_eq!(rt.scroll_at_bottom(TRANSCRIPT_SCROLL), Some(true));
        for height in [600.0, 480.0, 900.0] {
            rt.set_viewport((900.0, height), 1.0);
            settle_transcript(&mut rt);
            assert_eq!(
                rt.scroll_at_bottom(TRANSCRIPT_SCROLL),
                Some(true),
                "height {height}"
            );
            let rows = transcript_element(&rt, "live-tx-rows");
            assert!(rows.scrolled[1] > 0.0, "height {height}");
        }
    }

    #[test]
    fn live_draft_survives_switching_between_notes_and_transcript() {
        let mut rt = tabbed_live(&[(4, false, "Morning everyone, thanks for joining.")]);
        rt.update(|s, _| s.live_notes = TextEdit::new("Keep this draft"));
        settle_transcript(&mut rt);
        assert!(rt.find("live-notes-input").is_some());
        click(&mut rt, "live-view-transcript");
        assert!(rt.find("live-notes-input").is_none());
        assert!(rt.find("live-tx-rows").is_some());
        click(&mut rt, "live-view-notes");
        assert!(rt.find("live-notes-input").is_some());
        assert!(rt.find("live-tx-rows").is_none());
        assert_eq!(rt.state.live_notes.text, "Keep this draft");
    }

    #[test]
    fn close_failed_stop_wait_keeps_notes_only_without_tabs() {
        if run_isolated("close_failed_stop_wait_keeps_notes_only_without_tabs") {
            return;
        }
        let mut rt = navigate_to_live(Live::new(Phase::Recording, Default::default()));
        let _work = rt.state.capture_live_work();
        rt.update(|_, tx| tx.focus("meeting-pause", true));
        settle_transcript(&mut rt);
        rt.key(rune::Key::Text(" ".into()).into());
        settle_transcript(&mut rt);
        assert!(rt.state.hex_stop_pending());
        rt.update(|s, _| s.live.as_mut().unwrap().close_failed = true);
        settle_transcript(&mut rt);
        assert!(rt.find("live-notes-input").is_some());
        assert!(rt.find("live-view").is_none());
        assert!(rt.find("live-transcript-surface").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn stop_wait_keeps_ask_until_notes_need_saving() {
        if run_isolated("stop_wait_keeps_ask_until_notes_need_saving") {
            return;
        }
        let mut rt = navigate_to_live(Live::new(Phase::Recording, Default::default()));
        let _work = rt.state.capture_live_work();
        rt.update(|_, tx| tx.focus("meeting-pause", true));
        settle_transcript(&mut rt);
        rt.key(rune::Key::Text(" ".into()).into());
        settle_transcript(&mut rt);
        assert!(rt.state.hex_stop_pending());
        assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
        let assert_facts = |rt: &Runtime<State>, docked: bool| {
            assert!(rt.find("live-recording-clock").is_none());
            assert!(rt.find("live-facts-row").is_none());
            assert!(rt.find("live-title").is_some());
            assert!(rt.find("meeting-pause").is_none());
            assert_eq!(rt.find("recording-pill-play").is_some(), docked);
            assert_eq!(rt.find("ask-pill").is_some(), docked);
        };
        assert_facts(&rt, true);
        rt.update(|s, _| s.live.as_mut().unwrap().close_failed = true);
        settle_transcript(&mut rt);
        assert!(rt.state.hex_stop_pending());
        assert_facts(&rt, false);
        isolated_process::acknowledge_pass();
    }

    fn assert_empty_transcript_copy(rt: &mut Runtime<State>, copy: &[(&str, f32)], context: &str) {
        let copy_boxes = |rt: &Runtime<State>| {
            let elements = rt.elements();
            let status = elements
                .iter()
                .find(|el| !el.exiting && el.key.as_deref() == Some("live-panel-note"))
                .expect("mounted transcript status");
            assert_eq!(status.role, "status", "{context}");
            let (content, _) = status.path.rsplit_once('/').unwrap();
            copy.iter()
                .map(|&(text, line_height)| {
                    let el = elements
                        .iter()
                        .find(|el| {
                            !el.exiting
                                && el.path.starts_with(content)
                                && el.text.as_deref() == Some(text)
                        })
                        .unwrap_or_else(|| panic!("{context}: missing {text}"));
                    assert!(
                        el.rect[2] > 0.0 && el.rect[3] >= line_height,
                        "{context}: {text}"
                    );
                    (el.rect, el.visible)
                })
                .collect::<Vec<_>>()
        };
        let region = transcript_element(rt, TRANSCRIPT_SCROLL);
        assert_eq!(region.role, "region", "{context}");
        // Drive the page to the bottom to reveal the copy, then assert it is fully visible.
        rt.update(|_, tx| tx.scroll_to_bottom_instant("live-scroll"));
        settle_transcript(rt);
        assert!(
            copy_boxes(rt)
                .iter()
                .all(|(rect, visible)| visible[2] + 0.5 >= rect[2] && visible[3] + 0.5 >= rect[3]),
            "{context}: scrolling the live page did not reveal all transcript copy"
        );
    }

    fn live_transcript_runtime(live: Live) -> Runtime<State> {
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.hex.status = (live.phase == Phase::Recording)
            .then(|| Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        state.live = Some(live);
        state.live_open = true;
        state.live_notes = TextEdit::new("An invented note.\n".repeat(80));
        Runtime::with_text(
            state,
            view,
            (360.0, 480.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        )
    }

    #[test]
    fn live_transcript_empty_copy_is_reachable_in_the_page() {
        const DELAYED: &str =
            "No words have arrived yet. The full transcript still appears after you stop.";

        crate::test_paths::isolate();
        let listening = [(
            "Listening\u{2026} words appear a few seconds after they are said",
            roles::CONTROL.lh,
        )];
        let paused = [
            ("No transcript yet", roles::COMPACT_SECTION.lh),
            ("Words appear here while recording.", roles::SMALL.lh),
        ];
        for (phase, delayed, copy) in [
            (Phase::Recording, false, listening.as_slice()),
            (Phase::Recording, true, listening.as_slice()),
            (Phase::Paused, false, paused.as_slice()),
            (Phase::Paused, true, paused.as_slice()),
        ] {
            let mut copy = copy.to_vec();
            let live = if delayed {
                let mut live = Live::new(phase, Default::default());
                live.began -= NO_FEED_AFTER + Duration::from_secs(1);
                copy.push((DELAYED, roles::META.lh));
                live
            } else {
                Live::scene(phase, None).scene_feed(&[])
            };
            let mut rt = live_transcript_runtime(live);
            rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
            settle_transcript(&mut rt);
            for height in [480.0, 900.0] {
                rt.set_viewport((360.0, height), 1.0);
                settle_transcript(&mut rt);
                assert!(
                    rt.find("live-transcript-surface").is_some(),
                    "{phase:?} at 360x{height}"
                );
                let context = format!("{phase:?} delayed={delayed} at 360x{height}");
                assert_empty_transcript_copy(&mut rt, &copy, &context);
                assert_eq!(
                    rt.accessibility_tree().nodes.iter().any(|(_, node)| {
                        node.label() == Some(DELAYED)
                            && node.live() == Some(rune::rune_a11y::Live::Polite)
                    }),
                    delayed,
                    "{context}: delayed copy should have its own polite status"
                );
            }
        }
    }

    #[test]
    fn live_transcript_focus_stays_safe_across_feed_changes() {
        crate::test_paths::isolate();
        let mut rt = live_transcript_runtime(Live::new(Phase::Recording, Default::default()));
        let work = rt.state.capture_live_work();
        let notes = rt.state.live_notes.text.clone();
        rt.state.live.as_mut().unwrap().saved = notes.clone();
        let press_space = |rt: &mut Runtime<State>| {
            rt.key(rune::Key::Text(" ".into()).into());
            settle_transcript(rt);
            assert!(matches!(work.try_recv(), Err(mpsc::TryRecvError::Empty)));
            assert!(!rt.state.hex_stop_pending());
            assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Recording);
            assert_eq!(rt.state.live_notes.text, notes);
            assert!(rt.state.question.text.is_empty());
        };
        settle_transcript(&mut rt);
        rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
        settle_transcript(&mut rt);
        rt.update(|_, tx| tx.focus(TRANSCRIPT_SCROLL, true));
        settle_transcript(&mut rt);

        let focused = |rt: &Runtime<State>| rt.elements().into_iter().find(|el| el.focused);
        let status = focused(&rt).expect("focus on the empty transcript");
        assert_eq!(status.label.as_deref(), Some("Transcript status"));
        for (error, label) in [
            (None, "Live transcript"),
            (
                Some("Could not read the synthetic transcript"),
                "Transcript error",
            ),
            (None, "Live transcript"),
        ] {
            rt.update(|s, tx| {
                let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
                if feed.lines.is_empty() {
                    feed.lines.push(LiveLine {
                        seconds: 1,
                        subsec_ms: None,
                        you: true,
                        speaker: None,
                        text: "An invented transcript line. ".repeat(12),
                    });
                }
                feed.error = error.map(str::to_owned);
                feed.version += 1;
                drop(feed);
                crate::ui::poll(s, 0.0, tx);
            });
            settle_transcript(&mut rt);
            let after = focused(&rt);
            press_space(&mut rt);
            for focus in [after, focused(&rt)] {
                let focus = focus.expect("focus still on the transcript");
                assert_eq!(focus.path, status.path, "{label}");
                assert_eq!(focus.label.as_deref(), Some(label));
            }
        }
        rt.set_viewport((360.0, 835.0), 1.0);
        settle_transcript(&mut rt);
        rt.update(|s, _| s.ask_settings.fallback_notice = Some("Using another agent.".into()));
        settle_transcript(&mut rt);
        assert_eq!(
            focused(&rt).unwrap().key.as_deref(),
            Some(TRANSCRIPT_SCROLL)
        );
        rt.set_viewport((360.0, 480.0), 1.0);
        settle_transcript(&mut rt);
        assert!(rt.find(TRANSCRIPT_SCROLL).is_some());
        let after = focused(&rt);
        press_space(&mut rt);
        for focus in [after, focused(&rt)] {
            assert_eq!(focus.unwrap().key.as_deref(), Some(TRANSCRIPT_SCROLL));
        }
    }

    #[test]
    fn live_transcript_error_scrolls_recovery_copy_in_the_region() {
        const SCROLL: &str = TRANSCRIPT_SCROLL;

        let _scoped = crate::test_paths::scoped();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        super::super::parts_scene(&mut state, "recording");
        crate::ui::scene_agents(&mut state, &["codex"]);
        state.sidebar_open.set(false);
        state.hex.status = Some(Ok(crate::ui::ask_switch_tests::hex_engine_recording()));
        state.live_notes = TextEdit::new("An invented note.\n".repeat(80));
        state.saved.messages.push(core::Message {
            role: "assistant".into(),
            text: "An earlier answer.\n\n".repeat(40),
            ..Default::default()
        });
        let short = format!(
            "Could not read the live transcript ({})",
            std::io::ErrorKind::PermissionDenied
        );
        // The long error overflows the section body, so the region really scrolls.
        let error = format!("{short} ").repeat(20);
        let mut rt = Runtime::with_text(
            state,
            view,
            (360.0, 835.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|_, tx| tx.focus("meeting-pause", true));
        rt.frame(0.0);
        rt.update(|s, tx| {
            s.live.as_mut().unwrap().feed.lock().unwrap().error = Some(error.clone());
            s.ask_settings.loaded_scope = s.ask_key();
            crate::ui::poll(s, 0.0, tx);
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let element = |rt: &Runtime<State>, key| {
            rt.elements()
                .into_iter()
                .find(|el| el.key.as_deref() == Some(key))
                .unwrap()
        };
        assert!(element(&rt, "meeting-pause").focused);
        assert!(element(&rt, SCROLL).rect[3] > 0.0);
        let alert = element(&rt, "live-panel-note");
        assert_eq!(alert.role, "alert");
        assert_eq!(alert.label.as_deref(), Some(error.as_str()));
        let recovery = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|el| {
                    el.text.as_deref().is_some_and(|text| {
                        text.ends_with("the full transcript appears after you stop.")
                    })
                })
                .expect("transcript recovery copy")
        };
        let before = recovery(&rt);
        assert!(before.visible[3] + 1.0 < before.rect[3]);
        // Long error overflows the body; the section sits below the fold: drive page, then region.
        for _ in 0..24 {
            let shown = recovery(&rt);
            if shown.visible[3] + 1.0 >= shown.rect[3] {
                break;
            }
            if rt.scroll_at_bottom("live-scroll") != Some(true) {
                rt.update(|_, tx| tx.scroll_to_bottom_instant("live-scroll"));
            } else {
                rt.update(|_, tx| tx.scroll_to_bottom_instant(SCROLL));
            }
            settle_transcript(&mut rt);
        }
        let after = recovery(&rt);
        assert!(after.rect[1] < before.rect[1]);
        assert!(after.visible[3] + 1.0 >= after.rect[3]);
        let region = element(&rt, SCROLL).rect;

        rt.update(|_, tx| tx.scroll_to_instant(SCROLL, 0.0, 0.0));
        rt.frame(0.0);
        assert_eq!(rt.scroll_at_bottom(SCROLL), Some(false));
        rt.update(|_, tx| tx.focus(SCROLL, true));
        rt.frame(0.0);
        assert!(element(&rt, SCROLL).focused);
        rt.key(rune::Key::End.into());
        rt.frame(0.0);
        assert_eq!(rt.scroll_at_bottom(SCROLL), Some(true));
        let after = recovery(&rt);
        assert!(after.visible[3] + 1.0 >= after.rect[3]);
        assert_eq!(element(&rt, SCROLL).rect, region);
        assert!(rt.find("live-panel-hide").is_none());

        // Back to the short error for the tall-viewport asserts below.
        rt.update(|s, tx| {
            s.live.as_mut().unwrap().feed.lock().unwrap().error = Some(short.clone());
            crate::ui::poll(s, 0.0, tx);
        });
        rt.frame(0.0);
        settle_transcript(&mut rt);

        rt.set_viewport((360.0, 1040.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        let viewport = element(&rt, SCROLL);
        let alert = element(&rt, "live-panel-note");
        assert!(viewport.rect[3] >= alert.rect[3]);
        let page = element(&rt, "live-scroll").rect;
        assert!(
            viewport.rect[3] < page[3] / 2.0,
            "short error region should hug its content, was {} of {}",
            viewport.rect[3],
            page[3]
        );
        let copy = recovery(&rt);
        assert!(copy.visible[3] + 1.0 >= copy.rect[3]);

        for height in [490.0, 590.0] {
            rt.set_viewport((360.0, height), 1.0);
            rt.settle_all();
            rt.frame(0.0);
            for key in ["live-transcript-surface", "live-panel-note", SCROLL] {
                assert!(
                    rt.find(key).is_some(),
                    "{key} missing in the page at {height}px"
                );
            }
        }
        rt.set_viewport((360.0, 600.0), 1.0);
        rt.settle_all();
        rt.frame(0.0);
        // The section sits below the fold at this height: drive the page down first.
        rt.update(|_, tx| tx.scroll_to_bottom_instant("live-scroll"));
        rt.frame(0.0);
        assert!(element(&rt, SCROLL).visible[3] > 0.0);
        rt.update(|_, tx| tx.focus(SCROLL, true));
        rt.frame(0.0);
        assert!(element(&rt, SCROLL).focused);
    }

    fn run_isolated(name: &str) -> bool {
        let test = format!("ui::live::recording_control::tests::{name}");
        isolated_process::run("SIDENOTE_LIVE_TRANSCRIPT_TEST", &test, |_| {})
    }

    fn navigate_to_live(live: Live) -> Runtime<State> {
        use sidenote::hex_engine::{Feature, Support};
        let mut rt = live_transcript_runtime(live);
        rt.state.hex_apply(hex::Msg::Caps(
            "test".into(),
            Ok([(Feature::RecordStop, Support::Supported)]
                .into_iter()
                .collect()),
        ));
        rt.state.go_home();
        rt.set_viewport((360.0, 835.0), 1.0);
        settle_transcript(&mut rt);
        assert!(!rt.state.on_live());
        let (x, y) = rt.find("recording-pill-time").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle_transcript(&mut rt);
        assert!(rt.state.on_live());
        rt
    }

    fn transcript_element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|el| !el.exiting && el.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    fn pill_fixture(seconds: u64) -> Runtime<State> {
        let mut live = Live::scene(Phase::Recording, None);
        live.session = Some(meeting_parts::Meeting {
            id: "1800000000000-1".into(),
            phase: SavedPhase::Recording,
            parts: vec![meeting_parts::Part {
                id: "1800000000000-1".into(),
                started_ms: 1_800_000_000_000,
                duration_ms: seconds * 1000,
            }],
            ..Default::default()
        });
        navigate_to_live(live)
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle_transcript(rt);
    }

    #[test]
    fn logo_pill_is_in_the_ask_lead_after_live_navigation() {
        if run_isolated("logo_pill_is_in_the_ask_lead_after_live_navigation") {
            return;
        }
        let mut rt = pill_fixture(760);
        for size in [(1320.0, 900.0), (360.0, 480.0)] {
            rt.set_viewport(size, 1.0);
            settle_transcript(&mut rt);
            let el = |key| transcript_element(&rt, key);
            let pill = el("recording-logo-pill");
            let [x, _, w, h] = pill.rect;
            assert_eq!((w, h, pill.radius), (77.0, 32.0, 16.0));
            assert_eq!(el("meeting-pause").rect[2..], [32.0, 32.0]);
            assert_eq!(el("recording-pill-mark").rect[2..], [22.0, 22.0]);
            let timer = el("recording-pill-time");
            assert_eq!(timer.text.as_deref(), Some("12:40"));
            assert!(!timer.focusable && timer.rect[0] + timer.rect[2] <= x + w);
            assert!(rt.find("dock-recording-dot").is_none());
            click(&mut rt, "recording-pill-time");
            assert!(!rt.state.question.focused);
            click(&mut rt, "ask-input");
            rt.key(rune::Key::Text("Draft".into()).into());
            settle_transcript(&mut rt);
            click(&mut rt, "recording-pill-time");
            assert!(rt.state.question.focused);
            let mut right = x + w;
            for key in ["ask-input", "ask-options", "ask-send"] {
                let [x, _, w, _] = transcript_element(&rt, key).rect;
                assert!(x >= right && w > 0.0, "{key} at {size:?}");
                right = x + w;
            }
            rt.key(rune::Key::Escape.into());
            settle_transcript(&mut rt);
            assert!(!rt.state.question.focused);
            assert_eq!(rt.state.question.text, "Draft");
            rt.update(|s, _| s.question = TextEdit::default());
            settle_transcript(&mut rt);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn logo_pill_preserves_unknown_and_blocked_controls() {
        if run_isolated("logo_pill_preserves_unknown_and_blocked_controls") {
            return;
        }
        let mut rt = pill_fixture(36_760);
        let pill = transcript_element(&rt, "recording-logo-pill");
        let timer = transcript_element(&rt, "recording-pill-time");
        assert!(pill.rect[2] > 77.0);
        assert_eq!(timer.text.as_deref(), Some("10:12:40"));
        assert_eq!(timer.rect, timer.visible);
        rt.update(|s, _| s.hex.status = None);
        settle_transcript(&mut rt);
        let pause = transcript_element(&rt, "meeting-pause");
        assert!(!pause.focusable);
        assert_eq!(pause.label.as_deref(), Some("Pause recording"));
        assert!(
            pause
                .description
                .as_deref()
                .is_some_and(|d| d.contains("Checking the recording\u{2026}"))
        );
        let help = pause.help.unwrap();
        assert_eq!(help.lines().next(), Some("Pause"));
        assert!(help.contains("Checking the recording\u{2026}"));
        assert!(rt.find("meeting-resume").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn writing_notes_hides_the_resume_pill_and_generate_control() {
        if run_isolated("writing_notes_hides_the_resume_pill_and_generate_control") {
            return;
        }
        for (scene, hidden) in [("writing", true), ("paused", false)] {
            let (_scoped, mut state) = isolated_state();
            // The writing scene is the meeting-parts-writing render: the live
            // phase is Making while the session still holds the parts.
            super::super::parts_scene(&mut state, scene);
            assert_eq!(
                state.live.as_ref().unwrap().phase == Phase::Making,
                hidden,
                "{scene} scene has an unexpected live phase"
            );
            let mut rt = Runtime::with_text(
                state,
                view,
                (1320.0, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            // Both scenes render the live page itself, so absent keys cannot
            // pass on a mis-rendered page.
            assert!(rt.state.on_live(), "{scene}: the live page is not mounted");
            assert!(
                rt.find("live-title").is_some(),
                "{scene}: the live page is not mounted"
            );
            for key in ["meeting-resume", "meeting-generate"] {
                assert_eq!(rt.find(key).is_none(), hidden, "{scene}: {key}");
            }
            let time = transcript_element(&rt, "recording-pill-time");
            assert_eq!(
                time.text.as_deref(),
                Some("12:34"),
                "{scene}: recorded time stays in the capsule"
            );
            if hidden {
                let capsule = transcript_element(&rt, "recording-logo-pill");
                assert_eq!(
                    capsule.label.as_deref(),
                    Some("Recorded 12:34, writing notes"),
                    "{scene}: capsule name"
                );
                assert!(
                    rt.find("meeting-writing-notes").is_some(),
                    "{scene}: status line stays"
                );
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn generate_pill_floats_above_the_bar_on_the_live_page() {
        for size in [(1320.0, 900.0), (360.0, 800.0)] {
            let (_scoped, mut state) = isolated_state();
            super::super::parts_scene(&mut state, "paused");
            assert!(
                state.on_live(),
                "paused scene at {size:?} is not the live page"
            );
            let mut rt = Runtime::with_text(
                state,
                view,
                size,
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            assert!(
                rt.find("recording-open").is_none(),
                "titlebar pill while paused at {size:?}"
            );
            assert!(
                rt.find("recording-pill").is_none(),
                "titlebar pill while paused at {size:?}"
            );
            let pill = transcript_element(&rt, "meeting-generate");
            assert_eq!(pill.label.as_deref(), Some("Generate notes"), "{size:?}");
            assert_eq!((pill.rect[3], pill.radius), (30.0, 15.0), "{size:?}");
            let pane = rt.presented("live-pane").unwrap().0;
            let ask = rt.presented("ask-pill").unwrap().0;
            let [x, y, w, h] = pill.rect;
            assert!(
                (pane[1] + pane[3] - y - h - 78.0).abs() <= 1.0,
                "generate pill bottom at {size:?}: {pill:?} pane {pane:?}"
            );
            assert!(
                (x + w / 2.0 - ask[0] - ask[2] / 2.0).abs() <= 1.0,
                "generate pill centre at {size:?}: {pill:?} ask {ask:?}"
            );
            assert!(
                y + h <= ask[1],
                "generate pill inside the bar at {size:?}: {pill:?} ask {ask:?}"
            );
            let notes = rt.presented("live-notes").unwrap().0;
            assert!(
                notes[1] + notes[3] <= y,
                "last row behind the generate pill at {size:?}: notes {notes:?} pill top {y}"
            );
            rt.update(|s, _| {
                super::super::parts_scene(s, "recording");
                let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
                status.recording.as_mut().unwrap().id = s
                    .live
                    .as_ref()
                    .and_then(|live| live.session.as_ref())
                    .and_then(|m| m.parts.last())
                    .map(|part| part.id.clone());
                s.hex.status = Some(Ok(status));
            });
            settle_transcript(&mut rt);
            assert!(
                rt.state.on_live(),
                "recording scene at {size:?} is not the live page"
            );
            assert!(
                rt.find("meeting-generate").is_none(),
                "generate while recording at {size:?}"
            );
            assert!(
                rt.find("recording-open").is_none(),
                "titlebar pill while recording at {size:?}"
            );
            assert!(
                rt.find("recording-pill").is_none(),
                "titlebar pill while recording at {size:?}"
            );
            rt.update(|s, _| s.go_home());
            settle_transcript(&mut rt);
            assert!(
                !rt.state.on_live(),
                "home at {size:?} still reads as the live page"
            );
            assert!(
                rt.find("recording-open").is_none(),
                "no titlebar chip off the live page while recording at {size:?}"
            );
            assert!(
                rt.find("recording-logo-pill").is_some(),
                "Ask pill off the live page while recording at {size:?}"
            );
        }
    }

    /// Issue 1266: one shape beside the Ask bar, in one place in every state.
    #[test]
    fn recording_control_and_ask_bar_hold_one_place() {
        let mut places = Vec::new();
        for (reduced, dark) in [(false, false), (false, true), (true, false), (true, true)] {
            for scene in ["recording", "paused", "resumed"] {
                let (_scoped, mut rt) = render_live_scene(scene);
                rt.set_system_dark(dark);
                rt.set_system_reduced_motion(reduced);
                for open in [false, true] {
                    rt.update(|s, _| s.ask_open = open);
                    settle_transcript(&mut rt);
                    let context = format!("{scene} open={open} reduced={reduced} dark={dark}");
                    let capsule = transcript_element(&rt, "recording-logo-pill");
                    let ask = transcript_element(&rt, "ask-pill");
                    let (c, a) = (capsule.rect, ask.rect);
                    let pane = transcript_element(&rt, "live-pane").rect;
                    let notes = transcript_element(&rt, "live-notes").rect;
                    assert_eq!((a[2], a[3]), (640.0, 48.0), "{context}");
                    assert_eq!(a[0], notes[0], "{context}");
                    assert!((a[0] + a[2] / 2.0 - pane[0] - pane[2] / 2.0).abs() <= 0.5);
                    assert_eq!((c[3], capsule.radius), (32.0, 16.0), "{context}");
                    assert!(
                        c[0] >= a[0] && c[0] + c[2] <= a[0] + a[2],
                        "{context}: capsule {c:?} outside bar {a:?} horizontally"
                    );
                    assert!(
                        c[1] >= a[1] && c[1] + c[3] <= a[1] + a[3],
                        "{context}: capsule {c:?} outside bar {a:?} vertically"
                    );
                    assert!(
                        ((c[1] + c[3] / 2.0) - (a[1] + a[3] / 2.0)).abs() <= 0.5,
                        "{context}: capsule {c:?} not centered in bar {a:?}"
                    );
                    let logo = if scene == "paused" {
                        "meeting-resume"
                    } else {
                        "meeting-pause"
                    };
                    let logo = transcript_element(&rt, logo);
                    assert_eq!(logo.fill, rune::Color::TRANSPARENT, "{context}");
                    let mark = transcript_element(&rt, "recording-pill-mark");
                    if scene == "paused" {
                        let play = transcript_element(&rt, "recording-pill-play");
                        assert_eq!(play.rect[2], 14.0, "{context}: play width");
                        assert_eq!(play.rect[3], 14.0, "{context}: play height");
                        assert_eq!(
                            play.rect[0],
                            mark.rect[0] + (mark.rect[2] - play.rect[2]) / 2.0,
                            "{context}: play x centered"
                        );
                        assert_eq!(
                            play.rect[1],
                            mark.rect[1] + (mark.rect[3] - play.rect[3]) / 2.0,
                            "{context}: play y centered"
                        );
                    }
                    places.push((context, [c, a, logo.rect, mark.rect]));
                }
            }
        }
        for (context, place) in &places {
            assert_eq!(*place, places[0].1, "{context} moved");
        }
    }

    fn active_wave_frame(rt: &Runtime<State>, context: &str) -> usize {
        assert_eq!(
            rt.presented_pose("recording-pill-mark").unwrap().scale(),
            1.0,
            "{context}: mark never scales"
        );
        let elements = rt.elements();
        let mut active = Vec::new();
        for i in 0..pill::WAVE_FRAME_COUNT {
            let key = if i == 0 {
                "recording-pill-wave".to_owned()
            } else {
                format!("recording-pill-wave-{i}")
            };
            if let Some(el) = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
            {
                assert!(
                    el.opacity == 0.0 || el.opacity == 1.0,
                    "{context} {key} opacity={} (must be 0 or 1)",
                    el.opacity
                );
                if el.opacity == 1.0 {
                    active.push(i);
                }
            }
        }
        assert_eq!(active.len(), 1, "{context} active frames={active:?}");
        active[0]
    }

    #[test]
    fn wave_handoffs_cover_the_cycle_once_in_order() {
        use rune_motion::{LoopSpec, LoopTrack};
        let tracks: Vec<_> = (0..pill::WAVE_FRAME_COUNT)
            .map(|i| LoopTrack::new(LoopSpec::sequence(wave_sequence(i)), 0.0))
            .collect();
        assert_eq!(tracks.len(), 60);
        assert_eq!(tracks[0].frame_interval(), Some(0.04));
        let check = |at: f64, expected: usize| {
            for (i, track) in tracks.iter().enumerate() {
                let opacity = track.pose(at, false).unwrap().opacity;
                assert_eq!(
                    opacity,
                    if i == expected { 1.0 } else { 0.0 },
                    "t={at} frame={i}"
                );
            }
        };
        for ms in 0..=2400 {
            check(ms as f64 / 1000.0, ms / 40 % 60);
        }
        for i in 1..=60 {
            let edge = frame_time(i);
            check(edge - 1e-8, i - 1);
            check(edge.next_down(), i % 60);
            check(edge.next_up(), i % 60);
        }
    }

    #[test]
    fn only_the_recording_wave_moves() {
        use RecordingStatus::{Paused, Recording, Unknown};
        for (scene, reduced, status) in [
            ("recording", false, Recording),
            ("recording", true, Recording),
            ("recording", false, Unknown),
            ("paused", false, Paused),
        ] {
            let (_scoped, mut state) = isolated_state();
            super::super::parts_scene(&mut state, scene);
            if status == Recording {
                let mut seen = crate::ui::ask_switch_tests::hex_engine_recording();
                let session = state.live.as_ref().unwrap().session.clone().unwrap();
                seen.recording.as_mut().unwrap().id = Some(session.parts[0].id.clone());
                seen.recording.as_mut().unwrap().elapsed_seconds = Some(754);
                state.hex.status = Some(Ok(seen));
            }
            assert_eq!(status_of(&state), status);
            let mut rt = render_finishing(state);
            rt.set_system_reduced_motion(reduced);
            settle_transcript(&mut rt);
            let place = |rt: &Runtime<State>| {
                ["recording-logo-pill", "ask-pill"].map(|key| rt.presented(key).unwrap())
            };
            let (still, still_mark) = (place(&rt), rt.presented("recording-pill-mark").unwrap());
            let mut seen_frames = std::collections::BTreeSet::new();
            let mut first_frame = None;
            let mut last_frame = None;
            for step in 0..73 {
                if step > 0 {
                    rt.frame(1.0 / 30.0);
                }
                assert_eq!(
                    rt.presented_pose("recording-pill-mark").unwrap().scale(),
                    1.0,
                    "mark never scales"
                );
                assert_eq!(
                    rt.presented("recording-pill-mark").unwrap(),
                    still_mark,
                    "{status:?} mark moved"
                );
                assert_eq!(place(&rt), still, "{status:?} capsule moved");
                if status == Paused {
                    assert!(rt.find("recording-pill-wave-motion").is_none());
                    assert!(rt.find("recording-pill-wave").is_none());
                    assert!(rt.find("recording-pill-play").is_some());
                    continue;
                }
                let frame = active_wave_frame(&rt, &format!("{status:?} step={step}"));
                if step == 30 && status == Recording && !reduced {
                    let timer = "recording-pill-time";
                    let before = transcript_element(&rt, timer).text;
                    rt.update(|s, _| {
                        let session = s.live.as_mut().unwrap().session.as_mut().unwrap();
                        session.parts[0].duration_ms = 755_000;
                    });
                    rt.frame(0.0);
                    assert_ne!(before, transcript_element(&rt, timer).text);
                    assert_eq!(active_wave_frame(&rt, "timer tick"), frame);
                }
                seen_frames.insert(frame);
                if step == 0 {
                    first_frame = Some(frame);
                }
                if step == 72 {
                    last_frame = Some(frame);
                }
            }
            if status == Paused {
                continue;
            }
            if status == Recording && !reduced {
                assert!(
                    seen_frames.len() >= 48,
                    "expected >=48 distinct frames across 2.4s at 1/30s, got {}",
                    seen_frames.len()
                );
                assert_eq!(
                    first_frame, last_frame,
                    "loop did not return to first frame"
                );
            } else {
                assert_eq!(
                    seen_frames.into_iter().collect::<Vec<_>>(),
                    vec![0],
                    "{status:?} reduced={reduced} should stay on frame 0"
                );
            }
        }
    }

    #[test]
    fn refused_generate_stays_beside_the_meeting_status() {
        let (_scoped, mut rt) = render_live_scene("paused");
        let p = theme::palette(Env::default().system_dark);
        assert_eq!(
            transcript_element(&rt, "meeting-generate").fill,
            p.button_fill
        );
        click(&mut rt, "meeting-generate");
        settle_transcript(&mut rt);
        let refused = transcript_element(&rt, "live-generate-refused");
        assert!(refused.text.unwrap().starts_with("Wait for the recorder"));
        assert!(rt.find("hex-error").is_none());
        rt.update(|s, _| super::super::parts_scene(s, "recording"));
        settle_transcript(&mut rt);
        assert!(rt.find("live-generate-refused").is_none());
    }

    #[test]
    fn generate_pill_follows_what_ask_draws_above_the_dock() {
        let (_scoped, mut state) = isolated_state();
        super::super::parts_scene(&mut state, "paused");
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-generate").is_some(), "paused without Ask");
        rt.update(|s, _| {
            s.question = TextEdit::new("draft");
            s.ask_hidden = true;
        });
        settle_transcript(&mut rt);
        assert!(
            rt.find("meeting-generate").is_some(),
            "a hidden Ask with a kept draft keeps Generate"
        );
        let generate_count = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .filter(|el| !el.exiting && el.key.as_deref() == Some("meeting-generate"))
                .count()
        };
        rt.update(|s, _| {
            s.question = TextEdit::default();
            s.ask_hidden = false;
            s.ask_open = false;
            s.runner_error = Some("offline".into());
        });
        settle_transcript(&mut rt);
        assert_eq!(
            generate_count(&rt),
            1,
            "Generate is not reachable above the Ask models alert"
        );
        let pill = transcript_element(&rt, "meeting-generate");
        let alert = rt
            .elements()
            .into_iter()
            .find(|el| {
                el.text
                    .as_deref()
                    .is_some_and(|text| text.contains("Could not load Ask models."))
            })
            .unwrap_or_else(|| panic!("Ask models alert is not drawn"));
        assert!(
            pill.rect[1] + pill.rect[3] <= alert.rect[1] + 0.5,
            "Generate covers the Ask models alert: pill {pill:?} alert {alert:?}"
        );
        rt.update(|s, _| s.runner_error = None);
        settle_transcript(&mut rt);
        assert!(rt.find("meeting-generate").is_some(), "alert cleared");
        rt.update(|s, _| {
            s.ask_settings.fallback_notice = Some("Codex isn't available, using OpenCode.".into());
        });
        settle_transcript(&mut rt);
        assert_eq!(
            generate_count(&rt),
            1,
            "Generate is not reachable above the fallback notice"
        );
        let pill = transcript_element(&rt, "meeting-generate");
        let notice = transcript_element(&rt, "ask-fallback-notice");
        assert!(
            pill.rect[1] + pill.rect[3] <= notice.rect[1] + 0.5,
            "Generate covers the fallback notice: pill {pill:?} notice {notice:?}"
        );
        rt.update(|s, _| s.ask_settings.fallback_notice = None);
        settle_transcript(&mut rt);
        assert_eq!(generate_count(&rt), 1, "notice cleared");
        assert!(rt.find("meeting-generate").is_some(), "notice cleared");
    }

    #[test]
    fn paused_live_page_shows_the_paused_status_text() {
        let (_scoped, rt) = render_live_scene("paused");
        assert!(rt.state.on_live(), "the live page is not mounted");
        let status = transcript_element(&rt, "meeting-recorded-time");
        let text = status.text.as_deref().unwrap_or_default();
        assert!(
            text.starts_with("Paused \u{00b7} ") && text.ends_with("recorded"),
            "paused status: {text:?}"
        );
    }

    #[test]
    fn generate_stays_reachable_in_every_ask_thread_state() {
        fn reset(s: &mut State) {
            let id = s.ask_key();
            s.saved.messages.clear();
            s.asks.remove(&id);
            s.ask_errors.remove(&id);
            s.thread_hidden = false;
            s.question = TextEdit::default();
            s.ask_open = false;
            s.runner_error = None;
            s.ask_settings.fallback_notice = None;
        }
        for size in [(1320.0, 900.0), (360.0, 800.0)] {
            let (_scoped, mut state) = isolated_state();
            super::super::parts_scene(&mut state, "paused");
            let mut rt = Runtime::with_text(
                state,
                view,
                size,
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.state.on_live(), "paused scene at {size:?} is not live");
            type ApplyState = fn(&mut State);
            let states: [(&str, ApplyState); 3] = [
                ("saved thread", |s| {
                    reset(s);
                    s.saved.messages.push(core::Message {
                        role: "assistant".into(),
                        text: "An earlier answer.".into(),
                        ..Default::default()
                    });
                }),
                ("collapsed thread", |s| {
                    reset(s);
                    s.saved.messages.push(core::Message {
                        role: "assistant".into(),
                        text: "An earlier answer.".into(),
                        ..Default::default()
                    });
                    s.thread_hidden = true;
                }),
                ("running thread", |s| {
                    reset(s);
                    let id = s.ask_key();
                    s.asks
                        .insert(id, crate::ui::AskRun::stand_in("Codex", &[], 0));
                }),
            ];
            for (name, apply) in states {
                rt.update(|s, _| apply(s));
                settle_transcript(&mut rt);
                let count = rt
                    .elements()
                    .iter()
                    .filter(|el| !el.exiting && el.key.as_deref() == Some("meeting-generate"))
                    .count();
                assert_eq!(count, 1, "{name} at {size:?}: Generate count");
                let pill = transcript_element(&rt, "meeting-generate");
                assert_eq!(
                    pill.label.as_deref(),
                    Some("Generate notes"),
                    "{name} at {size:?}"
                );
                let thread = transcript_element(&rt, "ask-thread");
                assert!(
                    pill.rect[1] + pill.rect[3] <= thread.rect[1] + 0.5,
                    "{name} at {size:?}: Generate covers the thread: pill {pill:?} thread {thread:?}"
                );
                assert!(
                    pill.rect[0] >= 0.0 && pill.rect[0] + pill.rect[2] <= size.0 + 0.5,
                    "{name} at {size:?}: Generate off screen: {pill:?}"
                );
            }
            rt.update(|s, _| {
                reset(s);
                let id = s.ask_key();
                s.ask_errors.insert(id, "offline".into());
            });
            settle_transcript(&mut rt);
            let pill = transcript_element(&rt, "meeting-generate");
            let thread = transcript_element(&rt, "ask-thread");
            assert!(
                pill.rect[1] + pill.rect[3] <= thread.rect[1] + 0.5,
                "error thread at {size:?}: Generate covers the thread: pill {pill:?} thread {thread:?}"
            );
            rt.update(|s, _| {
                reset(s);
                s.question = TextEdit::new("draft");
            });
            settle_transcript(&mut rt);
            let pill = transcript_element(&rt, "meeting-generate");
            let ask = transcript_element(&rt, "ask-pill");
            assert!(
                pill.rect[1] + pill.rect[3] <= ask.rect[1] + 0.5,
                "open card at {size:?}: Generate covers the bar: pill {pill:?} ask {ask:?}"
            );
            rt.update(|s, _| reset(s));
            settle_transcript(&mut rt);
            assert!(
                rt.find("meeting-generate").is_some(),
                "clean paused page at {size:?}"
            );
        }
    }

    #[test]
    fn writing_notes_keeps_resume_on_another_saved_meeting() {
        if run_isolated("writing_notes_keeps_resume_on_another_saved_meeting") {
            return;
        }
        const LIVE_ID: &str = "1800000000000-1";
        const SAVED_ID: &str = "1800000000002-7";
        let (_scoped, mut state) = isolated_state();
        // Meeting A stops and writes notes: the live phase is Making while its
        // session still holds the recorded parts.
        super::super::parts_scene(&mut state, "writing");
        let live = state.live.as_ref().unwrap();
        assert_eq!(live.phase, Phase::Making);
        assert_eq!(live.session.as_ref().unwrap().id, LIVE_ID);
        // Saved paused meeting B, with its own parts on disk.
        meeting_parts::Meeting {
            id: SAVED_ID.into(),
            phase: SavedPhase::Paused,
            parts: vec![meeting_parts::Part {
                id: SAVED_ID.into(),
                started_ms: 1_800_000_002_000,
                duration_ms: 60_000,
            }],
            ..Default::default()
        }
        .save(&core::state_dir())
        .unwrap();
        state.meetings.push(core::Meeting {
            source_device_id: None,
            id: SAVED_ID.into(),
            folder: core::meetings_dir().join(SAVED_ID),
            device: None,
            title: "Saved paused meeting".into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        });
        // Selecting B leaves the live page but keeps A's Making session: the
        // gate's exact shape.
        state.select(SAVED_ID, &mut rune::Tx::default());
        assert!(!state.on_live());
        assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        // B's reading page is mounted, and its dock keeps B's own controls.
        assert_eq!(rt.state.selected.as_deref(), Some(SAVED_ID));
        assert!(rt.find("meeting-title").is_some());
        assert!(rt.find("live-title").is_none());
        for key in ["meeting-resume", "meeting-generate"] {
            assert!(rt.find(key).is_some(), "{key} hidden on B's page");
        }
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-logo-pill"))
                .count(),
            1,
            "only one capsule renders on B's page"
        );
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-pill-time"))
                .count(),
            1,
            "only one timer renders on B's page"
        );
        assert!(
            rt.find("recording-elsewhere-pill").is_none(),
            "no second OpenElsewhere capsule beside B's Resume capsule"
        );
        assert!(
            rt.elements()
                .iter()
                .all(|el| el.label.as_deref() != Some("Recorded 12:34, writing notes")),
            "no writing capsule for A on B's page"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn clicking_open_active_meeting_keeps_one_capsule_and_animates_wave() {
        if run_isolated("clicking_open_active_meeting_keeps_one_capsule_and_animates_wave") {
            return;
        }
        const SAVED_ID: &str = "1800000000002-7";
        const GEN_ID: &str = "1800000000003-9";
        let (_scoped, mut state) = isolated_state();
        super::super::parts_scene(&mut state, "recording");
        let active_id = state
            .live
            .as_ref()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .id
            .clone();
        let mut seen = crate::ui::ask_switch_tests::hex_engine_recording();
        seen.recording.as_mut().unwrap().id = Some(
            state.live.as_ref().unwrap().session.as_ref().unwrap().parts[0]
                .id
                .clone(),
        );
        state.hex.status = Some(Ok(seen));
        meeting_parts::Meeting {
            id: GEN_ID.into(),
            phase: SavedPhase::Ended,
            parts: vec![meeting_parts::Part {
                id: GEN_ID.into(),
                started_ms: 1_800_000_003_000,
                duration_ms: 95_000,
            }],
            ..Default::default()
        }
        .save(&core::state_dir())
        .unwrap();
        state
            .pending_notes_submissions
            .insert(GEN_ID.into(), (std::sync::Arc::new(()), 1));
        state.meetings.push(core::Meeting {
            source_device_id: None,
            id: SAVED_ID.into(),
            folder: core::meetings_dir().join(SAVED_ID),
            device: None,
            title: "Finished saved meeting".into(),
            diary_title: String::new(),
            summary: Default::default(),
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: String::new(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: Default::default(),
        });
        state.select(SAVED_ID, &mut rune::Tx::default());
        assert!(!state.on_live());
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.set_system_reduced_motion(false);
        settle_transcript(&mut rt);

        let capsule_counts = |rt: &Runtime<State>| {
            let elements = rt.elements();
            let pills = elements
                .iter()
                .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-logo-pill"))
                .count();
            let timers = elements
                .iter()
                .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-pill-time"))
                .count();
            (pills, timers)
        };
        assert_eq!(capsule_counts(&rt), (1, 1), "one capsule before clicking");
        assert!(rt.find("recording-elsewhere-pill").is_some());
        assert!(rt.find("recording-pill-wave").is_some());
        let mut seen_before = std::collections::BTreeSet::new();
        for step in 0..28 {
            rt.frame(0.05);
            seen_before.insert(active_wave_frame(&rt, &format!("before step={step}")));
        }
        assert!(
            seen_before.len() >= 10,
            "elsewhere active recording wave advances through distinct frames: {}",
            seen_before.len()
        );

        click(&mut rt, "recording-elsewhere-pill");
        assert!(rt.state.on_live(), "clicked Open the active meeting");
        assert_eq!(
            rt.state
                .live
                .as_ref()
                .and_then(|l| l.session.as_ref())
                .map(|m| m.id.as_str()),
            Some(active_id.as_str())
        );
        assert_eq!(
            capsule_counts(&rt),
            (1, 1),
            "single capsule and timer even with another meeting generating notes"
        );
        assert!(rt.find("recording-elsewhere-pill").is_none());
        assert!(rt.find("meeting-pause").is_some());
        assert!(rt.find("recording-pill-wave").is_some());

        let mut seen_after = std::collections::BTreeSet::new();
        for step in 0..28 {
            if step == 10 {
                rt.update(|s, _| s.ask_open = false);
            }
            rt.frame(0.05);
            seen_after.insert(active_wave_frame(&rt, &format!("after step={step}")));
        }
        assert!(
            seen_after.len() >= 10,
            "active meeting wave advances through distinct frames after clicking Open the active meeting: {}",
            seen_after.len()
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn writing_notes_capsule_holds_position_from_paused_through_queued_and_running() {
        if run_isolated(
            "writing_notes_capsule_holds_position_from_paused_through_queued_and_running",
        ) {
            return;
        }
        for size in [(1320.0, 900.0), (360.0, 900.0)] {
            let (_scoped, mut state) = isolated_state();
            super::super::parts_scene(&mut state, "paused");
            assert!(
                state.on_live(),
                "paused scene at {size:?} is not the live page"
            );
            let id = state
                .live
                .as_ref()
                .unwrap()
                .session
                .as_ref()
                .unwrap()
                .id
                .clone();
            let mut rt = Runtime::with_text(
                state,
                view,
                size,
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            let snapshot = |rt: &Runtime<State>| {
                let capsule = transcript_element(rt, "recording-logo-pill");
                let time = transcript_element(rt, "recording-pill-time");
                let ask = transcript_element(rt, "ask-pill");
                assert_eq!(
                    rt.elements()
                        .iter()
                        .filter(|el| {
                            !el.exiting && el.key.as_deref() == Some("recording-logo-pill")
                        })
                        .count(),
                    1,
                    "capsule count at {size:?}"
                );
                (
                    capsule.rect,
                    capsule.label.clone(),
                    time.text.clone(),
                    ask.rect[0],
                )
            };
            let (rect0, _, text0, ask0) = snapshot(&rt);
            assert_eq!(
                text0.as_deref(),
                Some("12:34"),
                "paused capsule at {size:?}"
            );
            rt.update(|s, _| {
                s.pending_notes_submissions
                    .insert(id.clone(), (std::sync::Arc::new(()), 1));
            });
            settle_transcript(&mut rt);
            let (rect1, label1, text1, ask1) = snapshot(&rt);
            assert!(
                (rect1[0] - rect0[0]).abs() <= 0.5
                    && (rect1[1] - rect0[1]).abs() <= 0.5
                    && (rect1[2] - rect0[2]).abs() <= 0.5
                    && (rect1[3] - rect0[3]).abs() <= 0.5,
                "queued capsule moved at {size:?}: {rect1:?} vs {rect0:?}"
            );
            assert_eq!(text1, text0, "queued capsule text at {size:?}");
            assert!(
                (ask1 - ask0).abs() <= 0.5,
                "queued Ask pill moved at {size:?}: {ask1} vs {ask0}"
            );
            assert_eq!(
                label1.as_deref(),
                Some("Recorded 12:34, writing notes"),
                "queued capsule name at {size:?}"
            );
            assert!(
                rt.find("meeting-resume").is_none(),
                "resume while queued at {size:?}"
            );
            assert!(
                rt.find("meeting-generate").is_none(),
                "generate while queued at {size:?}"
            );
            assert!(
                rt.find("meeting-writing-notes").is_some(),
                "status line while queued at {size:?}"
            );
            rt.update(|s, _| {
                s.pending_notes_submissions.remove(&id);
                s.ai_notes.jobs.insert(
                    id.clone(),
                    crate::ui::notes_status::Job {
                        state: sidenote::core::notes::JobState::Running,
                        helper: Some(sidenote::core::notes::Helper::Claude),
                        updated_at: chrono::Utc::now().timestamp_millis(),
                        ..crate::ui::notes_status::Job::queued()
                    },
                );
            });
            settle_transcript(&mut rt);
            let (rect2, label2, text2, ask2) = snapshot(&rt);
            assert!(
                (rect2[0] - rect0[0]).abs() <= 0.5
                    && (rect2[1] - rect0[1]).abs() <= 0.5
                    && (rect2[2] - rect0[2]).abs() <= 0.5
                    && (rect2[3] - rect0[3]).abs() <= 0.5,
                "running capsule moved at {size:?}: {rect2:?} vs {rect0:?}"
            );
            assert_eq!(text2, text0, "running capsule text at {size:?}");
            assert!(
                (ask2 - ask0).abs() <= 0.5,
                "running Ask pill moved at {size:?}: {ask2} vs {ask0}"
            );
            assert_eq!(
                label2.as_deref(),
                Some("Recorded 12:34, writing notes"),
                "running capsule name at {size:?}"
            );
            assert!(
                rt.find("meeting-resume").is_none(),
                "resume while running at {size:?}"
            );
            assert!(
                rt.find("meeting-generate").is_none(),
                "generate while running at {size:?}"
            );
            assert!(
                rt.find("meeting-writing-notes").is_some(),
                "status line while running at {size:?}"
            );
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn writing_notes_without_recorded_time_draws_no_capsule() {
        if run_isolated("writing_notes_without_recorded_time_draws_no_capsule") {
            return;
        }
        let (_scoped, mut state) = isolated_state();
        super::super::parts_scene(&mut state, "writing");
        state.live.as_mut().unwrap().session.as_mut().unwrap().parts[0].duration_ms = 0;
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.on_live(), "the live page is not mounted");
        assert!(
            rt.find("live-title").is_some(),
            "the live page is not mounted"
        );
        assert!(
            rt.find("recording-logo-pill").is_none(),
            "no capsule without a recorded time"
        );
        assert!(
            rt.find("recording-pill-time").is_none(),
            "no capsule time without a recorded time"
        );
        assert!(
            rt.find("meeting-writing-notes").is_some(),
            "status line stays without a recorded time"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn writing_notes_capsule_shows_on_its_own_saved_page() {
        if run_isolated("writing_notes_capsule_shows_on_its_own_saved_page") {
            return;
        }
        let (_scoped, mut state) = isolated_state();
        super::super::parts_scene(&mut state, "writing");
        let session = state.live.as_ref().unwrap().session.clone().unwrap();
        let id = session.id.clone();
        session.save(&core::state_dir()).unwrap();
        if !state.meetings.iter().any(|m| m.id == id) {
            state.meetings.push(core::Meeting {
                source_device_id: None,
                id: id.clone(),
                folder: core::meetings_dir().join(&id),
                device: None,
                title: "Supplier review".into(),
                diary_title: String::new(),
                summary: Default::default(),
                summary_raw: String::new(),
                draft_raw: String::new(),
                transcript_raw: String::new(),
                routed: None,
                routed_revision: String::new(),
                summary_language: None,
                interrupted: false,
                notes_freshness: Default::default(),
                notes: String::new(),
                lines: Default::default(),
                started: None,
                minutes: None,
                export_path: None,
                tags: Vec::new(),
                search: Default::default(),
            });
        }
        state.select(&id, &mut rune::Tx::default());
        assert!(!state.on_live());
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.selected.as_deref(), Some(id.as_str()));
        assert!(
            rt.find("meeting-title").is_some(),
            "the saved page is not mounted"
        );
        let capsule = transcript_element(&rt, "recording-logo-pill");
        assert_eq!(
            capsule.label.as_deref(),
            Some("Recorded 12:34, writing notes"),
            "capsule name on its own saved page"
        );
        assert_eq!(
            transcript_element(&rt, "recording-pill-time")
                .text
                .as_deref(),
            Some("12:34"),
            "capsule time on its own saved page"
        );
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|el| !el.exiting && el.key.as_deref() == Some("recording-logo-pill"))
                .count(),
            1,
            "exactly one capsule on its own saved page"
        );
        assert!(
            rt.find("recording-elsewhere-pill").is_none(),
            "no OpenElsewhere capsule for its own meeting"
        );
        assert!(
            rt.find("meeting-resume").is_none(),
            "no resume while writing on its own saved page"
        );
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_rows_keep_identity_when_an_earlier_row_arrives() {
        if run_isolated("transcript_rows_keep_identity_when_an_earlier_row_arrives") {
            return;
        }
        let mut lines = vec![
            (3, true, "First retained line"),
            (4, false, "Second retained line"),
        ];
        lines.extend((5..517).map(|i| (i, true, "An invented transcript line")));
        let mut rt = navigate_to_live(Live::scene(Phase::Recording, None).scene_feed(&lines));
        rt.update(|s, _| {
            let live = s.live.as_mut().unwrap();
            live.tab = LiveTab::Transcript;
            let mut feed = live.feed.lock().unwrap();
            feed.lines[0].subsec_ms = Some(800);
            feed.version += 1;
        });
        settle_transcript(&mut rt);
        rt.update(|_, tx| tx.focus(TRANSCRIPT_SCROLL, true));
        settle_transcript(&mut rt);
        rt.key(rune::Key::Home.into());
        play_second(&mut rt);
        let path_of = |rt: &Runtime<State>, text: &str| {
            rt.elements()
                .into_iter()
                .find(|el| !el.exiting && el.text.as_deref() == Some(text))
                .unwrap_or_else(|| panic!("missing {text}"))
                .path
        };
        let paths = |rt: &Runtime<State>| {
            ["First retained line", "Second retained line"].map(|text| path_of(rt, text))
        };
        let before = paths(&rt);
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines.insert(
                0,
                LiveLine {
                    seconds: 1,
                    subsec_ms: None,
                    you: true,
                    speaker: None,
                    text: "An earlier line".into(),
                },
            );
            feed.version += 1;
        });
        play_second(&mut rt);
        assert!(transcript_element(&rt, TRANSCRIPT_SCROLL).focused);
        assert_eq!(paths(&rt), before);
        assert!(
            rt.elements()
                .iter()
                .any(|el| !el.exiting && el.text.as_deref() == Some("An earlier line"))
        );
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines.insert(
                1,
                LiveLine {
                    seconds: 3,
                    subsec_ms: Some(100),
                    you: true,
                    speaker: None,
                    text: "Same second earlier".into(),
                },
            );
            feed.version += 1;
        });
        play_second(&mut rt);
        assert_eq!(paths(&rt), before);
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines.remove(1);
            feed.version += 1;
        });
        play_second(&mut rt);
        assert_eq!(paths(&rt), before);
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines[1].text = "First retained line grown".into();
            feed.version += 1;
        });
        play_second(&mut rt);
        assert_eq!(path_of(&rt, "First retained line grown"), before[0]);
        assert_eq!(path_of(&rt, "Second retained line"), before[1]);
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines.insert(
                1,
                LiveLine {
                    seconds: 3,
                    subsec_ms: None,
                    you: true,
                    speaker: None,
                    text: "Markdown survivor".into(),
                },
            );
            feed.version += 1;
        });
        play_second(&mut rt);
        let md_survivor = path_of(&rt, "Markdown survivor");
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines.insert(
                1,
                LiveLine {
                    seconds: 3,
                    subsec_ms: None,
                    you: true,
                    speaker: None,
                    text: "Markdown earlier".into(),
                },
            );
            feed.version += 1;
        });
        play_second(&mut rt);
        assert_eq!(path_of(&rt, "Markdown survivor"), md_survivor);
        rt.update(|s, _| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.lines.remove(1);
            feed.version += 1;
        });
        play_second(&mut rt);
        assert_eq!(path_of(&rt, "Markdown survivor"), md_survivor);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn whole_live_page_transitions_focus_the_destination() {
        if run_isolated("whole_live_page_transitions_focus_the_destination") {
            return;
        }
        let mut rt = navigate_to_live(Live::scene(Phase::Recording, None).scene_feed(&[]));
        rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
        settle_transcript(&mut rt);
        rt.update(|_, tx| tx.focus(TRANSCRIPT_SCROLL, true));
        settle_transcript(&mut rt);
        assert!(transcript_element(&rt, TRANSCRIPT_SCROLL).focused);

        let _work = rt.state.capture_live_work();
        rt.update(|_, tx| tx.focus("meeting-pause", true));
        settle_transcript(&mut rt);
        assert!(transcript_element(&rt, "meeting-pause").focused);
        rt.key(rune::Key::Text(" ".into()).into());
        settle_transcript(&mut rt);
        assert!(rt.state.hex_stop_pending());
        let stop_title = transcript_element(&rt, "live-title");
        assert!(stop_title.focused && stop_title.path.contains("live-stop-progress"));

        rt.update(|s, _| {
            s.hex = Default::default();
            s.live_writer = None;
            scene_making(s, "transcribing");
            s.live.as_mut().unwrap().saved = s.live_notes.text.clone();
        });
        settle_transcript(&mut rt);
        let making_title = transcript_element(&rt, "live-title");
        assert!(making_title.focused && making_title.path.contains("live-making"));

        rt.update(|_, tx| tx.focus("live-back", true));
        settle_transcript(&mut rt);
        assert!(transcript_element(&rt, "live-back").focused);
        rt.key(rune::Key::Text(" ".into()).into());
        settle_transcript(&mut rt);
        assert!(rt.state.page() == nav::Page::Meetings);
        assert!(transcript_element(&rt, "meetings-title-more").focused);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn transcript_error_starts_at_top_on_its_first_frame() {
        if run_isolated("transcript_error_starts_at_top_on_its_first_frame") {
            return;
        }
        let lines = (0..40)
            .map(|i| (i, true, "An invented transcript line"))
            .collect::<Vec<_>>();
        let mut rt = navigate_to_live(Live::scene(Phase::Recording, None).scene_feed(&lines));
        rt.update(|s, _| s.live.as_mut().unwrap().tab = LiveTab::Transcript);
        settle_transcript(&mut rt);
        rt.update(|_, tx| tx.scroll_to_bottom_instant(TRANSCRIPT_SCROLL));
        settle_transcript(&mut rt);
        assert!(transcript_element(&rt, "live-tx-rows").scrolled[1] > 1.0);

        rt.update(|s, tx| {
            let mut feed = s.live.as_ref().unwrap().feed.lock().unwrap();
            feed.error = Some("The synthetic transcript is temporarily unavailable. ".repeat(25));
            feed.version += 1;
            drop(feed);
            assert!(crate::ui::poll(s, 0.0, tx));
        });
        rt.frame(0.0);
        let error = transcript_element(&rt, "live-panel-note");
        assert_eq!(error.role, "alert");
        assert_eq!(error.scrolled[1], 0.0);
        settle_transcript(&mut rt);
        assert_eq!(rt.scroll_at_bottom(TRANSCRIPT_SCROLL), Some(false));
        isolated_process::acknowledge_pass();
    }

    fn observe_external_stop(rt: &mut Runtime<State>) {
        use crate::ui::hex::Msg::ObservedStatus;
        rt.update(|s, tx| {
            let mut stopped = crate::ui::ask_switch_tests::hex_engine_recording();
            stopped.recording = None;
            stopped.meeting_state = "transcribing".into();
            let sample = (Instant::now(), Ok(stopped));
            s.events_tx.send(Hex(ObservedStatus(sample))).unwrap();
            for _ in 0..8 {
                crate::ui::poll(s, 0.0, tx);
                if s.live
                    .as_ref()
                    .is_some_and(|live| live.phase == Phase::Making)
                {
                    break;
                }
            }
        });
        settle_transcript(rt);
        assert_eq!(rt.state.live.as_ref().unwrap().phase, Phase::Making);
    }

    #[test]
    fn external_stop_keeps_notes_retry_reachable() {
        if run_isolated("external_stop_keeps_notes_retry_reachable") {
            return;
        }
        let mut rt = navigate_to_live(Live::new(Phase::Recording, Default::default()));
        let work = rt.state.capture_live_work();
        rt.state.live_notes = TextEdit::default();
        rt.update(|_, tx| tx.focus("live-notes-input", true));
        settle_transcript(&mut rt);
        observe_external_stop(&mut rt);
        rt.key(rune::Key::Text("Keep this".into()).into());
        settle_transcript(&mut rt);
        rt.state.live_flush();
        work.try_iter().for_each(|save| save());
        rt.update(|s, _| {
            assert!(s.live_saved());
        });
        settle_transcript(&mut rt);
        assert!(rt.find("live-save-warning").is_some());
        rt.set_full_keyboard_access(true);
        rt.update(|_, tx| tx.focus("live-back", true));
        settle_transcript(&mut rt);
        assert!(rt.find("live-close-retry").is_some());
        rt.update(|_, tx| tx.focus("live-notes-input", true));
        settle_transcript(&mut rt);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("live-notes-input")));
        for target in ["live-view-notes", "live-close-retry"] {
            rt.key(rune::KeyEvent {
                key: rune::Key::Tab,
                mods: rune::Mods {
                    shift: true,
                    ..Default::default()
                },
            });
            settle_transcript(&mut rt);
            assert!(rt.find("live-editing").is_some());
            assert!(rt.find("live-close-retry").is_some());
            rt.update(|_, tx| assert_eq!(tx.focused(), Some(target)));
        }
        let folder = tempfile::tempdir().unwrap();
        rt.state.live.as_mut().unwrap().folder = Some(folder.path().to_owned());
        rt.key(rune::Key::Text(" ".into()).into());
        settle_transcript(&mut rt);
        work.try_recv().expect("retry queued a save")();
        rt.update(|s, tx| {
            s.live_saved();
            assert_eq!(s.live.as_ref().unwrap().saved, "Keep this");
            tx.focus("live-title", true);
        });
        settle_transcript(&mut rt);
        assert!(rt.find("live-editing").is_none());
        assert!(rt.find("live-making").is_some());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn external_stop_keeps_ask_options_reachable() {
        if run_isolated("external_stop_keeps_ask_options_reachable") {
            return;
        }
        let mut rt = navigate_to_live(Live::new(Phase::Recording, Default::default()));
        rt.state.live_notes = TextEdit::default();
        rt.update(|_, tx| tx.focus("ask-input", true));
        settle_transcript(&mut rt);
        observe_external_stop(&mut rt);
        rt.key(rune::Key::Text("Question".into()).into());
        settle_transcript(&mut rt);
        rt.key(rune::Key::Tab.into());
        settle_transcript(&mut rt);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("ask-options")));
        rt.key(rune::Key::Text(" ".into()).into());
        settle_transcript(&mut rt);
        assert!(rt.state.ask_settings.scope_open);
        assert!(rt.find("ask-options-model").is_some());
        rt.update(|s, tx| s.toggle_ask_hidden(tx));
        settle_transcript(&mut rt);
        assert!(rt.find("ask-input").is_none());
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn external_stop_preserves_focused_drafts() {
        if run_isolated("external_stop_preserves_focused_drafts") {
            return;
        }
        for key in ["ask-input", "live-notes-input"] {
            let editor: fn(&State) -> &TextEdit = if key == "live-notes-input" {
                |s| &s.live_notes
            } else {
                |s| &s.question
            };
            let mut rt = navigate_to_live(Live::new(Phase::Recording, Default::default()));
            let work = rt.state.capture_live_work();
            rt.state.live_notes = TextEdit::default();
            rt.update(|_, tx| tx.focus(key, true));
            settle_transcript(&mut rt);
            rt.key(rune::Key::Text("An invented draft".into()).into());
            settle_transcript(&mut rt);
            assert!(rt.find(key).is_some() && editor(&rt.state).focused);
            assert_eq!(editor(&rt.state).text, "An invented draft");
            observe_external_stop(&mut rt);
            assert!(rt.find(key).is_some() && editor(&rt.state).focused);
            assert_eq!(editor(&rt.state).text, "An invented draft");
            if key == "live-notes-input" {
                rt.key(rune::Key::Text("!".into()).into());
                settle_transcript(&mut rt);
                assert_eq!(editor(&rt.state).text, "An invented draft!");
                rt.state.live_flush();
                work.try_iter().for_each(|save| save());
                rt.state.live_saved();
                let live = rt.state.live.as_ref().unwrap();
                assert_eq!(live.recovered.as_deref(), Some("An invented draft!"));
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn live_recording_shows_elapsed_time_in_the_dock_not_the_header() {
        crate::test_paths::isolate();
        for (width, height) in [
            (1334.0, 900.0),
            (390.0, 900.0),
            (360.0, 900.0),
            (1334.0, 600.0),
            (390.0, 600.0),
            (360.0, 600.0),
        ] {
            let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
            let mut state = State::new();
            crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
            crate::ui::scene_agents(&mut state, &["codex"]);
            let mut live = Live::scene(Phase::Recording, None);
            live.session = Some(meeting_parts::Meeting {
                phase: SavedPhase::Recording,
                parts: vec![meeting_parts::Part {
                    id: "1800000000000-1".into(),
                    started_ms: 1_800_000_000_000,
                    duration_ms: 754_000,
                }],
                ..Default::default()
            });
            state.live = Some(live);
            state.live_open = true;
            let mut hex = crate::ui::ask_switch_tests::hex_engine_recording();
            hex.recording.as_mut().unwrap().title = Some("Supplier review".into());
            assert!(state.on_live());
            let mut rt = Runtime::with_text(
                state,
                view,
                (width, height),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            let (field, _) = rt.presented("ask-input").unwrap();
            assert!(
                field[2] >= 90.0,
                "Ask is squeezed at {width} px without the rail"
            );

            rt.update(|s, _| s.hex.status = Some(Ok(hex)));
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let keyed = |key| {
                elements
                    .iter()
                    .find(|element| element.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key} at {width} px"))
            };
            let pause = keyed("meeting-pause");
            assert!(pause.rect[1] >= 0.0 && pause.rect[1] + pause.rect[3] <= height);
            assert_eq!(pause.label.as_deref(), Some("Pause recording"));
            assert_eq!(pause.help.as_deref(), Some("Pause"));
            assert!(rt.find("meeting-generate").is_none());
            let clock = "12:34";
            assert!(
                rt.find("recording-open").is_none(),
                "the live page already shows the clock at {width} px"
            );
            assert!(rt.find("recording-live-dot").is_none());
            assert!(
                rt.find("live-recording-clock").is_none(),
                "the header repeats the nub clock at {width} px"
            );
            assert!(rt.find("live-recording-sentence").is_none());
            assert!(
                keyed("ask-input").rect[2] >= 90.0,
                "Ask is squeezed at {width} px with the recording rail"
            );
            assert!(rt.find("live-recording-status").is_none());
            let mark = keyed("recording-pill-mark");
            assert!(mark.path.starts_with(&pause.path));
            assert_eq!((mark.rect[2], mark.rect[3]), (22.0, 22.0));
            assert_eq!(keyed("recording-pill-time").text.as_deref(), Some(clock));
            assert!(rt.find("dock-recording-dot").is_none());
        }
    }

    /// A live recording whose part started `started_ago_secs` ago: the persisted duration
    /// is `stored_ms`, and one transcript line is present. Time is injected through the
    /// feed's `last_words` stamp; nothing here sleeps or talks to Hex.
    fn recording_live(started_ago_secs: i64, stored_ms: u64) -> State {
        crate::test_paths::isolate();
        let mut state = State::new();
        let now_ms = chrono::Local::now().timestamp_millis();
        let mut live = Live::new(Phase::Recording, Default::default());
        live.session = Some(meeting_parts::Meeting {
            id: "1800000000000-1".into(),
            phase: SavedPhase::Recording,
            parts: vec![meeting_parts::Part {
                id: "1800000000000-1".into(),
                started_ms: now_ms - started_ago_secs * 1000,
                duration_ms: stored_ms,
            }],
            ..Default::default()
        });
        live.feed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .lines
            .push(LiveLine {
                seconds: 1,
                subsec_ms: None,
                you: false,
                speaker: None,
                text: "An invented transcript line".into(),
            });
        state.live = Some(live);
        state
    }

    fn mark_words_at(state: &mut State, ago: Duration) {
        let live = state.live.as_mut().unwrap();
        let mut feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
        feed.words = 4;
        feed.last_words = Some(Instant::now() - ago);
    }

    fn status_of(state: &State) -> RecordingStatus {
        RecordingStatus::for_live(state, state.live.as_ref())
    }

    #[test]
    fn transcript_lines_keep_recording_when_the_probe_misses() {
        let mut state = recording_live(95, 0);
        mark_words_at(&mut state, Duration::from_secs(2));
        state.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout));
        assert_eq!(status_of(&state), RecordingStatus::Recording);
        let live = state.live.as_ref().unwrap();
        let secs = recording_elapsed_secs(live, live.session.as_ref().unwrap());
        assert!(
            (95..=100).contains(&secs),
            "the timer advances from the part start, got {secs}s"
        );
        assert_ne!(super::super::stamp(secs), "00:00");
        assert!(
            crate::ui::nav::recording_words(&state, false).starts_with("Recording 1:3"),
            "the header keeps its clock: {}",
            crate::ui::nav::recording_words(&state, false)
        );
    }

    #[test]
    fn words_from_before_the_current_part_are_not_evidence() {
        let mut state = recording_live(5, 0);
        mark_words_at(&mut state, Duration::from_secs(8));
        state.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout));
        assert_eq!(status_of(&state), RecordingStatus::Unknown);
    }

    #[test]
    fn a_saved_part_keeps_its_stored_duration() {
        let state = recording_live(600, 42_000);
        let live = state.live.as_ref().unwrap();
        let secs = recording_elapsed_secs(live, live.session.as_ref().unwrap());
        assert_eq!(secs, 42, "a resumed part never counts the paused gap");
    }

    #[test]
    fn adopted_duration_keeps_advancing_after_a_probe_miss() {
        let mut state = recording_live(600, 42_000);
        mark_words_at(&mut state, Duration::from_secs(1));
        state.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout));
        let live = state.live.as_mut().unwrap();
        live.adopt_duration(
            "1800000000000-1",
            42_000,
            chrono::Local::now().timestamp_millis() - 30_000,
            Instant::now() - Duration::from_secs(30),
        );
        let secs = recording_elapsed_secs(live, live.session.as_ref().unwrap());
        assert!(
            (71..=73).contains(&secs),
            "the adopted duration plus wall time since adoption, got {secs}s"
        );
    }

    #[test]
    fn adopted_duration_does_not_count_the_paused_gap_on_resume() {
        let mut state = recording_live(600, 42_000);
        mark_words_at(&mut state, Duration::from_secs(1));
        let live = state.live.as_mut().unwrap();
        live.adopt_duration(
            "1800000000000-1",
            42_000,
            chrono::Local::now().timestamp_millis() - 115_000,
            Instant::now() - Duration::from_secs(115),
        );
        live.stopped = Some(Instant::now() - Duration::from_secs(105));
        live.began = Instant::now() - Duration::from_secs(5);
        let secs = recording_elapsed_secs(live, live.session.as_ref().unwrap());
        assert!(
            (56..=58).contains(&secs),
            "115s since adoption minus the 100s pause over a 42s base, got {secs}s"
        );
    }

    #[test]
    fn adopted_duration_never_moves_backwards_on_a_smaller_observation() {
        let mut state = recording_live(600, 95_000);
        mark_words_at(&mut state, Duration::from_secs(1));
        let live = state.live.as_mut().unwrap();
        live.adopt_duration(
            "1800000000000-1",
            90_000,
            chrono::Local::now().timestamp_millis() - 20_000,
            Instant::now() - Duration::from_secs(20),
        );
        live.adopt_duration(
            "1800000000000-1",
            95_000,
            chrono::Local::now().timestamp_millis(),
            Instant::now(),
        );
        let secs = recording_elapsed_secs(live, live.session.as_ref().unwrap());
        assert!(
            (110..=112).contains(&secs),
            "the shown 110s must not jump back to the observed 95s, got {secs}s"
        );
    }

    #[test]
    fn parts_sync_adopts_a_hex_duration_that_the_timer_keeps_advancing() {
        let mut state = recording_live(600, 0);
        let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
        let recording = status.recording.as_mut().unwrap();
        recording.id = Some("1800000000000-1".into());
        recording.elapsed_seconds = Some(42);
        state.hex.status = Some(Ok(status));
        state.parts_sync();
        let live = state.live.as_ref().unwrap();
        let adopted = live
            .adopted_duration
            .as_ref()
            .expect("parts_sync adopts the observed Hex duration");
        assert_eq!(adopted.part_id, "1800000000000-1");
        assert_eq!(adopted.base_ms, 42_000);
        state.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout));
        {
            let live = state.live.as_mut().unwrap();
            live.feed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .lines
                .push(LiveLine {
                    seconds: 1,
                    subsec_ms: None,
                    you: false,
                    speaker: None,
                    text: "An invented transcript line".into(),
                });
            let adopted = live.adopted_duration.as_mut().unwrap();
            adopted.wall_ms -= 30_000;
            adopted.at -= Duration::from_secs(30);
        }
        mark_words_at(&mut state, Duration::from_secs(1));
        let live = state.live.as_ref().unwrap();
        let secs = recording_elapsed_secs(live, live.session.as_ref().unwrap());
        assert!(
            secs > 42,
            "the timer keeps advancing from the adopted 42s after a probe miss, got {secs}s"
        );
    }

    fn recording_status_with_start(
        id: Option<&str>,
        started_ms: i64,
        elapsed_seconds: u64,
    ) -> sidenote::hex_engine::EngineState {
        let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
        let recording = status.recording.as_mut().unwrap();
        recording.id = id.map(str::to_owned);
        recording.since = Some(
            std::time::SystemTime::UNIX_EPOCH
                + Duration::from_millis(u64::try_from(started_ms).unwrap()),
        );
        recording.elapsed_seconds = Some(elapsed_seconds);
        status
    }

    #[test]
    fn parts_sync_advances_idless_recording_when_start_matches() {
        let mut state = recording_live(60, 10_000);
        let started_ms = state.live.as_ref().unwrap().session.as_ref().unwrap().parts[0].started_ms;
        state.hex.status = Some(Ok(recording_status_with_start(None, started_ms, 60)));
        state.parts_sync();
        let live = state.live.as_ref().unwrap();
        let meeting = live.session.as_ref().unwrap();
        let duration_ms = meeting.parts[0].duration_ms;
        assert!(
            duration_ms > 10_000,
            "matching id-less recording advances saved duration, got {duration_ms}ms"
        );
        let adopted = live
            .adopted_duration
            .as_ref()
            .expect("matching id-less recording adopts its duration");
        assert_eq!(adopted.part_id, "1800000000000-1");
        assert_eq!(adopted.base_ms, duration_ms);
        let secs = recording_elapsed_secs(live, meeting);
        assert!(
            secs > 10,
            "matching id-less recording advances the dock timer, got {secs}s"
        );
    }

    #[test]
    fn parts_sync_ignores_idless_recording_outside_start_tolerance() {
        let mut state = recording_live(60, 10_000);
        let started_ms = state.live.as_ref().unwrap().session.as_ref().unwrap().parts[0].started_ms;
        let offset = i64::try_from(STOP_START_TOLERANCE_MS).unwrap() + 5_000;
        state.hex.status = Some(Ok(recording_status_with_start(
            None,
            started_ms - offset,
            65,
        )));
        state.parts_sync();
        let live = state.live.as_ref().unwrap();
        let meeting = live.session.as_ref().unwrap();
        assert_eq!(meeting.parts[0].duration_ms, 10_000);
        assert!(live.adopted_duration.is_none());
        assert_eq!(recording_elapsed_secs(live, meeting), 10);
    }

    #[test]
    fn parts_sync_ignores_recording_with_different_id() {
        let mut state = recording_live(60, 10_000);
        let started_ms = state.live.as_ref().unwrap().session.as_ref().unwrap().parts[0].started_ms;
        state.hex.status = Some(Ok(recording_status_with_start(
            Some("other-meeting"),
            started_ms,
            60,
        )));
        state.parts_sync();
        let live = state.live.as_ref().unwrap();
        let meeting = live.session.as_ref().unwrap();
        assert_eq!(meeting.parts[0].duration_ms, 10_000);
        assert!(live.adopted_duration.is_none());
        assert_eq!(recording_elapsed_secs(live, meeting), 10);
    }

    #[test]
    fn parts_sync_ignores_idless_recording_when_paused() {
        let mut state = recording_live(60, 10_000);
        let started_ms = state.live.as_ref().unwrap().session.as_ref().unwrap().parts[0].started_ms;
        state.live.as_mut().unwrap().phase = Phase::Paused;
        state.hex.status = Some(Ok(recording_status_with_start(None, started_ms, 60)));
        state.parts_sync();
        let live = state.live.as_ref().unwrap();
        let meeting = live.session.as_ref().unwrap();
        assert_eq!(meeting.parts[0].duration_ms, 10_000);
        assert!(live.adopted_duration.is_none());
        assert_eq!(recording_elapsed_secs(live, meeting), 10);
    }

    #[test]
    fn mismatched_observation_keeps_recording_while_lines_arrive() {
        let mut state = recording_live(95, 0);
        mark_words_at(&mut state, Duration::from_secs(1));
        let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
        let recording = status.recording.as_mut().unwrap();
        recording.id = Some("other-meeting".into());
        recording.elapsed_seconds = Some(10);
        state.hex.status = Some(Ok(status));
        assert_eq!(status_of(&state), RecordingStatus::Recording);
    }

    #[test]
    fn silence_beyond_the_bound_is_unknown_and_status_returns_to_recording() {
        let mut state = recording_live(95, 0);
        mark_words_at(&mut state, LIVE_EVIDENCE_BOUND + Duration::from_secs(1));
        state.hex.status = None;
        assert_eq!(status_of(&state), RecordingStatus::Unknown);
        assert_eq!(
            RecordingStatus::Unknown.label(),
            "Checking the recording\u{2026}"
        );
        let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
        let recording = status.recording.as_mut().unwrap();
        recording.id = Some("1800000000000-1".into());
        recording.elapsed_seconds = Some(100);
        state.hex.status = Some(Ok(status));
        assert_eq!(status_of(&state), RecordingStatus::Recording);
    }

    #[test]
    fn scenes_never_count_as_live_evidence() {
        crate::test_paths::isolate();
        let mut state = State::new();
        let live = Live::scene(Phase::Recording, None).scene_feed(&[(
            1,
            false,
            "An invented transcript line",
        )]);
        state.live = Some(live);
        state.hex.status = None;
        assert_eq!(status_of(&state), RecordingStatus::Unknown);
    }

    #[test]
    fn stopped_transcribing_renders_calm_in_page_status_without_banner() {
        let _scoped = crate::test_paths::scoped();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        super::super::parts_scene(&mut state, "finishing");
        assert_eq!(
            crate::ui::hex::recorder_start_block_reason(&state),
            Some(crate::ui::hex::NATIVE_UNAVAILABLE)
        );
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        let assert_calm_in_page = |rt: &Runtime<State>| {
            let p = theme::palette(rt.state.theme_mode.is_dark(rt.env().system_dark));
            let elements = rt.elements();
            assert!(
                elements
                    .iter()
                    .all(|el| el.key.as_deref() != Some("hex-error")
                        && el.role != "alert"
                        && el.fill != p.warnbg),
                "stopped-transcribing must not render a banner or alert"
            );
            let status = elements
                .iter()
                .find(|el| el.key.as_deref() == Some("meeting-finishing-transcript"))
                .expect("in-page finishing status");
            assert_eq!(status.role, "status");
            let text = status.text.as_deref().unwrap_or("");
            assert_eq!(
                text,
                "Finishing the transcript\u{2026} \u{b7} 12:34 recorded"
            );
            assert!(!text.contains("Hex"));
            assert_eq!(status.text_color, Some(p.soft));
            assert_ne!(status.text_color, Some(p.warn));
        };
        assert_calm_in_page(&rt);

        rt.update(|s, _| {
            s.hex.error = None;
            s.hex.notes_error.insert(
                s.live
                    .as_ref()
                    .unwrap()
                    .session
                    .as_ref()
                    .unwrap()
                    .id
                    .clone(),
                super::super::PART_FINISHING_WAIT,
            );
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_calm_in_page(&rt);

        rt.update(|s, _| s.hex.error = Some("Could not save paused meeting."));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("hex-error").is_some());
    }

    fn shown(rt: &Runtime<State>, key: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| el.key.as_deref() == Some(key))
    }

    fn isolated_state() -> (crate::test_paths::Scoped, State) {
        let scoped = crate::test_paths::scoped();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let mut state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        crate::ui::scene_agents(&mut state, &["codex"]);
        (scoped, state)
    }

    fn finishing_scene() -> (crate::test_paths::Scoped, State, String) {
        let (scoped, mut state) = isolated_state();
        super::super::parts_scene(&mut state, "finishing");
        let id = state
            .live
            .as_ref()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .id
            .clone();
        (scoped, state, id)
    }

    fn render_live_scene(scene: &str) -> (crate::test_paths::Scoped, Runtime<State>) {
        let (scoped, mut state) = isolated_state();
        super::super::parts_scene(&mut state, scene);
        (scoped, render_finishing(state))
    }

    fn render_finishing(state: State) -> Runtime<State> {
        let mut rt = Runtime::with_text(
            state,
            view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    /// An installed recorder that has stopped answering: the relaunch can start it.
    fn dead_recorder(state: &mut State) {
        state.hex.installation = sidenote::hex_install::Installation::Installed {
            version: "test".into(),
            exe: "fixture/hex.exe".into(),
        };
        state.hex_set_recorder_status_for_tests(Err(sidenote::hex_engine::HexError::HexNotRunning));
    }

    #[test]
    fn missing_recorder_shows_the_alert_without_an_inert_relaunch() {
        let (_scoped, mut state, id) = finishing_scene();
        dead_recorder(&mut state);
        state.hex.installation = sidenote::hex_install::Installation::Missing;
        assert!(state.hex_finishing_failed(&id));
        let rt = render_finishing(state);
        assert!(
            shown(&rt, "meeting-finishing-failed"),
            "the alert still explains the stuck transcript"
        );
        assert!(
            !shown(&rt, "meeting-finishing-relaunch"),
            "a relaunch that cannot start anything must not be offered"
        );
    }

    #[test]
    fn finishing_calm_does_not_persist_after_recorder_death() {
        let (_scoped, mut state, id) = finishing_scene();
        assert!(state.hex_finishing_transcript(&id));
        // The recorder dies after Stop.
        dead_recorder(&mut state);
        assert!(
            !state.hex_finishing_transcript(&id),
            "calm persists after recorder died"
        );
        let expected = "The recorder stopped before the transcript finished.";
        let rt = render_finishing(state);
        let elements = rt.elements();
        assert!(
            !shown(&rt, "meeting-finishing-transcript"),
            "calm status still shown after recorder died"
        );
        let failed = elements
            .iter()
            .find(|el| el.key.as_deref() == Some("meeting-finishing-failed"))
            .expect("escalated finishing error missing");
        assert_eq!(failed.text.as_deref(), Some(expected));
        assert_eq!(failed.role, "alert");
        assert!(
            !shown(&rt, "meeting-finishing-relaunch"),
            "failed finishing must not offer a recorder relaunch"
        );
    }

    #[test]
    fn slow_status_keeps_the_finishing_calm() {
        let (_scoped, mut state, id) = finishing_scene();
        // A slow answer is not a dead recorder: Hex never said it stopped.
        state.hex.status = Some(Err(sidenote::hex_engine::HexError::Timeout));
        assert!(!state.hex.connection.stopped());
        assert!(state.hex_finishing_transcript(&id));
        assert!(!state.hex_finishing_failed(&id));
        let rt = render_finishing(state);
        assert!(
            shown(&rt, "meeting-finishing-transcript"),
            "slow recorder must stay calm while it never reported stopping"
        );
        assert!(
            !shown(&rt, "meeting-finishing-failed"),
            "a timeout must not escalate the finishing wait"
        );
    }

    #[test]
    fn stale_connection_keeps_the_finishing_calm() {
        let (_scoped, mut state, id) = finishing_scene();
        // The window hid and polling paused past the freshness bound, but the
        // last answer was Ok: nothing said the recorder stopped.
        state.hex_expire_connection_for_tests();
        assert!(!state.hex.connection.stopped());
        assert!(state.hex_finishing_transcript(&id));
        assert!(!state.hex_finishing_failed(&id));
        let rt = render_finishing(state);
        assert!(
            shown(&rt, "meeting-finishing-transcript"),
            "stale sample must stay calm while the recorder never reported stopping"
        );
        assert!(
            !shown(&rt, "meeting-finishing-failed"),
            "an expired connection must not escalate the finishing wait"
        );
    }

    #[test]
    fn dead_recorder_flags_only_the_finishing_meeting() {
        let (_scoped, mut state, id) = finishing_scene();
        dead_recorder(&mut state);
        assert!(state.hex_finishing_failed(&id));
        assert!(!state.hex_finishing_transcript(&id));
        // A meeting with no finishing wait is untouched by another meeting's
        // escalation, while a notes-only wait for that meeting still escalates.
        let other = "other-meeting";
        assert!(!state.hex_has_finishing(other));
        assert!(!state.hex_finishing_failed(other));
        assert!(!state.hex_finishing_transcript(other));
        state
            .hex
            .notes_error
            .insert(other.into(), super::super::PART_FINISHING_WAIT);
        assert!(state.hex_finishing_failed(other));
        let rt = render_finishing(state);
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|el| el.key.as_deref() == Some("meeting-finishing-failed"))
                .count(),
            1,
            "exactly the finishing meeting escalates"
        );
    }

    #[test]
    fn finishing_calm_returns_when_the_recorder_recovers() {
        let (_scoped, mut state, id) = finishing_scene();
        let healthy = state
            .hex
            .status
            .clone()
            .and_then(|result| result.ok())
            .expect("scene reports a live recorder");
        assert!(healthy.meeting_state == "transcribing");
        dead_recorder(&mut state);
        assert!(state.hex_finishing_failed(&id));
        // The recorder answers again with the transcript still finishing.
        state.hex_set_recorder_status_for_tests(Ok(healthy));
        assert!(!state.hex_finishing_failed(&id));
        assert!(state.hex_finishing_transcript(&id));
        let rt = render_finishing(state);
        assert!(
            shown(&rt, "meeting-finishing-transcript"),
            "calm line must return on recovery"
        );
        assert!(
            !shown(&rt, "meeting-finishing-failed"),
            "escalation must clear on recovery"
        );
    }

    #[test]
    fn failed_finishing_offers_no_recorder_restart() {
        let (_scoped, mut state, id) = finishing_scene();
        dead_recorder(&mut state);
        assert!(state.hex_finishing_failed(&id));
        let rt = render_finishing(state);
        assert!(
            shown(&rt, "meeting-finishing-failed"),
            "escalation must persist while the recorder is still down"
        );
        assert!(
            !shown(&rt, "meeting-finishing-relaunch"),
            "failed finishing must not offer a recorder relaunch"
        );
        assert!(
            rt.elements().iter().all(|el| {
                !el.label
                    .as_deref()
                    .is_some_and(|label| label.contains("Restart recorder"))
            }),
            "no control may offer Restart recorder for recording"
        );
    }

    fn stuck_making_scene(own: bool) -> (crate::test_paths::Scoped, Runtime<State>, String) {
        let (scoped, mut state) = isolated_state();
        super::super::scene_making(&mut state, "transcribing");
        // The making page has no session; the live meeting is named by the feed.
        let live = state
            .live
            .as_ref()
            .unwrap()
            .meeting_id()
            .expect("scene hint names the live meeting");
        let write = if own {
            live.clone()
        } else {
            "other-meeting".into()
        };
        crate::ui::hex::stop::scene_finishing(&mut state, &write);
        state.live.as_mut().unwrap().phase = Phase::Making;
        dead_recorder(&mut state);
        (scoped, render_finishing(state), live)
    }

    #[test]
    fn making_page_escalates_only_for_the_live_meeting() {
        let (_scoped, rt, id) = stuck_making_scene(true);
        assert!(rt.state.hex_finishing_failed(&id));
        assert!(
            shown(&rt, "meeting-finishing-failed"),
            "making page must escalate its own stuck transcript"
        );
        assert!(
            !shown(&rt, "meeting-finishing-relaunch"),
            "making page must not offer a recorder relaunch"
        );
        assert!(
            rt.elements()
                .iter()
                .all(|el| { el.text.as_deref() != Some(crate::ui::hex::stop::FINISHING) }),
            "making page must not show the calm line while the recorder is down"
        );
    }

    #[test]
    fn making_page_stays_calm_when_another_meeting_is_stuck() {
        let (_scoped, rt, live_id) = stuck_making_scene(false);
        assert!(!rt.state.hex_finishing_failed(&live_id));
        assert!(
            rt.elements()
                .iter()
                .any(|el| { el.text.as_deref() == Some(crate::ui::hex::stop::FINISHING) }),
            "making page must stay calm for another meeting's stuck transcript"
        );
        assert!(
            !shown(&rt, "meeting-finishing-failed"),
            "another meeting's escalation must not leak onto this page"
        );
    }
}
