use super::corpus::{fixture_root, hex_ids, read_json, read_text};
use serde_json::Value;
use std::collections::BTreeSet;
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

fn references(case: &Value) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for hit in case["expected"].as_array().unwrap() {
        out.push((hit["id"].as_str().unwrap().to_owned(), false));
    }
    for id in case["must_not"].as_array().unwrap() {
        out.push((id.as_str().unwrap().to_owned(), true));
    }
    if let Some(entity) = case["entity"].as_str() {
        out.push((entity.to_owned(), false));
    }
    for pair in case["ranking"].as_array().unwrap() {
        for id in pair.as_array().unwrap() {
            out.push((id.as_str().unwrap().to_owned(), false));
        }
    }
    if let Some(entities) = case.get("entities") {
        for entity in entities.as_array().unwrap() {
            out.push((entity.as_str().unwrap().to_owned(), false));
        }
    }
    out
}

#[test]
fn questions_cases_are_versioned_counted_and_shaped() {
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
        for key in [
            "stale",
            "conflict",
            "unreviewed",
            "suggested",
            "mentioned",
            "cut",
        ] {
            assert!(case["flags"].get(key).is_some());
        }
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
            assert_eq!(pair.as_array().unwrap().len(), 2);
        }
    }
}

#[test]
fn questions_references_resolve_and_deleted_ids_are_only_forbidden() {
    let (live, deleted) = registry();
    for case in cases() {
        for (reference, forbidden) in references(&case) {
            if live.contains(&reference) {
                continue;
            }
            if deleted.contains(&reference) {
                assert!(
                    forbidden,
                    "deleted reference {reference} used as expected in {}",
                    case["id"]
                );
                continue;
            }
            panic!("unresolved reference {reference} in {}", case["id"]);
        }
    }
}

#[test]
fn questions_expected_items_use_only_schema_answer_fields() {
    let mut allowed = BTreeSet::new();
    for schema in [
        "schema/search.answer.schema.json",
        "schema/card.answer.schema.json",
    ] {
        let schema = read_json(schema);
        for key in schema["properties"]["items"]["items"]["properties"]
            .as_object()
            .unwrap()
            .keys()
        {
            allowed.insert(key.clone());
        }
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
    assert!(allowed.contains("subquery_indexes"));
    for case in cases() {
        for hit in case["expected"].as_array().unwrap() {
            for key in hit.as_object().unwrap().keys() {
                assert!(
                    allowed.contains(key),
                    "field {key} in {} is not in either answer schema",
                    case["id"]
                );
            }
            for label in hit["labels"].as_array().unwrap() {
                assert!(
                    [
                        "stale",
                        "conflict",
                        "unreviewed",
                        "suggested",
                        "mentioned",
                        "cut"
                    ]
                    .contains(&label.as_str().unwrap())
                );
            }
        }
    }
    assert!(
        read_json("schema/search.answer.schema.json")["properties"]
            .get("queries")
            .is_some()
    );
    assert!(
        read_json("schema/card.answer.schema.json")["properties"]
            .get("entities")
            .is_some()
    );
}

#[test]
fn questions_batch_cases_are_single_parallel_calls() {
    let batches = cases()
        .into_iter()
        .filter(|case| case["id"].as_str().unwrap().starts_with('b'))
        .collect::<Vec<_>>();
    assert_eq!(batches.len(), 3);
    for case in batches {
        assert!(case.get("steps").is_none());
        let queries = case.get("queries").and_then(Value::as_array);
        let entities = case.get("entities").and_then(Value::as_array);
        assert_ne!(queries.is_some(), entities.is_some());
        if case["operation"] == "search" {
            let queries = queries.unwrap();
            assert!((1..=8).contains(&queries.len()));
            assert!(
                queries
                    .iter()
                    .all(|query| query.as_str().is_some_and(|query| !query.is_empty()))
            );
        } else {
            assert_eq!(case["operation"], "card");
            let entities = entities.unwrap();
            assert!((1..=8).contains(&entities.len()));
        }
    }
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
