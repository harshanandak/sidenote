//! Transport-independent local agent operations. No runners, Hex control, or UI calls.
use super::knowledge_index::{
    Kind, KnowledgeIndex, Row, Source,
    catalog::{Built, Roots, View, recorder, with_fresh},
};
use super::{memory::*, *};
use chrono::{DateTime, FixedOffset, NaiveDate};
pub use meetings_tools::INSTRUCTIONS;
use meetings_tools::{
    Access, BackendResponse, ToolBackend, ToolError, ToolRequest, ToolResult, ToolScope, text_page,
};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

fn read<T>(result: std::io::Result<T>) -> Result<T, String> {
    result.map_err(|_| "Could not read merged app state. Check folder permissions and incomplete or corrupt local journals, then retry. No inputs were replaced.".into())
}

struct Catalog {
    meetings: Vec<Meeting>,
    meeting_index: HashMap<String, usize>,
    tasks: Vec<TaskItem>,
    all_tasks: Vec<TaskItem>,
    tasks_by_meeting: HashMap<String, Vec<usize>>,
    pipeline: Pipeline,
    projects: Projects,
    warnings: Vec<String>,
    ticks: HashMap<String, Change>,
    overrides_changed: StoreChange,
    local_device: String,
}
thread_local! { static CATALOG_LOADS: Cell<u64> = const { Cell::new(0) }; }
thread_local! { static GET_MEETING_LOADS: Cell<u64> = const { Cell::new(0) }; }
/// Total number of full catalogs loaded on this thread.
pub fn catalog_loads() -> u64 {
    CATALOG_LOADS.get()
}

/// Total number of meetings get_meeting has loaded directly on this thread.
pub fn get_meeting_loads() -> u64 {
    GET_MEETING_LOADS.get()
}

impl Catalog {
    fn load() -> Result<Self, String> {
        CATALOG_LOADS.set(catalog_loads() + 1);
        let (meetings, warnings) = scan();
        Self::from_meetings(meetings, warnings)
    }
    fn from_meetings(meetings: Vec<Meeting>, mut warnings: Vec<String>) -> Result<Self, String> {
        let store = TaskStore::default();
        let projects = read(store.load_projects())?;
        let mut ticks = HashMap::new();
        let overrides_changed = store_changed("task-overrides.json")?
            .max(store_changed("projects.json")?)
            .max(store_changed("teams.json")?);
        let overrides = read(store.load_overrides())?;
        let settings = read(store.load_settings())?;
        let pipeline = super::tasks::load_pipeline_reporting(&meetings, &mut warnings);
        let mut checked = HashMap::new();
        for meeting in meetings.iter().filter(|m| !m.summary.todo.is_empty()) {
            ticks.insert(
                meeting.id.clone(),
                read(StateStore::default().last_tick_change(&meeting.id))?,
            );
            checked.insert(
                meeting.id.clone(),
                read(StateStore::default().load(&meeting.id))?.checked,
            );
        }
        let mut all_tasks = build_tasks(&meetings, &pipeline, &projects, &overrides, &checked);
        read(store.load_teams())?.apply(&mut all_tasks);
        let tasks = without_cleared(all_tasks.clone(), settings.cutoff());
        let mut meeting_index = HashMap::with_capacity(meetings.len());
        for (idx, m) in meetings.iter().enumerate() {
            meeting_index.entry(m.id.clone()).or_insert(idx);
        }
        let mut tasks_by_meeting: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, t) in all_tasks.iter().enumerate() {
            tasks_by_meeting
                .entry(t.meeting_id.clone())
                .or_default()
                .push(idx);
        }
        Ok(Self {
            meetings,
            meeting_index,
            tasks,
            all_tasks,
            tasks_by_meeting,
            pipeline,
            projects,
            warnings,
            ticks,
            overrides_changed,
            local_device: read(super::device::DeviceSettings::read_in(&state_dir()))?.name,
        })
    }
    fn meeting_by_id(&self, id: &str) -> Option<&Meeting> {
        self.meeting_index
            .get(id)
            .and_then(|&idx| self.meetings.get(idx))
            .filter(|m| m.id == id)
            .or_else(|| self.meetings.iter().find(|m| m.id == id))
    }
    fn device<'a>(&'a self, meeting: &'a Meeting) -> &'a str {
        meeting.device.as_deref().unwrap_or(&self.local_device)
    }
    fn project(&self, meeting: &Meeting) -> Option<String> {
        if let Some(name) = self.projects.meeting_projects.get(&meeting.id) {
            return (name != super::UNSORTED).then(|| self.projects.resolve(name));
        }
        let meeting_tasks = self
            .tasks_by_meeting
            .get(&meeting.id)
            .into_iter()
            .flat_map(|idxs| idxs.iter().map(|&idx| &self.all_tasks[idx]));
        dominant_project(meeting_tasks).or_else(|| {
            self.pipeline
                .get(&meeting.id)
                .and_then(|p| p.meeting_project.as_deref())
                .map(|p| self.projects.resolve(p))
                .filter(|p| {
                    self.projects
                        .projects
                        .iter()
                        .any(|known| super::is_project(&self.projects.resolve(known), p))
                })
        })
    }
    fn metadata(&self, m: &Meeting) -> Value {
        json!({"id": m.id, "title": m.title, "date": m.started.map(|d| d.to_rfc3339()),
            "device": self.device(m), "peer": m.device.is_some(), "project": self.project(m),
            "minutes": m.minutes, "uri": format!("meeting://{}", m.id)})
    }
    fn task(&self, t: &TaskItem) -> Value {
        let meeting = self.meeting_by_id(&t.meeting_id);
        let occurrence = meeting.map_or(0, |m| {
            m.summary
                .todo
                .iter()
                .take(t.index)
                .filter(|todo| todo.text() == t.task)
                .count()
        });
        json!({"id": if t.manual { t.meeting_id.clone() } else { format!("{}/{}/{}", t.meeting_id, blake3::hash(t.task.as_bytes()).to_hex(), occurrence) },
            "meeting_id": t.meeting_id, "meeting_title": t.meeting_title,
            "date": meeting.and_then(|m| m.started).map(|d| d.to_rfc3339()),
            "device": meeting.map(|m| self.device(m)), "peer": meeting.is_some_and(|m| m.device.is_some()),
            "task": t.task, "stable_id": t.stable_id, "title": t.title, "description": t.description,
            "subtasks": t.subtasks, "waiting_on": t.waiting_on, "waiting_label": t.waiting_label,
            "team": t.team, "owner": t.owner, "due": t.due, "mine": t.mine,
            "project": t.project, "status": task_status(t), "status_label": t.status_label(), "at": t.stamp, "manual": t.manual})
    }
}

