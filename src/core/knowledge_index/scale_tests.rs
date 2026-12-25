//! Synthetic scale check. Prints latency and size; run with `--nocapture` to record them.
use super::*;
use std::time::Instant;

const LINES: &[&str] = &[
    "[00:00:01] Speaker (A): we should finalise the roadmap before the launch review",
    "[00:00:09] Speaker (B): సమావేశంలో బడ్జెట్ గురించి చర్చించాము, తదుపరి సమీక్ష సోమవారం",
    "[00:00:17] Speaker (C): बैठक में बजट पर चर्चा हुई और अगली समीक्षा सोमवार को होगी",
    "[00:00:25] Speaker (A): hiring for the design team is blocked on the budget",
    "[00:00:33] Speaker (B): let us move the customer demo to next Thursday",
];

/// Builds meetings with about 8 KiB of transcript each.
fn corpus(n: usize) -> Vec<Source> {
    (0..n)
        .map(|i| {
            let mut transcript = String::new();
            for line in 0..60 {
                transcript.push_str(LINES[(i + line) % LINES.len()]);
                transcript.push('\n');
            }
            transcript.push_str(&format!("[00:09:59] Speaker (A): marker-{i:05} closes\n"));
            let mut s = Source {
                kind: Kind::Meeting,
                key: format!("{}-1", 1_000_000 + i),
                recorder: "local".into(),
                revision: String::new(),
                parent: String::new(),
                position: i as i64,
                started: Some(1_700_000_000 - i as i64 * 3600),
                title: format!("Weekly sync {i}"),
                payload: format!("{{\"metadata\":{{\"id\":\"{i}\"}}}}"),
                fields: vec![
                    ("title".into(), format!("Weekly sync {i}")),
                    (
                        "summary".into(),
                        "Roadmap, budget and hiring. Next review Monday.".into(),
                    ),
                    ("notes".into(), format!("typed note {i}")),
                    ("transcript".into(), transcript),
                ],
            };
            s.revision = s.content_revision();
            s
        })
        .collect()
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn run(n: usize) {
    let dir = tempfile::tempdir().unwrap();
    let path = KnowledgeIndex::path_in(dir.path());
    let lock = RefreshLock::acquire(&path).unwrap();
    let mut index = KnowledgeIndex::open(&path, &lock).unwrap();
    let mut sources = corpus(n);

    let t = Instant::now();
    let full = index
        .sync(&[Kind::Meeting], sources.iter().map(Ok))
        .unwrap();
    let full_ms = ms(t);
    assert_eq!(full.inserted, n);

    let t = Instant::now();
    let noop = index
        .sync(&[Kind::Meeting], sources.iter().map(Ok))
        .unwrap();
    let noop_ms = ms(t);
    assert_eq!(noop.unchanged, n);

    sources[n / 2].fields[2].1 = "edited note".into();
    sources[n / 2].revision = sources[n / 2].content_revision();
    let t = Instant::now();
    let one = index
        .sync(&[Kind::Meeting], sources.iter().map(Ok))
        .unwrap();
    let one_ms = ms(t);
    assert_eq!((one.updated, one.unchanged), (1, n - 1));

    let time = |query: &str, expect: usize| {
        let t = Instant::now();
        let hits = index.search(query, &[Kind::Meeting]).unwrap();
        let elapsed = ms(t);
        assert_eq!(hits.len(), expect, "{query}");
        elapsed
    };
    let rare = time(&format!("marker-{:05}", n / 3), 1);
    let common = time("roadmap", n);
    let telugu = time("బడ్జెట్", n);
    let hindi = time("समीक्षा", n);
    let short = time("zz", 0);
    let short_hit = time("బడ", n);

    let t = Instant::now();
    assert_eq!(index.list(Kind::Meeting).unwrap().len(), n);
    let list_ms = ms(t);
    let t = Instant::now();
    let key = &sources[n - 1].key;
    let text = index
        .field(Kind::Meeting, key, "local", "transcript")
        .unwrap()
        .unwrap();
    let slice_ms = ms(t);
    assert!(text.contains(&format!("marker-{:05}", n - 1)));

    index.checkpoint().unwrap();
    let source_bytes: usize = sources
        .iter()
        .flat_map(|s| s.fields.iter().map(|f| f.1.len()))
        .sum();
    eprintln!(
        "knowledge-index n={n} source_text={:.1}MiB db={:.1}MiB | full_sync={full_ms:.0}ms \
         noop_sync={noop_ms:.0}ms one_changed={one_ms:.0}ms | search rare={rare:.1}ms \
         common={common:.1}ms telugu={telugu:.1}ms hindi={hindi:.1}ms short_miss={short:.1}ms \
         short_hit={short_hit:.1}ms | list={list_ms:.1}ms transcript_slice={slice_ms:.2}ms",
        source_bytes as f64 / 1048576.0,
        index.disk_bytes() as f64 / 1048576.0,
    );
}

#[test]
fn synthetic_scale_100_meetings() {
    run(100);
}

#[test]
fn synthetic_scale_1000_meetings() {
    run(1000);
}

#[test]
#[ignore]
fn tenwh_probe_c4() {
    for n in [100, 2000] {
        let roots = catalog::Roots::current();
        for p in [&roots.state, &roots.meetings, &roots.peers] {
            std::fs::create_dir_all(p).unwrap();
        }
        for i in 0..n {
            let dir = roots
                .meetings
                .join(format!("{}-1", 1700000000000u64 + i as u64));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("manifest.json"),
                r#"{"status":"complete","created_at_ms":1700000000000,"title":"Synthetic"}"#,
            )
            .unwrap();
            std::fs::write(dir.join("english-transcript.md"), LINES.join("\n")).unwrap();
            std::fs::write(dir.join("english-summary.json"), "{}").unwrap();
        }
        assert_eq!(crate::core::scan().0.len(), n);
        let read = || crate::core::agent_tools::indexed(|v| Ok(v.refreshed)).unwrap();
        assert!(read());
        crate::bench_alloc::measure("C4", &format!("unchanged-{n}"), || assert!(!read()));
        let mut samples = crate::bench_alloc::Samples::default();
        for i in 1..=5 {
            use std::io::Write;
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(roots.state.join("sidenote.log"))
                .unwrap();
            writeln!(log, "entry {i}").unwrap();
            drop(log);
            assert_eq!(
                samples.time(read),
                std::env::var("TENWH_PHASE").unwrap() == "before"
            );
        }
        samples.report("C4", &format!("log-rebuild-{n}"));
    }
}
