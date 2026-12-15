//! Model-based (tear-pbt) sequences over the real delete-a-failed-notes code:
//! `State::live_delete_refusal`, `State::paused_delete_id`, `ask_to_delete`,
//! `confirm_delete` and the recycle generation check. Two meetings (A live,
//! B bystander) live in a temp folder the test creates; every generated
//! action mutates only that folder and the in-memory `State`. Invariants are
//! the issue rule (sidenote-16): delete of the live Making meeting is refused
//! while recorder/transcript/notes work for it runs, and allowed once none
//! runs; B's work alone never refuses A, and A's live work never refuses B
//! beyond B's own transcript/peer state (the core lock check in
//! `recycle_meeting` is the backstop for B, as the existing list-delete test
//! with an on-disk running job shows).

use super::{Dialog, RecycleResult, tests::in_parent, *};
use crate::ui::live::{Live, Phase};
use rune::TextEdit;
use sidenote::core::notes::{JobState, StatusDetail};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tear_pbt::prelude::*;

const A: &str = "100-1";
const B: &str = "200-2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    None,
    Queued,
    Running,
    Failed,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranscriptKind {
    Complete,
    Finishing,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    JobA(JobKind),
    JobB(JobKind),
    PendingA(bool),
    PendingB(bool),
    TranscriptA(TranscriptKind),
    TranscriptB(TranscriptKind),
    PendingStart(bool),
    Unsaved(bool),
    PeerA(bool),
    PeerB(bool),
    Phase(PhaseKind),
    Ask,
    Confirm,
    Cancel,
    LeaveView,
    RecycleStale,
    RecycleCurrent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhaseKind {
    Making,
    Paused,
    Recording,
}

impl PhaseKind {
    fn phase(self) -> Phase {
        match self {
            PhaseKind::Making => Phase::Making,
            PhaseKind::Paused => Phase::Paused,
            PhaseKind::Recording => Phase::Recording,
        }
    }
}

/// What the test itself did, so an assertion can name the inputs it set.
/// No refusal logic is re-derived here beyond naming those inputs.
#[derive(Clone, Copy)]
struct Tracked {
    job_a: JobKind,
    job_b: JobKind,
    pending_a: bool,
    pending_b: bool,
    transcript_a: TranscriptKind,
    transcript_b: TranscriptKind,
    pending_start: bool,
    unsaved: bool,
    peer_a: bool,
    peer_b: bool,
    phase: PhaseKind,
}

impl Tracked {
    fn job_running(&self) -> bool {
        matches!(self.job_a, JobKind::Queued | JobKind::Running)
    }
    fn a_blocked(&self) -> bool {
        self.peer_a
            || self.unsaved
            || self.job_running()
            || self.pending_a
            || self.transcript_a != TranscriptKind::Complete
            || self.pending_start
    }
    fn a_menu_blocked(&self) -> bool {
        self.job_running() || self.pending_a || self.pending_start
    }
    fn b_blocked(&self) -> bool {
        self.peer_b || self.transcript_b != TranscriptKind::Complete
    }
}

fn write_meeting(folder: &Path, id: &str, title: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":1890000000000,"duration_ms":60000}"#,
    )
    .unwrap();
    fs::write(
        folder.join("english-summary.json"),
        format!(r#"{{"title":"{title}"}}"#),
    )
    .unwrap();
    fs::write(folder.join("notes.md"), "").unwrap();
    let _ = id;
}

fn set_transcript(folder: &Path, kind: TranscriptKind) {
    let status = match kind {
        TranscriptKind::Complete => "complete",
        TranscriptKind::Finishing => "transcribing",
        TranscriptKind::Interrupted => "interrupted",
    };
    fs::write(
        folder.join("manifest.json"),
        format!(r#"{{"status":"{status}","created_at_ms":1890000000000,"duration_ms":60000}}"#),
    )
    .unwrap();
    let pending = folder.join("final.pending");
    if kind == TranscriptKind::Interrupted {
        fs::write(&pending, "").unwrap();
    } else {
        let _ = fs::remove_file(&pending);
    }
}

fn set_job(state: &mut State, id: &str, kind: JobKind) {
    match kind {
        JobKind::None => {
            state.ai_notes.jobs.remove(id);
        }
        _ => {
            let mut job = StatusDetail::queued();
            job.state = match kind {
                JobKind::Queued => JobState::Queued,
                JobKind::Running => JobState::Running,
                JobKind::Failed => JobState::BackendError {
                    next_try_ms: None,
                    exit: None,
                },
                JobKind::Done => JobState::Done {
                    fallback: false,
                    tasks_failed: false,
                },
                JobKind::None => unreachable!(),
            };
            state.ai_notes.jobs.insert(id.to_owned(), job);
        }
    }
}

fn set_pending(state: &mut State, id: &str, present: bool) {
    if present {
        state
            .pending_notes_submissions
            .insert(id.to_owned(), (Arc::new(()), 1));
    } else {
        state.pending_notes_submissions.remove(id);
    }
}

fn result_kind(state: &State) -> u8 {
    match state
        .delete_ui
        .pending
        .as_ref()
        .and_then(|p| p.result.as_ref())
    {
        None => 0,
        Some(RecycleResult::Deleted(_)) => 1,
        Some(RecycleResult::Restored(_)) => 2,
        Some(RecycleResult::Failed { .. }) => 3,
    }
}

struct Case {
    state: State,
    folder_a: PathBuf,
    folder_b: PathBuf,
    tracked: Tracked,
}

fn new_case(temp: &Path) -> Case {
    let folder_a = temp.join(A);
    let folder_b = temp.join(B);
    write_meeting(&folder_a, A, "Alpha workshop");
    write_meeting(&folder_b, B, "Beta workshop");
    let meeting_a = sidenote::core::Meeting::load_pending(&folder_a).unwrap();
    let meeting_b = sidenote::core::Meeting::load_pending(&folder_b).unwrap();
    let mut state = State::new();
    state.meetings = vec![meeting_a, meeting_b];
    let mut session = sidenote::core::meeting_parts::Meeting {
        id: A.to_owned(),
        ..Default::default()
    };
    session.parts = Vec::new();
    let mut live = Live::scene(Phase::Making, None).scene_pending(A);
    live.session = Some(session);
    state.live = Some(live);
    state.live_notes = TextEdit::new("");
    Case {
        state,
        folder_a,
        folder_b,
        tracked: Tracked {
            job_a: JobKind::None,
            job_b: JobKind::None,
            pending_a: false,
            pending_b: false,
            transcript_a: TranscriptKind::Complete,
            transcript_b: TranscriptKind::Complete,
            pending_start: false,
            unsaved: false,
            peer_a: false,
            peer_b: false,
            phase: PhaseKind::Making,
        },
    }
}

fn check(case: &Case) {
    let t = &case.tracked;
    let state = &case.state;
    let meeting_a = state.meetings[0].clone();
    let meeting_b = state.meetings[1].clone();
    let refusal_a = state.live_delete_refusal(&meeting_a);
    let refusal_b = state.live_delete_refusal(&meeting_b);
    match t.phase {
        PhaseKind::Making => {
            prop_assert!(
                refusal_a.is_some() == t.a_blocked(),
                "making-refusal-follows-work: blocked={} refusal={refusal_a:?} job={:?} pending={} transcript={:?} pending_start={} unsaved={} peer={}",
                t.a_blocked(),
                t.job_a,
                t.pending_a,
                t.transcript_a,
                t.pending_start,
                t.unsaved,
                t.peer_a
            );
            prop_assert!(
                state.paused_delete_id() == if t.a_menu_blocked() { None } else { Some(A) },
                "making-menu-follows-running-work: menu_blocked={} paused_delete_id={:?} job={:?} pending={} pending_start={}",
                t.a_menu_blocked(),
                state.paused_delete_id(),
                t.job_a,
                t.pending_a,
                t.pending_start
            );
        }
        PhaseKind::Paused => {
            // Paused with a session: `live_delete_refusal` returns early,
            // refusing only recorder work; saved-or-flushed notes are
            // handled by `flush_paused_notes_for_delete` in `start_delete`.
            prop_assert!(
                refusal_a.is_some() == (t.peer_a || t.pending_start),
                "paused-refusal-follows-record-work: refusal={refusal_a:?} pending_start={} peer={}",
                t.pending_start,
                t.peer_a
            );
            prop_assert!(
                state.paused_delete_id() == Some(A),
                "paused-menu-shown: paused_delete_id={:?}",
                state.paused_delete_id()
            );
        }
        PhaseKind::Recording => {
            prop_assert!(
                refusal_a.is_some(),
                "recording-refusal-always: refusal={refusal_a:?}"
            );
            prop_assert!(
                state.paused_delete_id().is_none(),
                "recording-menu-hidden: paused_delete_id={:?}",
                state.paused_delete_id()
            );
        }
    }
    prop_assert!(
        refusal_b.is_some() == t.b_blocked(),
        "other-meeting-refusal-is-its-own: b_blocked={} refusal_b={refusal_b:?} job_b={:?} pending_b={} transcript_b={:?} peer_b={}",
        t.b_blocked(),
        t.job_b,
        t.pending_b,
        t.transcript_b,
        t.peer_b
    );
}

fn apply(case: &mut Case, act: Act) {
    let t = &mut case.tracked;
    match act {
        Act::JobA(kind) => {
            t.job_a = kind;
            set_job(&mut case.state, A, kind);
        }
        Act::JobB(kind) => {
            t.job_b = kind;
            set_job(&mut case.state, B, kind);
        }
        Act::PendingA(on) => {
            t.pending_a = on;
            set_pending(&mut case.state, A, on);
        }
        Act::PendingB(on) => {
            t.pending_b = on;
            set_pending(&mut case.state, B, on);
        }
        Act::TranscriptA(kind) => {
            t.transcript_a = kind;
            set_transcript(&case.folder_a, kind);
        }
        Act::TranscriptB(kind) => {
            t.transcript_b = kind;
            set_transcript(&case.folder_b, kind);
        }
        Act::PendingStart(on) => {
            t.pending_start = on;
            if let Some(session) = case.state.live.as_mut().and_then(|l| l.session.as_mut()) {
                session.pending_start_ms = on.then_some(1_890_000_000_000);
            }
        }
        Act::Unsaved(on) => {
            t.unsaved = on;
            case.state.live_notes = TextEdit::new(if on { "Draft" } else { "" });
        }
        Act::PeerA(on) => {
            t.peer_a = on;
            case.state.meetings[0].device = on.then(|| "Synthetic peer".to_owned());
        }
        Act::PeerB(on) => {
            t.peer_b = on;
            case.state.meetings[1].device = on.then(|| "Synthetic peer".to_owned());
        }
        Act::Phase(phase) => {
            t.phase = phase;
            if let Some(live) = case.state.live.as_mut() {
                live.phase = phase.phase();
            }
        }
        Act::Ask => {
            let had_pending = case.state.delete_ui.pending.is_some();
            case.state.ask_to_delete(A, "tear-trigger");
            if !had_pending {
                prop_assert!(
                    matches!(&case.state.delete_ui.dialog, Some(Dialog::Confirm { id, .. }) if id == A),
                    "ask-opens-confirm-for-a: dialog={:?}",
                    case.state.delete_ui.dialog.as_ref().map(|_| "dialog")
                );
            }
        }
        Act::Confirm => {
            // The paused-page flush writes notes; the Making page (this
            // task's scope) refuses or recycles without it, so only drive
            // confirm in Making, as the real Making menu does.
            if case.tracked.phase == PhaseKind::Making {
                let had_pending = case.state.delete_ui.pending.is_some();
                let dialog_confirm = matches!(
                    &case.state.delete_ui.dialog,
                    Some(Dialog::Confirm { id, .. }) if id == A
                );
                let expect_refuse = case.tracked.a_blocked();
                case.state.confirm_delete();
                if !dialog_confirm && !had_pending {
                    prop_assert!(
                        case.state.delete_ui.pending.is_none(),
                        "confirm-without-dialog-is-noop"
                    );
                } else if had_pending {
                    prop_assert!(
                        case.state.delete_ui.pending.is_some(),
                        "confirm-while-pending-is-noop"
                    );
                } else if expect_refuse {
                    prop_assert!(
                        case.state.delete_ui.pending.is_none()
                            && case.state.delete_ui.error.is_some(),
                        "confirm-refuses-while-work-runs: error={:?}",
                        case.state.delete_ui.error
                    );
                    prop_assert!(
                        case.folder_a.join("notes.md").exists()
                            && case.folder_b.join("notes.md").exists(),
                        "refused-delete-keeps-files-intact"
                    );
                    prop_assert!(
                        case.state.meetings.len() == 2,
                        "refused-delete-keeps-meetings-listed"
                    );
                } else {
                    prop_assert!(
                        case.state
                            .delete_ui
                            .pending
                            .as_ref()
                            .and_then(|p| p.target.as_deref())
                            == Some(A),
                        "idle-confirm-starts-recycle-for-a"
                    );
                }
            }
        }
        Act::Cancel => {
            let had_pending = case.state.delete_ui.pending.is_some();
            case.state.close_delete_dialog();
            if !had_pending {
                prop_assert!(
                    case.state.delete_ui.dialog.is_none() && case.state.delete_ui.error.is_none(),
                    "cancel-clears-dialog-without-pending"
                );
            }
        }
        Act::LeaveView => {
            case.state.leave_delete_view();
            prop_assert!(
                case.state.delete_ui.dialog.is_none() && case.state.delete_ui.error.is_none(),
                "leave-view-clears-dialog-and-error"
            );
        }
        Act::RecycleStale => {
            let generation = case.state.delete_ui.generation;
            let before = result_kind(&case.state);
            case.state.recycle_finished(
                generation.wrapping_sub(1),
                RecycleResult::Deleted("stale-transaction".into()),
            );
            prop_assert!(
                result_kind(&case.state) == before,
                "stale-recycle-result-changes-nothing: before={before} after={}",
                result_kind(&case.state)
            );
        }
        Act::RecycleCurrent => {
            if case.state.delete_ui.pending.is_some() {
                let generation = case.state.delete_ui.generation;
                case.state.recycle_finished(
                    generation,
                    RecycleResult::Failed {
                        refresh: false,
                        message: "tear failure".into(),
                    },
                );
                prop_assert!(
                    result_kind(&case.state) == 3,
                    "current-recycle-result-applies-once"
                );
                case.state.recycle_finished(
                    generation,
                    RecycleResult::Deleted("duplicate-transaction".into()),
                );
                prop_assert!(
                    result_kind(&case.state) == 3,
                    "duplicate-recycle-result-ignored"
                );
            }
        }
    }
}

fn run_sequence(actions: &[Act]) {
    let temp = tempfile::tempdir().unwrap();
    let mut case = new_case(temp.path());
    check(&case);
    for act in actions {
        apply(&mut case, *act);
        check(&case);
    }
}

fn act_gen() -> tear_pbt::Gen<Act> {
    let job_kind = r#gen::one_of([
        r#gen::constant(JobKind::None),
        r#gen::constant(JobKind::Queued),
        r#gen::constant(JobKind::Running),
        r#gen::constant(JobKind::Failed),
        r#gen::constant(JobKind::Done),
    ]);
    let transcript_kind = r#gen::one_of([
        r#gen::constant(TranscriptKind::Complete),
        r#gen::constant(TranscriptKind::Finishing),
        r#gen::constant(TranscriptKind::Interrupted),
    ]);
    let phase_kind = r#gen::one_of([
        r#gen::constant(PhaseKind::Making),
        r#gen::constant(PhaseKind::Paused),
        r#gen::constant(PhaseKind::Recording),
    ]);
    r#gen::one_of([
        job_kind.clone().map(Act::JobA),
        job_kind.map(Act::JobB),
        r#gen::bool().map(Act::PendingA),
        r#gen::bool().map(Act::PendingB),
        transcript_kind.clone().map(Act::TranscriptA),
        transcript_kind.map(Act::TranscriptB),
        r#gen::bool().map(Act::PendingStart),
        r#gen::bool().map(Act::Unsaved),
        r#gen::bool().map(Act::PeerA),
        r#gen::bool().map(Act::PeerB),
        phase_kind.map(Act::Phase),
        r#gen::constant(Act::Ask),
        r#gen::constant(Act::Confirm),
        r#gen::constant(Act::Cancel),
        r#gen::constant(Act::LeaveView),
        r#gen::constant(Act::RecycleStale),
        r#gen::constant(Act::RecycleCurrent),
    ])
}

#[test]
fn tear_delete_model() {
    if in_parent("tear_delete_model") {
        return;
    }
    crate::test_paths::isolate();
    crate::ui::hex::SKIP_INSTALL_DETECT.set(true);
    property(r#gen::vec(act_gen(), 0..=12), |_cx, actions| {
        run_sequence(&actions);
    })
    .seed(20261215)
    .runs(40)
    .failure_dir("none")
    .check();
}