/// Serves a read from the knowledge index, rebuilding it from a full catalog load only when the
/// canonical folders changed since the last sync.
fn indexed<T>(read: impl FnMut(View<'_>) -> Result<T, String>) -> Result<T, String> {
    with_fresh(&Roots::current(), || Catalog::load()?.sources(), read)
}

fn task_text(t: &TaskItem) -> String {
    std::iter::once(t.title.as_str())
        .chain([
            t.task.as_str(),
            t.description.as_str(),
            t.project.as_str(),
            t.team.as_str(),
        ])
        .chain(t.owner.as_deref())
        .chain(t.waiting_label.as_deref())
        .chain(t.subtasks.iter().map(|s| s.title.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

struct IndexRow<'a> {
    kind: Kind,
    key: String,
    recorder: String,
    parent: &'a str,
    position: usize,
    started: Option<i64>,
    title: &'a str,
    payload: Value,
    fields: Vec<(&'static str, String)>,
}
impl IndexRow<'_> {
    fn source(self) -> Source {
        let mut s = Source {
            kind: self.kind,
            key: self.key,
            recorder: self.recorder,
            revision: String::new(),
            parent: self.parent.into(),
            position: self.position as i64,
            started: self.started,
            title: self.title.into(),
            payload: self.payload.to_string(),
            fields: self
                .fields
                .into_iter()
                .map(|(n, b)| (n.into(), b))
                .collect(),
        };
        s.revision = s.content_revision();
        s
    }
}

impl Catalog {
    /// Index rows for meetings, current tasks, participants, companies and projects.
    ///
    /// Two tasks can share an id; both are kept rather than letting one replace the other.
    fn sources(self) -> Result<Built, String> {
        let mut warnings = self.warnings.clone();
        let mut sources = Vec::new();
        let mut recorders = HashMap::new();
        let mut people: Vec<(String, String, Vec<String>)> = Vec::new();
        let mut people_pos: HashMap<String, usize> = HashMap::new();
        for (position, m) in self.meetings.iter().enumerate() {
            let notes = if m.notes.is_empty() {
                super::live::read_notes_for_adoption(&m.folder).unwrap_or_else(|_| {
                    warnings.push(format!("Could not read notes for meeting {}", m.id));
                    String::new()
                })
            } else {
                m.notes.clone()
            };
            let recorder = recorder(m.device.as_deref(), m.source_device_id.as_deref());
            recorders
                .entry(m.id.clone())
                .or_insert_with(|| recorder.clone());
            let mut summary = serde_json::to_value(&m.summary)
                .map_err(|_| "Could not serialize meeting summary")?;
            summary["todo_label"] =
                json!("Original AI list. Read the tasks part for current tasks, edits and status.");
            let payload = with_summary_freshness(
                json!({
                    "metadata": self.metadata(m), "changed": meeting_changed_reporting(m, &mut warnings),
                    "summary": summary, "summary_version": m.summary_version(),
                    "participants": m.summary.people,
                    "decisions": m.points().filter(|p| p.kind == "decided")
                        .map(|p| json!({"text":p.text,"who":p.who,"at":p.at})).collect::<Vec<_>>(),
                }),
                m.summary_out_of_date(),
            );
            for name in &m.summary.people {
                let key = super::people::key(name);
                if key.is_empty() {
                    continue;
                }
                if let Some(&idx) = people_pos.get(&key) {
                    people[idx].2.push(m.id.clone());
                } else {
                    people_pos.insert(key.clone(), people.len());
                    people.push((key, name.clone(), vec![m.id.clone()]));
                }
            }
            let speakers = m
                .lines
                .iter()
                .map(|line| line.who.as_str())
                .filter(|who| !who.is_empty())
                .collect::<BTreeSet<_>>()
                .into_iter();
            sources.push(
                IndexRow {
                    kind: Kind::Meeting,
                    key: m.id.clone(),
                    recorder,
                    parent: "",
                    position,
                    started: m.started.map(|d| d.timestamp()),
                    title: &m.title,
                    payload,
                    fields: std::iter::once(("title", m.title.clone()))
                        .chain(m.summary.texts().map(|text| ("summary", text.to_owned())))
                        .chain([("notes", notes), ("transcript", m.transcript_raw.clone())])
                        .chain(speakers.map(|who| ("transcript", who.to_owned())))
                        .collect(),
                }
                .source(),
            );
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (position, t) in self.tasks.iter().enumerate() {
            let payload = self.task(t);
            let id = payload["id"].as_str().unwrap_or_default().to_owned();
            let mut key = id.clone();
            while let Some(n) = seen.get_mut(&id) {
                key = format!("{id}#{n}");
                *n += 1;
                if !seen.contains_key(&key) {
                    break;
                }
            }
            seen.insert(key.clone(), 1);
            sources.push(
                IndexRow {
                    kind: Kind::Task,
                    key,
                    recorder: recorders
                        .get(&t.meeting_id)
                        .cloned()
                        .unwrap_or_else(|| "local".into()),
                    parent: &t.meeting_id,
                    position,
                    started: None,
                    title: &t.title,
                    payload,
                    fields: vec![("task", task_text(t))],
                }
                .source(),
            );
        }
        for (position, (key, name, ids)) in people.iter().enumerate() {
            sources.push(
                IndexRow {
                    kind: Kind::Person,
                    key: key.clone(),
                    recorder: "local".into(),
                    parent: "",
                    position,
                    started: None,
                    title: name,
                    payload: json!({"name": name, "meetings": ids}),
                    fields: vec![("name", name.clone())],
                }
                .source(),
            );
        }
        match super::companies::Companies::load(&state_dir()) {
            Ok(companies) => {
                for (position, c) in companies.catalog.records.values().enumerate() {
                    let text = std::iter::once(c.name.as_str())
                        .chain(c.domain.as_deref())
                        .chain(c.aliases.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join("\n");
                    sources.push(
                        IndexRow {
                            kind: Kind::Organization,
                            key: c.id.clone(),
                            recorder: "local".into(),
                            parent: "",
                            position,
                            started: None,
                            title: &c.name,
                            payload: json!(c),
                            fields: vec![
                                ("name", text),
                                ("notes", c.notes.clone().unwrap_or_default()),
                            ],
                        }
                        .source(),
                    );
                }
            }
            Err(_) => warnings.push("Could not read companies for the knowledge index".into()),
        }
        let mut names: Vec<String> = self
            .projects
            .projects
            .iter()
            .map(|p| self.projects.resolve(p))
            .collect();
        names.sort();
        names.dedup();
        for (position, name) in names.iter().enumerate() {
            let aliases: Vec<&String> = self
                .projects
                .aliases
                .keys()
                .filter(|from| self.projects.resolve(from) == *name)
                .collect();
            let text = std::iter::once(name.as_str())
                .chain(aliases.iter().map(|a| a.as_str()))
                .collect::<Vec<_>>()
                .join("\n");
            sources.push(
                IndexRow {
                    kind: Kind::Project,
                    key: name.clone(),
                    recorder: "local".into(),
                    parent: "",
                    position,
                    started: None,
                    title: name,
                    payload: json!({"name": name, "aliases": aliases}),
                    fields: vec![("name", text)],
                }
                .source(),
            );
        }
        let projects =
            serde_json::to_string(&self.projects).map_err(|_| "Could not serialize projects")?;
        let mut search_project_names = project_names(&self.projects, &self.all_tasks);
        search_project_names.extend(self.meetings.iter().filter_map(|m| self.project(m)));
        search_project_names.sort();
        search_project_names.dedup();
        let project_names = serde_json::to_string(&search_project_names)
            .map_err(|_| "Could not serialize projects")?;
        let ticks: BTreeMap<_, _> = self.ticks.iter().collect();
        let meeting_ticks =
            serde_json::to_string(&ticks).map_err(|_| "Could not serialize task ticks")?;
        Ok(Built {
            sources,
            warnings,
            meta: vec![
                ("projects".into(), projects),
                ("project_names".into(), project_names),
                ("meeting_ticks".into(), meeting_ticks),
            ],
        })
    }
}

fn nonblank(query: Option<String>) -> Option<String> {
    query.filter(|q| !q.trim().is_empty())
}

fn task_status(t: &TaskItem) -> &'static str {
    if t.done {
        "done"
    } else {
        match t.status {
            TaskStatus::Todo => "todo",
            TaskStatus::Waiting => "waiting",
            TaskStatus::Review => "review",
        }
    }
}

fn status_matches(t: &TaskItem, status: &str) -> bool {
    status == "all" || (status == "open" && !t.done) || status == task_status(t)
}

enum Bound {
    Day(NaiveDate),
    Instant(DateTime<FixedOffset>),
}
fn date_bound(value: Option<&str>) -> Result<Option<Bound>, String> {
    value.map(|v| {
        NaiveDate::parse_from_str(v, "%Y-%m-%d").ok().filter(|d| d.to_string() == v).map(Bound::Day)
            .or_else(|| DateTime::parse_from_rfc3339(v).ok().map(Bound::Instant))
            .ok_or_else(|| "Dates must be YYYY-MM-DD or RFC 3339 with a time zone, such as 2026-11-07T09:00:00+05:30.".into())
    }).transpose()
}
fn in_range(
    started: Option<DateTime<FixedOffset>>,
    from: &Option<Bound>,
    to: &Option<Bound>,
) -> bool {
    let started = started.map(|d| d.with_timezone(&chrono::Local));
    let after = from.as_ref().is_none_or(|b| {
        started.is_some_and(|d| match b {
            Bound::Day(day) => d.date_naive() >= *day,
            Bound::Instant(at) => d >= *at,
        })
    });
    let before = to.as_ref().is_none_or(|b| {
        started.is_some_and(|d| match b {
            Bound::Day(day) => d.date_naive() <= *day,
            Bound::Instant(at) => d <= *at,
        })
    });
    after && before
}

fn require_tool_enabled(root: &std::path::Path, name: &str) -> Result<(), String> {
    if let Some(feature) = Feature::for_tool(name) {
        let config =
            Config::load_in(root).map_err(|e| format!("Could not read feature settings: {e}"))?;
        if name == "list_teams" && !config.features.people {
            return Err("People is off. Turn it on in Settings > Experimental features.".into());
        }
        if !config.features.enabled(feature) {
            let settings = match feature {
                Feature::Tasks => "Settings > General",
                Feature::DailyCheck => {
                    "Settings > Experimental features and Meetings > Daily check"
                }
                _ => "Settings > Experimental features",
            };
            return Err(format!(
                "{} is off. Turn it on in {settings}.",
                feature.name()
            ));
        }
    }
    Ok(())
}

/// Process-wide scope for the local stdio MCP server (`--mcp --scope <encoded>`).
static PROCESS_SCOPE: RwLock<Option<ToolScope>> = RwLock::new(None);

/// Installs the scope every unscoped local backend call in this process must use.
pub fn set_process_scope(scope: ToolScope) {
    *PROCESS_SCOPE.write().unwrap() = Some(scope);
}

pub(crate) fn process_access() -> Access {
    match PROCESS_SCOPE.read().unwrap().clone() {
        Some(scope) => Access::scoped(scope),
        None => Access::local_all(),
    }
}

/// Meetings and memory records a non-AllMeetings scope is allowed to see.
/// Resolution is fail closed: any scope error denies the whole call.
pub(crate) struct Authorized {
    meetings: BTreeSet<String>,
    people: BTreeSet<String>,
    organizations: BTreeSet<String>,
    memory: BTreeSet<String>,
}
impl Authorized {
    fn allows_company(
        &self,
        orgs: &orgs::OrgsSnapshot,
        companies: &companies::Companies,
        id: &str,
    ) -> bool {
        self.organizations.contains(id)
            || self.people.iter().any(|key| {
                companies
                    .catalog
                    .people
                    .get(key)
                    .and_then(|link| link.company_id.as_deref())
                    .is_some_and(|linked| orgs.resolve_org_id(linked) == (id.to_owned(), false))
            })
    }
    fn meeting(&self, id: &str) -> bool {
        self.meetings.contains(id)
    }

    fn allows_proposal_sources(&self, sources: &[MemorySource]) -> bool {
        let mut cited = false;
        for source in sources {
            if source.is_annotation() {
                return false;
            }
            if let MemorySource::Meeting { reference } = source {
                if !citation_allowed(reference, self) {
                    return false;
                }
                cited = true;
            }
        }
        cited
    }
}

fn ask_scope_of(scope: &ToolScope) -> Option<ask_scope::AskScope> {
    match scope {
        ToolScope::AllMeetings => None,
        ToolScope::Meeting(id) => Some(ask_scope::AskScope::Meeting(id.clone())),
        ToolScope::Project(id) => Some(ask_scope::AskScope::Project(id.clone())),
        ToolScope::Team(id) => Some(ask_scope::AskScope::Team(id.clone())),
        ToolScope::Organization(id) => Some(ask_scope::AskScope::Organization(id.clone())),
        ToolScope::Person(id) => Some(ask_scope::AskScope::Person(id.clone())),
        ToolScope::None => Some(ask_scope::AskScope::None),
    }
}

/// Resolves the access scope exactly once per backend call, before any row is built.
/// `None` means unrestricted device-wide access (local AllMeetings only).
fn authorize(access: &Access, catalog: &Catalog) -> Result<Option<Authorized>, String> {
    let Some(scope) = ask_scope_of(&access.scope) else {
        return Ok(None);
    };
    let memory = read(MemoryStore::default().list_records())?;
    let suppressed = read(meeting_delete::suppressed_ids(&state_dir()))?;
    let graph = read(graph::GraphSnapshot::load(&state_dir()))?;
    let orgs = read(orgs::OrgsSnapshot::load_lenient(&state_dir()))?;
    let request = ask_scope::ScopeRequest {
        workspace_id: access.workspace,
        thread_id: "mcp-tools".into(),
        scope,
    };
    let inputs = ask_scope::ScopeInputs {
        active_workspace_id: meetings_domain::PERSONAL_WORKSPACE_ID,
        meetings: &catalog.meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &catalog.all_tasks,
        pipeline: &catalog.pipeline,
        projects: &catalog.projects,
        graph: Some(&graph),
        orgs: Some(&orgs),
        memory: &memory,
        today: chrono::Local::now().date_naive(),
    };
    let authorized =
        ask_scope::resolve_scope(&request, &inputs).map_err(|error| error.to_string())?;
    let identities: BTreeSet<_> = authorized
        .meetings
        .iter()
        .filter_map(|m| graph::meeting_identity(m).ok())
        .map(|id| id.to_string())
        .collect();
    let mut organizations = BTreeSet::new();
    for (key, link) in &graph.links.orgs {
        if link.workspace_id == request.workspace_id
            && link.data.active
            && let Some((meeting, id)) = key.split_once(':')
            && identities.contains(meeting)
            && let (canonical, false) = orgs.resolve_org_id(id)
        {
            organizations.insert(canonical);
        }
    }
    if let ask_scope::AskScope::Organization(id) = &request.scope {
        organizations.insert(orgs.resolve_org_id(id).0);
    }
    Ok(Some(Authorized {
        meetings: authorized.meetings.iter().map(|m| m.id.clone()).collect(),
        people: authorized
            .meetings
            .iter()
            .flat_map(|m| &m.summary.people)
            .filter(|name| !name.trim().is_empty())
            .map(|name| people::key(name))
            .collect(),
        organizations,
        memory: authorized.memory.iter().map(|r| r.id.clone()).collect(),
    }))
}

/// `[[<id>@..]]`/`[[<id>]]` meeting citations inside free text, legacy id form.
fn citations(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        rest = &rest[start + 2..];
        let end = rest.find("]]").unwrap_or(rest.len());
        let inner = &rest[..end];
        let id = inner.split('@').next().unwrap_or("").trim();
        if !id.is_empty() {
            out.push(id.to_string());
        }
        rest = &rest[end..];
    }
    out
}

/// A value stays only when it cites at least one authorized meeting and no other meeting.
fn citation_allowed(text: &str, authorized: &Authorized) -> bool {
    let mut found = false;
    for id in citations(text) {
        if authorized.meeting(&id) {
            found = true;
        } else {
            return false;
        }
    }
    found
}

pub struct LocalBackend;

impl ToolBackend for LocalBackend {
    fn prepare(&self, tool: &str, access: &Access) -> ToolResult<Option<Box<dyn std::any::Any>>> {
        if access.workspace != meetings_domain::PERSONAL_WORKSPACE_ID {
            return Err("Workspace unavailable.".into());
        }
        if !access.allows_tool(tool) {
            return Err("MCP_ACCESS_DENIED".into());
        }
        require_tool_enabled(&state_dir(), tool).map_err(ToolError::new)?;
        let activity = if tool == "propose_memory" {
            Some(
                crate::updates::activity(crate::updates::ActivityKind::AgentMemoryProposal)
                    .map_err(|_| "An update is being installed. Try again after restart.")?,
            )
        } else {
            None
        };
        Ok(activity.map(|guard| Box::new(guard) as Box<dyn std::any::Any>))
    }

    fn execute(&self, request: ToolRequest, access: &Access) -> ToolResult<BackendResponse> {
        let mut response = match request {
            ToolRequest::SearchMeetings(a) | ToolRequest::ListMeetings(a) => {
                meetings_rows(&a, access)
            }
            ToolRequest::GetMeeting(a) => meeting_data(&a, access),
            ToolRequest::ListTasks(a) => task_rows(&a, access),
            ToolRequest::ListTeams(a) => team_rows(&a, access),
            ToolRequest::GetMemory(a) => memory_rows(&a, access),
            ToolRequest::ListProjects(a) => project_rows(&a, access),
            ToolRequest::GetDailyCheck(a) => daily_check_data(&a, access),
            ToolRequest::ProposeMemory(a) => propose_memory_data(&a, access),
            ToolRequest::ProposeTask(a) => propose_task_data(&a, access),
            ToolRequest::TranscriptSlice(a) => transcript_slice_data(&a, access),
            ToolRequest::LiveTranscript(a) => live_transcript_data(&a, access),
            ToolRequest::Card(a) => {
                let catalog = Catalog::load()?;
                let authorized = authorize(access, &catalog)?;
                let data = card_data(&a, &catalog, authorized.as_ref())?;
                Ok(BackendResponse::Data {
                    data,
                    warnings: catalog.warnings,
                })
            }
            ToolRequest::Search(a) => search_rows(&a, access),
            ToolRequest::Fetch(a) => fetch_data(&a, access),
        }?;
        if !matches!(access.scope, ToolScope::AllMeetings) || access.capabilities.is_some() {
            let (BackendResponse::Data { warnings, .. } | BackendResponse::Rows { warnings, .. }) =
                &mut response;
            warnings.clear();
        }
        Ok(response)
    }
}

thread_local! { static TRANSCRIPT_SLICE_LOADS: Cell<u64> = const { Cell::new(0) }; }

/// Total number of transcripts transcript_slice has loaded on this thread.
pub fn transcript_slice_loads() -> u64 {
    TRANSCRIPT_SLICE_LOADS.get()
}

/// Locates one meeting folder by id without scanning transcripts: the local
/// meetings folder first, then peer device folders in sorted order, matching scan order.
fn meeting_folder(id: &str) -> Option<PathBuf> {
    if matches!(id, "" | "." | "..") || id.contains(['/', '\\', ':']) {
        return None;
    }
    let direct = meetings_dir().join(id);
    if direct.is_dir() {
        if read(super::meeting_parts::list(&state_dir()))
            .ok()?
            .iter()
            .any(|s| s.parts.iter().any(|p| p.id == id))
        {
            return None;
        }
        return super::meetings::listed_folder(direct).ok().flatten();
    }
    let mut devices: Vec<PathBuf> = std::fs::read_dir(peers_dir())
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| super::meetings::listed_folder(path).ok().flatten())
        .collect();
    devices.sort();
    for device in devices {
        let candidate = device.join(id);
        if candidate.is_dir() {
            return super::meetings::listed_folder(candidate)
                .ok()
                .flatten()
                .filter(|folder| super::meetings::saved_meeting(folder).unwrap_or(false));
        }
    }
    None
}

fn not_suppressed(id: &str) -> ToolResult<bool> {
    let suppressed = meeting_delete::suppressed_ids(&state_dir())
        .map_err(|_| ToolError::new("Could not read merged app state. Check folder permissions and incomplete or corrupt local journals, then retry."))?;
    Ok(!suppressed.contains(id))
}

/// Loads one unmerged local or peer meeting when scan-independent folder lookup can find it.
/// Any uncertain case returns None so the caller can use the exact catalog path.
fn scoped_meeting(id: &str) -> Option<Meeting> {
    if meeting_delete::suppressed_ids(&state_dir())
        .ok()?
        .contains(id)
    {
        return None;
    }
    let parts = super::meeting_parts::list(&state_dir()).ok()?;
    if parts
        .iter()
        .any(|s| s.id == id || s.parts.iter().any(|p| p.id == id))
    {
        return None;
    }
    let folder = meeting_folder(id)?;
    let peers = peers_dir();
    let device = folder
        .parent()
        .filter(|parent| parent.parent() == Some(peers.as_path()))
        .and_then(|parent| parent.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    GET_MEETING_LOADS.set(get_meeting_loads() + 1);
    super::meetings::load_scanned(&state_dir(), &folder, device.is_none(), device.as_deref())
}

/// Newest modification time across the files that make up one meeting's content.
fn meeting_changed(m: &Meeting) -> Option<chrono::DateTime<chrono::Utc>> {
    meeting_changed_reporting(m, &mut Vec::new())
}

fn meeting_changed_reporting(
    m: &Meeting,
    warnings: &mut Vec<String>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    [
        "manifest.json",
        "english-summary.json",
        "english-transcript.md",
        "notes.md",
        "tasks.json",
    ]
    .iter()
    .filter_map(|file| checked_changed(&m.folder.join(file), warnings))
    .chain(m.summary.edit_changed)
    .max()
}

fn checked_changed(
    path: &Path,
    warnings: &mut Vec<String>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    match std::fs::metadata(path).and_then(|meta| meta.modified()) {
        Ok(time) => Some(time.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => {
            warnings.push("Could not read catalog modification time".into());
            None
        }
    }
}

fn file_changed(path: &Path) -> Option<chrono::DateTime<chrono::Utc>> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .map(chrono::DateTime::from)
}

/// Rows whose change time is unknown are kept: a watermark must never hide data.
fn changed_after(
    changed: Option<chrono::DateTime<chrono::Utc>>,
    since: Option<chrono::DateTime<chrono::FixedOffset>>,
) -> bool {
    match (changed, since) {
        (Some(changed), Some(since)) => changed > since,
        _ => true,
    }
}

type Change = Option<chrono::DateTime<chrono::Utc>>;

/// Relay sorts above every folder timestamp, including a missing file. Only
/// collapse it to an unknown time after combining all dependencies.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum StoreChange {
    Folder(Change),
    Relay,
}

impl StoreChange {
    fn time(self) -> Change {
        match self {
            Self::Folder(time) => time,
            Self::Relay => None,
        }
    }
}

fn store_changed(store: &str) -> Result<StoreChange, String> {
    let root = state_dir();
    if read(super::sync_state::relay_supplies(&root, store))? {
        return Ok(StoreChange::Relay);
    }
    let file = file_changed(&root.join(store)).max(conflict_copies_changed(&root.join(store)));
    if store == "teams.json" {
        return Ok(StoreChange::Folder(file));
    }
    let journal = read(super::sync_state::stamps(&root, store))?
        .into_values()
        .max()
        .and_then(|ns| i64::try_from(ns).ok())
        .map(chrono::DateTime::from_timestamp_nanos);
    Ok(StoreChange::Folder(file.max(journal)))
}

/// Newest sync-conflict copy of a store file (`projects.sync-conflict-<id>.json` beside
/// `projects.json`). Its rows are read with the main file, so its edits count as changes too.
fn conflict_copies_changed(path: &Path) -> Change {
    let (Some(dir), Some(stem), Some(ext)) = (path.parent(), path.file_stem(), path.extension())
    else {
        return None;
    };
    let prefix = format!("{}.sync-conflict-", stem.to_string_lossy());
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&prefix) && Path::new(&*name).extension() == Some(ext)
        })
        .filter_map(|entry| file_changed(&entry.path()))
        .max()
}

fn task_changed<'a>(
    catalog: &'a Catalog,
    t: &'a TaskItem,
    cache: &mut HashMap<&'a str, Change>,
) -> Change {
    let meeting = *cache.entry(t.meeting_id.as_str()).or_insert_with(|| {
        catalog
            .meeting_by_id(&t.meeting_id)
            .and_then(meeting_changed)
    });
    let ticks = catalog.ticks.get(&t.meeting_id).copied().flatten();
    catalog
        .overrides_changed
        .max(StoreChange::Folder(meeting.max(ticks)))
        .time()
}

/// Scoped callers get no change time (rows are always re-sent), so activity outside their
/// scope never shapes the response.
fn project_changed(catalog: &Catalog, authorized: Option<&Authorized>) -> Change {
    if authorized.is_some() {
        return None;
    }
    catalog
        .overrides_changed
        .max(StoreChange::Folder(
            catalog.meetings.iter().filter_map(meeting_changed).max(),
        ))
        .time()
}

/// A change dated after the read started (an edit during the read, or clock skew) yields
/// only the caller's watermark: the row is re-sent rather than skipped, and identical calls
/// stay identical.
fn next_since(
    newest: Change,
    since: Option<chrono::DateTime<chrono::FixedOffset>>,
    start: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    newest
        .filter(|t| *t <= start)
        .max(since.map(|t| t.to_utc()))
        .map(|t| {
            t.to_rfc3339_opts(
                if t.timestamp_subsec_nanos().is_multiple_of(1_000_000) {
                    chrono::SecondsFormat::Millis
                } else {
                    chrono::SecondsFormat::Nanos
                },
                true,
            )
        })
}

