//! Writer guard for the synthetic knowledge corpus.
//!
//! The corpus is committed input to retrieval tests. These tests regenerate the engine-owned
//! files through the same Rust types and publication paths as the app, then byte-compare the
//! result with the committed snapshots so the fixtures cannot drift from the real formats.
use super::{Helper, Language, language, prompt, schema};
use crate::core::{
    meeting_router::{
        CapturedWord, Chunk, Offset, RoutingConfig, Segment, Transcript, english_fallback,
        revision::{self, Revision},
    },
    memory::{
        Basis, MemoryFile, MemoryProposal, MemoryRecord, MemorySource, PendingProposal, ProposalOp,
        ProposalStatus, RecordStatus, RecordType, source_fingerprint,
    },
    settle, store_io,
};
use serde_json::json;
use sha2::Digest;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const MEETING_ID: &str = "1767605400000-101";
const MEETING_ID_HINDI: &str = "1767952800000-104";
const INPUT_CHECKSUM_HINDI: &str =
    "1000000000000000000000000000000000000000000000000000000000000104";
const FIXED_TIME: &str = "2026-02-15T12:00:00Z";
const INPUT_CHECKSUM: &str = "1000000000000000000000000000000000000000000000000000000000000001";
const CONFIG_CHECKSUM: &str = "2000000000000000000000000000000000000000000000000000000000000002";
const PLAN_REVISION: &str = "3000000000000000000000000000000000000000000000000000000000000003";
const GENERATION: u128 = 700;

const MANIFEST: &str = r#"{
  "status": "complete",
  "title": "Aurora launch kickoff",
  "title_source": "calendar",
  "created_at_ms": 1767605400000,
  "duration_ms": 1800000,
  "export_path": "hex-input/1767605400000-101"
}
"#;

const TRANSCRIPT_NDJSON: &str = concat!(
    r#"{"start_ms":0,"end_ms":8000,"source":"microphone","text":"We need the Aurora launch checklist ready before Friday."}"#,
    "\n",
    r#"{"start_ms":8000,"end_ms":16000,"source":"microphone","text":"Hindi capture placeholder for the launch risk."}"#,
    "\n",
    r#"{"start_ms":16000,"end_ms":24000,"source":"system","text":"The retrieval index must respect workspace grants."}"#,
    "\n"
);

const TRANSCRIPT_NDJSON_HINDI: &str = concat!(
    r#"{"source":"mic","track":"mic","start_ms":12000,"end_ms":24000,"speaker":"Meera Kulkarni","language":"hi","text":"मीरा ने लॉन्च तारीख की पुष्टि की"}"#,
    "\n",
    r#"{"source":"mic","track":"mic","start_ms":12000,"end_ms":24000,"speaker":"Meera Kulkarni","language":"en","text":"Meera confirmed the launch date."}"#,
    "\n",
    r#"{"source":"mic","track":"mic","start_ms":24000,"end_ms":40000,"speaker":"Dinesh Rao","text":"Dino will check the launch checklist."}"#,
    "\n"
);

const USER_NOTES: &str = "# Owner notes\n\n- Check the launch-risk owner before Friday.\n- Umbra details stay out of the general project search.\n";

struct ChunkSpeech<'a> {
    speaker: &'a str,
    turn: &'a str,
    english: &'a str,
}

fn chunk(
    id: &str,
    start: f64,
    end: f64,
    track: &str,
    speech: ChunkSpeech<'_>,
    words: Vec<CapturedWord>,
) -> Chunk {
    Chunk {
        id: id.into(),
        start,
        end,
        track: track.into(),
        speaker: Some(speech.speaker.into()),
        turn: Some(speech.turn.into()),
        english: speech.english.into(),
        audio_start: Some(start),
        words,
    }
}

fn word(text: &str, start: f64, end: f64) -> CapturedWord {
    CapturedWord {
        text: text.into(),
        start,
        end,
    }
}

fn baseline() -> Vec<Chunk> {
    vec![
        chunk(
            "capture-a-000",
            0.0,
            8.0,
            "microphone",
            ChunkSpeech {
                speaker: "Aarav Menon",
                turn: "turn-1",
                english: "We need the Aurora launch checklist ready before Friday.",
            },
            vec![
                word("We", 0.0, 0.4),
                word("need", 0.4, 0.8),
                word("the", 0.8, 1.0),
                word("Aurora", 1.0, 1.8),
            ],
        ),
        chunk(
            "capture-a-001",
            8.0,
            16.0,
            "microphone",
            ChunkSpeech {
                speaker: "Meera Kulkarni",
                turn: "turn-2",
                english: "Hindi capture placeholder for the launch risk.",
            },
            vec![
                word("Hindi", 8.0, 8.5),
                word("capture", 8.5, 9.2),
                word("placeholder", 9.2, 10.1),
            ],
        ),
        chunk(
            "capture-a-002",
            16.0,
            24.0,
            "system",
            ChunkSpeech {
                speaker: "Priya Nair",
                turn: "turn-3",
                english: "The retrieval index must respect workspace grants.",
            },
            vec![
                word("The", 16.0, 16.3),
                word("retrieval", 16.3, 17.0),
                word("index", 17.0, 17.5),
            ],
        ),
    ]
}

