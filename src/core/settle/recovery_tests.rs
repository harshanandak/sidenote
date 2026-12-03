use super::*;
use crate::desktop::startup::recovery::{Admission, preflight};

fn settled() -> (tempfile::TempDir, Store) {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().join("state"), root.path().join("meetings"));
    let meeting = store.meetings.join("1800000000000-1");
    fs::create_dir_all(&meeting).unwrap();
    fs::write(meeting.join("manifest.json"), "{}").unwrap();
    store
        .publish_summary(
            "1800000000000-1",
            &json!({"todo":[{"task":"Synthetic task","owner":"Alex"}]}),
            true,
        )
        .unwrap();
    (root, store)
}

#[test]
fn recovery_intent_overflow_withholds_preview() {
    let (_root, store) = settled();
    let mut intent = store.intents().unwrap().pop().unwrap();
    let dir = store.dir();
    fs::remove_file(dir.join(format!("{}.intent.json", intent.id))).unwrap();
    fs::remove_file(dir.join(format!("{}.done.json", intent.id))).unwrap();
    for index in 1..=129 {
        intent.sequence = index;
        intent.id = format!("{index:032x}");
        intent.checksum.clear();
        intent.checksum = blake3::hash(&serde_json::to_vec(&intent).unwrap())
            .to_hex()
            .to_string();
        fs::write(
            dir.join(format!("{}.intent.json", intent.id)),
            serde_json::to_vec(&intent).unwrap(),
        )
        .unwrap();
        if index == 128 {
            assert!(recovery_pending(&store.root).unwrap());
        }
    }
    assert!(recovery_pending(&store.root).is_err());
    fs::remove_file(dir.join(format!("{}.intent.json", intent.id))).unwrap();
    for index in 1..=128 {
        intent.id = format!("{index:032x}");
        store.finish(&intent, true).unwrap();
    }
    assert!(!recovery_pending(&store.root).unwrap());
}

#[test]
fn recovery_rejects_a_damaged_orphan_outcome() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("memory/settle-log");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{:032x}.done.json", 1)), b"{").unwrap();
    assert!(recovery_pending(root.path()).is_err());
}

#[test]
fn recovery_outcomes_are_required_and_verified() {
    let (_root, store) = settled();
    let intent = store.intents().unwrap().pop().unwrap();
    let path = store.dir().join(format!("{}.done.json", intent.id));
    assert_eq!(preflight(&store.root), Admission::Clean);
    fs::write(&path, br#"{"id":"wrong","applied":true}"#).unwrap();
    assert_eq!(preflight(&store.root), Admission::Unknown);
    fs::remove_file(&path).unwrap();
    assert_eq!(preflight(&store.root), Admission::Pending);
    assert!(!path.exists());
    fs::create_dir(store.root.join("local/deleted-meeting-ids.json")).unwrap();
    assert_eq!(preflight(&store.root), Admission::Unknown);
}

#[test]
fn recovery_rejects_linked_records() {
    let (root, store) = settled();
    let intent = store.intents().unwrap().pop().unwrap();
    let outcome = store.dir().join(format!("{}.done.json", intent.id));
    fs::hard_link(outcome, root.path().join("linked-outcome")).unwrap();
    assert_eq!(preflight(&store.root), Admission::Unknown);
}
