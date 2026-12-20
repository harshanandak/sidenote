use rusqlite::Connection;
use sidenote::core::knowledge_index::{Hit, Kind, KnowledgeIndex, RefreshLock, Source};

fn meeting(key: &str, position: i64, transcript: &str) -> Source {
    let mut source = Source {
        kind: Kind::Meeting,
        key: key.into(),
        recorder: "local".into(),
        revision: String::new(),
        parent: String::new(),
        position,
        started: None,
        title: key.into(),
        payload: "{}".into(),
        fields: vec![
            ("title".into(), key.into()),
            ("transcript".into(), transcript.into()),
        ],
    };
    source.revision = source.content_revision();
    source
}

type FieldIdentity = (String, String, i64, i64);

fn identities(db: &Connection) -> rusqlite::Result<Vec<FieldIdentity>> {
    let mut statement = db.prepare(
        "SELECT s.key, f.name, s.id, f.id FROM sources s JOIN fields f ON f.source = s.id
         ORDER BY s.id, f.id",
    )?;
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect()
}

fn verified_hits(index: &KnowledgeIndex) -> anyhow::Result<Vec<Hit>> {
    let db = Connection::open(index.path())?;
    db.execute_batch("INSERT INTO fields_fts(fields_fts) VALUES ('integrity-check')")?;
    let deleted: i64 = db.query_row(
        "SELECT count(*) FROM fields_fts WHERE fields_fts MATCH 'obsolete'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(deleted, 0);
    let hits = index.search("launch", &[Kind::Meeting])?;
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].row.key, "newer");
    assert_eq!(hits[0].body, "Launch checklist");
    assert_eq!(hits[1].row.key, "older");
    assert_eq!(hits[1].body, "Initial launch");
    assert!(hits.iter().all(|hit| hit.field == "transcript"));
    assert_eq!(index.search("au", &[Kind::Meeting])?, hits);
    Ok(hits)
}

#[test]
fn vacuum_preserves_sparse_ids_and_rebuilding_restores_the_same_search() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let path = KnowledgeIndex::path_in(root.path());
    let guard = RefreshLock::acquire(&path)?;
    let mut index = KnowledgeIndex::open(&path, &guard)?;
    let older = meeting("older", 2, "Initial launch");
    let deleted = meeting("removed", 1, "Obsolete launch");
    let newer = meeting("newer", 0, "Launch checklist");
    let initial = [older.clone(), deleted, newer.clone()];
    let kept = [older, newer];
    index.sync(&[Kind::Meeting], initial.into_iter().map(Ok))?;
    assert_eq!(index.search("obsolete", &[Kind::Meeting])?.len(), 1);
    let stats = index.sync(&[Kind::Meeting], kept.iter().cloned().map(Ok))?;
    assert_eq!(stats.deleted, 1);
    let expected = verified_hits(&index)?;

    {
        let db = Connection::open(&path)?;
        let before = identities(&db)?;
        assert_eq!(before.len(), 4);
        let (_, _, first_source, first_field) = &before[1];
        let (_, _, next_source, next_field) = &before[2];
        assert!(*next_source > first_source + 1);
        assert!(*next_field > first_field + 1);
        db.execute_batch("INSERT INTO fields_fts(fields_fts) VALUES ('optimize'); VACUUM;")?;
        assert_eq!(identities(&db)?, before);
    }
    assert_eq!(verified_hits(&index)?, expected);

    let mut rebuilt = index.rebuild(&guard)?;
    assert!(rebuilt.list(Kind::Meeting)?.is_empty());
    rebuilt.sync(&[Kind::Meeting], kept.into_iter().map(Ok))?;
    assert_eq!(verified_hits(&rebuilt)?, expected);
    Ok(())
}
