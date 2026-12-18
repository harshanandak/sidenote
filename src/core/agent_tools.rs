//! Transport-independent local agent operations. No runners, Hex control, or UI calls.
use super::{memory::*, *};
use chrono::{DateTime, FixedOffset, NaiveDate};
pub use meetings_tools::INSTRUCTIONS;
use meetings_tools::{
    Access, BackendResponse, ToolBackend, ToolError, ToolRequest, ToolResult, text_page,
};
use serde_json::{Value, json};
use std::collections::HashMap;

fn read<T>(result: std::io::Result<T>) -> Result<T, String> {
    result.map_err(|_| "Could not read merged app state. Check folder permissions and incomplete or corrupt local journals, then retry. No inputs were replaced.".into())
}

struct Catalog {
    meetings: Vec<Meeting>,
    tasks: Vec<TaskItem>,
    all_tasks: Vec<TaskItem>,
    pipeline: Pipeline,
    projects: Projects,
    warnings: Vec<String>,
    local_device: String,
}
impl Catalog {
    fn load() -> Result<Self, String> {
        let (meetings, warnings) = scan();
        let store = TaskStore::default();
        let projects = read(store.load_projects())?;
        let overrides = read(store.load_overrides())?;
        let settings = read(store.load_settings())?;
        let pipeline = load_pipeline(&meetings);
        let mut checked = HashMap::new();
        for meeting in meetings.iter().filter(|m| !m.summary.todo.is_empty()) {
            checked.insert(
                meeting.id.clone(),
                read(StateStore::default().load(&meeting.id))?.checked,
            );
        }
        let mut all_tasks = build_tasks(&meetings, &pipeline, &projects, &overrides, &checked);
        read(store.load_teams())?.apply(&mut all_tasks);
        let tasks = without_cleared(all_tasks.clone(), settings.cutoff());
        Ok(Self {
            meetings,
            tasks,
            all_tasks,
            pipeline,
            projects,
            warnings,
            local_device: read(super::device::DeviceSettings::read_in(&state_dir()))?.name,
        })
    }
    fn device<'a>(&'a self, meeting: &'a Meeting) -> &'a str {
        meeting.device.as_deref().unwrap_or(&self.local_device)
    }
    fn project(&self, meeting: &Meeting) -> Option<String> {
        if let Some(name) = self.projects.meeting_projects.get(&meeting.id) {
            return (name != super::UNSORTED).then(|| self.projects.resolve(name));
        }
        dominant_project(self.all_tasks.iter().filter(|t| t.meeting_id == meeting.id)).or_else(
            || {
                self.pipeline
                    .get(&meeting.id)
                    .and_then(|p| p.meeting_project.as_deref())
                    .map(|p| self.projects.resolve(p))
                    .filter(|p| {
                        self.projects
                            .projects
                            .iter()
                            .any(|known| self.projects.resolve(known).eq_ignore_ascii_case(p))
                    })
            },
        )
    }
    fn metadata(&self, m: &Meeting) -> Value {
        json!({"id": m.id, "title": m.title, "date": m.started.map(|d| d.to_rfc3339()),
            "device": self.device(m), "peer": m.device.is_some(), "project": self.project(m),
            "minutes": m.minutes, "uri": format!("meeting://{}", m.id)})
    }
    fn task(&self, t: &TaskItem) -> Value {
        let meeting = self.meetings.iter().find(|m| m.id == t.meeting_id);
        let occurrence = meeting.map_or(0, |m| {
            m.summary
                .todo
                .iter()
                .take(t.index)
                .filter(|todo| todo.task == t.task)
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
fn in_range(m: &Meeting, from: &Option<Bound>, to: &Option<Bound>) -> bool {
    let after = from.as_ref().is_none_or(|b| {
        m.started.is_some_and(|d| match b {
            Bound::Day(day) => d.date_naive() >= *day,
            Bound::Instant(at) => d >= *at,
        })
    });
    let before = to.as_ref().is_none_or(|b| {
        m.started.is_some_and(|d| match b {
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

pub struct LocalBackend;

impl ToolBackend for LocalBackend {
    fn prepare(&self, tool: &str, _access: &Access) -> ToolResult<Option<Box<dyn std::any::Any>>> {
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

    fn execute(&self, request: ToolRequest, _access: &Access) -> ToolResult<BackendResponse> {
        match request {
            ToolRequest::SearchMeetings(a) | ToolRequest::ListMeetings(a) => meetings_rows(&a),
            ToolRequest::GetMeeting(a) => meeting_data(&a),
            ToolRequest::ListTasks(a) => task_rows(&a),
            ToolRequest::ListTeams(_) => team_rows(),
            ToolRequest::GetMemory(a) => memory_rows(&a),
            ToolRequest::ListProjects(_) => project_rows(),
            ToolRequest::GetDailyCheck(a) => daily_check_data(&a),
            ToolRequest::ProposeMemory(a) => propose_memory_data(&a),
        }
    }
}

fn meetings_rows(a: &meetings_tools::Filter) -> ToolResult<BackendResponse> {
    let from = date_bound(a.from.as_deref())?;
    let to = date_bound(a.to.as_deref())?;
    let catalog = Catalog::load()?;
    let mut rows = Vec::new();
    for m in &catalog.meetings {
        if !in_range(m, &from, &to)
            || a.project.as_ref().is_some_and(|p| {
                catalog.project(m).as_deref() != Some(catalog.projects.resolve(p).as_str())
            })
            || a.device
                .as_ref()
                .is_some_and(|d| !d.eq_ignore_ascii_case(catalog.device(m)))
        {
            continue;
        }
        let snippet = if let Some(query) = &a.query {
            let hit = m.search_hit(query).map(|hit| hit.snippet.text).or_else(|| {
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
        let mut value = catalog.metadata(m);
        if let Some(s) = snippet {
            value["snippet"] = json!(s);
        }
        rows.push((m.id.clone(), value));
    }
    Ok(BackendResponse::Rows {
        rows,
        warnings: catalog.warnings,
    })
}

fn meeting_data(a: &meetings_tools::GetMeeting) -> ToolResult<BackendResponse> {
    let catalog = Catalog::load()?;
    let m = catalog
        .meetings
        .iter()
        .find(|m| m.id == a.id)
        .ok_or("Meeting not found. Use search_meetings or list_meetings to obtain an id.")?;
    let parts = a.parts.clone().unwrap_or_else(|| {
        vec![
            "summary".into(),
            "decisions".into(),
            "tasks".into(),
            "metadata".into(),
        ]
    });
    if parts.is_empty() {
        return Err("parts must contain at least one part.".into());
    }
    let mut value = json!({"id": m.id, "uri": format!("meeting://{}", m.id)});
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

fn task_rows(a: &meetings_tools::Tasks) -> ToolResult<BackendResponse> {
    let status = a.status.as_deref().unwrap_or("open");
    let catalog = Catalog::load()?;
    let mut rows: Vec<_> = catalog
        .tasks
        .iter()
        .filter(|t| {
            status_matches(t, status)
                && a.mine.is_none_or(|mine| !mine || t.mine == Some(true))
                && a.project
                    .as_ref()
                    .is_none_or(|p| t.project == catalog.projects.resolve(p))
                && a.meeting_id.as_ref().is_none_or(|id| t.meeting_id == *id)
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
    })
}

fn team_rows() -> ToolResult<BackendResponse> {
    let teams = read(TaskStore::default().load_teams())?;
    let mut rows: Vec<_> = teams
        .teams
        .into_iter()
        .map(|t| (t.name.clone(), json!(t)))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(BackendResponse::Rows {
        rows,
        warnings: Vec::new(),
    })
}

fn memory_rows(a: &meetings_tools::Memory) -> ToolResult<BackendResponse> {
    let store = MemoryStore::default();
    let (file, company) = read(store.snapshot())?;
    let warnings = super::sync_state::reconcile(&state_dir());
    let query = a.query.clone().unwrap_or_default().to_lowercase();
    let projects = read(super::TaskStore::default().load_projects())?;
    let canonical_query = projects.choose_existing(&query).map(|n| n.to_lowercase());
    let mut rows: Vec<(String, Value)> = match a.scope.as_str() {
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
            .map(|r| (r.id.clone(), serde_json::to_value(r).unwrap()))
            .collect(),
        "proposals" => read(store.list_proposals())?
            .into_iter()
            .map(|p| {
                let id = p.proposal.id.clone();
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
    Ok(BackendResponse::Rows { rows, warnings })
}

fn project_rows() -> ToolResult<BackendResponse> {
    let catalog = Catalog::load()?;
    let mut names = project_names(&catalog.projects, &catalog.all_tasks);
    names.extend(catalog.meetings.iter().filter_map(|m| catalog.project(m)));
    names.sort();
    names.dedup();
    let rows = names
        .into_iter()
        .map(|n| (n.clone(), json!({"name":n})))
        .collect();
    Ok(BackendResponse::Rows {
        rows,
        warnings: catalog.warnings,
    })
}

fn daily_check_data(a: &meetings_tools::Check) -> ToolResult<BackendResponse> {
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
    let text = serde_json::to_string(&report).map_err(|_| "Could not serialize daily check")?;
    Ok(BackendResponse::Data {
        data: json!({"date":day.to_string(),"format":"application/json", "report":text_page(&text,a.offset,a.limit)?}),
        warnings,
    })
}

fn propose_memory_data(a: &meetings_tools::Proposal) -> ToolResult<BackendResponse> {
    let uncited = a.source_meeting_id.is_none();
    let mut warnings = Vec::new();
    let sources = if let Some(id) = &a.source_meeting_id {
        let (meetings, errors) = scan();
        warnings = errors;
        if !meetings.iter().any(|m| m.id == *id) {
            return Err(
                "Source meeting not found. Search for a valid id or omit source_meeting_id.".into(),
            );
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

/// Executes an operation against a fresh merged view; the return value is independent of MCP.
pub fn call_with_access(name: &str, arguments: Value, access: &Access) -> Result<Value, String> {
    meetings_tools::call(&LocalBackend, name, arguments, access)
        .map_err(|error| error.message().to_owned())
}

/// Executes an operation against a fresh merged view; the return value is independent of MCP.
pub fn call(name: &str, arguments: Value) -> Result<Value, String> {
    call_with_access(name, arguments, &Access::local_all())
}

pub fn meeting_resource(uri: &str) -> Result<String, String> {
    let id = uri
        .strip_prefix("meeting://")
        .ok_or("Use a meeting://<id> URI returned by search_meetings.")?;
    let result = call(
        "get_meeting",
        json!({"id":id,"parts":["metadata","summary","decisions"]}),
    )?;
    serde_json::to_string_pretty(&result).map_err(|_| "Could not read summary resource".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::store_io;
    use meetings_tools::page;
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
        Catalog {
            meetings: vec![meeting],
            tasks: tasks.clone(),
            all_tasks: tasks,
            pipeline,
            projects,
            warnings: vec![],
            local_device: "Laptop".into(),
        }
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
}
