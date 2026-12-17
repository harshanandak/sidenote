use meetings_domain::{Actor, ChatMessage, ChatThread, Entity, Envelope, TitleSource};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn chat_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/knowledge/chat")
}

fn read_envelopes<E: Entity>(directory: &str) -> BTreeMap<PathBuf, Envelope<E>> {
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(chat_root().join(directory)).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("read chat envelope {}: {e}", path.display()));
        let envelope = serde_json::from_slice::<Envelope<E>>(&bytes)
            .unwrap_or_else(|e| panic!("decode chat envelope {}: {e}", path.display()));
        out.insert(path, envelope);
    }
    out
}

#[test]
fn knowledge_chat_fixtures_use_c1_wire_shapes() {
    let messages = read_envelopes::<ChatMessage>("messages");
    let threads = read_envelopes::<ChatThread>("threads");
    assert_eq!(messages.len(), 12);
    assert_eq!(threads.len(), 3);
    for envelope in messages.values() {
        assert_eq!(envelope.schema(), 1);
        assert_eq!(envelope.id.to_string().len(), 36);
        assert_eq!(envelope.workspace_id.to_string().len(), 36);
        assert!(matches!(&envelope.created_by, Actor::Device(_)));
        assert!(envelope.data.text.as_inline().is_some());
    }
    for envelope in threads.values() {
        assert_eq!(envelope.schema(), ChatThread::SCHEMA);
        assert_eq!(envelope.id.to_string().len(), 36);
        assert_eq!(envelope.workspace_id.to_string().len(), 36);
        assert!(matches!(&envelope.created_by, Actor::Device(_)));
        assert!(!envelope.data.title.is_empty());
        assert!(matches!(envelope.data.title_source, TitleSource::User));
    }
}
