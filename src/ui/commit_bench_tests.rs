//! Headless per-frame commit cost for long views (Wave 5b lane `commit`).
//!
//! Builds the Meetings list (500 meetings), a Meeting transcript (2,000
//! segments) and an Ask thread (200 messages) with fixture data through the
//! real app view, then reports commit time and allocated bytes per frame for
//! a steady no-op frame, a forced rebuild (`invalidate`), a one-row wheel
//! scroll and a one-page wheel scroll. Rune's frame log fills the same role
//! for live windows (`RUNE_FRAME_LOG`); headless, `Runtime::frame` plus the
//! test counting allocator (`crate::bench_alloc` in `main.rs`) give the same
//! numbers without a window.
//!
//! Prints `commit-bench <view> <mode> p50=..ms p95=..ms kb=.. commits=..` per
//! scenario. Asserts are generous upper bounds only: they guard against a
//! regression to building whole lists, not against machine noise.

use super::{State, isolated_process, meeting};
use rune::{Env, Runtime};
use sidenote::core::{Line, Meeting, Message};
use std::cell::RefCell;
use std::time::Instant;

thread_local! {
    static RESULTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

const WIDTH: f32 = 1320.0;
const HEIGHT: f32 = 820.0;
const N: usize = 30;

fn synthetic(id: &str, title: &str, started: Option<chrono::DateTime<chrono::Local>>) -> Meeting {
    Meeting {
        folder: std::path::PathBuf::from(format!("synthetic/{id}")),
        device: None,
        id: id.into(),
        title: title.into(),
        diary_title: String::new(),
        summary: sidenote::core::Summary {
            title: title.into(),
            kind: "Team meeting".into(),
            people: vec!["Ada Lovelace".into(), "Boris Becker".into()],
            context: vec!["A short context line for the row.".into()],
            ..Default::default()
        },
        summary_raw: "{}".into(),
        draft_raw: String::new(),
        transcript_raw: String::new(),
        routed: None,
        routed_revision: String::new(),
        summary_language: None,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines: Default::default(),
        started,
        minutes: Some(42),
        export_path: None,
        tags: Vec::new(),
        search: title.to_lowercase(),
    }
}

fn meetings_state(n: usize) -> State {
    super::hex::SKIP_INSTALL_DETECT.replace(true);
    let today = chrono::Local::now().date_naive();
    let mut meetings = Vec::with_capacity(n);
    for i in 0..n {
        // Spread over ~100 days so the list has many day groups.
        let day = today - chrono::Days::new((i / 5) as u64);
        let started = day
            .and_hms_opt(9 + (i % 8) as u32, (i % 60) as u32, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .single();
        let mut m = synthetic(
            &format!("179395560{:04}-{}", 1000 + i, i % 7 + 1),
            &format!("Invented meeting number {i} about the roadmap"),
            started,
        );
        m.id = format!("179395560{:04}-1", i);
        meetings.push(m);
    }
    let mut s = State::new();
    s.hex_open = false;
    s.go_meetings();
    s.meetings = meetings;
    s.refresh_list();
    s
}

fn meeting_state(n: usize) -> State {
    let mut s = meetings_state(3);
    let lines: Vec<Line> = (0..n)
        .map(|i| Line {
            at: format!("{:02}:{:02}:{:02}", 1 + i / 3600, i / 60 % 60, i % 60),
            seconds: Some(i as u64 * 4),
            who: ["Guide", "Mapper"][i % 2].into(),
            language: "English".into(),
            text: format!(
                "Atlas fragment about the survey plan, part {i}, with enough words to wrap."
            ),
        })
        .collect();
    s.meetings[0].lines = lines.into();
    let id = s.meetings[0].id.clone();
    s.selected = Some(id);
    s.meeting_tab = meeting::Tab::Transcript;
    s
}

fn ask_state(n: usize) -> State {
    let mut s = meetings_state(50);
    let long = "The survey covered the northern ridge and the harbour steps, with notes on [00:42] and the long cartography appendix repeated for length. ".repeat(3);
    s.saved.messages = (0..n)
        .map(|i| Message {
            role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
            text: if i % 2 == 0 {
                format!("What did we decide about the survey plan in question {i}?\n")
            } else {
                format!("**Answer {i}.** {long} See [01:07] for the detail.")
            },
            runner: Some("claude".into()),
            model: Some("claude-test".into()),
            ..Default::default()
        })
        .collect();
    s.ask_open = true;
    s.question.focused = true;
    s
}

fn percentile(samples: &mut [f64], q: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    let idx = ((samples.len() as f64 - 1.0) * q).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

/// Runs one mode `N` times; returns (p50_ms, p95_ms, kb_per_frame, commits_per_frame).
fn drive(rt: &mut Runtime<State>, mode: &str) -> (f64, f64, f64, f64) {
    let mut samples = Vec::with_capacity(N);
    let commits0 = rt.stats.commits;
    let bytes0 = crate::bench_alloc::allocated_bytes();
    for _ in 0..N {
        match mode {
            "rebuild" => rt.invalidate(),
            "scroll-row" => {
                rt.wheel(WIDTH / 2.0, 300.0, -24.0);
            }
            "scroll-page" => {
                rt.wheel(WIDTH / 2.0, 300.0, -700.0);
            }
            _ => {}
        }
        let start = Instant::now();
        rt.frame(1.0 / 60.0);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let commits = (rt.stats.commits - commits0) as f64 / N as f64;
    let kb = (crate::bench_alloc::allocated_bytes() - bytes0) as f64 / N as f64 / 1024.0;
    let p50 = percentile(&mut samples, 0.5);
    let p95 = percentile(&mut samples, 0.95);
    (p50.min(f64::MAX), p95, kb, commits)
}

fn bench_view(label: &str, state: State, scroll_key: &str) {
    let mut rt = Runtime::new(state, super::view, (WIDTH, HEIGHT), Env::default());
    rt.on_key = Some(super::on_key);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    // Warm-up frames so lazy caches (fonts, markdown parses) are populated.
    for _ in 0..3 {
        rt.invalidate();
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find(scroll_key).is_some() || rt.find("meeting-pane").is_some(),
        "{label}: expected scroll container {scroll_key} to exist"
    );
    for mode in ["steady", "rebuild", "scroll-row", "scroll-page"] {
        let (p50, p95, kb, commits) = drive(&mut rt, mode);
        let line = format!(
            "commit-bench {label} {mode} p50={p50:.3}ms p95={p95:.3}ms kb_per_frame={kb:.1} commits_per_frame={commits:.2}"
        );
        eprintln!("{line}");
        RESULTS.with(|r| r.borrow_mut().push(line));
        // Generous bounds: a whole-list rebuild on this box is tens of ms and
        // hundreds of KB, so these only trip on a real regression.
        assert!(
            p95 < 600.0,
            "{label} {mode} p95 {p95:.1}ms blew the generous bound"
        );
        assert!(kb < 32_768.0, "{label} {mode} allocated {kb:.0} KB/frame");
    }
}

#[test]
fn commit_cost_long_views() {
    if isolated_process::run(
        "SIDENOTE_COMMIT_BENCH_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();

    bench_view("meetings-500", meetings_state(500), "list-scroll");
    bench_view("transcript-2000", meeting_state(2_000), "meeting-scroll");
    bench_view("ask-200", ask_state(200), "thread-scroll");

    // The isolated-process parent swallows child output on success; leave the
    // numbers in a file so they can be read after the run.
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-storage/commit-bench.txt");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let text = RESULTS.with(|r| r.borrow().join("\n"));
    std::fs::write(&out, format!("{text}\n")).unwrap();

    isolated_process::acknowledge_pass();
}