fn transcript() -> Transcript {
    let baseline = baseline();
    let reason = "fixture language pass unavailable";
    let mut transcript = english_fallback(
        &baseline,
        &RoutingConfig::default(),
        INPUT_CHECKSUM.into(),
        reason,
    );
    transcript.config_checksum = CONFIG_CHECKSUM.into();
    let hindi_chunk = baseline[1].clone();
    let hindi = Segment {
        start: 8.0,
        end: 16.0,
        track: "microphone".into(),
        route: "hi".into(),
        lang: "hi".into(),
        lang_conf: Some(0.97),
        text_original: "शुक्रवार से पहले लॉन्च जोखिम की समीक्षा करें।".into(),
        text_en: Some("Review the launch risk before Friday.".into()),
        english_reading: hindi_chunk.english.clone(),
        provider: "local".into(),
        model: "fixture-indicconformer-hi".into(),
        status: "validated-samples".into(),
        sources: vec![Offset {
            chunk: hindi_chunk,
            joined_start: 0.0,
            joined_end: 8.0,
            scores: None,
        }],
        translate: true,
    };
    transcript.segments.retain(|segment| segment.start != 8.0);
    transcript.segments.insert(1, hindi);
    transcript
}

fn revision() -> Revision {
    let mut evidence = BTreeMap::new();
    evidence.insert(
        "capture-a-001".into(),
        json!({
            "route": "hi",
            "language": "hi",
            "start_sample": 128000,
            "end_sample": 256000,
            "timing": "validated-samples",
            "tokens": [
                {"text":"शुक्रवार","start_sample":0,"end_sample":24000},
                {"text":" से पहले","start_sample":24000,"end_sample":52000},
                {"text":" लॉन्च जोखिम की समीक्षा करें।","start_sample":52000,"end_sample":128000}
            ]
        }),
    );
    Revision {
        generation: GENERATION.to_string(),
        plan_revision: PLAN_REVISION.into(),
        transcript: transcript(),
        alternatives: Vec::new(),
        evidence,
        provenance: json!({
            "fixture": "knowledge-writer-guard",
            "fixture_clock": FIXED_TIME,
            "input": format!("hex-input/{MEETING_ID}"),
            "language_pass": {
                "provider": "local",
                "model": "fixture-indicconformer-hi",
                "timing": "validated-samples"
            }
        }),
    }
}

fn baseline_hindi() -> Vec<Chunk> {
    vec![
        chunk(
            "capture-d-000",
            12.0,
            24.0,
            "mic",
            ChunkSpeech {
                speaker: "Meera Kulkarni",
                turn: "turn-1",
                english: "मीरा ने लॉन्च तारीख की पुष्टि की",
            },
            vec![
                word("मीरा", 12.0, 12.6),
                word("ने", 12.6, 13.0),
                word("लॉन्च", 13.0, 13.8),
            ],
        ),
        chunk(
            "capture-d-001",
            12.0,
            24.0,
            "mic",
            ChunkSpeech {
                speaker: "Meera Kulkarni",
                turn: "turn-1",
                english: "Meera confirmed the launch date.",
            },
            vec![
                word("Meera", 12.0, 12.5),
                word("confirmed", 12.5, 13.2),
                word("the", 13.2, 13.5),
            ],
        ),
        chunk(
            "capture-d-002",
            24.0,
            40.0,
            "mic",
            ChunkSpeech {
                speaker: "Dinesh Rao",
                turn: "turn-2",
                english: "Dino will check the launch checklist.",
            },
            vec![
                word("Dino", 24.0, 24.5),
                word("will", 24.5, 25.0),
                word("check", 25.0, 25.6),
            ],
        ),
    ]
}

fn transcript_hindi() -> Transcript {
    let baseline = baseline_hindi();
    let reason = "fixture language pass unavailable";
    let mut transcript = english_fallback(
        &baseline,
        &RoutingConfig::default(),
        INPUT_CHECKSUM_HINDI.into(),
        reason,
    );
    transcript.config_checksum = CONFIG_CHECKSUM.into();
    let hindi = Segment {
        start: 12.0,
        end: 24.0,
        track: "mic".into(),
        route: "hi".into(),
        lang: "hi".into(),
        lang_conf: Some(0.97),
        text_original: "मीरा ने लॉन्च तारीख की पुष्टि की".into(),
        text_en: Some("Meera confirmed the launch date.".into()),
        english_reading: "मीरा ने लॉन्च तारीख की पुष्टि की Meera confirmed the launch date.".into(),
        provider: "local".into(),
        model: "fixture-indicconformer-hi".into(),
        status: "validated-samples".into(),
        sources: vec![
            Offset {
                chunk: baseline[0].clone(),
                joined_start: 0.0,
                joined_end: 12.0,
                scores: None,
            },
            Offset {
                chunk: baseline[1].clone(),
                joined_start: 0.0,
                joined_end: 12.0,
                scores: None,
            },
        ],
        translate: true,
    };
    transcript.segments.retain(|segment| segment.start != 12.0);
    transcript.segments.insert(0, hindi);
    transcript
}

fn revision_hindi() -> Revision {
    let mut evidence = BTreeMap::new();
    evidence.insert(
        "capture-d-000".into(),
        json!({
            "route": "hi",
            "language": "hi",
            "start_sample": 192000,
            "end_sample": 384000,
            "timing": "validated-samples",
            "tokens": [
                {"text":"मीरा","start_sample":0,"end_sample":9600},
                {"text":" ने","start_sample":9600,"end_sample":14400},
                {"text":" लॉन्च तारीख की पुष्टि की","start_sample":14400,"end_sample":192000}
            ]
        }),
    );
    Revision {
        generation: GENERATION.to_string(),
        plan_revision: PLAN_REVISION.into(),
        transcript: transcript_hindi(),
        alternatives: Vec::new(),
        evidence,
        provenance: json!({
            "fixture": "knowledge-writer-guard",
            "fixture_clock": FIXED_TIME,
            "input": format!("hex-input/{MEETING_ID_HINDI}"),
            "language_pass": {
                "provider": "local",
                "model": "fixture-indicconformer-hi",
                "timing": "validated-samples"
            }
        }),
    }
}

