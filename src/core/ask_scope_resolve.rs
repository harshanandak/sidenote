//! Fail-closed Ask scope and memory resolution across workspaces, projects, teams, orgs, and people.
use super::{AskScope, ScopeError};
use crate::core::{
    Meeting, Pipeline, Projects, TaskItem, UNSORTED,
    areas::{self, Assignment, Status},
    dominant_project,
    graph::{GraphSnapshot, ParticipantState, meeting_identity},
    memory::{MemoryRecord, MemorySource, RecordStatus},
    orgs::OrgsSnapshot,
    project_meta::ProjectMeta,
    recording_guard,
};
use chrono::NaiveDate;
use meetings_domain::{
    entity::{Register, Workspace},
    ids::Id,
};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeRequest {
    pub workspace_id: Id<Workspace>,
    pub thread_id: String,
    pub scope: AskScope,
}

pub struct ScopeInputs<'a> {
    pub active_workspace_id: Id<Workspace>,
    pub meetings: &'a [Meeting],
    pub suppressed_meeting_ids: &'a BTreeSet<String>,
    pub tasks: &'a [TaskItem],
    pub pipeline: &'a Pipeline,
    pub projects: &'a Projects,
    pub graph: Option<&'a GraphSnapshot>,
    pub orgs: Option<&'a OrgsSnapshot>,
    pub memory: &'a [MemoryRecord],
    pub today: NaiveDate,
}

/// Authorized meetings, entity instructions, and memory records resolved for one Ask request.
#[derive(Clone)]
pub struct AuthorizedScope<'a> {
    pub header: Option<String>,
    pub instructions: Option<String>,
    pub meetings: Vec<&'a Meeting>,
    pub visible_tasks: Vec<&'a TaskItem>,
    pub memory: Vec<&'a MemoryRecord>,
    pub all_meetings: bool,
}

