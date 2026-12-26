use super::catalog::{Built, Roots, refresh_locked, with_fresh};
use super::*;
use std::cell::Cell;

fn source(kind: Kind, key: &str, recorder: &str, position: i64, fields: &[(&str, &str)]) -> Source {
    let mut s = Source {
        kind,
        key: key.into(),
        recorder: recorder.into(),
        revision: String::new(),
        parent: String::new(),
        position,
        started: Some(1_700_000_000 - position),
        title: fields.first().map_or(String::new(), |f| f.1.to_string()),
        payload: format!("{{\"key\":\"{key}\"}}"),
        fields: fields
            .iter()
            .map(|(n, b)| (n.to_string(), b.to_string()))
            .collect(),
    };
    s.revision = s.content_revision();
    s
}

fn meeting(key: &str, position: i64, title: &str, transcript: &str) -> Source {
    source(
        Kind::Meeting,
        key,
        "local",
        position,
        &[("title", title), ("transcript", transcript)],
    )
}

fn open_at(path: &Path) -> KnowledgeIndex {
    let lock = RefreshLock::acquire(path).unwrap();
    KnowledgeIndex::open(path, &lock).unwrap()
}

fn open() -> (tempfile::TempDir, KnowledgeIndex) {
    let dir = tempfile::tempdir().unwrap();
    let index = open_at(&KnowledgeIndex::path_in(dir.path()));
    (dir, index)
}

fn sync(index: &mut KnowledgeIndex, sources: &[Source]) -> SyncStats {
    index
        .sync(
            &[Kind::Meeting, Kind::Task],
            sources.iter().cloned().map(Ok),
        )
        .unwrap()
}

fn keys(index: &KnowledgeIndex, query: &str) -> Vec<String> {
    index
        .search(query, &[Kind::Meeting])
        .unwrap()
        .into_iter()
        .map(|h| h.row.key)
        .collect()
}

#[test]
fn index_file_is_separate_from_the_sync_replica() {
    let path = KnowledgeIndex::path_in(Path::new("state"));
    assert_eq!(path, Path::new("state").join("index").join(FILE));
    assert!(!path.to_string_lossy().contains("replica"));
}

#[test]
fn incremental_sync_rewrites_only_changed_sources() {
    let (_dir, mut index) = open();
    let mut corpus = vec![
        meeting("1", 0, "Roadmap review", "we agreed the launch date"),
        meeting("2", 1, "Hiring sync", "two candidates for design"),
        meeting("3", 2, "Budget", "travel costs are high"),
    ];
    let first = sync(&mut index, &corpus);
    assert_eq!((first.inserted, first.batches), (3, 1));
    assert!(index.is_complete().unwrap());

    let again = sync(&mut index, &corpus);
    assert_eq!(
        again,
        SyncStats {
            unchanged: 3,
            ..Default::default()
        }
    );

    corpus[1] = meeting("2", 1, "Hiring sync", "three candidates for research");
    let changed = sync(&mut index, &corpus);
    assert_eq!((changed.updated, changed.unchanged), (1, 2));
    assert_eq!(keys(&index, "research"), ["2"]);
    assert!(keys(&index, "design").is_empty(), "old text left in FTS");

    corpus.swap(0, 2);
    corpus[0].position = 0;
    corpus[2].position = 2;
    let moved = sync(&mut index, &corpus);
    assert_eq!((moved.moved, moved.unchanged, moved.updated), (2, 1, 0));
    let order: Vec<_> = index
        .list(Kind::Meeting)
        .unwrap()
        .into_iter()
        .map(|r| r.key)
        .collect();
    assert_eq!(order, ["3", "2", "1"]);
}

