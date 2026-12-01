use serde_json::Value;
use sidenote::core::memory::{Basis, MemoryFile, ProposalStatus, RecordStatus};
use sidenote::core::recording_source::{CompletedMeeting, Source, folders::Discovery};
use std::collections::BTreeSet;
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

fn zip_local_names(bytes: &[u8]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut at = 0usize;
    while bytes.len() >= at + 30 && bytes[at..at + 4] == [0x50, 0x4b, 0x03, 0x04] {
        let le16 = |offset: usize| u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        let le32 = |offset: usize| {
            u32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]) as usize
        };
        let compressed = le32(at + 18);
        let name_len = le16(at + 26);
        let extra_len = le16(at + 28);
        let name_start = at + 30;
        let name_end = name_start + name_len;
        assert!(bytes.len() >= name_end);
        names.insert(
            std::str::from_utf8(&bytes[name_start..name_end])
                .unwrap()
                .to_owned(),
        );
        at = name_end + extra_len + compressed;
    }
    names
}

#[test]
fn corpus_hex_inputs_validate_through_capture_and_discovery() {
    let root = fixture_root().join("hex-input");
    let ids = hex_ids();
    assert_eq!(ids.len(), 13);
    for id in &ids {
        let completed = CompletedMeeting::capture(&root, id).unwrap();
        assert_eq!(completed.id(), id);
        let manifest = read_json(&format!("hex-input/{id}/manifest.json"));
        assert_eq!(manifest["status"], "complete");
        assert!(manifest["title"].is_string());
        assert!(manifest["duration_ms"].is_number());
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
    for path in walk_files(&fixture_root().join("chat")) {
        let envelope: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for key in [
            "id",
            "workspace_id",
            "schema",
            "created_at",
            "created_by",
            "updated_at",
            "deleted",
            "data",
        ] {
            assert!(envelope.get(key).is_some(), "missing {key} in {path:?}");
        }
        assert_eq!(envelope["schema"], 1);
        assert!(envelope["id"].as_str().unwrap().len() == 36);
        assert!(envelope["workspace_id"].as_str().unwrap().len() == 36);
        assert_eq!(envelope["created_by"]["kind"], "device");
        let data = &envelope["data"];
        if data.get("thread_id").is_some() {
            assert!(
                ["user", "assistant", "external_summary", "note"]
                    .contains(&data["role"].as_str().unwrap())
            );
            assert_eq!(data["text"]["kind"], "inline");
            assert!(data["text"]["value"].is_string());
            assert!(data["citations"].is_array());
        } else {
            assert_eq!(data["title_source"], "user");
            assert!(
                ["meeting", "all_meetings", "project", "none"]
                    .contains(&data["scope"]["kind"].as_str().unwrap())
            );
        }
    }
}

#[test]
fn corpus_trap_inventory_is_present() {
    let state = read_json("source-state.json");
    let traps = &state["traps"];
    let transcript_only = traps["transcript_only_fact"].as_str().unwrap();
    let transcript = read_text("hex-input/1769002200000-109/transcript.ndjson");
    assert!(transcript.contains(transcript_only));
    for relative in [
        "kb/decisions.md",
        "kb/roster.md",
        "hex-input/1769002200000-109/notes.md",
    ] {
        assert!(!read_text(relative).contains(transcript_only));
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
    assert!(
        cold["data"]["citations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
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
            .find(|record| &record.id == id.as_str().unwrap())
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
        "Mira",
        "Pria Nair",
        "example.invalid",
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
    let names = zip_local_names(&docx);
    assert!(names.contains("[Content_Types].xml"));
    assert!(names.contains("word/document.xml"));
}

#[test]
fn corpus_sidecars_resolve_and_keep_future_fields_separate() {
    let state = read_json("source-state.json");
    let links = read_json("links.json");
    let memory = memory();
    let memory_ids = memory
        .records
        .iter()
        .map(|record| record.id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(memory_ids.len(), 20);
    for (path, ids) in links["kb_to_memory"].as_object().unwrap() {
        if path != "kb/missing.md" {
            assert!(fixture_root().join(path).exists());
        }
        for id in ids.as_array().unwrap() {
            assert!(memory_ids.contains(id.as_str().unwrap()));
        }
    }
    for ids in links["meeting_to_memory"].as_object().unwrap().values() {
        for id in ids.as_array().unwrap() {
            assert!(memory_ids.contains(id.as_str().unwrap()));
        }
    }
    let hashes = state["confirmed_content_hashes"].as_object().unwrap();
    assert!(!hashes.is_empty());
    for (id, baselines) in hashes.iter() {
        assert!(memory_ids.contains(id.as_str()));
        let baselines = baselines.as_object().unwrap();
        assert!(!baselines.is_empty());
        for (source_ref, digest) in baselines.iter() {
            assert!(
                source_ref.starts_with("meeting:") || source_ref.starts_with("kb:")
            );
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
    for workspace in state["workspaces"].as_array().unwrap() {
        assert!(["personal", "team"].contains(&workspace["kind"].as_str().unwrap()));
    }
    assert!(links["future_fields"]["search_schema"].is_string());
    assert!(links["future_fields"]["card_schema"].is_string());
}
