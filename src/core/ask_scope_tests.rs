use super::*;
use crate::core::{
    Meeting, Message, Pipeline, Projects, Summary, areas,
    ask_options::Options,
    graph::{
        GraphSnapshot, MeetingLinksSnapshot, MeetingOrgLink, MeetingPersonLink, MeetingTeamLink,
        ParticipantState, PersonCore, PersonName, TeamCore, TeamInstructions, meeting_identity,
    },
    memory::{Basis, MemoryRecord, MemorySource, RecordStatus, RecordType},
    orgs::{OrgKind, OrgMerge, Organization, OrgsSnapshot},
    project_meta::ProjectInstructions,
    provider,
};
use chrono::NaiveDate;
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use std::{collections::BTreeSet, path::PathBuf};

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 17).unwrap()
}

fn mk_meeting(id: &str, title: &str, summary_canary: &str, transcript_canary: &str) -> Meeting {
    let summary = Summary {
        title: title.into(),
        context: vec![summary_canary.into()],
        ..Default::default()
    };
    Meeting {
        folder: PathBuf::from(format!("/raw-meetings-root/{id}")),
        device: None,
        source_device_id: Some("00000000000000000000000000000001".into()),
        id: id.into(),
        title: title.into(),
        diary_title: title.into(),
        summary,
        summary_raw: summary_canary.into(),
        draft_raw: String::new(),
        transcript_raw: format!("[00:00:01] You: {transcript_canary}"),
        routed: None,
        routed_revision: String::new(),
        summary_language: None,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines: Vec::new().into(),
        started: None,
        minutes: Some(15),
        export_path: None,
        tags: Vec::new(),
        search: String::new(),
    }
}

fn mk_memory(id: &str, text: &str, project: Option<&str>, meeting_refs: &[&str]) -> MemoryRecord {
    MemoryRecord {
        assignment: None,
        id: id.into(),
        record_type: RecordType::Decision,
        text: Some(text.into()),
        project: project.map(str::to_owned),
        people: Vec::new(),
        sources: meeting_refs
            .iter()
            .map(|r| MemorySource::Meeting {
                reference: (*r).into(),
            })
            .collect(),
        first_seen: None,
        last_confirmed: None,
        status: RecordStatus::Active,
        basis: Basis::OwnerConfirmed,
        supersedes: None,
        updated_at: "2026-12-17T00:00:00Z".into(),
        source_fingerprint: format!("fp-{id}"),
        source_fingerprints: Vec::new(),
    }
}

fn add_project(projects: &mut Projects, name: &str, instructions: &str) -> String {
    let pid = areas::project_id(name);
    projects.projects.push(name.into());
    projects.other.insert(
        format!("area-project:{pid}"),
        serde_json::to_value(areas::Project {
            schema_version: 1,
            id: pid.clone(),
            name: name.into(),
            area_id: None,
            status: areas::Status::Active,
            converted_to: None,
            extra: Default::default(),
        })
        .unwrap(),
    );
    if !instructions.is_empty() {
        projects.other.insert(
            format!("project_instructions:{pid}"),
            serde_json::to_value(Register::new(
                PERSONAL_WORKSPACE_ID,
                ProjectInstructions {
                    project_id: pid.clone(),
                    instructions: instructions.into(),
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ))
            .unwrap(),
        );
    }
    pid
}

fn collect_view_text(access: &RunnerAccess) -> String {
    let RunnerAccess::Scoped(transcripts) = access else {
        panic!("non-AllMeetings scope must use RunnerAccess::Scoped");
    };
    let view = super::ScopedView::materialize(transcripts).unwrap();
    let mut out = String::new();
    let root = view.path().join("authorized-meetings");
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            out.push_str(&entry.file_name().to_string_lossy());
            out.push('\n');
            if let Ok(body) = std::fs::read_to_string(entry.path().join("english-transcript.md")) {
                out.push_str(&body);
                out.push('\n');
            }
        }
    }
    out
}

