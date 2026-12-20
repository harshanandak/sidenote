//! Review queue for pending task proposals submitted by agents; never mutates tasks.
use super::{state_dir, store_io};
use chrono::Local;
use meetings_domain::proposal::ProposalStatus;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

const MAX_PROPOSALS: usize = 500;
const MAX_STORE_BYTES: usize = 512 * 1024;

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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ProposalFile {
    #[serde(default)]
    proposals: Vec<PendingTaskProposal>,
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
        let bytes = match store_io::read_bounded(&self.path(), MAX_STORE_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let file: ProposalFile = serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "TASK_PROPOSALS_INVALID"))?;
        Ok(file.proposals)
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
        let mut proposals = self.load()?;
        if let Some(existing) = proposals.iter().find(|entry| entry.id == id) {
            return Ok(existing.clone());
        }
        if proposals.len() >= MAX_PROPOSALS {
            return Err(io::Error::other("TASK_PROPOSALS_FULL"));
        }
        let entry = PendingTaskProposal {
            id,
            proposal: draft.clone(),
            status: ProposalStatus::Pending,
            created_at: Local::now().to_rfc3339(),
        };
        proposals.push(entry.clone());
        let file = ProposalFile { proposals };
        if serde_json::to_vec(&file)?.len() > MAX_STORE_BYTES {
            return Err(io::Error::other("TASK_PROPOSALS_FULL"));
        }
        store_io::write(&self.path(), &file)?;
        Ok(entry)
    }

    pub fn path_for(root: &Path) -> PathBuf {
        root.join("local/tasks/proposals.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_is_idempotent_and_stays_pending() {
        let root = tempfile::tempdir().unwrap();
        let store = TaskProposalStore::new(root.path().to_path_buf());
        let draft = TaskProposalDraft {
            title: "Follow up on launch checklist".into(),
            reason: "Mentioned during review".into(),
            description: Some("Confirm owner dates".into()),
            source_meeting_id: Some("100-1".into()),
            due: Some("2026-12-30".into()),
            owner: None,
            project: Some("alpha".into()),
        };
        let first = store.stage(&draft).unwrap();
        assert_eq!(first.status, ProposalStatus::Pending);
        let second = store.stage(&draft).unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(store.load().unwrap().len(), 1);
    }
}