fn summary(transcript_revision: &str) -> schema::Summary {
    let mut made_by = prompt::provenance(Helper::Claude, "fixture-notes-model", false, false);
    if let Some(record) = made_by.as_object_mut() {
        record.insert("time".into(), FIXED_TIME.into());
    }
    language::stamp(&mut made_by, Language::Routed, Some(transcript_revision));
    schema::Summary {
        title: "Aurora launch kickoff".into(),
        kind: "project".into(),
        people: vec![
            "Aarav Menon".into(),
            "Meera Kulkarni".into(),
            "Priya Nair".into(),
        ],
        context: vec![
            "Aurora Launch is the Zenthar Robotics release project.".into(),
            "The retrieval index must respect workspace grants.".into(),
        ],
        topics: vec![schema::Topic {
            title: "Launch readiness".into(),
            points: vec![
                schema::Point {
                    kind: "decided".into(),
                    text: "The Aurora launch checklist is due before Friday.".into(),
                    who: Some("Aarav Menon".into()),
                    at: vec!["00:00:01".into()],
                },
                schema::Point {
                    kind: "concern".into(),
                    text: "The launch risk review is still owned by Meera Kulkarni.".into(),
                    who: Some("Meera Kulkarni".into()),
                    at: vec!["00:00:09".into()],
                },
                schema::Point {
                    kind: "fact".into(),
                    text: "Search results must respect workspace grants.".into(),
                    who: Some("Priya Nair".into()),
                    at: vec!["00:00:18".into()],
                },
            ],
        }],
        todo: vec![
            schema::Todo {
                title: "Prepare launch checklist".into(),
                task: "Prepare launch checklist".into(),
                description: "Include owner, date and launch-risk sign-off.".into(),
                status: "todo".into(),
                waiting_on: None,
                subtasks: vec![schema::Subtask {
                    title: "Confirm launch-risk owner".into(),
                    id: "sub-launch-owner".into(),
                    done: false,
                }],
                team: Some("Aurora Launch".into()),
                owner: Some("Aarav Menon".into()),
                due: Some("2026-02-18".into()),
                due_default: false,
                at: vec!["00:00:01".into()],
                span: vec!["00:00:01".into(), "00:00:07".into()],
                id: "task-aurora-checklist".into(),
                reference: String::new(),
            },
            schema::Todo {
                title: "Review workspace grants".into(),
                task: "Review workspace grants".into(),
                description: "Check personal and team retrieval cases before launch.".into(),
                status: "waiting".into(),
                waiting_on: Some(schema::Waiting {
                    reference: None,
                    task_id: None,
                    text: Some("Priya Nair's index review".into()),
                }),
                subtasks: Vec::new(),
                team: Some("Aurora Launch".into()),
                owner: Some("Priya Nair".into()),
                due: Some("2026-02-20".into()),
                due_default: false,
                at: vec!["00:00:18".into()],
                span: Vec::new(),
                id: "task-workspace-grants".into(),
                reference: String::new(),
            },
        ],
        to_settle: vec![schema::Unsettled {
            question: "Does the Friday deadline include the bilingual transcript review?".into(),
            waits_on: Some("Meera Kulkarni".into()),
        }],
        verify: vec!["Check the confidential project exclusion before launch.".into()],
        schema: 2,
        made_by: Some(made_by),
    }
}

struct StandardSummary {
    id: &'static str,
    title: &'static str,
    project: &'static str,
    people: &'static [&'static str],
    speaker: &'static str,
    task: Option<&'static str>,
    extra_task: Option<(&'static str, &'static str)>,
}

