use serde_json::Value;
use sha2::{Digest, Sha256};
use sidenote::core::Manifest;
use sidenote::core::memory::{
    Basis, MemoryFile, MemorySource, ProposalStatus, RecordStatus, RecordType,
};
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
    pub messages: BTreeMap<PathBuf, Value>,
    pub threads: BTreeMap<PathBuf, Value>,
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
        let envelope = serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|e| panic!("decode chat envelope {}: {e}", path.display()));
        match directory.as_str() {
            "messages" => {
                messages.insert(path, envelope);
            }
            "threads" => {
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
    let designated = "hex-input/1769002200000-109/transcript.ndjson";
    for root in ["hex-input", "kb", "memory", "chat"] {
        for path in walk_files(&fixture_root().join(root)) {
            let relative = path
                .strip_prefix(fixture_root())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if relative == designated {
                continue;
            }
            let bytes = fs::read(&path).unwrap();
            let contents = String::from_utf8_lossy(&bytes);
            assert!(
                !contents.contains(transcript_only),
                "transcript-only fact leaks into retrievable {relative}"
            );
        }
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

    let bilingual = &traps["hindi_english_same_timestamp"];
    let rows = read_text(&format!(
        "hex-input/{}/transcript.ndjson",
        bilingual["capture"].as_str().unwrap()
    ))
    .lines()
    .map(|line| serde_json::from_str::<Value>(line).unwrap())
    .collect::<Vec<_>>();
    let start_ms = bilingual["start_ms"].as_u64().unwrap();
    assert!(
        rows.iter()
            .any(|row| row["language"] == "hi" && row["start_ms"] == start_ms)
    );
    assert!(
        rows.iter()
            .any(|row| row["language"] == "en" && row["start_ms"] == start_ms)
    );

    let memory = memory();
    let conflict = traps["active_conflict_pair"].as_array().unwrap();
    assert_eq!(
        conflict.len(),
        2,
        "active conflict pair must name exactly two records"
    );
    let pair = conflict
        .iter()
        .map(|id| {
            let id = id.as_str().unwrap();
            memory
                .records
                .iter()
                .find(|record| record.id.as_str() == id)
                .unwrap_or_else(|| panic!("conflict pair member {id} is not a memory record"))
        })
        .collect::<Vec<_>>();
    assert_ne!(pair[0].id, pair[1].id, "conflict pair members must differ");
    for record in &pair {
        assert_eq!(record.status, RecordStatus::Active);
        assert_eq!(record.record_type, RecordType::Commitment);
    }
    assert_eq!(
        pair[0].project, pair[1].project,
        "conflict pair must share one project"
    );
    assert_ne!(
        pair[0].updated_at, pair[1].updated_at,
        "conflict pair must carry different dates"
    );
    for record in &pair {
        assert!(
            record.supersedes.is_none(),
            "conflict pair member {} must not supersede another record",
            record.id
        );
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
    assert_eq!(
        entries.keys().map(String::as_str).collect::<Vec<_>>(),
        ["[Content_Types].xml", "_rels/.rels", "word/document.xml"],
        "docx container must hold exactly the canonical parts"
    );
    let canonical_content_types = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n",
        "  <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n",
        "  <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n",
        "</Types>\n",
    );
    assert_eq!(
        zip_entry_text(&docx, &entries, "[Content_Types].xml"),
        canonical_content_types
    );
    let canonical_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
        "  <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\n",
        "</Relationships>\n",
    );
    assert_eq!(
        zip_entry_text(&docx, &entries, "_rels/.rels"),
        canonical_rels
    );
    let canonical_document = format!(
        concat!(
            "<?xml version=\"1.0\"?>",
            "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
            "<w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>"
        ),
        xml_escape(expected.trim_end())
    );
    assert_eq!(
        zip_entry_text(&docx, &entries, "word/document.xml"),
        canonical_document,
        "word/document.xml must be the canonical part generated from brief.expected.txt"
    );
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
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
        let record = memory
            .records
            .iter()
            .find(|record| record.id == id.as_str())
            .unwrap();
        let baselines = baselines.as_object().unwrap();
        assert!(!baselines.is_empty());
        for (source_ref, digest) in baselines.iter() {
            assert!(source_ref.starts_with("meeting:") || source_ref.starts_with("kb:"));
            assert!(
                memory_cites_source(&record.sources, source_ref),
                "baseline {source_ref} for {id} is not a cited source of the record"
            );
            cited_source_text(source_ref);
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
    let completion = state["task_completion"].as_object().unwrap();
    let todos = summary_todos();
    assert_eq!(todos.len(), 8);
    let mut titles = BTreeMap::new();
    for (_, _, title) in &todos {
        assert!(
            titles.insert(title.clone(), ()).is_none(),
            "todo title {title} is ambiguous across summaries"
        );
    }
    assert_eq!(
        completion.len(),
        todos.len(),
        "task_completion must join every current todo exactly once"
    );
    for key in completion.keys() {
        assert!(
            titles.contains_key(key.as_str()),
            "task_completion key {key} does not join any current todo"
        );
    }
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

pub fn summary_todos() -> Vec<(String, usize, String)> {
    let mut todos = Vec::new();
    for path in walk_files(&fixture_root().join("hex-input"))
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name == "english-summary.json")
        })
    {
        let capture = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let summary: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for (index, todo) in summary["todo"].as_array().unwrap().iter().enumerate() {
            todos.push((
                capture.clone(),
                index + 1,
                todo["title"].as_str().unwrap().to_owned(),
            ));
        }
    }
    todos
}

