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
        source_device_id: None,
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
        interrupted: false,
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

/// Warms lazy caches (fonts, markdown parses), then asserts generous
/// per-frame bounds that only trip on a real regression.
fn bench_view(label: &str, state: State, scroll_key: &str) {
    let mut rt = Runtime::new(state, super::view, (WIDTH, HEIGHT), Env::default());
    rt.on_key = Some(super::on_key);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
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
        assert!(
            p95 < 600.0,
            "{label} {mode} p95 {p95:.1}ms blew the generous bound"
        );
        assert!(kb < 32_768.0, "{label} {mode} allocated {kb:.0} KB/frame");
    }
}

/// Leaves the bench numbers in a file because the isolated-process parent
/// swallows child output on success.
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

    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-storage/commit-bench.txt");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let text = RESULTS.with(|r| r.borrow().join("\n"));
    std::fs::write(&out, format!("{text}\n")).unwrap();

    isolated_process::acknowledge_pass();
}

use crate::bench_alloc::{Samples, measure};
use sidenote::core;
use std::fs;

pub(super) fn seed(n: usize, bytes: usize) {
    for i in 0..n {
        let dir = core::meetings_dir().join(format!("{}-1", 1700000000000u64 + i as u64));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("manifest.json"),
            r#"{"status":"complete","created_at_ms":1700000000000,"title":"Synthetic"}"#,
        )
        .unwrap();
        let line =
            "[00:00:01] Narrator (English): Synthetic planning and review for the next interval.\n";
        let size = if i == 0 {
            bytes * 10
        } else {
            bytes - bytes * 9 / (n - 1)
        };
        let mut raw = line.repeat(size / line.len());
        raw.push_str(if i % 5 == 0 {
            "[00:01:00] Speaker (English): xyz\n"
        } else {
            "[00:01:00] Speaker (English): z\n"
        });
        fs::write(dir.join("english-transcript.md"), raw).unwrap();
    }
}

#[test]
#[ignore]
fn tenwh_probe_c2() {
    for (n, bytes) in [(80, 56250), (100, 50000), (2000, 4000)] {
        let mut s = meetings_state(n);
        seed(n, bytes);
        s.meetings = core::scan().0;
        assert_eq!(s.meetings.len(), n);
        s.open_finder();
        for (q, count) in [("z", n), ("]", n), ("xyz", n / 5), ("zzzzzzzz", 0)] {
            assert_eq!(core::search(&s.meetings, q).len(), count);
            measure("C2", &format!("core-{n}-{q}"), || {
                core::search(&s.meetings, q)
            });
            s.finder_query.text = q.into();
            measure("C2", &format!("finder-{n}-{q}"), || s.finder_changed());
            s.search.text = q.into();
            measure("C2", &format!("list-{n}-{q}"), || s.refresh_list());
        }
    }
}

fn recognition(meetings: &[Meeting]) {
    use core::recognition::{ActionBand, DecisionKind, RecognitionCache, ScoredSuggestion};
    let mut cache = RecognitionCache::default();
    for m in meetings {
        cache.meetings.insert(
            m.id.clone(),
            vec![ScoredSuggestion {
                decision: DecisionKind::SpeakerTurn,
                target_speaker: Some("Speaker".into()),
                candidate_key: "synthetic".into(),
                candidate_person_id: None,
                candidate_name: None,
                candidate_email: None,
                candidate_org: None,
                score: 80,
                band: ActionBand::Suggest,
                sources: vec![],
                evidence: vec![],
            }],
        );
    }
    cache.save_if_changed(&core::state_dir()).unwrap();
}

#[test]
#[ignore]
fn tenwh_probe_c9() {
    for n in [100, 2000] {
        let mut s = meetings_state(n);
        seed(n, 50000.min(5000000 / n));
        s.meetings = core::scan().0;
        assert_eq!(s.meetings.len(), n);
        recognition(&s.meetings);
        s.selected = Some(
            s.meetings
                .iter()
                .max_by_key(|m| m.transcript_raw.len())
                .unwrap()
                .id
                .clone(),
        );
        let m = s.current().unwrap();
        let path = m.folder.join("english-transcript.md");
        let original = fs::read_to_string(&path).unwrap();
        for hits in [1, 5, 10, 20] {
            let mut raw = original.clone();
            for i in 1..hits {
                raw = raw.replacen("[00:00:01] Narrator", &format!("[00:00:{i:02}] Speaker"), 1);
            }
            fs::write(&path, raw).unwrap();
            s.meetings = core::scan().0;
            assert_eq!(
                s.current()
                    .unwrap()
                    .lines
                    .iter()
                    .filter(|l| l.who == "Speaker")
                    .count(),
                hits
            );
            measure("C9", &format!("suggestions-{n}-turns-{hits}"), || {
                s.refresh_speaker_suggestions()
            });
        }
    }
}