/// Visible task id shared by list_tasks rows, search results and task cards.
fn task_public_id(catalog: &Catalog, t: &TaskItem) -> String {
    catalog.task(t)["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn find_task<'a>(catalog: &'a Catalog, id: &str) -> Option<&'a TaskItem> {
    catalog
        .tasks
        .iter()
        .find(|t| task_public_id(catalog, t) == id)
        .or_else(|| {
            catalog
                .all_tasks
                .iter()
                .find(|t| task_public_id(catalog, t) == id)
        })
}

/// Whether a key in the people store can be a person; loaded meetings are already filtered.
fn is_person_key(key: &str) -> bool {
    !key.trim().is_empty() && !super::speakers::is_number_label(key)
}

/// People mentioned as participants in authorized meetings or listed in the people store.
///
/// Store keys are normalized, so participant names supply display names when available.
fn people_index(catalog: &Catalog, authorized: Option<&Authorized>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for meeting in &catalog.meetings {
        if authorized.is_some_and(|auth| !auth.meeting(&meeting.id)) {
            continue;
        }
        for person in &meeting.summary.people {
            if !person.trim().is_empty() {
                names.insert(person.trim().to_owned());
            }
        }
    }
    if authorized.is_none()
        && let Ok(companies) = companies::Companies::load(&state_dir())
    {
        let participants: BTreeSet<_> = names.iter().map(|name| people::key(name)).collect();
        names.extend(
            companies
                .catalog
                .people
                .into_keys()
                .filter(|key| is_person_key(key) && !participants.contains(key)),
        );
    }
    names
}

fn person_card(
    catalog: &Catalog,
    authorized: Option<&Authorized>,
    name: &str,
    teams: &Teams,
    affiliations: &people::Affiliations,
) -> ToolResult<Value> {
    let raw_key = people::key(name);
    let canonical = affiliations.owner_name(name, teams);
    let canonical_key = people::key(&canonical);
    let allows_key = |key: &str| authorized.is_none_or(|auth| auth.people.contains(key));
    let (card_name, key) = if allows_key(&canonical_key) {
        (canonical.as_str(), canonical_key.clone())
    } else {
        (name, raw_key.clone())
    };
    let companies = companies::Companies::load(&state_dir()).unwrap_or_default();
    let orgs = read(orgs::OrgsSnapshot::load_lenient(&state_dir()))?;
    let organization = affiliations
        .resolve_by_name(&canonical, teams, |k| {
            if !allows_key(k) {
                return None;
            }
            let link = companies.catalog.people.get(k)?;
            (link.explicitly_unlinked || link.company_id.is_some()).then(|| {
                link.company_id
                    .as_deref()
                    .filter(|_| !link.explicitly_unlinked)
                    .map(|id| orgs.resolve_org_id(id))
            })
        })
        .flatten()
        .filter(|(_, conflict)| !conflict)
        .and_then(|(id, _)| orgs.orgs.get(&id))
        .map(|org| org.data.name.clone());
    let email = affiliations
        .resolve_by_name(&canonical, teams, |k| {
            if !allows_key(k) {
                return None;
            }
            let link = companies.catalog.people.get(k)?;
            let email = link
                .email
                .as_deref()
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(str::to_owned);
            (k == canonical_key || email.is_some()).then_some(email)
        })
        .flatten();
    let mut meetings = Vec::new();
    for meeting in &catalog.meetings {
        if authorized.is_some_and(|auth| !auth.meeting(&meeting.id)) {
            continue;
        }
        if meeting.summary.people.iter().any(|person| {
            let person_key = people::key(person);
            person_key == key
                || (allows_key(&raw_key)
                    && allows_key(&person_key)
                    && people::key(&affiliations.owner_name(person, teams)) == canonical_key)
        }) {
            meetings.push(json!({"id": meeting.id, "title": meeting.title,
                "date": meeting.started.map(|d| d.to_rfc3339()),
                "citation": format!("[[{}]]", meeting.id)}));
        }
    }
    if meetings.is_empty() && organization.is_none() && email.is_none() {
        return Err(ToolError::new(
            "Person not found. Use search with kinds [\"person\"] to obtain an id.",
        ));
    }
    let count = meetings.len();
    meetings.truncate(5);
    Ok(
        json!({"kind": "person", "id": key, "name": card_name, "organization": organization,
        "email": email, "counts": {"meetings": count}, "recentMeetings": meetings}),
    )
}

fn organization_card(
    catalog: &Catalog,
    authorized: Option<&Authorized>,
    id: &str,
) -> ToolResult<Value> {
    let missing = || {
        ToolError::new(
            "Organization not found. Use search with kinds [\"organization\"] to obtain an id.",
        )
    };
    let companies = companies::Companies::load(&state_dir()).map_err(|_| {
        ToolError::new("Could not read merged app state. Check folder permissions and retry.")
    })?;
    let orgs = read(orgs::OrgsSnapshot::load_lenient(&state_dir()))?;
    let key = people::key(id);
    let source = if orgs.orgs.contains_key(id) || orgs.merges.contains_key(id) {
        id
    } else {
        orgs.orgs
            .iter()
            .find(|(_, org)| {
                people::key(&org.data.name) == key
                    || org.data.aliases.iter().any(|a| people::key(a) == key)
            })
            .map(|(id, _)| id.as_str())
            .ok_or_else(missing)?
    };
    let (id, conflict) = orgs.resolve_org_id(source);
    if conflict || authorized.is_some_and(|auth| !auth.allows_company(&orgs, &companies, &id)) {
        return Err(missing());
    }
    let company = &orgs.orgs.get(&id).ok_or_else(missing)?.data;
    let domains = orgs.effective_domains(&id);
    let people_in: Vec<Value> = companies
        .catalog
        .people
        .iter()
        .filter(|(key, _)| is_person_key(key))
        .filter(|(key, _)| authorized.is_none_or(|auth| auth.people.contains(*key)))
        .filter(|(_, link)| {
            link.company_id
                .as_deref()
                .is_some_and(|linked| orgs.resolve_org_id(linked).0 == id)
        })
        .map(|(key, link)| {
            let display = catalog
                .meetings
                .iter()
                .filter(|m| authorized.is_none_or(|auth| auth.meeting(&m.id)))
                .flat_map(|m| m.summary.people.iter())
                .find(|person| people::key(person) == *key)
                .cloned()
                .unwrap_or_else(|| key.clone());
            json!({"id": key, "name": display, "email": link.email})
        })
        .collect();
    Ok(
        json!({"kind": "organization", "id": id, "name": company.name,
        "domain": domains.first(), "domains": domains, "aliases": orgs.effective_aliases(&id), "notes": company.notes,
        "counts": {"people": people_in.len()}, "people": people_in}),
    )
}

fn project_card(catalog: &Catalog, authorized: Option<&Authorized>, id: &str) -> ToolResult<Value> {
    let missing =
        || ToolError::new("Project not found. Use list_projects or search to obtain a name.");
    let resolved = catalog.projects.resolve(id);
    let known = project_names(&catalog.projects, &catalog.all_tasks)
        .into_iter()
        .chain(catalog.meetings.iter().filter_map(|m| catalog.project(m)))
        .any(|name| name == resolved);
    if !known {
        return Err(missing());
    }
    let mut meetings = Vec::new();
    for meeting in &catalog.meetings {
        if authorized.is_some_and(|auth| !auth.meeting(&meeting.id)) {
            continue;
        }
        if catalog.project(meeting).as_deref() == Some(resolved.as_str()) {
            meetings.push(json!({"id": meeting.id, "title": meeting.title,
                "date": meeting.started.map(|d| d.to_rfc3339()),
                "citation": format!("[[{}]]", meeting.id)}));
        }
    }
    if authorized.is_some() && meetings.is_empty() {
        return Err(missing());
    }
    let open_tasks = catalog
        .tasks
        .iter()
        .filter(|t| {
            !t.done
                && t.project == resolved
                && authorized.is_none_or(|auth| auth.meeting(&t.meeting_id))
        })
        .count();
    let count = meetings.len();
    meetings.truncate(5);
    Ok(json!({"kind": "project", "id": resolved, "name": resolved,
        "counts": {"meetings": count, "openTasks": open_tasks}, "recentMeetings": meetings}))
}

fn with_summary_freshness(mut value: Value, stale: bool) -> Value {
    if stale {
        value["summary_out_of_date"] = json!(true);
    }
    value
}

fn meeting_card(catalog: &Catalog, m: &Meeting) -> Value {
    let people: Vec<&String> = m.summary.people.iter().take(10).collect();
    with_summary_freshness(
        json!({"kind": "meeting", "id": m.id, "summary_version": m.summary_version(), "title": m.title,
        "date": m.started.map(|d| d.to_rfc3339()), "project": catalog.project(m),
        "minutes": m.minutes, "uri": format!("meeting://{}", m.id),
        "counts": {"tasks": catalog.tasks.iter().filter(|t| t.meeting_id == m.id).count(),
            "decisions": m.points().filter(|p| p.kind == "decided").count(),
            "participants": m.summary.people.len()},
        "people": people, "citations": [format!("[[{}]]", m.id)]}),
        m.summary_out_of_date(),
    )
}

fn task_card(catalog: &Catalog, authorized: Option<&Authorized>, id: &str) -> ToolResult<Value> {
    let missing = || ToolError::new("Task not found. Use list_tasks or search to obtain an id.");
    let task = find_task(catalog, id).ok_or_else(missing)?;
    if authorized.is_some_and(|auth| !auth.meeting(&task.meeting_id)) {
        return Err(missing());
    }
    let mut value = catalog.task(task);
    value["kind"] = json!("task");
    let meeting = catalog.meetings.iter().find(|m| m.id == task.meeting_id);
    value["meeting"] = meeting.map_or(
        Value::Null,
        |m| json!({"id": m.id, "title": m.title, "citation": format!("[[{}]]", m.id)}),
    );
    Ok(value)
}

fn feature_on(feature: Feature, settings: &str) -> ToolResult<()> {
    let config = Config::load_in(&state_dir())
        .map_err(|e| ToolError::new(format!("Could not read feature settings: {e}")))?;
    if config.features.enabled(feature) {
        Ok(())
    } else {
        Err(ToolError::new(format!(
            "{} is off. Turn it on in {settings}.",
            feature.name()
        )))
    }
}

fn entity_id(value: &str) -> Option<(&str, &str)> {
    value.split_once(':').filter(|(kind, _)| {
        matches!(
            *kind,
            "meeting" | "person" | "organization" | "project" | "task"
        )
    })
}

fn card_data(
    a: &meetings_tools::Card,
    catalog: &Catalog,
    authorized: Option<&Authorized>,
) -> ToolResult<Value> {
    let id = match entity_id(&a.id) {
        Some((kind, id)) if kind == a.kind => id,
        Some(_) => return Err("Entity not found.".into()),
        None => &a.id,
    };
    let data = match a.kind.as_str() {
        "meeting" => {
            let missing = || {
                ToolError::new(
                    "Meeting not found. Use search_meetings or list_meetings to obtain an id.",
                )
            };
            let m = catalog
                .meetings
                .iter()
                .find(|m| m.id == id)
                .filter(|m| authorized.is_none_or(|auth| auth.meeting(&m.id)))
                .ok_or_else(missing)?;
            meeting_card(catalog, m)
        }
        "person" => {
            let config = Config::load_in(&state_dir())
                .map_err(|e| ToolError::new(format!("Could not read feature settings: {e}")))?;
            if !config.features.enabled(Feature::People) {
                return Err(ToolError::new(format!(
                    "{} is off. Turn it on in Settings > Experimental features.",
                    Feature::People.name()
                )));
            }
            let teams = read(TaskStore::default().load_teams())?;
            let affiliations = people::Affiliations::load(&config);
            let indexed = people_index(catalog, authorized);
            let name = indexed
                .iter()
                .find(|name| people::key(name) == id || *name == id)
                .or_else(|| {
                    authorized.is_none().then(|| {
                        indexed
                            .iter()
                            .find(|name| people::key(&affiliations.owner_name(name, &teams)) == id)
                    })?
                })
                .ok_or_else(|| {
                    ToolError::new(
                        "Person not found. Use search with kinds [\"person\"] to obtain an id.",
                    )
                })?;
            person_card(catalog, authorized, name, &teams, &affiliations)?
        }
        "organization" => {
            feature_on(Feature::People, "Settings > Experimental features")?;
            organization_card(catalog, authorized, id)?
        }
        "project" => {
            feature_on(Feature::Projects, "Settings > Experimental features")?;
            project_card(catalog, authorized, id)?
        }
        "task" => {
            feature_on(Feature::Tasks, "Settings > General")?;
            task_card(catalog, authorized, id)?
        }
        _ => return Err("kind must be meeting, person, organization, project or task.".into()),
    };
    Ok(data)
}

const INDEX_READ_ERROR: &str = "Could not read the knowledge index. Retry.";

struct IndexedMeeting {
    row: Row,
    payload: Value,
    changed: Change,
    participants: Vec<String>,
}

fn indexed_meeting(row: Row) -> Result<IndexedMeeting, String> {
    let payload: Value =
        serde_json::from_str(&row.payload).map_err(|_| INDEX_READ_ERROR.to_owned())?;
    let changed: Change = serde_json::from_value(
        payload
            .get("changed")
            .ok_or_else(|| INDEX_READ_ERROR.to_owned())?
            .clone(),
    )
    .map_err(|_| INDEX_READ_ERROR.to_owned())?;
    let participants: Vec<String> = serde_json::from_value(
        payload
            .get("participants")
            .ok_or_else(|| INDEX_READ_ERROR.to_owned())?
            .clone(),
    )
    .map_err(|_| INDEX_READ_ERROR.to_owned())?;
    Ok(IndexedMeeting {
        row,
        payload,
        changed,
        participants,
    })
}

fn indexed_meetings(index: &KnowledgeIndex) -> Result<Vec<IndexedMeeting>, String> {
    index
        .list(Kind::Meeting)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(indexed_meeting)
        .collect()
}

fn required_meta<T: serde::de::DeserializeOwned>(
    index: &KnowledgeIndex,
    key: &str,
) -> Result<T, String> {
    let value = index
        .meta(key)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| INDEX_READ_ERROR.to_owned())?;
    serde_json::from_str(&value).map_err(|_| INDEX_READ_ERROR.to_owned())
}

fn payload_str<'a>(payload: &'a Value, key: &str) -> Result<&'a str, String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| INDEX_READ_ERROR.to_owned())
}

fn live_overrides_changed() -> Result<StoreChange, String> {
    Ok(store_changed("task-overrides.json")?
        .max(store_changed("projects.json")?)
        .max(store_changed("teams.json")?))
}

