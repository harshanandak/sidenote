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

    let cite_a = format!("[[{}@00:05]]", m_proj_a.id);
    let cite_b = format!("[[{}]]", m_proj_b.id);
    let cite_team = format!("[[{}@01:10]]", m_team_a.id);
    let cite_org = format!("[[{}]]", m_org_a.id);
    let cite_person = format!("[[{}@00:30]]", m_person_a.id);
    let memory = vec![
        mk_memory("m1", "MEM_PROJ_A_OK", Some("Alpha"), &[&cite_a]),
        mk_memory("m2", "MEM_CROSS_LEAK", Some("Alpha"), &[&cite_a, &cite_b]),
        mk_memory("m3", "MEM_TEAM_A_OK", None, &[&cite_team]),
        mk_memory("m4", "MEM_ORG_A_OK", None, &[&cite_org]),
        mk_memory("m5", "MEM_PERSON_A_OK", None, &[&cite_person]),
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
fn summary_versions_follow_the_selected_meeting_in_both_scopes() {
    let mut meeting = mk_meeting("1700000000022-1", "Planning", "Northwind", "Transcript");
    let contexts = |m: &Meeting| {
        let meetings = std::slice::from_ref(m);
        [
            all_meetings_context(meetings).text,
            context_for_scope(meetings, AskScope::Meeting(m.id.clone())).text,
            crate::core::ask::prompt("", m, &[]),
            crate::core::companies::CompanyData {
                people: vec![],
                meetings: vec![m],
                open: vec![],
                ours: vec![],
                decisions: vec![],
            }
            .ask_context(&[], &Pipeline::default(), &Projects::default())
            .text,
        ]
    };
    let revision = |m: &Meeting| all_meetings_context(std::slice::from_ref(m)).context_revision;
    let initial = revision(&meeting);
    let original = contexts(&meeting);
    let stale = crate::core::notes::freshness::Freshness::Stale {
        made_from: "old".into(),
    };
    meeting.notes_freshness.summary = stale.clone();
    let changed = revision(&meeting);
    assert_ne!(changed, initial);
    assert_eq!(revision(&meeting), changed);
    let warning = "This summary was made from an earlier transcript.";
    for (before, after) in original.iter().zip(contexts(&meeting)) {
        assert!(!before.contains(warning));
        assert_eq!(after.matches(warning).count(), 1);
        assert_eq!(after.replace(meeting.freshness_prompt_label(), ""), *before);
    }
    meeting.notes_freshness.summary = Default::default();
    assert_eq!(revision(&meeting), initial);
    assert_eq!(contexts(&meeting), original);
    for text in &original {
        assert!(text.contains("Northwind"));
        assert!(!text.contains("Summary version:"));
    }
    meeting.summary.edited_raw = Some("Contoso".into());
    meeting.summary.context[0] = "Contoso".into();
    for text in contexts(&meeting) {
        assert!(text.contains("Contoso"));
        assert!(!text.contains("Northwind"));
        assert!(text.contains("Summary version: user_edited"));
    }
    meeting.notes_freshness.summary = stale.clone();
    for text in contexts(&meeting) {
        assert_eq!(text.matches(warning).count(), 1);
        assert_eq!(text.matches("Summary version: user_edited").count(), 1);
        assert!(text.contains("Contoso"));
    }
    meeting.notes_freshness = Default::default();
    meeting.summary.edited_raw = None;
    meeting.summary.context[0] = "Northwind".into();
    assert_eq!(contexts(&meeting), original);
    meeting.notes_freshness.english_transcript = stale;
    let scoped = context_for_scope(
        std::slice::from_ref(&meeting),
        AskScope::Meeting(meeting.id.clone()),
    );
    assert!(scoped.text.contains("authorized-meetings/"));
    assert!(
        scoped
            .text
            .contains("The English transcript is out of date.")
    );
    assert!(matches!(scoped.access, RunnerAccess::Scoped(items) if items.len() == 1));
    assert_ne!(revision(&meeting), initial);
}

fn all_meetings_context(meetings: &[Meeting]) -> ScopedContext {
    context_for_scope(meetings, AskScope::AllMeetings)
}

fn context_for_scope(meetings: &[Meeting], scope: AskScope) -> ScopedContext {
    let suppressed = BTreeSet::new();
    let pipeline = Pipeline::default();
    let projects = Projects::default();
    ScopedContextBuilder::default()
        .build(
            &ScopeRequest {
                workspace_id: PERSONAL_WORKSPACE_ID,
                thread_id: "thread-endpoint-locality".into(),
                scope,
            },
            &ScopeInputs {
                active_workspace_id: PERSONAL_WORKSPACE_ID,
                meetings,
                suppressed_meeting_ids: &suppressed,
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
}

#[test]
fn local_endpoint_with_bare_model_locks_the_thread_against_cloud_connections() {
    let meeting = mk_meeting("1700000000022-1", "Sync", "SUM_LOCALITY", "TRX_LOCALITY");
    let context = all_meetings_context(&[meeting]);
    let local_answer: Message = serde_json::from_str(
        r#"{"role":"assistant","text":"local answer","requested_model":"llama3.2","endpoint_local":true}"#,
    )
    .unwrap();
    let history = [
        Message {
            role: "user".into(),
            text: "first".into(),
            ..Default::default()
        },
        local_answer,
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
        ..Default::default()
    };

    let err = ask_with_options(&context, &history, "unused", &run, |_| {}).unwrap_err();
    assert!(
        err.contains("local model"),
        "cloud switch was not refused: {err}"
    );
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

    let empty = build_for(std::slice::from_ref(&m1), &BTreeSet::new());
    assert!(!empty.text.contains("Your notes"));
    m1.notes = "Northwind blue proof".into();
    let mut hidden = m2.clone();
    hidden.notes = "Contoso private proof".into();
    let saved = build_for(&[m1.clone(), hidden], &BTreeSet::from([m2.id.clone()]));
    for rendered in [
        prompt("RULES", &saved, &[]),
        super::builder::provider_prompt("RULES", &saved, &[]),
    ] {
        assert!(rendered.contains("Your notes"));
        assert!(rendered.contains("Northwind blue proof"));
        assert!(!rendered.contains("Contoso private proof"));
    }
    m1.notes = "Northwind green proof".into();
    let edited = build_for(std::slice::from_ref(&m1), &BTreeSet::new());
    assert_ne!(saved.context_revision, edited.context_revision);
    assert!(!edited.text.contains("blue proof"));
    assert!(edited.text.contains("green proof"));
    m1.notes = "界".repeat(20_000);
    let clipped = all_meetings_context(std::slice::from_ref(&m1));
    m1.notes.push_str("changed beyond the cut");
    let changed = all_meetings_context(std::slice::from_ref(&m1));
    assert_eq!(clipped.text, changed.text);
    assert_ne!(clipped.context_revision, changed.context_revision);
    assert!(super::builder::provider_prompt("RULES", &changed, &[]).contains("Your notes"));
    m1.notes.clear();
    let cleared = build_for(std::slice::from_ref(&m1), &BTreeSet::new());
    assert_eq!(empty.context_revision, cleared.context_revision);
    assert!(!cleared.text.contains("green proof"));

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
        ..Default::default()
    };
    let err = ask_with_options(&ctx_one, &history, "unused", &run, |_| {}).unwrap_err();
    assert!(err.contains("local model"));

    let q_only = [Message {
        role: "user".into(),
        text: "What happened live?".into(),
        ..Default::default()
    }];
    let out_of_scope_live = ScopedRunOptions {
        options: Options {
            live: Some(crate::core::ask_options::LiveSource {
                hint: Some("1700000000021-1".into()),
                start_ms: None,
                explicit_only: true,
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(
        ask_with_options(&ctx_one, &q_only, "unused", &out_of_scope_live, |_| {})
            .unwrap_err()
            .contains("outside this Ask scope")
    );
    let implicit_live = ScopedRunOptions {
        options: Options {
            live: Some(crate::core::ask_options::LiveSource {
                hint: Some("1700000000020-1".into()),
                start_ms: Some(1_000),
                explicit_only: false,
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(
        ask_with_options(&ctx_one, &q_only, "unused", &implicit_live, |_| {})
            .unwrap_err()
            .contains("outside this Ask scope")
    );
    let out_of_scope_agg = ScopedRunOptions {
        options: Options {
            live_aggregate: Some("1700000000021-1".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(
        ask_with_options(&ctx_one, &q_only, "unused", &out_of_scope_agg, |_| {})
            .unwrap_err()
            .contains("outside this Ask scope")
    );
    let unattached_notes = ScopedRunOptions {
        options: Options {
            live_notes: Some("CANARY_UNRELATED_LIVE_NOTES".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(
        ask_with_options(&ctx_one, &q_only, "unused", &unattached_notes, |_| {})
            .unwrap_err()
            .contains("authorized live meeting")
    );
}

#[test]
fn all_meetings_scope_preserves_resolved_transcript_materialization() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let folder = root.path().join("meetings/1700000000030-1");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("english-transcript.md"),
        "[00:00:01] s2 (English): Original speaker label\n",
    )
    .unwrap();
    let mut m = mk_meeting(
        "1700000000030-1",
        "Resolved Speakers",
        "SUMMARY_OK",
        "Resolved text",
    );
    m.folder = folder.clone();
    m.transcript_raw = "[00:00:01] Mira (English): Original speaker label\n".into();

    let ctx = ScopedContextBuilder::default()
        .build(
            &ScopeRequest {
                workspace_id: PERSONAL_WORKSPACE_ID,
                thread_id: "all-thread".into(),
                scope: AskScope::AllMeetings,
            },
            &ScopeInputs {
                active_workspace_id: PERSONAL_WORKSPACE_ID,
                meetings: &[m],
                suppressed_meeting_ids: &BTreeSet::new(),
                tasks: &[],
                pipeline: &Pipeline::default(),
                projects: &Projects::default(),
                graph: None,
                orgs: None,
                memory: &[],
                today: today(),
            },
        )
        .unwrap();
    let all_ctx = ctx
        .all_context
        .as_ref()
        .expect("AllMeetings keeps AllContext");
    let (prepared, written, _lease) =
        crate::core::ask_all::prepare_context_in(&state, all_ctx).unwrap();
    assert_eq!(written, 1);
    assert!(prepared.contains("local") && prepared.contains("ask-transcripts"));
    assert!(!prepared.contains(&folder.join("english-transcript.md").display().to_string()));
}

#[test]
fn canary_provider_prompt_inlines_bounded_authorized_transcripts_without_file_paths() {
    let m_ok = mk_meeting(
        "1700000000131-1",
        "Allowed",
        "SUMMARY_OK",
        "CANARY_PROVIDER_AUTH_TRX",
    );
    let m_big = mk_meeting(
        "1700000000132-1",
        "AllowedHuge",
        "SUMMARY_HUGE",
        &"X".repeat(70_000),
    );
    let m_other = mk_meeting(
        "1700000000133-1",
        "Forbidden",
        "SUMMARY_FORBIDDEN",
        "CANARY_PROVIDER_FORBIDDEN_TRX",
    );
    let meetings = vec![m_ok, m_big, m_other];
    let suppressed = BTreeSet::new();
    let mut projects = Projects::default();
    let pid_a = add_project(&mut projects, "ProvAlpha", "");
    let _pid_b = add_project(&mut projects, "ProvBeta", "");
    projects
        .meeting_projects
        .insert("1700000000131-1".into(), "ProvAlpha".into());
    projects
        .meeting_projects
        .insert("1700000000132-1".into(), "ProvAlpha".into());
    projects
        .meeting_projects
        .insert("1700000000133-1".into(), "ProvBeta".into());
    let ctx = ScopedContextBuilder::default()
        .build(
            &ScopeRequest {
                workspace_id: PERSONAL_WORKSPACE_ID,
                thread_id: "t-provider-inline".into(),
                scope: AskScope::Project(pid_a),
            },
            &ScopeInputs {
                active_workspace_id: PERSONAL_WORKSPACE_ID,
                meetings: &meetings,
                suppressed_meeting_ids: &suppressed,
                tasks: &[],
                pipeline: &Pipeline::default(),
                projects: &projects,
                graph: None,
                orgs: None,
                memory: &[],
                today: today(),
            },
        )
        .unwrap();
    let built = super::builder::provider_prompt("RULES", &ctx, &[]);
    assert!(built.stable.contains("<transcripts>"));
    assert!(built.stable.contains("CANARY_PROVIDER_AUTH_TRX"));
    assert!(built.stable.contains("[truncated]"));
    assert!(!built.stable.contains("CANARY_PROVIDER_FORBIDDEN_TRX"));
    assert!(!built.stable.contains("SUMMARY_FORBIDDEN"));
    assert!(!built.stable.contains("Transcript file (read only):"));
    assert!(!built.stable.contains("authorized-meetings/"));
}

#[test]
fn provider_prompt_inline_transcripts_count_separators_and_notices_against_the_cap() {
    let ids = ["1700000000141-1", "1700000000142-1", "1700000000143-1"];
    let meetings: Vec<_> = ids
        .iter()
        .map(|id| mk_meeting(id, "Cap", "SUMMARY_CAP", &"Y\n".repeat(29_000)))
        .collect();
    let suppressed = BTreeSet::new();
    let mut projects = Projects::default();
    let pid = add_project(&mut projects, "CapProj", "");
    for id in ids {
        projects
            .meeting_projects
            .insert(id.into(), "CapProj".into());
    }
    let ctx = ScopedContextBuilder::default()
        .build(
            &ScopeRequest {
                workspace_id: PERSONAL_WORKSPACE_ID,
                thread_id: "t-provider-cap".into(),
                scope: AskScope::Project(pid),
            },
            &ScopeInputs {
                active_workspace_id: PERSONAL_WORKSPACE_ID,
                meetings: &meetings,
                suppressed_meeting_ids: &suppressed,
                tasks: &[],
                pipeline: &Pipeline::default(),
                projects: &projects,
                graph: None,
                orgs: None,
                memory: &[],
                today: today(),
            },
        )
        .unwrap();
    let built = super::builder::provider_prompt("RULES", &ctx, &[]);
    let start = built.stable.find("<transcripts>").unwrap() + "<transcripts>".len();
    let end = built.stable.find("</transcripts>").unwrap();
    let inline = &built.stable[start..end];
    assert!(inline.contains("[truncated]"));
    assert!(inline.contains("omitted for size"));
    assert!(
        inline.chars().count() <= 60_000,
        "{}",
        inline.chars().count()
    );
}

#[test]
fn dispatch_refuses_a_stale_visibility_generation() {
    use super::builder::visibility_admitted;
    assert!(visibility_admitted(None, 7).is_ok());
    assert!(visibility_admitted(Some(7), 7).is_ok());
    assert!(
        visibility_admitted(Some(7), 8)
            .unwrap_err()
            .contains("deleted")
    );
    assert!(visibility_admitted(Some(u64::MAX), 0).is_err());
}

#[test]
fn provider_keeps_the_end_and_question_context_for_each_hour_count() {
    let id = "1700000000144-1";
    let mut ctx = all_meetings_context(&[mk_meeting(id, "Northwind", "Summary", "Short")]);
    let question = Message {
        role: "user".into(),
        text: "What was the Fabrikam decision?".into(),
        ..Default::default()
    };
    let summary_only = super::builder::provider_prompt("RULES", &ctx, &[]);
    assert_eq!(summary_only.coverage.answer("Answer".into()), "Answer");
    assert_eq!(
        super::builder::prompt("RULES", &ctx, &[])
            .coverage
            .answer("Answer".into()),
        "Answer"
    );
    ctx.scope = AskScope::Meeting(id.into());
    ctx.all_context = None;
    let short = "[00:00:01] Northwind (English): Café ☕";
    ctx.access = RunnerAccess::Scoped(vec![AuthorizedTranscript {
        meeting_id: id.into(),
        transcript: short.into(),
    }]);
    let whole = super::builder::provider_prompt("RULES", &ctx, &[]);
    assert!(whole.stable.contains(short));
    assert_eq!(whole.coverage.answer("Answer".into()), "Answer");

    for hours in 1..=3 {
        let duration = hours * 3600;
        use std::fmt::Write;
        let mut transcript = String::new();
        for t in (0..duration).step_by(2) {
            let fact = match t {
                0 => "Opening",
                t if t == duration / 2 - 2 => "Previous",
                t if t == duration / 2 => "Fabrikam approved",
                t if t == duration / 2 + 2 => "Following",
                t if t == duration - 120 => "Contoso signed",
                _ => "Café ☕ weekly planning details",
            };
            writeln!(
                transcript,
                "[{:02}:{:02}:{:02}] Northwind (English): {fact}",
                t / 3600,
                t / 60 % 60,
                t % 60
            )
            .unwrap();
        }
        ctx.access = RunnerAccess::Scoped(vec![AuthorizedTranscript {
            meeting_id: id.into(),
            transcript,
        }]);
        for history in [&[][..], std::slice::from_ref(&question)] {
            let built = super::builder::provider_prompt("RULES", &ctx, history);
            let inline = built
                .stable
                .split_once("<transcripts>")
                .unwrap()
                .1
                .split_once("</transcripts>")
                .unwrap()
                .0;
            assert!(inline.chars().count() <= 60_000);
            assert!(inline.contains("Opening") && inline.contains("Contoso signed"));
            assert!(inline.contains("[truncated]"));
            if !history.is_empty() {
                let before = inline.find("Previous").unwrap();
                let hit = inline.find("Fabrikam approved").unwrap();
                let after = inline.find("Following").unwrap();
                assert!(before < hit && hit < after);
            }
            assert!(
                built
                    .coverage
                    .answer("Answer".into())
                    .ends_with(TRANSCRIPT_NOTICE)
            );
        }
    }
}

#[test]
fn provider_splits_the_remainder_between_long_transcripts() {
    let short = "[00:00:00] Northwind (English): Short meeting";
    let mut items: Vec<_> = ["Contoso", "Fabrikam"]
        .iter()
        .enumerate()
        .map(|(i, name)| AuthorizedTranscript {
            meeting_id: format!("170000000015{i}-1"),
            transcript: format!(
                "{name} opening\n{}\n{name} closing",
                "ข้อมูล ☕\n".repeat(12_000)
            ),
        })
        .collect();
    items.push(AuthorizedTranscript {
        meeting_id: "1700000000152-1".into(),
        transcript: short.into(),
    });
    let (inline, coverage) = crate::core::ask_all::inline::render(&items, &[]);
    assert!(inline.contains(short));
    assert!(inline.chars().count() <= 60_000);
    assert!(inline.chars().count() > 59_900);
    for name in ["Contoso", "Fabrikam"] {
        let start = inline.find(&format!("{name} opening")).unwrap();
        let end = inline.find(&format!("{name} closing")).unwrap();
        assert!(inline[start..end].chars().count() > 29_000);
    }
    assert!(
        coverage
            .answer("Answer".into())
            .ends_with(TRANSCRIPT_NOTICE)
    );
}

#[test]
fn provider_keeps_parts_of_a_single_huge_line() {
    let question = Message {
        role: "user".into(),
        text: "What was the Fabrikam decision?".into(),
        ..Default::default()
    };
    for filler in ["planning details ", "ข้อมูล☕"] {
        let transcript = format!(
            "Opening {}Fabrikam approved {}Closing",
            filler.repeat(20_000),
            filler.repeat(20_000)
        );
        let items = [AuthorizedTranscript {
            meeting_id: "1700000000160-1".into(),
            transcript,
        }];
        let (inline, coverage) =
            crate::core::ask_all::inline::render(&items, std::slice::from_ref(&question));
        let count = inline.chars().count();
        assert!(count > 40_000 && count <= 60_000);
        for kept in ["Opening", "Fabrikam approved", "Closing", "[truncated]"] {
            assert!(inline.contains(kept), "{kept}");
        }
        assert!(
            coverage
                .answer("Answer".into())
                .ends_with(TRANSCRIPT_NOTICE)
        );
    }
}

const TRANSCRIPT_NOTICE: &str =
    "Some of the transcript was too long to include, so this answer may miss details.";

#[test]
fn only_the_finished_answer_adds_a_notice_and_keeps_summary_times() {
    use crate::core::{AskProgress, ask_options::provider_answer};
    let id = "1700000000144-1";
    let mut ctx = all_meetings_context(&[mk_meeting(id, "Northwind", "Summary", "Short")]);
    ctx.scope = AskScope::Meeting(id.into());
    ctx.all_context = None;
    ctx.text = format!(r#"{{"id":"{id}","text":"Contoso approved","at":["25:00"]}}"#);
    ctx.access = RunnerAccess::Scoped(vec![AuthorizedTranscript {
        meeting_id: id.into(),
        transcript: format!(
            "Opening\n{}[00:25:00] Contoso approved\n{}Closing",
            "Planning\n".repeat(5000),
            "Discussion\n".repeat(5000)
        ),
    }]);
    let prompt = super::builder::provider_prompt("RULES", &ctx, &[]);
    assert!(prompt.stable.contains(&ctx.text));
    assert!(!prompt.stable.contains("[00:25:00]"));
    let citation = format!("Contoso approved [[{id}@25:00]]");
    let streamed = std::cell::RefCell::new(Vec::new());
    let answer = provider_answer(
        &prompt,
        &|event| {
            if let AskProgress::Text { text } = event {
                streamed.borrow_mut().push(text);
            }
        },
        |progress| {
            progress(AskProgress::Text {
                text: "Contoso".into(),
            });
            progress(AskProgress::Text {
                text: citation.clone(),
            });
            Ok(citation.clone())
        },
    )
    .unwrap();
    assert_eq!(streamed.into_inner(), ["Contoso", citation.as_str()]);
    assert_eq!(answer, format!("{citation}\n\n{TRANSCRIPT_NOTICE}"));
}
