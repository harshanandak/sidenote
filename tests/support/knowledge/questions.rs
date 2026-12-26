use super::corpus::{
    chat_envelopes, cited_source_digest, fixture_root, hex_ids, read_json, read_text, summary_todos,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

fn questions() -> Value {
    read_json("questions.json")
}

fn cases() -> Vec<Value> {
    questions()["cases"].as_array().unwrap().clone()
}

fn registry() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut live = BTreeSet::new();
    let memory = read_json("memory/records.json");
    for record in memory["records"].as_array().unwrap() {
        live.insert(format!("memory:{}", record["id"].as_str().unwrap()));
    }
    for proposal in memory["proposals"].as_array().unwrap() {
        live.insert(format!("proposal:{}", proposal["id"].as_str().unwrap()));
    }
    for capture in hex_ids() {
        live.insert(format!("meeting:{capture}"));
        let summary = fixture_root()
            .join("hex-input")
            .join(&capture)
            .join("english-summary.json");
        if summary.exists() {
            let summary: Value =
                serde_json::from_str(&fs::read_to_string(summary).unwrap()).unwrap();
            for index in 1..=summary["todo"].as_array().unwrap().len() {
                live.insert(format!("task:{capture}:{index}"));
            }
        }
    }
    for file in [
        "kb/roster.md",
        "kb/decisions.md",
        "kb/glossary.json",
        "kb/brief.docx",
        "kb/brief.expected.txt",
    ] {
        live.insert(format!("kb:{file}"));
    }
    live.insert("kb:kb/missing.md".to_owned());
    for path in fs::read_dir(fixture_root().join("chat/messages")).unwrap() {
        let path = path.unwrap().path();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        live.insert(format!("chat:{stem}"));
    }
    let state = read_json("source-state.json");
    for project in state["projects"].as_array().unwrap() {
        live.insert(format!("project:{}", project["id"].as_str().unwrap()));
    }
    for person in state["people"].as_array().unwrap() {
        live.insert(format!("person:{}", person["canonical"].as_str().unwrap()));
    }
    let mut deleted = BTreeSet::new();
    for (kind, prefix) in [
        ("meetings", "meeting"),
        ("memory", "memory"),
        ("chats", "chat"),
    ] {
        for id in state["deleted_ids"][kind].as_array().unwrap() {
            deleted.insert(format!("{prefix}:{}", id.as_str().unwrap()));
        }
    }
    (live, deleted)
}

fn expected_overlap(case: &Value) -> bool {
    let expected = case["expected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["id"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    case["must_not"]
        .as_array()
        .unwrap()
        .iter()
        .any(|id| expected.contains(id.as_str().unwrap()))
}

fn references(case: &Value) -> Vec<(String, bool, &'static str)> {
    let mut out = Vec::new();
    for hit in case["expected"].as_array().unwrap() {
        out.push((hit["id"].as_str().unwrap().to_owned(), false, "item"));
        out.push((hit["cite"].as_str().unwrap().to_owned(), false, "citation"));
    }
    for id in case["must_not"].as_array().unwrap() {
        out.push((id.as_str().unwrap().to_owned(), true, "must_not"));
    }
    if let Some(entity) = case["entity"].as_str() {
        out.push((entity.to_owned(), false, "entity"));
    }
    for pair in case["ranking"].as_array().unwrap() {
        for id in pair.as_array().unwrap() {
            out.push((id.as_str().unwrap().to_owned(), false, "ranking"));
        }
    }
    if let Some(entities) = case.get("entities") {
        for entity in entities.as_array().unwrap() {
            out.push((entity.as_str().unwrap().to_owned(), false, "batch entity"));
        }
    }
    out
}

fn source_state() -> Value {
    read_json("source-state.json")
}

fn memory_json() -> Value {
    read_json("memory/records.json")
}

fn has_label(hit: &Value, label: &str) -> bool {
    hit["labels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value.as_str() == Some(label))
}

fn memory_freshness(memory_id: &str, state: &Value) -> Option<&'static str> {
    let hashes = state["confirmed_content_hashes"].as_object().unwrap();
    let Some(baselines) = hashes.get(memory_id) else {
        return Some("baseline_unknown");
    };
    let generated = read_json("memory/freshness-baselines.json");
    for (source_ref, digest) in baselines.as_object().unwrap() {
        let current = generated
            .get(source_ref)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| cited_source_digest(source_ref));
        if current != digest.as_str().unwrap() {
            return Some("stale");
        }
    }
    None
}

fn meeting_for_item(id: &str) -> Option<&str> {
    if let Some(meeting) = id.strip_prefix("meeting:") {
        return Some(meeting);
    }
    if let Some(rest) = id.strip_prefix("task:") {
        return rest.rsplit_once(':').map(|(meeting, _)| meeting);
    }
    id.strip_prefix("notes:")
}

fn item_workspace(id: &str, state: &Value) -> Option<String> {
    let assignments = &state["item_workspaces"];
    if let Some(meeting) = meeting_for_item(id) {
        return assignments["meetings"][meeting].as_str().map(str::to_owned);
    }
    for (prefix, kind) in [
        ("memory:", "memory"),
        ("proposal:", "proposals"),
        ("kb:", "kb"),
        ("project:", "projects"),
    ] {
        if let Some(key) = id.strip_prefix(prefix) {
            return assignments[kind][key].as_str().map(str::to_owned);
        }
    }
    if let Some(stem) = id.strip_prefix("chat:") {
        let message = read_json(&format!("chat/messages/{stem}.json"));
        let wire = message["workspace_id"].as_str().unwrap();
        return state["workspace_ids"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, wire_id)| wire_id.as_str() == Some(wire))
            .map(|(logical, _)| logical.to_owned());
    }
    None
}

fn workspace_label_ids(state: &Value, label: &str) -> BTreeSet<String> {
    if let Some(ids) = state["grants"].get(label) {
        return ids
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
    }
    assert!(label.starts_with("ws-"), "unknown workspace label {label}");
    BTreeSet::from([label.to_owned()])
}

fn allowed_workspaces(case: &Value, state: &Value) -> BTreeSet<String> {
    let mut allowed = workspace_label_ids(state, case["grant"]["workspace"].as_str().unwrap());
    if let Some(filters) = case["filters"]["workspaces"].as_array() {
        let mut filtered = BTreeSet::new();
        for label in filters {
            filtered.extend(workspace_label_ids(state, label.as_str().unwrap()));
        }
        allowed = allowed.intersection(&filtered).cloned().collect();
    }
    allowed
}

