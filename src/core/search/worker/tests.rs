use super::{Consumer::*, *};
use crate::core::Meeting;
use std::sync::atomic::{AtomicU64, Ordering};

const WAIT: Duration = Duration::from_secs(10);
const VISIBILITY: VisibilityToken = 52;

fn catalog(count: usize, epoch: u64, generation: u64) -> Arc<SearchIndex> {
    let temp = tempfile::tempdir().unwrap();
    let manifest = br#"{"status":"complete","title":"Synthetic abc"}"#;
    std::fs::write(temp.path().join("manifest.json"), manifest).unwrap();
    let fixture = Meeting::load_pending(temp.path()).unwrap();
    Arc::new(SearchIndex::from_meetings(
        Arc::new(vec![fixture; count]),
        SearchIndexVersion {
            catalog_epoch: epoch,
            mutation_generation: generation,
            visibility_generation: 0,
        },
    ))
}

#[test]
fn latest_quiet_deadline_is_independent_per_consumer() {
    let (signal, rx) = mpsc::sync_channel(1);
    let handle = SearchWorker {
        signal,
        lanes: Default::default(),
    };
    let index = catalog(8, 11, 0);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let submit = |consumer, text: &str, ms| {
        handle.submit(consumer, index.clone(), VISIBILITY, text.into(), at(ms))
    };
    let finder = submit(Finder, "a", 0);
    submit(Notes, "a", 0);
    submit(Notes, "ab", 1);
    let notes = submit(Notes, "abc", 2);
    assert_eq!((finder.sequence, notes.sequence), (1, 3));
    assert_eq!(rx.try_iter().count(), 1);
    let mut lanes = handle.lanes.lock().unwrap();
    for (ms, token, text, count) in [(15, finder, "a", 6), (17, notes, "abc", 8)] {
        assert!(matches!(next(&mut lanes, at(ms - 1)), Err(Some(_))));
        let request = next(&mut lanes, at(ms)).unwrap();
        assert_eq!(
            (
                request.token,
                request.text.as_str(),
                request.hits().hits.len()
            ),
            (token, text, count)
        );
    }
    assert!(matches!(next(&mut lanes, at(17)), Err(None)));
}

#[test]
fn active_queries_cannot_publish_after_replacement_cancellation_or_delete() {
    let generation = Arc::new(AtomicU64::new(1));
    let delete = generation.clone();
    let (wake, woken) = mpsc::channel();
    let (started, active) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let caller = thread::current().id();
    let (handle, worker) = SearchWorker::spawn(
        move || wake.send(()).unwrap(),
        move || generation.load(Ordering::SeqCst),
        move |request| {
            assert_ne!(thread::current().id(), caller);
            started.send(request.token).unwrap();
            proceed.recv_timeout(WAIT).unwrap();
            request.hits()
        },
    );
    let begin = |token| assert_eq!(active.recv_timeout(WAIT).unwrap(), token);
    let submit = |consumer, index, text: &str| {
        handle.submit(consumer, index, VISIBILITY, text.into(), Instant::now())
    };
    let advance = |token| {
        release.send(()).unwrap();
        begin(token);
    };
    let finish = || {
        release.send(()).unwrap();
        woken.recv_timeout(WAIT).unwrap();
    };
    let old = catalog(1, 11, 1);
    begin(submit(Notes, old.clone(), "a"));
    let superseding = submit(Notes, old.clone(), "ab");
    let finder = submit(Finder, old.clone(), "zz");
    advance(superseding);
    assert!(handle.take_current(Notes, || 1).is_none());
    handle.cancel(Notes);
    advance(finder);
    assert!(handle.take_current(Notes, || 1).is_none());
    assert!(woken.try_recv().is_err());
    finish();
    let finder_result = handle.take_current(Finder, || 1).unwrap();
    assert_eq!((finder_result.token, finder_result.hits.len()), (finder, 0));

    begin(submit(Notes, old, "abc"));
    delete.store(2, Ordering::SeqCst);
    let empty = catalog(0, 12, 2);
    let barrier = submit(Finder, empty.clone(), "abc");
    advance(barrier);
    assert!(woken.try_recv().is_err());
    assert!(handle.take_current(Notes, || 2).is_none());
    let replacement = submit(Notes, empty, "abc");
    finish();
    begin(replacement);
    assert!(handle.take_current(Finder, || 3).is_none());
    finish();
    let delivered = handle.take_current(Notes, || 2).unwrap();
    assert_eq!((delivered.token, delivered.hits.len()), (replacement, 0));

    begin(submit(Notes, catalog(1, 13, 2), "a"));
    drop(handle);
    release.send(()).unwrap();
    worker.join().unwrap();
    assert_eq!(woken.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn enqueue_p95_for_2000_meetings() {
    let index = catalog(2_000, 1, crate::core::mutation_generation());
    let handle = SearchWorker::start(|| {});
    let mut timings = Vec::with_capacity(2_000);
    for text in ["a", "ab", "abc"].into_iter().cycle().take(2_000) {
        let text = text.to_owned();
        let start = Instant::now();
        handle.submit(Notes, index.clone(), VISIBILITY, text, start);
        timings.push(start.elapsed());
    }
    timings.sort_unstable();
    println!("enqueue {} samples p95={:?}", timings.len(), timings[1899]);
}

#[test]
fn finder_caps_each_source_independently() {
    use crate::core::{Todo, build_tasks};
    let catalog: Vec<_> = (0..8)
        .map(|i| {
            let mut m = super::super::index_tests::meeting(
                &i.to_string(),
                "Northwind",
                "",
                "Northwind",
                "Northwind",
                "Northwind",
            );
            m.summary.todo.push(Todo {
                task: "Northwind".into(),
                id: i.to_string(),
                ..Default::default()
            });
            m
        })
        .collect();
    let tasks = build_tasks(
        &catalog,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        &Default::default(),
    );
    let (tx, rx) = mpsc::channel();
    let (worker, thread) = SearchWorker::spawn(move || tx.send(()).unwrap(), || 1, Request::hits);
    let version = SearchIndexVersion {
        catalog_epoch: 1,
        mutation_generation: 1,
        visibility_generation: 0,
    };
    let index = Arc::new(SearchIndex::from_meetings(Arc::new(catalog), version));
    worker.finder(index.clone(), Default::default(), "missing".into());
    let token = worker.finder(index, Arc::new(tasks), "Northwind".into());
    rx.recv_timeout(WAIT).unwrap();
    let result = worker.take_current(Finder, || 1).unwrap();
    assert_eq!(result.token, token);
    assert_eq!(result.hits.len(), 6);
    assert_eq!(result.groups.transcript.len(), 4);
    assert_eq!(result.groups.notes.len(), 4);
    assert_eq!(result.groups.tasks.len(), 4);
    drop(worker);
    thread.join().unwrap();
}
