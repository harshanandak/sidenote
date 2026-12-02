//! Authorization for knowledge reads, independent of the transport and grant store.

pub mod consent;

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KnowledgeDenied;

impl std::fmt::Display for KnowledgeDenied {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("knowledge access denied")
    }
}

impl std::error::Error for KnowledgeDenied {}

#[derive(Clone)]
pub enum ProjectConsent {
    WorkspaceWide,
    Only(BTreeSet<String>),
}

#[derive(Clone)]
pub struct KnowledgeGrant {
    pub revision: String,
    /// Legacy grants lack knowledge consent. Keys are canonical workspace IDs.
    pub workspaces: Option<BTreeMap<String, ProjectConsent>>,
}

#[derive(Clone)]
pub struct ProjectMembership {
    pub confidential: bool,
    pub aliases: Vec<String>,
}

/// The caller comes from transport authentication, before decoding tool arguments.
pub trait KnowledgeScopeResolver {
    type Caller;

    /// Reject absent, revoked, malformed, or unauthorized grants here.
    fn current_grant(&self, caller: &Self::Caller) -> Result<KnowledgeGrant, KnowledgeDenied>;

    /// Return current projects keyed by canonical ID. None means no workspace membership.
    fn project_memberships(
        &self,
        caller: &Self::Caller,
        workspace: &str,
    ) -> Result<Option<BTreeMap<String, ProjectMembership>>, KnowledgeDenied>;
}

#[derive(Default)]
pub struct KnowledgeScopeRequest<'a> {
    pub workspace: Option<&'a str>,
    pub projects: Option<&'a [&'a str]>,
    /// The revision carried by a previous scope or a continuation cursor.
    pub grant_revision: Option<&'a str>,
}

#[derive(Eq, PartialEq)]
pub struct EffectiveKnowledgeScope {
    workspace: String,
    revision: String,
    workspace_wide: bool,
    projects: BTreeSet<String>,
}

impl std::fmt::Debug for EffectiveKnowledgeScope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("EffectiveKnowledgeScope { .. }")
    }
}

impl EffectiveKnowledgeScope {
    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn projects(&self) -> &BTreeSet<String> {
        &self.projects
    }

    /// Workspace-wide scope may also read records without an assigned project.
    pub fn workspace_wide(&self) -> bool {
        self.workspace_wide
    }

    pub fn allows(&self, workspace: &str, project: Option<&str>) -> bool {
        workspace == self.workspace
            && project.map_or(self.workspace_wide, |id| self.projects.contains(id))
    }
}

/// Re-resolve for each read, including continuations carrying a previous revision.
pub fn resolve_knowledge_scope<R: KnowledgeScopeResolver>(
    resolver: &R,
    caller: &R::Caller,
    request: KnowledgeScopeRequest<'_>,
) -> Result<EffectiveKnowledgeScope, KnowledgeDenied> {
    let grant = resolver.current_grant(caller)?;
    let workspaces = grant.workspaces.ok_or(KnowledgeDenied)?;
    let malformed_workspace = workspaces.iter().any(|(id, consent)| {
        !valid_id(id)
            || matches!(consent, ProjectConsent::Only(ids) if ids.iter().any(|id| !valid_id(id)))
    });
    if !valid_id(&grant.revision)
        || malformed_workspace
        || request
            .grant_revision
            .is_some_and(|revision| revision != grant.revision)
    {
        return Err(KnowledgeDenied);
    }

    let (workspace, consent) = match request.workspace {
        Some(id) => workspaces.get_key_value(id),
        None if workspaces.len() == 1 => workspaces.first_key_value(),
        None => None,
    }
    .ok_or(KnowledgeDenied)?;
    let memberships = resolver
        .project_memberships(caller, workspace)?
        .ok_or(KnowledgeDenied)?;
    let mut projects: BTreeSet<_> = memberships
        .iter()
        .filter(|(id, membership)| match consent {
            ProjectConsent::WorkspaceWide => !membership.confidential,
            ProjectConsent::Only(ids) => {
                ids.contains(*id) && (!membership.confidential || request.projects.is_some())
            }
        })
        .map(|(id, _)| id.clone())
        .collect();

    if let Some(names) = request.projects {
        let mut narrowed = BTreeSet::new();
        for name in names {
            let mut matches = memberships.iter().filter(|(id, membership)| {
                projects.contains(*id)
                    && (id.as_str() == *name
                        || membership.aliases.iter().any(|alias| alias == *name))
            });
            let (id, _) = matches.next().ok_or(KnowledgeDenied)?;
            if matches.next().is_some() {
                return Err(KnowledgeDenied);
            }
            narrowed.insert(id.clone());
        }
        projects = narrowed;
    }

    let workspace_wide =
        matches!(consent, ProjectConsent::WorkspaceWide) && request.projects.is_none();
    if projects.is_empty() && !workspace_wide {
        return Err(KnowledgeDenied);
    }
    Ok(EffectiveKnowledgeScope {
        workspace: workspace.clone(),
        revision: grant.revision,
        workspace_wide,
        projects,
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

#[cfg(test)]
mod tests;
