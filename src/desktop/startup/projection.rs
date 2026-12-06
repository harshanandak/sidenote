//! Disposable device-local Home startup projection format and checked atomic storage.
use super::recovery::{self, Admission};
use crate::core::store_io;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_BYTES: usize = 128 * 1024;
pub const MAX_ROWS: usize = 8;
pub const MAX_LABEL_BYTES: usize = 128;
pub const MAX_TITLE_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootIdentity {
    pub device_id: String,
    pub state_root: String,
    pub meetings_root: String,
    pub peers_root: String,
}

impl RootIdentity {
    pub fn from_paths(
        device_id: impl Into<String>,
        state: &Path,
        meetings: &Path,
        peers: &Path,
    ) -> io::Result<Self> {
        let [s, m, p] = [state, meetings, peers].map(normalize_root);
        let id = Self {
            device_id: device_id.into(),
            state_root: s?,
            meetings_root: m?,
            peers_root: p?,
        };
        id.validate().map(|()| id)
    }

    pub fn validate(&self) -> io::Result<()> {
        let dir = |r: &str| {
            valid_text(r, 1024, false)
                && Path::new(r).is_absolute()
                && !Path::new(r)
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        };
        let ok = valid_relative(&self.device_id, 1)
            && dir(&self.state_root)
            && dir(&self.meetings_root)
            && dir(&self.peers_root);
        ok.then_some(())
            .ok_or_else(|| store_io::invalid("Invalid preview roots"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewContext {
    pub roots: RootIdentity,
    pub mutation_generation: u64,
    pub catalog_stamp: String,
    pub visibility_mask: u8,
    pub owner_name: String,
    pub window_from: NaiveDate,
    pub window_to: NaiveDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    BriefDecided,
    BriefOpen,
    TaskNeeds,
    TaskWaiting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRow {
    pub kind: PreviewKind,
    pub id: String,
    pub meeting_id: String,
    pub title: String,
    pub meta: Option<String>,
    pub due_label: Option<String>,
    pub overdue: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomePreview {
    pub version: u32,
    pub context: PreviewContext,
    pub opener: Option<String>,
    pub rows: Vec<PreviewRow>,
}

impl HomePreview {
    pub fn validate(&self) -> io::Result<()> {
        if self.version != SCHEMA_VERSION {
            return Err(store_io::invalid("Unsupported Home preview version"));
        }
        self.context.roots.validate()?;
        let c = &self.context;
        let opt = |v: &Option<String>, m| v.as_deref().is_none_or(|s| valid_text(s, m, false));
        let ok = valid_text(&c.catalog_stamp, MAX_LABEL_BYTES, false)
            && valid_text(&c.owner_name, MAX_LABEL_BYTES, true)
            && (0..=7).contains(&(c.window_to - c.window_from).num_days())
            && opt(&self.opener, MAX_TITLE_BYTES)
            && self.rows.len() <= MAX_ROWS
            && self.rows.iter().all(|r| {
                valid_relative(&r.id, 2)
                    && valid_relative(&r.meeting_id, 2)
                    && valid_text(&r.title, MAX_TITLE_BYTES, false)
                    && opt(&r.meta, MAX_LABEL_BYTES)
                    && opt(&r.due_label, MAX_LABEL_BYTES)
            });
        ok.then_some(())
            .ok_or_else(|| store_io::invalid("Invalid Home preview payload"))
    }
}

pub fn path(state: &Path) -> PathBuf {
    state.join("local/startup-home.json")
}

pub fn decode(bytes: &[u8]) -> io::Result<HomePreview> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(store_io::invalid("Home preview exceeds size limit"));
    }
    let preview: HomePreview =
        serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    preview.validate().map(|()| preview)
}

pub fn validate_roots(preview: &HomePreview, expected: &RootIdentity) -> io::Result<()> {
    preview.context.roots.validate()?;
    expected.validate()?;
    (preview.context.roots == *expected)
        .then_some(())
        .ok_or_else(|| store_io::invalid("Home preview root mismatch"))
}

pub fn load(state: &Path, expected: &PreviewContext) -> Option<HomePreview> {
    if recovery::preflight(state) != Admission::Clean {
        return None;
    }
    let bytes = store_io::read_bounded(&path(state), MAX_BYTES as u64).ok()?;
    let preview = decode(&bytes).ok()?;
    validate_roots(&preview, &expected.roots).ok()?;
    (preview.context == *expected).then_some(preview)
}

pub fn write_atomic(state: &Path, preview: &HomePreview) -> io::Result<()> {
    write_atomic_checked(state, preview, |_| Ok(()))
}

fn write_atomic_checked(
    state: &Path,
    preview: &HomePreview,
    check: impl FnMut(store_io::WriteStage) -> io::Result<()>,
) -> io::Result<()> {
    preview.validate()?;
    let bytes = serde_json::to_vec_pretty(preview)?;
    if bytes.len() > MAX_BYTES {
        return Err(store_io::invalid("Home preview exceeds size limit"));
    }
    let target = path(state);
    let _lock = store_io::lock(&state.join("local/startup-home.lock"))?;
    let _parent = store_io::checked_parent(&target)?;
    store_io::atomic_write_checked(&target, &bytes, check)
}

/// 152a publisher: derive the Home preview through the shared home_rows rules
/// and publish it atomically (refresh wiring lands in a follow-up).
#[cfg_attr(not(test), allow(dead_code))]
mod publisher {
    use super::{
        HomePreview, MAX_LABEL_BYTES, MAX_ROWS, MAX_TITLE_BYTES, PreviewContext, PreviewKind,
        PreviewRow, RootIdentity, SCHEMA_VERSION, write_atomic_checked,
    };
    use crate::core::{
        Meeting, Overrides, Pipeline, Projects, TaskItem, TaskRow, Teams, build_tasks, home_rows,
        meeting_delete, settle,
    };
    use chrono::{Local, NaiveDate, TimeZone};
    use std::{
        collections::{HashMap, HashSet},
        io,
        path::Path,
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum PublishCancel {
        Locked,
        Pending,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum PublishOutcome {
        Published,
        Cancelled(PublishCancel),
    }

    pub(crate) struct PublishRequest<'a> {
        pub meetings: &'a [Meeting],
        pub meetings_dir: &'a Path,
        pub peers_dir: &'a Path,
        pub device_id: &'a str,
        pub generation: u64,
        pub people: bool,
        pub memory: bool,
        pub check: bool,
        pub owner_name: &'a str,
        pub teams: &'a Teams,
        pub cutoff: Option<NaiveDate>,
        pub today: NaiveDate,
    }

    pub(crate) fn publish_candidate(
        state: &Path,
        req: PublishRequest<'_>,
    ) -> io::Result<PublishOutcome> {
        let roots =
            RootIdentity::from_paths(req.device_id, state, req.meetings_dir, req.peers_dir)?;
        let (settle_lock, recycle_lock) = match (
            settle::recovery_lock(state),
            meeting_delete::recovery_lock(state),
        ) {
            (Ok(settle), Ok(recycle)) => (settle, recycle),
            // A held or unusable recovery lock refuses the publish, not races recovery.
            _ => return Ok(PublishOutcome::Cancelled(PublishCancel::Locked)),
        };
        let stalled = settle::recovery_pending(state).unwrap_or(true)
            || meeting_delete::recovery_pending(state).unwrap_or(true)
            || settle_lock.verify().is_err()
            || recycle_lock.verify().is_err();
        if stalled {
            return Ok(PublishOutcome::Cancelled(PublishCancel::Pending));
        }
        let context = PreviewContext {
            roots,
            mutation_generation: req.generation,
            catalog_stamp: catalog_stamp(req.meetings, req.generation),
            // Which catalogs fed this preview; 152a stamps no generation bits.
            visibility_mask: u8::from(req.people) * 0b001
                | u8::from(req.memory) * 0b010
                | u8::from(req.check) * 0b100,
            owner_name: clean(req.owner_name, MAX_LABEL_BYTES),
            window_from: req.today.pred_opt().unwrap_or(req.today),
            window_to: req.today,
        };
        let preview = derive_preview(&req, &context);
        // The preview lock is held inside `write_atomic_checked`, so contention
        // surfaces here as a typed cancel instead of a block or a torn write.
        match write_atomic_checked(state, &preview, |_| Ok(())) {
            Ok(()) => Ok(PublishOutcome::Published),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                Ok(PublishOutcome::Cancelled(PublishCancel::Locked))
            }
            Err(error) => Err(error),
        }
    }

    fn derive_preview(req: &PublishRequest<'_>, context: &PreviewContext) -> HomePreview {
        // The same calls Home makes: window the catalog, collect each brief
        // kind with its dedupe, then split owned tasks. See `src/ui/home.rs`.
        let today = req.today;
        let now = today
            .and_hms_opt(23, 59, 59)
            .and_then(|at| at.and_local_timezone(Local).single())
            .unwrap_or_else(Local::now);
        let recent: Vec<&Meeting> = home_rows::recent_meetings(req.meetings, now).collect();
        let mut decided = home_rows::collect_brief_items(&recent, "decided", false);
        let mut open = home_rows::collect_brief_items(&recent, "open", true);
        decided.truncate(home_rows::BRIEF_ROWS);
        open.truncate(home_rows::BRIEF_ROWS);
        let tasks = build_tasks(
            req.meetings,
            &Pipeline::default(),
            &Projects::default(),
            &Overrides::default(),
            &HashMap::new(),
        );
        let (needs_rows, waiting_rows) =
            home_rows::task_sections(&tasks, req.owner_name, req.teams, req.cutoff, today);
        // Home drops future meetings from the needs-you card only.
        let future: HashSet<&str> = req
            .meetings
            .iter()
            .filter(|meeting| meeting.started > Some(now))
            .map(|meeting| meeting.id.as_str())
            .collect();
        let mut rows = Vec::new();
        for item in decided {
            rows.push(brief_preview_row(&item, PreviewKind::BriefDecided));
        }
        for item in open {
            rows.push(brief_preview_row(&item, PreviewKind::BriefOpen));
        }
        for row in needs_rows {
            let task = &tasks[row.index];
            if future.contains(task.meeting_id.as_str()) {
                continue;
            }
            rows.push(task_preview_row(task, &row, PreviewKind::TaskNeeds));
        }
        for row in waiting_rows {
            let task = &tasks[row.index];
            rows.push(task_preview_row(task, &row, PreviewKind::TaskWaiting));
        }
        rows.truncate(MAX_ROWS);
        HomePreview {
            version: SCHEMA_VERSION,
            context: context.clone(),
            opener: Some("Daily brief.".into()),
            rows,
        }
    }

    fn brief_preview_row(item: &home_rows::BriefItem, kind: PreviewKind) -> PreviewRow {
        let meta = clean(&item.attribution, MAX_LABEL_BYTES);
        PreviewRow {
            kind,
            id: item.id.clone(),
            meeting_id: item.meeting_id.clone(),
            title: clean(&item.text, MAX_TITLE_BYTES),
            meta: (!meta.is_empty()).then_some(meta),
            due_label: None,
            overdue: false,
        }
    }

    fn task_preview_row(task: &TaskItem, row: &TaskRow, kind: PreviewKind) -> PreviewRow {
        let meta = clean(&task.meeting_title, MAX_LABEL_BYTES);
        let due = task
            .due
            .clone()
            .filter(|due| !due.trim().is_empty())
            .map(|due| clean(&due, MAX_LABEL_BYTES));
        PreviewRow {
            kind,
            id: row.id.clone(),
            meeting_id: task.meeting_id.clone(),
            title: clean(&task.title, MAX_TITLE_BYTES),
            meta: (!meta.is_empty()).then_some(meta),
            due_label: due,
            overdue: row.overdue,
        }
    }

    fn catalog_stamp(meetings: &[Meeting], generation: u64) -> String {
        let mut hasher = blake3::Hasher::new();
        for meeting in meetings {
            hasher.update(meeting.id.as_bytes());
            hasher.update(b"\0");
            hasher.update(meeting.routed_revision.as_bytes());
            hasher.update(b"\0");
            hasher.update(meeting.summary_raw.as_bytes());
            hasher.update(b"\0");
        }
        hasher.update(&generation.to_le_bytes());
        hasher.finalize().to_hex().to_string()
    }

    /// Storage-bound text: Home's tidy plus control stripping and truncation.
    fn clean(value: &str, max: usize) -> String {
        let mut out = String::new();
        for c in home_rows::tidy(value).chars().filter(|c| !c.is_control()) {
            if out.len() + c.len_utf8() > max {
                break;
            }
            out.push(c);
        }
        out
    }
}

fn normalize_root(root: &Path) -> io::Result<String> {
    if root.as_os_str().is_empty() || root.components().any(|p| matches!(p, Component::ParentDir)) {
        return Err(store_io::invalid("Invalid root directory"));
    }
    let resolved = fs::canonicalize(root).or_else(|_| std::path::absolute(root))?;
    let text = resolved
        .to_str()
        .ok_or_else(|| store_io::invalid("Non-UTF-8 root path"))?;
    #[cfg(windows)]
    let text = text
        .strip_prefix(r"\\?\")
        .filter(|r| !r.starts_with(r"UNC\"))
        .unwrap_or(text);
    Ok(text.to_owned())
}

fn valid_text(value: &str, max: usize, allow_empty: bool) -> bool {
    value.len() <= max
        && !value.chars().any(char::is_control)
        && (allow_empty || !value.trim().is_empty())
}

fn valid_relative(value: &str, max_segments: usize) -> bool {
    value.len() <= MAX_LABEL_BYTES
        && !Path::new(value).is_absolute()
        && !value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | ':'))
        && value
            .split('/')
            .all(|s| !s.is_empty() && !s.starts_with('.'))
        && (1..=max_segments).contains(&value.split('/').count())
}

#[cfg(test)]
#[path = "projection/publish_tests.rs"]
mod publish_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn ctx(root: &Path, gen_id: u64) -> PreviewContext {
        let s = root.join("state");
        fs::create_dir_all(&s).unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let roots = RootIdentity::from_paths("d1", &s, &root.join("m"), &root.join("p")).unwrap();
        PreviewContext {
            roots,
            mutation_generation: gen_id,
            catalog_stamp: format!("s-{gen_id}"),
            visibility_mask: 0b0011,
            owner_name: "Casey".into(),
            window_from: d.pred_opt().unwrap(),
            window_to: d,
        }
    }

    fn row(i: usize, len: usize) -> PreviewRow {
        PreviewRow {
            kind: [PreviewKind::TaskNeeds, PreviewKind::TaskWaiting][usize::from(i >= 5)],
            id: format!("local/task-{i}"),
            meeting_id: format!("173500000000{i}-1"),
            title: "t".repeat(len),
            meta: Some("m".repeat(len / 2)),
            due_label: Some("d".repeat(len / 2)),
            overdue: i.is_multiple_of(2),
        }
    }

    fn make(c: &PreviewContext, rows: Vec<PreviewRow>) -> HomePreview {
        HomePreview {
            version: SCHEMA_VERSION,
            context: c.clone(),
            opener: Some("Momentum.".into()),
            rows,
        }
    }

    #[test]
    fn rejects_unknown_oversized_and_wrong_root_preview() {
        let (temp, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (c, wrong) = (ctx(temp.path(), 1), ctx(other.path(), 1));
        let state = temp.path().join("state");
        let valid = make(&c, vec![row(0, 8)]);
        let dec = |p: &HomePreview| decode(&serde_json::to_vec(p).unwrap());
        assert_eq!(dec(&valid).unwrap(), valid);
        validate_roots(&valid, &c.roots).unwrap();
        assert!(validate_roots(&valid, &wrong.roots).is_err());

        let bad = |f: &dyn Fn(&mut HomePreview)| {
            let mut p = valid.clone();
            f(&mut p);
            assert!(dec(&p).is_err());
        };
        bad(&|p| p.version = SCHEMA_VERSION + 1);
        bad(&|p| p.rows = (0..=MAX_ROWS).map(|i| row(i, 8)).collect());
        bad(&|p| p.rows[0].title = "x".repeat(MAX_TITLE_BYTES + 1));
        bad(&|p| p.context.window_from = p.context.window_to.succ_opt().unwrap());
        for s in ["", "/etc/passwd", r"C:\m\1", "../escape", "a/../b", "."] {
            bad(&|p| p.rows[0].meeting_id = s.into());
        }
        let mut extra = serde_json::to_value(&valid).unwrap();
        extra["transcript"] = serde_json::json!("raw");
        assert!(decode(&serde_json::to_vec(&extra).unwrap()).is_err());
        assert!(decode(br#"{"version":1}"#).is_err());
        assert!(decode(b"{bad").is_err());
        assert!(decode(&vec![b' '; MAX_BYTES + 1]).is_err());

        write_atomic(&state, &valid).unwrap();
        assert_eq!(load(&state, &c), Some(valid));
        assert_eq!(load(&state, &wrong), None);
        let mut stale = [c.clone(), c.clone(), c.clone()];
        stale[0].mutation_generation += 1;
        stale[1].visibility_mask ^= 1;
        stale[2].window_to = stale[2].window_to.succ_opt().unwrap();
        assert!(stale.iter().all(|n| load(&state, n).is_none()));
        fs::create_dir_all(state.join("memory/settle-log")).unwrap();
        fs::write(state.join("memory/settle-log/orphan.done.json"), b"{}").unwrap();
        assert_eq!(load(&state, &c), None);
    }

    #[test]
    fn failed_replace_keeps_previous_preview() {
        use store_io::WriteStage::Replace;
        let temp = tempfile::tempdir().unwrap();
        let (c1, c2) = (ctx(temp.path(), 1), ctx(temp.path(), 2));
        let state = temp.path().join("state");
        let (first, second) = (make(&c1, vec![row(1, 8)]), make(&c2, vec![row(2, 8)]));
        write_atomic(&state, &first).unwrap();
        let saved = fs::read(path(&state)).unwrap();

        let fail = |s| {
            (s != Replace)
                .then_some(())
                .ok_or_else(|| io::Error::other("x"))
        };
        assert!(write_atomic_checked(&state, &second, fail).is_err());
        assert_eq!(fs::read(path(&state)).unwrap(), saved);
        assert_eq!(load(&state, &c1), Some(first));
        assert_eq!(load(&state, &c2), None);
        for entry in fs::read_dir(state.join("local")).unwrap() {
            let p = entry.unwrap().path();
            assert_ne!(p.extension().and_then(|e| e.to_str()), Some("tmp"));
        }
        write_atomic(&state, &second).unwrap();
        assert_eq!(load(&state, &c2), Some(second));
    }

    #[test]
    fn decode_max_size_preview_reports_p95_micros() {
        let temp = tempfile::tempdir().unwrap();
        let c = ctx(temp.path(), 1);
        let mut max_p = make(&c, (0..MAX_ROWS).map(|i| row(i, MAX_TITLE_BYTES)).collect());
        max_p.opener = Some("o".repeat(MAX_TITLE_BYTES));
        let bytes = serde_json::to_vec_pretty(&max_p).unwrap();
        assert!(bytes.len() <= MAX_BYTES);

        let mut samples = [0u128; 1000];
        for slot in &mut samples {
            let t = Instant::now();
            assert_eq!(decode(&bytes).unwrap().rows.len(), MAX_ROWS);
            *slot = t.elapsed().as_micros();
        }
        samples.sort_unstable();
        println!("startup_home_preview_decode_p95_us={}", samples[949]);
    }
}