#[test]
fn deleted_sources_leave_rows_and_fts() {
    let (_dir, mut index) = open();
    let corpus = vec![
        meeting("1", 0, "Roadmap", "alpha launch"),
        meeting("2", 1, "Roadmap", "beta launch"),
    ];
    sync(&mut index, &corpus);
    assert_eq!(keys(&index, "launch"), ["1", "2"]);
    let stats = sync(&mut index, &corpus[..1]);
    assert_eq!((stats.deleted, stats.unchanged), (1, 1));
    assert_eq!(keys(&index, "launch"), ["1"]);
    assert_eq!(keys(&index, "be"), Vec::<String>::new());
    assert!(index.get(Kind::Meeting, "2").unwrap().is_empty());
    let orphans: i64 = index
        .conn
        .query_row(
            "SELECT count(*) FROM fields WHERE source NOT IN (SELECT id FROM sources)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0);
}

#[test]
fn sync_of_one_kind_keeps_other_kinds() {
    let (_dir, mut index) = open();
    sync(&mut index, &[meeting("1", 0, "Roadmap", "x")]);
    index
        .sync(
            &[Kind::Person],
            [Ok(source(
                Kind::Person,
                "asha",
                "local",
                0,
                &[("name", "Asha")],
            ))],
        )
        .unwrap();
    assert_eq!(index.list(Kind::Meeting).unwrap().len(), 1);
    assert_eq!(index.search("asha", &[Kind::Person]).unwrap().len(), 1);
}

/// Identical-content rows differ only in catalog position, which is not part of the revision.
#[test]
fn colliding_ids_keep_each_recorder_and_report_divergence() {
    let (_dir, mut index) = open();
    let laptop = source(
        Kind::Meeting,
        "500-1",
        "laptop",
        0,
        &[("transcript", "price is ten")],
    );
    let phone = source(
        Kind::Meeting,
        "500-1",
        "phone",
        1,
        &[("transcript", "price is twelve")],
    );
    let same = source(
        Kind::Meeting,
        "600-1",
        "laptop",
        2,
        &[("transcript", "same text")],
    );
    let mut same_peer = source(
        Kind::Meeting,
        "600-1",
        "phone",
        3,
        &[("transcript", "same text")],
    );
    same_peer.started = same.started;
    same_peer.revision = same_peer.content_revision();
    assert_eq!(same_peer.revision, same.revision);
    sync(&mut index, &[laptop, phone, same, same_peer]);

    let rows = index.get(Kind::Meeting, "500-1").unwrap();
    let recorders: Vec<_> = rows.iter().map(|r| r.recorder.as_str()).collect();
    assert_eq!(recorders, ["laptop", "phone"]);
    let hits = index.search("price", &[Kind::Meeting]).unwrap();
    assert_eq!(hits.len(), 2, "one hit per recorder, none dropped");

    let divergent = index.divergent().unwrap();
    assert_eq!(divergent.len(), 1);
    assert_eq!(divergent[0].key, "500-1");
    assert_eq!(divergent[0].revisions.len(), 2);
    assert_ne!(divergent[0].revisions[0].1, divergent[0].revisions[1].1);
}

const CORPUS: &[(&str, &str)] = &[
    ("el", "ΟΣ ΚΟΣ"),
    (
        "en",
        "Quarterly ROADMAP review with Priya; the API launch slips to May.",
    ),
    ("te", "సమావేశంలో బడ్జెట్ గురించి చర్చించాము. తదుపరి సమీక్ష సోమవారం."),
    ("hi", "बैठक में बजट पर चर्चा हुई। अगली समीक्षा सोमवार को होगी।"),
    ("mix", "Ravi said ठीक है and then సరే, ship it on Friday."),
    (
        "caf",
        "Café notes: STRASSE and straße differ; İstanbul office.",
    ),
];

/// Queries shorter than three characters exercise the fallback; longer queries exercise FTS5
/// trigrams.
const QUERIES: &[&str] = &[
    "οσ",
    "κοσ",
    "a",
    "ap",
    "AP",
    "é",
    "బ",
    "బడ",
    "बज",
    "ठी",
    "ß",
    "i",
    "roadmap",
    "RoadMap",
    "api launch",
    "సమావేశం",
    "బడ్జెట్",
    "సమీక్ష",
    "बैठक",
    "बजट पर",
    "समीक्षा सोमवार",
    "ठीक है",
    "సరే",
    "café",
    "CAFÉ",
    "straße",
    "strasse",
    "istanbul",
    "i̇stanbul",
    "may.",
    "\"quoted\"",
    "launch slips",
    "nothing here",
    "ship it on friday",
];

/// Oracle assertions cover both the fallback and trigram paths, so the oracle is not vacuous.
#[test]
fn search_matches_the_substring_oracle_for_english_and_indic_text() {
    let (_dir, mut index) = open();
    let corpus: Vec<_> = CORPUS
        .iter()
        .enumerate()
        .map(|(i, (key, text))| meeting(key, i as i64, "", text))
        .collect();
    sync(&mut index, &corpus);
    assert_eq!(keys(&index, "κος"), ["el"]);
    for query in QUERIES {
        let expected: Vec<_> = CORPUS
            .iter()
            .filter(|(_, text)| !crate::core::search::match_ranges(text, query).is_empty())
            .map(|(key, _)| key.to_string())
            .collect();
        assert_eq!(keys(&index, query), expected, "query {query:?}");
    }
    assert_eq!(keys(&index, "బడ"), ["te"]);
    assert_eq!(keys(&index, "बजट पर"), ["hi"]);
    assert_eq!(keys(&index, "ठीक है"), ["mix"]);
}

#[test]
fn short_queries_match_inside_words_and_fields() {
    let (_dir, mut index) = open();
    sync(
        &mut index,
        &[
            meeting("1", 0, "Q3 OKRs", ""),
            meeting("2", 1, "", "x9 rollout"),
        ],
    );
    assert_eq!(keys(&index, "q3"), ["1"]);
    assert_eq!(keys(&index, "kr"), ["1"]);
    assert_eq!(keys(&index, "9"), ["2"]);
    let hit = &index.search("x9", &[Kind::Meeting]).unwrap()[0];
    assert_eq!(hit.field, "transcript");
}

#[test]
fn first_matching_field_supplies_the_snippet() {
    let (_dir, mut index) = open();
    sync(
        &mut index,
        &[meeting("1", 0, "Launch plan", "the launch is in May")],
    );
    for query in ["launch", "la"] {
        let hits = index.search(query, &[Kind::Meeting]).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].field, "title", "query {query}");
    }
    assert_eq!(
        index.search("may", &[Kind::Meeting]).unwrap()[0].field,
        "transcript"
    );
}

