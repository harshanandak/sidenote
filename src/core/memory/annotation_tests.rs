use super::*;

// Frozen source schema from before annotation support.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum OldSource {
    Meeting {
        reference: String,
    },
    Kb {
        path: String,
        revision: Option<String>,
    },
}

fn addition(source: MemorySource) -> MemoryProposal {
    let mut proposal = MemoryProposal {
        id: String::new(),
        op: ProposalOp::Add,
        target_id: None,
        text: "The map shows the new entrance.".into(),
        record_type: RecordType::Story,
        project: None,
        people: vec![],
        sources: vec![source],
        rationale: "Marked on the floor plan.".into(),
        target_updated_at: None,
    };
    proposal.id = proposal_id(&proposal);
    proposal
}

#[test]
fn annotation_survives_old_reader_and_journal_edit() {
    let store = undo_tests::fixture();
    let source = MemorySource::Kb {
        path: "sidenote:annotation:v1:636170:0:2".into(),
        revision: None,
    };
    let proposal = addition(source.clone());
    store
        .stage_proposals(std::slice::from_ref(&proposal))
        .unwrap();
    store.accept_proposal(&proposal.id).unwrap();
    let before = store.load_locked().unwrap();
    let mut edited = before.clone();
    let record = edited
        .records
        .iter_mut()
        .find(|r| r.sources == proposal.sources)
        .unwrap();
    let old: Vec<OldSource> =
        serde_json::from_value(serde_json::to_value(&record.sources).unwrap()).unwrap();
    let [
        OldSource::Kb {
            path,
            revision: None,
        },
    ] = old.as_slice()
    else {
        panic!("old client must retain an opaque source");
    };
    assert!(!crate::core::daily_check::safe_kb_path(path));
    record.sources = serde_json::from_value(serde_json::to_value(old).unwrap()).unwrap();
    record.text = Some("Edited on the old client.".into());
    store.save(&before, &edited).unwrap();
    let file = store.load().unwrap();
    let record = file
        .records
        .iter()
        .find(|r| r.text.as_deref() == Some("Edited on the old client."))
        .unwrap();
    assert_eq!(record.sources, [source]);
    assert_eq!(
        record.source_fingerprint,
        source_fingerprint(&record.sources)
    );
    assert_eq!(
        record.sources[0].annotation_ref(),
        Some(AnnotationRef {
            capture_id: "cap".into(),
            keyframe_index: 0,
            mark_number: 2,
        })
    );
    assert!(render(&file).contains("Annotation `sidenote:annotation:v1:636170:0:2`"));
}

#[test]
fn annotation_uses_manifest_indices_and_never_embeds_a_path_or_meeting_citation() {
    use crate::core::annotations::{Capture, FrameRef, Keyframe, Mark, Scrawl};
    let mut capture = Capture {
        folder: PathBuf::from("private-folder"),
        data: Scrawl {
            id: "図:1/[[123-4]]".into(),
            keyframes: vec![Keyframe {
                index: 42,
                file: Some("frames/a.png".into()),
                ..Default::default()
            }],
            marks: vec![
                Mark::default(),
                Mark {
                    frame: Some(FrameRef::File("a.png".into())),
                    ..Default::default()
                },
                Mark {
                    frame: Some(FrameRef::Index(42)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    };
    for number in [0, 1, 4] {
        assert!(MemorySource::from_annotation_mark(&capture, number).is_none());
    }
    let source = MemorySource::from_annotation_mark(&capture, 2).unwrap();
    let other = MemorySource::from_annotation_mark(&capture, 3).unwrap();
    assert_eq!(
        source.annotation_ref(),
        Some(AnnotationRef {
            capture_id: capture.data.id.clone(),
            keyframe_index: 42,
            mark_number: 2,
        })
    );
    assert!(!source.reference().contains(['/', '[']));
    assert!(!source.reference().contains("private-folder"));
    assert_ne!(addition(source).id, addition(other).id);
    capture.data.id.clear();
    assert!(MemorySource::from_annotation_mark(&capture, 2).is_none());
}

#[test]
fn only_canonical_annotation_references_are_reviewable() {
    for body in [
        "v2:61:1:1",
        "v1::1:1",
        "v1:ff:1:1",
        "v1:0a:1:1",
        "v1:61:1:0",
        "v1:61:01:1",
        "v1:61:1:1:2",
        "v1:61:1",
        "v1:6A:1:1",
        "v1:61:18446744073709551616:1",
        "v1:../note.md:1:1",
        &format!("v1:{}:1:1", "61".repeat(129)),
    ] {
        let source = MemorySource::Kb {
            path: format!("sidenote:annotation:{body}"),
            revision: None,
        };
        assert!(validate_proposal(&addition(source)).is_err(), "{body}");
    }
    let kb = |path: &str, revision| {
        addition(MemorySource::Kb {
            path: path.into(),
            revision,
        })
    };
    let revision = Some("a".repeat(40));
    assert!(validate_proposal(&kb("sidenote:annotation:v1:61:1:1", revision.clone())).is_err());
    assert!(validate_proposal(&kb("notes/story.md", None)).is_err());
    assert!(validate_proposal(&kb("notes/story.md", revision)).is_ok());
}
