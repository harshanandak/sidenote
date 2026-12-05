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

fn scripted(intent: ApplyIntent, replies: &[Result<(), &str>]) -> (Result<(), String>, usize) {
    let attempts = Cell::new(0);
    let result = retrying_background_busy(
        intent,
        |_| {},
        || {
            attempts.set(attempts.get() + 1);
            replies[attempts.get() - 1].map_err(str::to_owned)
        },
    );
    (result, attempts.get())
}

#[test]
fn background_work_ending_on_the_third_attempt_installs() {
    let busy = Err(BACKGROUND_FINISHING);
    let result = scripted(ApplyIntent::Automatic, &[busy, busy, Ok(())]);
    assert_eq!(result, (Ok(()), 3));
}

#[test]
fn user_work_mid_schedule_stops_the_retries() {
    let busy = Err(BACKGROUND_FINISHING);
    let ask = "Finish Ask in Sidenote first.";
    let result = scripted(ApplyIntent::Automatic, &[busy, busy, Err(ask)]);
    assert_eq!(result, (Err(ask.to_owned()), 3));
}

#[test]
fn manual_install_refused_by_background_work_does_not_promise_an_install() {
    let result = scripted(ApplyIntent::Manual, &[Err(BACKGROUND_FINISHING)]);
    assert_eq!(result, (Err(BACKGROUND_TRY_AGAIN.to_owned()), 1));
}

#[test]
fn a_hold_without_a_record_is_drained_as_background() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let hold = activity_at(root, ActivityKind::Ask, None).unwrap();
    assert!(matches!(
        activity::admit_once(root),
        Err(activity::AdmissionRefusal::Background)
    ));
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
    assert!(!root.join(ACTIVITY_DRAIN).exists());
}

#[test]
fn catch_up_outliving_every_retry_gives_the_later_message_and_clears_the_signal() {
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
                DrainTiming {
                    wait: Duration::from_millis(1),
                    poll: Duration::ZERO,
                    sleep: |_: Duration| {},
                },
            )
        },
    );

    assert_eq!(result.unwrap_err(), BACKGROUND_LATER);
    assert_eq!(attempts.get(), BACKGROUND_RETRIES + 1);
    assert_eq!(retries.get(), BACKGROUND_RETRIES);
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