const STANDARD_SUMMARIES: &[StandardSummary] = &[
    StandardSummary {
        id: "1755165600000-113",
        title: "Cold Legacy Review",
        project: "Mercury Retrieval",
        people: &["Sara Thomas"],
        speaker: "Sara Thomas",
        task: Some("Archive cold legacy notes"),
        extra_task: None,
    },
    StandardSummary {
        id: "1767794400000-102",
        title: "Aurora Kickoff",
        project: "Aurora Launch",
        people: &["Aarav Menon", "Meera Kulkarni"],
        speaker: "Aarav Menon",
        task: None,
        extra_task: None,
    },
    StandardSummary {
        id: "1767952800000-104",
        title: "Aurora Hindi Review",
        project: "Aurora Launch",
        people: &["Meera Kulkarni", "Dinesh Rao"],
        speaker: "Meera Kulkarni",
        task: Some("Confirm launch date"),
        extra_task: None,
    },
    StandardSummary {
        id: "1768230000000-105",
        title: "Mercury Planning",
        project: "Mercury Retrieval",
        people: &["Sara Thomas", "Aarav Bhatt"],
        speaker: "Sara Thomas",
        task: Some("Retire Elasticsearch references"),
        extra_task: None,
    },
    StandardSummary {
        id: "1768388400000-106",
        title: "Retrieval Decision",
        project: "Mercury Retrieval",
        people: &["Aarav Bhatt", "Priya Nair"],
        speaker: "Aarav Bhatt",
        task: None,
        extra_task: None,
    },
    StandardSummary {
        id: "1768579200000-107",
        title: "Umbra Compliance Review",
        project: "Umbra Compliance",
        people: &["Elena D'Souza"],
        speaker: "Elena D'Souza",
        task: Some("Collect confidential audit evidence"),
        extra_task: None,
    },
    StandardSummary {
        id: "1768813200000-108",
        title: "Ranking Review",
        project: "Mercury Retrieval",
        people: &["Aarav Bhatt", "Aarav Menon"],
        speaker: "Aarav Bhatt",
        task: Some("Rank owner-confirmed memory first"),
        extra_task: None,
    },
    StandardSummary {
        id: "1769002200000-109",
        title: "Vendor Dictation",
        project: "Aurora Launch",
        people: &["Dinesh Rao", "Priya Nair"],
        speaker: "Dinesh Rao",
        task: None,
        extra_task: None,
    },
    StandardSummary {
        id: "1769164200000-110",
        title: "Workspace Conflict",
        project: "Mercury Retrieval",
        people: &["Meera Kulkarni", "Kabir Shah"],
        speaker: "Meera Kulkarni",
        task: None,
        extra_task: None,
    },
    StandardSummary {
        id: "1769418000000-111",
        title: "Team Workspace Sync",
        project: "Mercury Retrieval",
        people: &["Kabir Shah", "Priya Nair"],
        speaker: "Kabir Shah",
        task: Some("Publish team workspace grants"),
        extra_task: Some(("Review team workspace grants", "Priya Nair")),
    },
    StandardSummary {
        id: "1769610600000-112",
        title: "Forgetting Review",
        project: "Mercury Retrieval",
        people: &["Priya Nair"],
        speaker: "Priya Nair",
        task: None,
        extra_task: None,
    },
];

fn standard_summary(spec: &StandardSummary) -> schema::Summary {
    let context = format!("{}: {}", spec.project, spec.title);
    let todo = |task: &str, owner: &str, index: usize| schema::Todo {
        title: task.into(),
        task: task.into(),
        description: format!("{task} for {}", spec.project),
        status: "todo".into(),
        waiting_on: None,
        subtasks: Vec::new(),
        team: Some(spec.project.into()),
        owner: Some(owner.into()),
        due: Some("2026-02-20".into()),
        due_default: false,
        at: Vec::new(),
        span: Vec::new(),
        id: format!(
            "task-{index:02}-{}",
            spec.project.to_ascii_lowercase().replace(' ', "-")
        ),
        reference: String::new(),
    };
    let mut todos = Vec::new();
    if let Some(task) = spec.task {
        todos.push(todo(task, spec.speaker, 1));
    }
    if let Some((task, owner)) = spec.extra_task {
        todos.push(todo(task, owner, 2));
    }
    schema::Summary {
        title: spec.title.into(),
        kind: "meeting".into(),
        people: spec
            .people
            .iter()
            .map(|person| (*person).to_owned())
            .collect(),
        context: vec![context.clone()],
        topics: vec![schema::Topic {
            title: spec.project.into(),
            points: vec![schema::Point {
                kind: "fact".into(),
                text: context,
                who: Some(spec.speaker.into()),
                at: Vec::new(),
            }],
        }],
        todo: todos,
        to_settle: Vec::new(),
        verify: Vec::new(),
        schema: 2,
        made_by: Some(json!({
            "tool": "sidenote",
            "version": "0.1.0-dev.2",
            "mode": "fixture-generator",
            "batch": 1,
            "revision": 1,
            "generated_at": "2026-02-07T09:00:00Z"
        })),
    }
}

fn publish_summary(
    store: &settle::Store,
    meeting: &str,
    summary: &schema::Summary,
) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(summary)?;
    store.publish_summary(meeting, &serde_json::from_slice(&bytes)?, true)
}

fn write_summary_input(meetings: &Path, id: &str) -> io::Result<()> {
    write(
        &meetings.join(id).join("manifest.json"),
        "{\"status\":\"complete\"}\n",
    )
}

fn tasks_file() -> crate::core::TasksFile {
    crate::core::TasksFile {
        meeting_project: Some("Aurora Launch".into()),
        tasks: vec![
            crate::core::TaskTag {
                i: 0,
                project: "Aurora Launch".into(),
                new: false,
                mine: Some(true),
            },
            crate::core::TaskTag {
                i: 1,
                project: "Aurora Launch".into(),
                new: false,
                mine: Some(false),
            },
        ],
    }
}

fn meeting_source(reference: &str) -> MemorySource {
    MemorySource::Meeting {
        reference: reference.into(),
    }
}

fn kb_source(path: &str, revision: Option<&str>) -> MemorySource {
    MemorySource::Kb {
        path: path.into(),
        revision: revision.map(str::to_owned),
    }
}

struct RecordMeta<'a> {
    status: RecordStatus,
    basis: Basis,
    updated_at: &'a str,
}