fn search_rows_indexed(
    a: &meetings_tools::Search,
    access: &Access,
    view: View<'_>,
    since: Option<DateTime<FixedOffset>>,
    start_time: DateTime<chrono::Utc>,
) -> Result<BackendResponse, String> {
    let index = view.index;
    let query = a.query.trim();
    let kinds: BTreeSet<&str> = a
        .kinds
        .as_ref()
        .map(|kinds| kinds.iter().map(String::as_str).collect())
        .unwrap_or_else(|| {
            ["meeting", "person", "organization", "project", "task"]
                .into_iter()
                .collect()
        });
    let config = Config::load_in(&state_dir())
        .map_err(|e| format!("Could not read feature settings: {e}"))?;
    let people_on = config.features.enabled(Feature::People);
    let projects_on = config.features.enabled(Feature::Projects);
    let tasks_on = config.features.enabled(Feature::Tasks);
    let people_requested = people_on && kinds.contains("person");
    let projects_requested = projects_on && kinds.contains("project");
    let meetings = if people_requested || projects_requested {
        indexed_meetings(index)?
    } else {
        Vec::new()
    };
    let mut rows: Vec<(String, Value)> = Vec::new();
    let mut newest = None;
    if kinds.contains("meeting") {
        let found = if query.is_empty() {
            index.list(Kind::Meeting).map_err(|e| e.to_string())?
        } else {
            index
                .search_filtered(query, &[Kind::Meeting], access.allows_transcripts())
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|hit| hit.row)
                .collect()
        };
        for row in found {
            let meeting = indexed_meeting(row)?;
            let date = meeting
                .payload
                .get("metadata")
                .and_then(|metadata| metadata.get("date"))
                .ok_or_else(|| INDEX_READ_ERROR.to_owned())?
                .clone();
            let changed = meeting.changed;
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("meeting:{}", meeting.row.key),
                with_summary_freshness(
                    json!({"id": format!("meeting:{}", meeting.row.key), "kind": "meeting",
                    "summary_version": meeting.payload["summary_version"],
                    "title": meeting.row.title, "date": date,
                    "uri": format!("meeting://{}", meeting.row.key)}),
                    meeting.payload["summary_out_of_date"].as_bool() == Some(true),
                ),
            ));
        }
    }
    if people_requested {
        let mut names = BTreeSet::new();
        for meeting in &meetings {
            for person in &meeting.participants {
                if !person.trim().is_empty() {
                    names.insert(person.trim().to_owned());
                }
            }
        }
        if let Ok(companies) = companies::Companies::load(&state_dir()) {
            let participants: BTreeSet<_> = names.iter().map(|name| people::key(name)).collect();
            names.extend(
                companies
                    .catalog
                    .people
                    .into_keys()
                    .filter(|key| is_person_key(key) && !participants.contains(key)),
            );
        }
        for name in names {
            if super::search::match_ranges(&name, query).is_empty() {
                continue;
            }
            let changed = meetings
                .iter()
                .filter(|m| m.participants.iter().any(|p| p.trim() == name))
                .filter_map(|m| m.changed)
                .max();
            let key = people::key(&name);
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("person:{key}"),
                json!({"id": format!("person:{key}"), "kind": "person", "title": name,
                    "uri": format!("person://{key}")}),
            ));
        }
    }
    if people_on
        && kinds.contains("organization")
        && let Ok(_companies) = companies::Companies::load(&state_dir())
        && let Ok(orgs) = orgs::OrgsSnapshot::load_lenient(&state_dir())
    {
        let changed = store_changed(orgs::ORGS_STORE)?.time();
        for (id, record) in &orgs.orgs {
            let (canonical, conflict) = orgs.resolve_org_id(id);
            if conflict || canonical != *id {
                continue;
            }
            let company = &record.data;
            let text = std::iter::once(company.name.clone())
                .chain(orgs.effective_domains(id))
                .chain(orgs.effective_aliases(id))
                .chain(std::iter::once(company.notes.clone()))
                .collect::<Vec<_>>()
                .join("\n");
            if super::search::match_ranges(&text, query).is_empty() {
                continue;
            }
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("organization:{id}"),
                json!({"id": format!("organization:{id}"), "kind": "organization",
                        "title": company.name, "uri": format!("organization://{id}")}),
            ));
        }
    }
    if projects_requested {
        let names: Vec<String> = required_meta(index, "x:project_names")?;
        let meeting_changed = meetings.iter().filter_map(|m| m.changed).max();
        let changed = live_overrides_changed()?
            .max(StoreChange::Folder(meeting_changed))
            .time();
        for name in names {
            if super::search::match_ranges(&name, query).is_empty() {
                continue;
            }
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("project:{name}"),
                json!({"id": format!("project:{name}"), "kind": "project", "title": name,
                    "uri": format!("project://{name}")}),
            ));
        }
    }
    if tasks_on && kinds.contains("task") {
        let ticks: HashMap<String, Change> = required_meta(index, "x:meeting_ticks")?;
        let overrides = live_overrides_changed()?;
        for hit in index
            .search(query, &[Kind::Task])
            .map_err(|e| e.to_string())?
        {
            let payload: Value =
                serde_json::from_str(&hit.row.payload).map_err(|_| INDEX_READ_ERROR.to_owned())?;
            let title = payload_str(&payload, "title")?;
            let task = payload_str(&payload, "task")?;
            let description = payload_str(&payload, "description")?;
            let text = format!("{title}\n{task}\n{description}");
            if super::search::match_ranges(&text, query).is_empty() {
                continue;
            }
            let meeting_id = payload_str(&payload, "meeting_id")?;
            let meeting_changed = match index
                .get(Kind::Meeting, meeting_id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .next()
            {
                Some(row) => indexed_meeting(row)?.changed,
                None => None,
            };
            let tick = ticks.get(meeting_id).copied().flatten();
            let changed = overrides
                .max(StoreChange::Folder(meeting_changed.max(tick)))
                .time();
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            let id = payload_str(&payload, "id")?;
            rows.push((
                format!("task:{id}"),
                json!({"id": format!("task:{id}"), "kind": "task", "title": title,
                    "meeting_id": meeting_id, "uri": format!("task://{id}")}),
            ));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.dedup_by(|a, b| a.0 == b.0);
    Ok(BackendResponse::Rows {
        rows,
        warnings: view.warnings,
        next_since: next_since(newest, since, start_time),
    })
}

fn search_rows(a: &meetings_tools::Search, access: &Access) -> ToolResult<BackendResponse> {
    let start_time = chrono::Utc::now();
    let since = meetings_tools::since_time(a.since.as_deref())?;
    if matches!(access.scope, ToolScope::AllMeetings) {
        return Ok(indexed(|view| {
            search_rows_indexed(a, access, view, since, start_time)
        })?);
    }
    search_rows_catalog(a, access, since, start_time)
}

fn search_rows_catalog(
    a: &meetings_tools::Search,
    access: &Access,
    since: Option<DateTime<FixedOffset>>,
    start_time: DateTime<chrono::Utc>,
) -> ToolResult<BackendResponse> {
    let catalog = Catalog::load()?;
    let authorized = authorize(access, &catalog)?;
    let warnings = catalog.warnings.clone();
    let query = a.query.trim();
    let kinds: BTreeSet<&str> = a
        .kinds
        .as_ref()
        .map(|kinds| kinds.iter().map(String::as_str).collect())
        .unwrap_or_else(|| {
            ["meeting", "person", "organization", "project", "task"]
                .into_iter()
                .collect()
        });
    let config = Config::load_in(&state_dir())
        .map_err(|e| ToolError::new(format!("Could not read feature settings: {e}")))?;
    let mut rows: Vec<(String, Value)> = Vec::new();
    let mut newest = None;
    if kinds.contains("meeting") {
        for m in &catalog.meetings {
            if authorized.as_ref().is_some_and(|auth| !auth.meeting(&m.id)) {
                continue;
            }
            if m.search_hit_filtered(query, access.allows_transcripts())
                .is_none()
            {
                continue;
            }
            let changed = meeting_changed(m);
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("meeting:{}", m.id),
                with_summary_freshness(json!({"id": format!("meeting:{}", m.id), "kind": "meeting", "title": m.title,
                    "summary_version": m.summary_version(),
                    "date": m.started.map(|d| d.to_rfc3339()), "uri": format!("meeting://{}", m.id)}), m.summary_out_of_date()),
            ));
        }
    }
    if config.features.enabled(Feature::People) && kinds.contains("person") {
        for name in people_index(&catalog, authorized.as_ref()) {
            if super::search::match_ranges(&name, query).is_empty() {
                continue;
            }
            let changed = catalog
                .meetings
                .iter()
                .filter(|m| {
                    m.summary.people.iter().any(|p| p.trim() == name)
                        && authorized.as_ref().is_none_or(|a| a.meeting(&m.id))
                })
                .filter_map(meeting_changed)
                .max();
            let key = people::key(&name);
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("person:{key}"),
                json!({"id": format!("person:{key}"), "kind": "person", "title": name,
                    "uri": format!("person://{key}")}),
            ));
        }
    }
    if config.features.enabled(Feature::People)
        && kinds.contains("organization")
        && let Ok(companies) = companies::Companies::load(&state_dir())
        && let Ok(orgs) = orgs::OrgsSnapshot::load_lenient(&state_dir())
    {
        let changed = match authorized {
            Some(_) => None,
            None => store_changed(orgs::ORGS_STORE)?.time(),
        };
        for (id, record) in &orgs.orgs {
            let (canonical, conflict) = orgs.resolve_org_id(id);
            if conflict
                || canonical != *id
                || authorized
                    .as_ref()
                    .is_some_and(|auth| !auth.allows_company(&orgs, &companies, id))
            {
                continue;
            }
            let company = &record.data;
            let text = std::iter::once(company.name.clone())
                .chain(orgs.effective_domains(id))
                .chain(orgs.effective_aliases(id))
                .chain(std::iter::once(company.notes.clone()))
                .collect::<Vec<_>>()
                .join("\n");
            if super::search::match_ranges(&text, query).is_empty() {
                continue;
            }
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("organization:{id}"),
                json!({"id": format!("organization:{id}"), "kind": "organization",
                        "title": company.name, "uri": format!("organization://{id}")}),
            ));
        }
    }
    if config.features.enabled(Feature::Projects) && kinds.contains("project") {
        let mut names = project_names(&catalog.projects, &catalog.all_tasks);
        names.extend(catalog.meetings.iter().filter_map(|m| catalog.project(m)));
        if let Some(auth) = &authorized {
            let scoped: BTreeSet<String> = catalog
                .meetings
                .iter()
                .filter(|m| auth.meeting(&m.id))
                .filter_map(|m| catalog.project(m))
                .collect();
            names.retain(|n| scoped.contains(n));
        }
        names.sort();
        names.dedup();
        let changed = project_changed(&catalog, authorized.as_ref());
        for name in names {
            if super::search::match_ranges(&name, query).is_empty() {
                continue;
            }
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            rows.push((
                format!("project:{name}"),
                json!({"id": format!("project:{name}"), "kind": "project", "title": name,
                    "uri": format!("project://{name}")}),
            ));
        }
    }
    if config.features.enabled(Feature::Tasks) && kinds.contains("task") {
        let mut changed_cache = HashMap::new();
        for t in &catalog.tasks {
            if authorized
                .as_ref()
                .is_some_and(|auth| !auth.meeting(&t.meeting_id))
            {
                continue;
            }
            let text = format!("{}\n{}\n{}", t.title, t.task, t.description);
            if super::search::match_ranges(&text, query).is_empty() {
                continue;
            }
            let changed = task_changed(&catalog, t, &mut changed_cache);
            if !changed_after(changed, since) {
                continue;
            }
            newest = newest.max(changed);
            let id = task_public_id(&catalog, t);
            rows.push((
                format!("task:{id}"),
                json!({"id": format!("task:{id}"), "kind": "task", "title": t.title,
                    "meeting_id": t.meeting_id, "uri": format!("task://{id}")}),
            ));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.dedup_by(|a, b| a.0 == b.0);
    Ok(BackendResponse::Rows {
        rows,
        warnings,
        next_since: next_since(newest, since, start_time),
    })
}

fn fetch_data(a: &meetings_tools::Fetch, access: &Access) -> ToolResult<BackendResponse> {
    let (kind, id) = entity_id(&a.id).unwrap_or(("meeting", &a.id));
    if kind == "meeting" && matches!(access.scope, ToolScope::AllMeetings) {
        return Ok(indexed(|view| {
            let index = view.index;
            let row = index
                .get(Kind::Meeting, id)
                .map_err(|e| e.to_string())?
                .into_iter()
                .next()
                .ok_or(
                    "Meeting not found. Use search_meetings or list_meetings to obtain an id.",
                )?;
            let payload: Value =
                serde_json::from_str(&row.payload).map_err(|_| INDEX_READ_ERROR.to_owned())?;
            let summary: Summary = serde_json::from_value(
                payload
                    .get("summary")
                    .ok_or_else(|| INDEX_READ_ERROR.to_owned())?
                    .clone(),
            )
            .map_err(|_| INDEX_READ_ERROR.to_owned())?;
            let text = |field: &str| -> Result<String, String> {
                Ok(index
                    .field(Kind::Meeting, &row.key, &row.recorder, field)
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default())
            };
            let summary_text = summary.texts().collect::<Vec<_>>().join("\n");
            let text = if access.allows_transcripts() {
                format!(
                    "{}\n{}\n{}\n{}",
                    row.title,
                    summary_text,
                    text("notes")?,
                    text("transcript")?
                )
            } else {
                format!("{}\n{}\n{}", row.title, summary_text, text("notes")?)
            };
            Ok(BackendResponse::Data {
                data: with_summary_freshness(
                    json!({"id": format!("meeting:{}", row.key), "kind": "meeting",
                    "summary_version": payload["summary_version"],
                    "title": row.title, "uri": format!("meeting://{}", row.key), "text": text}),
                    payload["summary_out_of_date"].as_bool() == Some(true),
                ),
                warnings: view.warnings,
            })
        })?);
    }
    let catalog = Catalog::load()?;
    let authorized = authorize(access, &catalog)?;
    let warnings = catalog.warnings.clone();
    if kind == "meeting" {
        let missing = || {
            ToolError::new(
                "Meeting not found. Use search_meetings or list_meetings to obtain an id.",
            )
        };
        let m = catalog
            .meetings
            .iter()
            .find(|m| m.id == id)
            .filter(|m| authorized.as_ref().is_none_or(|auth| auth.meeting(&m.id)))
            .ok_or_else(missing)?;
        let text = if access.allows_transcripts() {
            format!(
                "{}\n{}\n{}\n{}",
                m.title,
                m.summary.texts().collect::<Vec<_>>().join("\n"),
                m.notes,
                m.transcript_raw
            )
        } else {
            format!(
                "{}\n{}\n{}",
                m.title,
                m.summary.texts().collect::<Vec<_>>().join("\n"),
                m.notes
            )
        };
        return Ok(BackendResponse::Data {
            data: with_summary_freshness(
                json!({"id": format!("meeting:{}", m.id), "kind": "meeting", "title": m.title,
                    "summary_version": m.summary_version(),
                "uri": format!("meeting://{}", m.id), "text": text}),
                m.summary_out_of_date(),
            ),
            warnings,
        });
    }
    let data = card_data(
        &meetings_tools::Card {
            kind: kind.to_owned(),
            id: a.id.clone(),
            if_revision: None,
        },
        &catalog,
        authorized.as_ref(),
    )?;
    let title = data["title"]
        .as_str()
        .or_else(|| data["name"].as_str())
        .unwrap_or("")
        .to_owned();
    Ok(BackendResponse::Data {
        data: json!({"id": format!("{kind}:{id}"), "kind": kind, "title": title,
            "uri": format!("{kind}://{id}"), "text": data.to_string(), "card": data}),
        warnings,
    })
}

/// Reads one transcript slice. `AllMeetings` and matching `Meeting` scopes load the
/// requested meeting directly instead of scanning the catalog; mismatches fail closed.
fn transcript_slice_data(
    a: &meetings_tools::TranscriptSlice,
    access: &Access,
) -> ToolResult<BackendResponse> {
    if !access.allows_transcripts() {
        return Err("MCP_ACCESS_DENIED".into());
    }
    let missing = || {
        ToolError::new("Meeting not found. Use search_meetings or list_meetings to obtain an id.")
    };
    let direct = match &access.scope {
        ToolScope::AllMeetings => true,
        ToolScope::Meeting(id) => id == &a.id,
        _ => false,
    };
    let warnings;
    let meeting = if direct && let Some(folder) = meeting_folder(&a.id) {
        warnings = Vec::new();
        if !not_suppressed(&a.id)? || super::recording_guard::hidden(&state_dir(), &folder, &a.id) {
            return Err(missing());
        }
        TRANSCRIPT_SLICE_LOADS.set(transcript_slice_loads() + 1);
        if super::meetings::saved_meeting(&folder).map_err(|_| missing())? {
            Meeting::load(&folder)
        } else {
            Meeting::load_pending(&folder)
        }
        .map_err(|_| missing())?
    } else {
        let catalog = Catalog::load()?;
        warnings = catalog.warnings.clone();
        if authorize(access, &catalog)?.is_some_and(|scope| !scope.meeting(&a.id)) {
            return Err(missing());
        }
        catalog
            .meetings
            .iter()
            .find(|m| m.id == a.id)
            .ok_or_else(missing)?
            .clone()
    };
    let speaker = a.speaker.as_deref().map(str::to_lowercase);
    let mut lines = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    for (line, start) in meeting.lines.iter().zip(meeting.line_starts_ms()) {
        let Some(at_ms) = start else {
            continue;
        };
        let seconds = at_ms / 1000;
        if at_ms < a.from_ms || at_ms > a.to_ms {
            continue;
        }
        if speaker
            .as_ref()
            .is_some_and(|s| !line.who.to_lowercase().contains(s))
        {
            continue;
        }
        if bytes + line.text.len() > meetings_tools::TEXT_BYTES && !lines.is_empty() {
            truncated = true;
            break;
        }
        bytes += line.text.len();
        let (h, m, sec) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
        lines.push(
            json!({"at_ms": at_ms, "speaker": line.who, "text": line.text,
            "citation": format!("[[{}@{:02}:{:02}:{:02}]]", meeting.id, h, m, sec)}),
        );
    }
    Ok(BackendResponse::Data {
        data: json!({"id": meeting.id, "from_ms": a.from_ms, "to_ms": a.to_ms,
            "lines": lines, "truncated": truncated}),
        warnings,
    })
}

const LIVE_OFF: &str = "Live reading is off. The owner can turn it on in Sidenote Settings.";
const LIVE_MISSING: &str =
    "No live meeting found. Leave out meeting_id to read the meeting being recorded now.";
/// Newest recording folders searched for one that is being recorded.
const LIVE_FOLDERS: usize = 32;

struct LiveMeeting {
    id: String,
    state: &'static str,
    started_ms: i64,
    /// Has a saved parts record, which the catalog lists without the short-recording check.
    joined: bool,
    parts: Vec<live::Part>,
}

impl LiveMeeting {
    /// A pause can end the current part, so the record decides between paused and ended.
    fn joined(record: &super::meeting_parts::Meeting) -> Option<Self> {
        use super::meeting_parts::Phase;
        let last = record.parts.last()?;
        let mut offset_ms = 0_u64;
        let mut parts = Vec::new();
        for part in &record.parts {
            parts.push(live::Part {
                folder: meetings_dir().join(&part.id),
                offset_ms,
            });
            offset_ms = offset_ms.saturating_add(part.duration_ms);
        }
        let capturing = || live_folder_state(&last.id) == Some("recording");
        Some(Self {
            id: record.id.clone(),
            state: match record.phase {
                Phase::Ended => "ended",
                Phase::Recording if capturing() => "recording",
                Phase::Recording | Phase::Paused => "paused",
            },
            started_ms: last.started_ms,
            joined: true,
            parts,
        })
    }

    fn single(id: &str) -> Option<Self> {
        Some(Self {
            id: id.into(),
            state: live_folder_state(id)?,
            started_ms: folder_start_ms(id).unwrap_or(0),
            joined: false,
            parts: vec![live::Part {
                folder: meetings_dir().join(id),
                offset_ms: 0,
            }],
        })
    }

    fn owns(&self, cursor: Option<&str>) -> bool {
        cursor.is_some_and(|cursor| {
            self.parts
                .iter()
                .any(|part| live::cursor_is_for(cursor, &part.folder))
        })
    }

    /// Anything that cannot be checked counts as not visible, so no refusal tells one from another.
    fn visible(&self, access: &Access) -> bool {
        let parts = self.parts.iter().filter_map(|part| part.folder.file_name());
        let mut ids = parts.filter_map(|id| id.to_str()).chain([self.id.as_str()]);
        if !ids.all(|id| not_suppressed(id).unwrap_or(false)) {
            return false;
        }
        let folder = &self.parts[0].folder;
        if !self.joined && super::recording_guard::hidden(&state_dir(), folder, &self.id) {
            return false;
        }
        match &access.scope {
            ToolScope::AllMeetings => true,
            ToolScope::Meeting(id) => *id == self.id,
            _ => Catalog::load()
                .and_then(|catalog| authorize(access, &catalog))
                .is_ok_and(|scope| scope.is_none_or(|scope| scope.meeting(&self.id))),
        }
    }
}

fn folder_start_ms(id: &str) -> Option<i64> {
    id.split_once('-')?.0.parse().ok()
}

fn live_folder_state(id: &str) -> Option<&'static str> {
    let folder = live::find_folder_explicit(&meetings_dir(), id)?;
    let folder = super::meetings::listed_folder(folder).ok()??;
    let manifest = super::speakers::manifest(&folder).ok()?;
    Some(match manifest["status"].as_str()? {
        "starting" | "recording" => "recording",
        _ => "ended",
    })
}

/// A meeting being recorded comes first, then the one the cursor belongs to, then a paused one.
fn live_meetings(
    records: &[super::meeting_parts::Meeting],
    cursor: Option<&str>,
) -> Vec<LiveMeeting> {
    let in_record = |id: &str| {
        let mut parts = records.iter().flat_map(|record| &record.parts);
        parts.any(|part| part.id == id)
    };
    let mut folders: Vec<(i64, String)> = super::file_reads::dir_iter(&meetings_dir())
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|id| Some((folder_start_ms(&id)?, id)))
        .collect();
    folders.sort_unstable_by(|a, b| b.cmp(a));
    folders.truncate(LIVE_FOLDERS);
    let mut found: Vec<_> = records.iter().filter_map(LiveMeeting::joined).collect();
    let folders = folders.iter().filter(|(_, id)| !in_record(id));
    found.extend(folders.filter_map(|(_, id)| LiveMeeting::single(id)));
    found.retain(|m| m.state != "ended" || m.owns(cursor));
    found.sort_by_cached_key(|m| {
        let newest = std::cmp::Reverse(m.started_ms);
        (m.state != "recording", !m.owns(cursor), newest)
    });
    found
}

/// Reads the lines written since the cursor. The switch is read from disk before anything about a
/// meeting, so turning it off stops the next call.
fn live_transcript_data(
    a: &meetings_tools::LiveTranscript,
    access: &Access,
) -> ToolResult<BackendResponse> {
    if !access.allows_transcripts() {
        return Err("MCP_ACCESS_DENIED".into());
    }
    if !Config::live_transcript_allowed(&state_dir()) {
        return Err(LIVE_OFF.into());
    }
    let cursor = a.cursor.as_deref();
    let records = read(super::meeting_parts::list(&state_dir()))?;
    let found: Vec<_> = match &a.meeting_id {
        Some(id) => records
            .iter()
            .find(|record| record.id == *id || record.parts.iter().any(|part| part.id == *id))
            .map_or_else(|| LiveMeeting::single(id), LiveMeeting::joined)
            .into_iter()
            .collect(),
        None => live_meetings(&records, cursor),
    };
    let mut found = found.into_iter();
    let meeting = found.find(|m| m.visible(access)).ok_or(LIVE_MISSING)?;
    let mut data = json!({"id": meeting.id, "state": meeting.state, "lines": [],
        "nextCursor": null, "truncated": false, "reset": false});
    if meeting.state != "ended" {
        let limit = live::Limit {
            lines: meetings_tools::MAX_RESULTS,
            bytes: meetings_tools::TEXT_BYTES,
        };
        let new =
            live::read_since(&meeting.parts, cursor, limit, a.last_seconds).map_err(|error| {
                match error.to_string().as_str() {
                    live::BAD_CURSOR => live::BAD_CURSOR,
                    live::TOO_LARGE => live::TOO_LARGE,
                    _ => "Could not read the live transcript. Retry.",
                }
            })?;
        let mut lines = Vec::new();
        for line in new.lines {
            let at = line.seconds;
            let (h, m, s) = (at / 3600, at / 60 % 60, at % 60);
            let other = line.speaker.as_deref().unwrap_or("Them");
            lines.push(json!({"at_ms": at * 1000,
                "speaker": if line.you { "You" } else { other }, "text": line.text,
                "citation": format!("[[{}@{h:02}:{m:02}:{s:02}]]", meeting.id)}));
        }
        data["lines"] = lines.into();
        data["nextCursor"] = json!(new.next);
        data["truncated"] = json!(new.truncated);
        data["reset"] = json!(new.reset);
    }
    Ok(BackendResponse::Data {
        data,
        warnings: Vec::new(),
    })
}

