use super::{Data, Options, core};
use sidenote::core::file_reads::r2::row;
use std::{cell::RefCell, fs, time::Instant};
type Sample = [u64; 6];
thread_local! {static PARTS:RefCell<Vec<(&'static str,Sample)>>=const{RefCell::new(Vec::new())};}
fn diff(a: Sample, b: Sample) -> Sample {
    std::array::from_fn(|i| a[i] - b[i])
}
pub(super) struct Timer(Instant, Sample);
impl Timer {
    pub(super) fn new() -> Self {
        Self(Instant::now(), row(0))
    }
    pub(super) fn mark(&mut self, name: &'static str) {
        let mut d = diff(row(0), self.1);
        d[0] = self.0.elapsed().as_nanos() as u64;
        PARTS.with(|v| v.borrow_mut().push((name, d)));
        *self = Self::new();
    }
}
#[test]
#[ignore]
fn tenwh_probe_r2() {
    crate::test_paths::isolate();
    let state = core::state_dir();
    let root = core::meetings_dir();
    let store = core::StateStore::default();
    let captures = state.join("captures");
    let raw=concat!(r#"{"start_ms":1000,"end_ms":2000,"speaker":"Narrator","text":"Synthetic planning and review for the next interval."}"#,"\n").repeat(400);
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("projects.json"), r#"{"projects":["Planning"]}"#).unwrap();
    for i in 0..178 {
        let id = format!("{}-1", 1700000000000u64 + i);
        let dir = root.join(&id);
        fs::create_dir_all(&dir).unwrap();
        let capture = captures.join(format!("{id}.scrawl"));
        fs::create_dir_all(&capture).unwrap();
        fs::write(
            capture.join("scrawl.json"),
            serde_json::json!({"id":id,"createdAtMs":1700000000000i64,"note":"Planning"})
                .to_string(),
        )
        .unwrap();
        fs::write(dir.join("manifest.json"),serde_json::json!({"status":"complete","created_at_ms":1700000000000u64+i,"duration_ms":1800000,"title":"Planning","speakers":[{"id":"Narrator","name":"Casey"}]}).to_string()).unwrap();
        fs::write(dir.join("english-summary.json"),r#"{"title":"Planning","people":["Casey","Sam"],"context":["Review weekly targets and confirm delivery."]}"#).unwrap();
        fs::write(dir.join("notes.md"), "Review weekly targets.").unwrap();
        fs::write(
            dir.join("speaker-labels.json"),
            r#"{"schema":3,"names":{"Narrator":"Casey"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("tasks.json"),
            r#"{"meeting_project":"Planning","tasks":[]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("english-transcript.md"),
            "[00:00:01] Narrator (English): Synthetic planning and review for the next interval.\n"
                .repeat(400),
        )
        .unwrap();
        fs::write(dir.join("transcript.ndjson"), &raw).unwrap();
        store.set_tick(&id, "Review targets", true).unwrap();
        core::notes::seed_r2(&state, &dir, &id);
    }
    for pass in 0..4 {
        let before: [Sample; 8] = std::array::from_fn(row);
        let mut all = Timer::new();
        let data = Data::read_in(Options::default(), std::slice::from_ref(&captures));
        all.mark("whole");
        let after: [Sample; 8] = std::array::from_fn(row);
        assert_eq!(data.meetings.len(), 178, "{:?}", data.errors);
        assert_eq!(data.pipeline.len(), 178);
        assert!(data.meetings.iter().all(|m| {
            data.saved
                .get(&m.id)
                .is_some_and(|s| s.checked.contains("Review targets"))
        }));
        let mut parts = PARTS.with(|v| std::mem::take(&mut *v.borrow_mut()));
        for (i, key) in [
            "guard",
            "summary_draft",
            "manifest_title",
            "english",
            "freshness",
            "speakers",
            "parse_routed",
        ]
        .iter()
        .enumerate()
        {
            let d = diff(after[i + 1], before[i + 1]);
            parts.push((*key, d));
        }
        for (name, d) in parts {
            println!(
                "R2_SAMPLE {pass} {name} {} {} {} {} {} {}",
                d[0], d[1], d[2], d[3], d[4], d[5]
            );
        }
    }
}