/// One full batch commits before the failure; the partial batch rolls back.
#[test]
fn interrupted_sync_is_not_complete_and_the_next_sync_converges() {
    let (_dir, mut index) = open();
    let corpus: Vec<_> = (0..300)
        .map(|i| meeting(&i.to_string(), i, "Weekly", &format!("topic {i}")))
        .collect();
    let failing = corpus
        .iter()
        .take(200)
        .cloned()
        .map(Ok)
        .chain(std::iter::once(Err("disk went away".to_string())));
    let error = index.sync(&[Kind::Meeting], failing).unwrap_err();
    assert!(matches!(error, Error::Source(_)));
    assert!(!index.is_complete().unwrap());
    assert_eq!(index.list(Kind::Meeting).unwrap().len(), BATCH);

    let stats = sync(&mut index, &corpus);
    assert_eq!((stats.unchanged, stats.inserted), (BATCH, 300 - BATCH));
    assert!(index.is_complete().unwrap());
    assert_eq!(index.list(Kind::Meeting).unwrap().len(), 300);
}

#[test]
fn corrupt_truncated_or_old_files_are_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let path = KnowledgeIndex::path_in(dir.path());
    {
        let mut index = open_at(&path);
        assert!(index.rebuilt);
        sync(&mut index, &[meeting("1", 0, "Roadmap", "x")]);
    }
    let reopened = open_at(&path);
    assert!(!reopened.rebuilt);
    assert_eq!(reopened.list(Kind::Meeting).unwrap().len(), 1);

    reopened
        .conn
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    drop(reopened);
    let bumped = open_at(&path);
    assert!(bumped.rebuilt, "schema bump must rebuild");
    assert!(bumped.list(Kind::Meeting).unwrap().is_empty());
    drop(bumped);

    fs::write(&path, b"not a database at all, just bytes").unwrap();
    let garbage = open_at(&path);
    assert!(garbage.rebuilt);
    drop(garbage);

    {
        let mut index = open_at(&path);
        let corpus: Vec<_> = (0..200)
            .map(|i| meeting(&i.to_string(), i, "Weekly", &"long transcript ".repeat(50)))
            .collect();
        sync(&mut index, &corpus);
        index
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
    }
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() / 3]).unwrap();
    let truncated_error =
        match KnowledgeIndex::open_existing(&path, std::time::Duration::from_millis(1)) {
            Ok(_) => panic!("truncated file must not open"),
            Err(error) => error,
        };
    assert!(
        is_corrupt(&truncated_error),
        "truncated file must classify as corruption: {truncated_error}"
    );
    let truncated = open_at(&path);
    assert!(truncated.rebuilt, "truncated file must rebuild");
    assert!(truncated.list(Kind::Meeting).unwrap().is_empty());
}

