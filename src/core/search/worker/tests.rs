use super::{Consumer::*, *};
use crate::core::Meeting;
use std::sync::atomic::{AtomicU64, Ordering};

const WAIT: Duration = Duration::from_secs(10);
const VISIBILITY: VisibilityToken = VisibilityToken(52);

fn catalog(count: usize, epoch: u64, generation: u64) -> Arc<SearchIndex> {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("100-1");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
    let mut fixture = Meeting::load_pending(&folder).unwrap();
    fixture.title = "Synthetic abc".into();
    fixture.search = "synthetic abc".into();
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
        signal: Arc::new(signal),
        lanes: Default::default(),
    };
    let index = catalog(8, 11, 0);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let submit = |consumer, text: &str, ms| {
        handle.submit_at(consumer, index.clone(), VISIBILITY, text.into(), at(ms))
    };
    let finder = submit(Finder, "a", 0);
    submit(Notes, "a", 0);
    submit(Notes, "ab", 1);
    let notes = submit(Notes, "abc", 2);
    assert_eq!((finder.sequence, notes.sequence), (1, 3));
    assert_eq!(rx.try_iter().count(), 1);
    let mut lanes = handle.lanes.lock().unwrap();
    assert!(matches!(next(&mut lanes, at(14)), Err(Some(_))));
    let first = next(&mut lanes, at(15)).unwrap();
    assert_eq!(first.token, finder);
    assert_eq!(first.hits().len(), 6);
    assert!(matches!(next(&mut lanes, at(16)), Err(Some(_))));
    let last = next(&mut lanes, at(17)).unwrap();
    assert_eq!(last.token, notes);
    assert_eq!(last.text, "abc");
    assert_eq!(last.hits().len(), 8);
    assert!(matches!(next(&mut lanes, at(17)), Err(None)));
}

#[test]
fn active_queries_cannot_publish_after_replacement_cancellation_or_delete() {
    let generation = Arc::new(AtomicU64::new(1));
    let delete = generation.clone();
    let load = move || generation.load(Ordering::SeqCst);
    let (wake, woken) = mpsc::channel();
    let (started, active) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let (handle, worker) = SearchWorker::spawn(
        move || wake.send(()).unwrap(),
        load,
        move |request| {
            started
                .send((request.token, thread::current().id()))
                .unwrap();
            proceed.recv_timeout(WAIT).unwrap();
            request.hits()
        },
    );
    let begin = |token| {
        let (active_token, worker_thread) = active.recv_timeout(WAIT).unwrap();
        assert_eq!(active_token, token);
        assert_ne!(worker_thread, thread::current().id());
    };
    let submit =
        |consumer, index, text: &str| handle.submit(consumer, index, VISIBILITY, text.into());
    let old = catalog(1, 11, 1);
    begin(submit(Notes, old.clone(), "a"));
    let superseding = submit(Notes, old.clone(), "ab");
    let finder = submit(Finder, old.clone(), "zz");
    release.send(()).unwrap();
    begin(superseding);
    assert!(handle.take_current(Notes, || 1).is_none());
    handle.cancel(Notes);
    release.send(()).unwrap();
    begin(finder);
    assert!(handle.take_current(Notes, || 1).is_none());
    assert!(woken.try_recv().is_err());
    release.send(()).unwrap();
    woken.recv_timeout(WAIT).unwrap();
    let finder_result = handle.take_current(Finder, || 1).unwrap();
    assert_eq!(finder_result.token, finder);
    assert!(finder_result.hits.is_empty());

    begin(submit(Notes, old, "abc"));
    delete.store(2, Ordering::SeqCst);
    let empty = catalog(0, 12, 2);
    let barrier = submit(Finder, empty.clone(), "abc");
    release.send(()).unwrap();
    begin(barrier);
    assert!(woken.try_recv().is_err());
    assert!(handle.take_current(Notes, || 2).is_none());
    let replacement = submit(Notes, empty, "abc");
    release.send(()).unwrap();
    woken.recv_timeout(WAIT).unwrap();
    begin(replacement);
    assert!(handle.take_current(Finder, || 3).is_none());
    release.send(()).unwrap();
    woken.recv_timeout(WAIT).unwrap();
    let delivered = handle.take_current(Notes, || 2).unwrap();
    assert_eq!(delivered.token, replacement);
    assert!(delivered.hits.is_empty());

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
    let mut timings: Vec<_> = (0..2_000)
        .map(|i| {
            let text = ["a", "ab", "abc"][i % 3].to_string();
            let start = Instant::now();
            handle.submit(Notes, index.clone(), VISIBILITY, text);
            start.elapsed()
        })
        .collect();
    timings.sort_unstable();
    println!("enqueue {} samples p95={:?}", timings.len(), timings[1899]);
}
