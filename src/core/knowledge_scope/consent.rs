//! Persisted knowledge consent and the per-request authorization snapshot.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};

use super::{
    KnowledgeDenied, KnowledgeGrant, KnowledgeScopeResolver, ProjectConsent, ProjectMembership,
};

const MAX_WORKSPACES: usize = 8;
const MAX_PROJECTS: usize = 64;

pub fn persisted_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub fn revision_ok(revision: &str) -> bool {
    revision.len() == 64
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ConsentEntry {
    WorkspaceWide,
    Projects(#[serde(deserialize_with = "deserialize_projects")] BTreeSet<String>),
}

fn deserialize_projects<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeSet<String>, D::Error> {
    let projects = Vec::<String>::deserialize(deserializer)?;
    if projects.len() > MAX_PROJECTS {
        return Err(serde::de::Error::custom(KnowledgeDenied));
    }
    Ok(projects.into_iter().collect())
}

fn valid_projects(projects: &BTreeSet<String>) -> bool {
    (1..=MAX_PROJECTS).contains(&projects.len()) && projects.iter().all(|id| persisted_id(id))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentRecord {
    pub revision: String,
    pub workspaces: BTreeMap<String, ConsentEntry>,
}

impl ConsentRecord {
    pub fn validate(&self) -> Result<(), KnowledgeDenied> {
        if !revision_ok(&self.revision)
            || !(1..=MAX_WORKSPACES).contains(&self.workspaces.len())
            || self.workspaces.iter().any(|(workspace, entry)| {
                !persisted_id(workspace)
                    || matches!(entry, ConsentEntry::Projects(projects) if !valid_projects(projects))
            })
        {
            return Err(KnowledgeDenied);
        }
        Ok(())
    }

    pub fn to_grant(&self) -> KnowledgeGrant {
        let workspaces = self.workspaces.iter().map(|(workspace, entry)| {
            let consent = match entry {
                ConsentEntry::WorkspaceWide => ProjectConsent::WorkspaceWide,
                ConsentEntry::Projects(projects) => ProjectConsent::Only(projects.clone()),
            };
            (workspace.clone(), consent)
        });
        KnowledgeGrant {
            revision: self.revision.clone(),
            workspaces: Some(workspaces.collect()),
        }
    }

    /// The writer supplies an independently generated revision for each change.
    pub fn apply(
        current: Option<Self>,
        workspace: &str,
        entry: Option<ConsentEntry>,
        fresh_revision: String,
    ) -> Result<Option<Self>, KnowledgeDenied> {
        if !persisted_id(workspace) {
            return Err(KnowledgeDenied);
        }
        let mut workspaces = current.map_or_else(BTreeMap::new, |record| record.workspaces);
        if let Some(entry) = entry {
            workspaces.insert(workspace.to_owned(), entry);
        } else {
            workspaces.remove(workspace);
        }
        if workspaces.is_empty() {
            return Ok(None);
        }
        let record = Self {
            revision: fresh_revision,
            workspaces,
        };
        record.validate()?;
        Ok(Some(record))
    }
}

pub fn parse_spec(spec: &str) -> Result<Option<ConsentEntry>, KnowledgeDenied> {
    let list = match spec {
        "all" => return Ok(Some(ConsentEntry::WorkspaceWide)),
        "none" => return Ok(None),
        _ => spec.strip_prefix("only:").ok_or(KnowledgeDenied)?,
    };
    let mut projects = BTreeSet::new();
    for (index, id) in list.split(',').enumerate() {
        if index == MAX_PROJECTS || !persisted_id(id) {
            return Err(KnowledgeDenied);
        }
        projects.insert(id.to_owned());
    }
    Ok(Some(ConsentEntry::Projects(projects)))
}

pub trait ConsentSource {
    type Caller;

    /// Read the current consent for the authenticated caller, or deny.
    fn consent(&self, caller: &Self::Caller) -> Result<ConsentRecord, KnowledgeDenied>;
}

pub trait MembershipSource<C> {
    fn memberships(
        &self,
        caller: &C,
        workspace: &str,
    ) -> Result<Option<BTreeMap<String, ProjectMembership>>, KnowledgeDenied>;
}

/// Create one adapter per request for a single authenticated caller.
pub struct LocalConsent<S, M> {
    source: S,
    membership: M,
    revision: Cell<Option<String>>,
}

impl<S, M> LocalConsent<S, M> {
    pub fn new(source: S, membership: M) -> Self {
        Self {
            source,
            membership,
            revision: Cell::new(None),
        }
    }
}

impl<S: ConsentSource, M: MembershipSource<S::Caller>> KnowledgeScopeResolver
    for LocalConsent<S, M>
{
    type Caller = S::Caller;

    fn current_grant(&self, caller: &Self::Caller) -> Result<KnowledgeGrant, KnowledgeDenied> {
        self.revision.set(None);
        let record = self.source.consent(caller)?;
        record.validate()?;
        self.revision.set(Some(record.revision.clone()));
        Ok(record.to_grant())
    }

    fn project_memberships(
        &self,
        caller: &Self::Caller,
        workspace: &str,
    ) -> Result<Option<BTreeMap<String, ProjectMembership>>, KnowledgeDenied> {
        let revision = self.revision.take().ok_or(KnowledgeDenied)?;
        let memberships = self.membership.memberships(caller, workspace)?;
        // Check that membership was read while the same consent was in force.
        let current = self.source.consent(caller)?;
        current.validate()?;
        if current.revision != revision {
            return Err(KnowledgeDenied);
        }
        Ok(memberships)
    }
}

#[cfg(test)]
mod tests;