fn record(
    id: &str,
    record_type: RecordType,
    text: Option<&str>,
    project: Option<&str>,
    people: &[&str],
    sources: Vec<MemorySource>,
    meta: RecordMeta<'_>,
) -> MemoryRecord {
    MemoryRecord {
        assignment: None,
        id: id.into(),
        record_type,
        text: text.map(str::to_owned),
        project: project.map(str::to_owned),
        people: people.iter().map(|person| (*person).to_owned()).collect(),
        source_fingerprint: source_fingerprint(&sources),
        source_fingerprints: sources
            .iter()
            .map(|source| source_fingerprint(std::slice::from_ref(source)))
            .collect(),
        sources,
        first_seen: Some("2026-01-05T10:00:00Z".into()),
        last_confirmed: Some("2026-02-01T10:00:00Z".into()),
        status: meta.status,
        basis: meta.basis,
        supersedes: None,
        updated_at: meta.updated_at.into(),
    }
}

fn proposal(
    id: &str,
    op: ProposalOp,
    target_id: Option<&str>,
    text: &str,
    status: ProposalStatus,
    decided_at: Option<&str>,
) -> PendingProposal {
    PendingProposal {
        proposal: MemoryProposal {
            id: id.into(),
            op,
            target_id: target_id.map(str::to_owned),
            text: text.into(),
            record_type: RecordType::Story,
            project: Some("Aurora Launch".into()),
            people: vec!["Aarav Menon".into()],
            sources: vec![meeting_source(&format!("[[{MEETING_ID}]]"))],
            rationale: "Synthetic fixture proposal.".into(),
            target_updated_at: None,
        },
        status,
        created_at: "2026-02-02T09:00:00Z".into(),
        decided_at: decided_at.map(str::to_owned),
        comment: None,
        revision: None,
    }
}