fn check_ws<T>(reg: Option<&Register<T>>, ws: Id<Workspace>) -> Result<&Register<T>, ScopeError> {
    let reg = reg.ok_or(ScopeError::Unresolved)?;
    (reg.workspace_id == ws)
        .then_some(reg)
        .ok_or(ScopeError::WrongWorkspace)
}
fn non_empty(id: &str) -> Result<&str, ScopeError> {
    (!id.trim().is_empty())
        .then_some(id)
        .ok_or(ScopeError::Unresolved)
}
fn trim_opt(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// Resolves an Ask scope fail-closed. Empty, deleted, unresolved, or foreign-workspace scopes error.
pub fn resolve_scope<'a>(
    req: &ScopeRequest,
    inputs: &ScopeInputs<'a>,
) -> Result<AuthorizedScope<'a>, ScopeError> {
    if req.workspace_id != inputs.active_workspace_id {
        return Err(ScopeError::WrongWorkspace);
    }
    if req.thread_id.trim().is_empty() {
        return Err(ScopeError::InvalidTarget);
    }
    let sup = inputs.suppressed_meeting_ids;
    let visible: Vec<_> = inputs
        .meetings
        .iter()
        .filter(|m| !sup.contains(&m.id))
        .collect();
    let tasks: Vec<_> = inputs
        .tasks
        .iter()
        .filter(|t| !sup.contains(&t.meeting_id))
        .collect();
    let memory: Vec<_> = inputs
        .memory
        .iter()
        .filter(|r| {
            r.status == RecordStatus::Active
                && !r.sources.iter().any(|s| {
                    matches!(s, MemorySource::Meeting { reference }
                        if recording_guard::source_suppressed(reference, sup)
                            || extract_meeting_ref(reference).is_some_and(|id| sup.contains(id)))
                })
        })
        .collect();
    let ws = req.workspace_id;
    let finish = |header: String,
                  instructions: Option<String>,
                  meetings: Vec<&'a Meeting>,
                  tasks: Vec<&'a TaskItem>| {
        if meetings.is_empty() {
            return Err(ScopeError::EmptyMeetings);
        }
        let mem = filter_memory(&memory, &meetings);
        Ok(AuthorizedScope {
            header: Some(header),
            instructions,
            meetings,
            visible_tasks: tasks,
            memory: mem,
            all_meetings: false,
        })
    };
    let by_graph = |pred: &dyn Fn(&str) -> bool| -> Vec<&'a Meeting> {
        visible
            .iter()
            .copied()
            .filter(|m| meeting_identity(m).is_ok_and(|u| pred(&u.to_string())))
            .collect()
    };
    match &req.scope {
        AskScope::None => Err(ScopeError::EmptyScope),
        AskScope::AllMeetings => {
            if visible.is_empty() {
                return Err(ScopeError::EmptyMeetings);
            }
            Ok(AuthorizedScope {
                header: None,
                instructions: None,
                meetings: visible,
                visible_tasks: tasks,
                memory,
                all_meetings: true,
            })
        }
        AskScope::Meeting(id) => {
            let target = non_empty(id)?;
            let found: Vec<_> = visible
                .iter()
                .copied()
                .filter(|m| {
                    m.id == target || meeting_identity(m).is_ok_and(|u| u.to_string() == target)
                })
                .collect();
            if found.len() > 1 {
                return Err(ScopeError::InvalidTarget);
            }
            let m = found.first().ok_or(ScopeError::Unresolved)?;
            let hdr = format!(
                "Scope: meeting {} ({}). Answer only from this meeting.",
                m.id, m.title
            );
            finish(hdr, None, found, tasks)
        }
        AskScope::Project(id) => {
            resolve_project(non_empty(id)?, ws, inputs, &visible, tasks, &memory)
        }
        AskScope::Team(id) => {
            let tid = non_empty(id)?;
            let graph = inputs.graph.ok_or(ScopeError::Unresolved)?;
            let team = check_ws(graph.teams.get(tid), ws)?;
            if team.data.archived {
                return Err(ScopeError::Deleted);
            }
            let inst = graph
                .team_instructions
                .get(tid)
                .filter(|r| r.workspace_id == ws)
                .and_then(|r| trim_opt(&r.data.instructions));
            let found = by_graph(&|u| {
                graph
                    .links
                    .teams
                    .get(&format!("{u}:{tid}"))
                    .is_some_and(|l| l.workspace_id == ws && l.data.active)
            });
            let hdr = format!(
                "Scope: team {}. Answer only from its authorized meetings.",
                team.data.name
            );
            finish(hdr, inst, found, tasks)
        }
        AskScope::Organization(id) => {
            let oid = non_empty(id)?;
            let orgs = inputs.orgs.ok_or(ScopeError::Unresolved)?;
            let graph = inputs.graph.ok_or(ScopeError::Unresolved)?;
            let (canon, cycle) = orgs.resolve_org_id(oid);
            if cycle {
                return Err(ScopeError::Unresolved);
            }
            let org = check_ws(orgs.orgs.get(&canon), ws)?;
            if org.data.archived {
                return Err(ScopeError::Deleted);
            }
            let found = by_graph(&|u| {
                let p = format!("{u}:");
                graph.links.orgs.iter().any(|(k, l)| {
                    k.strip_prefix(&p).is_some_and(|o| {
                        l.workspace_id == ws
                            && l.data.active
                            && orgs.resolve_org_id(o) == (canon.clone(), false)
                    })
                })
            });
            let hdr = format!(
                "Scope: organization {}. Answer only from its authorized meetings.",
                org.data.name
            );
            finish(hdr, trim_opt(&org.data.instructions), found, tasks)
        }
        AskScope::Person(id) => {
            let pid = non_empty(id)?;
            let graph = inputs.graph.ok_or(ScopeError::Unresolved)?;
            let (canon, cycle) = graph.resolve_person_id(pid);
            if cycle {
                return Err(ScopeError::Unresolved);
            }
            let person = check_ws(graph.people.get(&canon), ws)?;
            if person.data.hidden {
                return Err(ScopeError::Deleted);
            }
            let name = graph
                .person_names
                .get(&canon)
                .filter(|r| r.workspace_id == ws)
                .map(|r| r.data.display_name.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&canon);
            let sources = graph.merged_sources(&canon);
            let found = by_graph(&|u| {
                sources.iter().any(|p| {
                    graph
                        .links
                        .people
                        .get(&format!("{u}:{p}"))
                        .is_some_and(|l| {
                            l.workspace_id == ws && l.data.state == ParticipantState::Confirmed
                        })
                })
            });
            let hdr = format!(
                "Scope: person {name}. Answer only from authorized meetings with this person."
            );
            finish(hdr, None, found, tasks)
        }
    }
}

