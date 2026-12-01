use meetings_domain::{Actor, ChatMessage, ChatScope, ChatThread, Envelope, TitleSource};
use serde_json::Value;
use sidenote::core::Manifest;
use sidenote::core::memory::{Basis, MemoryFile, MemorySource, ProposalStatus, RecordStatus};
use sidenote::core::recording_source::{CompletedMeeting, Source, folders::Discovery};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/knowledge")
}

pub fn read_text(relative: &str) -> String {
    fs::read_to_string(fixture_root().join(relative)).unwrap()
}

pub fn read_json(relative: &str) -> Value {
    serde_json::from_str(&read_text(relative)).unwrap()
}

pub fn hex_ids() -> Vec<String> {
    let mut ids = fs::read_dir(fixture_root().join("hex-input"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

pub fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk_files(&path));
        } else {
            out.push(path);
        }
    }
    out.sort();
    out
}

pub fn memory() -> MemoryFile {
    serde_json::from_str(&read_text("memory/records.json")).unwrap()
}

pub struct ChatEnvelopes {
    pub messages: BTreeMap<PathBuf, Envelope<ChatMessage>>,
    pub threads: BTreeMap<PathBuf, Envelope<ChatThread>>,
}

pub fn chat_envelopes() -> ChatEnvelopes {
    let mut messages = BTreeMap::new();
    let mut threads = BTreeMap::new();
    for path in walk_files(&fixture_root().join("chat")) {
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("read chat envelope {}: {e}", path.display()));
        let directory = path
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        match directory.as_str() {
            "messages" => {
                let envelope = serde_json::from_slice::<Envelope<ChatMessage>>(&bytes)
                    .unwrap_or_else(|e| {
                        panic!("decode chat message envelope {}: {e}", path.display())
                    });
                messages.insert(path, envelope);
            }
            "threads" => {
                let envelope = serde_json::from_slice::<Envelope<ChatThread>>(&bytes)
                    .unwrap_or_else(|e| {
                        panic!("decode chat thread envelope {}: {e}", path.display())
                    });
                threads.insert(path, envelope);
            }
            _ => panic!("unexpected chat envelope path {}", path.display()),
        }
    }
    ChatEnvelopes { messages, threads }
}

fn validate_workspace_map(
    assignments: &Value,
    expected: BTreeSet<String>,
    kind: &str,
    workspace_ids: &BTreeSet<String>,
) {
    let assignments = assignments
        .as_object()
        .unwrap_or_else(|| panic!("item_workspaces.{kind} must be an object"));
    let actual = assignments.keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(actual, expected, "item_workspaces.{kind} keys differ");
    for (id, workspace) in assignments {
        let workspace = workspace.as_str().unwrap();
        assert!(
            workspace_ids.contains(workspace),
            "item_workspaces.{kind}.{id} uses unknown workspace {workspace}"
        );
    }
}

fn le16(bytes: &[u8], at: usize) -> usize {
    u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize
}