#[test]
#[ignore]
fn tenwh_probe_c10() {
    for n in [100, 2000] {
        let mut times = Samples::default();
        for _ in 0..5 {
            let mut s = meetings_state(n);
            times.time(|| s.open_hex());
        }
        times.report(
            "C10",
            &format!(
                "open-settings-path{}-windows-{n}",
                std::env::split_paths(&std::env::var_os("PATH").unwrap()).count()
            ),
        );
    }
}

#[test]
#[ignore]
fn tenwh_probe_freeze() {
    use super::{Event, refresh};
    crate::test_paths::isolate();
    seed(100, 50000);
    let meetings = core::scan().0;
    assert_eq!(meetings.len(), 100);
    recognition(&meetings);
    let id = meetings
        .iter()
        .max_by_key(|m| m.transcript_raw.len())
        .unwrap()
        .id
        .clone();
    for case in [
        "refresh",
        "select",
        "home",
        "meetings",
        "companies",
        "annotations",
        "tasks",
        "people",
        "team",
        "projects",
        "project",
        "chats",
        "memory",
        "check",
        "settings",
        "ask",
        "finder-raw",
        "list-raw",
        "finder",
        "list",
        "select-5-turns",
    ] {
        let mut actions = Samples::default();
        let meetings = if case == "select-5-turns" {
            let path = meetings
                .iter()
                .find(|m| m.id == id)
                .unwrap()
                .folder
                .join("english-transcript.md");
            let raw = fs::read_to_string(&path).unwrap();
            fs::write(&path, raw.replacen("Narrator", "Speaker", 4)).unwrap();
            core::scan().0
        } else {
            meetings.clone()
        };
        let mut views = Samples::default();
        for _ in 0..5 {
            let mut s = meetings_state(0);
            s.meetings = meetings.clone();
            s.refresh_list();
            if case == "meetings" {
                s.go_home();
            }
            if case.starts_with("finder") {
                s.open_finder();
                s.finder_query.text = if case.ends_with("raw") { "]" } else { "z" }.into();
            }
            if case.starts_with("list") {
                s.search.text = if case.ends_with("raw") { "]" } else { "z" }.into();
            }
            let event = (case == "refresh").then(|| {
                let options = s.refresh_options();
                let data = Box::new(refresh::Data::read(options));
                s.meetings.clear();
                Event::Refreshed(refresh::Result {
                    options,
                    generation: super::mutation_generation(),
                    data: Some(data),
                })
            });
            actions.time(|| match case {
                "refresh" => s.apply_event(event.unwrap()),
                "select" | "select-5-turns" => s.select(&id, &mut rune::Tx::default()),
                "home" => s.go_home(),
                "meetings" => s.go_meetings(),
                "companies" => s.open_company(None),
                "annotations" => s.open_annotations(),
                "tasks" => s.set_view(super::tasks::View::Tasks),
                "people" => s.open_people(),
                "team" => s.open_team_detail(None),
                "projects" => s.open_projects(),
                "project" => s.open_project_detail(None),
                "chats" => s.open_chats(None),
                "memory" => s.open_memory(),
                "check" => s.open_check(),
                "settings" => s.open_hex(),
                "ask" => s.focus_ask(""),
                "finder" | "finder-raw" => s.finder_changed(),
                "list" | "list-raw" => s.refresh_list(),
                _ => unreachable!(),
            });
            assert_eq!(s.meetings.len(), 100);
            let mut rt = Runtime::new(s, super::view, (WIDTH, HEIGHT), Env::default());
            views.time(|| {
                rt.frame(0.0);
            });
        }
        actions.report("FREEZE", case);
        views.report("FREEZE", &format!("{case}-view"));
    }
}
