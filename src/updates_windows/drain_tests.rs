use super::*;
use std::thread;

fn hold(root: &Path, kind: ActivityKind) -> (activity::Writer, ActivityGuard) {
    let writer = activity::Writer::start(root).unwrap();
    let guard = activity_at(root, kind, Some(&writer)).unwrap();
    writer.flush();
    (writer, guard)
}

#[test]
fn catch_up_released_within_the_wait_admits() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let (_writer, hold) = hold(root, ActivityKind::ListenerCatchUp);
    assert!(matches!(
        activity::admit_once(root),
        Err(activity::AdmissionRefusal::Background)
    ));
    let _drain = ActivityDrain::start(root).unwrap();
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        drop(hold);
    });

    let gate = admit_for_install(root, timing(500, 5)).unwrap();
    release.join().unwrap();
    drop(gate);
}

fn timing(wait_ms: u64, poll_ms: u64) -> DrainTiming<fn(Duration)> {
    DrainTiming {
        wait: Duration::from_millis(wait_ms),
        poll: Duration::from_millis(poll_ms),
        sleep: thread::sleep,
    }
}

#[test]
fn background_refusals_defer_without_promising_a_retry_loop() {
    let busy = || Err(BACKGROUND_FINISHING.to_owned());
    let automatic = deferred_when_busy(ApplyIntent::Automatic, busy());
    assert_eq!(automatic.unwrap_err(), BACKGROUND_LATER);
    let manual = deferred_when_busy(ApplyIntent::Manual, busy());
    assert_eq!(manual.unwrap_err(), BACKGROUND_TRY_AGAIN);
    let ask = Err("Finish Ask in Sidenote first.".to_owned());
    assert_eq!(deferred_when_busy(ApplyIntent::Automatic, ask.clone()), ask);
    assert_eq!(deferred_when_busy(ApplyIntent::Automatic, Ok(())), Ok(()));
}

#[test]
fn a_hold_without_a_record_is_waited_on_then_refused_plainly() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let hold = activity_at(root, ActivityKind::Ask, None).unwrap();
    assert!(matches!(
        activity::admit_once(root),
        Err(activity::AdmissionRefusal::Unknown)
    ));
    // Its kind is unknown, so outliving the wait refuses like user work, not "background".
    assert_eq!(
        admit_for_install(root, timing(20, 5)).unwrap_err(),
        activity::WAITING
    );
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        drop(hold);
    });
    let gate = admit_for_install(root, timing(500, 5)).unwrap();
    release.join().unwrap();
    drop(gate);
}

#[test]
fn a_stale_drain_marker_does_not_block_new_holds() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let created = chrono::Utc::now().timestamp() - 601;
    let pid = std::process::id();
    let stale = serde_json::to_vec(&StopMarker { pid, created }).unwrap();
    std::fs::write(root.join(ACTIVITY_DRAIN), stale).unwrap();
    assert!(activity_at(root, ActivityKind::ListenerCatchUp, None).is_ok());
    // Readers leave it for the installer to replace.
    assert!(root.join(ACTIVITY_DRAIN).exists());
}

#[test]
fn catch_up_outliving_the_wait_defers_once_and_clears_the_signal() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let (_writer, _hold) = hold(root, ActivityKind::ListenerCatchUp);
    let result = apply_installed_with_timing(
        root,
        true,
        || panic!("admission refusal inspected the listener"),
        |_| panic!("admission refusal wrote a report"),
        |_| panic!("admission refusal reached handoff"),
        DrainTiming {
            wait: Duration::from_millis(1),
            poll: Duration::ZERO,
            sleep: |_: Duration| {},
        },
    );
    let result = deferred_when_busy(ApplyIntent::Automatic, result);
    assert_eq!(result.unwrap_err(), BACKGROUND_LATER);
    assert!(!root.join(ACTIVITY_DRAIN).exists());
}

#[test]
fn a_runner_inside_routine_work_is_drained_but_not_inside_user_work() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let writer = activity::Writer::start(root).unwrap();
    let worker = activity_at(root, ActivityKind::NotesWorker, Some(&writer)).unwrap();
    let runner = activity_at(root, ActivityKind::Runner, Some(&writer)).unwrap();
    writer.flush();
    assert!(matches!(
        activity::admit_once(root),
        Err(activity::AdmissionRefusal::Background)
    ));
    drop(worker);
    writer.flush();
    assert!(matches!(
        activity::admit_once(root),
        Err(activity::AdmissionRefusal::User(_))
    ));
    drop(runner);
}

#[test]
fn ask_refuses_without_waiting() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let writer = activity::Writer::start(root).unwrap();
    let _catch_up = activity_at(root, ActivityKind::ListenerCatchUp, Some(&writer)).unwrap();
    let _ask = activity_at(root, ActivityKind::Ask, Some(&writer)).unwrap();
    writer.flush();
    let _drain = ActivityDrain::start(root).unwrap();

    let never = DrainTiming {
        wait: Duration::from_millis(500),
        poll: Duration::ZERO,
        sleep: |_: Duration| {
            panic!("user work waited for background draining");
        },
    };
    let error = admit_for_install(root, never).unwrap_err();
    assert!(error.contains("Ask in Sidenote"), "{error}");
    assert!(!error.contains("catch-up"), "{error}");
    assert_ne!(error, BACKGROUND_FINISHING);
}

#[test]
fn drain_signal_blocks_new_background_holds_until_cleared() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let drain = ActivityDrain::start(root).unwrap();
    let error = activity_at(root, ActivityKind::ListenerCatchUp, None)
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

    drop(drain);
    assert!(activity_at(root, ActivityKind::ListenerCatchUp, None).is_ok());
}