fn memory_file() -> MemoryFile {
    let m = |id: &str| meeting_source(&format!("[[{id}]]"));
    let sqlite_sources = vec![
        meeting_source(&format!("[[{MEETING_ID}@00:00:18]]")),
        kb_source("kb/decisions.md", Some("kb-rev-2026-02-01")),
    ];
    let mut records = vec![
        record(
            "mem-person-aarav-menon",
            RecordType::Person,
            Some("Aarav Menon owns the Aurora launch checklist."),
            Some("Aurora Launch"),
            &["Aarav Menon"],
            vec![m(MEETING_ID)],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::OwnerConfirmed,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-aarav-bhatt",
            RecordType::Person,
            Some("Aarav Bhatt reviews retrieval ranking."),
            Some("Mercury Retrieval"),
            &["Aarav Bhatt"],
            vec![m("1768813200000-108")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::SourceSupported,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-meera-kulkarni",
            RecordType::Person,
            Some("Meera Kulkarni answers to Meera or Mira."),
            Some("Aurora Launch"),
            &["Meera Kulkarni"],
            vec![m("1767952800000-104"), kb_source("kb/roster.md", None)],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::OwnerConfirmed,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-priya-nair",
            RecordType::Person,
            Some("Priya Nair owns workspace-grant review."),
            Some("Mercury Retrieval"),
            &["Priya Nair"],
            vec![m("1769418000000-111")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::SourceSupported,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-dinesh-rao",
            RecordType::Person,
            Some("Dinesh Rao is also written as Dino."),
            Some("Aurora Launch"),
            &["Dinesh Rao"],
            vec![m("1769002200000-109")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::Inferred,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-sara-thomas",
            RecordType::Person,
            Some("Sara Thomas is sometimes dictated as Sarah Thomas."),
            Some("Mercury Retrieval"),
            &["Sara Thomas"],
            vec![m("1768230000000-105")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::Unknown,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-kabir-shah",
            RecordType::Person,
            Some("Kabir Shah coordinates team workspace sync."),
            None,
            &["Kabir Shah"],
            vec![m("1769418000000-111")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::Inferred,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-person-elena-dsouza",
            RecordType::Person,
            Some("Elena D'Souza reviews Umbra compliance."),
            Some("Umbra Compliance"),
            &["Elena D'Souza"],
            vec![m("1768579200000-107")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::OwnerConfirmed,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-project-aurora",
            RecordType::Project,
            Some("Aurora Launch is Zenthar Robotics' release project."),
            Some("Aurora Launch"),
            &[],
            vec![m(MEETING_ID)],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::OwnerConfirmed,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-project-mercury",
            RecordType::Project,
            Some("Mercury Retrieval is the work-knowledge retrieval project."),
            Some("Mercury Retrieval"),
            &[],
            vec![m("1768230000000-105")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::SourceSupported,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-project-umbra",
            RecordType::Project,
            Some("Umbra Compliance is confidential."),
            Some("Umbra Compliance"),
            &["Elena D'Souza"],
            vec![m("1768579200000-107")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::OwnerConfirmed,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-decision-sqlite",
            RecordType::Decision,
            Some("The work-knowledge index uses one bounded SQLite FTS index per workspace."),
            Some("Mercury Retrieval"),
            &["Priya Nair"],
            sqlite_sources,
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::SourceSupported,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-decision-elasticsearch",
            RecordType::Decision,
            Some("Use a shared Elasticsearch service for retrieval."),
            Some("Mercury Retrieval"),
            &["Aarav Bhatt"],
            vec![m("1768388400000-106")],
            RecordMeta {
                status: RecordStatus::Superseded,
                basis: Basis::Inferred,
                updated_at: "2026-01-15T10:00:00Z",
            },
        ),
        record(
            "mem-decision-shared-index",
            RecordType::Decision,
            Some("Use one shared index across personal and team workspaces."),
            Some("Mercury Retrieval"),
            &[],
            vec![m("1769164200000-110")],
            RecordMeta {
                status: RecordStatus::Retired,
                basis: Basis::SourceSupported,
                updated_at: "2026-01-24T10:00:00Z",
            },
        ),
        record(
            "mem-conflict-release-february",
            RecordType::Commitment,
            Some("Aurora launch is committed for 2026-02-27."),
            Some("Aurora Launch"),
            &["Aarav Menon"],
            vec![m("1767794400000-102")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::Inferred,
                updated_at: "2026-01-08T10:00:00Z",
            },
        ),
        record(
            "mem-conflict-release-march",
            RecordType::Commitment,
            Some("Aurora launch is committed for 2026-03-06."),
            Some("Aurora Launch"),
            &["Meera Kulkarni"],
            vec![m("1769164200000-110")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::SourceSupported,
                updated_at: "2026-01-24T10:00:00Z",
            },
        ),
        record(
            "mem-question-glossary",
            RecordType::Question,
            Some("Should the glossary expand the acronym HCP?"),
            Some("Mercury Retrieval"),
            &["Sara Thomas"],
            vec![kb_source("kb/missing.md", None)],
            RecordMeta {
                status: RecordStatus::Proposed,
                basis: Basis::Unknown,
                updated_at: "2026-02-01T10:00:00Z",
            },
        ),
        record(
            "mem-commitment-audit",
            RecordType::Commitment,
            Some("Umbra audit evidence stays restricted to the named project."),
            Some("Umbra Compliance"),
            &["Elena D'Souza"],
            vec![m("1768579200000-107")],
            RecordMeta {
                status: RecordStatus::Active,
                basis: Basis::OwnerConfirmed,
                updated_at: "2025-09-14T10:00:00Z",
            },
        ),
        record(
            "mem-story-migration",
            RecordType::Story,
            None,
            None,
            &[],
            vec![],
            RecordMeta {
                status: RecordStatus::Forgotten,
                basis: Basis::Unknown,
                updated_at: "2026-02-05T10:00:00Z",
            },
        ),
        record(
            "mem-story-retired-summaries",
            RecordType::Story,
            Some("Rolling AI summaries were rejected as the record."),
            Some("Mercury Retrieval"),
            &[],
            vec![m("1755165600000-113")],
            RecordMeta {
                status: RecordStatus::Retired,
                basis: Basis::Unknown,
                updated_at: "2025-08-14T10:00:00Z",
            },
        ),
    ];
    records[11].supersedes = Some("mem-decision-elasticsearch".to_owned());
    records[18].source_fingerprint = source_fingerprint(&[m("1769610600000-112")]);
    records[18].source_fingerprints = vec![source_fingerprint(&[m("1769610600000-112")])];
    MemoryFile {
        schema_version: 1,
        records,
        proposals: vec![
            proposal(
                "prop-pending-alias",
                ProposalOp::Add,
                None,
                "Mira is a confirmed short name for Meera Kulkarni.",
                ProposalStatus::Pending,
                None,
            ),
            proposal(
                "prop-accepted-checklist",
                ProposalOp::Confirm,
                Some("mem-person-aarav-menon"),
                "Aarav Menon confirmed the launch-checklist ownership.",
                ProposalStatus::Accepted,
                Some("2026-02-03T09:00:00Z"),
            ),
            proposal(
                "prop-rejected-shared-index",
                ProposalOp::Add,
                None,
                "Use one shared index across personal and team workspaces.",
                ProposalStatus::Rejected,
                Some("2026-02-04T09:00:00Z"),
            ),
        ],
        events: Vec::new(),
        migration: None,
    }
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    store_io::atomic_write(path, bytes.as_ref())
}

fn generate(fixture: &Path, work: &Path) -> io::Result<(String, String)> {
    let meetings = fixture.join("hex-input");
    let folder = meetings.join(MEETING_ID);
    write(&folder.join("manifest.json"), MANIFEST)?;
    write(&folder.join("transcript.ndjson"), TRANSCRIPT_NDJSON)?;
    write(&folder.join("notes.md"), USER_NOTES)?;

    revision::begin(&folder, GENERATION)?;
    let revision_id = revision::commit(&folder, &revision())?;

    let hindi_folder = meetings.join(MEETING_ID_HINDI);
    write(
        &hindi_folder.join("transcript.ndjson"),
        TRANSCRIPT_NDJSON_HINDI,
    )?;
    revision::begin(&hindi_folder, GENERATION)?;
    let hindi_revision_id = revision::commit(&hindi_folder, &revision_hindi())?;

    let state = work.join("state");
    let store = settle::Store::new(state, meetings.clone());
    let summary = summary(&revision_id);
    publish_summary(&store, MEETING_ID, &summary)?;
    for spec in STANDARD_SUMMARIES {
        write_summary_input(&meetings, spec.id)?;
        publish_summary(&store, spec.id, &standard_summary(spec))?;
    }
    let tasks = serde_json::to_value(tasks_file())?;
    store.publish_projects(MEETING_ID, "Aurora launch kickoff", &tasks)?;

    let memory = memory_file();
    write(
        &fixture.join("memory/records.json"),
        serde_json::to_vec_pretty(&memory)?,
    )?;
    let mut baselines = BTreeMap::new();
    for (capture, capture_folder) in [(MEETING_ID, &folder), (MEETING_ID_HINDI, &hindi_folder)] {
        let (_id, loaded) = revision::load(capture_folder, None)?
            .unwrap_or_else(|| panic!("selected revision exists for {capture}"));
        let text = loaded
            .transcript
            .segments
            .iter()
            .map(|segment| {
                segment
                    .text_original
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        baselines.insert(
            format!("meeting:{capture}"),
            hex::encode(sha2::Sha256::digest(text.as_bytes())),
        );
    }
    write(
        &fixture.join("memory/freshness-baselines.json"),
        serde_json::to_vec_pretty(&baselines)?,
    )?;
    Ok((revision_id, hindi_revision_id))
}

fn generated_paths(revision_id: &str, hindi_revision_id: &str) -> Vec<PathBuf> {
    let mut paths = [
        format!("hex-input/{MEETING_ID}/manifest.json"),
        format!("hex-input/{MEETING_ID}/transcript.ndjson"),
        format!("hex-input/{MEETING_ID}/notes.md"),
        format!("hex-input/{MEETING_ID}/generation.json"),
        format!("hex-input/{MEETING_ID}/transcript.segments.v1.json"),
        format!("hex-input/{MEETING_ID}/revisions/{revision_id}.json"),
        format!("hex-input/{MEETING_ID}/english-summary.json"),
        format!("hex-input/{MEETING_ID}/tasks.json"),
        format!("hex-input/{MEETING_ID_HINDI}/transcript.ndjson"),
        format!("hex-input/{MEETING_ID_HINDI}/generation.json"),
        format!("hex-input/{MEETING_ID_HINDI}/transcript.segments.v1.json"),
        format!("hex-input/{MEETING_ID_HINDI}/revisions/{hindi_revision_id}.json"),
        "memory/records.json".into(),
        "memory/freshness-baselines.json".into(),
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect::<Vec<_>>();
    paths.extend(
        STANDARD_SUMMARIES
            .iter()
            .map(|spec| PathBuf::from(format!("hex-input/{}/english-summary.json", spec.id))),
    );
    paths
}

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/knowledge")
}

fn write_target(target: &Path) -> io::Result<(PathBuf, String)> {
    let names = ["knowledge-fixtures", "knowledge-fixtures-work"];
    let [fixture, work] = names.map(|name| target.join(name));
    let parent = store_io::checked_parent(&fixture)?;
    let outputs = names.map(|name| parent.path.join(name));
    for output in &outputs {
        match fs::symlink_metadata(output) {
            Ok(meta) if meta.is_dir() && !crate::platform::linked(&meta) => {}
            Ok(_) => return Err(io::Error::other("Unsafe fixture output directory")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    for output in &outputs {
        match fs::remove_dir_all(output) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        fs::create_dir(output)?;
    }
    let (revision, _) = generate(&fixture, &work)?;
    Ok((fixture, revision))
}

#[cfg(unix)]
#[test]
fn engine_fixture_rejects_redirected_target_before_cleanup_or_writes() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside");
    let target = temp.path().join("target");
    let existing = outside.join("knowledge-fixtures");
    fs::create_dir_all(existing.join("keep")).unwrap();
    std::os::unix::fs::symlink(&outside, &target).unwrap();

    assert!(write_target(&target).is_err());
    assert!(existing.join("keep").is_dir());
    assert!(!outside.join("knowledge-fixtures-work").exists());
    let folder = existing.join("hex-input").join(MEETING_ID);
    for name in ["manifest.json", "transcript.ndjson", "notes.md"] {
        assert!(!folder.join(name).exists());
    }
}

#[cfg(unix)]
#[test]
fn engine_fixture_checks_work_link_before_replacing_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let keep = target.join("knowledge-fixtures/keep");
    fs::create_dir_all(&keep).unwrap();
    std::os::unix::fs::symlink(temp.path(), target.join("knowledge-fixtures-work")).unwrap();
    assert!(write_target(&target).is_err());
    assert!(keep.is_dir());
}

#[test]
fn engine_fixture_replaces_old_output_trees() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    for name in ["knowledge-fixtures", "knowledge-fixtures-work"] {
        fs::create_dir_all(target.join(name).join("old")).unwrap();
    }
    let (fixture, revision) = write_target(&target).unwrap();
    assert!(!fixture.join("old").exists());
    assert!(!target.join("knowledge-fixtures-work/old").exists());
    assert!(
        fixture
            .join("hex-input")
            .join(MEETING_ID)
            .join("revisions")
            .join(format!("{revision}.json"))
            .is_file()
    );
}

fn generate_in_temp() -> (tempfile::TempDir, PathBuf, (String, String)) {
    let temp = tempfile::tempdir().expect("create fixture scratch");
    let fixture = temp.path().join("fixture");
    let work = temp.path().join("work");
    let revisions = generate(&fixture, &work).expect("generate engine fixture tree");
    (temp, fixture, revisions)
}

#[test]
fn engine_fixture_generation_matches_committed_snapshots() {
    if std::env::var_os("SIDENOTE_WRITE_FIXTURES").is_some() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let (fixture, revision) = write_target(&target).expect("write engine fixture tree");
        eprintln!(
            "wrote knowledge fixtures to {} (revision {revision})",
            fixture.display()
        );
        return;
    }

    let (_temp, generated_root, revisions) = generate_in_temp();
    for relative in generated_paths(&revisions.0, &revisions.1) {
        let generated_path = generated_root.join(&relative);
        let committed_path = fixture_root().join(&relative);
        let generated = fs::read(&generated_path)
            .unwrap_or_else(|e| panic!("read generated {}: {e}", relative.display()));
        let committed = fs::read(&committed_path)
            .unwrap_or_else(|e| panic!("read committed {}: {e}", relative.display()));
        if generated != committed {
            let position = generated
                .iter()
                .zip(&committed)
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| generated.len().min(committed.len()));
            panic!(
                "engine fixture drift at {}: generated {} bytes, committed {} bytes, first difference at byte {position}",
                relative.display(),
                generated.len(),
                committed.len()
            );
        }
    }
}

#[test]
fn engine_fixture_revision_round_trips_through_publication() {
    let (_temp, fixture, revisions) = generate_in_temp();
    let revision_id = &revisions.0;
    let folder = fixture.join("hex-input").join(MEETING_ID);
    let (loaded_id, loaded) = revision::load(&folder, None)
        .expect("load selected revision")
        .expect("selected revision exists");
    assert_eq!(&loaded_id, revision_id);
    assert_eq!(loaded.generation, GENERATION.to_string());
    assert!(loaded.transcript.segments.iter().any(|segment| {
        segment.lang == "hi"
            && segment.text_en.as_deref() == Some("Review the launch risk before Friday.")
    }));
    let pinned = revision::load(&folder, Some(revision_id))
        .expect("load pinned revision")
        .expect("pinned revision exists");
    assert_eq!(&pinned.0, revision_id);
}

#[test]
fn engine_fixture_summary_tasks_and_memory_decode_as_engine_types() {
    let (_temp, fixture, revisions) = generate_in_temp();
    let revision_id = &revisions.0;
    let folder = fixture.join("hex-input").join(MEETING_ID);
    let summary_bytes = fs::read(folder.join("english-summary.json")).unwrap();
    let summary: schema::Summary = serde_json::from_slice(&summary_bytes).unwrap();
    assert_eq!(summary.schema, 2);
    assert_eq!(
        summary
            .made_by
            .as_ref()
            .and_then(|by| by.get("transcript_revision"))
            .and_then(|value| value.as_str()),
        Some(revision_id.as_str())
    );
    assert_eq!(summary.todo.len(), 2);

    assert_eq!(STANDARD_SUMMARIES.len(), 11);
    for spec in STANDARD_SUMMARIES {
        let path = fixture
            .join("hex-input")
            .join(spec.id)
            .join("english-summary.json");
        let bytes =
            fs::read(&path).unwrap_or_else(|e| panic!("read summary {}: {e}", path.display()));
        let summary: schema::Summary = serde_json::from_slice(&bytes)
            .unwrap_or_else(|e| panic!("decode summary {}: {e}", path.display()));
        assert_eq!(summary.schema, 2);
        assert_eq!(summary.title, spec.title);
        assert!(!summary.topics.is_empty());
    }

    let tasks: crate::core::TasksFile =
        serde_json::from_slice(&fs::read(folder.join("tasks.json")).unwrap()).unwrap();
    assert_eq!(tasks.tasks.len(), 2);
    assert_eq!(tasks.meeting_project.as_deref(), Some("Aurora Launch"));

    let memory: MemoryFile =
        serde_json::from_slice(&fs::read(fixture.join("memory/records.json")).unwrap()).unwrap();
    assert_eq!(memory.schema_version, 1);
    assert_eq!(memory.records.len(), 20);
    assert!(
        memory
            .proposals
            .iter()
            .any(|proposal| proposal.status == ProposalStatus::Pending)
    );
}

#[test]
fn engine_fixture_hindi_capture_reads_both_views_through_the_transcript_reader() {
    let (_temp, fixture, revisions) = generate_in_temp();
    let hindi_revision_id = &revisions.1;
    let root = fixture.join("reader-root");
    let dir = root.join("local/transcripts").join("104");
    let source = fixture.join("hex-input").join(MEETING_ID_HINDI);
    for path in fs::read_dir(&source).unwrap() {
        let path = path.unwrap().path();
        if path.is_file() {
            write(
                &dir.join(path.file_name().unwrap()),
                fs::read(&path).unwrap(),
            )
            .unwrap();
        }
    }
    for path in fs::read_dir(source.join("revisions")).unwrap() {
        let path = path.unwrap().path();
        write(
            &dir.join("revisions").join(path.file_name().unwrap()),
            fs::read(&path).unwrap(),
        )
        .unwrap();
    }
    let selection = super::transcript::pinned(&root, "104", hindi_revision_id)
        .expect("the reader selects the pinned hindi revision");

    let original = selection.render();
    assert!(
        original.contains("[00:00:12.000] Meera_Kulkarni (Hindi): मीरा ने लॉन्च तारीख की पुष्टि की"),
        "original view must carry the Hindi passage at the trap timestamp: {original}"
    );
    assert!(
        original
            .contains("[00:00:24.000] Dinesh_Rao (English): Dino will check the launch checklist."),
        "original view must keep the following English passage: {original}"
    );
    assert_eq!(
        original.matches("(English)").count(),
        1,
        "legacy rows would render two English lines at the same timestamp: {original}"
    );

    let transcript = selection.transcript.as_ref().expect("routed selection");
    let english = transcript
        .segments
        .iter()
        .enumerate()
        .filter_map(|(index, segment)| segment.text_en.clone().map(|text| (index, text)))
        .collect::<BTreeMap<_, _>>();
    let english_view = selection.render_english(&english);
    assert!(
        english_view.contains(", translated): Meera confirmed the launch date."),
        "english view must carry the translated passage: {english_view}"
    );
    assert!(
        !english_view.contains("मीरा ने"),
        "english view must not retain the Hindi original: {english_view}"
    );
}
