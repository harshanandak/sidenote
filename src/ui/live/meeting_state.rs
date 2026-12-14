//! One meeting-scoped recording and notes state for the live page, saved meeting
//! pages and the Ask bar. These functions only read the meeting they are asked
//! about; cross-meeting exposure is the separate `elsewhere` projection.
use super::{Live, Phase, State};
use crate::ui::hex;
use sidenote::core::{
    self, meeting_parts,
    meeting_parts::{Meeting, Phase as SavedPhase},
    notes::JobState,
};
use std::{collections::BTreeSet, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum MeetingState {
    Idle,
    Starting,
    Recording,
    Paused,
    Ended,
    Generating,
    NotesReady { stale: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct MeetingView {
    pub id: Option<String>,
    pub state: MeetingState,
    pub elapsed: Option<Duration>,
    pub busy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Control {
    StartingPill,
    Pause(String),
    Resume(String),
    Held,
    Generate(String),
    Update(String),
    WritingNotes,
    OpenElsewhere(String),
}

/// Seconds on the clock while the meeting records. Persisted part durations only move
/// when a fresh Hex observation adopts them, so a missed probe would freeze (or stick
/// at 00:00 for a fresh part); the part's own start keeps the timer advancing instead.
/// Once a duration is adopted for a part, the shown time extends from that adopted
/// total by the wall time since the adoption, under the same evidence rule as a
/// fresh part, so a missed probe does not freeze it either.
pub(in crate::ui) fn recording_elapsed_secs(live: &Live, m: &meeting_parts::Meeting) -> u64 {
    let stored = m.elapsed_ms();
    if live.phase != Phase::Recording {
        return stored / 1000;
    }
    let now_ms = live.wall_now().timestamp_millis();
    let evidenced = live.transcript_evidence_recent();
    match m.parts.last() {
        // Only a fresh part runs on the wall clock, and only while live words prove the
        // recording: a part with a saved duration may have been resumed under the same id,
        // and an idle poll or a recovered part keeps the stored clock until Hex reports.
        Some(part) if part.duration_ms == 0 && part.started_ms > 0 && evidenced => {
            let running_ms = now_ms.saturating_sub(part.started_ms).max(0) as u64;
            stored.saturating_add(running_ms) / 1000
        }
        Some(part) if evidenced => live
            .adopted_elapsed_ms(&part.id, now_ms)
            .map_or(stored / 1000, |adopted_ms| adopted_ms.max(stored) / 1000),
        Some(_) => stored / 1000,
        None => {
            let pending_ms = m.pending_start_ms.unwrap_or(now_ms);
            stored / 1000 + (now_ms.saturating_sub(pending_ms).max(0) as u64) / 1000
        }
    }
}

fn live_for<'a>(s: &'a State, id: Option<&str>) -> Option<&'a Live> {
    let live = s.live.as_ref()?;
    match (id, live.session.as_ref()) {
        (None, None) => Some(live),
        (Some(id), Some(m)) if m.id == id => Some(live),
        _ => None,
    }
}

fn meeting_for(s: &State, id: Option<&str>) -> Option<Meeting> {
    live_for(s, id)
        .and_then(|live| live.session.clone())
        .or_else(|| id.and_then(|id| meeting_parts::read(&core::state_dir(), id).ok().flatten()))
}

fn notes_active(s: &State, id: Option<&str>) -> bool {
    let Some(id) = id else {
        return false;
    };
    s.pending_notes_submissions.contains_key(id)
        || s.ai_notes
            .jobs
            .get(id)
            .is_some_and(|job| matches!(job.state, JobState::Queued | JobState::Running))
}

/// Whether the current recorder observation belongs to this meeting. Hex and the
/// built-in recorder both name the active part; a legacy observation without an
/// id can only be attributed through the live session's ownership check.
fn owns_recorder_snapshot(s: &State, m: &Meeting, live: Option<&Live>) -> bool {
    if let Some(active) = hex::recording_id(s).filter(|id| !id.is_empty()) {
        return m.parts.last().is_some_and(|part| part.id == active)
            || m.pending_start_id.as_deref() == Some(active.as_str());
    }
    live.is_some_and(|live| live.owns_observation(s))
}

fn snapshot_names_another_meeting(s: &State, m: &Meeting, live: Option<&Live>) -> bool {
    hex::recording_id(s).filter(|id| !id.is_empty()).is_some()
        && !owns_recorder_snapshot(s, m, live)
}

fn elapsed_for(
    s: &State,
    m: Option<&Meeting>,
    live: Option<&Live>,
    state: &MeetingState,
) -> Option<Duration> {
    match (m, state) {
        (Some(m), MeetingState::Recording | MeetingState::Paused | MeetingState::Ended) => {
            let seconds = live.map_or_else(
                || m.elapsed_ms() / 1000,
                |live| recording_elapsed_secs(live, m),
            );
            Some(Duration::from_secs(seconds))
        }
        (Some(m), MeetingState::Generating | MeetingState::NotesReady { .. }) => {
            Some(Duration::from_millis(m.elapsed_ms()))
        }
        (None, MeetingState::Recording) => hex::part_elapsed_ms(s).map(Duration::from_millis),
        _ => None,
    }
}

/// Pure projection of one meeting. It reads this meeting's saved record, the live
/// session only when that session is this meeting, the recorder snapshot only when
/// it belongs to this meeting, and this meeting's notes job or pending submission.
pub(in crate::ui) fn derive(s: &State, id: Option<&str>) -> MeetingView {
    let live = live_for(s, id);
    let meeting = meeting_for(s, id);
    let id = meeting
        .as_ref()
        .map(|m| m.id.clone())
        .or_else(|| id.map(str::to_owned));
    let id_ref = id.as_deref();
    if notes_active(s, id_ref) {
        let state = MeetingState::Generating;
        return MeetingView {
            id,
            elapsed: elapsed_for(s, meeting.as_ref(), live, &state),
            state,
            busy: false,
        };
    }

    let Some(m) = meeting else {
        let state = if live.is_some_and(|live| live.start_failed) {
            MeetingState::Idle
        } else if live.is_some_and(|live| live.phase == Phase::Starting) {
            MeetingState::Starting
        } else if live.is_some_and(|live| live.phase == Phase::Recording) {
            MeetingState::Recording
        } else {
            MeetingState::Idle
        };
        return MeetingView {
            id,
            elapsed: elapsed_for(s, None, live, &state),
            state,
            busy: false,
        };
    };

    let live_matches = live.is_some_and(|live| {
        live.session
            .as_ref()
            .is_some_and(|session| session.id == m.id)
    });
    let live = live.filter(|_| live_matches);
    let owns = owns_recorder_snapshot(s, &m, live);
    let busy = m.pending_start_ms.is_some() || (owns && s.hex_record_busy());
    let native_paused = owns && s.native_paused();
    let phase_recording =
        m.phase == SavedPhase::Recording || live.is_some_and(|live| live.phase == Phase::Recording);
    let recorder_active = s.hex_recording() || s.native_recording_active();
    let recording = recorder_active
        && owns
        && phase_recording
        && !native_paused
        && !snapshot_names_another_meeting(s, &m, live);
    let paused = (m.phase == SavedPhase::Paused && !m.parts.is_empty()) || native_paused;
    let ended = m.phase == SavedPhase::Ended;
    let stale = m.stale();
    let counted_ready = m.requested_parts > 0 && m.notes_parts >= m.requested_parts;
    let notes_ready =
        (paused || ended) && (counted_ready || m.notes_ready(&core::state_dir()).unwrap_or(false));

    // Paused and Ended mean "before notes are ready". The record keeps those
    // phases after notes land, so the notes facts decide the terminal projection.
    // The brief's precedence list puts NotesReady after them, which would make
    // NotesReady unreachable for any meeting with parts; the control table and
    // benchmark require the notes projection, so it wins here.
    let state = if m.pending_start_ms.is_some()
        || (live_matches
            && live.is_some_and(|live| live.phase == Phase::Starting && !live.start_failed))
    {
        MeetingState::Starting
    } else if recording {
        MeetingState::Recording
    } else if stale || notes_ready {
        MeetingState::NotesReady { stale }
    } else if paused {
        MeetingState::Paused
    } else if ended {
        MeetingState::Ended
    } else {
        MeetingState::Idle
    };
    let elapsed = elapsed_for(s, Some(&m), live, &state);
    MeetingView {
        id,
        state,
        elapsed,
        busy,
    }
}

fn active_elsewhere(view: &MeetingView) -> bool {
    matches!(
        view.state,
        MeetingState::Recording | MeetingState::Starting | MeetingState::Generating
    )
}

/// The meeting that owns the recorder or a running notes job, if it is not `shown`.
pub(in crate::ui) fn elsewhere(s: &State, shown: Option<&str>) -> Option<MeetingView> {
    let mut ids = BTreeSet::new();
    if let Some(id) = s
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .map(|m| m.id.clone())
    {
        ids.insert(id);
    }
    if let Ok(meetings) = meeting_parts::list(&core::state_dir()) {
        ids.extend(meetings.into_iter().map(|m| m.id));
    }
    ids.extend(
        s.ai_notes
            .jobs
            .iter()
            .filter(|(_, job)| matches!(job.state, JobState::Queued | JobState::Running))
            .map(|(id, _)| id.clone()),
    );
    ids.extend(s.pending_notes_submissions.keys().cloned());

    let mut recording = None;
    let mut generating = None;
    for id in ids {
        if Some(id.as_str()) == shown {
            continue;
        }
        let view = derive(s, Some(&id));
        if !active_elsewhere(&view) {
            continue;
        }
        if matches!(view.state, MeetingState::Recording | MeetingState::Starting) {
            recording.get_or_insert(view);
        } else {
            generating.get_or_insert(view);
        }
    }
    recording.or(generating)
}

/// The controls for the shown meeting. `Idle` with no id is the live page before
/// its first recording; callers never derive a shown meeting that way off the
/// live page.
pub(in crate::ui) fn controls(
    shown: &MeetingView,
    elsewhere: Option<&MeetingView>,
) -> Vec<Control> {
    let mut result = Vec::new();
    let id = || shown.id.clone().unwrap_or_default();
    match shown.state {
        MeetingState::Idle if shown.id.is_none() => result.push(Control::Held),
        MeetingState::Idle => {}
        MeetingState::Generating => result.push(Control::WritingNotes),
        MeetingState::Starting => result.push(Control::StartingPill),
        MeetingState::Recording => result.push(Control::Pause(id())),
        MeetingState::Paused => {
            result.push(Control::Resume(id()));
            result.push(Control::Generate(id()));
        }
        MeetingState::Ended => {
            result.push(Control::Held);
            result.push(Control::Generate(id()));
        }
        MeetingState::NotesReady { stale: true } => result.push(Control::Update(id())),
        MeetingState::NotesReady { stale: false } => {}
    }
    if let Some(other) = elsewhere
        .filter(|other| active_elsewhere(other) && other.id.is_some() && other.id != shown.id)
    {
        result.push(Control::OpenElsewhere(other.id.clone().unwrap_or_default()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidenote::core::meeting_parts::Part;
    use std::{fs, path::Path};

    fn part(meeting: &str, index: usize, duration_ms: u64) -> Part {
        Part {
            id: format!("{meeting}-{index}"),
            started_ms: 1_800_000_000_000 + index as i64 * 60_000,
            duration_ms,
        }
    }

    fn meeting(id: &str, phase: SavedPhase, parts: Vec<Part>) -> Meeting {
        Meeting {
            id: id.into(),
            phase,
            parts,
            ..Default::default()
        }
    }

    fn state() -> State {
        crate::test_paths::isolate();
        let previous = crate::ui::hex::SKIP_INSTALL_DETECT.replace(true);
        let state = State::new();
        crate::ui::hex::SKIP_INSTALL_DETECT.set(previous);
        state
    }

    fn save(m: &Meeting) {
        m.save(&core::state_dir()).unwrap();
    }

    fn append_file(hash: &mut blake3::Hasher, path: &Path) {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => {
                hash.update(&meta.len().to_le_bytes());
                hash.update(format!("{:?}", meta.modified().unwrap()).as_bytes());
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    hash.update(&meta.creation_time().to_le_bytes());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    hash.update(&meta.ino().to_le_bytes());
                    hash.update(&meta.ctime().to_le_bytes());
                    hash.update(&meta.ctime_nsec().to_le_bytes());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                hash.update(b"missing");
            }
            result => panic!("bad input file metadata for {path:?}: {result:?}"),
        }
    }

    /// The same revision recipe as core's recording source. The helper stays in
    /// the test because `revision::input` is deliberately crate-private.
    fn input_revision(folder: &Path) -> String {
        let mut hash = blake3::Hasher::new();
        for path in [folder.parent().unwrap().to_owned(), folder.to_owned()] {
            let meta = fs::metadata(path).unwrap();
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                hash.update(&meta.creation_time().to_le_bytes());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                hash.update(&meta.dev().to_le_bytes());
                hash.update(&meta.ino().to_le_bytes());
            }
        }
        for name in [
            "manifest.json",
            "transcript.ndjson",
            "hex-original/transcript.ndjson",
        ] {
            hash.update(name.as_bytes());
            append_file(&mut hash, &folder.join(name));
        }
        hash.finalize().to_hex().to_string()
    }

    fn publish_finished_notes(id: &str) {
        let root = core::state_dir();
        let folder = meeting_parts::inputs(&root).join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
        fs::write(folder.join("transcript.ndjson"), "{}\n").unwrap();
        fs::write(folder.join("english-summary.json"), "{}").unwrap();
        let revision = input_revision(&folder);
        let jobs = root.join("local/notes-jobs");
        fs::create_dir_all(&jobs).unwrap();
        let job = serde_json::json!({
            "state": "done",
            "fallback": false,
            "tasks_failed": false,
            "attempts": 1,
            "next_try_at": null,
            "helper": null,
            "model": "",
            "instructions": "default",
            "updated_at": 1,
            "message": "done",
            "request": null,
            "input_revision": revision,
        });
        fs::write(
            jobs.join(format!("{id}.json")),
            serde_json::to_vec(&job).unwrap(),
        )
        .unwrap();
    }

    fn view(id: Option<&str>, state: MeetingState) -> MeetingView {
        MeetingView {
            id: id.map(str::to_owned),
            state,
            elapsed: None,
            busy: false,
        }
    }

    #[test]
    fn derive_covers_every_state_in_precedence_order() {
        let mut s = state();
        let root = core::state_dir();

        let idle = meeting("910001-1", SavedPhase::Paused, Vec::new());
        save(&idle);
        assert_eq!(derive(&s, Some(&idle.id)).state, MeetingState::Idle);

        let ended = meeting(
            "910002-1",
            SavedPhase::Ended,
            vec![part("910002-1", 1, 60_000)],
        );
        save(&ended);
        assert_eq!(derive(&s, Some(&ended.id)).state, MeetingState::Ended);

        let paused = meeting(
            "910003-1",
            SavedPhase::Paused,
            vec![part("910003-1", 1, 60_000)],
        );
        save(&paused);
        assert_eq!(derive(&s, Some(&paused.id)).state, MeetingState::Paused);

        let recording = meeting(
            "910004-1",
            SavedPhase::Recording,
            vec![part("910004-1", 1, 60_000)],
        );
        save(&recording);
        let mut status = crate::ui::ask_switch_tests::hex_engine_recording();
        status.recording.as_mut().unwrap().id = Some(recording.parts[0].id.clone());
        s.hex.status = Some(Ok(status));
        assert_eq!(
            derive(&s, Some(&recording.id)).state,
            MeetingState::Recording
        );

        let mut starting = meeting(
            "910005-1",
            SavedPhase::Recording,
            vec![part("910005-1", 1, 60_000)],
        );
        starting.pending_start_ms = Some(1_800_000_001_000);
        save(&starting);
        assert_eq!(derive(&s, Some(&starting.id)).state, MeetingState::Starting);

        // Notes evidence outranks the recording lifecycle for the user-facing
        // state: Paused and Ended are the pre-notes projections of those phases.
        let mut fresh = meeting(
            "910006-1",
            SavedPhase::Ended,
            vec![part("910006-1", 1, 60_000)],
        );
        fresh.requested_parts = 1;
        fresh.notes_parts = 1;
        save(&fresh);
        publish_finished_notes(&fresh.id);
        assert!(
            meeting_parts::read(&root, &fresh.id)
                .unwrap()
                .unwrap()
                .notes_ready(&root)
                .unwrap()
        );
        assert_eq!(
            derive(&s, Some(&fresh.id)).state,
            MeetingState::NotesReady { stale: false }
        );

        let mut stale = meeting(
            "910007-1",
            SavedPhase::Paused,
            vec![part("910007-1", 1, 60_000), part("910007-1", 2, 30_000)],
        );
        stale.notes_parts = 1;
        save(&stale);
        assert_eq!(
            derive(&s, Some(&stale.id)).state,
            MeetingState::NotesReady { stale: true }
        );

        // A queued or running notes job wins over every recorder lifecycle fact.
        let mut generating = starting.clone();
        generating.id = "910008-1".into();
        save(&generating);
        s.pending_notes_submissions.insert(
            generating.id.clone(),
            (std::sync::Arc::new(()), generating.parts.len()),
        );
        let generated = derive(&s, Some(&generating.id));
        assert_eq!(generated.state, MeetingState::Generating);
        assert!(!generated.busy);
    }

    #[test]
    fn derive_distinguishes_pre_recording_idle_from_starting() {
        let mut s = state();
        assert_eq!(derive(&s, None).state, MeetingState::Idle);
        assert_eq!(
            controls(&derive(&s, None), None),
            vec![Control::Held],
            "the live-page caller renders Held as the start capsule only pre-recording"
        );
        s.live = Some(Live::scene(Phase::Starting, None));
        assert_eq!(derive(&s, None).state, MeetingState::Starting);
    }

    #[test]
    fn controls_cover_every_state_and_elsewhere_cell() {
        let elsewhere_states = [
            None,
            Some(MeetingState::Recording),
            Some(MeetingState::Starting),
            Some(MeetingState::Generating),
        ];
        let shown_states = [
            (None, MeetingState::Idle, vec![Control::Held]),
            (Some("m"), MeetingState::Idle, vec![]),
            (
                Some("m"),
                MeetingState::Starting,
                vec![Control::StartingPill],
            ),
            (
                Some("m"),
                MeetingState::Recording,
                vec![Control::Pause("m".into())],
            ),
            (
                Some("m"),
                MeetingState::Paused,
                vec![Control::Resume("m".into()), Control::Generate("m".into())],
            ),
            (
                Some("m"),
                MeetingState::Ended,
                vec![Control::Held, Control::Generate("m".into())],
            ),
            (
                Some("m"),
                MeetingState::Generating,
                vec![Control::WritingNotes],
            ),
            (Some("m"), MeetingState::NotesReady { stale: false }, vec![]),
            (
                Some("m"),
                MeetingState::NotesReady { stale: true },
                vec![Control::Update("m".into())],
            ),
        ];
        for (shown_id, shown_state, base) in shown_states {
            for elsewhere_state in &elsewhere_states {
                let other = elsewhere_state.clone().map(|state| view(Some("a"), state));
                let mut expected = base.clone();
                if other.is_some() {
                    expected.push(Control::OpenElsewhere("a".into()));
                }
                assert_eq!(
                    controls(&view(shown_id, shown_state.clone()), other.as_ref()),
                    expected,
                    "shown {shown_state:?} x elsewhere {elsewhere_state:?}"
                );
            }
        }

        // The active meeting never renders as elsewhere on its own page.
        let shown = view(Some("a"), MeetingState::Paused);
        let other = view(Some("a"), MeetingState::Recording);
        assert_eq!(
            controls(&shown, Some(&other)),
            vec![Control::Resume("a".into()), Control::Generate("a".into())]
        );
    }
}