fn check_project_meta_ws(
    projects: &Projects,
    project_id: &str,
    meta: Option<&ProjectMeta>,
    ws: Id<Workspace>,
) -> Result<(), ScopeError> {
    let facets = [
        (
            "project_core:",
            meta.and_then(|m| m.core.as_ref().map(|r| r.workspace_id)),
        ),
        (
            "project_instructions:",
            meta.and_then(|m| m.instructions.as_ref().map(|r| r.workspace_id)),
        ),
        (
            "project_pin:",
            meta.and_then(|m| m.pin.as_ref().map(|r| r.workspace_id)),
        ),
    ];
    for (prefix, decoded_ws) in facets {
        if decoded_ws.is_some_and(|w| w != ws) {
            return Err(ScopeError::WrongWorkspace);
        }
        if let Some(raw) = projects.other.get(&format!("{prefix}{project_id}")) {
            if raw
                .get("workspace_id")
                .and_then(|v| serde_json::from_value::<Id<Workspace>>(v.clone()).ok())
                .is_some_and(|w| w != ws)
            {
                return Err(ScopeError::WrongWorkspace);
            }
            if decoded_ws.is_none() {
                return Err(ScopeError::StoreUnavailable);
            }
        }
    }
    Ok(())
}

/// A stored `workspace_id` must decode as a UUID and match, so a malformed one never skips the check.
fn check_stored_workspace(raw: Option<&Value>, ws: Id<Workspace>) -> Result<(), ScopeError> {
    match raw.map(|v| serde_json::from_value::<Id<Workspace>>(v.clone())) {
        None => Ok(()),
        Some(Ok(w)) if w == ws => Ok(()),
        Some(Ok(_)) => Err(ScopeError::WrongWorkspace),
        Some(Err(_)) => Err(ScopeError::StoreUnavailable),
    }
}

fn check_raw_project(
    projects: &Projects,
    project_id: &str,
    ws: Id<Workspace>,
) -> Result<(), ScopeError> {
    if let Some(raw) = projects.other.get(&format!("area-project:{project_id}")) {
        check_stored_workspace(raw.get("workspace_id"), ws)?;
        if raw
            .get("schema_version")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > 1)
            || !areas::valid_item("area-project:", project_id, raw)
            || serde_json::from_value::<areas::Project>(raw.clone()).is_err()
        {
            return Err(ScopeError::StoreUnavailable);
        }
    }
    Ok(())
}

fn has_unreadable_alias(projects: &Projects, catalog: &areas::Catalog, name: &str) -> bool {
    let norm = crate::core::project_merge::normalized_name(name);
    projects.other.iter().any(|(k, raw)| {
        k.strip_prefix("area-alias:").is_some_and(|alias| {
            crate::core::project_merge::normalized_name(alias) == norm
                && (!catalog.legacy_aliases.contains_key(alias)
                    || raw
                        .get("schema_version")
                        .and_then(Value::as_u64)
                        .is_some_and(|v| v > 1))
        })
    })
}

/// Maps an old project id with no `area-project:` redirect to its merge survivor through the
/// retained identity (or derived id) of an active merge source. Merge cycles stay unresolved.
fn legacy_merged_project<'c>(
    projects: &Projects,
    catalog: &'c areas::Catalog,
    id: &str,
) -> Option<&'c areas::Project> {
    let source_id = |name: &str| {
        projects
            .other
            .get(&format!("area-identity:{name}"))
            .and_then(Value::as_str)
            .map_or_else(|| areas::project_id(name), str::to_owned)
    };
    projects
        .merges
        .iter()
        .filter(|(name, m)| m.active && source_id(name) == id)
        .find_map(|(name, _)| {
            let mut cur = name.as_str();
            let mut seen = BTreeSet::new();
            while let Some(m) = projects.merges.get(cur).filter(|m| m.active) {
                if !seen.insert(cur) {
                    return None;
                }
                cur = m.into.as_str();
            }
            catalog.project(projects, name)
        })
}