fn meetings_rows(a: &meetings_tools::Filter, access: &Access) -> ToolResult<BackendResponse> {
    let query = nonblank(a.query.clone());
    let from = date_bound(a.from.as_deref())?;
    let to = date_bound(a.to.as_deref())?;
    let start_time = chrono::Utc::now();
    let since = meetings_tools::since_time(a.since.as_deref())?;
    if matches!(access.scope, ToolScope::AllMeetings) {
        return Ok(indexed(|view| {
            let index = view.index;
            let sql = |e: super::knowledge_index::Error| e.to_string();
            let projects: Projects = index
                .meta("x:projects")
                .map_err(sql)?
                .and_then(|p| serde_json::from_str(&p).ok())
                .unwrap_or_default();
            let mut rows = Vec::new();
            let mut newest = None;
            let mut push_meeting = |row: super::knowledge_index::Row,
                                    snippet: Option<(&str, &str)>|
             -> Result<(), String> {
                let payload: Value = serde_json::from_str(&row.payload)
                    .map_err(|_| "Could not read the knowledge index. Retry.")?;
                let metadata = &payload["metadata"];
                let date = metadata["date"]
                    .as_str()
                    .and_then(|d| DateTime::parse_from_rfc3339(d).ok());
                if !in_range(date, &from, &to)
                    || a.project.as_ref().is_some_and(|p| {
                        metadata["project"].as_str() != Some(projects.resolve(p).as_str())
                    })
                    || a.device.as_ref().is_some_and(|d| {
                        !metadata["device"]
                            .as_str()
                            .is_some_and(|device| d.eq_ignore_ascii_case(device))
                    })
                {
                    return Ok(());
                }
                let mut value = with_summary_freshness(
                    metadata.clone(),
                    payload["summary_out_of_date"].as_bool() == Some(true),
                );
                value["summary_version"] = payload["summary_version"].clone();
                if let Some((body, q)) = snippet {
                    value["snippet"] = json!(super::search::make_snippet(body, q).text);
                }
                let changed = serde_json::from_value(payload["changed"].clone())
                    .map_err(|_| "Could not read the knowledge index. Retry.")?;
                if !changed_after(changed, since) {
                    return Ok(());
                }
                newest = newest.max(changed);
                rows.push((row.key, value));
                Ok(())
            };
            match &query {
                Some(q) => {
                    let mut task_hits = HashMap::new();
                    if access.capabilities.is_none() {
                        for hit in index.search(q, &[Kind::Task]).map_err(sql)? {
                            task_hits.entry(hit.row.parent).or_insert(hit.body);
                        }
                    }
                    let meeting_hits = index
                        .search_filtered(q, &[Kind::Meeting], access.allows_transcripts())
                        .map_err(sql)?;
                    if task_hits.is_empty() {
                        for hit in meeting_hits {
                            push_meeting(hit.row, Some((&hit.body, q)))?;
                        }
                    } else {
                        let mut matched_keys = BTreeSet::new();
                        let mut bodies = HashMap::with_capacity(meeting_hits.len());
                        for hit in meeting_hits {
                            matched_keys.insert(hit.row.key.clone());
                            bodies.insert((hit.row.key, hit.row.recorder), hit.body);
                        }
                        for key in task_hits.keys() {
                            matched_keys.insert(key.clone());
                        }
                        let key_refs: Vec<&str> = matched_keys.iter().map(String::as_str).collect();
                        for row in index.list_by_keys(Kind::Meeting, &key_refs).map_err(sql)? {
                            let body = bodies
                                .get(&(row.key.clone(), row.recorder.clone()))
                                .or_else(|| task_hits.get(&row.key));
                            if let Some(body) = body {
                                push_meeting(row, Some((body, q)))?;
                            }
                        }
                    }
                }
                None => {
                    for row in index.list(Kind::Meeting).map_err(sql)? {
                        push_meeting(row, None)?;
                    }
                }
            }
            Ok(BackendResponse::Rows {
                rows,
                warnings: view.warnings,
                next_since: next_since(newest, since, start_time),
            })
        })?);
    }
    let catalog = Catalog::load()?;
    let authorized = authorize(access, &catalog)?;
    let mut rows = Vec::new();
    let mut newest = None;
    for m in &catalog.meetings {
        if authorized.as_ref().is_some_and(|auth| !auth.meeting(&m.id))
            || !in_range(m.started.map(|d| d.fixed_offset()), &from, &to)
            || a.project.as_ref().is_some_and(|p| {
                catalog.project(m).as_deref() != Some(catalog.projects.resolve(p).as_str())
            })
            || a.device
                .as_ref()
                .is_some_and(|d| !d.eq_ignore_ascii_case(catalog.device(m)))
        {
            continue;
        }
        let snippet = if let Some(query) = &query {
            let hit = m
                .search_hit_filtered(query, access.allows_transcripts())
                .map(|hit| hit.snippet.text)
                .or_else(|| {
                    if access.capabilities.is_some() {
                        return None;
                    }
                    catalog
                        .tasks
                        .iter()
                        .filter(|t| t.meeting_id == m.id)
                        .find_map(|t| {
                            let text = std::iter::once(t.title.as_str())
                                .chain([
                                    t.task.as_str(),
                                    t.description.as_str(),
                                    t.project.as_str(),
                                    t.team.as_str(),
                                ])
                                .chain(t.owner.as_deref())
                                .chain(t.waiting_label.as_deref())
                                .chain(t.subtasks.iter().map(|s| s.title.as_str()))
                                .collect::<Vec<_>>()
                                .join("\n");
                            (!super::search::match_ranges(&text, query).is_empty())
                                .then(|| super::search::make_snippet(&text, query).text)
                        })
                });
            let Some(hit) = hit else {
                continue;
            };
            Some(hit)
        } else {
            None
        };
        let changed = meeting_changed(m);
        if !changed_after(changed, since) {
            continue;
        }
        newest = newest.max(changed);
        let mut value = with_summary_freshness(catalog.metadata(m), m.summary_out_of_date());
        value["summary_version"] = json!(m.summary_version());
        if let Some(s) = snippet {
            value["snippet"] = json!(s);
        }
        rows.push((m.id.clone(), value));
    }
    Ok(BackendResponse::Rows {
        rows,
        warnings: catalog.warnings,
        next_since: next_since(newest, since, start_time),
    })
}

fn meeting_data(a: &meetings_tools::GetMeeting, access: &Access) -> ToolResult<BackendResponse> {
    let parts = a.parts.clone().unwrap_or_else(|| {
        if access.capabilities.is_some() {
            vec!["summary".into(), "decisions".into(), "metadata".into()]
        } else {
            vec![
                "summary".into(),
                "decisions".into(),
                "tasks".into(),
                "metadata".into(),
            ]
        }
    });
    if parts.is_empty() {
        return Err("parts must contain at least one part.".into());
    }
    if access.capabilities.is_some() && parts.iter().any(|part| part == "tasks") {
        return Err("MCP_ACCESS_DENIED".into());
    }
    if !access.allows_transcripts() && parts.iter().any(|part| part == "transcript") {
        return Err("MCP_ACCESS_DENIED".into());
    }
    if matches!(access.scope, ToolScope::AllMeetings) {
        return Ok(indexed(|view| {
            let index = view.index;
            let sql = |e: super::knowledge_index::Error| e.to_string();
            let row = index
                .get(Kind::Meeting, &a.id)
                .map_err(sql)?
                .into_iter()
                .next()
                .ok_or(
                    "Meeting not found. Use search_meetings or list_meetings to obtain an id.",
                )?;
            let payload: Value = serde_json::from_str(&row.payload)
                .map_err(|_| "Could not read the knowledge index. Retry.")?;
            let text = |field: &str| -> Result<String, String> {
                Ok(index
                    .field(Kind::Meeting, &row.key, &row.recorder, field)
                    .map_err(sql)?
                    .unwrap_or_default())
            };
            let mut value = with_summary_freshness(
                json!({"id": row.key, "summary_version": payload["summary_version"], "uri": format!("meeting://{}", row.key)}),
                payload["summary_out_of_date"].as_bool() == Some(true),
            );
            for part in &parts {
                value[part] = match part.as_str() {
                        "metadata" | "participants" | "summary" | "decisions" => payload[part.as_str()].clone(),
                        "tasks" => json!(index.children(Kind::Task, &row.key).map_err(sql)?.into_iter()
                            .map(|t| serde_json::from_str::<Value>(&t.payload).unwrap_or(Value::Null)).collect::<Vec<_>>()),
                        "notes" => text_page(&text("notes")?, a.offset, a.limit).map_err(|e| e.to_string())?,
                        "transcript" => text_page(&text("transcript")?, a.offset, a.limit).map_err(|e| e.to_string())?,
                        _ => return Err("Unknown part. Use summary, decisions, tasks, notes, transcript, participants or metadata.".into()),
                    };
            }
            Ok(BackendResponse::Data {
                data: value,
                warnings: view.warnings,
            })
        })?);
    }
    let scoped = scoped_meeting(&a.id).and_then(|meeting| {
        let catalog = Catalog::from_meetings(vec![meeting], Vec::new()).ok()?;
        let authorized = authorize(access, &catalog).ok().flatten();
        let allowed = authorized.as_ref().is_some_and(|auth| auth.meeting(&a.id));
        allowed.then_some((catalog, authorized))
    });
    let (catalog, authorized) = match scoped {
        Some(scoped) => scoped,
        None => {
            let catalog = Catalog::load()?;
            let authorized = authorize(access, &catalog)?;
            (catalog, authorized)
        }
    };
    let m = catalog
        .meetings
        .iter()
        .find(|m| m.id == a.id)
        .filter(|m| authorized.as_ref().is_none_or(|auth| auth.meeting(&m.id)))
        .ok_or("Meeting not found. Use search_meetings or list_meetings to obtain an id.")?;
    let mut value = with_summary_freshness(
        json!({"id": m.id, "summary_version": m.summary_version(), "uri": format!("meeting://{}", m.id)}),
        m.summary_out_of_date(),
    );
    for part in parts {
        value[&part] = match part.as_str() {
            "metadata" => catalog.metadata(m),
            "participants" => json!(m.summary.people),
            "summary" => {
                let mut summary = serde_json::to_value(&m.summary).map_err(|_| "Could not serialize meeting summary")?;
                summary["todo_label"] = json!("Original AI list. Read the tasks part for current tasks, edits and status.");
                summary
            },
            "decisions" => json!(m.points().filter(|p| p.kind == "decided").map(|p| json!({"text":p.text,"who":p.who,"at":p.at})).collect::<Vec<_>>()),
            "tasks" => json!(catalog.tasks.iter().filter(|t| t.meeting_id == m.id).map(|t| catalog.task(t)).collect::<Vec<_>>()),
            "notes" => text_page(&m.notes, a.offset, a.limit)?,
            "transcript" => text_page(&m.transcript_raw, a.offset, a.limit)?,
            _ => return Err("Unknown part. Use summary, decisions, tasks, notes, transcript, participants or metadata.".into()),
        };
    }
    Ok(BackendResponse::Data {
        data: value,
        warnings: catalog.warnings,
    })
}

