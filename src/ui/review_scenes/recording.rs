//! A recording whose audio is no longer saved, and the live page's More menu.
use super::Scene;
#[cfg(windows)]
use super::kit::{self, Gallery};
use crate::ui::{ALL_AGENTS, State, live, scene_agents};
use sidenote::recorder::{BackendKind, RecorderBackend};
use sidenote_recorder::{
    Availability, Levels, RecorderError, RecorderStatus, RecordingId, StartRequest, StopReport,
};
use std::sync::Arc;

pub(in crate::ui) const SCENES: &[Scene] = &[
    ("live-saving-failed", saving_failed),
    ("live-more-menu", more_menu),
    #[cfg(windows)]
    ("nub-saving-failed", |s| nub(s, false)),
    #[cfg(windows)]
    ("nub-saving-failed-open", |s| nub(s, true)),
];

/// A recorder still capturing after its saving failed. It starts and stops nothing.
struct SavingFailed {
    id: RecordingId,
    started_at_ms: u64,
    saved_ms: u64,
}

impl RecorderBackend for SavingFailed {
    fn kind(&self) -> BackendKind {
        BackendKind::Native
    }

    fn availability(&self) -> Availability {
        Availability::Ready
    }

    fn start(&self, _: &StartRequest) -> Result<RecordingId, RecorderError> {
        Err(RecorderError::Busy)
    }

    fn stop(&self, _: &RecordingId) -> Result<StopReport, RecorderError> {
        Err(RecorderError::NotRecording)
    }

    fn saving_progress(&self, _: &RecordingId) -> Option<(u64, bool)> {
        Some((self.saved_ms, true))
    }

    fn status(&self) -> Result<RecorderStatus, RecorderError> {
        Ok(RecorderStatus::Recording {
            id: self.id.clone(),
            started_at_ms: self.started_at_ms,
        })
    }

    fn levels(&self) -> Result<Option<Levels>, RecorderError> {
        Ok(None)
    }
}

fn saving_failed(s: &mut State) {
    live::parts_scene(s, "recording");
    scene_agents(s, ALL_AGENTS);
    let session = s.live.as_ref().and_then(|live| live.session.as_ref());
    let part = &session.expect("the recording scene has a session").parts[0];
    s.hex.native_recorder = Some(Arc::new(SavingFailed {
        id: RecordingId::new(part.id.clone()).expect("the scene's part id is a recording id"),
        started_at_ms: part.started_ms.unsigned_abs(),
        saved_ms: part.duration_ms,
    }));
    let snapshot = s.native_live_snapshot().expect("the recorder is recording");
    s.apply_native_live(snapshot);
}

#[cfg(windows)]
fn nub(s: &mut State, open: bool) {
    saving_failed(s);
    s.config.meeting_icon_enabled = true;
    kit::scene(s, Gallery::Nub { open });
}

/// The live page has this menu only while the meeting is paused.
fn more_menu(s: &mut State) {
    live::parts_scene(s, "paused");
    scene_agents(s, ALL_AGENTS);
    s.more_menu = s.paused_delete_id().map(|id| format!("more-live-{id}"));
}

#[test]
fn saving_failed_scene_reaches_the_live_notice() {
    crate::test_paths::isolate();
    let detect = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
    let mut s = State::new();
    crate::ui::hex::SKIP_INSTALL_DETECT.set(detect);
    saving_failed(&mut s);
    assert!(s.on_live() && s.native_live_snapshot().unwrap().saving_failed);
    assert!(s.notice.is_some());
}
