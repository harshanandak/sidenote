//! Review queue for pending task proposals; only explicit local acceptance creates a task.
use super::{
    state_dir, store_io,
    tasks::{ManualTask, TaskStore},
};
use chrono::Local;
use meetings_domain::proposal::ProposalStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

const MAX_PROPOSALS: usize = 500;
const MAX_STORE_BYTES: usize = 512 * 1024;
/// Decided-proposal tombstones kept so retried proposals stay idempotent; oldest evicted first.
/// Each is ~100 bytes, so the bound adds at most ~50 KB to the store file.
const MAX_DECIDED: usize = 500;

fn valid_id(id: &str) -> bool {
    id.len() == 24
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskProposalDraft {
    pub title: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_meeting_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTaskProposal {
    pub id: String,
    pub proposal: TaskProposalDraft,
    pub status: ProposalStatus,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DecidedProposal {
    id: String,
    status: ProposalStatus,
    decided_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ProposalFile {
    #[serde(default)]
    proposals: Vec<PendingTaskProposal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    decided: Vec<DecidedProposal>,
}

pub fn proposal_id(draft: &TaskProposalDraft) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"task-proposal/v1\0");
    for field in [
        draft.title.trim(),
        draft.reason.trim(),
        draft.description.as_deref().unwrap_or("").trim(),
        draft.source_meeting_id.as_deref().unwrap_or("").trim(),
        draft.due.as_deref().unwrap_or("").trim(),
        draft.owner.as_deref().unwrap_or("").trim(),
        draft.project.as_deref().unwrap_or("").trim(),
    ] {
        h.update(&(field.len() as u64).to_le_bytes());
        h.update(field.as_bytes());
    }
    h.finalize().to_hex()[..24].into()
}

pub struct TaskProposalStore {
    root: PathBuf,
}

impl Default for TaskProposalStore {
    fn default() -> Self {
        Self::new(state_dir())
    }
}

impl TaskProposalStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self) -> PathBuf {
        self.root.join("local/tasks/proposals.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.root.join("local/tasks/proposals.lock")
    }

    pub fn load(&self) -> io::Result<Vec<PendingTaskProposal>> {
        Ok(self.load_file()?.proposals)
    }

    fn load_file(&self) -> io::Result<ProposalFile> {
        let bytes = match store_io::read_bounded(&self.path(), MAX_STORE_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ProposalFile::default());
            }
            Err(error) => return Err(error),
        };
        serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "TASK_PROPOSALS_INVALID"))
    }

    fn write_file(&self, file: &ProposalFile) -> io::Result<()> {
        let bytes = serde_json::to_vec(file)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(io::Error::other("TASK_PROPOSALS_FULL"));
        }
        store_io::atomic_write(&self.path(), &bytes)
    }

    /// Returns only pending task proposals awaiting explicit local review.
    pub fn list_pending(&self) -> io::Result<Vec<PendingTaskProposal>> {
        Ok(self
            .load()?
            .into_iter()
            .filter(|entry| entry.status == ProposalStatus::Pending)
            .collect())
    }

    /// Queues a pending task proposal idempotently without modifying any live task list.
    pub fn stage(&self, draft: &TaskProposalDraft) -> io::Result<PendingTaskProposal> {
        if draft.title.trim().is_empty() || draft.reason.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "TASK_PROPOSAL_INVALID",
            ));
        }
        let id = proposal_id(draft);
        let _lock = store_io::lock(&self.lock_path())?;
        let mut file = self.load_file()?;
        if let Some(decided) = file.decided.iter().find(|entry| entry.id == id) {
            return Ok(PendingTaskProposal {
                id,
                proposal: draft.clone(),
                status: decided.status,
                created_at: decided.decided_at.clone(),
            });
        }
        if let Some(existing) = file.proposals.iter().find(|entry| entry.id == id) {
            return Ok(existing.clone());
        }
        if file.proposals.len() >= MAX_PROPOSALS {
            return Err(io::Error::other("TASK_PROPOSALS_FULL"));
        }
        let entry = PendingTaskProposal {
            id,
            proposal: draft.clone(),
            status: ProposalStatus::Pending,
            created_at: Local::now().to_rfc3339(),
        };
        file.proposals.push(entry.clone());
        self.write_file(&file)?;
        Ok(entry)
    }

    fn load_pending_for_decision(
        &self,
        id: &str,
    ) -> io::Result<(std::fs::File, ProposalFile, usize)> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "TASK_PROPOSAL_INVALID",
            ));
        }
        let lock = store_io::lock(&self.lock_path())?;
        let file = self.load_file()?;
        let index = file
            .proposals
            .iter()
            .position(|entry| entry.id == id && entry.status == ProposalStatus::Pending)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "TASK_PROPOSAL_NOT_FOUND"))?;
        Ok((lock, file, index))
    }

    fn manual_task_for(entry: &PendingTaskProposal, manual_id: String) -> ManualTask {
        let mut other = Map::new();
        other.insert("proposal_id".into(), Value::String(entry.id.clone()));
        other.insert(
            "proposal_reason".into(),
            Value::String(entry.proposal.reason.clone()),
        );
        if let Some(source) = entry
            .proposal
            .source_meeting_id
            .clone()
            .filter(|s| !s.trim().is_empty())
        {
            other.insert("source_meeting_id".into(), Value::String(source));
        }
        let non_empty = |value: &Option<String>| value.clone().filter(|s| !s.trim().is_empty());
        ManualTask {
            status: None,
            waiting_on: None,
            subtasks: Vec::new(),
            subtask_ticks: Default::default(),
            assignment: None,
            n: 0,
            id: manual_id,
            task: entry.proposal.title.clone(),
            title: Some(entry.proposal.title.clone()),
            description: non_empty(&entry.proposal.description),
            project: non_empty(&entry.proposal.project),
            owner: non_empty(&entry.proposal.owner),
            due: non_empty(&entry.proposal.due),
            mine: None,
            done: false,
            added: Local::now().format("%Y-%m-%d").to_string(),
            other,
        }
    }

    /// Moves the decided entry out of the queue (freeing capacity) into the bounded tombstone list.
    fn record_decision(
        &self,
        mut file: ProposalFile,
        index: usize,
        status: ProposalStatus,
    ) -> io::Result<()> {
        let entry = file.proposals.remove(index);
        file.decided.push(DecidedProposal {
            id: entry.id,
            status,
            decided_at: Local::now().to_rfc3339(),
        });
        let excess = file.decided.len().saturating_sub(MAX_DECIDED);
        file.decided.drain(..excess);
        self.write_file(&file)
    }

    /// Accepts one pending proposal into `TaskStore` as a `ManualTask` and removes it from the queue.
    pub fn accept(&self, id: &str) -> io::Result<String> {
        let (_lock, file, index) = self.load_pending_for_decision(id)?;
        let entry = file.proposals[index].clone();
        let manual_id = format!("proposal-{}", entry.id);
        let task = Self::manual_task_for(&entry, manual_id.clone());
        TaskStore::new(self.root.clone()).update_overrides(|overrides| {
            if !overrides
                .manual
                .iter()
                .any(|existing| existing.id == manual_id)
            {
                overrides.manual.push(task);
            }
        })?;
        self.record_decision(file, index, ProposalStatus::Accepted)?;
        Ok(manual_id)
    }

    /// Rejects one pending proposal and removes it from the queue to free capacity.
    pub fn reject(&self, id: &str) -> io::Result<()> {
        let (_lock, file, index) = self.load_pending_for_decision(id)?;
        self.record_decision(file, index, ProposalStatus::Rejected)
    }

    pub fn path_for(root: &Path) -> PathBuf {
        root.join("local/tasks/proposals.json")
    }
}

