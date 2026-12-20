use rusqlite::{Connection, TransactionBehavior};
use sidenote::core::knowledge_index::{Hit, Kind, KnowledgeIndex, RefreshLock, Source};
use std::{sync::Barrier, thread};

fn meeting(key: &str, position: i64, title: &str) -> Source {
    let mut source = Source {
        kind: Kind::Meeting,
        key: key.into(),
        recorder: "local".into(),
        revision: String::new(),
        parent: String::new(),
        position,
        started: None,
        title: title.into(),
        payload: "{}".into(),
        fields: vec![("title".into(), title.into())],
    };
    source.revision = source.content_revision();
    source
}

fn search(index: &KnowledgeIndex) -> [Vec<Hit>; 2] {
    ["orbit", "or"].map(|query| index.search(query, &[Kind::Meeting]).unwrap())
}

#[test]
fn eight_readers_see_only_committed_order_during_a_wal_write() {
    let root = tempfile::tempdir().unwrap();
    let path = KnowledgeIndex::path_in(root.path());
    let lock = RefreshLock::acquire(&path).unwrap();
    let mut index = KnowledgeIndex::open(&path, &lock).unwrap();
    let meetings = [
        meeting("z", 0, "Orbit planning"),
        meeting("b", 1, "Launch checklist"),
        meeting("a", 2, "Orbit review"),
    ];
    index
        .sync(&[Kind::Meeting], meetings.into_iter().map(Ok))
        .unwrap();
    let mut readers: Vec<_> = (0..8)
        .map(|_| KnowledgeIndex::open(&path, &lock).unwrap())
        .collect();
    drop(lock);

    let mut expected = search(&index);
    for hits in &expected {
        let keys: Vec<_> = hits.iter().map(|hit| hit.row.key.as_str()).collect();
        assert_eq!(keys, ["z", "a"]);
    }

    let mut writer = Connection::open(&path).unwrap();
    let mode: String = writer
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let tx = writer
        .transaction_with_behavior(TransactionBehavior::Exclusive)
        .unwrap();
    assert_eq!(
        tx.execute("UPDATE sources SET position = 3 WHERE key = 'z'", [])
            .unwrap(),
        1
    );

    let start = Barrier::new(readers.len());
    thread::scope(|scope| {
        let start = &start;
        let expected = &expected;
        for reader in &mut readers {
            scope.spawn(move || {
                start.wait();
                assert_eq!(&search(reader), expected);
            });
        }
    });

    tx.commit().unwrap();
    for hits in &mut expected {
        hits.reverse();
    }
    for reader in &readers {
        assert_eq!(search(reader), expected);
    }
}