fn le32(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

#[derive(Debug)]
struct ZipEntry {
    local_offset: usize,
    compressed_size: usize,
    uncompressed_size: usize,
    compression_method: usize,
}

fn zip_central_entries(bytes: &[u8]) -> BTreeMap<String, ZipEntry> {
    assert!(bytes.len() >= 22);
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut end_record = None;
    for at in (search_start..=bytes.len() - 22).rev() {
        if bytes[at..at + 4] == [0x50, 0x4b, 0x05, 0x06] {
            end_record = Some(at);
            break;
        }
    }
    let end_record = end_record.expect("missing ZIP end of central directory record");
    let entry_count = le16(bytes, end_record + 10);
    let central_size = le32(bytes, end_record + 12);
    let central_offset = le32(bytes, end_record + 16);
    assert!(central_offset + central_size <= end_record);

    let mut entries = BTreeMap::new();
    let mut at = central_offset;
    for _ in 0..entry_count {
        assert!(bytes.len() >= at + 46);
        assert_eq!(bytes[at..at + 4], [0x50, 0x4b, 0x01, 0x02]);
        let compression_method = le16(bytes, at + 10);
        let compressed_size = le32(bytes, at + 20);
        let uncompressed_size = le32(bytes, at + 24);
        let name_len = le16(bytes, at + 28);
        let extra_len = le16(bytes, at + 30);
        let comment_len = le16(bytes, at + 32);
        let local_offset = le32(bytes, at + 42);
        let name_start = at + 46;
        let name_end = name_start + name_len;
        assert!(bytes.len() >= name_end);
        let name = std::str::from_utf8(&bytes[name_start..name_end])
            .unwrap()
            .to_owned();
        entries.insert(
            name,
            ZipEntry {
                local_offset,
                compressed_size,
                uncompressed_size,
                compression_method,
            },
        );
        at = name_end + extra_len + comment_len;
    }
    assert_eq!(at, central_offset + central_size);
    entries
}

fn zip_entry_text<'a>(
    bytes: &'a [u8],
    entries: &BTreeMap<String, ZipEntry>,
    name: &str,
) -> &'a str {
    let entry = entries
        .get(name)
        .unwrap_or_else(|| panic!("missing ZIP entry {name}"));
    assert_eq!(
        entry.compression_method, 0,
        "{name} must be stored uncompressed"
    );
    assert_eq!(entry.compressed_size, entry.uncompressed_size);
    let at = entry.local_offset;
    assert!(bytes.len() >= at + 30);
    assert_eq!(bytes[at..at + 4], [0x50, 0x4b, 0x03, 0x04]);
    let name_len = le16(bytes, at + 26);
    let extra_len = le16(bytes, at + 28);
    let name_start = at + 30;
    let name_end = name_start + name_len;
    assert!(bytes.len() >= name_end);
    assert_eq!(&bytes[name_start..name_end], name.as_bytes());
    let data_start = name_end + extra_len;
    let data_end = data_start + entry.compressed_size;
    assert!(bytes.len() >= data_end);
    std::str::from_utf8(&bytes[data_start..data_end]).unwrap()
}

#[test]
fn corpus_hex_inputs_validate_through_capture_and_discovery() {
    let root = fixture_root().join("hex-input");
    let ids = hex_ids();
    assert_eq!(ids.len(), 13);
    for id in &ids {
        let completed = CompletedMeeting::capture(&root, id).unwrap();
        assert_eq!(completed.id(), id);
        let raw = read_json(&format!("hex-input/{id}/manifest.json"));
        let manifest: Manifest =
            serde_json::from_str(&read_text(&format!("hex-input/{id}/manifest.json")))
                .unwrap_or_else(|e| panic!("decode hex manifest {id}: {e}"));
        assert_eq!(manifest.status.as_deref(), Some("complete"));
        assert!(
            manifest
                .title
                .as_deref()
                .is_some_and(|title| !title.is_empty()),
            "hex manifest {id} needs a title"
        );
        let created_at_ms = manifest
            .created_at_ms
            .unwrap_or_else(|| panic!("hex manifest {id} needs numeric created_at_ms"));
        if let Some(start_ms) = raw.get("start_ms") {
            let start_ms = start_ms
                .as_i64()
                .unwrap_or_else(|| panic!("hex manifest {id} start_ms must be numeric"));
            assert_eq!(
                created_at_ms, start_ms,
                "hex manifest {id} created_at_ms must come from start_ms"
            );
        }
        assert!(
            manifest.duration_ms.is_some_and(|duration| duration > 0.0),
            "hex manifest {id} needs positive numeric duration_ms"
        );
        for line in read_text(&format!("hex-input/{id}/transcript.ndjson")).lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            assert!(row["text"].is_string());
        }
    }
    let mut discovery = Discovery::new(root).unwrap();
    let (completed, listing) = discovery.catch_up().unwrap();
    assert_eq!(completed.len(), 13);
    assert_eq!(listing.unwrap().len(), 13);
}

