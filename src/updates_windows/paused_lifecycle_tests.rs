use super::*;
use crate::core::meeting_parts::{self, Meeting};
use std::cell::Cell;

fn idle_recorder() -> Result<(), String> {
    recording_idle_with(
        Ok(EngineState {
            running: true,
            version: "synthetic".into(),
            protocol: hex_engine::PROTOCOL,
            recording: None,
            meeting_state: "idle".into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: serde_json::from_value(serde_json::json!({})).unwrap(),
            labs: Box::default(),
        }),
        || panic!("idle status should not probe the process"),
    )
}

fn apply_in(root: &Path, intent: ApplyIntent, launches: &Cell<usize>) -> Result<(), String> {
    let handoff = |_: &mut dyn FnMut(Phase)| {
        attempt(
            root,
            intent,
            Target::new(PACKAGE, "stable", TARGET),
            idle_recorder,
            |()| {
                launches.set(launches.get() + 1);
                Ok(())
            },
        )
    };
    apply_installed(
        root,
        true,
        || false,
        |_| serde_json::Value::Null,
        |_| {
            assert!(activity_at(root, ActivityKind::Ask, None).is_err());
            assert_eq!(apply_ready(true, drop, handoff, |_| {})?, HandedOff);
            Ok(())
        },
    )
}

#[test]
fn paused_session_admits_manual_and_automatic_install_only_after_writers_release() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path();
    let mut paused = Meeting::begin(state, "300-3", 123_000).unwrap();
    paused.pause(state).unwrap();
    let saved = || meeting_parts::read(state, &paused.id).unwrap().unwrap();

    for intent in [Manual, Automatic] {
        let updates = tempfile::tempdir().unwrap();
        let root = updates.path();
        ready(root, Stable, TARGET);
        let pending_at_startup = || {
            start_installed(
                root,
                Instant::now(),
                |_, _| panic!("unexpected listener recovery"),
                |_| Ok(()),
                || false,
                |_| Ok(PipelineCompletion::NotConfigured),
                || pending(root, Stable).is_some(),
                |_| serde_json::Value::Null,
            )
            .unwrap()
        };
        let launches = Cell::new(0);
        let apply = |actual_intent| {
            assert!(actual_intent == intent);
            apply_in(root, actual_intent, &launches)
        };
        let run = || match intent {
            Manual => apply(Manual),
            Automatic => apply_pending(pending_at_startup(), apply),
        };

        let writer = activity_at(root, ActivityKind::Ask, None).unwrap();
        assert_eq!(
            run().unwrap_err(),
            "Wait for Ask, routing and notes jobs to finish before installing."
        );
        assert_eq!(launches.get(), 0);
        drop(writer);
        run().unwrap();
        assert_eq!(launches.get(), 1);
        assert_eq!(saved().phase, meeting_parts::Phase::Paused);
        assert_eq!(saved().start_ms(), Some(123_000));
    }
}
