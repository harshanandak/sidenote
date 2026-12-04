use super::*;

#[test]
fn recovery_intent_overflow_withholds_preview() {
    let fixture = super::tests::Fixture::new();
    fixture.publish(Kind::TaskProperties);
    let store = &fixture.store;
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
