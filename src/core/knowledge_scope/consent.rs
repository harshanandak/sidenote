//! Persisted knowledge consent and the per-request authorization snapshot.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::{Error, IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer};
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

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentEntry {
    WorkspaceWide,
    Projects(BTreeSet<String>),
}

impl<'de> Deserialize<'de> for ConsentEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntryVisitor;
        impl<'de> Visitor<'de> for EntryVisitor {
            type Value = ConsentEntry;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("workspace_wide or an object containing only projects")
            }

            fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "workspace_wide" => Ok(ConsentEntry::WorkspaceWide),
                    _ => Err(E::custom(KnowledgeDenied)),
                }
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                if map.next_key::<String>()?.as_deref() != Some("projects") {
                    return Err(M::Error::custom(KnowledgeDenied));
                }
                let projects: Vec<String> = map.next_value()?;
                if projects.len() > MAX_PROJECTS || map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(M::Error::custom(KnowledgeDenied));
                }
                Ok(ConsentEntry::Projects(projects.into_iter().collect()))
            }
        }
        deserializer.deserialize_any(EntryVisitor)
    }
}

fn valid_projects(projects: &BTreeSet<String>) -> bool {
    (1..=MAX_PROJECTS).contains(&projects.len()) && projects.iter().all(|id| persisted_id(id))
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ConsentRecord {
    pub revision: String,
    pub workspaces: BTreeMap<String, ConsentEntry>,
}

impl<'de> Deserialize<'de> for ConsentRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecordVisitor;
        impl<'de> Visitor<'de> for RecordVisitor {
            type Value = ConsentRecord;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a consent record object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    revision: String,
                    #[serde(deserialize_with = "deserialize_workspaces")]
                    workspaces: BTreeMap<String, ConsentEntry>,
                }
                let fields = Fields::deserialize(MapAccessDeserializer::new(map))?;
                Ok(ConsentRecord {
                    revision: fields.revision,
                    workspaces: fields.workspaces,
                })
            }
        }
        deserializer.deserialize_map(RecordVisitor)
    }
}

fn deserialize_workspaces<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, ConsentEntry>, D::Error> {
    struct Workspaces;
    impl<'de> Visitor<'de> for Workspaces {
        type Value = BTreeMap<String, ConsentEntry>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a workspace map with unique keys")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut workspaces = BTreeMap::new();
            while let Some(workspace) = map.next_key()? {
                if workspaces.len() == MAX_WORKSPACES || workspaces.contains_key(&workspace) {
                    return Err(M::Error::custom(KnowledgeDenied));
                }
                workspaces.insert(workspace, map.next_value()?);
            }
            Ok(workspaces)
        }
    }
    deserializer.deserialize_map(Workspaces)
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
        if !persisted_id(workspace)
            || current
                .as_ref()
                .is_some_and(|record| record.revision == fresh_revision)
        {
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
    snapshot: Cell<Option<ConsentRecord>>,
}

impl<S, M> LocalConsent<S, M> {
    pub fn new(source: S, membership: M) -> Self {
        Self {
            source,
            membership,
            snapshot: Cell::new(None),
        }
    }
}

impl<S: ConsentSource, M: MembershipSource<S::Caller>> KnowledgeScopeResolver
    for LocalConsent<S, M>
{
    type Caller = S::Caller;

    fn current_grant(&self, caller: &Self::Caller) -> Result<KnowledgeGrant, KnowledgeDenied> {
        self.snapshot.set(None);
        let record = self.source.consent(caller)?;
        record.validate()?;
        let grant = record.to_grant();
        self.snapshot.set(Some(record));
        Ok(grant)
    }

    fn project_memberships(
        &self,
        caller: &Self::Caller,
        workspace: &str,
    ) -> Result<Option<BTreeMap<String, ProjectMembership>>, KnowledgeDenied> {
        let snapshot = self.snapshot.take().ok_or(KnowledgeDenied)?;
        let memberships = self.membership.memberships(caller, workspace)?;
        // Check that membership was read while the same consent was in force.
        let current = self.source.consent(caller)?;
        current.validate()?;
        if current != snapshot {
            return Err(KnowledgeDenied);
        }
        Ok(memberships)
    }
}

#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod tests;
