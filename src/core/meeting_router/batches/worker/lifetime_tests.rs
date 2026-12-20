use super::super::tests::ranges;
use super::signals::Signal;
use super::tests::{command, start, start_with_clock};
use super::*;

fn observe_response_deadline(
    clock: Clock,
    release_controller: Option<Sender<()>>,
) -> Receiver<Duration> {
    let (at_deadline, deadline_hit) = mpsc::channel();
    AT_RESPONSE_DEADLINE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |_| {
            let _ = at_deadline.send(clock.now());
            if let Some(release) = release_controller {
                let _ = release.send(());
            }
        }));
    });
    deadline_hit
}

pub(super) fn drive(mode: &str, output: &Path) {
    let clock = LogicalClock::start();
    let cleanup_report = matches!(mode, "deadline-drop").then(|| {
        let (finished, reported) = mpsc::channel();
        CONTROLLER_REPORTED.with(|slot| *slot.borrow_mut() = Some(finished));
        reported
    });
    let cancel_cleanup_report = matches!(mode, "deadline-cancel").then(|| {
        let (finished, reported) = mpsc::channel();
        CANCEL_CLEANUP_REPORTED.with(|slot| *slot.borrow_mut() = Some(finished));
        reported
    });
    let release_controller = matches!(mode, "deadline-timeout").then(|| {
        let (release, gate) = mpsc::channel();
        CONTROLLER_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
        release
    });
    let mut worker = start_with_clock("hang", clock.clone());
    Signal::notify("fixture-ready");
    let started = clock.now();
    match mode {
        "deadline-cancel" => {
            let cancellation_started = clock.now();
            worker.cancel.store(true, Ordering::Release);
            assert_eq!(cancel_cleanup_report.unwrap().recv().unwrap(), Ok(()));
            assert!(
                clock.now().saturating_sub(cancellation_started) < Duration::from_millis(500),
                "idle cancellation deadline"
            );
            assert!(worker.child.try_wait().unwrap().is_some());
            let deadline_hit = observe_response_deadline(clock.clone(), None);
            let error = worker
                .recognize(&ranges(Path::new("unused.wav")).remove(1))
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<WorkerFailure>(),
                Some(&WorkerFailure::Cancelled)
            );
            assert!(matches!(
                deadline_hit.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            worker.shutdown().unwrap();
            assert!(worker.child.try_wait().unwrap().is_some());
        }
        "deadline-timeout" => {
            worker.timeout = Duration::from_millis(50);
            let deadline_hit = observe_response_deadline(clock.clone(), release_controller);
            let recognize_started = clock.now();
            let error = worker
                .recognize(&ranges(Path::new("unused.wav")).remove(1))
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<Failure>(),
                Some(&Failure::Timeout),
                "{error:#}"
            );
            assert_eq!(
                deadline_hit
                    .recv()
                    .unwrap()
                    .saturating_sub(recognize_started),
                Duration::from_millis(50)
            );
            worker.child.wait().unwrap();
        }
        "deadline-drop" => {
            drop(worker);
            assert_eq!(cleanup_report.unwrap().recv().unwrap(), Ok(()));
        }
        "deadline-cleanup" => {
            drop(worker);
            let elapsed = cleanup_deadline();
            store_io::write(&output.join("elapsed"), &(elapsed.as_millis() as u64)).unwrap();
            return;
        }
        _ => panic!("unknown deadline fixture"),
    }
    let elapsed = clock.now().saturating_sub(started);
    assert!(elapsed < Duration::from_secs(1));
    store_io::write(&output.join("elapsed"), &(elapsed.as_millis() as u64)).unwrap();
}
fn cleanup_deadline() -> Duration {
    // A separate live job forces a delayed termination without weakening production cleanup.
    let blocker_job = crate::platform::ProcessJob::new().unwrap();
    let mut c = command("grandchild");
    c.env_clear()
        .env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    let child = blocker_job.spawn(&c).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Arc::new(crate::platform::ProcessJob::new().unwrap());
    let clock = LogicalClock::start();
    let (stop, cleanup) = controller(
        job.clone(),
        child.handle.try_clone().unwrap(),
        cancel.clone(),
        clock.clone(),
    )
    .unwrap();
    let mut worker = Worker {
        job,
        child,
        stop,
        cleanup,
        cleaned: None,
        output: tempfile::tempdir().unwrap(),
        cancel,
        clock,
        timeout: Duration::from_secs(1),
    };
    let started = worker.clock.now();
    let error = worker.shutdown().unwrap_err();
    let elapsed = worker.clock.now().saturating_sub(started);
    assert_eq!(
        error.downcast_ref::<WorkerFailure>(),
        Some(&WorkerFailure::CleanupTimeout)
    );
    assert!(elapsed < Duration::from_secs(1));
    assert!(worker.child.try_wait().unwrap().is_none());
    let completion = std::mem::replace(&mut worker.cleanup, mpsc::channel().1);
    drop(worker);
    drop(blocker_job);
    assert!(matches!(completion.recv(), Err(mpsc::RecvError)));
    elapsed
}
#[test]
fn externally_supervised_idle_cancel_timeout_drop_and_deferred_reap_deadlines() {
    for mode in [
        "deadline-cancel",
        "deadline-timeout",
        "deadline-drop",
        "deadline-cleanup",
    ] {
        let owner = start(mode);
        let status = owner
            .child
            .wait_for(120_000)
            .unwrap()
            .expect("fixture hung");
        assert!(status.success(), "{mode} fixture failed: {status}");
        let elapsed = owner.output.path().join("elapsed");
        let elapsed: u64 =
            serde_json::from_slice(&store_io::read_bounded(&elapsed, 4096).unwrap()).unwrap();
        assert!(elapsed < 1000, "{mode} exceeded caller deadline");
    }
}
