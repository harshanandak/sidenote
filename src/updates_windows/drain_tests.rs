use super::*;
use std::{cell::Cell, thread};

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

    let gate = admit_for_install(
        root,
        Duration::from_millis(500),
        Duration::from_millis(5),
        thread::sleep,
    )
    .unwrap();
    release.join().unwrap();
    drop(gate);
}

#[test]
fn catch_up_outliving_the_wait_retries_once_and_clears_the_signal() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let (_writer, _hold) = hold(root, ActivityKind::ListenerCatchUp);
    let attempts = Cell::new(0);
    let retries = Cell::new(0);
    let retry_delay = Cell::new(None);

    let result = retrying_background_busy(
        ApplyIntent::Automatic,
        |delay| {
            retries.set(retries.get() + 1);
            retry_delay.set(Some(delay));
        },
        || {
            attempts.set(attempts.get() + 1);
            apply_installed_with_timing(
                root,
                true,
                || panic!("admission refusal inspected the listener"),
                |_| panic!("admission refusal wrote a report"),
                |_| panic!("admission refusal reached handoff"),
                Duration::from_millis(1),
                Duration::ZERO,
                |_| {},
            )
        },
    );

    assert_eq!(result.unwrap_err(), BACKGROUND_FINISHING);
    assert_eq!(attempts.get(), 2);
    assert_eq!(retries.get(), 1);
    assert_eq!(retry_delay.get(), Some(BACKGROUND_RETRY_AFTER));
    assert!(!root.join(ACTIVITY_DRAIN).exists());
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

    let error = admit_for_install(root, Duration::from_millis(500), Duration::ZERO, |_| {
        panic!("user work waited for background draining")
    })
    .unwrap_err();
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
