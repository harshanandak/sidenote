use super::*;
use sidenote::core::meeting_parts::{self, Meeting, Phase as SavedPhase};

#[cfg(test)]
pub(super) fn layout_status(s: &mut State, elapsed: Option<u64>) {
    let status = elapsed
        .map(|elapsed| {
            let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
            let recording = status.recording.as_mut().unwrap();
            let session = s.live.as_ref().unwrap().session.as_ref().unwrap();
            recording.id = Some(session.parts[0].id.clone());
            recording.elapsed_seconds = Some(elapsed);
            status
        })
        .ok_or(sidenote::hex_engine::HexError::Timeout);
    s.hex_apply(hex::Msg::ObservedStatus((Instant::now(), status)));
}
pub(in crate::ui) fn scene(s: &mut State, state: &str) {
    if state == "failed" {
        crate::ui::notes_scene::meeting(s, "helper-missing");
    }
    let recording = state == "recording" || state == "transcript" || state == "resumed";
    hex::scene(s, recording);
    let id = s
        .meetings
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| "1800000000000-1".into());
    let mut m = Meeting {
        id: id.clone(),
        phase: if recording {
            SavedPhase::Recording
        } else {
            SavedPhase::Paused
        },
        parts: vec![meeting_parts::Part {
            id: id.clone(),
            started_ms: 1800000000000,
            duration_ms: 754000,
        }],
        ..Default::default()
    };
    if state == "done" || state == "stale" {
        m.notes_parts = 1;
        m.requested_parts = 1;
    }
    if state == "stale" || state == "resumed" {
        m.parts.push(meeting_parts::Part {
            id: "1800001000000-2".into(),
            started_ms: 1800001000000,
            duration_ms: 62000,
        });
    }
    if state == "writing" {
        m.requested_parts = 1;
        s.ai_notes.jobs.insert(
            id.clone(),
            crate::ui::notes_status::Job {
                state: sidenote::core::notes::JobState::Running,
                helper: Some(sidenote::core::notes::Helper::Claude),
                updated_at: chrono::Utc::now().timestamp_millis(),
                ..crate::ui::notes_status::Job::queued()
            },
        );
    }
    if state == "done" || state == "writing" || state == "failed" {
        m.phase = SavedPhase::Ended;
    }
    let mut live = Live::scene(
        if recording {
            Phase::Recording
        } else if state == "writing" || state == "failed" {
            Phase::Making
        } else {
            Phase::Paused
        },
        Some("Supplier review"),
    )
    .scene_feed(&[
        (0, false, "The freight quote includes the port charges."),
        (15, true, "Can we keep the old rate for two shipments?"),
        (50, false, "I will check the handling fee."),
    ]);
    if state == "resumed" {
        let mut feed = live.feed.lock().unwrap_or_else(|e| e.into_inner());
        feed.lines.push(LiveLine {
            subsec_ms: None,
            seconds: 724,
            you: false,
            speaker: None,
            text: "Recording resumed".into(),
        });
        feed.lines.push(LiveLine {
            subsec_ms: None,
            seconds: 730,
            you: true,
            speaker: None,
            text: "The volume is confirmed for Friday.".into(),
        });
    }
    if recording
        && let Some(Ok(status)) = &mut s.hex.status
        && let Some(recording) = &mut status.recording
    {
        recording.id = m.parts.last().map(|part| part.id.clone());
    }
    if state == "finishing" {
        crate::ui::hex::stop::scene_finishing(s, &id);
    }
    live.session = Some(m);
    s.live = Some(live);
    s.live_open = true;
    if state == "failed" {
        s.selected = None;
    }
    s.live_notes = TextEdit::new(
        "Check the handling fee on the freight quote.
Confirm volume by Friday.",
    );
    if state == "done" || state == "stale" {
        s.selected = Some(id);
        s.live_open = false;
    }
}

/// The live page before its first recording: a real live page with no meeting
/// session yet, so the capsule offers Start rather than a meeting action.
pub(in crate::ui) fn pre_recording(s: &mut State) {
    hex::scene(s, false);
    s.live = Some(Live::scene(Phase::Paused, None));
    s.live_open = true;
}

/// Meeting B open while meeting A keeps its own active recording or notes job.
/// The scenes use two distinct part records because the control table is the
/// isolation regression in visual form.
pub(in crate::ui) fn isolation(s: &mut State, active: &str, shown: &str) {
    if s.meetings.is_empty() {
        crate::ui::notes_scene::meeting(s, "done");
        s.selected = None;
    }
    scene(s, active);
    let root = sidenote::core::state_dir();
    let b_id = "1800002000000-2";
    let mut saved = Meeting::begin(&root, b_id, 1800002000000).unwrap();
    saved.parts[0].duration_ms = 754000;
    saved.phase = if shown == "ended" {
        SavedPhase::Ended
    } else {
        SavedPhase::Paused
    };
    saved.save(&root).unwrap();
    let mut page = s
        .meetings
        .first()
        .expect("isolation fixture meeting")
        .clone();
    page.id = b_id.into();
    page.title = "Design review".into();
    page.diary_title = page.title.clone();
    page.notes = "Check whether the launch date can move.".into();
    s.meetings.push(page);
    s.selected = Some(b_id.into());
    s.live_open = false;
}

/// The screens fixture's meeting open on its own page while it records, or after a pause. The
/// session lives in memory only, so nothing is written.
pub(in crate::ui) fn scene_over(s: &mut State, recording: bool) {
    crate::ui::scene_screens(s);
    hex::scene(s, recording);
    let id = crate::ui::SCREENS_MEETING;
    let mut live = Live::scene(
        if recording {
            Phase::Recording
        } else {
            Phase::Paused
        },
        None,
    );
    live.session = Some(Meeting {
        id: id.into(),
        phase: if recording {
            SavedPhase::Recording
        } else {
            SavedPhase::Paused
        },
        parts: vec![meeting_parts::Part {
            id: id.into(),
            started_ms: 1793955600000,
            duration_ms: 754000,
        }],
        ..Default::default()
    });
    s.live = Some(live);
}
