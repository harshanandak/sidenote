use super::*;

#[test]
fn generation_changes_only_when_new_work_is_queued() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    let saved = || queue::read(&root.0, ID).unwrap().unwrap();

    enqueue(&root.0, &settings, None);
    let original = saved().generation.expect("queued generation");
    enqueue(&root.0, &settings, Some(Request::MakeNotes));
    assert_eq!(saved().generation.as_ref(), Some(&original));

    drain(&root.0, &settings, &mut Fake::new(vec![Err(Failure::Busy)]));
    assert_eq!(saved().generation.as_ref(), Some(&original));
    drain(
        &root.0,
        &settings,
        &mut Fake::new(vec![Ok(summary()), Ok(sorted())]),
    );
    assert!(matches!(saved().state, JobState::Done { .. }));
    assert_eq!(saved().generation.as_ref(), Some(&original));

    enqueue(&root.0, &settings, Some(Request::MakeNotes));
    assert!(matches!(saved().state, JobState::Done { .. }));
    assert_eq!(saved().generation.as_ref(), Some(&original));

    let manifest = folder.join("manifest.json");
    let complete = fs::read(&manifest).unwrap();
    fs::write(&manifest, br#"{"status":"recording"}"#).unwrap();
    let job_path = root.0.join("local/notes-jobs").join(format!("{ID}.json"));
    let previous = fs::read(&job_path).unwrap();
    assert!(queue::regenerate_in(&root.0, meetings, ID, &settings).is_err());
    assert_eq!(fs::read(job_path).unwrap(), previous);
    fs::write(manifest, complete).unwrap();

    queue::regenerate_in(&root.0, meetings, ID, &settings).unwrap();
    let replacement = saved();
    assert!(matches!(replacement.state, JobState::Queued));
    assert_ne!(
        replacement.generation.expect("replacement generation"),
        original
    );
}

#[test]
fn legacy_queued_job_still_completes_without_a_generation() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    enqueue(&root.0, &settings, None);
    let path = root.0.join("local/notes-jobs").join(format!("{ID}.json"));
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("generation");
    store_io::write(&path, &legacy).unwrap();

    let queued = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(queued.state, JobState::Queued));
    assert!(queued.generation.is_none());
    let mut helper = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &settings, &mut helper);

    let done = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(
        done.state,
        JobState::Done {
            tasks_failed: false,
            ..
        }
    ));
    assert!(done.generation.is_none());
    assert_eq!(helper.calls.len(), 2);
    assert!(folder.join("english-summary.json").is_file());
}