fn resolve_project<'a>(
    project_id: &str,
    ws: Id<Workspace>,
    inputs: &ScopeInputs<'a>,
    visible: &[&'a Meeting],
    tasks: Vec<&'a TaskItem>,
    memory: &[&'a MemoryRecord],
) -> Result<AuthorizedScope<'a>, ScopeError> {
    let catalog = inputs
        .projects
        .area_catalog()
        .map_err(|_| ScopeError::StoreUnavailable)?;
    let mut cur = project_id;
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(cur) {
            return Err(ScopeError::Unresolved);
        }
        let Some(next) = catalog.redirects.get(cur) else {
            break;
        };
        cur = next.as_str();
    }
    for id in &seen {
        check_raw_project(inputs.projects, id, ws)?;
    }
    let project = match catalog.projects.get(cur) {
        Some(project) => project,
        None => {
            legacy_merged_project(inputs.projects, &catalog, cur).ok_or(ScopeError::Unresolved)?
        }
    };
    check_raw_project(inputs.projects, &project.id, ws)?;
    if has_unreadable_alias(inputs.projects, &catalog, &project.name) {
        return Err(ScopeError::StoreUnavailable);
    }
    if project.status != Status::Active || project.converted_to.is_some() {
        return Err(ScopeError::Deleted);
    }
    check_stored_workspace(project.extra.get("workspace_id"), ws)?;
    for id in seen
        .iter()
        .copied()
        .chain(std::iter::once(project.id.as_str()))
    {
        check_project_meta_ws(inputs.projects, id, catalog.project_meta.get(id), ws)?;
    }
    let inst = catalog
        .project_meta
        .get(&project.id)
        .and_then(|m| m.instructions.as_ref())
        .and_then(|r| trim_opt(&r.data.instructions));
    let found: Vec<_> = visible
        .iter()
        .copied()
        .filter(|m| {
            meeting_project_id(m, &tasks, inputs.pipeline, inputs.projects, &catalog).as_deref()
                == Some(project.id.as_str())
        })
        .collect();
    if found.is_empty() {
        return Err(ScopeError::EmptyMeetings);
    }
    let allowed = authorized_refs(&found);
    let mem = memory
        .iter()
        .copied()
        .filter(|r| {
            memory_project_id(r, inputs.projects, &catalog).as_deref() == Some(project.id.as_str())
                && sources_allowed(r, &allowed)
        })
        .collect();
    Ok(AuthorizedScope {
        header: Some(format!(
            "Scope: project {}. Answer only from its authorized meetings.",
            project.name
        )),
        instructions: inst,
        meetings: found,
        visible_tasks: tasks,
        memory: mem,
        all_meetings: false,
    })
}

/// Fails closed when the project name that attributes an item matches an unreadable area alias,
/// unless a link that still matches the item's baseline overrides the name.
fn alias_blocks_attribution(
    projects: &Projects,
    catalog: &areas::Catalog,
    key: &str,
    baseline: &Value,
    name: Option<&str>,
) -> bool {
    name.is_some_and(|n| {
        !catalog
            .links
            .get(key)
            .is_some_and(|l| &l.baseline == baseline)
            && has_unreadable_alias(projects, catalog, n)
    })
}

fn unreadable_area_link(projects: &Projects, catalog: &areas::Catalog, key: &str) -> bool {
    projects
        .other
        .get(&format!("area-link:{key}"))
        .is_some_and(|raw| {
            !catalog.links.contains_key(key)
                || raw
                    .get("schema_version")
                    .and_then(Value::as_u64)
                    .is_some_and(|v| v > 1)
        })
}