#[test]
fn corpus_required_counts_and_enum_coverage() {
    let memory = memory();
    assert_eq!(memory.records.len(), 20);
    for status in [
        RecordStatus::Proposed,
        RecordStatus::Active,
        RecordStatus::Superseded,
        RecordStatus::Retired,
        RecordStatus::Forgotten,
    ] {
        assert!(memory.records.iter().any(|record| record.status == status));
    }
    for basis in [
        Basis::OwnerConfirmed,
        Basis::SourceSupported,
        Basis::Inferred,
        Basis::Unknown,
    ] {
        assert!(memory.records.iter().any(|record| record.basis == basis));
    }
    for status in [
        ProposalStatus::Pending,
        ProposalStatus::Accepted,
        ProposalStatus::Rejected,
    ] {
        assert!(
            memory
                .proposals
                .iter()
                .any(|proposal| proposal.status == status)
        );
    }

    let hex = fixture_root().join("hex-input");
    let summaries = walk_files(&hex)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name == "english-summary.json")
        })
        .collect::<Vec<_>>();
    let notes = walk_files(&hex)
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "notes.md"))
        .count();
    assert_eq!(summaries.len() + notes, 18);
    let tasks = summaries
        .iter()
        .map(|path| serde_json::from_str::<Value>(&fs::read_to_string(path).unwrap()).unwrap())
        .map(|summary| summary["todo"].as_array().unwrap().len())
        .sum::<usize>();
    assert_eq!(tasks, 8);

    let state = read_json("source-state.json");
    assert_eq!(state["logical_meetings"].as_object().unwrap().len(), 12);
    assert_eq!(state["captures"].as_array().unwrap().len(), 13);
    assert_eq!(state["people"].as_array().unwrap().len(), 8);
    assert_eq!(state["projects"].as_array().unwrap().len(), 3);
    assert_eq!(state["workspaces"].as_array().unwrap().len(), 2);
    assert!(
        state["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|project| project["confidential"] == true)
    );
    assert_eq!(walk_files(&fixture_root().join("chat/threads")).len(), 3);
    assert_eq!(walk_files(&fixture_root().join("chat/messages")).len(), 12);
}

#[test]
fn corpus_chat_envelopes_use_c1_wire_shapes() {
    let chat = chat_envelopes();
    assert_eq!(chat.messages.len(), 12);
    assert_eq!(chat.threads.len(), 3);
    for envelope in chat.messages.values() {
        assert_eq!(envelope.schema(), 1);
        assert_eq!(envelope.id.to_string().len(), 36);
        assert_eq!(envelope.workspace_id.to_string().len(), 36);
        assert!(matches!(&envelope.created_by, Actor::Device(_)));
        assert!(envelope.data.text.as_inline().is_some());
    }
    for envelope in chat.threads.values() {
        assert_eq!(envelope.schema(), 1);
        assert_eq!(envelope.id.to_string().len(), 36);
        assert_eq!(envelope.workspace_id.to_string().len(), 36);
        assert!(matches!(&envelope.created_by, Actor::Device(_)));
        assert!(!envelope.data.title.is_empty());
        assert!(matches!(envelope.data.title_source, TitleSource::User));
    }
}