#[test]
fn simultaneous_locked_opens_on_one_missing_path_refresh_cleanly() {
    use std::{
        sync::{Arc, Barrier},
        thread,
    };

    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    fs::create_dir_all(roots.meetings.join("1")).unwrap();
    fs::write(roots.meetings.join("1/summary.json"), "v1").unwrap();
    let path = KnowledgeIndex::path_in(&roots.state);
    assert!(!path.exists());
    let corpus = vec![
        meeting("1", 0, "Roadmap", "simultaneous alpha"),
        meeting("2", 1, "Budget", "simultaneous beta"),
    ];
    let barrier = Arc::new(Barrier::new(2));
    thread::scope(|scope| {
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let corpus = corpus.clone();
            let barrier = Arc::clone(&barrier);
            let roots = &roots;
            let path = &path;
            tasks.push(scope.spawn(move || {
                barrier.wait();
                let lock = RefreshLock::acquire(path).map_err(|e| e.to_string())?;
                let index = KnowledgeIndex::open(path, &lock).map_err(|e| e.to_string())?;
                refresh_locked(index, roots, false, &lock, || {
                    Ok(Built {
                        sources: corpus,
                        warnings: vec![],
                        meta: vec![],
                    })
                })
            }));
        }
        let outcomes: Vec<_> = tasks.into_iter().map(|task| task.join().unwrap()).collect();
        assert_eq!(outcomes.len(), 2);
        let mut rebuilt = 0;
        for outcome in outcomes {
            let outcome = outcome.unwrap();
            rebuilt += usize::from(outcome.index.rebuilt);
            let rows = outcome.index.list(Kind::Meeting).unwrap();
            assert_eq!(rows.len(), corpus.len());
            for (row, source) in rows.iter().zip(&corpus) {
                assert_eq!(row.kind, source.kind);
                assert_eq!(row.key, source.key);
                assert_eq!(row.recorder, source.recorder);
                assert_eq!(row.parent, source.parent);
                assert_eq!(row.started, source.started);
                assert_eq!(row.title, source.title);
                assert_eq!(row.payload, source.payload);
            }
            for source in &corpus {
                for (field, body) in &source.fields {
                    assert_eq!(
                        outcome
                            .index
                            .field(source.kind, &source.key, &source.recorder, field)
                            .unwrap()
                            .as_deref(),
                        Some(body.as_str())
                    );
                }
            }
        }
        assert_eq!(rebuilt, 1);
    });
    assert!(path.is_file());
}

#[test]
fn independent_handles_refresh_concurrently_without_unique_violations() {
    use std::{
        sync::{
            Arc, Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::Duration,
    };

    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    fs::create_dir_all(roots.meetings.join("1")).unwrap();
    fs::write(roots.meetings.join("1/summary.json"), "v1").unwrap();
    let path = KnowledgeIndex::path_in(&roots.state);
    let first = open_at(&path);
    let second = open_at(&path);
    let corpus = vec![
        meeting("1", 0, "Roadmap", "concurrent alpha"),
        meeting("2", 1, "Budget", "concurrent beta"),
    ];
    let builds = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(2));
    thread::scope(|scope| {
        let mut tasks = Vec::new();
        for index in [first, second] {
            let corpus = corpus.clone();
            let builds = Arc::clone(&builds);
            let barrier = Arc::clone(&barrier);
            let roots = &roots;
            let path = &path;
            tasks.push(scope.spawn(move || {
                barrier.wait();
                let lock = RefreshLock::acquire(path).unwrap();
                refresh_locked(index, roots, false, &lock, || {
                    builds.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(50));
                    Ok(Built {
                        sources: corpus,
                        warnings: vec![],
                        meta: vec![],
                    })
                })
                .unwrap()
            }));
        }
        let outcomes: Vec<_> = tasks.into_iter().map(|task| task.join().unwrap()).collect();
        for outcome in &outcomes {
            let mut keys: Vec<_> = outcome
                .index
                .list(Kind::Meeting)
                .unwrap()
                .into_iter()
                .map(|row| row.key)
                .collect();
            keys.sort();
            assert_eq!(keys, ["1", "2"]);
        }
    });
    assert_eq!(builds.load(Ordering::SeqCst), 1);
}

#[test]
fn a_busy_open_error_keeps_the_database_and_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = KnowledgeIndex::path_in(dir.path());
    {
        let mut index = open_at(&path);
        sync(
            &mut index,
            &[meeting("1", 0, "Roadmap", "kept through busy open")],
        );
    }
    let locker = rusqlite::Connection::open(&path).unwrap();
    locker
        .busy_timeout(std::time::Duration::from_millis(10))
        .unwrap();
    locker
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let lock = RefreshLock::acquire(&path).unwrap();
    let error = match KnowledgeIndex::open_with_busy_timeout(
        &path,
        std::time::Duration::from_millis(1),
        &lock,
    ) {
        Ok(_) => panic!("exclusive transaction must make the open busy"),
        Err(error) => error,
    };
    drop(lock);
    assert!(
        !is_corrupt(&error),
        "busy open must not count as corruption"
    );
    assert!(
        matches!(
            &error,
            Error::Sql(rusqlite::Error::SqliteFailure(failure, _))
                if matches!(
                    failure.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        ),
        "unexpected open error: {error}"
    );
    assert!(path.exists(), "busy open must not delete the database");
    locker.execute_batch("COMMIT").unwrap();
    drop(locker);

    let reopened = open_at(&path);
    assert!(!reopened.rebuilt);
    let rows = reopened.list(Kind::Meeting).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, "1");
    assert_eq!(rows[0].title, "Roadmap");
}