fn meeting_project_id(
    m: &Meeting,
    tasks: &[&TaskItem],
    pipeline: &Pipeline,
    projects: &Projects,
    catalog: &areas::Catalog,
) -> Option<String> {
    let key = areas::meeting_key(&m.id);
    if unreadable_area_link(projects, catalog, &key) {
        return None;
    }
    let items: Vec<_> = tasks
        .iter()
        .copied()
        .filter(|t| !t.manual && t.meeting_id == m.id)
        .collect();
    let raw = projects
        .meeting_projects
        .get(&m.id)
        .cloned()
        .or_else(|| dominant_project(items.iter().copied()))
        .or_else(|| pipeline.get(&m.id).and_then(|f| f.meeting_project.clone()));
    let baseline = areas::meeting_baseline(projects, pipeline, &m.id);
    let retained = projects
        .other
        .get(&format!("assignment:{key}"))
        .and_then(|v| v.get("project"))
        .and_then(Value::as_str)
        .map(Assignment::Project);
    let attributed_name = match &retained {
        Some(Assignment::Project(name)) => Some(*name),
        _ => raw.as_deref().or(Some(UNSORTED)),
    };
    if alias_blocks_attribution(projects, catalog, &key, &baseline, attributed_name) {
        return None;
    }
    match catalog.resolve_target(
        projects,
        &key,
        &baseline,
        retained,
        raw.as_deref().unwrap_or(UNSORTED),
    ) {
        Some(target) => target.project_id,
        None => raw
            .as_deref()
            .and_then(|n| catalog.project(projects, n))
            .map(|p| p.id.clone()),
    }
}

fn memory_project_id(
    r: &MemoryRecord,
    projects: &Projects,
    catalog: &areas::Catalog,
) -> Option<String> {
    let key = serde_json::json!(["memory", r.id]).to_string();
    if unreadable_area_link(projects, catalog, &key) {
        return None;
    }
    let baseline = areas::assignment_baseline(serde_json::json!(r.project), r.assignment.as_ref());
    let attributed_name = r
        .assignment
        .is_none()
        .then(|| r.project.as_deref().unwrap_or(UNSORTED));
    if alias_blocks_attribution(projects, catalog, &key, &baseline, attributed_name) {
        return None;
    }
    match catalog.resolve_target(
        projects,
        &key,
        &baseline,
        r.assignment.as_ref().map(Assignment::Target),
        r.project.as_deref().unwrap_or(UNSORTED),
    ) {
        Some(target) => target.project_id,
        None => r
            .project
            .as_deref()
            .and_then(|n| catalog.project(projects, n))
            .filter(|p| p.converted_to.is_none())
            .map(|p| p.id.clone()),
    }
}

fn extract_meeting_ref(reference: &str) -> Option<&str> {
    let t = reference.trim();
    if let Some(inner) = t.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
        let (id, ts) = inner
            .split_once('@')
            .map_or((inner, None), |(i, ts)| (i, Some(ts)));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let ok_id = id
            .split_once('-')
            .is_some_and(|(a, b)| digits(a) && digits(b));
        let ok_ts = ts.is_none_or(|t| {
            t.split_once(':').is_some_and(|(m, s)| {
                digits(m) && s.len() == 2 && digits(s) && s.parse::<u8>().is_ok_and(|n| n < 60)
            })
        });
        return (ok_id && ok_ts).then_some(id);
    }
    (!t.is_empty()
        && !t.contains(['[', ']', '@'])
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then_some(t)
}

fn authorized_refs(meetings: &[&Meeting]) -> BTreeSet<String> {
    meetings
        .iter()
        .flat_map(|m| {
            std::iter::once(m.id.clone()).chain(meeting_identity(m).ok().map(|u| u.to_string()))
        })
        .collect()
}

fn sources_allowed(r: &MemoryRecord, allowed: &BTreeSet<String>) -> bool {
    r.sources.iter().all(|s| match s {
        MemorySource::Meeting { reference } => {
            extract_meeting_ref(reference).is_some_and(|id| allowed.contains(id))
        }
        // A meeting or project grant cannot authorize a separate capture.
        MemorySource::Kb { .. } => !s.is_annotation(),
    })
}

fn filter_memory<'a>(memory: &[&'a MemoryRecord], meetings: &[&Meeting]) -> Vec<&'a MemoryRecord> {
    let allowed = authorized_refs(meetings);
    let cites = |r: &MemoryRecord| {
        r.sources.iter().any(|s| {
            matches!(s, MemorySource::Meeting { reference }
                if extract_meeting_ref(reference).is_some_and(|id| allowed.contains(id)))
        })
    };
    memory
        .iter()
        .copied()
        .filter(|r| cites(r) && sources_allowed(r, &allowed))
        .collect()
}