#[test]
fn canary_scoped_context_builder_bounds_prompts_and_materialized_views() {
    let m_proj_a = mk_meeting(
        "1700000000001-1",
        "Alpha",
        "CANARY_PROJ_A_SUM",
        "CANARY_PROJ_A_TRX",
    );
    let m_proj_b = mk_meeting(
        "1700000000002-1",
        "Beta",
        "CANARY_PROJ_B_SUM",
        "CANARY_PROJ_B_TRX",
    );
    let m_team_a = mk_meeting(
        "1700000000003-1",
        "Team",
        "CANARY_TEAM_A_SUM",
        "CANARY_TEAM_A_TRX",
    );
    let m_org_a = mk_meeting(
        "1700000000004-1",
        "Org",
        "CANARY_ORG_A_SUM",
        "CANARY_ORG_A_TRX",
    );
    let m_person_a = mk_meeting(
        "1700000000005-1",
        "Priya",
        "CANARY_PERSON_A_SUM",
        "CANARY_PERSON_A_TRX",
    );

    let mut projects = Projects::default();
    let proj_a = add_project(&mut projects, "Alpha", "INSTR_PROJ_A");
    let _proj_b = add_project(&mut projects, "Beta", "INSTR_PROJ_B");
    projects
        .meeting_projects
        .insert(m_proj_a.id.clone(), "Alpha".into());
    projects
        .meeting_projects
        .insert(m_proj_b.id.clone(), "Beta".into());

    let mut graph = GraphSnapshot::default();
    graph.teams.insert(
        "team-a".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            TeamCore {
                name: "Platform".into(),
                slug: "platform".into(),
                color_token: None,
                archived: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.team_instructions.insert(
        "team-a".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            TeamInstructions {
                instructions: "INSTR_TEAM_A".into(),
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.people.insert(
        "person-a".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonCore {
                is_self: false,
                hidden: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.person_names.insert(
        "person-a".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonName {
                display_name: "Priya".into(),
                locked: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    let mut links = MeetingLinksSnapshot::default();
    links.teams.insert(
        format!("{}:team-a", meeting_identity(&m_team_a).unwrap()),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            MeetingTeamLink {
                active: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    links.orgs.insert(
        format!("{}:org-old", meeting_identity(&m_org_a).unwrap()),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            MeetingOrgLink {
                active: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    links.people.insert(
        format!("{}:person-a", meeting_identity(&m_person_a).unwrap()),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            MeetingPersonLink {
                state: ParticipantState::Confirmed,
                locked: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.links = links;

    let mut orgs = OrgsSnapshot::default();
    orgs.orgs.insert(
        "org-a".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            Organization {
                name: "Northwind".into(),
                kind: OrgKind::Customer,
                instructions: "INSTR_ORG_A".into(),
                archived: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
                ..Default::default()
            },
        ),
    );
    orgs.merges.insert(
        "org-old".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            OrgMerge {
                into_org_id: "org-a".into(),
                op_id: "op-1".into(),
                active: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );

    let memory = vec![
        mk_memory("m1", "MEM_PROJ_A_OK", Some("Alpha"), &[&m_proj_a.id]),
        mk_memory(
            "m2",
            "MEM_CROSS_LEAK",
            Some("Alpha"),
            &[&m_proj_a.id, &m_proj_b.id],
        ),
        mk_memory("m3", "MEM_TEAM_A_OK", None, &[&m_team_a.id]),
        mk_memory("m4", "MEM_ORG_A_OK", None, &[&m_org_a.id]),
        mk_memory("m5", "MEM_PERSON_A_OK", None, &[&m_person_a.id]),
    ];
    let all_meetings = vec![
        m_proj_a.clone(),
        m_proj_b.clone(),
        m_team_a.clone(),
        m_org_a.clone(),
        m_person_a.clone(),
    ];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &all_meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects: &projects,
        graph: Some(&graph),
        orgs: Some(&orgs),
        memory: &memory,
        today: today(),
    };
    let builder = ScopedContextBuilder::default();
    let cases = [
        (
            AskScope::Project(proj_a),
            &m_proj_a.id,
            "CANARY_PROJ_A_SUM",
            "CANARY_PROJ_A_TRX",
            Some("INSTR_PROJ_A"),
            "MEM_PROJ_A_OK",
        ),
        (
            AskScope::Team("team-a".into()),
            &m_team_a.id,
            "CANARY_TEAM_A_SUM",
            "CANARY_TEAM_A_TRX",
            Some("INSTR_TEAM_A"),
            "MEM_TEAM_A_OK",
        ),
        (
            AskScope::Organization("org-a".into()),
            &m_org_a.id,
            "CANARY_ORG_A_SUM",
            "CANARY_ORG_A_TRX",
            Some("INSTR_ORG_A"),
            "MEM_ORG_A_OK",
        ),
        (
            AskScope::Person("person-a".into()),
            &m_person_a.id,
            "CANARY_PERSON_A_SUM",
            "CANARY_PERSON_A_TRX",
            None,
            "MEM_PERSON_A_OK",
        ),
    ];
    let all_canaries = [
        "CANARY_PROJ_A_SUM",
        "CANARY_PROJ_A_TRX",
        "CANARY_PROJ_B_SUM",
        "CANARY_PROJ_B_TRX",
        "CANARY_TEAM_A_SUM",
        "CANARY_TEAM_A_TRX",
        "CANARY_ORG_A_SUM",
        "CANARY_ORG_A_TRX",
        "CANARY_PERSON_A_SUM",
        "CANARY_PERSON_A_TRX",
        "MEM_CROSS_LEAK",
    ];
    for (scope, want_id, want_sum, want_trx, want_instr, want_mem) in cases {
        let ctx = builder
            .build(
                &ScopeRequest {
                    workspace_id: PERSONAL_WORKSPACE_ID,
                    thread_id: "thread-1".into(),
                    scope: scope.clone(),
                },
                &inputs,
            )
            .unwrap();
        assert_eq!(ctx.authorized_meeting_ids, [want_id.as_str()]);
        assert!(ctx.text.contains(want_sum));
        assert!(ctx.text.contains(want_mem));
        if let Some(inst) = want_instr {
            assert!(ctx.text.contains(inst));
        }
        assert!(!ctx.text.contains("/raw-meetings-root/"));
        assert!(ctx.text.contains(&format!(
            "authorized-meetings/{want_id}/english-transcript.md"
        )));
        let disk = collect_view_text(&ctx.access);
        assert!(disk.contains(want_trx));
        for canary in all_canaries {
            if canary != want_sum && canary != want_trx {
                assert!(
                    !ctx.text.contains(canary),
                    "scope {scope:?} leaked {canary}"
                );
                assert!(
                    !disk.contains(canary),
                    "scope {scope:?} leaked {canary} into ScopedView"
                );
            }
        }
    }
}

#[test]
fn canary_context_revision_invalidates_sessions_and_local_threads_refuse_cloud() {
    let mut m1 = mk_meeting("1700000000020-1", "Sync 1", "SUM_1", "TRX_1");
    let m2 = mk_meeting("1700000000021-1", "Sync 2", "SUM_2", "TRX_2");
    let mut projects = Projects::default();
    let proj = add_project(&mut projects, "Core", "");
    projects
        .meeting_projects
        .insert(m1.id.clone(), "Core".into());
    projects
        .meeting_projects
        .insert(m2.id.clone(), "Core".into());
    let pipeline = Pipeline::default();
    let builder = ScopedContextBuilder::default();
    let req = ScopeRequest {
        workspace_id: PERSONAL_WORKSPACE_ID,
        thread_id: "thread-rev".into(),
        scope: AskScope::Project(proj),
    };
    let build_for = |meetings: &[Meeting], suppressed: &BTreeSet<String>| {
        builder
            .build(
                &req,
                &ScopeInputs {
                    active_workspace_id: PERSONAL_WORKSPACE_ID,
                    meetings,
                    suppressed_meeting_ids: suppressed,
                    tasks: &[],
                    pipeline: &pipeline,
                    projects: &projects,
                    graph: None,
                    orgs: None,
                    memory: &[],
                    today: today(),
                },
            )
            .unwrap()
    };

    let ctx_both = build_for(&[m1.clone(), m2.clone()], &BTreeSet::new());
    let ctx_one = build_for(&[m1.clone(), m2.clone()], &BTreeSet::from([m2.id.clone()]));
    assert_ne!(ctx_both.context_revision, ctx_one.context_revision);
    m1.transcript_raw = "[00:00:01] You: TRX_1_EDITED".into();
    let ctx_edited = build_for(&[m1, m2], &BTreeSet::new());
    assert_ne!(ctx_both.context_revision, ctx_edited.context_revision);

    let history = [
        Message {
            role: "user".into(),
            text: "first".into(),
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "local answer".into(),
            requested_model: Some("ollama/llama3.2".into()),
            ..Default::default()
        },
        Message {
            role: "user".into(),
            text: "second".into(),
            ..Default::default()
        },
    ];
    let run = ScopedRunOptions {
        options: Options {
            connection: Some(provider::Settings {
                enabled: true,
                ..provider::Settings::openrouter()
            }),
            ..Default::default()
        },
        local_only: false,
        allow_cloud_fallback: false,
    };
    let err = ask_with_options(&ctx_one, &history, "unused", &run, |_| {}).unwrap_err();
    assert!(err.contains("local model"));
}