#[test]
fn inventory_tracks_local_utc_offset() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    assert_ne!(
        roots.stamp_with_offset("+00:00").unwrap(),
        roots.stamp_with_offset("+05:30").unwrap()
    );
}

#[test]
fn inventory_tracks_stats_and_skips_the_index_folder() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    fs::create_dir_all(&roots.state).unwrap();
    fs::create_dir_all(roots.meetings.join("100-1")).unwrap();
    fs::write(roots.meetings.join("100-1/notes.md"), "a").unwrap();
    let before = roots.stamp().unwrap();
    assert_eq!(roots.stamp().unwrap(), before);

    fs::create_dir_all(roots.state.join("index")).unwrap();
    fs::write(roots.state.join("index/knowledge.sqlite3-wal"), "x").unwrap();
    assert_eq!(
        roots.stamp().unwrap(),
        before,
        "index writes must not invalidate"
    );

    fs::write(roots.meetings.join("100-1/notes.md"), "ab").unwrap();
    let edited = roots.stamp().unwrap();
    assert_ne!(edited, before);
    fs::create_dir_all(roots.peers.join("phone/100-1")).unwrap();
    assert_ne!(roots.stamp().unwrap(), edited);
}

/// A stamp another process cleared or changed forces a rebuild instead of a stale read.
#[test]
fn fresh_reads_skip_the_catalog_build_until_files_change() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    fs::create_dir_all(roots.meetings.join("1")).unwrap();
    fs::write(roots.meetings.join("1/summary.json"), "v1").unwrap();
    let builds = Cell::new(0);
    let text = Cell::new("first version");
    let read = |expect_refresh: bool| {
        with_fresh(
            &roots,
            || {
                builds.set(builds.get() + 1);
                Ok(Built {
                    sources: vec![meeting("1", 0, "Weekly", text.get())],
                    warnings: vec![],
                    meta: vec![],
                })
            },
            |view| {
                assert_eq!(view.refreshed, expect_refresh);
                assert!(view.warnings.is_empty());
                Ok(view.index.search("version", &[Kind::Meeting]).unwrap()[0]
                    .body
                    .clone())
            },
        )
        .unwrap()
    };
    assert_eq!(read(true), "first version");
    assert_eq!(read(false), "first version");
    assert_eq!(builds.get(), 1);

    text.set("second version");
    fs::write(roots.meetings.join("1/summary.json"), "v2!").unwrap();
    assert_eq!(read(true), "second version");
    assert_eq!(read(false), "second version");
    assert_eq!(builds.get(), 2);

    let path = KnowledgeIndex::path_in(&roots.state);
    {
        let index = open_at(&path);
        index.set_meta("inventory", "stale").unwrap();
    }
    assert_eq!(read(true), "second version");
    assert_eq!(builds.get(), 3);
}

/// A catalog build that skipped data is retried even when the files did not change.
#[test]
fn warning_builds_are_retried_until_the_catalog_is_complete() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    fs::create_dir_all(roots.meetings.join("1")).unwrap();
    fs::write(roots.meetings.join("1/summary.json"), "v1").unwrap();
    let builds = Cell::new(0);
    let read = |expect_refresh: bool, expected_warnings: &[&str]| {
        let expected_warnings = expected_warnings
            .iter()
            .map(|warning| (*warning).to_owned())
            .collect::<Vec<_>>();
        with_fresh(
            &roots,
            || {
                builds.set(builds.get() + 1);
                let warnings = if builds.get() == 1 {
                    vec!["peer offline".into()]
                } else {
                    vec![]
                };
                Ok(Built {
                    sources: vec![meeting("1", 0, "Weekly", "first version")],
                    warnings,
                    meta: vec![],
                })
            },
            |view| {
                assert_eq!(view.refreshed, expect_refresh);
                assert_eq!(view.warnings, expected_warnings);
                Ok(view.index.search("version", &[Kind::Meeting]).unwrap()[0]
                    .body
                    .clone())
            },
        )
        .unwrap()
    };
    assert_eq!(read(true, &["peer offline"]), "first version");
    {
        let index = open_at(&KnowledgeIndex::path_in(&roots.state));
        assert_eq!(index.meta("inventory").unwrap().as_deref(), Some(""));
        let warnings = index.meta("warnings").unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&warnings).unwrap(),
            ["peer offline"]
        );
    }
    assert_eq!(read(true, &[]), "first version");
    assert_eq!(read(false, &[]), "first version");
    assert_eq!(builds.get(), 2);
}