fn run_cli(store: &TaskProposalStore, args: &[std::ffi::OsString]) -> (i32, String) {
    let fields = args
        .iter()
        .skip_while(|a| *a != "--task-proposals")
        .skip(1)
        .map(|a| a.to_str())
        .collect::<Vec<_>>();
    let result = match fields.as_slice() {
        [Some("list")] => store
            .list_pending()
            .map(|proposals| json!({"ok": true, "proposals": proposals})),
        [Some("accept"), Some(id)] => store
            .accept(id)
            .map(|task_id| json!({"ok": true, "status": "accepted", "id": id, "task_id": task_id})),
        [Some("reject"), Some(id)] => store
            .reject(id)
            .map(|()| json!({"ok": true, "status": "rejected", "id": id})),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "TASK_PROPOSAL_INVALID",
        )),
    };
    match result {
        Ok(value) => (0, value.to_string()),
        Err(error) => {
            let code = match error.kind() {
                io::ErrorKind::NotFound => "TASK_PROPOSAL_NOT_FOUND",
                io::ErrorKind::InvalidInput => "TASK_PROPOSAL_INVALID",
                _ => "TASK_PROPOSAL_REJECTED",
            };
            (2, json!({"ok": false, "error": code}).to_string())
        }
    }
}

pub fn cli(args: &[std::ffi::OsString]) -> i32 {
    let (code, output) = run_cli(&TaskProposalStore::default(), args);
    if code == 0 {
        println!("{output}");
    } else {
        eprintln!("{output}");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_draft(title: &str) -> TaskProposalDraft {
        TaskProposalDraft {
            title: title.into(),
            reason: "Mentioned during review".into(),
            description: Some("Confirm owner dates".into()),
            source_meeting_id: Some("100-1".into()),
            due: Some("2026-12-30".into()),
            owner: Some("Alex".into()),
            project: Some("alpha".into()),
        }
    }

    #[test]
    fn stage_is_idempotent_and_stays_pending() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let draft = sample_draft("Follow up on launch checklist");
        let first = store.stage(&draft).unwrap();
        assert_eq!(first.status, ProposalStatus::Pending);
        let second = store.stage(&draft).unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(store.load().unwrap().len(), 1);
    }

    #[test]
    fn writes_exact_checked_bytes_near_cap_and_rejects_oversized_without_corrupting() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let valid_draft = |idx: usize| TaskProposalDraft {
            title: format!("t{idx:03}{}", "x".repeat(496)),
            reason: "r".repeat(2000),
            description: Some("d".repeat(4000)),
            source_meeting_id: None,
            due: None,
            owner: None,
            project: None,
        };
        let mut count = 0usize;
        let mut last = None;
        let overflow_draft = loop {
            let draft = valid_draft(count);
            assert!(draft.title.len() <= 500);
            assert!(draft.reason.len() <= 2000);
            assert!(draft.description.as_ref().unwrap().len() <= 4000);
            match store.stage(&draft) {
                Ok(entry) => {
                    count += 1;
                    last = Some((draft, entry));
                }
                Err(_) => break draft,
            }
        };
        let (last_draft, last_entry) = last.unwrap();
        let file = ProposalFile {
            proposals: store.load().unwrap(),
            decided: Vec::new(),
        };
        assert_eq!(file.proposals.len(), count);
        let compact = serde_json::to_vec(&file).unwrap();
        let pretty = serde_json::to_vec_pretty(&file).unwrap();
        assert!(compact.len() <= MAX_STORE_BYTES);
        assert!(pretty.len() > MAX_STORE_BYTES);
        let raw = std::fs::read(TaskProposalStore::path_for(root.path())).unwrap();
        assert_eq!(raw, compact);
        assert_eq!(store.stage(&last_draft).unwrap().id, last_entry.id);
        assert!(store.stage(&overflow_draft).is_err());
        assert_eq!(
            std::fs::read(TaskProposalStore::path_for(root.path())).unwrap(),
            compact
        );
        assert_eq!(store.load().unwrap().len(), count);
    }

    #[test]
    fn accept_reject_preserve_fields_avoid_duplicates_and_free_capacity() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let first = store.stage(&sample_draft("Ship release")).unwrap();
        let second = store.stage(&sample_draft("Archive notes")).unwrap();
        let task_id = format!("proposal-{}", first.id);
        TaskStore::new(root.path().to_path_buf())
            .update_overrides(|overrides| {
                overrides.manual.push(ManualTask {
                    status: None,
                    waiting_on: None,
                    subtasks: Vec::new(),
                    subtask_ticks: Default::default(),
                    assignment: None,
                    n: 0,
                    id: task_id.clone(),
                    task: "Ship release".into(),
                    title: Some("Ship release".into()),
                    description: Some("Confirm owner dates".into()),
                    project: Some("alpha".into()),
                    owner: Some("Alex".into()),
                    due: Some("2026-12-30".into()),
                    mine: None,
                    done: false,
                    added: "2026-12-20".into(),
                    other: Map::new(),
                });
            })
            .unwrap();
        assert_eq!(store.accept(&first.id).unwrap(), task_id);
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        assert_eq!(overrides.manual.len(), 1);
        assert_eq!(overrides.manual[0].id, task_id);
        assert_eq!(overrides.manual[0].owner.as_deref(), Some("Alex"));
        assert_eq!(overrides.manual[0].project.as_deref(), Some("alpha"));
        assert_eq!(overrides.manual[0].due.as_deref(), Some("2026-12-30"));

        store.reject(&second.id).unwrap();
        assert!(store.list_pending().unwrap().is_empty());

        let fresh = store.stage(&sample_draft("Third task")).unwrap();
        let created_id = store.accept(&fresh.id).unwrap();
        let overrides = TaskStore::new(root.path().to_path_buf())
            .load_overrides()
            .unwrap();
        let created = overrides
            .manual
            .iter()
            .find(|t| t.id == created_id)
            .unwrap();
        assert_eq!(created.task, "Third task");
        assert_eq!(
            created
                .other
                .get("source_meeting_id")
                .and_then(Value::as_str),
            Some("100-1")
        );
        assert_eq!(
            created.other.get("proposal_reason").and_then(Value::as_str),
            Some("Mentioned during review")
        );
    }

    #[test]
    fn retried_stage_after_accept_or_reject_returns_decided_status_without_requeue() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let accepted = sample_draft("Accepted one");
        let rejected = sample_draft("Rejected one");
        let keep = sample_draft("Still pending");
        let accepted_id = store.stage(&accepted).unwrap().id;
        let rejected_id = store.stage(&rejected).unwrap().id;
        store.stage(&keep).unwrap();
        store.accept(&accepted_id).unwrap();
        store.reject(&rejected_id).unwrap();
        let queue_before = std::fs::read(TaskProposalStore::path_for(root.path())).unwrap();

        let again = store.stage(&accepted).unwrap();
        assert_eq!(
            (again.id.as_str(), again.status),
            (accepted_id.as_str(), ProposalStatus::Accepted)
        );
        let again = store.stage(&rejected).unwrap();
        assert_eq!(
            (again.id.as_str(), again.status),
            (rejected_id.as_str(), ProposalStatus::Rejected)
        );

        assert_eq!(store.list_pending().unwrap().len(), 1);
        assert_eq!(
            std::fs::read(TaskProposalStore::path_for(root.path())).unwrap(),
            queue_before
        );
    }

    #[test]
    fn decided_store_is_bounded_and_evicts_oldest() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let drafts: Vec<_> = (0..MAX_DECIDED + 3)
            .map(|i| sample_draft(&format!("Task {i}")))
            .collect();
        for draft in &drafts {
            let id = store.stage(draft).unwrap().id;
            store.reject(&id).unwrap();
        }
        let file = store.load_file().unwrap();
        assert_eq!(file.decided.len(), MAX_DECIDED);
        assert!(file.proposals.is_empty());
        let newest = store.stage(drafts.last().unwrap()).unwrap();
        assert_eq!(newest.status, ProposalStatus::Rejected);
        // The oldest tombstone was evicted, so it can be re-queued as pending.
        assert_eq!(
            store.stage(&drafts[0]).unwrap().status,
            ProposalStatus::Pending
        );
    }

    #[test]
    fn cli_rejects_bad_ids_and_remote_capabilities_never_expose_review_tools() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let args = |items: &[&str]| {
            items
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        let queued = store
            .stage(&sample_draft("Review\n\"quoted\" task"))
            .unwrap();
        let (code, out) = run_cli(&store, &args(&["--task-proposals", "list"]));
        assert_eq!(code, 0);
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["proposals"][0]["id"], queued.id);
        assert_eq!(
            parsed["proposals"][0]["proposal"]["title"],
            "Review\n\"quoted\" task"
        );
        assert!(!out.contains('\n'));

        let (code, err) = run_cli(&store, &args(&["--task-proposals", "accept", "../bad"]));
        assert_eq!(code, 2);
        assert!(!err.contains("../bad"));

        let (code, accepted) = run_cli(&store, &args(&["--task-proposals", "accept", &queued.id]));
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&accepted).unwrap()["status"],
            "accepted"
        );
        let (code, _) = run_cli(&store, &args(&["--task-proposals", "reject", &queued.id]));
        assert_eq!(code, 2);

        let caps = std::collections::BTreeSet::from([
            meetings_tools::Capability::MeetingsRead,
            meetings_tools::Capability::TranscriptsRead,
            meetings_tools::Capability::TasksPropose,
        ]);
        for tool in [
            "list_task_proposals",
            "accept_task_proposal",
            "reject_task_proposal",
            "task_proposals",
        ] {
            assert!(!meetings_tools::Capability::allows_tool(&caps, tool));
        }
    }
}