#[test]
fn attempt_budget_is_monotonic_and_duplicate_cancel_keeps_the_first_stop() {
    use crate::core::notes::attempt::{Budget, Cause, Stop};
    use std::time::Instant;

    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut budget = Budget::new(start);
    assert_eq!(budget.work_by(), after(110));
    assert_eq!(budget.stop(after(109), false), None);
    let timeout = Stop {
        cause: Cause::TimedOut,
        cleanup_by: after(120),
    };
    assert_eq!(budget.stop(after(115), false), Some(timeout));
    assert_eq!(budget.stop(after(121), true), Some(timeout));

    let mut budget = Budget::new(start);
    let cancel = Stop {
        cause: Cause::Cancelled,
        cleanup_by: after(40),
    };
    assert_eq!(budget.stop(after(30), true), Some(cancel));
    assert_eq!(budget.stop(after(35), true), Some(cancel));
    assert_eq!(budget.stop(after(110), false), Some(cancel));
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn cancel_signal_matches_only_the_running_attempt() {
    use crate::core::notes::attempt::{Identity, active, request_cancel};

    struct Probe<'a> {
        root: &'a Path,
        previous: Option<Identity>,
        current: Option<Identity>,
        running_row: Option<queue::Job>,
        cancel_self: bool,
        fake: Fake,
    }
    impl Run for Probe<'_> {
        fn installed(&self, _: Helper) -> bool {
            true
        }

        fn run(
            &mut self,
            helper: Helper,
            model: &str,
            prompt: String,
            timeout: Duration,
        ) -> Result<String, Failure> {
            let current = active(self.root, ID).unwrap().unwrap();
            if let Some(previous) = &self.previous {
                let accepted = request_cancel(self.root, previous).unwrap();
                assert!(!accepted, "stale cancel accepted");
                assert_ne!(&current, previous);
            }
            if self.current.is_none() {
                assert!(!current.cancelled(self.root).unwrap());
                if self.cancel_self {
                    assert!(request_cancel(self.root, &current).unwrap());
                    assert!(request_cancel(self.root, &current).unwrap());
                }
                self.current = Some(current.clone());
                self.running_row = queue::read(self.root, ID).unwrap();
            }
            assert_eq!(current.cancelled(self.root).unwrap(), self.cancel_self);
            self.fake.run(helper, model, prompt, timeout)
        }
    }

    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    let saved = || queue::read(&root.0, ID).unwrap().unwrap();
    let mut probe = Probe {
        root: &root.0,
        previous: None,
        current: None,
        running_row: None,
        cancel_self: true,
        fake: Fake::new(vec![Err(Failure::Busy)]),
    };
    enqueue(&root.0, &settings, None);
    assert!(active(&root.0, ID).unwrap().is_none());
    queue::drain(&root.0, meetings, &mut probe, || Ok(settings.clone())).unwrap();
    let first = probe.current.take().unwrap();
    assert!(!first.cancelled(&root.0).unwrap());
    assert!(active(&root.0, ID).unwrap().is_none());

    let deferred = saved();
    assert!(matches!(
        deferred.state,
        JobState::BackendError {
            next_try_ms: None,
            exit: None
        }
    ));
    assert_eq!(
        deferred.generation,
        probe.running_row.as_ref().unwrap().generation
    );
    let mut requeued = deferred.clone();
    requeued.state = JobState::Queued;
    store_io::write(
        &root.0.join("local/notes-jobs").join(format!("{ID}.json")),
        &requeued,
    )
    .unwrap();
    probe.previous = Some(first);
    probe.cancel_self = false;
    probe.fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    queue::drain(&root.0, meetings, &mut probe, || Ok(settings.clone())).unwrap();
    let second = probe.current.take().unwrap();
    let running = probe.running_row.as_ref().unwrap();
    assert_eq!(running.generation, deferred.generation);
    assert!(matches!(saved().state, JobState::Done { .. }));

    queue::regenerate_in(&root.0, meetings, ID, &settings).unwrap();
    probe.previous = Some(second);
    probe.fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    queue::drain(&root.0, meetings, &mut probe, || Ok(settings.clone())).unwrap();
    let last = probe.current.take().unwrap();
    assert!(!last.cancelled(&root.0).unwrap());
    assert!(active(&root.0, ID).unwrap().is_none());

    // A surviving row cannot establish ownership after the job lock is released.
    let job_path = root.0.join("local/notes-jobs").join(format!("{ID}.json"));
    store_io::write(&job_path, &probe.running_row.unwrap()).unwrap();
    assert!(active(&root.0, ID).unwrap().is_none());
    assert!(!request_cancel(&root.0, &last).unwrap());
}

#[test]
fn process_identity_lookup_error_does_not_fail_summary() {
    use crate::core::notes::attempt::FAIL_PROCESS_START;

    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    enqueue(&root.0, &settings, None);
    FAIL_PROCESS_START.set(true);
    let mut helper = Fake::new(vec![Ok(summary()), Ok(sorted())]);
    drain(&root.0, &settings, &mut helper);

    assert!(!FAIL_PROCESS_START.get());
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(
        matches!(job.state, JobState::Done { .. }),
        "{:?}",
        job.state
    );
    assert_eq!(helper.calls.len(), 2);
    assert!(folder.join("english-summary.json").is_file());
}
