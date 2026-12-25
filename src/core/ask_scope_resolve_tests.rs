use super::*;
use crate::core::{
    Meeting, Pipeline, Projects, Summary, TaskItem, areas,
    graph::{
        GraphSnapshot, MeetingLinksSnapshot, MeetingOrgLink, MeetingPersonLink, MeetingTeamLink,
        ParticipantState, PersonCore, PersonMerge, PersonName, TeamCore, TeamInstructions,
        meeting_identity,
    },
    memory::{Basis, MemoryRecord, MemorySource, RecordStatus, RecordType},
    orgs::{OrgKind, OrgMerge, Organization, OrgsSnapshot},
    project_meta::ProjectInstructions,
};
use chrono::NaiveDate;
use meetings_domain::{
    PERSONAL_WORKSPACE_ID,
    entity::{Register, Workspace},
    ids::Id,
};
use std::{collections::BTreeSet, path::PathBuf};

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 17).unwrap()
}

fn other_workspace() -> Id<Workspace> {
    Id::<Workspace>::from_key(b"work-workspace-test")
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
        interrupted: false,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines: Vec::new().into(),
        started: None,
        minutes: Some(15),
        export_path: None,
        tags: Vec::new(),
        search: Default::default(),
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

fn add_project(
    projects: &mut Projects,
    name: &str,
    status: areas::Status,
    instructions: &str,
) -> String {
    let pid = areas::project_id(name);
    projects.projects.push(name.into());
    projects.other.insert(
        format!("area-project:{pid}"),
        serde_json::to_value(areas::Project {
            schema_version: 1,
            id: pid.clone(),
            name: name.into(),
            area_id: None,
            status,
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

#[test]
fn canary_resolve_scope_isolates_meetings_instructions_and_memory_per_scope() {
    let m_proj_a = mk_meeting("1700000000001-1", "Alpha", "CANARY_PROJ_A", "TRX_A");
    let m_proj_b = mk_meeting("1700000000002-1", "Beta", "CANARY_PROJ_B", "TRX_B");
    let m_team_a = mk_meeting("1700000000003-1", "Team", "CANARY_TEAM_A", "TRX_T");
    let m_org_a = mk_meeting("1700000000004-1", "Org", "CANARY_ORG_A", "TRX_O");
    let m_person_a = mk_meeting("1700000000005-1", "Priya", "CANARY_PERSON_A", "TRX_P");
    let m_dismissed = mk_meeting("1700000000006-1", "Dismissed", "CANARY_DISMISSED", "TRX_D");
    let m_suppressed = mk_meeting("1700000000007-1", "Deleted", "CANARY_SUPPRESSED", "TRX_S");

    let m_area_only = mk_meeting("1700000000008-1", "Area Only", "CANARY_AREA_ONLY", "TRX_AO");

    let mut projects = Projects::default();
    let proj_a = add_project(
        &mut projects,
        "Alpha",
        areas::Status::Active,
        "INSTR_PROJ_A",
    );
    let _proj_b = add_project(&mut projects, "Beta", areas::Status::Active, "INSTR_PROJ_B");
    projects.other.insert(
        "area:area-1".into(),
        serde_json::to_value(areas::Area {
            schema_version: 1,
            id: "area-1".into(),
            name: "Operations".into(),
            aliases: Default::default(),
            status: areas::Status::Active,
            extra: Default::default(),
        })
        .unwrap(),
    );
    projects
        .meeting_projects
        .insert(m_proj_a.id.clone(), "Alpha".into());
    projects
        .meeting_projects
        .insert(m_proj_b.id.clone(), "Beta".into());
    projects
        .meeting_projects
        .insert(m_suppressed.id.clone(), "Alpha".into());
    projects
        .meeting_projects
        .insert(m_area_only.id.clone(), "Alpha".into());
    let area_only_baseline =
        areas::meeting_baseline(&projects, &Pipeline::default(), &m_area_only.id);
    projects.other.insert(
        format!("area-link:{}", areas::meeting_key(&m_area_only.id)),
        serde_json::to_value(areas::Link {
            schema_version: 1,
            target: areas::Target {
                area_id: "area-1".into(),
                project_id: None,
            },
            baseline: area_only_baseline,
            extra: Default::default(),
        })
        .unwrap(),
    );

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
    for (m, active) in [
        (&m_team_a, true),
        (&m_dismissed, false),
        (&m_suppressed, true),
    ] {
        let u = meeting_identity(m).unwrap();
        links.teams.insert(
            format!("{u}:team-a"),
            Register::new(
                PERSONAL_WORKSPACE_ID,
                MeetingTeamLink {
                    active,
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ),
        );
    }
    for (m, person_key, state) in [
        (&m_person_a, "person-old", ParticipantState::Confirmed),
        (&m_dismissed, "person-a", ParticipantState::Dismissed),
        (&m_suppressed, "person-a", ParticipantState::Confirmed),
    ] {
        let u = meeting_identity(m).unwrap();
        links.people.insert(
            format!("{u}:{person_key}"),
            Register::new(
                PERSONAL_WORKSPACE_ID,
                MeetingPersonLink {
                    state,
                    locked: false,
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ),
        );
    }
    for (m, org_key, active) in [
        (&m_org_a, "org-old", true),
        (&m_dismissed, "org-a", false),
        (&m_suppressed, "org-a", true),
    ] {
        let u = meeting_identity(m).unwrap();
        links.orgs.insert(
            format!("{u}:{org_key}"),
            Register::new(
                PERSONAL_WORKSPACE_ID,
                MeetingOrgLink {
                    active,
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ),
        );
    }
    graph.links = links;
    graph.merges.insert(
        "person-old".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonMerge {
                into_person_id: "person-a".into(),
                op_id: "op-p".into(),
                active: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );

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

    let cite_a = format!("[[{}@00:05]]", m_proj_a.id);
    let cite_b = format!("[[{}]]", m_proj_b.id);
    let cite_team = format!("[[{}@01:20]]", m_team_a.id);
    let cite_org = format!("[[{}]]", m_org_a.id);
    let cite_person = format!("[[{}@00:42]]", m_person_a.id);
    let cite_suppressed = format!("[[{}@00:10]]", m_suppressed.id);
    let cite_multi = format!("[[{}]] [[{}]]", m_proj_a.id, m_proj_b.id);
    let memory = vec![
        mk_memory("m1", "MEM_PROJ_A_OK", Some("Alpha"), &[&cite_a]),
        mk_memory(
            "m2",
            "MEM_CROSS_SCOPE_LEAK",
            Some("Alpha"),
            &[&cite_a, &cite_b],
        ),
        mk_memory(
            "m3",
            "MEM_SUPPRESSED_LEAK",
            Some("Alpha"),
            &[&cite_suppressed],
        ),
        mk_memory("m4", "MEM_TEAM_A_OK", None, &[&cite_team]),
        mk_memory("m5", "MEM_ORG_A_OK", None, &[&cite_org]),
        mk_memory("m6", "MEM_PERSON_A_OK", None, &[&cite_person]),
        mk_memory("m7", "MEM_OTHER_LEAK", Some("Beta"), &[&cite_b]),
        mk_memory("m8", "MEM_MULTI_LEAK", Some("Alpha"), &[&cite_multi]),
    ];

    let all_meetings = vec![
        m_proj_a.clone(),
        m_proj_b.clone(),
        m_team_a.clone(),
        m_org_a.clone(),
        m_person_a.clone(),
        m_dismissed.clone(),
        m_suppressed.clone(),
        m_area_only.clone(),
    ];
    let suppressed = BTreeSet::from([m_suppressed.id.clone()]);
    let pipeline = Pipeline::default();
    let tasks: Vec<TaskItem> = Vec::new();
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &all_meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &tasks,
        pipeline: &pipeline,
        projects: &projects,
        graph: Some(&graph),
        orgs: Some(&orgs),
        memory: &memory,
        today: today(),
    };

    let cases: Vec<(AskScope, &str, Option<&str>, &str)> = vec![
        (
            AskScope::Project(proj_a),
            &m_proj_a.id,
            Some("INSTR_PROJ_A"),
            "MEM_PROJ_A_OK",
        ),
        (
            AskScope::Team("team-a".into()),
            &m_team_a.id,
            Some("INSTR_TEAM_A"),
            "MEM_TEAM_A_OK",
        ),
        (
            AskScope::Organization("org-a".into()),
            &m_org_a.id,
            Some("INSTR_ORG_A"),
            "MEM_ORG_A_OK",
        ),
        (
            AskScope::Organization("org-old".into()),
            &m_org_a.id,
            Some("INSTR_ORG_A"),
            "MEM_ORG_A_OK",
        ),
        (
            AskScope::Person("person-a".into()),
            &m_person_a.id,
            None,
            "MEM_PERSON_A_OK",
        ),
        (
            AskScope::Person("person-old".into()),
            &m_person_a.id,
            None,
            "MEM_PERSON_A_OK",
        ),
        (
            AskScope::Meeting(m_proj_a.id.clone()),
            &m_proj_a.id,
            None,
            "MEM_PROJ_A_OK",
        ),
    ];

    for (scope, want_id, want_instr, want_mem) in cases {
        let auth = resolve_scope(
            &ScopeRequest {
                workspace_id: PERSONAL_WORKSPACE_ID,
                thread_id: "t1".into(),
                scope: scope.clone(),
            },
            &inputs,
        )
        .unwrap();
        assert!(!auth.all_meetings);
        let ids: Vec<_> = auth.meetings.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, [want_id], "scope {scope:?} resolved wrong meetings");
        assert_eq!(auth.instructions.as_deref(), want_instr);
        let mem_texts: Vec<_> = auth
            .memory
            .iter()
            .filter_map(|r| r.text.as_deref())
            .collect();
        assert_eq!(mem_texts, [want_mem], "scope {scope:?} leaked memory");
    }
}

#[test]
fn canary_empty_deleted_unresolved_and_cross_workspace_scopes_fail_closed() {
    let m1 = mk_meeting("1700000000010-1", "Live", "CANARY_NEVER_LEAK", "TRX");
    let mut projects = Projects::default();
    let retired = add_project(&mut projects, "OldProj", areas::Status::Retired, "");
    let empty_proj = add_project(&mut projects, "EmptyProj", areas::Status::Active, "");

    let mut graph = GraphSnapshot::default();
    graph.teams.insert(
        "archived-team".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            TeamCore {
                name: "Old".into(),
                slug: "old".into(),
                color_token: None,
                archived: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.teams.insert(
        "empty-team".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            TeamCore {
                name: "Empty".into(),
                slug: "empty".into(),
                color_token: None,
                archived: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.teams.insert(
        "other-ws-team".into(),
        Register::new(
            other_workspace(),
            TeamCore {
                name: "Foreign".into(),
                slug: "foreign".into(),
                color_token: None,
                archived: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.people.insert(
        "hidden-person".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonCore {
                is_self: false,
                hidden: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );
    graph.people.insert(
        "empty-person".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            PersonCore {
                is_self: false,
                hidden: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ),
    );

    for (from, into) in [("pcyc-a", "pcyc-b"), ("pcyc-b", "pcyc-a")] {
        graph.merges.insert(
            from.into(),
            Register::new(
                PERSONAL_WORKSPACE_ID,
                PersonMerge {
                    into_person_id: into.into(),
                    op_id: "op-pc".into(),
                    active: true,
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ),
        );
    }

    let mut orgs = OrgsSnapshot::default();
    orgs.orgs.insert(
        "archived-org".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            Organization {
                name: "Old Org".into(),
                archived: true,
                updated_at: "2026-12-17T00:00:00Z".into(),
                ..Default::default()
            },
        ),
    );
    orgs.orgs.insert(
        "empty-org".into(),
        Register::new(
            PERSONAL_WORKSPACE_ID,
            Organization {
                name: "Empty Org".into(),
                archived: false,
                updated_at: "2026-12-17T00:00:00Z".into(),
                ..Default::default()
            },
        ),
    );
    for (from, into) in [("cyc-a", "cyc-b"), ("cyc-b", "cyc-a")] {
        orgs.merges.insert(
            from.into(),
            Register::new(
                PERSONAL_WORKSPACE_ID,
                OrgMerge {
                    into_org_id: into.into(),
                    op_id: "op-c".into(),
                    active: true,
                    updated_at: "2026-12-17T00:00:00Z".into(),
                },
            ),
        );
    }

    let meetings = vec![m1];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let tasks = Vec::new();
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &tasks,
        pipeline: &pipeline,
        projects: &projects,
        graph: Some(&graph),
        orgs: Some(&orgs),
        memory: &[],
        today: today(),
    };
    let check = |ws: Id<Workspace>, thread: &str, scope: AskScope, expected: ScopeError| {
        assert_eq!(
            resolve_scope(
                &ScopeRequest {
                    workspace_id: ws,
                    thread_id: thread.into(),
                    scope: scope.clone(),
                },
                &inputs
            )
            .err()
            .unwrap(),
            expected,
            "scope {scope:?} did not fail closed with {expected:?}"
        );
    };

    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::None,
        ScopeError::EmptyScope,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Meeting("999-1".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Project("missing".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Project(retired),
        ScopeError::Deleted,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Project(empty_proj),
        ScopeError::EmptyMeetings,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Team("missing".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Team("archived-team".into()),
        ScopeError::Deleted,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Team("empty-team".into()),
        ScopeError::EmptyMeetings,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Team("other-ws-team".into()),
        ScopeError::WrongWorkspace,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Organization("missing".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Organization("archived-org".into()),
        ScopeError::Deleted,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Organization("empty-org".into()),
        ScopeError::EmptyMeetings,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Organization("cyc-a".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Person("missing".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Person("pcyc-a".into()),
        ScopeError::Unresolved,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Person("hidden-person".into()),
        ScopeError::Deleted,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "t1",
        AskScope::Person("empty-person".into()),
        ScopeError::EmptyMeetings,
    );
    check(
        other_workspace(),
        "t1",
        AskScope::AllMeetings,
        ScopeError::WrongWorkspace,
    );
    check(
        PERSONAL_WORKSPACE_ID,
        "   ",
        AskScope::AllMeetings,
        ScopeError::InvalidTarget,
    );
}

#[test]
fn canary_foreign_workspace_project_metadata_fails_closed() {
    let m1 = mk_meeting("1700000000081-1", "Foreign Proj", "CANARY_FOREIGN_P", "T");
    let meetings = vec![m1];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "ForeignWork", areas::Status::Active, "");
    projects
        .meeting_projects
        .insert("1700000000081-1".into(), "ForeignWork".into());
    projects.other.insert(
        format!("project_instructions:{pid}"),
        serde_json::to_value(Register::new(
            other_workspace(),
            ProjectInstructions {
                project_id: pid.clone(),
                instructions: "SECRET_OTHER_WS_INST".into(),
                updated_at: "2026-12-17T00:00:00Z".into(),
            },
        ))
        .unwrap(),
    );
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects: &projects,
        graph: None,
        orgs: None,
        memory: &[],
        today: today(),
    };
    let req = ScopeRequest {
        workspace_id: PERSONAL_WORKSPACE_ID,
        thread_id: "t-foreign-proj".into(),
        scope: AskScope::Project(pid.clone()),
    };
    assert_eq!(
        resolve_scope(&req, &inputs).err().unwrap(),
        ScopeError::WrongWorkspace
    );

    let mut corrupt = projects.clone();
    corrupt.other.insert(
        format!("project_instructions:{pid}"),
        serde_json::json!({"schema_version": 1, "project_id": pid, "instructions": "bad"}),
    );
    let corrupt_inputs = ScopeInputs {
        projects: &corrupt,
        ..inputs
    };
    assert_eq!(
        resolve_scope(&req, &corrupt_inputs).err().unwrap(),
        ScopeError::StoreUnavailable
    );
}

#[test]
fn canary_memory_area_link_override_is_respected_for_project_scope() {
    let m_alpha = mk_meeting("1700000000091-1", "Alpha", "CANARY_MEM_A", "T");
    let m_beta = mk_meeting("1700000000092-1", "Beta", "CANARY_MEM_B", "T");
    let meetings = vec![m_alpha, m_beta];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let mut projects = Projects::default();
    let pid_a = add_project(&mut projects, "AlphaMem", areas::Status::Active, "");
    let pid_b = add_project(&mut projects, "BetaMem", areas::Status::Active, "");
    projects
        .meeting_projects
        .insert("1700000000091-1".into(), "AlphaMem".into());
    projects
        .meeting_projects
        .insert("1700000000092-1".into(), "BetaMem".into());

    let mut rec_to_beta = mk_memory(
        "mem-reassigned-beta",
        "MOVED_TO_BETA",
        Some("AlphaMem"),
        &[],
    );
    rec_to_beta.assignment = Some(areas::Target {
        area_id: "area-work".into(),
        project_id: Some(pid_a.clone()),
    });
    rec_to_beta.sources.push(MemorySource::Kb {
        path: "kb/shared.md".into(),
        revision: None,
    });
    let rec_to_area = mk_memory(
        "mem-reassigned-area",
        "MOVED_TO_AREA_ONLY",
        Some("AlphaMem"),
        &["[[1700000000091-1@00:05]]"],
    );
    let rec_stay_alpha = mk_memory(
        "mem-stays-alpha",
        "STAYS_ALPHA",
        Some("AlphaMem"),
        &["[[1700000000091-1@00:10]]"],
    );

    let key_beta = serde_json::json!(["memory", rec_to_beta.id]).to_string();
    let base_beta = areas::assignment_baseline(
        serde_json::json!(rec_to_beta.project),
        rec_to_beta.assignment.as_ref(),
    );
    projects.other.insert(
        format!("area-link:{key_beta}"),
        serde_json::to_value(areas::Link {
            schema_version: 1,
            target: areas::Target {
                area_id: "area-work".into(),
                project_id: Some(pid_b.clone()),
            },
            baseline: base_beta,
            extra: Default::default(),
        })
        .unwrap(),
    );

    let key_area = serde_json::json!(["memory", rec_to_area.id]).to_string();
    let base_area = areas::assignment_baseline(
        serde_json::json!(rec_to_area.project),
        rec_to_area.assignment.as_ref(),
    );
    projects.other.insert(
        format!("area-link:{key_area}"),
        serde_json::to_value(areas::Link {
            schema_version: 1,
            target: areas::Target {
                area_id: "area-work".into(),
                project_id: None,
            },
            baseline: base_area,
            extra: Default::default(),
        })
        .unwrap(),
    );

    let memory = vec![rec_to_beta, rec_to_area, rec_stay_alpha];
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects: &projects,
        graph: None,
        orgs: None,
        memory: &memory,
        today: today(),
    };

    let alpha_auth = resolve_scope(
        &ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: "t-mem-alpha".into(),
            scope: AskScope::Project(pid_a),
        },
        &inputs,
    )
    .unwrap();
    let alpha_ids: Vec<_> = alpha_auth.memory.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(alpha_ids, vec!["mem-stays-alpha"]);

    let beta_auth = resolve_scope(
        &ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: "t-mem-beta".into(),
            scope: AskScope::Project(pid_b),
        },
        &inputs,
    )
    .unwrap();
    let beta_ids: Vec<_> = beta_auth.memory.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(beta_ids, vec!["mem-reassigned-beta"]);
}

#[test]
fn canary_unreadable_area_link_excludes_meeting_and_memory_fail_closed() {
    let m_ok = mk_meeting("1700000000101-1", "Healthy", "CANARY_LINK_OK", "T");
    let m_bad = mk_meeting("1700000000102-1", "CorruptLink", "CANARY_LINK_BAD", "T");
    let meetings = vec![m_ok, m_bad];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "AlphaLink", areas::Status::Active, "");
    projects
        .meeting_projects
        .insert("1700000000101-1".into(), "AlphaLink".into());
    projects
        .meeting_projects
        .insert("1700000000102-1".into(), "AlphaLink".into());

    let bad_meeting_key = areas::meeting_key("1700000000102-1");
    projects.other.insert(
        format!("area-link:{bad_meeting_key}"),
        serde_json::json!({"schema_version": 1, "target": {"area_id": ""}}),
    );

    let mem_ok = mk_memory(
        "mem-link-ok",
        "MEM_LINK_OK",
        Some("AlphaLink"),
        &["[[1700000000101-1@00:05]]"],
    );
    let mem_bad = mk_memory(
        "mem-link-bad",
        "MEM_LINK_BAD",
        Some("AlphaLink"),
        &["[[1700000000101-1@00:06]]"],
    );
    let bad_mem_key = serde_json::json!(["memory", mem_bad.id]).to_string();
    projects.other.insert(
        format!("area-link:{bad_mem_key}"),
        serde_json::json!({"schema_version": 1, "target": "not-an-object"}),
    );

    let memory = vec![mem_ok, mem_bad];
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects: &projects,
        graph: None,
        orgs: None,
        memory: &memory,
        today: today(),
    };
    let auth = resolve_scope(
        &ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: "t-unreadable-link".into(),
            scope: AskScope::Project(pid),
        },
        &inputs,
    )
    .unwrap();
    let meeting_ids: Vec<_> = auth.meetings.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(meeting_ids, vec!["1700000000101-1"]);
    let mem_ids: Vec<_> = auth.memory.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(mem_ids, vec!["mem-link-ok"]);
}

#[test]
fn canary_unreadable_project_entry_fails_closed_instead_of_synthesizing_active() {
    let m1 = mk_meeting("1700000000111-1", "CorruptProj", "CANARY_CORRUPT_P", "T");
    let meetings = vec![m1];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let mut projects = Projects::default();
    let pid = areas::project_id("CorruptAlpha");
    projects.projects.push("CorruptAlpha".into());
    projects
        .meeting_projects
        .insert("1700000000111-1".into(), "CorruptAlpha".into());
    projects.other.insert(
        format!("area-project:{pid}"),
        serde_json::json!({"schema_version": 1, "id": pid, "name": "CorruptAlpha", "status": "bogus"}),
    );
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects: &projects,
        graph: None,
        orgs: None,
        memory: &[],
        today: today(),
    };
    let req = ScopeRequest {
        workspace_id: PERSONAL_WORKSPACE_ID,
        thread_id: "t-corrupt-proj".into(),
        scope: AskScope::Project(pid.clone()),
    };
    assert_eq!(
        resolve_scope(&req, &inputs).err().unwrap(),
        ScopeError::StoreUnavailable
    );

    let mut foreign = projects.clone();
    foreign.other.insert(
        format!("area-project:{pid}"),
        serde_json::json!({
            "schema_version": 1,
            "id": pid,
            "name": "CorruptAlpha",
            "status": "bogus",
            "workspace_id": other_workspace()
        }),
    );
    let foreign_inputs = ScopeInputs {
        projects: &foreign,
        ..inputs
    };
    assert_eq!(
        resolve_scope(&req, &foreign_inputs).err().unwrap(),
        ScopeError::WrongWorkspace
    );
}

#[test]
fn canary_cyclic_project_redirects_fail_closed() {
    let m1 = mk_meeting("1700000000121-1", "CycleA", "CANARY_CYC_A", "T");
    let m2 = mk_meeting("1700000000122-1", "CycleB", "CANARY_CYC_B", "T");
    let meetings = vec![m1, m2];
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let mut projects = Projects::default();
    let pid_a = add_project(&mut projects, "CycleAlpha", areas::Status::Active, "");
    let pid_b = add_project(&mut projects, "CycleBeta", areas::Status::Active, "");
    projects
        .meeting_projects
        .insert("1700000000121-1".into(), "CycleAlpha".into());
    projects
        .meeting_projects
        .insert("1700000000122-1".into(), "CycleBeta".into());
    projects
        .aliases
        .insert("CycleAlpha".into(), "CycleBeta".into());
    projects
        .aliases
        .insert("CycleBeta".into(), "CycleAlpha".into());
    let mk_merge = |id: &str, into: &str| crate::core::project_merge::ProjectMerge {
        id: id.into(),
        into: into.into(),
        active: true,
        backup: PathBuf::new(),
        checksum: String::new(),
        previous: None,
        assignment_baseline: None,
        baseline_version: None,
        area_changes: Default::default(),
    };
    projects
        .merges
        .insert("CycleAlpha".into(), mk_merge("m-a", "CycleBeta"));
    projects
        .merges
        .insert("CycleBeta".into(), mk_merge("m-b", "CycleAlpha"));

    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings: &meetings,
        suppressed_meeting_ids: &suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects: &projects,
        graph: None,
        orgs: None,
        memory: &[],
        today: today(),
    };
    for pid in [pid_a, pid_b] {
        let req = ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: "t-cycle-proj".into(),
            scope: AskScope::Project(pid),
        };
        assert_eq!(
            resolve_scope(&req, &inputs).err().unwrap(),
            ScopeError::Unresolved
        );
    }
}

fn resolve_ids(
    projects: &Projects,
    meetings: &[Meeting],
    suppressed: &BTreeSet<String>,
    memory: &[MemoryRecord],
    scope: AskScope,
) -> Result<(Vec<String>, Vec<String>), ScopeError> {
    let pipeline = Pipeline::default();
    let inputs = ScopeInputs {
        active_workspace_id: PERSONAL_WORKSPACE_ID,
        meetings,
        suppressed_meeting_ids: suppressed,
        tasks: &[],
        pipeline: &pipeline,
        projects,
        graph: None,
        orgs: None,
        memory,
        today: today(),
    };
    let auth = resolve_scope(
        &ScopeRequest {
            workspace_id: PERSONAL_WORKSPACE_ID,
            thread_id: "t-followup".into(),
            scope,
        },
        &inputs,
    )?;
    Ok((
        auth.meetings.iter().map(|m| m.id.clone()).collect(),
        auth.memory.iter().map(|r| r.id.clone()).collect(),
    ))
}

#[test]
fn meeting_scope_cannot_read_annotation_evidence_even_with_a_matching_citation() {
    let meeting = mk_meeting("1700000000201-1", "Live", "C", "T");
    let scope = AskScope::Meeting(meeting.id.clone());
    let plain = mk_memory("plain", "OK", None, &["[[1700000000201-1]]"]);
    let mut mixed = mk_memory("mixed", "PRIVATE", None, &["[[1700000000201-1]]"]);
    mixed.sources.push(MemorySource::Kb {
        path: "sidenote:annotation:v1:636170:0:2".into(),
        revision: None,
    });
    let (_, ids) = resolve_ids(
        &Projects::default(),
        &[meeting],
        &BTreeSet::new(),
        &[plain, mixed],
        scope,
    )
    .unwrap();
    assert_eq!(ids, ["plain"]);
}

#[test]
fn bare_suppressed_meeting_id_is_excluded_from_all_meetings_memory() {
    let live = mk_meeting("1700000000201-1", "Live", "C", "T");
    let gone = mk_meeting("1700000000202-1", "Gone", "C", "T");
    let memory = vec![
        mk_memory("keep", "KEEP", None, &["[[1700000000201-1@00:05]]"]),
        mk_memory("bracketed", "LEAK", None, &["[[1700000000202-1]]"]),
        mk_memory("bare", "LEAK", None, &["1700000000202-1"]),
    ];
    let suppressed = BTreeSet::from([gone.id.clone()]);
    let (_, mem) = resolve_ids(
        &Projects::default(),
        &[live, gone],
        &suppressed,
        &memory,
        AskScope::AllMeetings,
    )
    .unwrap();
    assert_eq!(mem, ["keep"]);
}

#[test]
fn inactive_project_scope_fails_closed() {
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "Dormant", areas::Status::Inactive, "");
    projects
        .meeting_projects
        .insert("1700000000211-1".into(), "Dormant".into());
    let m = mk_meeting("1700000000211-1", "Dormant", "C", "T");
    assert_eq!(
        resolve_ids(
            &projects,
            &[m],
            &BTreeSet::new(),
            &[],
            AskScope::Project(pid)
        )
        .err(),
        Some(ScopeError::Deleted)
    );
}

#[test]
fn unreadable_alias_used_for_attribution_excludes_meeting_and_memory() {
    let via_alias = mk_meeting("1700000000221-1", "ViaAlias", "C", "T");
    let direct = mk_meeting("1700000000222-1", "Direct", "C", "T");
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "BetaAlias", areas::Status::Active, "");
    projects
        .aliases
        .insert("OldAlias".into(), "BetaAlias".into());
    projects
        .meeting_projects
        .insert(via_alias.id.clone(), "OldAlias".into());
    projects
        .meeting_projects
        .insert(direct.id.clone(), "BetaAlias".into());
    projects.other.insert(
        "area-alias:OldAlias".into(),
        serde_json::json!({"schema_version": 1, "kind": "bogus"}),
    );
    let memory = vec![
        mk_memory(
            "via-alias",
            "LEAK",
            Some("OldAlias"),
            &["[[1700000000222-1]]"],
        ),
        mk_memory("direct", "OK", Some("BetaAlias"), &["[[1700000000222-1]]"]),
    ];
    let (meetings, mem) = resolve_ids(
        &projects,
        &[via_alias, direct],
        &BTreeSet::new(),
        &memory,
        AskScope::Project(pid),
    )
    .unwrap();
    assert_eq!(meetings, ["1700000000222-1"]);
    assert_eq!(mem, ["direct"]);
}

#[test]
fn legacy_merged_project_id_resolves_to_survivor_without_catalog_redirect() {
    let m = mk_meeting("1700000000231-1", "Merged", "C", "T");
    let mut projects = Projects::default();
    let survivor = add_project(&mut projects, "BetaMerged", areas::Status::Active, "");
    projects.projects.push("AlphaMerged".into());
    projects
        .aliases
        .insert("AlphaMerged".into(), "BetaMerged".into());
    projects
        .meeting_projects
        .insert(m.id.clone(), "AlphaMerged".into());
    projects.merges.insert(
        "AlphaMerged".into(),
        crate::core::project_merge::ProjectMerge {
            id: "m-legacy".into(),
            into: "BetaMerged".into(),
            active: true,
            backup: PathBuf::new(),
            checksum: String::new(),
            previous: None,
            assignment_baseline: None,
            baseline_version: None,
            area_changes: Default::default(),
        },
    );
    let old_id = areas::project_id("AlphaMerged");
    assert_ne!(old_id, survivor);
    let (meetings, _) = resolve_ids(
        &projects,
        &[m],
        &BTreeSet::new(),
        &[],
        AskScope::Project(old_id),
    )
    .unwrap();
    assert_eq!(meetings, ["1700000000231-1"]);
}

#[test]
fn non_uuid_project_workspace_id_fails_closed() {
    let m = mk_meeting("1700000000241-1", "BadWs", "C", "T");
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "BadWorkspace", areas::Status::Active, "");
    projects
        .meeting_projects
        .insert(m.id.clone(), "BadWorkspace".into());
    projects.other.insert(
        format!("area-project:{pid}"),
        serde_json::json!({
            "schema_version": 1,
            "id": pid,
            "name": "BadWorkspace",
            "area_id": null,
            "status": "active",
            "converted_to": null,
            "workspace_id": "not-a-uuid"
        }),
    );
    assert_eq!(
        resolve_ids(
            &projects,
            &[m],
            &BTreeSet::new(),
            &[],
            AskScope::Project(pid)
        )
        .err(),
        Some(ScopeError::StoreUnavailable)
    );
}

#[test]
fn signed_seconds_in_meeting_citation_are_rejected() {
    let m = mk_meeting("1700000000251-1", "Cited", "C", "T");
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "CitedProj", areas::Status::Active, "");
    projects
        .meeting_projects
        .insert(m.id.clone(), "CitedProj".into());
    let memory = vec![
        mk_memory(
            "ok",
            "OK",
            Some("CitedProj"),
            &["[[1700000000251-1@00:05]]"],
        ),
        mk_memory(
            "plus",
            "BAD",
            Some("CitedProj"),
            &["[[1700000000251-1@00:+1]]"],
        ),
        mk_memory(
            "short",
            "BAD",
            Some("CitedProj"),
            &["[[1700000000251-1@00:5]]"],
        ),
    ];
    let (_, mem) = resolve_ids(
        &projects,
        &[m],
        &BTreeSet::new(),
        &memory,
        AskScope::Project(pid),
    )
    .unwrap();
    assert_eq!(mem, ["ok"]);
}