#[test]
fn corpus_trap_inventory_is_present() {
    let state = read_json("source-state.json");
    let traps = &state["traps"];
    let transcript_only = traps["transcript_only_fact"].as_str().unwrap();
    let transcript = read_text("hex-input/1769002200000-109/transcript.ndjson");
    assert!(transcript.contains(transcript_only));
    for relative in ["kb/decisions.md", "kb/roster.md"] {
        assert!(!read_text(relative).contains(transcript_only));
    }
    for path in walk_files(&fixture_root().join("hex-input"))
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "notes.md"))
    {
        assert!(!fs::read_to_string(&path).unwrap().contains(transcript_only));
    }
    assert_eq!(traps["alias"], "Mira");
    assert_eq!(traps["misspelling"], "Pria Nair");
    assert_eq!(traps["ambiguous_attendee"], "Aarav");
    assert_eq!(traps["unreviewed_proposal"], "prop-pending-alias");
    assert_eq!(traps["superseded"], "mem-decision-elasticsearch");
    assert_eq!(traps["retired"], "mem-decision-shared-index");
    assert_eq!(traps["cold_item"], "chat-005");
    let cold = read_json("chat/messages/chat-005.json");
    assert_eq!(cold["created_at"], "2025-08-01T09:05:00Z");
    assert!(cold["data"]["citations"].as_array().unwrap().is_empty());
    assert_eq!(traps["missing_source_path"], "kb/missing.md");
    assert!(!fixture_root().join("kb/missing.md").exists());
    assert!(read_text("memory/records.json").contains("kb/missing.md"));
    assert_eq!(traps["confidential_project"], "project-umbra");
    assert_eq!(
        state["duplicate_captures"]["captures"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let rows = read_text("hex-input/1767952800000-104/transcript.ndjson")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert!(
        rows.iter()
            .any(|row| row["language"] == "hi" && row["start_ms"] == 12000)
    );
    assert!(
        rows.iter()
            .any(|row| row["language"] == "en" && row["start_ms"] == 12000)
    );

    let memory = memory();
    let conflict = traps["active_conflict_pair"].as_array().unwrap();
    for id in conflict {
        let record = memory
            .records
            .iter()
            .find(|record| record.id.as_str() == id.as_str().unwrap())
            .unwrap();
        assert_eq!(record.status, RecordStatus::Active);
    }
    assert!(
        memory
            .records
            .iter()
            .any(|record| record.status == RecordStatus::Forgotten && record.text.is_none())
    );
}

#[test]
fn corpus_kb_files_and_docx_container_are_valid() {
    let roster = read_text("kb/roster.md");
    for text in [
        "Aarav Menon",
        "Aarav Bhatt",
        "Meera Kulkarni",
        "Mira",
        "Priya Nair",
        "Pria Nair",
        "Dinesh Rao",
        "Sara Thomas",
        "Kabir Shah",
        "Elena D'Souza",
        "zenthar.invalid",
    ] {
        assert!(roster.contains(text));
    }
    assert!(read_text("kb/decisions.md").contains("SQLite FTS"));
    let glossary = read_json("kb/glossary.json");
    assert!(glossary["terms"]["FTS"].is_string());
    let expected = read_text("kb/brief.expected.txt");
    assert!(expected.contains("Umbra Compliance"));
    let docx = fs::read(fixture_root().join("kb/brief.docx")).unwrap();
    assert!(docx.starts_with(b"PK\x03\x04"));
    let entries = zip_central_entries(&docx);
    let content_types = zip_entry_text(&docx, &entries, "[Content_Types].xml");
    assert!(content_types.contains("wordprocessingml.document.main+xml"));
    let document = zip_entry_text(&docx, &entries, "word/document.xml");
    assert!(document.contains("Synthetic confidential brief for Umbra Compliance."));
}

#[test]
fn corpus_sidecars_resolve_and_keep_future_fields_separate() {
    let state = read_json("source-state.json");
    let links = read_json("links.json");
    let memory = memory();
    let memory_ids = memory
        .records
        .iter()
        .map(|record| record.id.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(memory_ids.len(), 20);
    let live_meetings = hex_ids().into_iter().collect::<BTreeSet<_>>();
    let hashes = state["confirmed_content_hashes"].as_object().unwrap();
    assert!(!hashes.is_empty());
    for (id, baselines) in hashes.iter() {
        assert!(memory_ids.contains(id.as_str()));
        let baselines = baselines.as_object().unwrap();
        assert!(!baselines.is_empty());
        for (source_ref, digest) in baselines.iter() {
            assert!(source_ref.starts_with("meeting:") || source_ref.starts_with("kb:"));
            let digest = digest.as_str().unwrap();
            assert_eq!(digest.len(), 64);
            assert!(digest.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }
    assert!(
        hashes
            .get("mem-decision-sqlite")
            .unwrap()
            .get("kb:kb/decisions.md@kb-rev-2026-02-01")
            .is_some()
    );
    assert!(!read_text("memory/records.json").contains("confirmed_content"));
    let workspace_ids = state["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|workspace| workspace["id"].as_str().unwrap().to_owned())
        .collect::<BTreeSet<_>>();
    for workspace in state["workspaces"].as_array().unwrap() {
        assert!(["personal", "team"].contains(&workspace["kind"].as_str().unwrap()));
    }
    let item_workspaces = &state["item_workspaces"];
    validate_workspace_map(
        &item_workspaces["meetings"],
        live_meetings,
        "meetings",
        &workspace_ids,
    );
    validate_workspace_map(
        &item_workspaces["memory"],
        memory_ids,
        "memory",
        &workspace_ids,
    );
    validate_workspace_map(
        &item_workspaces["proposals"],
        memory
            .proposals
            .iter()
            .map(|proposal| proposal.proposal.id.clone())
            .collect(),
        "proposals",
        &workspace_ids,
    );
    validate_workspace_map(
        &item_workspaces["projects"],
        state["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|project| project["id"].as_str().unwrap().to_owned())
            .collect(),
        "projects",
        &workspace_ids,
    );
    validate_workspace_map(
        &item_workspaces["kb"],
        walk_files(&fixture_root().join("kb"))
            .into_iter()
            .map(|path| {
                format!(
                    "kb/{}",
                    path.file_name().unwrap().to_string_lossy().into_owned()
                )
            })
            .collect(),
        "kb",
        &workspace_ids,
    );
    assert!(links["future_fields"]["search_schema"].is_string());
    assert!(links["future_fields"]["card_schema"].is_string());
}

fn link_workspace<'a>(assignments: &'a Value, id: &str) -> &'a str {
    assignments[id]
        .as_str()
        .unwrap_or_else(|| panic!("link endpoint {id} has no workspace assignment"))
}

fn sidecar_edges(group: &Value) -> BTreeMap<String, BTreeSet<String>> {
    group
        .as_object()
        .unwrap()
        .iter()
        .map(|(source, targets)| {
            (
                source.clone(),
                targets
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|target| target.as_str().unwrap().to_owned())
                    .collect(),
            )
        })
        .collect()
}

fn memory_meeting_capture(reference: &str) -> String {
    let inner = reference
        .strip_prefix("[[")
        .and_then(|inner| inner.strip_suffix("]]"))
        .unwrap_or_else(|| panic!("memory meeting reference {reference} is not bracketed"));
    inner
        .split('@')
        .next()
        .unwrap_or_else(|| panic!("memory meeting reference {reference} is empty"))
        .to_owned()
}

fn inverse_map(state: &Value, key: &str) -> BTreeMap<String, String> {
    state[key]
        .as_object()
        .unwrap()
        .iter()
        .map(|(logical, wire)| {
            (
                wire.as_str()
                    .unwrap_or_else(|| panic!("{key}.{logical} must be a wire id string"))
                    .to_owned(),
                logical.clone(),
            )
        })
        .collect()
}

fn workspace_for_wire<'a>(workspaces: &'a BTreeMap<String, String>, wire: &str) -> &'a str {
    workspaces
        .get(wire)
        .map(String::as_str)
        .unwrap_or_else(|| panic!("unknown workspace wire id {wire}"))
}

fn native_memory_edges(
    state: &Value,
    memory: &MemoryFile,
) -> (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<String, BTreeSet<String>>,
) {
    let assignments = &state["item_workspaces"];
    let live_meetings = hex_ids().into_iter().collect::<BTreeSet<_>>();
    let missing_kb = state["traps"]["missing_source_path"].as_str().unwrap();
    let mut meeting_edges = BTreeMap::<String, BTreeSet<String>>::new();
    let mut kb_edges = BTreeMap::<String, BTreeSet<String>>::new();
    for record in &memory.records {
        let memory_workspace = link_workspace(&assignments["memory"], &record.id);
        for source in &record.sources {
            match source {
                MemorySource::Meeting { reference } => {
                    let capture = memory_meeting_capture(reference);
                    assert!(
                        live_meetings.contains(&capture),
                        "memory {} cites missing meeting capture {capture}",
                        record.id
                    );
                    assert_eq!(
                        memory_workspace,
                        link_workspace(&assignments["meetings"], &capture),
                        "memory {} source {capture} crosses workspaces",
                        record.id
                    );
                    meeting_edges
                        .entry(capture)
                        .or_default()
                        .insert(record.id.clone());
                }
                MemorySource::Kb { path, .. } => {
                    if !fixture_root().join(path).is_file() {
                        assert_eq!(
                            path.as_str(),
                            missing_kb,
                            "memory {} cites unapproved missing KB source {path}",
                            record.id
                        );
                        continue;
                    }
                    assert_eq!(
                        memory_workspace,
                        link_workspace(&assignments["kb"], path),
                        "memory {} source {path} crosses workspaces",
                        record.id
                    );
                    kb_edges
                        .entry(path.clone())
                        .or_default()
                        .insert(record.id.clone());
                }
            }
        }
    }
    (meeting_edges, kb_edges)
}

fn native_chat_edges(state: &Value, chat: &ChatEnvelopes) -> BTreeMap<String, BTreeSet<String>> {
    let assignments = &state["item_workspaces"];
    let live_meetings = hex_ids().into_iter().collect::<BTreeSet<_>>();
    let workspaces = inverse_map(state, "workspace_ids");
    let meetings = inverse_map(state, "meeting_ids");
    let projects = inverse_map(state, "project_ids");
    let threads = chat
        .threads
        .values()
        .map(|thread| (thread.id.to_string(), thread))
        .collect::<BTreeMap<_, _>>();
    let mut meeting_edges = BTreeMap::<String, BTreeSet<String>>::new();

    for message in chat.messages.values() {
        let parent_key = message.data.thread_id.to_string();
        let parent = threads.get(&parent_key).unwrap_or_else(|| {
            panic!(
                "chat message {} has missing parent thread {parent_key}",
                message.id
            )
        });
        assert_eq!(
            message.workspace_id, parent.workspace_id,
            "chat message {} crosses parent thread {parent_key} workspace",
            message.id
        );
        let message_wire = message.workspace_id.to_string();
        let message_workspace = workspace_for_wire(&workspaces, &message_wire);
        for citation in &message.data.citations {
            let wire = citation.meeting_id.to_string();
            let capture = meetings.get(&wire).unwrap_or_else(|| {
                panic!("chat message {} cites unknown meeting {wire}", message.id)
            });
            assert!(
                live_meetings.contains(capture),
                "chat message {} cites deleted/missing capture {capture}",
                message.id
            );
            assert_eq!(
                message_workspace,
                link_workspace(&assignments["meetings"], capture),
                "chat message {} citation {capture} crosses workspaces",
                message.id
            );
        }
    }

    for thread in chat.threads.values() {
        let wire_workspace = thread.workspace_id.to_string();
        let thread_workspace = workspace_for_wire(&workspaces, &wire_workspace);
        match &thread.data.scope {
            ChatScope::Meeting(meeting) => {
                let wire = meeting.to_string();
                let capture = meetings.get(&wire).unwrap_or_else(|| {
                    panic!("chat thread {} scopes unknown meeting {wire}", thread.id)
                });
                assert!(
                    live_meetings.contains(capture),
                    "chat thread {} scopes deleted/missing capture {capture}",
                    thread.id
                );
                assert_eq!(
                    thread_workspace,
                    link_workspace(&assignments["meetings"], capture),
                    "chat thread {} meeting scope {capture} crosses workspaces",
                    thread.id
                );
                meeting_edges
                    .entry(thread.id.to_string())
                    .or_default()
                    .insert(wire);
            }
            ChatScope::Project(project) => {
                let wire = project.to_string();
                let logical = projects.get(&wire).unwrap_or_else(|| {
                    panic!("chat thread {} scopes unknown project {wire}", thread.id)
                });
                assert_eq!(
                    thread_workspace,
                    link_workspace(&assignments["projects"], logical),
                    "chat thread {} project scope {logical} crosses workspaces",
                    thread.id
                );
            }
            ChatScope::AllMeetings | ChatScope::None => {}
        }
    }
    meeting_edges
}

fn validate_native_relationships(state: &Value, links: &Value, chat: &ChatEnvelopes) {
    let memory = memory();
    let (meeting_edges, kb_edges) = native_memory_edges(state, &memory);
    assert_eq!(
        meeting_edges,
        sidecar_edges(&links["meeting_to_memory"]),
        "native memory meeting sources differ from meeting_to_memory sidecar"
    );
    assert_eq!(
        kb_edges,
        sidecar_edges(&links["kb_to_memory"]),
        "native memory KB sources differ from kb_to_memory sidecar"
    );
    assert_eq!(
        native_chat_edges(state, chat),
        sidecar_edges(&links["chat_to_meetings"]),
        "native chat meeting scopes differ from chat_to_meetings sidecar"
    );
}

#[test]
fn corpus_links_stay_inside_one_workspace() {
    let state = read_json("source-state.json");
    let links = read_json("links.json");
    let assignments = &state["item_workspaces"];
    let link_groups = ["kb_to_memory", "meeting_to_memory", "chat_to_meetings"];
    for key in links.as_object().unwrap().keys() {
        assert!(
            link_groups.contains(&key.as_str())
                || ["schema", "future_fields"].contains(&key.as_str()),
            "unvalidated link group {key}"
        );
    }
    for (group, kind) in [("kb_to_memory", "kb"), ("meeting_to_memory", "meetings")] {
        for (source, targets) in links[group].as_object().unwrap() {
            let source_workspace = link_workspace(&assignments[kind], source);
            for target in targets.as_array().unwrap() {
                let target = target.as_str().unwrap();
                assert_eq!(
                    source_workspace,
                    link_workspace(&assignments["memory"], target),
                    "{group} links {source} to {target} across workspaces"
                );
            }
        }
    }

    let chat = chat_envelopes();
    let threads = chat
        .threads
        .values()
        .map(|thread| (thread.id.to_string(), thread))
        .collect::<BTreeMap<_, _>>();
    let meeting_ids = state["meeting_ids"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, wire_id)| (wire_id.as_str().unwrap(), id.as_str()))
        .collect::<BTreeMap<_, _>>();
    for (source, targets) in links["chat_to_meetings"].as_object().unwrap() {
        let thread = threads
            .get(source)
            .unwrap_or_else(|| panic!("chat_to_meetings endpoint {source} is not a live thread"));
        let source_workspace = thread.workspace_id.to_string();
        for target in targets.as_array().unwrap() {
            let target = target.as_str().unwrap();
            let meeting = meeting_ids
                .get(target)
                .unwrap_or_else(|| panic!("chat_to_meetings endpoint {target} is not a meeting"));
            let workspace = link_workspace(&assignments["meetings"], meeting);
            assert_eq!(
                source_workspace.as_str(),
                link_workspace(&state["workspace_ids"], workspace),
                "chat_to_meetings links {source} to {target} across workspaces"
            );
        }
    }

    validate_native_relationships(&state, &links, &chat);
}