fn resolve_person(text: &str, state: &Value) -> Option<String> {
    let lower = text.to_lowercase();
    let people = state["people"].as_array().unwrap();
    let canonical = people
        .iter()
        .filter(|person| lower.contains(&person["canonical"].as_str().unwrap().to_lowercase()))
        .map(|person| person["canonical"].as_str().unwrap().to_owned())
        .collect::<BTreeSet<_>>();
    if canonical.len() == 1 {
        return canonical.into_iter().next();
    }
    if canonical.len() > 1 {
        return None;
    }
    let mut matches = BTreeSet::new();
    for person in people {
        let canonical_name = person["canonical"].as_str().unwrap();
        for key in ["aliases", "misspellings"] {
            for term in person[key].as_array().unwrap() {
                let term = term.as_str().unwrap();
                if !term.is_empty() && lower.contains(&term.to_lowercase()) {
                    matches.insert(canonical_name.to_owned());
                }
            }
        }
    }
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

fn meeting_attendees(meeting: &str, state: &Value) -> BTreeSet<String> {
    let mut attendees = BTreeSet::new();
    let folder = fixture_root().join("hex-input").join(meeting);
    let summary_path = folder.join("english-summary.json");
    if summary_path.exists() {
        let summary: Value =
            serde_json::from_str(&fs::read_to_string(summary_path).unwrap()).unwrap();
        for entry in summary["people"].as_array().unwrap() {
            if let Some(canonical) = resolve_person(entry.as_str().unwrap(), state) {
                attendees.insert(canonical);
            }
        }
    }
    for line in fs::read_to_string(folder.join("transcript.ndjson"))
        .unwrap()
        .lines()
    {
        let row: Value = serde_json::from_str(line).unwrap();
        if let Some(speaker) = row["speaker"].as_str()
            && let Some(canonical) = resolve_person(speaker, state)
        {
            attendees.insert(canonical);
        }
    }
    attendees
}

fn kb_text(path: &str) -> String {
    if path == "kb/brief.docx" {
        read_text("kb/brief.expected.txt")
    } else {
        read_text(path)
    }
}

fn people_entries_include(entries: Option<&Vec<Value>>, person: &str, state: &Value) -> bool {
    entries.is_some_and(|entries| {
        entries.iter().any(|value| {
            value
                .as_str()
                .and_then(|entry| resolve_person(entry, state))
                .as_deref()
                == Some(person)
        })
    })
}

fn hit_involves_person(id: &str, person: &str, state: &Value, memory: &Value) -> bool {
    if let Some(rest) = id.strip_prefix("task:") {
        let (meeting, index) = rest.rsplit_once(':').unwrap();
        let summary = read_json(&format!("hex-input/{meeting}/english-summary.json"));
        let todo = &summary["todo"].as_array().unwrap()[index.parse::<usize>().unwrap() - 1];
        return todo["owner"]
            .as_str()
            .and_then(|owner| resolve_person(owner, state))
            .as_deref()
            == Some(person);
    }
    for (prefix, kind) in [("memory:", "records"), ("proposal:", "proposals")] {
        if let Some(key) = id.strip_prefix(prefix) {
            let entry = memory[kind]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"].as_str() == Some(key))
                .unwrap_or_else(|| panic!("unknown {kind} entry {key}"));
            if people_entries_include(entry["people"].as_array(), person, state) {
                return true;
            }
            return entry["text"]
                .as_str()
                .and_then(|text| resolve_person(text, state))
                .as_deref()
                == Some(person);
        }
    }
    if let Some(meeting) = meeting_for_item(id) {
        return meeting_attendees(meeting, state).contains(person);
    }
    if let Some(stem) = id.strip_prefix("chat:") {
        let message = read_json(&format!("chat/messages/{stem}.json"));
        return resolve_person(message["data"]["text"]["value"].as_str().unwrap(), state)
            .as_deref()
            == Some(person);
    }
    if let Some(path) = id.strip_prefix("kb:") {
        return resolve_person(&kb_text(path), state).as_deref() == Some(person);
    }
    false
}

fn resolve_entity_person(entity: &str, state: &Value, memory: &Value) -> Option<String> {
    for (prefix, kind) in [("memory:", "records"), ("proposal:", "proposals")] {
        if let Some(key) = entity.strip_prefix(prefix) {
            let entry = memory[kind]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["id"].as_str() == Some(key))
                .unwrap_or_else(|| panic!("unknown {kind} entity {key}"));
            let resolved = entry["people"]
                .as_array()
                .map(|people| {
                    people
                        .iter()
                        .filter_map(|value| {
                            value
                                .as_str()
                                .and_then(|entry| resolve_person(entry, state))
                        })
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default();
            if resolved.len() == 1 {
                return resolved.into_iter().next();
            }
        }
    }
    None
}

fn required_person_meetings(person: &str, workspace: &str, state: &Value) -> Vec<String> {
    let mut logicals = Vec::new();
    for logical in state["logical_meetings"].as_object().unwrap().values() {
        let captures = logical["captures"].as_array().unwrap();
        let mut newest = 0_u64;
        let mut attended = false;
        for capture in captures {
            let capture = capture.as_str().unwrap();
            let timestamp = capture.split('-').next().unwrap().parse::<u64>().unwrap();
            newest = newest.max(timestamp);
            let capture_workspace = state["item_workspaces"]["meetings"][capture]
                .as_str()
                .unwrap_or_default();
            if capture_workspace == workspace && meeting_attendees(capture, state).contains(person)
            {
                attended = true;
            }
        }
        if attended {
            logicals.push((captures[0].as_str().unwrap().to_owned(), newest));
        }
    }
    logicals.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    logicals
        .into_iter()
        .take(5)
        .map(|(canonical, _)| canonical)
        .collect()
}

fn meeting_projects(state: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for logical in state["logical_meetings"].as_object().unwrap().values() {
        for capture in logical["captures"].as_array().unwrap() {
            out.insert(
                capture.as_str().unwrap().to_owned(),
                logical["project"].as_str().unwrap().to_owned(),
            );
        }
    }
    out
}

fn project_for_item(
    id: &str,
    state: &Value,
    memory: &Value,
    meeting_projects: &BTreeMap<String, String>,
) -> Option<String> {
    if let Some(meeting) = meeting_for_item(id) {
        return meeting_projects.get(meeting).cloned();
    }
    if let Some(memory_id) = id.strip_prefix("memory:") {
        let record = memory["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["id"].as_str() == Some(memory_id))
            .unwrap();
        return record["project"].as_str().map(str::to_owned);
    }
    if let Some(proposal_id) = id.strip_prefix("proposal:") {
        let proposal = memory["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|proposal| proposal["id"].as_str() == Some(proposal_id))
            .unwrap();
        return proposal["project"].as_str().map(str::to_owned);
    }
    if let Some(path) = id.strip_prefix("kb:") {
        let text = kb_text(path);
        return state["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|project| text.contains(project["name"].as_str().unwrap()))
            .map(|project| project["name"].as_str().unwrap().to_owned());
    }
    if let Some(stem) = id.strip_prefix("chat:") {
        let chat = chat_envelopes();
        let Some((_, message)) = chat
            .messages
            .iter()
            .find(|(path, _)| path.file_stem().unwrap().to_string_lossy() == stem)
        else {
            panic!("no chat message envelope for {stem}");
        };
        let thread_id = message["data"]["thread_id"].as_str().unwrap();
        let thread = chat
            .threads
            .values()
            .find(|thread| thread["id"].as_str() == Some(thread_id))
            .unwrap_or_else(|| panic!("chat message {stem} has no live parent thread"));
        let kind = thread["data"]["scope"]["kind"].as_str().unwrap();
        let wire = thread["data"]["scope"]["id"].as_str().unwrap_or_default();
        return match kind {
            "project" => {
                let logical = state["project_ids"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .find(|(_, uuid)| uuid.as_str() == Some(wire))
                    .map(|(id, _)| id.as_str());
                logical.and_then(|project_id| {
                    state["projects"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|entry| entry["id"].as_str() == Some(project_id))
                        .map(|entry| entry["name"].as_str().unwrap().to_owned())
                })
            }
            "meeting" => state["meeting_ids"]
                .as_object()
                .unwrap()
                .iter()
                .find(|(_, uuid)| uuid.as_str() == Some(wire))
                .map(|(capture, _)| capture.as_str())
                .and_then(|capture| meeting_projects.get(capture).cloned()),
            "all_meetings" | "none" => None,
            other => panic!("chat thread for {stem} has unknown scope kind {other}"),
        };
    }
    None
}

fn supporting_citations(id: &str, memory: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(rest) = id.strip_prefix("task:")
        && let Some((meeting, _)) = rest.rsplit_once(':')
    {
        out.insert(format!("meeting:{meeting}"));
    }
    if let Some(meeting) = id.strip_prefix("notes:") {
        out.insert(format!("meeting:{meeting}"));
    }
    for (prefix, kind) in [("memory:", "records"), ("proposal:", "proposals")] {
        if let Some(key) = id.strip_prefix(prefix) {
            let entries = memory[kind].as_array().unwrap();
            if let Some(entry) = entries
                .iter()
                .find(|entry| entry["id"].as_str() == Some(key))
                && let Some(sources) = entry.get("sources").and_then(Value::as_array)
            {
                for source in sources {
                    match source["type"].as_str() {
                        Some("meeting") => {
                            let reference = source["reference"].as_str().unwrap();
                            let inner = reference
                                .strip_prefix("[[")
                                .and_then(|inner| inner.strip_suffix("]]"))
                                .unwrap_or(reference);
                            let capture = inner.split('@').next().unwrap();
                            out.insert(format!("meeting:{capture}"));
                        }
                        Some("kb") => {
                            out.insert(format!("kb:{}", source["path"].as_str().unwrap()));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

fn contains_word_bounded(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + needle.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
    })
}

fn input_names_project(text: &str, project: &Value) -> bool {
    let text = text.to_lowercase();
    let name = project["name"].as_str().unwrap().to_lowercase();
    let first = name.split_whitespace().next().unwrap();
    contains_word_bounded(&text, &name) || contains_word_bounded(&text, first)
}

fn case_inputs(case: &Value) -> Vec<String> {
    if let Some(queries) = case.get("queries") {
        return queries
            .as_array()
            .unwrap()
            .iter()
            .map(|query| query.as_str().unwrap().to_owned())
            .collect();
    }
    if let Some(entities) = case.get("entities") {
        return entities
            .as_array()
            .unwrap()
            .iter()
            .map(|entity| entity.as_str().unwrap().to_owned())
            .collect();
    }
    if case["operation"] == "card" {
        return vec![case["entity"].as_str().unwrap_or_default().to_owned()];
    }
    vec![case["query"].as_str().unwrap_or_default().to_owned()]
}

fn basis_rank(basis: &str) -> u8 {
    match basis {
        "owner_confirmed" => 3,
        "source_supported" => 2,
        "inferred" => 1,
        "unknown" => 0,
        other => panic!("unknown memory basis {other}"),
    }
}

fn memory_basis<'a>(memory_id: &str, memory: &'a Value) -> &'a str {
    memory["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["id"].as_str() == Some(memory_id))
        .unwrap_or_else(|| panic!("ranking references unknown memory {memory_id}"))["basis"]
        .as_str()
        .unwrap()
}

#[test]
fn questions_cases_are_versioned_counted_and_shaped() {
    let memory = memory_json();
    let document = questions();
    assert_eq!(document["schema"], 1);
    assert_eq!(document["k"], 5);
    let cases = cases();
    assert_eq!(cases.len(), 39);
    assert_eq!(
        cases
            .iter()
            .filter(|case| case["id"].as_str().unwrap().starts_with('q'))
            .count(),
        36
    );
    assert_eq!(
        cases
            .iter()
            .filter(|case| case["id"].as_str().unwrap().starts_with('b'))
            .count(),
        3
    );
    let ids = cases
        .iter()
        .map(|case| case["id"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(ids.len(), 39);
    for case in &cases {
        assert_eq!(case["version"], 1);
        assert!(case["category"].as_str().unwrap().chars().count() > 0);
        assert!(case["filters"].is_object());
        assert!(case["grant"].is_object());
        assert!(case["provenance"].is_object());
        assert!(case["context"].is_object());
        assert!(case["coverage"].is_object());
        assert!(case["truncation"].is_object());
        assert!(case["expected"].as_array().unwrap().len() <= 5);
        assert!(!expected_overlap(case));
        let expected_len = case["expected"].as_array().unwrap().len();
        let coverage_expected = case["coverage"]["expected"].as_u64().unwrap() as usize;
        assert_eq!(
            coverage_expected, expected_len,
            "coverage.expected does not match the expected hit count in {}",
            case["id"]
        );
        let minimum = case["coverage"]["minimum"].as_u64().unwrap() as usize;
        assert!(
            minimum <= coverage_expected,
            "coverage.minimum exceeds coverage.expected in {}",
            case["id"]
        );
        if expected_len == 0 {
            assert!(
                [
                    "q005-forgotten-memory",
                    "q006-deleted-meeting",
                    "q017-confidential-denied"
                ]
                .contains(&case["id"].as_str().unwrap()),
                "empty expected list outside the deliberate empty cases in {}",
                case["id"]
            );
        }
        for key in [
            "stale",
            "conflict",
            "unreviewed",
            "suggested",
            "mentioned",
            "baseline_unknown",
            "cut",
        ] {
            assert!(case["flags"].get(key).is_some());
        }
        for label in [
            "stale",
            "conflict",
            "unreviewed",
            "suggested",
            "mentioned",
            "baseline_unknown",
        ] {
            let any_labelled = case["expected"].as_array().unwrap().iter().any(|hit| {
                hit["labels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| value.as_str() == Some(label))
            });
            assert_eq!(
                case["flags"][label].as_bool().unwrap(),
                any_labelled,
                "top-level {label} flag does not match item labels in {}",
                case["id"]
            );
        }
        assert_eq!(
            case["flags"]["cut"].as_bool().unwrap(),
            case["truncation"]["cut"].as_bool().unwrap(),
            "top-level cut flag does not match truncation in {}",
            case["id"]
        );
        if case["id"].as_str().unwrap().starts_with('q') {
            assert!(["search", "card"].contains(&case["operation"].as_str().unwrap()));
            assert!(case.get("steps").is_none());
            if case["operation"] == "search" {
                assert!(
                    case["query"]
                        .as_str()
                        .is_some_and(|query| !query.is_empty())
                );
            } else {
                assert!(
                    case["entity"]
                        .as_str()
                        .is_some_and(|entity| !entity.is_empty())
                );
            }
        }
        for pair in case["ranking"].as_array().unwrap() {
            let pair = pair.as_array().unwrap();
            assert_eq!(pair.len(), 2);
            let bases = pair
                .iter()
                .filter_map(|hit| {
                    hit.as_str()
                        .unwrap()
                        .strip_prefix("memory:")
                        .map(|memory_id| memory_basis(memory_id, &memory))
                })
                .collect::<Vec<_>>();
            if bases.len() == 2 {
                assert!(
                    basis_rank(bases[0]) >= basis_rank(bases[1]),
                    "ranking pair {:?} in {} orders a weaker basis before a stronger one",
                    pair,
                    case["id"]
                );
            }
        }
    }
}

#[test]
fn questions_references_resolve_and_deleted_ids_are_only_forbidden() {
    let (live, deleted) = registry();
    for case in cases() {
        for (reference, forbidden, use_kind) in references(&case) {
            if deleted.contains(&reference) {
                assert!(
                    forbidden,
                    "deleted {use_kind} reference {reference} used as expected in {}",
                    case["id"]
                );
                continue;
            }
            if live.contains(&reference) {
                continue;
            }
            panic!(
                "unresolved {use_kind} reference {reference} in {}",
                case["id"]
            );
        }
    }

    let memory = memory_json();
    for case in cases() {
        let forbidden = case["must_not"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect::<BTreeSet<_>>();
        for hit in case["expected"].as_array().unwrap() {
            let id = hit["id"].as_str().unwrap();
            let cite = hit["cite"].as_str().unwrap();
            assert!(
                cite == id || supporting_citations(id, &memory).contains(cite),
                "citation {cite} in {} is neither hit {id} nor one of its supporting sources",
                case["id"]
            );
            assert!(
                !forbidden.contains(cite),
                "citation {cite} in {} is forbidden by must_not",
                case["id"]
            );
        }
    }
}

fn validate_unreviewed_labels(cases: &[Value], memory: &Value) -> Result<(), String> {
    for case in cases {
        let case_id = case["id"].as_str().unwrap_or_default();
        let expected = case["expected"].as_array().unwrap();
        let any_unreviewed = expected.iter().any(|hit| has_label(hit, "unreviewed"));
        if case["flags"]["unreviewed"].as_bool() != Some(any_unreviewed) {
            return Err(format!(
                "top-level unreviewed flag does not match item labels in {case_id}"
            ));
        }
        for hit in expected {
            let id = hit["id"].as_str().unwrap();
            if let Some(proposal_id) = id.strip_prefix("proposal:") {
                let status = memory["proposals"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|proposal| proposal["id"].as_str() == Some(proposal_id))
                    .ok_or_else(|| format!("unknown proposal {proposal_id}"))?["status"]
                    .as_str()
                    .unwrap();
                if has_label(hit, "unreviewed") != (status == "pending") {
                    return Err(format!(
                        "unreviewed label on {id} in {case_id} does not match proposal status {status}"
                    ));
                }
            }
            if let Some(memory_id) = id.strip_prefix("memory:") {
                let status = memory["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|record| record["id"].as_str() == Some(memory_id))
                    .ok_or_else(|| format!("unknown memory {memory_id}"))?["status"]
                    .as_str()
                    .unwrap();
                if has_label(hit, "unreviewed") != (status == "proposed") {
                    return Err(format!(
                        "unreviewed label on {id} in {case_id} does not match memory status {status}"
                    ));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn questions_global_labels_are_consistent_for_each_item() {
    let mut seen = BTreeMap::new();
    let all_cases = cases();
    for case in &all_cases {
        for hit in case["expected"].as_array().unwrap() {
            let id = hit["id"].as_str().unwrap();
            for label in ["stale", "conflict", "unreviewed", "baseline_unknown"] {
                let present = hit["labels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| value.as_str() == Some(label));
                let key = (id.to_owned(), label.to_owned());
                if let Some((expected, first_case)) = seen.get(&key) {
                    assert_eq!(
                        *expected, present,
                        "label {label} for {id} differs between {first_case} and {}",
                        case["id"]
                    );
                } else {
                    seen.insert(key, (present, case["id"].as_str().unwrap().to_owned()));
                }
            }
        }
    }

    let memory = memory_json();
    validate_unreviewed_labels(&all_cases, &memory).unwrap();
    let state = source_state();
    let conflict = state["traps"]["active_conflict_pair"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| format!("memory:{}", id.as_str().unwrap()))
        .collect::<BTreeSet<_>>();
    for case in all_cases {
        for hit in case["expected"].as_array().unwrap() {
            let id = hit["id"].as_str().unwrap();
            if conflict.contains(id) {
                assert!(
                    has_label(hit, "conflict"),
                    "conflict pair member {id} in {} must carry the conflict label",
                    case["id"]
                );
            }
        }
    }
}

#[test]
fn questions_proposed_memory_requires_unreviewed_label_and_flag() {
    let memory = memory_json();
    let mut tampered = cases();
    for case in &mut tampered {
        if matches!(
            case["id"].as_str(),
            Some("q014-unknown-baseline" | "q016-missing-source")
        ) {
            case["flags"]["unreviewed"] = serde_json::json!(false);
            for hit in case["expected"].as_array_mut().unwrap() {
                hit["labels"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|label| label.as_str() != Some("unreviewed"));
            }
        }
    }
    assert!(validate_unreviewed_labels(&tampered, &memory).is_err());
}

fn build_case_envelope(case: &Value) -> Value {
    let operation = case["operation"].as_str().unwrap_or_default();
    let hits = case["expected"].as_array().unwrap();
    let mut envelope = serde_json::json!({
        "answer_version": case["version"].clone(),
        "items": hits,
        "cut": case["truncation"]["cut"].clone(),
        "coverage": {
            "expected": case["coverage"]["expected"].clone(),
            "returned": hits.len(),
            "missing": []
        },
        "omissions": case["coverage"]["omissions"].clone()
    });
    if let Some(inputs) = case.get("queries").or_else(|| case.get("entities")) {
        let key = if operation == "search" {
            "queries"
        } else {
            "entities"
        };
        let mut map = serde_json::Map::new();
        for index in 0..inputs.as_array().unwrap().len() {
            let item_ids = hits
                .iter()
                .filter(|hit| {
                    hit["subquery_indexes"].as_array().is_some_and(|indexes| {
                        indexes.iter().any(|i| i.as_u64() == Some(index as u64))
                    })
                })
                .map(|hit| hit["id"].clone())
                .collect::<Vec<_>>();
            map.insert(
                index.to_string(),
                serde_json::json!({ "item_ids": item_ids }),
            );
        }
        envelope[key] = Value::Object(map);
    }
    envelope
}

fn validate_case_envelopes(
    cases: &[Value],
    search_schema: &Value,
    card_schema: &Value,
) -> Result<(), String> {
    let search_validator = jsonschema::validator_for(search_schema).unwrap();
    let card_validator = jsonschema::validator_for(card_schema).unwrap();
    for case in cases {
        let operation = case["operation"].as_str().unwrap_or_default();
        let validator = match operation {
            "search" => &search_validator,
            "card" => &card_validator,
            other => {
                return Err(format!("unknown operation {other} in {}", case["id"]));
            }
        };
        let envelope = build_case_envelope(case);
        if !validator.is_valid(&envelope) {
            return Err(format!(
                "{} answer envelope fails the {operation} answer schema",
                case["id"]
            ));
        }
    }
    Ok(())
}

#[test]
fn questions_expected_items_match_their_operation_answer_schema() {
    let search_schema = read_json("schema/search.answer.schema.json");
    let card_schema = read_json("schema/card.answer.schema.json");
    let memory_records = read_json("memory/records.json");
    for schema in [&search_schema, &card_schema] {
        for key in ["cut", "coverage", "omissions"] {
            assert!(
                schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|required| required.as_str() == Some(key))
            );
        }
    }
    assert!(search_schema["properties"].get("queries").is_some());
    assert!(card_schema["properties"].get("entities").is_some());

    for (schema, batch_key) in [(&search_schema, "queries"), (&card_schema, "entities")] {
        let validator = jsonschema::validator_for(schema).unwrap();
        let item = |indexes: Option<Value>| {
            let mut item = serde_json::json!({
                "id": "memory:x",
                "cite": "memory:x",
                "passage": "p",
                "kind": "memory",
                "origin": "record",
                "basis": "unknown",
                "status": "active",
                "labels": []
            });
            if let Some(indexes) = indexes {
                item["subquery_indexes"] = indexes;
            }
            item
        };
        let answer = |item: Value| {
            serde_json::json!({
                "answer_version": 1,
                "items": [item],
                "cut": false,
                "coverage": {"expected": 1, "returned": 1, "missing": []},
                "omissions": [],
                batch_key: {"0": {"item_ids": ["memory:x"]}}
            })
        };
        assert!(
            validator.is_valid(&answer(item(Some(serde_json::json!([0]))))),
            "{batch_key} schema rejects a valid batch-shaped answer"
        );
        assert!(
            !validator.is_valid(&answer(item(None))),
            "{batch_key} schema accepts a batch-shaped answer with absent subquery_indexes"
        );
        assert!(
            !validator.is_valid(&answer(item(Some(serde_json::json!([]))))),
            "{batch_key} schema accepts a batch-shaped answer with empty subquery_indexes"
        );
        let mut empty_cite = answer(item(Some(serde_json::json!([0]))));
        empty_cite["items"][0]["cite"] = serde_json::json!("");
        assert!(
            !validator.is_valid(&empty_cite),
            "{batch_key} schema accepts an empty cite"
        );
    }

    let all_cases = cases();
    validate_case_envelopes(&all_cases, &search_schema, &card_schema).unwrap();
    for case in all_cases {
        let operation = case["operation"].as_str().unwrap();
        let schema = match operation {
            "search" => &search_schema,
            "card" => &card_schema,
            other => panic!("unknown operation {other} in {}", case["id"]),
        };
        let item_schema = &schema["properties"]["items"]["items"];
        let properties = item_schema["properties"].as_object().unwrap();
        let required = item_schema["required"].as_array().unwrap();
        for hit in case["expected"].as_array().unwrap() {
            let id = hit["id"].as_str().unwrap();
            let expected_kind = if id.starts_with("task:") {
                Some("task")
            } else if id.starts_with("memory:") || id.starts_with("proposal:") {
                Some("memory")
            } else if id.starts_with("meeting:") {
                Some("meeting")
            } else if id.starts_with("notes:") {
                Some("notes")
            } else if id.starts_with("kb:") {
                Some("kb")
            } else if id.starts_with("chat:") {
                Some("chat")
            } else {
                None
            };
            if let Some(expected_kind) = expected_kind {
                assert_eq!(
                    hit["kind"].as_str().unwrap(),
                    expected_kind,
                    "kind mismatch for {id} in {}",
                    case["id"]
                );
            }
            if id.starts_with("task:") || id.starts_with("proposal:") {
                assert_eq!(
                    hit["origin"].as_str().unwrap(),
                    "generated",
                    "generated fixture item {id} has wrong origin in {}",
                    case["id"]
                );
            }
            if id.starts_with("memory:") {
                let expected_origin = if hit["status"] == "proposed" {
                    "generated"
                } else {
                    "record"
                };
                assert_eq!(
                    hit["origin"].as_str().unwrap(),
                    expected_origin,
                    "memory origin mismatch for {id} in {}",
                    case["id"]
                );
            }
            if let Some(stem) = id.strip_prefix("chat:") {
                let message = read_json(&format!("chat/messages/{stem}.json"));
                let role = message["data"]["role"].as_str().unwrap();
                let expected_origin = match role {
                    "assistant" => "generated",
                    "external_summary" => "external",
                    _ => "record",
                };
                assert_eq!(
                    hit["origin"].as_str().unwrap(),
                    expected_origin,
                    "chat origin mismatch for {id} in {}",
                    case["id"]
                );
            }
            if let Some(memory_id) = hit["id"].as_str().unwrap().strip_prefix("memory:") {
                let record = memory_records["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|record| record["id"].as_str() == Some(memory_id))
                    .unwrap_or_else(|| panic!("unresolved memory record {memory_id}"));
                assert_eq!(
                    hit["basis"].as_str().unwrap(),
                    record["basis"].as_str().unwrap(),
                    "memory basis mismatch for {} in {}",
                    hit["id"],
                    case["id"]
                );
                assert_eq!(
                    hit["status"].as_str().unwrap(),
                    record["status"].as_str().unwrap(),
                    "memory status mismatch for {} in {}",
                    hit["id"],
                    case["id"]
                );
            }
            for required_key in required {
                let required_key = required_key.as_str().unwrap();
                assert!(
                    hit.get(required_key).is_some(),
                    "missing required {operation} field {required_key} in {}",
                    case["id"]
                );
            }
            for (key, value) in hit.as_object().unwrap() {
                let definition = properties.get(key).unwrap_or_else(|| {
                    panic!(
                        "field {key} in {} is not in the {operation} answer schema",
                        case["id"]
                    )
                });
                match definition["type"].as_str() {
                    Some("string") => assert!(value.is_string(), "{key} must be a string"),
                    Some("array") => assert!(value.is_array(), "{key} must be an array"),
                    Some("integer") => assert!(value.is_u64(), "{key} must be an integer"),
                    Some("object") => assert!(value.is_object(), "{key} must be an object"),
                    Some("boolean") => assert!(value.is_boolean(), "{key} must be a boolean"),
                    other => panic!("unsupported schema type {other:?} for {key}"),
                }
                if let Some(enum_values) = definition.get("enum") {
                    assert!(
                        enum_values.as_array().unwrap().contains(value),
                        "{key} value {value} is outside the {operation} schema enum in {}",
                        case["id"]
                    );
                }
                if key == "labels" {
                    let mut unique = BTreeSet::new();
                    for label in value.as_array().unwrap() {
                        assert!(
                            definition["items"]["enum"]
                                .as_array()
                                .unwrap()
                                .contains(label),
                            "label {label} is outside the {operation} schema enum in {}",
                            case["id"]
                        );
                        assert!(unique.insert(label.as_str().unwrap()));
                    }
                }
                if key == "subquery_indexes" {
                    let mut unique = BTreeSet::new();
                    for index in value.as_array().unwrap() {
                        assert!(index.as_u64().is_some_and(|index| index <= 7));
                        assert!(unique.insert(index.as_u64().unwrap()));
                    }
                }
            }
        }
    }
}

#[test]
fn questions_freshness_labels_match_confirmation_baselines() {
    let state = source_state();
    let hashes = state["confirmed_content_hashes"].as_object().unwrap();
    let mut unchanged_kb_memory = false;
    for case in cases() {
        for hit in case["expected"].as_array().unwrap() {
            let id = hit["id"].as_str().unwrap();
            if let Some(memory_id) = id.strip_prefix("memory:") {
                let expected = memory_freshness(memory_id, &state);
                assert_eq!(
                    has_label(hit, "stale"),
                    expected == Some("stale"),
                    "stale label mismatch for {memory_id} in {}",
                    case["id"]
                );
                assert_eq!(
                    has_label(hit, "baseline_unknown"),
                    expected == Some("baseline_unknown"),
                    "baseline_unknown label mismatch for {memory_id} in {}",
                    case["id"]
                );
                if let Some(baselines) = hashes.get(memory_id) {
                    for (source_ref, digest) in baselines.as_object().unwrap() {
                        if source_ref.starts_with("kb:")
                            && cited_source_digest(source_ref) == digest.as_str().unwrap()
                        {
                            unchanged_kb_memory = true;
                        }
                    }
                }
            } else {
                assert!(
                    !has_label(hit, "stale") && !has_label(hit, "baseline_unknown"),
                    "raw hit {id} in {} carries a freshness label unsupported for its kind",
                    case["id"]
                );
            }
        }
    }
    assert!(
        unchanged_kb_memory,
        "no expected memory has an unchanged KB baseline"
    );
}

#[test]
fn questions_person_queries_stay_with_the_named_person() {
    let state = source_state();
    let memory = memory_json();
    let mut canonical_of = BTreeMap::new();
    for logical in state["logical_meetings"].as_object().unwrap().values() {
        let captures = logical["captures"].as_array().unwrap();
        for capture in captures {
            canonical_of.insert(
                capture.as_str().unwrap().to_owned(),
                captures[0].as_str().unwrap().to_owned(),
            );
        }
    }
    for case in cases() {
        let inputs = if let Some(queries) = case.get("queries") {
            queries
                .as_array()
                .unwrap()
                .iter()
                .map(|query| query.as_str().unwrap())
                .collect::<Vec<_>>()
        } else if let Some(query) = case["query"].as_str() {
            vec![query]
        } else {
            Vec::new()
        };
        let resolved = inputs
            .iter()
            .map(|query| resolve_person(query, &state))
            .collect::<Vec<_>>();
        for hit in case["expected"].as_array().unwrap() {
            let indexes = hit
                .get("subquery_indexes")
                .and_then(Value::as_array)
                .map(|indexes| {
                    indexes
                        .iter()
                        .map(|index| index.as_u64().unwrap() as usize)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| vec![0]);
            for index in indexes {
                if let Some(person) = resolved.get(index).and_then(Option::as_ref) {
                    assert!(
                        hit_involves_person(hit["id"].as_str().unwrap(), person, &state, &memory),
                        "{} in {} does not belong to or attend with {person}",
                        hit["id"],
                        case["id"]
                    );
                }
            }
        }

        if case["operation"].as_str().unwrap() == "card"
            && let Some(entity) = case["entity"].as_str()
            && let Some(person) = resolve_entity_person(entity, &state, &memory)
        {
            for hit in case["expected"].as_array().unwrap() {
                let id = hit["id"].as_str().unwrap();
                assert!(
                    hit_involves_person(id, &person, &state, &memory),
                    "{id} in {} is not evidence for card person {person}",
                    case["id"]
                );
                if let Some(capture) = meeting_for_item(id)
                    && let Some(canonical) = canonical_of.get(capture)
                {
                    assert_eq!(
                        capture, canonical,
                        "{id} in {} is a duplicate capture; the card must use canonical {canonical}",
                        case["id"]
                    );
                }
            }
            let workspace = item_workspace(entity, &state)
                .unwrap_or_else(|| panic!("no explicit workspace for card entity {entity}"));
            let hit_ids = case["expected"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hit| hit["id"].as_str().unwrap())
                .collect::<BTreeSet<_>>();
            for canonical in required_person_meetings(&person, &workspace, &state) {
                let required = format!("meeting:{canonical}");
                assert!(
                    hit_ids.contains(required.as_str()),
                    "person card {} omits recent {workspace} meeting {required} for {person}",
                    case["id"]
                );
            }
        }
        if case["operation"].as_str().unwrap() == "card"
            && let Some(entities) = case.get("entities").and_then(Value::as_array)
        {
            let resolved_entities = entities
                .iter()
                .map(|entity| resolve_entity_person(entity.as_str().unwrap(), &state, &memory))
                .collect::<Vec<_>>();
            for hit in case["expected"].as_array().unwrap() {
                let indexes = hit
                    .get("subquery_indexes")
                    .and_then(Value::as_array)
                    .map(|indexes| {
                        indexes
                            .iter()
                            .map(|index| index.as_u64().unwrap() as usize)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| vec![0]);
                for index in indexes {
                    if let Some(person) = resolved_entities.get(index).and_then(Option::as_ref) {
                        assert!(
                            hit_involves_person(
                                hit["id"].as_str().unwrap(),
                                person,
                                &state,
                                &memory
                            ),
                            "{} in {} is not evidence for card person {person}",
                            hit["id"],
                            case["id"]
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn questions_expected_items_stay_inside_granted_workspaces() {
    let state = source_state();
    let mut filter_binds = false;
    let mut grant_binds = false;
    for case in cases() {
        let grant = workspace_label_ids(&state, case["grant"]["workspace"].as_str().unwrap());
        let filter = case["filters"]["workspaces"]
            .as_array()
            .map(|labels| {
                let mut set = BTreeSet::new();
                for label in labels {
                    set.extend(workspace_label_ids(&state, label.as_str().unwrap()));
                }
                set
            })
            .unwrap_or_else(|| grant.clone());
        if filter != grant && filter.is_subset(&grant) {
            filter_binds = true;
        }
        if filter != grant && grant.is_subset(&filter) {
            grant_binds = true;
        }
        let allowed = allowed_workspaces(&case, &state);
        for hit in case["expected"].as_array().unwrap() {
            for key in ["id", "cite"] {
                let target = hit[key].as_str().unwrap();
                let workspace = item_workspace(target, &state)
                    .unwrap_or_else(|| panic!("no explicit workspace for {target}"));
                assert!(
                    allowed.contains(&workspace),
                    "{key} {target} in {} is in {workspace}, outside granted/filtered workspaces {allowed:?}",
                    case["id"]
                );
            }
        }
    }
    assert!(
        filter_binds,
        "no case where the workspace filter is narrower than the grant"
    );
    assert!(
        grant_binds,
        "no case where the workspace grant is narrower than the filter"
    );
}

#[test]
fn questions_card_expansion_stays_in_the_selected_entity_workspace() {
    let state = source_state();
    for case in cases() {
        if case["operation"].as_str().unwrap() != "card" {
            continue;
        }
        let mut entities = Vec::new();
        if let Some(entity) = case["entity"].as_str() {
            entities.push(entity.to_owned());
        }
        for entity in case["entities"].as_array().into_iter().flatten() {
            entities.push(entity.as_str().unwrap().to_owned());
        }
        for entity in entities {
            let entity_workspace = item_workspace(&entity, &state)
                .unwrap_or_else(|| panic!("no explicit workspace for card entity {entity}"));
            for hit in case["expected"].as_array().unwrap() {
                let id = hit["id"].as_str().unwrap();
                let workspace = item_workspace(id, &state)
                    .unwrap_or_else(|| panic!("no explicit workspace for {id}"));
                assert_eq!(
                    workspace, entity_workspace,
                    "card hit {id} in {} is in {workspace}, outside selected entity {entity} workspace {entity_workspace}",
                    case["id"]
                );
            }
        }
    }
}

fn validate_confidential_project_access(
    cases: &[Value],
    state: &Value,
    memory: &Value,
) -> Result<(), String> {
    let meeting_projects = meeting_projects(state);
    for case in cases {
        let inputs = case_inputs(case);
        for project in state["projects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|project| project["confidential"] == true)
        {
            let filter_authorizes = case["filters"]["projects"]
                .as_array()
                .is_some_and(|projects| projects.contains(&project["id"]));
            for hit in case["expected"].as_array().unwrap() {
                let indexes = hit["subquery_indexes"]
                    .as_array()
                    .map(|indexes| {
                        indexes
                            .iter()
                            .map(|index| index.as_u64().unwrap() as usize)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| vec![0]);
                let input_authorizes = !indexes.is_empty()
                    && indexes.iter().all(|index| {
                        inputs
                            .get(*index)
                            .is_some_and(|input| input_names_project(input, project))
                    });
                if filter_authorizes || input_authorizes {
                    continue;
                }
                for key in ["id", "cite"] {
                    let target = hit[key].as_str().unwrap();
                    if project_for_item(target, state, memory, &meeting_projects).as_deref()
                        == Some(project["name"].as_str().unwrap())
                    {
                        return Err(format!(
                            "unnamed query {} returns confidential project {key} {target}",
                            case["id"]
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn questions_unnamed_searches_exclude_confidential_projects() {
    let state = source_state();
    let memory = memory_json();
    validate_confidential_project_access(&cases(), &state, &memory).unwrap();
}

#[test]
fn questions_confidential_access_requires_every_attributed_index() {
    let state = source_state();
    let memory = memory_json();
    let case = serde_json::json!({
        "id": "neg-confidential-partial-auth",
        "operation": "search",
        "queries": ["Umbra audit evidence", "general audit evidence"],
        "filters": {},
        "expected": [{
            "id": "memory:mem-commitment-audit",
            "cite": "memory:mem-commitment-audit",
            "subquery_indexes": [0, 1]
        }]
    });
    assert!(validate_confidential_project_access(&[case], &state, &memory).is_err());
}

#[test]
fn questions_envelope_validator_checks_declared_omissions() {
    let search_schema = read_json("schema/search.answer.schema.json");
    let card_schema = read_json("schema/card.answer.schema.json");
    let mut bad_case = cases()
        .into_iter()
        .find(|case| case["id"] == "q032-broad-launch-truncated")
        .unwrap();
    bad_case["coverage"]["omissions"] = serde_json::json!([42]);
    assert!(validate_case_envelopes(&[bad_case], &search_schema, &card_schema).is_err());
}

#[test]
fn questions_project_restrictions_intersect_filter_and_grant() {
    let state = source_state();
    let memory = memory_json();
    let meeting_projects = meeting_projects(&state);
    for case in cases() {
        let project_set = |value: &Value| {
            value.as_array().map(|projects| {
                projects
                    .iter()
                    .map(|project| project.as_str().unwrap().to_owned())
                    .collect::<BTreeSet<_>>()
            })
        };
        let filter = project_set(&case["filters"]["projects"]);
        let grant = project_set(&case["grant"]["projects"]);
        if filter.is_none() && grant.is_none() {
            continue;
        }
        let restriction = match (filter, grant) {
            (Some(filter), Some(grant)) => filter.intersection(&grant).cloned().collect(),
            (Some(filter), None) => filter,
            (None, Some(grant)) => grant,
            (None, None) => unreachable!(),
        };
        for hit in case["expected"].as_array().unwrap() {
            for key in ["id", "cite"] {
                let target = hit[key].as_str().unwrap();
                let project = project_for_item(target, &state, &memory, &meeting_projects);
                let project_id = project.as_deref().and_then(|name| {
                    state["projects"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|entry| entry["name"].as_str() == Some(name))
                        .map(|entry| entry["id"].as_str().unwrap())
                });
                assert!(
                    project_id.is_some_and(|id| restriction.contains(id)),
                    "project-restricted case {} returns {key} {target} in project {project:?}, outside restriction {restriction:?}",
                    case["id"]
                );
            }
        }
    }
}

fn hit_fact_text(id: &str, memory: &Value) -> String {
    if let Some(key) = id.strip_prefix("memory:")
        && let Some(record) = memory["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["id"].as_str() == Some(key))
    {
        return format!(
            "{} {}",
            record["text"].as_str().unwrap_or_default(),
            record["type"].as_str().unwrap_or_default()
        );
    }
    if let Some(key) = id.strip_prefix("proposal:")
        && let Some(proposal) = memory["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|proposal| proposal["id"].as_str() == Some(key))
    {
        return format!(
            "{} {}",
            proposal["text"].as_str().unwrap_or_default(),
            proposal["record_type"].as_str().unwrap_or_default()
        );
    }
    if let Some(path) = id.strip_prefix("kb:") {
        return kb_text(path);
    }
    if let Some(stem) = id.strip_prefix("chat:") {
        let message = read_json(&format!("chat/messages/{stem}.json"));
        return message["data"]["text"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
    }
    if let Some(capture) = id.strip_prefix("meeting:") {
        return read_text(&format!("hex-input/{capture}/transcript.ndjson"))
            .lines()
            .filter_map(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|row| row["text"].as_str().map(str::to_owned))
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(rest) = id.strip_prefix("task:")
        && let Some((capture, index)) = rest.rsplit_once(':')
    {
        let summary = read_json(&format!("hex-input/{capture}/english-summary.json"));
        let todo = &summary["todo"].as_array().unwrap()[index.parse::<usize>().unwrap() - 1];
        return format!(
            "{} {}",
            todo["title"].as_str().unwrap_or_default(),
            todo["description"].as_str().unwrap_or_default()
        );
    }
    String::new()
}

fn query_fact_terms(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| {
            !token.is_empty()
                && ![
                    "memory",
                    "kb",
                    "chat",
                    "meeting",
                    "task",
                    "evidence",
                    "citation",
                    "citations",
                ]
                .contains(token)
        })
        .map(str::to_owned)
        .collect()
}

fn hit_supports_fact_query(id: &str, query: &str, memory: &Value) -> bool {
    let text = hit_fact_text(id, memory).to_lowercase();
    let terms = query_fact_terms(query);
    !terms.is_empty() && terms.iter().all(|term| contains_word_bounded(&text, term))
}

fn validate_batch_case(case: &Value, state: &Value, memory: &Value) -> Result<(), String> {
    let mut canonical_of = BTreeMap::new();
    for logical in state["logical_meetings"].as_object().unwrap().values() {
        let captures = logical["captures"].as_array().unwrap();
        for capture in captures {
            canonical_of.insert(
                capture.as_str().unwrap().to_owned(),
                captures[0].as_str().unwrap().to_owned(),
            );
        }
    }
    if case.get("steps").is_some() {
        return Err(format!("batch {} must not define steps", case["id"]));
    }
    let queries = case.get("queries").and_then(Value::as_array);
    let entities = case.get("entities").and_then(Value::as_array);
    if queries.is_some() == entities.is_some() {
        return Err(format!(
            "batch {} must define exactly one of queries or entities",
            case["id"]
        ));
    }
    let subquery_count = if case["operation"] == "search" {
        let queries = queries.unwrap();
        if !(1..=8).contains(&queries.len()) {
            return Err(format!(
                "batch {} query count {} out of range",
                case["id"],
                queries.len()
            ));
        }
        if !queries
            .iter()
            .all(|query| query.as_str().is_some_and(|query| !query.is_empty()))
        {
            return Err(format!("batch {} has an empty query", case["id"]));
        }
        queries.len()
    } else if case["operation"] == "card" {
        let entities = entities.unwrap();
        if !(1..=8).contains(&entities.len()) {
            return Err(format!(
                "batch {} entity count {} out of range",
                case["id"],
                entities.len()
            ));
        }
        entities.len()
    } else {
        return Err(format!("batch {} has unknown operation", case["id"]));
    };
    for hit in case["expected"].as_array().unwrap() {
        let Some(indexes) = hit["subquery_indexes"].as_array() else {
            return Err(format!(
                "batch hit {} in {} omits subquery_indexes",
                hit["id"], case["id"]
            ));
        };
        if indexes.is_empty() {
            return Err(format!(
                "batch hit {} in {} has empty subquery_indexes",
                hit["id"], case["id"]
            ));
        }
        for index in indexes {
            let index = index.as_u64().unwrap() as usize;
            if index >= subquery_count {
                return Err(format!(
                    "subquery index {index} in {} is outside this batch's {subquery_count} inputs",
                    case["id"]
                ));
            }
        }
    }

    let mut canonical_rows = BTreeSet::new();
    for hit in case["expected"].as_array().unwrap() {
        let id = hit["id"].as_str().unwrap();
        let canonical = meeting_for_item(id).map_or_else(
            || id.to_owned(),
            |capture| {
                let canonical = canonical_of.get(capture).map_or(capture, String::as_str);
                id.replacen(capture, canonical, 1)
            },
        );
        if !canonical_rows.insert(canonical.clone()) {
            return Err(format!(
                "batch {} splits canonical item {canonical} into duplicate rows",
                case["id"]
            ));
        }
    }

    let inputs = case_inputs(case);
    let input_kinds = inputs
        .iter()
        .map(|input| {
            let lower = input.to_lowercase();
            ["memory", "kb", "chat", "meeting", "task"]
                .into_iter()
                .filter(|kind| contains_word_bounded(&lower, kind))
                .collect::<BTreeSet<_>>()
        })
        .collect::<Vec<_>>();
    let input_people = inputs
        .iter()
        .map(|input| resolve_person(input, state))
        .collect::<Vec<_>>();
    let mut covered = vec![false; inputs.len()];
    for hit in case["expected"].as_array().unwrap() {
        let id = hit["id"].as_str().unwrap().to_owned();
        let hit_kind = hit["kind"].as_str().unwrap();
        let committed = hit["subquery_indexes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|index| index.as_u64().unwrap() as usize)
            .collect::<BTreeSet<_>>();
        for index in &committed {
            covered[*index] = true;
        }
        let cited_sources = supporting_citations(&id, memory);
        let mut derived = input_kinds
            .iter()
            .enumerate()
            .filter(|(index, kinds)| {
                if input_people[*index].is_some() || kinds.is_empty() {
                    return false;
                }
                let direct_match = kinds.contains(hit_kind)
                    && hit_supports_fact_query(&id, &inputs[*index], memory);
                let source_match = hit_kind == "memory"
                    && cited_sources.iter().any(|source_id| {
                        let source_kind = source_id.split(':').next().unwrap_or_default();
                        kinds.contains(source_kind)
                            && hit_supports_fact_query(source_id, &inputs[*index], memory)
                    });
                direct_match || source_match
            })
            .map(|(index, _)| index)
            .collect::<BTreeSet<_>>();
        if derived.is_empty() && matches!(hit_kind, "meeting" | "kb") {
            let supporting_records = memory["records"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|record| {
                    let record_id = format!("memory:{}", record["id"].as_str().unwrap());
                    supporting_citations(&record_id, memory).contains(&id)
                })
                .collect::<Vec<_>>();
            if !supporting_records.is_empty() {
                derived = input_kinds
                    .iter()
                    .enumerate()
                    .filter(|(index, kinds)| {
                        input_people[*index].is_none()
                            && kinds.contains("memory")
                            && supporting_records.iter().any(|record| {
                                let record_id =
                                    format!("memory:{}", record["id"].as_str().unwrap());
                                hit_supports_fact_query(&record_id, &inputs[*index], memory)
                            })
                    })
                    .map(|(index, _)| index)
                    .collect();
            }
        }
        for (index, person) in input_people.iter().enumerate() {
            if let Some(person) = person
                && hit_involves_person(&id, person, state, memory)
            {
                derived.insert(index);
            }
        }
        if let Some(entities) = case.get("entities") {
            derived = entities
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .filter(|(_, entity)| entity.as_str() == Some(id.as_str()))
                .map(|(index, _)| index)
                .collect();
        }
        if derived != committed {
            return Err(format!(
                "batch {} hit {id} carries index sets {committed:?} the entity/source evidence does not derive ({derived:?})",
                case["id"]
            ));
        }
    }
    for (index, input) in inputs.iter().enumerate() {
        if !covered[index] {
            return Err(format!(
                "batch {} input {index} loses all membership: {input}",
                case["id"]
            ));
        }
    }
    Ok(())
}

#[test]
fn questions_batch_cases_are_single_parallel_calls() {
    let state = source_state();
    let memory = memory_json();
    let batches = cases()
        .into_iter()
        .filter(|case| case["id"].as_str().unwrap().starts_with('b'))
        .collect::<Vec<_>>();
    assert_eq!(batches.len(), 3);
    for case in batches {
        validate_batch_case(&case, &state, &memory).unwrap();
    }
}

#[test]
fn questions_batch_rejects_unrelated_kb_source() {
    let state = source_state();
    let memory = memory_json();
    let mut b002 = cases()
        .into_iter()
        .find(|case| case["id"] == "b002-decision-evidence")
        .unwrap();
    for hit in b002["expected"].as_array_mut().unwrap() {
        if hit["id"] == "kb:kb/decisions.md" {
            hit["id"] = serde_json::json!("kb:kb/roster.md");
            hit["cite"] = serde_json::json!("kb:kb/roster.md");
            hit["passage"] = serde_json::json!("Synthetic expectation for kb:kb/roster.md");
        }
    }
    assert!(validate_batch_case(&b002, &state, &memory).is_err());
}

#[test]
fn questions_readme_coverage_matrix_lists_every_trap_and_category() {
    let readme = read_text("README.md");
    let categories = cases()
        .iter()
        .map(|case| case["category"].as_str().unwrap().to_owned())
        .collect::<BTreeSet<_>>();
    for category in categories {
        assert!(
            readme.contains(category.as_str()),
            "README omits category {category}"
        );
    }
    for trap in [
        "transcript_only_fact",
        "alias",
        "misspelling",
        "ambiguous_attendee",
        "forgotten_id",
        "deleted_id",
        "unreviewed_proposal",
        "superseded",
        "retired",
        "active_conflict_pair",
        "source_changed",
        "source_unchanged",
        "source_unknown_baseline",
        "cold_item",
        "missing_source_path",
        "confidential_project",
        "duplicate_capture",
        "hindi_english_same_timestamp",
        "generated_text_distractors",
        "personal_workspace",
        "team_workspace",
    ] {
        assert!(readme.contains(trap), "README omits trap {trap}");
    }
    assert!(readme.contains("k = 5"));
    assert!(readme.contains("36 versioned"));
    assert!(readme.contains("3 batch"));
}

#[test]
fn questions_cold_items_require_include_cold() {
    let state = source_state();
    let cold_item = state["traps"]["cold_item"].as_str().unwrap();
    let chat = chat_envelopes();
    let message = chat
        .messages
        .iter()
        .find(|(path, _)| path.file_stem().unwrap().to_string_lossy() == cold_item)
        .unwrap_or_else(|| panic!("no chat message envelope for {cold_item}"))
        .1;
    let clock =
        chrono::DateTime::parse_from_rfc3339(state["fixed_clock"].as_str().unwrap()).unwrap();
    let created =
        chrono::DateTime::parse_from_rfc3339(message["created_at"].as_str().unwrap()).unwrap();
    assert!(
        clock - created > chrono::Duration::days(180),
        "cold item {cold_item} is not older than 180 days at the fixed clock"
    );
    assert!(
        message["data"]["citations"].as_array().unwrap().is_empty(),
        "cold item {cold_item} must be unlinked"
    );
    let links = read_json("links.json").to_string();
    assert!(
        !links.contains(cold_item),
        "cold item {cold_item} must not appear in any link sidecar edge"
    );
    let thread_id = message["data"]["thread_id"].as_str().unwrap();
    let thread = chat
        .threads
        .values()
        .find(|thread| thread["id"].as_str() == Some(thread_id))
        .unwrap();
    assert!(
        !thread["data"]["pinned"].as_bool().unwrap(),
        "cold item {cold_item} must sit in an unpinned thread"
    );
    let cold_hit = format!("chat:{cold_item}");
    for case in cases() {
        let expects_cold = case["expected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["id"].as_str() == Some(cold_hit.as_str()));
        if expects_cold {
            assert_eq!(
                case["filters"]["include_cold"].as_bool(),
                Some(true),
                "{} expects cold {cold_item} without include_cold",
                case["id"]
            );
        }
    }
}

fn validate_task_completeness(
    cases: &[Value],
    todos: &[(String, usize, String)],
    completion: &serde_json::Map<String, Value>,
    state: &Value,
    memory: &Value,
) -> Result<(), String> {
    let meeting_projects = meeting_projects(state);
    let confidential_projects = state["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|project| project["confidential"] == true)
        .collect::<Vec<_>>();
    for case in cases {
        if case["category"].as_str() != Some("tasks")
            || case["operation"].as_str() != Some("search")
        {
            continue;
        }
        let query = case["query"].as_str().unwrap_or_default();
        let want_completed = if query.contains("completed") && !query.contains("open") {
            true
        } else if query.contains("open") && !query.contains("completed") {
            false
        } else {
            continue;
        };
        let allowed = allowed_workspaces(case, state);
        let mut derived_expected = BTreeSet::new();
        let mut derived_excluded = BTreeSet::new();
        for (capture, index, title) in todos {
            let task_id = format!("task:{capture}:{index}");
            let tick = completion
                .get(title)
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("todo {title} has no completion tick"))?;
            let state_matches = if want_completed { tick } else { !tick };
            let in_workspace = item_workspace(&task_id, state)
                .is_some_and(|workspace| allowed.contains(&workspace));
            let project_name = project_for_item(&task_id, state, memory, &meeting_projects);
            let authorized = confidential_projects.iter().all(|project| {
                if project_name.as_deref() != project["name"].as_str() {
                    return true;
                }
                let filter_authorizes = case["filters"]["projects"]
                    .as_array()
                    .is_some_and(|projects| projects.contains(&project["id"]));
                filter_authorizes || input_names_project(query, project)
            });
            if state_matches && in_workspace && authorized {
                derived_expected.insert(task_id);
            } else if !state_matches || !authorized {
                derived_excluded.insert(task_id);
            }
        }
        let expected_ids = case["expected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["id"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>();
        if expected_ids != derived_expected {
            return Err(format!(
                "task case {} expected {expected_ids:?}, derived {derived_expected:?}",
                case["id"]
            ));
        }
        if case["coverage"]["expected"].as_u64() != Some(derived_expected.len() as u64) {
            return Err(format!(
                "task case {} coverage.expected does not match derived count {}",
                case["id"],
                derived_expected.len()
            ));
        }
        if case["coverage"]["minimum"].as_u64() != Some(derived_expected.len() as u64) {
            return Err(format!(
                "task case {} coverage.minimum does not match derived count {}",
                case["id"],
                derived_expected.len()
            ));
        }
        let must_not_tasks = case["must_not"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| id.starts_with("task:"))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        if must_not_tasks
            .iter()
            .any(|id| derived_expected.contains(id))
        {
            return Err(format!(
                "task case {} must_not forbids a derived expected task",
                case["id"]
            ));
        }
        if !must_not_tasks.is_subset(&derived_excluded) {
            return Err(format!(
                "task case {} must_not contains tasks outside excluded set {derived_excluded:?}",
                case["id"]
            ));
        }
        if !want_completed && must_not_tasks != derived_excluded {
            return Err(format!(
                "task case {} must_not {must_not_tasks:?} does not match excluded tasks {derived_excluded:?}",
                case["id"]
            ));
        }
    }
    Ok(())
}

#[test]
fn questions_task_completion_ticks_match_expected_tasks() {
    let state = source_state();
    let memory = memory_json();
    let completion = state["task_completion"].as_object().unwrap();
    let todos = summary_todos();
    let tick_of = |capture: &str, index: usize| {
        let (_, _, title) = todos
            .iter()
            .find(|(todo_capture, todo_index, _)| todo_capture == capture && *todo_index == index)
            .unwrap_or_else(|| panic!("no todo at {capture} index {index}"));
        completion
            .get(title)
            .unwrap_or_else(|| panic!("todo {title} has no completion tick"))
            .as_bool()
            .unwrap()
    };
    let all_cases = cases();
    for case in &all_cases {
        for hit in case["expected"].as_array().unwrap() {
            let id = hit["id"].as_str().unwrap();
            let Some(rest) = id.strip_prefix("task:") else {
                continue;
            };
            let (capture, index) = rest.rsplit_once(':').unwrap();
            let index = index.parse::<usize>().unwrap();
            let tick = tick_of(capture, index);
            assert!(
                task_tick_matches(case, hit, tick),
                "task hit {id} in {} has completion tick {tick} against its query",
                case["id"]
            );
        }
    }
    validate_task_completeness(&all_cases, &todos, completion, &state, &memory).unwrap();
}

#[test]
fn questions_open_tasks_rejects_extra_open_task() {
    let state = source_state();
    let memory = memory_json();
    let mut completion = state["task_completion"].as_object().unwrap().clone();
    let mut todos = summary_todos();
    todos.push((
        "1767605400000-101".to_owned(),
        3,
        "Extra open task".to_owned(),
    ));
    completion.insert("Extra open task".to_owned(), serde_json::json!(false));
    let q025 = cases()
        .into_iter()
        .find(|case| case["id"] == "q025-open-tasks")
        .unwrap();
    assert!(validate_task_completeness(&[q025], &todos, &completion, &state, &memory).is_err());
}

fn task_tick_matches(case: &Value, hit: &Value, tick: bool) -> bool {
    let matches = |query: &str| {
        if query.contains("completed") {
            tick
        } else if query.contains("open") {
            !tick
        } else {
            true
        }
    };
    let Some(queries) = case.get("queries") else {
        return matches(case["query"].as_str().unwrap_or_default());
    };
    let indexes = hit["subquery_indexes"].as_array().unwrap();
    !indexes.is_empty()
        && indexes.iter().all(|index| {
            let index = usize::try_from(index.as_u64().unwrap()).unwrap();
            matches(queries[index].as_str().unwrap())
        })
}

#[test]
fn questions_batch_task_ticks_follow_only_matched_queries() {
    let case = serde_json::json!({"queries": ["open tasks", "completed tasks", "tasks"]});
    let accepts = |indexes: &[usize], tick| {
        task_tick_matches(
            &case,
            &serde_json::json!({"subquery_indexes": indexes}),
            tick,
        )
    };
    assert!(accepts(&[0], false));
    assert!(!accepts(&[0], true));
    assert!(accepts(&[2, 1], true));
    assert!(!accepts(&[2, 1], false));
    for tick in [true, false] {
        assert!(accepts(&[2], tick));
        assert!(!accepts(&[0, 1], tick));
    }
}