/// A corrupt data page under a still-readable stamp is rebuilt and read once more.
#[test]
fn corrupt_fresh_reads_rebuild_from_the_catalog_once() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    fs::create_dir_all(roots.meetings.join("1")).unwrap();
    fs::write(roots.meetings.join("1/summary.json"), "v1").unwrap();
    let body = format!(
        "corruption recovery token {}",
        "long transcript ".repeat(600)
    );
    let builds = Cell::new(0);
    let reads = Cell::new(0);
    let run = || {
        with_fresh(
            &roots,
            || {
                builds.set(builds.get() + 1);
                Ok(Built {
                    sources: vec![meeting("1", 0, "Weekly", &body)],
                    warnings: vec![],
                    meta: vec![],
                })
            },
            |view| {
                reads.set(reads.get() + 1);
                let hit = view
                    .index
                    .search("corruption recovery", &[Kind::Meeting])
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .next()
                    .ok_or("missing corruption recovery hit")?;
                Ok((hit.body, view.refreshed))
            },
        )
    };
    let (initial, refreshed) = run().unwrap();
    assert!(refreshed);
    assert_eq!(initial, body);
    let (cached, refreshed) = run().unwrap();
    assert!(!refreshed);
    assert_eq!(cached, body);
    assert_eq!(builds.get(), 1);
    assert_eq!(reads.get(), 2);

    let parked = Roots {
        state: dir.path().join("parked-state"),
        meetings: dir.path().join("parked-meetings"),
        peers: dir.path().join("parked-peers"),
        generation: None,
    };
    with_fresh(
        &parked,
        || {
            Ok(Built {
                sources: vec![],
                warnings: vec![],
                meta: vec![],
            })
        },
        |_| Ok(()),
    )
    .unwrap();

    let path = KnowledgeIndex::path_in(&roots.state);
    let (page_size, overflow_page, saved_stamp) = {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        assert_eq!(
            fs::metadata(wal_path(&path)).map(|m| m.len()).unwrap_or(0),
            0
        );
        let page_size = conn
            .pragma_query_value(None, "page_size", |r| r.get::<_, i64>(0))
            .unwrap();
        let overflow_page = conn
            .query_row(
                "SELECT pageno FROM dbstat \
                 WHERE name = 'fields' AND pagetype = 'overflow' ORDER BY pageno LIMIT 1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let saved_stamp: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'inventory'", [], |r| {
                r.get(0)
            })
            .unwrap();
        (page_size, overflow_page, saved_stamp)
    };
    assert_eq!(saved_stamp, roots.stamp().unwrap());

    let mut bytes = fs::read(&path).unwrap();
    let start = (overflow_page as usize - 1) * page_size as usize;
    bytes[start..start + page_size as usize].fill(0xff);
    fs::write(&path, bytes).unwrap();

    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let still_readable: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'inventory'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(still_readable, saved_stamp);
        let intact = conn
            .query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
            .is_ok_and(|result| result == "ok");
        assert!(!intact);
    }

    let (recovered, refreshed) = run().unwrap();
    assert!(refreshed);
    assert_eq!(recovered, body);
    assert_eq!(builds.get(), 2);
    assert_eq!(reads.get(), 4);
    let (after, refreshed) = run().unwrap();
    assert!(!refreshed);
    assert_eq!(after, body);
    assert_eq!(builds.get(), 2);
    assert_eq!(reads.get(), 5);
}

#[test]
fn flat_inventory_stops_at_first_excess_entry() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..8 {
        fs::write(dir.path().join(i.to_string()), "").unwrap();
    }
    let mut inventory = Inventory {
        entries: INVENTORY_MAX - 1,
        ..Inventory::default()
    };
    inventory.add_root("flat", dir.path(), 1, &[]);
    assert_eq!(inventory.entries, INVENTORY_MAX + 1);
    assert!(inventory.finish().is_none());
}

#[test]
fn changing_empty_catalog_roots_invalidates_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let mut roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    let initial = roots.stamp().unwrap();
    roots.meetings = dir.path().join("other");
    let changed = roots.stamp().unwrap();
    assert_ne!(initial, changed);
    roots.peers = dir.path().join("remote");
    assert_ne!(changed, roots.stamp().unwrap());
}

