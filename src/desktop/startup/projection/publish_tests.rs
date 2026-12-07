//! 152a publisher proofs: finished rows plus atomic publish refusals.
use super::publisher::{
    PublishCancel, PublishOutcome, PublishRefusal, PublishRequest, publish_candidate,
    publish_candidate_hooked,
};
use super::{
    MAX_TITLE_BYTES, PreviewContext, PreviewKind, PreviewRow, RootIdentity, SCHEMA_VERSION, decode,
    path,
};
use crate::core::store_io;
use chrono::NaiveDate;
use std::cell::Cell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const TODAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
const REVISION: (u64, u64) = (7, 11);

fn request(preview: &super::HomePreview) -> PublishRequest<'_> {
    PublishRequest {
        preview,
        before: REVISION,
        after: REVISION,
    }
}

fn live() -> (u64, u64) {
    REVISION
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
    fs::write(
        state.join("device.json"),
        r#"{"name":"Casey","id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","daily_check":true}"#,
    )
    .unwrap();

    (state, meetings, peers)
}

fn context(state: &Path, meetings_dir: &Path, peers_dir: &Path) -> PreviewContext {
    let roots = RootIdentity::from_paths(
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        state,
        meetings_dir,
        peers_dir,
    )
    .unwrap();
    PreviewContext {
        roots,
        mutation_generation: 7,
        catalog_stamp: "s-7".into(),
        visibility_mask: 0b111,
        owner_name: "Casey".into(),
        window_from: TODAY.pred_opt().unwrap(),
        window_to: TODAY,
    }
}

fn row(kind: PreviewKind, id: &str, title: &str) -> PreviewRow {
    PreviewRow {
        kind,
        id: id.into(),
        meeting_id: "1735000000001-1".into(),
        title: title.into(),
        meta: None,
        due_label: None,
        overdue: false,
    }
}

fn preview_for(ctx: &PreviewContext, rows: Vec<PreviewRow>) -> super::HomePreview {
    super::HomePreview {
        version: SCHEMA_VERSION,
        context: ctx.clone(),
        opener: Some("Daily brief.".into()),
        rows,
    }
}

fn assert_undisturbed(state: &Path, saved: &[u8]) {
    assert_eq!(fs::read(path(state)).unwrap(), saved);

    for entry in fs::read_dir(state.join("local")).unwrap() {
        let tmp = entry.unwrap().path();
        assert_ne!(tmp.extension().and_then(|e| e.to_str()), Some("tmp"));
    }
}

fn brief(id: &str, title: &str) -> PreviewRow {
    row(PreviewKind::BriefDecided, id, title)
}

fn published(state: &Path, meetings_dir: &Path, peers_dir: &Path) -> (super::HomePreview, Vec<u8>) {
    let ctx = context(state, meetings_dir, peers_dir);
    let first = preview_for(&ctx, vec![brief("local/brief-0", "One")]);
    let out = publish_candidate(state, request(&first), live).unwrap();
    assert_eq!(out, PublishOutcome::Published);
    let saved = fs::read(path(state)).unwrap();
    let second = preview_for(&ctx, vec![brief("local/brief-1", "Two")]);
    (second, saved)
}

fn fixture() -> (tempfile::TempDir, PathBuf, super::HomePreview, Vec<u8>) {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let (preview, saved) = published(&state, &meetings_dir, &peers_dir);
    (tmp, state, preview, saved)
}

#[test]
fn publishes_the_given_rows_byte_for_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let ctx = context(&state, &meetings_dir, &peers_dir);
    let preview = preview_for(
        &ctx,
        vec![
            row(
                PreviewKind::BriefDecided,
                "local/brief-0",
                "Ship the sample.",
            ),
            row(PreviewKind::TaskNeeds, "local/task-0", "Send agenda"),
            row(PreviewKind::TaskWaiting, "local/task-1", "Reserve room"),
        ],
    );

    let out = publish_candidate(&state, request(&preview), live).unwrap();
    assert_eq!(out, PublishOutcome::Published);

    let saved = fs::read(path(&state)).unwrap();
    assert_eq!(saved, serde_json::to_vec_pretty(&preview).unwrap());
    assert_eq!(decode(&saved).unwrap(), preview);
}

#[test]
fn held_preview_lock_cancels_the_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let ctx = context(&state, &meetings_dir, &peers_dir);
    let first = preview_for(
        &ctx,
        vec![row(PreviewKind::BriefDecided, "local/brief-0", "One")],
    );
    let second = preview_for(
        &ctx,
        vec![row(PreviewKind::BriefDecided, "local/brief-1", "Two")],
    );

    let out = publish_candidate(&state, request(&first), live).unwrap();
    assert_eq!(out, PublishOutcome::Published);
    let saved = fs::read(path(&state)).unwrap();

    let _held = store_io::lock(&state.join("local/startup-home.lock")).unwrap();

    let out = publish_candidate(&state, request(&second), live).unwrap();
    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Locked));
    assert_undisturbed(&state, &saved);
}

