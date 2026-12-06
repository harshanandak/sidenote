//! 152a publisher proofs: shared Home rows plus atomic publish refusals.
use super::publisher::{PublishCancel, PublishOutcome, PublishRequest, publish_candidate};
use super::{PreviewKind, decode, path};
use crate::core::{Meeting, Teams, store_io};
use chrono::{Local, NaiveDate, TimeZone};
use std::fs;
use std::path::{Path, PathBuf};

const TODAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();

fn meeting(root: &Path, date: NaiveDate, summary: &str) -> Meeting {
    let dir = root.join(date.to_string());
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("english-summary.json"), summary).unwrap();
    let mut loaded = Meeting::load(&dir).unwrap();
    let noon = date.and_hms_opt(12, 0, 0).unwrap();
    loaded.started = noon.and_local_timezone(Local).single();
    assert!(loaded.started.is_some());
    loaded
}

fn catalog(root: &Path) -> Vec<Meeting> {
    vec![
        meeting(
            root,
            TODAY,
            r#"{"title":"Workshop","topics":[{"title":"Review","points":[{"type":"decided","text":"Ship the sample."},{"type":"open","text":"Who reviews the sample?"}]}],"to_settle":[{"question":"Who reviews  the sample?"},{"question":"Which room hosts it?"}],"todo":[{"task":"Send agenda","owner":"Casey"},{"task":"File notes","owner":"CASEY","due":"2026-11-24"},{"task":"Print agendas","owner":"Lee"},{"task":"Reserve room","owner":"Casey","status":"waiting"},{"task":"Draft notes","owner":"Casey","status":"done"}]}"#,
        ),
        meeting(
            root,
            TODAY.pred_opt().unwrap(),
            r#"{"title":"Planning","topics":[{"title":"Review","points":[{"type":"decided","text":"Ship the sample."},{"type":"decided","text":"Confirm the date."}]}]}"#,
        ),
        meeting(
            root,
            NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
            r#"{"title":"Archive","topics":[{"title":"Review","points":[{"type":"decided","text":"Use the old sample."}]}]}"#,
        ),
    ]
}

fn setup(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let state = root.join("state");
    let meetings = root.join("meetings");
    let peers = root.join("peers");
    for dir in [&state, &meetings, &peers, &state.join("local")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(state.join("local/settle-log.lock"), b"").unwrap();
    fs::write(state.join("local/deleted-meetings.lock"), b"").unwrap();

    (state, meetings, peers)
}

fn req<'a>(
    meetings: &'a [Meeting],
    meetings_dir: &'a Path,
    peers_dir: &'a Path,
    teams: &'a Teams,
) -> PublishRequest<'a> {
    PublishRequest {
        meetings,
        meetings_dir,
        peers_dir,
        device_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        generation: 7,
        people: true,
        memory: true,
        check: true,
        owner_name: "Casey",
        teams,
        cutoff: None,
        today: TODAY,
    }
}

fn assert_undisturbed(state: &Path, saved: &[u8]) {
    assert_eq!(fs::read(path(state)).unwrap(), saved);

    for entry in fs::read_dir(state.join("local")).unwrap() {
        let tmp = entry.unwrap().path();
        assert_ne!(tmp.extension().and_then(|e| e.to_str()), Some("tmp"));
    }
}

#[test]
fn publishes_the_exact_home_rows_for_a_synthetic_catalog() {
    use PreviewKind::*;

    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let teams = Teams::default();
    let meetings = catalog(tmp.path());

    let out = publish_candidate(&state, req(&meetings, &meetings_dir, &peers_dir, &teams)).unwrap();
    assert_eq!(out, PublishOutcome::Published);

    let preview = decode(&fs::read(path(&state)).unwrap()).unwrap();
    let rows: Vec<_> = preview
        .rows
        .iter()
        .map(|row| (row.kind, row.id.as_str(), row.title.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (BriefDecided, "brief-decided-0", "Ship the sample."),
            (BriefDecided, "brief-decided-1", "Confirm the date."),
            (BriefOpen, "brief-open-0", "Who reviews the sample?"),
            (BriefOpen, "brief-open-1", "Which room hosts it?"),
            (TaskNeeds, "home-needs-you-2026-11-25-1", "File notes"),
            (TaskNeeds, "home-needs-you-2026-11-25-0", "Send agenda"),
            (TaskWaiting, "home-waiting-2026-11-25-2", "Print agendas"),
            (TaskWaiting, "home-waiting-2026-11-25-3", "Reserve room"),
        ]
    );
    // Ownership and overdue ride along from the shared rules: CASEY needs you
    // and sorts first by lateness, Lee waits, the rest are gone.
    let by_id = |id: &str| preview.rows.iter().find(|row| row.id == id).unwrap();
    assert!(by_id("home-needs-you-2026-11-25-1").overdue);
    assert!(!by_id("home-needs-you-2026-11-25-0").overdue);
    let mut ids: Vec<&str> = preview.rows.iter().map(|row| row.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), preview.rows.len());
}

#[test]
fn held_preview_lock_cancels_the_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let teams = Teams::default();
    let meetings = catalog(tmp.path());

    let out = publish_candidate(&state, req(&meetings, &meetings_dir, &peers_dir, &teams)).unwrap();
    assert_eq!(out, PublishOutcome::Published);
    let saved = fs::read(path(&state)).unwrap();

    let _held = store_io::lock(&state.join("local/startup-home.lock")).unwrap();

    let out = publish_candidate(&state, req(&meetings, &meetings_dir, &peers_dir, &teams)).unwrap();
    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Locked));
    assert_undisturbed(&state, &saved);
}

#[test]
fn unreadable_recovery_state_cancels_the_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let teams = Teams::default();
    let meetings = catalog(tmp.path());

    let out = publish_candidate(&state, req(&meetings, &meetings_dir, &peers_dir, &teams)).unwrap();
    assert_eq!(out, PublishOutcome::Published);
    let saved = fs::read(path(&state)).unwrap();
    fs::create_dir_all(state.join("memory/settle-log")).unwrap();
    fs::write(state.join("memory/settle-log/orphan.done.json"), b"{}").unwrap();

    let out = publish_candidate(&state, req(&meetings, &meetings_dir, &peers_dir, &teams)).unwrap();
    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Pending));
    assert_undisturbed(&state, &saved);
}