#[test]
fn refresh_between_stamp_and_queries_preserves_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    let build = || {
        Ok(Built {
            sources: vec![meeting("old", 0, "original", "")],
            warnings: vec![],
            meta: vec![],
        })
    };
    with_fresh(&roots, build, |_| Ok(())).unwrap();
    with_fresh(&roots, build, |view| {
        assert!(!view.refreshed);
        let mut writer = open_at(view.index.path());
        sync(&mut writer, &[meeting("new", 0, "replacement", "")]);
        assert_eq!(keys(&writer, "replacement"), ["new"]);
        assert_eq!(keys(view.index, "original"), ["old"]);
        assert_eq!(view.index.list(Kind::Meeting).unwrap()[0].key, "old");
        Ok(())
    })
    .unwrap();
}

#[test]
fn fresh_stamp_requires_readable_suppression() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    let path = roots.state.join("local/deleted-meeting-ids.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{}").unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    with_fresh(
        &roots,
        || {
            Ok(Built {
                sources: vec![meeting("1", 0, "private", "")],
                warnings: vec![],
                meta: vec![],
            })
        },
        |_| Ok(()),
    )
    .unwrap();
    let stamp = roots.stamp().unwrap();
    fs::write(&path, "??").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(roots.stamp(), Some(stamp));
    assert!(
        with_fresh::<()>(
            &roots,
            || panic!("stamp changed"),
            |_| panic!("served cached meetings")
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn independent_handle_adopts_repaired_database() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    let path = KnowledgeIndex::path_in(&roots.state);
    let mut cached = open_at(&path);
    let writer = open_at(&path);
    let lock = RefreshLock::acquire(&path).unwrap();
    let build = |id| Built {
        sources: vec![meeting(id, 0, id, "")],
        warnings: vec![],
        meta: vec![],
    };
    let stamp = roots.stamp();
    catalog::sync(&mut cached, &build("old"), stamp.as_deref()).unwrap();
    let mut repaired = writer.rebuild(&lock).unwrap();
    catalog::sync(&mut repaired, &build("new"), stamp.as_deref()).unwrap();
    let outcome = refresh_locked(cached, &roots, false, &lock, || {
        panic!("unexpected rebuild")
    })
    .unwrap();
    assert_eq!(outcome.index.list(Kind::Meeting).unwrap()[0].key, "new");
    assert_eq!(outcome.index.generation, repaired.generation);
}

#[test]
fn cached_handle_reopens_on_in_place_generation_change() {
    let (_dir, cached) = open();
    let path = cached.path().to_owned();
    let writer = open_at(&path);
    let lock = RefreshLock::acquire(&path).unwrap();
    writer.set_meta("generation", "replacement").unwrap();
    let adopted = cached.adopt(&lock).unwrap();
    assert_eq!(adopted.generation, "replacement");
}

#[test]
fn noop_sync_writes_zero_wal_bytes_and_covering_indexes_avoid_temp_sort() {
    let (_dir, mut index) = open();
    let corpus = vec![
        meeting("m1", 0, "Alpha", "roadmap planning"),
        meeting("m2", 1, "Beta", "budget review"),
    ];
    sync(&mut index, &corpus);
    index
        .conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    let wal_before = fs::metadata(wal_path(index.path()))
        .map(|m| m.len())
        .unwrap_or(0);
    assert_eq!(wal_before, 0);

    let again = index.sync(&[Kind::Meeting], corpus.iter().map(Ok)).unwrap();
    assert_eq!(
        again,
        SyncStats {
            unchanged: 2,
            ..Default::default()
        }
    );
    let wal_after = fs::metadata(wal_path(index.path()))
        .map(|m| m.len())
        .unwrap_or(0);
    assert_eq!(wal_after, 0, "no-op sync must not write to the WAL");

    for sql in [
        "EXPLAIN QUERY PLAN SELECT kind, key, recorder, parent, started, title, payload FROM sources WHERE kind = 'meeting' ORDER BY position, key, recorder",
        "EXPLAIN QUERY PLAN SELECT kind, key, recorder, parent, started, title, payload FROM sources WHERE kind = 'task' AND parent = 'm1' ORDER BY position, key, recorder",
    ] {
        let mut stmt = index.conn.prepare(sql).unwrap();
        let details: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            details.iter().all(|d| !d.contains("TEMP B-TREE")),
            "expected covering index order without temp B-tree for {sql}: {details:?}"
        );
    }

    let selected = index
        .list_by_keys(Kind::Meeting, &["m2", "m1"])
        .unwrap()
        .into_iter()
        .map(|r| r.key)
        .collect::<Vec<_>>();
    assert_eq!(selected, ["m1", "m2"]);
}