fn task_rows(a: &meetings_tools::Tasks, access: &Access) -> ToolResult<BackendResponse> {
    let status = a.status.as_deref().unwrap_or("open");
    let start_time = chrono::Utc::now();
    let since = meetings_tools::since_time(a.since.as_deref())?;
    let catalog = Catalog::load()?;
    let authorized = authorize(access, &catalog)?;
    let mut newest = None;
    let mut changed_cache = HashMap::new();
    let mut rows: Vec<_> = catalog
        .tasks
        .iter()
        .filter(|t| {
            authorized
                .as_ref()
                .is_none_or(|auth| auth.meeting(&t.meeting_id))
                && status_matches(t, status)
                && a.mine.is_none_or(|mine| !mine || t.mine == Some(true))
                && a.project
                    .as_ref()
                    .is_none_or(|p| t.project == catalog.projects.resolve(p))
                && a.meeting_id.as_ref().is_none_or(|id| t.meeting_id == *id)
        })
        .filter(|t| {
            let changed = task_changed(&catalog, t, &mut changed_cache);
            let keep = changed_after(changed, since);
            if keep {
                newest = newest.max(changed);
            }
            keep
        })
        .map(|t| {
            let v = catalog.task(t);
            let key = if t.stable_id.is_empty() {
                v["id"].as_str().unwrap().to_owned()
            } else {
                json!([t.meeting_id, t.stable_id]).to_string()
            };
            (key, v)
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(BackendResponse::Rows {
        rows,
        warnings: catalog.warnings,
        next_since: next_since(newest, since, start_time),
    })
}

fn team_rows(a: &meetings_tools::Page, access: &Access) -> ToolResult<BackendResponse> {
    let start_time = chrono::Utc::now();
    let since = meetings_tools::since_time(a.since.as_deref())?;
    if ask_scope_of(&access.scope).is_some() {
        let catalog = Catalog::load()?;
        authorize(access, &catalog)?;
        return Ok(BackendResponse::Rows {
            rows: Vec::new(),
            warnings: catalog.warnings,
            next_since: next_since(None, since, start_time),
        });
    }
    let teams = read(TaskStore::default().load_teams())?;
    let changed = store_changed("teams.json")?.time();
    let keep = !teams.teams.is_empty() && changed_after(changed, since);
    let mut rows: Vec<_> = teams
        .teams
        .into_iter()
        .filter(|_| keep)
        .map(|t| (t.name.clone(), json!(t)))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(BackendResponse::Rows {
        rows,
        warnings: Vec::new(),
        next_since: next_since(keep.then_some(changed).flatten(), since, start_time),
    })
}

fn memory_changed_text(value: Option<&str>) -> Option<chrono::DateTime<chrono::Utc>> {
    value.and_then(|text| {
        chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|time| time.with_timezone(&chrono::Utc))
    })
}

/// When a proposal last changed: created, decided, or restored by undoing its decision. The read
/// filter and the next checkpoint both use this, so they cannot drift apart.
fn proposal_changed(p: &PendingProposal, events: &[MemoryEvent]) -> Change {
    memory_changed_text(Some(&p.created_at))
        .into_iter()
        .chain(memory_changed_text(p.decided_at.as_deref()))
        .chain(
            events
                .iter()
                .filter(|e| e.proposal_id.as_deref() == Some(p.proposal.id.as_str()))
                .filter_map(|e| memory_changed_text(e.undone_at.as_deref())),
        )
        .max()
}

fn memory_rows(a: &meetings_tools::Memory, access: &Access) -> ToolResult<BackendResponse> {
    let start_time = chrono::Utc::now();
    let since = meetings_tools::since_time(a.since.as_deref())?;
    let store = MemoryStore::default();
    let (file, company) = read(store.snapshot())?;
    let company_changed = if file.migration.is_some() {
        store_changed("memory/records.json")?
            .max(store_changed("projects.json")?)
            .max(StoreChange::Folder(
                file.records
                    .iter()
                    .filter_map(|r| memory_changed_text(Some(&r.updated_at)))
                    .max(),
            ))
            .time()
    } else {
        file_changed(&state_dir().join("memory/company.md"))
    };
    let warnings = super::sync_state::reconcile(&state_dir());
    let query = nonblank(a.query.clone()).unwrap_or_default().to_lowercase();
    let projects = read(super::TaskStore::default().load_projects())?;
    let canonical_query = projects.choose_existing(&query).map(|n| n.to_lowercase());
    let scoped = ask_scope_of(&access.scope).is_some();
    let authorized = if scoped {
        let catalog = Catalog::load()?;
        authorize(access, &catalog)?
    } else {
        None
    };
    let mut proposal_times: HashMap<String, Change> = HashMap::new();
    let mut rows: Vec<(String, Value)> = match a.scope.as_str() {
        "company" if authorized.is_some() => Vec::new(),
        "company" if !changed_after(company_changed, since) => Vec::new(),
        "company" => company
            .split("\n\n")
            .enumerate()
            .filter(|(_, text)| {
                text.to_lowercase().contains(&query)
                    || canonical_query
                        .as_ref()
                        .is_some_and(|q| text.to_lowercase().contains(q))
            })
            .flat_map(|(i, text)| {
                // Long legacy paragraphs are paged too, without dropping their tail.
                let mut chunks = Vec::new();
                let mut start = 0;
                while start < text.len() {
                    let mut end = (start + meetings_tools::TEXT_BYTES).min(text.len());
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    chunks.push((
                        format!("{i:010}/{start:010}"),
                        json!({"text": &text[start..end]}),
                    ));
                    start = end;
                }
                chunks
            })
            .collect(),
        "records" => file
            .records
            .into_iter()
            .filter(|r| r.status != RecordStatus::Forgotten)
            .filter(|r| changed_after(memory_changed_text(Some(&r.updated_at)), since))
            .filter(|r| {
                authorized
                    .as_ref()
                    .is_none_or(|auth| auth.memory.contains(&r.id))
            })
            .map(|r| (r.id.clone(), serde_json::to_value(r).unwrap()))
            .collect(),
        "proposals" => read(store.list_proposals())?
            .into_iter()
            .filter_map(|p| {
                let changed = proposal_changed(&p, &file.events);
                changed_after(changed, since).then_some((p, changed))
            })
            .filter(|(p, _)| {
                authorized
                    .as_ref()
                    .is_none_or(|auth| auth.allows_proposal_sources(&p.proposal.sources))
            })
            .map(|(p, changed)| {
                let id = p.proposal.id.clone();
                proposal_times.insert(id.clone(), changed);
                let mut value = serde_json::to_value(&p).unwrap();
                if p.created_at.is_empty() {
                    value["created_at"] = Value::Null;
                }
                (id, value)
            })
            .collect(),
        _ => return Err("scope must be company, records or proposals.".into()),
    };
    if a.scope != "company" {
        rows.retain(|(_, v)| {
            v.to_string().to_lowercase().contains(&query)
                || v.get("project")
                    .and_then(Value::as_str)
                    .is_some_and(|p| projects.project_matches_query(p, &query))
        });
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let newest = rows
        .iter()
        .filter_map(|(id, v)| match a.scope.as_str() {
            "company" => company_changed,
            "records" => memory_changed_text(v["updated_at"].as_str()),
            _ => proposal_times.get(id).copied().flatten(),
        })
        .max();
    Ok(BackendResponse::Rows {
        rows,
        warnings,
        next_since: next_since(newest, since, start_time),
    })
}

fn project_rows(a: &meetings_tools::Page, access: &Access) -> ToolResult<BackendResponse> {
    let start_time = chrono::Utc::now();
    let since = meetings_tools::since_time(a.since.as_deref())?;
    let catalog = Catalog::load()?;
    let authorized = authorize(access, &catalog)?;
    let mut names = project_names(&catalog.projects, &catalog.all_tasks);
    names.extend(catalog.meetings.iter().filter_map(|m| catalog.project(m)));
    if let Some(auth) = &authorized {
        let scoped: BTreeSet<String> = catalog
            .meetings
            .iter()
            .filter(|m| auth.meeting(&m.id))
            .filter_map(|m| catalog.project(m))
            .collect();
        names.retain(|n| scoped.contains(n));
    }
    names.sort();
    names.dedup();
    let changed = project_changed(&catalog, authorized.as_ref());
    let keep = !names.is_empty() && changed_after(changed, since);
    let rows = names
        .into_iter()
        .filter(|_| keep)
        .map(|n| (n.clone(), json!({"name":n})))
        .collect();
    Ok(BackendResponse::Rows {
        rows,
        warnings: catalog.warnings,
        next_since: next_since(keep.then_some(changed).flatten(), since, start_time),
    })
}

fn daily_check_data(a: &meetings_tools::Check, access: &Access) -> ToolResult<BackendResponse> {
    let day = NaiveDate::parse_from_str(&a.date, "%Y-%m-%d")
        .ok()
        .filter(|d| d.to_string() == a.date)
        .ok_or("date must be YYYY-MM-DD.")?;
    if !read(list_checks())?.contains(&day) {
        return Err(
            "No daily check for this date. Choose another date; this tool does not run checks."
                .into(),
        );
    }
    let report = read(load_check(day))?;
    let warnings = super::sync_state::reconcile(&state_dir());
    let report = if ask_scope_of(&access.scope).is_some() {
        let catalog = Catalog::load()?;
        let Some(authorized) = authorize(access, &catalog)? else {
            return Err("Could not resolve the access scope.".into());
        };
        scope_check(report, &authorized, &catalog)
    } else {
        report
    };
    let text = serde_json::to_string(&report).map_err(|_| "Could not serialize daily check")?;
    Ok(BackendResponse::Data {
        data: json!({"date":day.to_string(),"format":"application/json", "report":text_page(&text,a.offset,a.limit)?}),
        warnings: if ask_scope_of(&access.scope).is_some() {
            Vec::new()
        } else {
            warnings
        },
    })
}

fn finding_allowed(f: &daily_check::Finding, auth: &Authorized, catalog: &Catalog) -> bool {
    let project_allowed = |name: &str| {
        catalog
            .meetings
            .iter()
            .any(|m| auth.meeting(&m.id) && catalog.project(m).as_deref() == Some(name))
    };
    let subject_allowed = |subject: &str| {
        if let Some(task) = subject.strip_prefix("task:") {
            task.rsplit_once(':').is_some_and(|(id, index)| {
                auth.meeting(id)
                    && index.parse::<usize>().is_ok_and(|i| {
                        catalog
                            .meetings
                            .iter()
                            .any(|m| m.id == id && i < m.summary.todo.len())
                    })
            })
        } else if let Some(id) = subject.strip_prefix("memory:") {
            auth.memory.contains(id)
        } else {
            subject
                .strip_prefix("project:")
                .and_then(|s| s.split_once('|'))
                .is_some_and(|(name, topic)| !topic.trim().is_empty() && project_allowed(name))
        }
    };
    let mut refs = Vec::new();
    for text in [&f.id, &f.title, &f.explanation, &f.material_state]
        .into_iter()
        .chain(&f.project)
        .chain(&f.subject_refs)
        .chain(&f.subject_keys)
        .chain(&f.evidence)
        .chain(&f.evidence_keys)
    {
        refs.extend(citations(text));
    }
    if let Some(action) = &f.action {
        refs.push(action.meeting_id.clone());
        refs.extend(citations(&action.expected_task));
        if let Some(value) = action.value.as_str() {
            refs.extend(citations(value));
            if matches!(action.kind, daily_check::ActionKind::SetProject) && !project_allowed(value)
            {
                return false;
            }
        }
    }
    !f.evidence.is_empty()
        && f.evidence
            .iter()
            .chain(&f.evidence_keys)
            .all(|e| e.starts_with("[[") && e.ends_with("]]") && !citations(e).is_empty())
        && refs.iter().all(|id| auth.meeting(id))
        && f.project.as_deref().is_none_or(project_allowed)
        && f.subject_refs.iter().all(|s| subject_allowed(s))
        && f.subject_keys.iter().all(|key| {
            let subject = if key.starts_with("task:") {
                key.rsplit_once('@').map_or(key.as_str(), |(s, _)| s)
            } else {
                key
            };
            f.subject_refs.iter().any(|s| s == subject)
        })
}

fn scope_check(
    report: daily_check::DailyCheck,
    authorized: &Authorized,
    catalog: &Catalog,
) -> daily_check::DailyCheck {
    let findings = report
        .content
        .findings
        .into_iter()
        .filter(|f| finding_allowed(f, authorized, catalog))
        .map(|mut finding| {
            finding.action = finding
                .action
                .filter(|action| daily_check::action_target(action, &catalog.meetings).is_ok());
            finding
        })
        .collect();
    let memory_proposals = report.content.memory_proposals.into_iter().filter(|p| {
        p.target_id.as_ref().is_none_or(|id| authorized.memory.contains(id))
            && !p.sources.is_empty()
            && p.sources.iter().all(|s| matches!(s, MemorySource::Meeting { reference } if citation_allowed(reference, authorized)))
            && serde_json::to_string(p).is_ok_and(|text| citation_allowed(&text, authorized))
    }).collect();
    daily_check::DailyCheck {
        schema_version: report.schema_version,
        date: report.date,
        runner: String::new(),
        prompt_bytes: 0,
        elapsed_seconds: 0.0,
        meeting_count: 0,
        task_count: 0,
        kb: daily_check::KbSnapshot {
            revision: String::new(),
            captured_at: String::new(),
            path: Default::default(),
            stale: false,
        },
        warnings: Vec::new(),
        memory_updated: false,
        content: daily_check::CheckContent {
            findings,
            memory_proposals,
            ..Default::default()
        },
    }
}

fn propose_memory_data(
    a: &meetings_tools::Proposal,
    access: &Access,
) -> ToolResult<BackendResponse> {
    let uncited = a.source_meeting_id.is_none();
    if uncited && ask_scope_of(&access.scope).is_some() {
        authorize(access, &Catalog::load()?)?;
    }
    let mut warnings = Vec::new();
    let sources = if let Some(id) = &a.source_meeting_id {
        let missing = "Source meeting not found. Search for a valid id or omit source_meeting_id.";
        if ask_scope_of(&access.scope).is_some() {
            let catalog = Catalog::load()?;
            warnings = catalog.warnings.clone();
            let authorized = authorize(access, &catalog)?;
            if !catalog.meetings.iter().any(|m| m.id == *id)
                || authorized.as_ref().is_some_and(|auth| !auth.meeting(id))
            {
                return Err(missing.into());
            }
        } else {
            let (meetings, errors) = scan();
            warnings = errors;
            if !meetings.iter().any(|m| m.id == *id) {
                return Err(missing.into());
            }
        }
        vec![MemorySource::Meeting {
            reference: format!("[[{id}]]"),
        }]
    } else {
        vec![]
    };
    let mut proposal = MemoryProposal {
        id: String::new(),
        op: ProposalOp::Add,
        target_id: None,
        text: a.text.trim().into(),
        record_type: RecordType::Story,
        project: None,
        people: vec![],
        sources,
        rationale: if uncited {
            format!(
                "Submitted through Sidenote MCP; no meeting cited.\n{}",
                a.reason.trim()
            )
        } else {
            a.reason.trim().into()
        },
        target_updated_at: None,
    };
    proposal.id = proposal_id(&proposal);
    let store = MemoryStore::default();
    store.stage_agent_proposal(&proposal).map_err(|_| "Could not queue the proposal. Retry after any active app edit finishes; check local journal integrity and folder permissions if it persists. Repeating this proposal is safe.")?;
    let saved = read(store.load())?.proposals.into_iter().find(|p| p.proposal.id == proposal.id)
        .ok_or("Proposal was blocked by the user's forgotten-source policy. Accepted memory was not changed.")?;
    Ok(BackendResponse::Data {
        data: json!({"id": saved.proposal.id,"status": saved.status,"reviewRequired":saved.status == ProposalStatus::Pending}),
        warnings,
    })
}

fn propose_task_data(
    a: &meetings_tools::TaskProposal,
    access: &Access,
) -> ToolResult<BackendResponse> {
    let mut warnings = Vec::new();
    if let Some(id) = &a.source_meeting_id {
        if access.capabilities.is_some() && !access.allows_tool("get_meeting") {
            return Err("MCP_ACCESS_DENIED".into());
        }
        let missing = "Source meeting not found. Search for a valid id or omit source_meeting_id.";
        if ask_scope_of(&access.scope).is_some() {
            let catalog = Catalog::load()?;
            warnings = catalog.warnings.clone();
            let authorized = authorize(access, &catalog).map_err(|_| {
                if access.capabilities.is_some() {
                    ToolError::new("MCP_ACCESS_DENIED")
                } else {
                    ToolError::new("Scope unavailable.")
                }
            })?;
            if !catalog.meetings.iter().any(|m| m.id == *id)
                || authorized.as_ref().is_some_and(|auth| !auth.meeting(id))
            {
                return Err(missing.into());
            }
        } else {
            let (meetings, errors) = scan();
            warnings = errors;
            if !meetings.iter().any(|m| m.id == *id) {
                return Err(missing.into());
            }
        }
    } else if ask_scope_of(&access.scope).is_some() {
        authorize(access, &Catalog::load()?).map_err(|_| ToolError::new("MCP_ACCESS_DENIED"))?;
    }
    if access.capabilities.is_some() {
        warnings.clear();
    }
    let draft = super::task_proposals::TaskProposalDraft {
        title: a.title.trim().into(),
        reason: a.reason.trim().into(),
        description: a.description.as_deref().map(|s| s.trim().into()),
        source_meeting_id: a.source_meeting_id.clone(),
        due: a.due.as_deref().map(|s| s.trim().into()),
        owner: a.owner.as_deref().map(|s| s.trim().into()),
        project: a.project.as_deref().map(|s| s.trim().into()),
    };
    let saved = super::task_proposals::TaskProposalStore::default()
        .stage(&draft)
        .map_err(
            |_| "Could not queue the task proposal. Check local folder permissions and retry.",
        )?;
    let pending = saved.status == meetings_domain::proposal::ProposalStatus::Pending;
    Ok(BackendResponse::Data {
        data: json!({
            "id": saved.id,
            "status": saved.status,
            "reviewRequired": pending,
        }),
        warnings,
    })
}

/// Executes an operation against a fresh merged view; the return value is independent of MCP.
pub fn call_with_access(name: &str, arguments: Value, access: &Access) -> Result<Value, String> {
    meetings_tools::call(&LocalBackend, name, arguments, access)
        .map_err(|error| error.message().to_owned())
}

/// Executes an operation against a fresh merged view; the return value is independent of MCP.
pub fn call(name: &str, arguments: Value) -> Result<Value, String> {
    call_with_access(name, arguments, &process_access())
}

pub fn meeting_resource_with_access(uri: &str, access: &Access) -> Result<String, String> {
    if !access.allows_tool("get_meeting") {
        return Err("MCP_ACCESS_DENIED".into());
    }
    let id = uri
        .strip_prefix("meeting://")
        .ok_or("Use a meeting://<id> URI returned by search_meetings.")?;
    let result = call_with_access(
        "get_meeting",
        json!({"id":id,"parts":["metadata","summary","decisions"]}),
        access,
    )?;
    serde_json::to_string_pretty(&result).map_err(|_| "Could not read summary resource".into())
}

pub fn meeting_resource(uri: &str) -> Result<String, String> {
    meeting_resource_with_access(uri, &process_access())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::store_io;
    use meetings_tools::page;
    #[test]
    fn scoped_proposals_cannot_include_annotation_sources() {
        let auth = Authorized {
            meetings: BTreeSet::from(["123-4".into()]),
            people: BTreeSet::new(),
            organizations: BTreeSet::new(),
            memory: BTreeSet::new(),
        };
        let mut sources = vec![MemorySource::Meeting {
            reference: "[[123-4]]".into(),
        }];
        assert!(auth.allows_proposal_sources(&sources));
        sources.push(MemorySource::Kb {
            path: "sidenote:annotation:v1:61:0:1".into(),
            revision: None,
        });
        assert!(!auth.allows_proposal_sources(&sources));
        sources.reverse();
        assert!(!auth.allows_proposal_sources(&sources));
    }

    #[test]
    fn relay_time_survives_folder_and_missing_dependencies() {
        let now = chrono::Utc::now();
        let since = Some(now.fixed_offset());
        let folder = StoreChange::Folder(Some(now));
        let missing = StoreChange::Folder(None);
        assert_eq!(folder.max(missing).time(), Some(now));
        for change in [
            folder.max(StoreChange::Relay),
            StoreChange::Relay.max(folder),
        ] {
            let time = change.max(missing).time();
            assert_eq!(time, None);
            assert!(changed_after(time, since));
            assert_eq!(
                next_since(time, since, now),
                next_since(Some(now), since, now)
            );
        }
    }

    #[cfg(all(windows, feature = "dev"))]
    #[test]
    fn preview_supplies_shared_stores_including_unjournaled_teams() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        use super::super::{relay_preview, sync_state::relay_supplies};
        let mut settings = relay_preview::Settings::load(root.path())?;
        settings.enabled = true;
        settings.save(root.path())?;
        for store in ["organizations.json", "projects.json", "teams.json"] {
            assert!(relay_supplies(root.path(), store)?);
        }
        assert!(!relay_supplies(root.path(), "companies.json")?);
        relay_preview::disconnect(root.path())?;
        Ok(())
    }

    fn catalog() -> Catalog {
        let summary = serde_json::from_value(json!({"title":"Launch", "todo":[
            {"id":"first","title":"Send release","description":"Include changelog","owner":"A C","status":"waiting","waiting_on":{"task_id":"blocker"},"subtasks":[{"id":"child","title":"Read proof"}]},
            {"id":"blocker","title":"Approve release","status":"review"}
        ]})).unwrap();
        let meeting = Meeting {
            folder: Default::default(),
            device: None,
            source_device_id: None,
            id: "100-1".into(),
            title: "Launch".into(),
            diary_title: "Launch".into(),
            summary,
            summary_raw: String::new(),
            draft_raw: String::new(),
            transcript_raw: String::new(),
            routed: None,
            routed_revision: String::new(),
            summary_language: None,
            interrupted: false,
            notes_freshness: Default::default(),
            notes: "Typed-only caf\u{e9} notes".into(),
            lines: Default::default(),
            started: None,
            minutes: None,
            export_path: None,
            tags: Vec::new(),
            search: "launch\ntyped-only caf\u{e9} notes".into(),
        };
        let mut overrides = Overrides::default();
        overrides
            .tasks
            .entry(meeting.id.clone())
            .or_default()
            .insert(
                "id:first".into(),
                serde_json::from_value(
                    json!({"task":"Send release","subtask_ticks":{"sub:5:first:5:child":true}}),
                )
                .unwrap(),
            );
        overrides.manual.push(
            serde_json::from_value(json!({"id":"manual","task":"Call","owner":"A C"})).unwrap(),
        );
        let projects = Projects::default();
        let pipeline = Pipeline::default();
        let mut tasks = build_tasks(
            std::slice::from_ref(&meeting),
            &pipeline,
            &projects,
            &overrides,
            &HashMap::new(),
        );
        let teams: Teams = serde_json::from_value(json!({"teams":[{"name":"Design","members":["Alex Chen"],"aliases":{"A C":"Alex Chen"}}]})).unwrap();
        teams.apply(&mut tasks);
        let mut meeting_index = HashMap::new();
        meeting_index.insert(meeting.id.clone(), 0);
        let mut tasks_by_meeting: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, t) in tasks.iter().enumerate() {
            tasks_by_meeting
                .entry(t.meeting_id.clone())
                .or_default()
                .push(idx);
        }
        Catalog {
            meetings: vec![meeting],
            meeting_index,
            tasks: tasks.clone(),
            all_tasks: tasks,
            tasks_by_meeting,
            pipeline,
            projects,
            warnings: vec![],
            ticks: HashMap::new(),
            overrides_changed: StoreChange::Folder(None),
            local_device: "Laptop".into(),
        }
    }
    #[test]
    fn unreadable_meeting_inputs_warn_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("100-1");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("english-summary.json"), r#"{"title":"Test"}"#).unwrap();
        let build = || {
            let mut c = catalog();
            (c.meetings, c.warnings) = super::super::meetings::scan_in(dir.path());
            c.pipeline = super::super::tasks::load_pipeline_reporting(&c.meetings, &mut c.warnings);
            c.sources().unwrap().warnings
        };
        assert!(build().is_empty());
        for name in [
            "tasks.json",
            "notes.md",
            "english-transcript.md",
            "manifest.json",
        ] {
            let path = folder.join(name);
            std::fs::create_dir(&path).unwrap();
            assert!(!build().is_empty(), "{name}");
            std::fs::remove_dir(path).unwrap();
        }
        std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
        assert!(build().is_empty());
        std::fs::create_dir(folder.join("quick-title.json")).unwrap();
        assert!(!build().is_empty(), "quick-title.json");
    }

    #[test]
    fn knowledge_index_warns_only_for_unreadable_notes() {
        let dir = tempfile::tempdir().unwrap();
        let build = || {
            let mut c = catalog();
            c.meetings[0].folder = dir.path().to_owned();
            c.meetings[0].notes = super::super::live::read_notes(dir.path());
            c.sources().unwrap().warnings
        };
        assert!(build().is_empty());
        std::fs::create_dir(dir.path().join("notes.md")).unwrap();
        assert_eq!(build(), ["Could not read notes for meeting 100-1"]);
    }

    #[test]
    fn knowledge_index_day_bounds_use_current_local_date() {
        let instant = DateTime::parse_from_rfc3339("2026-01-01T12:00:00Z").unwrap();
        let day = instant.with_timezone(&chrono::Local).date_naive();
        for hours in [-13, 13] {
            let stored = instant.with_timezone(&FixedOffset::east_opt(hours * 3600).unwrap());
            assert!(in_range(
                Some(stored),
                &Some(Bound::Day(day)),
                &Some(Bound::Day(day))
            ));
        }
    }

    #[test]
    fn summary_fields_do_not_match_across_boundaries() {
        let mut c = catalog();
        c.meetings[0].summary.kind = "Review".into();
        let built = c.sources().unwrap();
        let fields = &built.sources[0].fields;
        assert!(fields.iter().any(|(_, text)| text == "Review"));
        assert!(
            !fields
                .iter()
                .any(|(_, text)| text.to_lowercase().contains("launch\nreview"))
        );
    }

    #[test]
    fn repeated_title_only_tasks_round_trip() {
        let mut c = catalog();
        c.meetings[0].summary.todo = serde_json::from_value(json!([
            {"id":"first","title":"Send release"},{"id":"second","title":"Send release"}
        ]))
        .unwrap();
        c.tasks = build_tasks(
            &c.meetings,
            &Pipeline::default(),
            &Projects::default(),
            &Overrides::default(),
            &HashMap::new(),
        );
        assert_eq!(c.tasks.len(), 2);
        assert_ne!(c.task(&c.tasks[0])["id"], c.task(&c.tasks[1])["id"]);
        for task in &c.tasks {
            let id = task_public_id(&c, task);
            assert_eq!(find_task(&c, &id).unwrap().stable_id, task.stable_id);
        }
    }

    #[test]
    fn literal_task_suffixes_never_collide() {
        for ids in [["x", "x", "x#1"], ["x", "x#1", "x"]] {
            let mut c = catalog();
            assert_eq!(c.tasks.len(), 3);
            for (task, id) in c.tasks.iter_mut().zip(ids) {
                task.manual = true;
                task.meeting_id = id.into();
            }
            let keys: std::collections::HashSet<_> = c
                .sources()
                .unwrap()
                .sources
                .into_iter()
                .filter(|s| s.kind == Kind::Task)
                .map(|s| s.key)
                .collect();
            assert_eq!(keys.len(), 3);
        }
    }

    #[test]
    fn blank_list_queries_are_unfiltered() {
        for q in ["", "  \t\n"] {
            assert_eq!(nonblank(Some(q.into())), None);
        }
        assert_eq!(nonblank(Some("launch".into())).as_deref(), Some("launch"));
    }

    #[test]
    fn task_fields_use_effective_values_for_meeting_and_manual_tasks() {
        let c = catalog();
        let task = c.tasks.iter().find(|t| t.stable_id == "first").unwrap();
        let value = c.task(task);
        assert_eq!(value["stable_id"], "first");
        assert_eq!(value["title"], "Send release");
        assert_eq!(value["task"], "Send release");
        assert_eq!(value["description"], "Include changelog");
        assert_eq!(value["subtasks"][0]["done"], true);
        assert_eq!(value["waiting_on"]["task_id"], "blocker");
        assert_eq!(value["waiting_label"], "Approve release");
        assert_eq!(value["status"], "waiting");
        assert_eq!(value["status_label"], "Waiting on");
        assert_eq!(value["owner"], "Alex Chen");
        assert_eq!(value["team"], "Design");
        let manual = c.task(c.tasks.iter().find(|t| t.manual).unwrap());
        assert_eq!(manual["stable_id"], "manual");
        assert_eq!(manual["owner"], "Alex Chen");
        assert_eq!(manual["team"], "Design");
    }
    #[test]
    fn stable_id_survives_task_text_changes() {
        let c = catalog();
        let mut task = c
            .tasks
            .iter()
            .find(|t| t.stable_id == "first")
            .unwrap()
            .clone();
        let before = c.task(&task);
        task.task = "Revised task text".into();
        let after = c.task(&task);
        assert_eq!(before["stable_id"], after["stable_id"]);
        assert_ne!(before["id"], after["id"]);
    }
    #[test]
    fn four_way_and_legacy_status_filters_match_effective_status() {
        let c = catalog();
        let mut t = c.tasks[0].clone();
        for (state, expected) in [
            (TaskStatus::Todo, "todo"),
            (TaskStatus::Waiting, "waiting"),
            (TaskStatus::Review, "review"),
        ] {
            t.status = state;
            for done in [false, true] {
                t.done = done;
                let effective = if done { "done" } else { expected };
                assert_eq!(task_status(&t), effective);
                for status in ["todo", "waiting", "review", "done", "open", "all"] {
                    assert_eq!(
                        status_matches(&t, status),
                        status == effective || status == "all" || (status == "open" && !done)
                    );
                }
            }
        }
    }
    #[test]
    fn typed_notes_search_and_pages_preserve_utf8() {
        let c = catalog();
        let m = &c.meetings[0];
        let hit = m.search_hit("CAF\u{c9}").unwrap();
        assert_eq!(hit.source, SearchSource::Notes);
        assert!(hit.snippet.text.contains("caf\u{e9}"));
        let first = text_page(&m.notes, None, Some(15)).unwrap();
        let offset = first["nextOffset"].as_u64().unwrap() as usize;
        let last = text_page(&m.notes, Some(offset), None).unwrap();
        assert_eq!(
            format!(
                "{}{}",
                first["text"].as_str().unwrap(),
                last["text"].as_str().unwrap()
            ),
            m.notes
        );
        assert!(text_page(&m.notes, Some(15), None).is_err());
    }
    #[test]
    fn teams_are_feature_aware_and_paged() {
        assert!(matches!(
            Feature::for_tool("list_teams"),
            Some(Feature::Tasks)
        ));
        let teams: Teams = serde_json::from_value(json!({"teams":[{"name":"Design","members":["Alex"],"aliases":{"A":"Alex"}},{"name":"Ops"}]})).unwrap();
        let rows: Vec<_> = teams
            .teams
            .iter()
            .map(|t| (t.name.clone(), json!(t)))
            .collect();
        let first = page(rows.clone(), Some(1), None, "teams").unwrap();
        assert_eq!(first["items"][0]["members"][0], "Alex");
        assert_eq!(first["items"][0]["aliases"]["A"], "Alex");
        assert_eq!(first["hasMore"], true);
        let next = page(rows, Some(1), first["nextCursor"].as_str(), "teams").unwrap();
        assert_eq!(next["items"][0]["name"], "Ops");
        assert_eq!(next["hasMore"], false);
    }
    #[test]
    fn experimental_tools_recheck_saved_switches() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        store_io::write(&root.join("config.json"), &json!({
            "version": 1,
            "features": {"memory": true, "daily_check": true, "people": true, "projects": true, "tasks": true},
            "notes": {},
        })).unwrap();
        let features = [
            ("get_memory", Feature::Memory),
            ("propose_memory", Feature::Memory),
            ("get_daily_check", Feature::Memory),
            ("list_projects", Feature::Projects),
            ("list_teams", Feature::People),
        ];
        let mut config = Config::load_in(root).unwrap();
        for (tool, feature) in features {
            assert!(require_tool_enabled(root, tool).is_ok(), "{tool}");
            config.features.toggle(feature);
            config.save(root).unwrap();
            assert!(require_tool_enabled(root, tool).is_err(), "{tool}");
            config.features.toggle(feature);
            config.save(root).unwrap();
        }
    }

    #[test]
    fn stable_ask_tools_remain_available_with_experiments_off() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut config = Config::default();
        for feature in Feature::EXPERIMENTAL {
            if config.features.enabled(feature) {
                config.features.toggle(feature);
            }
        }
        config.notes = Some(crate::core::notes::NotesSettings::default());
        store_io::write(&root.join("config.json"), &config).unwrap();
        for name in [
            "list_meetings",
            "search_meetings",
            "get_meeting",
            "list_tasks",
        ] {
            assert!(
                Feature::for_tool(name)
                    .is_none_or(|feature| feature.capability() == Capability::StableWindows),
                "{name}"
            );
            assert!(require_tool_enabled(root, name).is_ok(), "{name}");
        }
    }
    struct ScopedState {
        root: tempfile::TempDir,
        previous: Option<crate::core::TestScopedPaths>,
    }

    impl ScopedState {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let state = root.path().join("state");
            let meetings = root.path().join("meetings");
            let peers = root.path().join("peers");
            for folder in [&state, &meetings, &peers] {
                std::fs::create_dir_all(folder).unwrap();
            }
            let previous =
                crate::core::set_test_scoped_paths((Some(state), Some(meetings), Some(peers)));
            Self { root, previous }
        }
    }

    impl Drop for ScopedState {
        fn drop(&mut self) {
            crate::core::restore_test_scoped_paths(self.previous.take());
        }
    }

    fn write_fixture(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn kb_roster_repo(root: &Path, markdown: &str) -> PathBuf {
        let repo = root.join("kb-repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new(if cfg!(windows) { "git.exe" } else { "git" })
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Synthetic"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        std::fs::write(repo.join("people.md"), markdown).unwrap();
        git(&["add", "people.md"]);
        git(&["commit", "-qm", "roster"]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        repo
    }

    fn write_kb_config(state: &Path, repo: &Path) {
        write_fixture(
            &state.join("config.json"),
            &json!({
                "version": 1,
                "features": {"memory": true, "daily_check": true, "people": true, "projects": true, "tasks": true},
                "knowledge_base": {
                    "repo_path": repo.to_string_lossy(),
                    "revision": "origin/main",
                    "people_roster_source": "people.md"
                },
                "notes": {}
            })
            .to_string(),
        );
    }

    fn write_meeting(folder: &Path, title: &str, people: &[&str]) {
        std::fs::create_dir_all(folder).unwrap();
        write_fixture(
            &folder.join("manifest.json"),
            r#"{"status":"complete","created_at_ms":1767225600000,"ended_at_ms":1767229200000}"#,
        );
        write_fixture(
            &folder.join("english-summary.json"),
            &json!({"title":title,"people":people,"context":[],"topics":[],"todo":[]}).to_string(),
        );
        write_fixture(&folder.join("english-transcript.md"), "");
        write_fixture(&folder.join("notes.md"), "Synthetic typed notes\n");
    }

    #[test]
    fn summary_readers_follow_edits_and_reverts_in_one_process() {
        use crate::core::{
            export,
            summary_edits::{Field, Store},
        };
        let _scoped = ScopedState::new();
        let state = state_dir();
        let folder = meetings_dir().join("300-1");
        write_meeting(&folder, "Northwind", &[]);
        write_fixture(
            &state.join("config.json"),
            r#"{"version":1,"features":{"tasks":true},"notes":{}}"#,
        );
        let store = Store::new(&state, &folder, "300-1");
        write_fixture(&folder.join("transcript.ndjson"), "");
        crate::core::notes::source::sweep_meeting(&state, &meetings_dir(), "300-1").unwrap();
        let check = |wanted: &str, removed: &str, version: &str, stale: bool| {
            for access in [
                Access::local_all(),
                Access::scoped(ToolScope::Meeting("300-1".into())),
            ] {
                let read =
                    |name, args| call_with_access(name, args, &access).unwrap()["data"].take();
                for (name, args) in [
                    ("get_meeting", json!({"id":"300-1","parts":["summary"]})),
                    ("fetch", json!({"id":"meeting:300-1"})),
                    ("list_meetings", json!({})),
                    ("search", json!({"query":wanted,"kinds":["meeting"]})),
                    ("search_meetings", json!({"query":wanted})),
                ] {
                    let data = read(name, args);
                    let row = data.get("items").map_or(&data, |items| &items[0]);
                    assert_eq!(row["summary_version"], version, "{name}: {row}");
                    assert_eq!(
                        row.get("summary_out_of_date"),
                        stale.then_some(&Value::Bool(true)),
                        "{name}: {row}"
                    );
                    assert!(row.to_string().contains(wanted), "{name}: {row}");
                    assert!(!row.to_string().contains(removed), "{name}: {row}");
                }
                for name in ["search", "search_meetings"] {
                    assert_eq!(read(name, json!({"query":removed}))["items"], json!([]));
                }
            }
            let m = Meeting::load(&folder).unwrap();
            assert!(m.search_hit(wanted).is_some());
            assert!(m.search_hit(removed).is_none());
            let copy = export::notes_markdown(&m);
            let file = export::export_markdown(&m);
            for text in [&copy, &file] {
                assert!(text.contains(wanted));
                assert!(!text.contains(removed));
                assert_eq!(
                    text.contains("Summary edited by you"),
                    version == "user_edited"
                );
            }
            (copy, file)
        };
        let original = check("Northwind", "Contoso", "ai_original", false);
        let receipt = state.join("local/notes-receipts-v1/300-1.json");
        let (bytes, stamp) = crate::core::meeting_router::inputs::Snapshot::read_stamped(
            &folder.join("english-summary.json"),
            crate::core::file_reads::SUMMARY_MAX,
        )
        .unwrap();
        write_fixture(
            &receipt,
            &json!([null, {
                "revision": format!("t1:{}", blake3::hash(b"earlier")),
                "digest": blake3::hash(&bytes).to_hex().to_string(),
                "stamp": stamp
            }])
            .to_string(),
        );
        check("Northwind", "Contoso", "ai_original", true);
        std::fs::remove_file(receipt).unwrap();
        check("Northwind", "Contoso", "ai_original", false);
        let title = || store.current(Field::Title).unwrap();
        store.save(Field::Title, &title(), "Contoso").unwrap();
        check("Contoso", "Northwind", "user_edited", false);
        store
            .revert_to_original(&[(Field::Title, title())])
            .unwrap();
        assert_eq!(
            check("Northwind", "Contoso", "ai_original", false),
            original
        );
    }

    type SearchAnswer = (Vec<(String, Value)>, Vec<String>, Option<String>);

    fn search_answer(response: BackendResponse) -> SearchAnswer {
        let BackendResponse::Rows {
            rows,
            warnings,
            next_since,
        } = response
        else {
            panic!("search returned data")
        };
        (rows, warnings, next_since)
    }

    /// Answers from the index and reports whether that read had to rebuild it. The stamp leaves
    /// out the mutation counter, which other tests in this process raise.
    fn search_index(
        a: &meetings_tools::Search,
        since: Option<DateTime<FixedOffset>>,
        start: DateTime<chrono::Utc>,
    ) -> (SearchAnswer, bool) {
        let roots = Roots {
            generation: None,
            ..Roots::current()
        };
        with_fresh(
            &roots,
            || Catalog::load()?.sources(),
            |view| {
                let refreshed = view.refreshed;
                search_rows_indexed(a, &Access::local_all(), view, since, start)
                    .map(|response| (search_answer(response), refreshed))
            },
        )
        .unwrap()
    }

    /// Writes one meeting to each folder. "Lantern" is in every meeting but the last one.
    fn write_search_catalog() -> [(PathBuf, DateTime<FixedOffset>); 4] {
        let state = state_dir();
        let local = meetings_dir();
        let folders = [
            local.join("100-1"),
            local.join("200-1"),
            peers_dir().join("peer-device/300-1"),
            local.join("400-1"),
        ];
        write_meeting(&folders[0], "Harbour survey", &["mira fennick"]);
        write_meeting(&folders[1], "लॉन्च समीक्षा", &["Mira Fennick"]);
        write_meeting(&folders[2], "Tidal review", &["Tomas Quill"]);
        write_meeting(&folders[3], "Budget recap", &["Odette Crane"]);
        for (folder, title, person, context, task) in [
            (
                &folders[0],
                "Harbour survey",
                "mira fennick",
                "LANTERN depths",
                "q7 sounding",
            ),
            (
                &folders[1],
                "लॉन्च समीक्षा",
                "Mira Fennick",
                "LANTERN dates",
                "लॉन्च सूची",
            ),
            (
                &folders[2],
                "Tidal review",
                "Tomas Quill",
                "LANTERN gauges",
                "Read gauges",
            ),
        ] {
            write_fixture(
                &folder.join("english-summary.json"),
                &json!({"title": title, "people": [person], "context": [context], "topics": [],
                    "todo": [{"id": "first", "task": task, "title": task,
                        "description": "Bring the lantern", "status": "todo"}]})
                .to_string(),
            );
            write_fixture(
                &folder.join("english-transcript.md"),
                "[00:01:00.000] Tomas (English): ordinary words.\n",
            );
        }
        write_fixture(
            &state.join("task-overrides.json"),
            r#"{"tasks":{"100-1":{"0":{"project":"Lantern q7 Project"}}}}"#,
        );
        TaskStore::new(state.clone())
            .update_org("org-1", |org| org.name = "Lantern Works".into())
            .unwrap();
        write_fixture(
            &state.join("companies.json"),
            &json!({"catalog": {"records": {"org-1": {"id": "org-1", "name": "Lantern Works",
                "domain": null, "aliases": [], "notes": ""}}, "people": {}, "migrated": true},
                "undo": null})
            .to_string(),
        );
        write_fixture(
            &state.join("config.json"),
            r#"{"version":1,"features":{"people":true,"projects":true,"tasks":true},"notes":{}}"#,
        );
        let [first, second, peer, unrelated] = folders;
        let at = |time| DateTime::parse_from_rfc3339(time).unwrap();
        [
            (first, at("2025-03-02T03:04:05Z")),
            (second, at("2025-03-03T04:05:06Z")),
            (peer, at("2025-03-04T05:06:07Z")),
            (unrelated, at("2025-03-05T06:07:08Z")),
        ]
    }

    /// One read of each kind first settles the old-format stores, so one warm-up call is enough.
    #[test]
    fn indexed_search_matches_the_catalog_search_for_every_kind() {
        let _scoped = ScopedState::new();
        let meetings = write_search_catalog();
        let request = |query: &str, kind: Option<&str>| meetings_tools::Search {
            query: query.into(),
            kinds: kind.map(|kind| vec![kind.into()]),
            ..Default::default()
        };
        let catalog = |a: &meetings_tools::Search, since, start| {
            search_answer(search_rows_catalog(a, &Access::local_all(), since, start).unwrap())
        };
        let start = chrono::Utc::now();
        catalog(&request("lantern", None), None, start);
        Catalog::load().unwrap().sources().unwrap();
        for (folder, time) in &meetings {
            for entry in std::fs::read_dir(folder).unwrap() {
                std::fs::File::options()
                    .write(true)
                    .open(entry.unwrap().path())
                    .unwrap()
                    .set_modified((*time).into())
                    .unwrap();
            }
        }

        let kinds = [
            None,
            Some("meeting"),
            Some("person"),
            Some("organization"),
            Some("project"),
            Some("task"),
        ];
        let mut cases = Vec::new();
        for query in ["lantern", "लॉन्च", "लॉ", "q7", "mira fennick", "tidal", ""] {
            cases.extend(kinds.map(|kind| (query, kind, None)));
        }
        cases.extend(kinds.map(|kind| ("lantern", kind, Some(meetings[0].1))));

        let start = chrono::Utc::now();
        let (_, refreshed) = search_index(&request("lantern", None), None, start);
        assert!(refreshed, "the warm-up call builds the index");
        let loads = catalog_loads();
        let indexed: Vec<SearchAnswer> = cases
            .iter()
            .map(|&(query, kind, since)| {
                let (answer, refreshed) = search_index(&request(query, kind), since, start);
                assert!(!refreshed, "{query:?} {kind:?} rebuilt the index");
                answer
            })
            .collect();
        assert_eq!(
            catalog_loads(),
            loads,
            "an indexed search loaded the catalog"
        );

        for (&(query, kind, since), indexed) in cases.iter().zip(&indexed) {
            let expected = catalog(&request(query, kind), since, start);
            assert_eq!(indexed, &expected, "{query:?} {kind:?} since {since:?}");
            assert!(expected.1.is_empty(), "{:?}", expected.1);
        }

        let answer = |query, kind, since| {
            let at = cases.iter().position(|case| *case == (query, kind, since));
            let (rows, _, next_since) = &indexed[at.unwrap()];
            let rows: Vec<_> = rows
                .iter()
                .map(|(id, row)| (id.as_str(), row["title"].as_str().unwrap()))
                .collect();
            (rows, next_since.as_deref())
        };
        let task = |meeting: &str, text: &str| {
            format!(
                "task:{meeting}/{}/0",
                blake3::hash(text.as_bytes()).to_hex()
            )
        };
        let (sounding, list, gauges) = (
            task("100-1", "q7 sounding"),
            task("200-1", "लॉन्च सूची"),
            task("300-1", "Read gauges"),
        );
        let harbour = ("meeting:100-1", "Harbour survey");
        let launch = ("meeting:200-1", "लॉन्च समीक्षा");
        let tidal = ("meeting:300-1", "Tidal review");
        let project = ("project:Lantern q7 Project", "Lantern q7 Project");
        assert_eq!(
            answer("lantern", None, None).0,
            [
                harbour,
                launch,
                tidal,
                ("organization:org-1", "Lantern Works"),
                project,
                (sounding.as_str(), "q7 sounding"),
                (list.as_str(), "लॉन्च सूची"),
                (gauges.as_str(), "Read gauges"),
            ]
        );
        for query in ["लॉन्च", "लॉ"] {
            assert_eq!(
                answer(query, None, None).0,
                [launch, (list.as_str(), "लॉन्च सूची")],
                "{query}"
            );
        }
        assert_eq!(
            answer("q7", None, None).0,
            [harbour, project, (sounding.as_str(), "q7 sounding")]
        );
        assert_eq!(
            answer("mira fennick", Some("person"), None),
            (
                vec![("person:mira fennick", "Mira Fennick")],
                Some("2025-03-03T04:05:06.000Z")
            )
        );
        assert_eq!(
            answer("lantern", Some("meeting"), None),
            (
                vec![harbour, launch, tidal],
                Some("2025-03-04T05:06:07.000Z")
            )
        );
        assert_eq!(
            answer("lantern", Some("meeting"), Some(meetings[0].1)),
            (vec![launch, tidal], Some("2025-03-04T05:06:07.000Z"))
        );
    }

    #[test]
    fn number_labels_are_not_people_in_agent_tools() {
        let _scoped = ScopedState::new();
        let state = state_dir();
        write_fixture(
            &state.join("config.json"),
            r#"{"version":1,"features":{"people":true,"tasks":true},"notes":{}}"#,
        );
        let folder = meetings_dir().join("300-1");
        write_meeting(&folder, "Planning", &[]);
        let summary = folder.join("english-summary.json");
        let saved = json!({
            "title": "Planning",
            "people": ["Speaker 1", "Speaker_1", "speaker 12", "Mira Fennick"],
            "todo": [{"id": "first", "title": "Send it", "owner": "Speaker 1"}],
        })
        .to_string();
        write_fixture(&summary, &saved);
        TaskStore::new(state.clone())
            .update_org("org-1", |org| org.name = "Acme".into())
            .unwrap();
        write_fixture(
            &state.join("companies.json"),
            &json!({
                "catalog": {
                    "records": {"org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""}},
                    "people": {
                        "speaker 2": {"company_id":"org-1","email":null},
                        "mira fennick": {"company_id":"org-1","email":null}
                    },
                    "migrated": true
                },
                "undo": null
            })
            .to_string(),
        );

        let catalog = Catalog::load().unwrap();
        assert_eq!(
            people_index(&catalog, None),
            BTreeSet::from(["Mira Fennick".to_owned()])
        );
        assert_eq!(catalog.all_tasks[0].owner.as_deref(), Some("Speaker 1"));
        let built = catalog.sources().unwrap();
        let indexed: Vec<_> = built
            .sources
            .iter()
            .filter(|source| source.kind == Kind::Person)
            .map(|source| source.title.as_str())
            .collect();
        assert_eq!(indexed, ["Mira Fennick"]);

        for id in ["speaker 1", "speaker_1", "speaker 2"] {
            assert!(
                call("card", json!({"kind":"person","id":id})).is_err(),
                "{id}"
            );
        }
        let mira = call("card", json!({"kind":"person","id":"mira fennick"})).unwrap();
        assert_eq!(mira["data"]["counts"]["meetings"], 1, "{mira}");
        let org = call("card", json!({"kind":"organization","id":"org-1"})).unwrap();
        assert_eq!(org["data"]["counts"]["people"], 1, "{org}");
        assert_eq!(std::fs::read_to_string(&summary).unwrap(), saved);
    }

    #[test]
    fn person_card_resolves_kb_alias_company_email_and_meetings() {
        let scoped = ScopedState::new();
        let state = state_dir();
        let meetings = meetings_dir();
        let repo = kb_roster_repo(
            scoped.root.path(),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R, AR |\n| Blake Bell | Designer | AR |\n",
        );
        write_kb_config(&state, &repo);
        write_fixture(&state.join("teams.json"), r#"{"teams":[]}"#);
        write_meeting(&meetings.join("300-1"), "Planning", &["Avery Reed"]);
        write_meeting(&meetings.join("400-1"), "Design sync", &["Avery R"]);
        write_meeting(&meetings.join("500-1"), "Ambiguous sync", &["AR"]);
        TaskStore::new(state.clone())
            .update_org("org-1", |org| {
                org.name = "Acme".into();
            })
            .unwrap();
        TaskStore::new(state.clone())
            .update_org("org-2", |org| {
                org.name = "Beta".into();
            })
            .unwrap();
        let companies_path = state.join("companies.json");
        write_fixture(
            &companies_path,
            &json!({
                "catalog": {
                    "records": {
                        "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""},
                        "org-2": {"id":"org-2","name":"Beta","domain":null,"aliases":[],"notes":""}
                    },
                    "people": {
                        people::key("Avery R"): {"company_id":"org-1","email":"avery@acme.example"},
                        people::key("AR"): {"company_id":"org-2","email":"ar@beta.example"}
                    },
                    "migrated": true
                },
                "undo": null
            })
            .to_string(),
        );
        let before_bytes = std::fs::read(&companies_path).unwrap();

        let avery = call(
            "card",
            json!({"kind":"person","id":people::key("Avery Reed")}),
        )
        .unwrap();
        let card = &avery["data"];
        assert_eq!(card["id"], "avery reed", "{avery}");
        assert_eq!(card["name"], "Avery Reed", "{avery}");
        assert_eq!(card["organization"], "Acme", "{avery}");
        assert_eq!(card["email"], "avery@acme.example", "{avery}");
        assert_eq!(card["counts"]["meetings"], 2, "{avery}");

        let alias = call("card", json!({"kind":"person","id":people::key("Avery R")})).unwrap();
        let alias_card = &alias["data"];
        assert_eq!(alias_card["id"], "avery reed", "{alias}");
        assert_eq!(alias_card["name"], "Avery Reed", "{alias}");
        assert_eq!(alias_card["organization"], "Acme", "{alias}");
        assert_eq!(alias_card["email"], "avery@acme.example", "{alias}");
        assert_eq!(alias_card["counts"]["meetings"], 2, "{alias}");

        let ambiguous = call("card", json!({"kind":"person","id":people::key("AR")})).unwrap();
        let amb_card = &ambiguous["data"];
        assert_eq!(amb_card["id"], "ar", "{ambiguous}");
        assert_eq!(amb_card["name"], "AR", "{ambiguous}");
        assert_eq!(amb_card["organization"], "Beta", "{ambiguous}");
        assert_eq!(amb_card["email"], "ar@beta.example", "{ambiguous}");
        assert_eq!(amb_card["counts"]["meetings"], 1, "{ambiguous}");

        assert_eq!(std::fs::read(&companies_path).unwrap(), before_bytes);
    }

    #[test]
    fn person_card_respects_unlink_and_conflicting_alias_values() {
        let scoped = ScopedState::new();
        let state = state_dir();
        let meetings = meetings_dir();
        let repo = kb_roster_repo(
            scoped.root.path(),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R, Av R |\n| Casey Morgan | Product | Casey M |\n| Dana Park | Ops | Dana P |\n",
        );
        write_kb_config(&state, &repo);
        write_fixture(&state.join("teams.json"), r#"{"teams":[]}"#);
        write_meeting(&meetings.join("300-1"), "Planning", &["Avery Reed"]);
        write_meeting(&meetings.join("400-1"), "Review", &["Casey Morgan"]);
        write_meeting(&meetings.join("500-1"), "Ops sync", &["Dana Park"]);
        TaskStore::new(state.clone())
            .update_org("org-1", |org| {
                org.name = "Acme".into();
            })
            .unwrap();
        TaskStore::new(state.clone())
            .update_org("org-2", |org| {
                org.name = "Beta".into();
            })
            .unwrap();
        write_fixture(
            &state.join("companies.json"),
            &json!({
                "catalog": {
                    "records": {
                        "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""},
                        "org-2": {"id":"org-2","name":"Beta","domain":null,"aliases":[],"notes":""}
                    },
                    "people": {
                        people::key("Avery R"): {"company_id":"org-1","email":"avery1@acme.example"},
                        people::key("Av R"): {"company_id":"org-2","email":"avery2@beta.example"},
                        people::key("Casey Morgan"): {"company_id":null,"explicitly_unlinked":true,"email":null},
                        people::key("Casey M"): {"company_id":"org-1","email":"casey@acme.example"},
                        people::key("Dana P"): {"company_id":"org-1","email":"dana@acme.example"}
                    },
                    "migrated": true
                },
                "undo": null
            })
            .to_string(),
        );

        let dana = call(
            "card",
            json!({"kind":"person","id":people::key("Dana Park")}),
        )
        .unwrap();
        assert_eq!(dana["data"]["organization"], "Acme", "{dana}");
        assert_eq!(dana["data"]["email"], "dana@acme.example", "{dana}");

        let avery = call(
            "card",
            json!({"kind":"person","id":people::key("Avery Reed")}),
        )
        .unwrap();
        let card = &avery["data"];
        assert!(card["organization"].is_null(), "{avery}");
        assert!(card["email"].is_null(), "{avery}");
        assert_eq!(card["counts"]["meetings"], 1, "{avery}");

        let casey = call(
            "card",
            json!({"kind":"person","id":people::key("Casey Morgan")}),
        )
        .unwrap();
        let card = &casey["data"];
        assert!(card["organization"].is_null(), "{casey}");
        assert!(card["email"].is_null(), "{casey}");
        assert_eq!(card["counts"]["meetings"], 1, "{casey}");
    }

    #[test]
    fn person_card_prefers_local_teams_alias_over_kb_alias() {
        let scoped = ScopedState::new();
        let state = state_dir();
        let meetings = meetings_dir();
        let repo = kb_roster_repo(
            scoped.root.path(),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n| Sam King | Engineer | Sam K |\n",
        );
        write_kb_config(&state, &repo);
        write_fixture(
            &state.join("teams.json"),
            r#"{"teams":[{"name":"Core","members":["Sam Knight"],"aliases":{"Sam K":"Sam Knight"}}]}"#,
        );
        write_meeting(&meetings.join("300-1"), "Alpha", &["Sam Knight"]);
        write_meeting(&meetings.join("400-1"), "Beta", &["Sam K"]);
        write_meeting(&meetings.join("500-1"), "Gamma", &["Sam King"]);

        let knight = call(
            "card",
            json!({"kind":"person","id":people::key("Sam Knight")}),
        )
        .unwrap();
        assert_eq!(knight["data"]["counts"]["meetings"], 2, "{knight}");

        let king = call(
            "card",
            json!({"kind":"person","id":people::key("Sam King")}),
        )
        .unwrap();
        assert_eq!(king["data"]["counts"]["meetings"], 1, "{king}");
    }
    #[test]
    fn person_card_round_trips_returned_canonical_id_when_only_alias_is_indexed() {
        let scoped = ScopedState::new();
        let state = state_dir();
        let meetings = meetings_dir();
        let repo = kb_roster_repo(
            scoped.root.path(),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n",
        );
        write_kb_config(&state, &repo);
        write_fixture(&state.join("teams.json"), r#"{"teams":[]}"#);
        write_meeting(&meetings.join("300-1"), "Planning", &["Avery R"]);
        TaskStore::new(state.clone())
            .update_org("org-1", |org| {
                org.name = "Acme".into();
            })
            .unwrap();
        write_fixture(
            &state.join("companies.json"),
            &json!({
                "catalog": {
                    "records": {
                        "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""}
                    },
                    "people": {
                        people::key("Avery R"): {"company_id":"org-1","email":"avery@acme.example"}
                    },
                    "migrated": true
                },
                "undo": null
            })
            .to_string(),
        );

        let by_alias = call("card", json!({"kind":"person","id":people::key("Avery R")})).unwrap();
        let returned_id = by_alias["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(returned_id, "avery reed", "{by_alias}");
        assert_eq!(by_alias["data"]["name"], "Avery Reed", "{by_alias}");
        assert_eq!(by_alias["data"]["organization"], "Acme", "{by_alias}");
        assert_eq!(
            by_alias["data"]["email"], "avery@acme.example",
            "{by_alias}"
        );

        let by_returned_id = call("card", json!({"kind":"person","id":returned_id})).unwrap();
        assert_eq!(by_returned_id["data"], by_alias["data"]);
    }

    #[test]
    fn person_card_scoped_hides_out_of_scope_canonical_and_merges_when_both_in_scope() {
        let scoped = ScopedState::new();
        let state = state_dir();
        let meetings = meetings_dir();
        let repo = kb_roster_repo(
            scoped.root.path(),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |\n",
        );
        write_kb_config(&state, &repo);
        write_fixture(&state.join("teams.json"), r#"{"teams":[]}"#);
        write_meeting(&meetings.join("300-1"), "Alias only", &["Avery R"]);
        write_meeting(&meetings.join("400-1"), "Canonical only", &["Avery Reed"]);
        write_meeting(
            &meetings.join("500-1"),
            "Both names",
            &["Avery Reed", "Avery R"],
        );
        TaskStore::new(state.clone())
            .update_org("org-1", |org| {
                org.name = "Acme".into();
            })
            .unwrap();
        write_fixture(
            &state.join("companies.json"),
            &json!({
                "catalog": {
                    "records": {
                        "org-1": {"id":"org-1","name":"Acme","domain":null,"aliases":[],"notes":""}
                    },
                    "people": {
                        people::key("Avery Reed"): {"company_id":"org-1","email":"reed@acme.example"}
                    },
                    "migrated": true
                },
                "undo": null
            })
            .to_string(),
        );

        let limited = Access::scoped(ToolScope::Meeting("300-1".into()));
        let hidden =
            call_with_access("card", json!({"kind":"person","id":"avery r"}), &limited).unwrap();
        assert_eq!(hidden["data"]["id"], "avery r", "{hidden}");
        assert_eq!(hidden["data"]["name"], "Avery R", "{hidden}");
        assert!(hidden["data"]["organization"].is_null(), "{hidden}");
        assert!(hidden["data"]["email"].is_null(), "{hidden}");
        assert_eq!(hidden["data"]["counts"]["meetings"], 1, "{hidden}");
        let again = call_with_access(
            "card",
            json!({"kind":"person","id":hidden["data"]["id"]}),
            &limited,
        )
        .unwrap();
        assert_eq!(again["data"], hidden["data"]);
        assert!(
            call_with_access("card", json!({"kind":"person","id":"avery reed"}), &limited,)
                .is_err()
        );

        let both = Access::scoped(ToolScope::Meeting("500-1".into()));
        let merged =
            call_with_access("card", json!({"kind":"person","id":"avery r"}), &both).unwrap();
        assert_eq!(merged["data"]["id"], "avery reed", "{merged}");
        assert_eq!(merged["data"]["name"], "Avery Reed", "{merged}");
        assert_eq!(merged["data"]["organization"], "Acme", "{merged}");
        assert_eq!(merged["data"]["email"], "reed@acme.example", "{merged}");
        assert_eq!(merged["data"]["counts"]["meetings"], 1, "{merged}");
        let merged_again = call_with_access(
            "card",
            json!({"kind":"person","id":merged["data"]["id"]}),
            &both,
        )
        .unwrap();
        assert_eq!(merged_again["data"], merged["data"]);
    }

    #[test]
    fn organization_card_stays_readable_when_own_journal_is_damaged() {
        let scoped = ScopedState::new();
        let state = state_dir();
        let repo = kb_roster_repo(
            scoped.root.path(),
            "# Team\n\n| Person | Role | Aliases |\n|---|---|---|\n",
        );
        write_kb_config(&state, &repo);
        let own = DeviceSettings::load_in(&state).unwrap().id;
        TaskStore::new(state.clone())
            .update_org("org-1", |org| {
                org.name = "Acme".into();
            })
            .unwrap();
        let store_hash = blake3::hash(orgs::ORGS_STORE.as_bytes())
            .to_hex()
            .to_string();
        let own_dir = state.join("state").join(own).join(store_hash);
        std::fs::create_dir_all(&own_dir).unwrap();
        std::fs::write(own_dir.join("corrupt-own.json"), b"{").unwrap();

        assert!(orgs::OrgsSnapshot::load(&state).is_err());

        let result = call_with_access(
            "card",
            json!({"kind":"organization","id":"org-1"}),
            &Access::local_all(),
        )
        .unwrap();
        assert_eq!(result["data"]["name"], "Acme", "{result}");
    }
}