#[test]
fn unreadable_recovery_state_cancels_the_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let ctx = context(&state, &meetings_dir, &peers_dir);
    let first = preview_for(
        &ctx,
        vec![row(PreviewKind::BriefDecided, "local/brief-0", "One")],
    );
    let second = preview_for(
        &ctx,
        vec![row(PreviewKind::BriefDecided, "local/brief-1", "Two")],
    );

    let out = publish_candidate(&state, request(&first), live).unwrap();
    assert_eq!(out, PublishOutcome::Published);
    let saved = fs::read(path(&state)).unwrap();
    fs::create_dir_all(state.join("memory/settle-log")).unwrap();
    fs::write(state.join("memory/settle-log/orphan.done.json"), b"{}").unwrap();

    let out = publish_candidate(&state, request(&second), live).unwrap();
    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Pending));
    assert_undisturbed(&state, &saved);
}

#[test]
fn invalid_row_is_refused_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let (state, meetings_dir, peers_dir) = setup(tmp.path());
    let ctx = context(&state, &meetings_dir, &peers_dir);
    let first = preview_for(
        &ctx,
        vec![row(PreviewKind::BriefDecided, "local/brief-0", "One")],
    );

    let out = publish_candidate(&state, request(&first), live).unwrap();
    assert_eq!(out, PublishOutcome::Published);
    let saved = fs::read(path(&state)).unwrap();

    let mut bad = preview_for(
        &ctx,
        vec![row(
            PreviewKind::BriefDecided,
            "local/brief-1",
            &"x".repeat(MAX_TITLE_BYTES + 1),
        )],
    );
    bad.rows[0].meeting_id = String::new();
    let error = publish_candidate(&state, request(&bad), live).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_undisturbed(&state, &saved);
}

#[test]
fn non_full_role_refuses_without_writing() {
    let (_tmp, state, preview, saved) = fixture();
    fs::write(state.join("device.json"), r#"{"role":"server"}"#).unwrap();

    let out = publish_candidate(&state, request(&preview), live).unwrap();

    assert_eq!(out, PublishOutcome::Refused(PublishRefusal::Role));
    assert_undisturbed(&state, &saved);
}

#[test]
fn enabled_relay_refuses_without_writing() {
    let (_tmp, state, preview, saved) = fixture();
    fs::create_dir_all(state.join("local/relay")).unwrap();
    fs::write(
        state.join("local/relay/settings.json"),
        r#"{"enabled":true}"#,
    )
    .unwrap();

    let out = publish_candidate(&state, request(&preview), live).unwrap();

    assert_eq!(out, PublishOutcome::Refused(PublishRefusal::Relay));
    assert_undisturbed(&state, &saved);
}

#[test]
fn corrupt_relay_settings_refuse_without_writing() {
    let (_tmp, state, preview, saved) = fixture();
    fs::create_dir_all(state.join("local/relay")).unwrap();
    fs::write(state.join("local/relay/settings.json"), b"{bad").unwrap();

    let out = publish_candidate(&state, request(&preview), live).unwrap();

    assert_eq!(out, PublishOutcome::Refused(PublishRefusal::Relay));
    assert_undisturbed(&state, &saved);
}

#[test]
fn invalid_root_identity_refuses_without_writing() {
    let (_tmp, state, preview, saved) = fixture();
    fs::write(state.join("device.json"), r#"{"id":"not-a-valid-id"}"#).unwrap();

    let out = publish_candidate(&state, request(&preview), live).unwrap();

    assert_eq!(out, PublishOutcome::Refused(PublishRefusal::Identity));
    assert_undisturbed(&state, &saved);
}

#[test]
fn mismatched_revision_cancels_before_writing() {
    let (_tmp, state, preview, saved) = fixture();
    let mut req = request(&preview);
    req.before.0 += 1;

    let out = publish_candidate(&state, req, live).unwrap();

    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Revision));
    assert_undisturbed(&state, &saved);
}

#[test]
fn live_revision_change_during_write_cancels_without_replacing() {
    let (_tmp, state, preview, saved) = fixture();
    let generation = Cell::new(REVISION.0);
    let live_revision = || (generation.get(), REVISION.1);

    let out = publish_candidate_hooked(&state, request(&preview), live_revision, |stage| {
        if stage == store_io::WriteStage::Replace {
            generation.set(REVISION.0 + 1);
        }
        Ok(())
    })
    .unwrap();

    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Revision));
    assert_undisturbed(&state, &saved);
}

#[test]
fn suppression_change_during_write_cancels_without_replacing() {
    let (_tmp, state, preview, saved) = fixture();
    let suppression = state.join("local/deleted-meeting-ids.json");

    let out = publish_candidate_hooked(&state, request(&preview), live, |stage| {
        if stage == store_io::WriteStage::Replace {
            fs::write(&suppression, r#"{"1735000000001-1":"synthetic"}"#)?;
        }
        Ok(())
    })
    .unwrap();

    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Suppression));
    assert_undisturbed(&state, &saved);
}

#[test]
fn writer_starting_before_replace_cancels_the_publish() {
    let (_tmp, state, preview, saved) = fixture();
    let mut writer = None;

    let out = publish_candidate_hooked(&state, request(&preview), live, |stage| {
        if stage == store_io::WriteStage::Flush {
            writer = Some(crate::core::settle::writer_lock(&state)?);
        }
        Ok(())
    })
    .unwrap();

    assert!(writer.is_some());
    assert_eq!(out, PublishOutcome::Cancelled(PublishCancel::Locked));
    assert_undisturbed(&state, &saved);
}