#[test]
fn only_the_state_root_log_is_ignored() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let roots = catalog::Roots {
        state: dir.path().join("state"),
        meetings: dir.path().join("meetings"),
        peers: dir.path().join("peers"),
        generation: None,
    };
    for d in [&roots.state, &roots.meetings, &roots.peers] {
        std::fs::create_dir(d).unwrap();
    }
    let nested = roots.state.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let stamp = || roots.stamp_with_offset("UTC").unwrap();
    let before = stamp();
    std::fs::write(roots.state.join("sidenote.log.old"), "archive").unwrap();
    let log = roots.state.join("sidenote.log");
    std::fs::write(&log, "one").unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"two")
        .unwrap();
    assert_eq!(before, stamp());
    for path in [
        roots.state.join("settings.json"),
        nested.join("sidenote.log"),
        roots.meetings.join("sidenote.log"),
        roots.peers.join("sidenote.log"),
        roots.state.join("sidenote.log.1"),
    ] {
        std::fs::write(&path, "a").unwrap();
        let before = stamp();
        std::fs::write(path, "longer").unwrap();
        assert_ne!(before, stamp());
    }
}

#[test]
fn search_matches_across_whitespace_runs_without_crossing_fields() {
    for sep in ["\n", "\r\n", "  ", "\t"] {
        let dir = tempfile::tempdir().unwrap();
        let path = KnowledgeIndex::path_in(dir.path());
        let mut index = open_at(&path);
        let original = format!("Pack{sep}the{sep}red{sep}box{sep}today");
        let short_pair = format!("a{sep}b");
        let greek = format!("\u{39f}\u{394}{sep}\u{39f}\u{3a3}");
        let corpus = vec![
            source(
                Kind::Meeting,
                "phrase",
                "local",
                0,
                &[("title", "Northwind"), ("notes", &original)],
            ),
            source(
                Kind::Meeting,
                "pair",
                "local",
                1,
                &[("title", "Contoso"), ("notes", &short_pair)],
            ),
            source(
                Kind::Meeting,
                "split",
                "local",
                2,
                &[("title", "Pack the red"), ("notes", "box today")],
            ),
            source(
                Kind::Meeting,
                "greek",
                "local",
                3,
                &[("title", "Harbor"), ("notes", &greek)],
            ),
        ];
        sync(&mut index, &corpus);

        for query in [
            "the red box",
            "  the   red\tbox  ",
            "the\nred\r\nbox",
            "re",
            "  re\t",
            "ox",
        ] {
            let hits = index.search(query, &[Kind::Meeting]).unwrap();
            let ids: Vec<_> = hits.iter().map(|h| h.row.key.as_str()).collect();
            let expected: Vec<_> = corpus
                .iter()
                .filter(|s| {
                    s.fields
                        .iter()
                        .any(|(_, b)| !crate::core::search::match_ranges(b, query).is_empty())
                })
                .map(|s| s.key.as_str())
                .collect();
            assert_eq!(ids, expected, "sep={sep:?} query={query:?}");
            let phrase_hit = hits
                .iter()
                .find(|h| h.row.key == "phrase")
                .expect("phrase hit");
            assert_eq!(phrase_hit.field, "notes");
            assert_eq!(phrase_hit.body, original);
            let snippet = crate::core::search::make_snippet(&phrase_hit.body, query);
            assert_eq!(snippet.text, original);
            assert!(!snippet.matches.is_empty());
        }

        assert_eq!(keys(&index, "a b"), ["pair"], "sep={sep:?}");
        assert_eq!(keys(&index, "a\nb"), ["pair"], "sep={sep:?}");
        assert!(keys(&index, "ab").is_empty(), "sep={sep:?}");
        assert_eq!(keys(&index, "red box"), ["phrase"], "sep={sep:?}");
        assert!(keys(&index, "db").is_empty(), "sep={sep:?}");
        assert_eq!(keys(&index, "\u{3bf}\u{3c2}"), ["greek"], "sep={sep:?}");
        assert_eq!(
            keys(&index, "\u{3bf}\u{3b4} \u{3bf}\u{3c2}"),
            ["greek"],
            "sep={sep:?}"
        );

        index
            .conn
            .pragma_update(None, "user_version", SCHEMA_VERSION - 1)
            .unwrap();
        drop(index);
        let rebuilt = open_at(&path);
        assert!(rebuilt.rebuilt, "older schema version must rebuild");
    }
}