pub fn cited_source_text(source_ref: &str) -> String {
    if let Some(rest) = source_ref.strip_prefix("meeting:") {
        let (capture, at) = match rest.split_once('@') {
            Some((capture, at)) => (capture, Some(at)),
            None => (rest, None),
        };
        let passages = read_text(&format!("hex-input/{capture}/transcript.ndjson"))
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                (
                    row["start_ms"].as_u64().unwrap(),
                    row["end_ms"].as_u64().unwrap(),
                    row["text"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        if let Some(at) = at {
            let mut parts = at.split(':').map(|part| part.parse::<u64>().unwrap());
            let (hours, minutes, seconds) = (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
            );
            let ms = (hours * 3600 + minutes * 60 + seconds) * 1000;
            return passages
                .iter()
                .find(|(start, end, _)| *start <= ms && ms < *end)
                .unwrap_or_else(|| panic!("no transcript passage at {at} in capture {capture}"))
                .2
                .clone();
        }
        return passages
            .iter()
            .map(|(_, _, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(rest) = source_ref.strip_prefix("kb:") {
        let path = rest.split('@').next().unwrap();
        return read_text(path).replace("\r\n", "\n").trim().to_owned();
    }
    panic!("unsupported baseline source {source_ref}");
}

pub fn cited_source_digest(source_ref: &str) -> String {
    hex::encode(Sha256::digest(cited_source_text(source_ref).as_bytes()))
}

fn memory_cites_source(record_sources: &[MemorySource], source_ref: &str) -> bool {
    record_sources.iter().any(|source| match source {
        MemorySource::Meeting { reference } => {
            let Some(inner) = reference
                .strip_prefix("[[")
                .and_then(|inner| inner.strip_suffix("]]"))
            else {
                return false;
            };
            source_ref.strip_prefix("meeting:") == Some(inner)
        }
        MemorySource::Kb { path, revision } => {
            let Some(rest) = source_ref.strip_prefix("kb:") else {
                return false;
            };
            match rest.split_once('@') {
                Some((key_path, key_revision)) => {
                    key_path == path && revision.as_deref() == Some(key_revision)
                }
                None => rest == path && revision.is_none(),
            }
        }
    })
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
    let mut inverted = BTreeMap::new();
    for (logical, wire) in state[key].as_object().unwrap() {
        let wire = wire
            .as_str()
            .unwrap_or_else(|| panic!("{key}.{logical} must be a wire id string"))
            .to_owned();
        assert!(
            inverted.insert(wire.clone(), logical.clone()).is_none(),
            "{key} wire id {wire} is shared by more than one logical id"
        );
    }
    inverted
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
        if let Some(target) = &record.supersedes {
            assert!(
                memory
                    .records
                    .iter()
                    .any(|candidate| &candidate.id == target),
                "memory {} supersedes missing record {target}",
                record.id
            );
            assert_eq!(
                memory_workspace,
                link_workspace(&assignments["memory"], target),
                "memory {} supersedes {target} across workspaces",
                record.id
            );
        }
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
        .map(|thread| (thread["id"].as_str().unwrap().to_owned(), thread))
        .collect::<BTreeMap<_, _>>();
    let mut meeting_edges = BTreeMap::<String, BTreeSet<String>>::new();

    for message in chat.messages.values() {
        let message_id = message["id"].as_str().unwrap();
        let parent_key = message["data"]["thread_id"].as_str().unwrap();
        let parent = threads.get(parent_key).unwrap_or_else(|| {
            panic!("chat message {message_id} has missing parent thread {parent_key}")
        });
        assert_eq!(
            message["workspace_id"].as_str().unwrap(),
            parent["workspace_id"].as_str().unwrap(),
            "chat message {message_id} crosses parent thread {parent_key} workspace"
        );
        let message_wire = message["workspace_id"].as_str().unwrap();
        let message_workspace = workspace_for_wire(&workspaces, message_wire);
        for citation in message["data"]["citations"].as_array().unwrap() {
            let wire = citation["meeting_id"].as_str().unwrap();
            let capture = meetings.get(wire).unwrap_or_else(|| {
                panic!("chat message {message_id} cites unknown meeting {wire}")
            });
            assert!(
                live_meetings.contains(capture),
                "chat message {message_id} cites deleted/missing capture {capture}"
            );
            assert_eq!(
                message_workspace,
                link_workspace(&assignments["meetings"], capture),
                "chat message {message_id} citation {capture} crosses workspaces"
            );
        }
    }

    for thread in chat.threads.values() {
        let thread_id = thread["id"].as_str().unwrap();
        let thread_workspace =
            workspace_for_wire(&workspaces, thread["workspace_id"].as_str().unwrap());
        let kind = thread["data"]["scope"]["kind"].as_str().unwrap();
        match kind {
            "meeting" => {
                let wire = thread["data"]["scope"]["id"].as_str().unwrap();
                let capture = meetings.get(wire).unwrap_or_else(|| {
                    panic!("chat thread {thread_id} scopes unknown meeting {wire}")
                });
                assert!(
                    live_meetings.contains(capture),
                    "chat thread {thread_id} scopes deleted/missing capture {capture}"
                );
                assert_eq!(
                    thread_workspace,
                    link_workspace(&assignments["meetings"], capture),
                    "chat thread {thread_id} meeting scope {capture} crosses workspaces"
                );
                meeting_edges
                    .entry(thread_id.to_owned())
                    .or_default()
                    .insert(wire.to_owned());
            }
            "project" => {
                let wire = thread["data"]["scope"]["id"].as_str().unwrap();
                let logical = projects.get(wire).unwrap_or_else(|| {
                    panic!("chat thread {thread_id} scopes unknown project {wire}")
                });
                assert_eq!(
                    thread_workspace,
                    link_workspace(&assignments["projects"], logical),
                    "chat thread {thread_id} project scope {logical} crosses workspaces"
                );
            }
            "all_meetings" | "none" => {}
            other => panic!("chat thread {thread_id} has unknown scope kind {other}"),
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
        .map(|thread| (thread["id"].as_str().unwrap().to_owned(), thread))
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
        let source_workspace = thread["workspace_id"].as_str().unwrap();
        for target in targets.as_array().unwrap() {
            let target = target.as_str().unwrap();
            let meeting = meeting_ids
                .get(target)
                .unwrap_or_else(|| panic!("chat_to_meetings endpoint {target} is not a meeting"));
            let workspace = link_workspace(&assignments["meetings"], meeting);
            assert_eq!(
                source_workspace,
                link_workspace(&state["workspace_ids"], workspace),
                "chat_to_meetings links {source} to {target} across workspaces"
            );
        }
    }

    validate_native_relationships(&state, &links, &chat);
}
