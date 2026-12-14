use super::*;
use crate::ui::{hex, isolated_process, theme};
use rune::{Cx, Env, Runtime, text::TextSystem};
use sha2::{Digest, Sha256};
use std::{cell::Cell, time::Instant};

thread_local! {
    pub(super) static BUILDS: Cell<usize> = const { Cell::new(0) };
    pub(super) static KEYS: Cell<usize> = const { Cell::new(0) };
}

fn fixture(n: usize) -> State {
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut s = State::new_in(None, false);
    hex::SKIP_INSTALL_DETECT.set(detect);
    let folder = core::meetings_dir().join("1800000000174-2");
    std::fs::create_dir_all(&folder).unwrap();
    let mut raw = String::new();
    let long = "Cartografía 地図 मानचित्र ".repeat(24);
    for i in 0..n {
        use std::fmt::Write;
        let who = ["Guide", "Mapper"][i % 2];
        let words = if i % 17 == 1 { &long } else { "Atlas fragment" };
        writeln!(
            raw,
            "[{:02}:{:02}:{:02}] {who} (English): {words} {i}",
            1 + i / 3600,
            i / 60 % 60,
            i % 60
        )
        .unwrap();
    }
    std::fs::write(folder.join("english-summary.json"), "{}").unwrap();
    std::fs::write(folder.join("english-transcript.md"), raw).unwrap();
    let meeting = Meeting::load(&folder).unwrap();
    assert_eq!(meeting.lines.len(), n);
    s.meetings = vec![meeting];
    s
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let rows = transcript_rows(s, &s.meetings[0], theme::palette(false)).0;
    scroll(rows, "transcript-scroll")
}

#[test]
fn long_transcript_mounts_only_the_viewport_and_overscan() {
    if isolated_process::run(
        "SIDENOTE_VIRTUAL_TRANSCRIPT_TEST",
        std::thread::current().name().unwrap(),
        |_| {},
    ) {
        return;
    }
    crate::test_paths::isolate();
    for (width, scale) in [(1320.0, 1.0), (1320.0, 1.25), (390.0, 1.0), (390.0, 1.25)] {
        let mut first_builds = None;
        for n in [1_000, 10_000] {
            let s = fixture(n);
            s.app_w.set(width);
            let digest = ::hex::encode(Sha256::digest(&s.meetings[0].transcript_raw));
            let mut rt = Runtime::with_text(
                s,
                view,
                (width, 820.0),
                Env::new(false, scale),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            BUILDS.set(0);
            let start = Instant::now();
            rt.frame(0.0);
            let first_ms = start.elapsed().as_secs_f64() * 1000.0;
            let built = BUILDS.get();
            assert!((1..=200).contains(&built), "built {built} transcript rows");
            assert_eq!(*first_builds.get_or_insert(built), built);
            let rows: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("line-")))
                .collect();
            let mounted = rows.len();
            assert!((1..=200).contains(&mounted));
            assert!(
                rows.windows(2)
                    .all(|r| r[0].rect[1] + r[0].rect[3] <= r[1].rect[1] + 1.0)
            );
            assert!(rt.find(&format!("line-{}", n - 1)).is_none());
            let mut samples = [[0.0; 300]; 2];
            for (mode, series) in samples.iter_mut().enumerate() {
                for ms in series {
                    if mode == 0 {
                        BUILDS.set(0);
                        KEYS.set(0);
                        rt.invalidate();
                    } else {
                        rt.wheel(width / 2.0, 300.0, -18.0);
                    }
                    let start = Instant::now();
                    rt.frame(1.0 / 60.0);
                    *ms = start.elapsed().as_secs_f64() * 1000.0;
                    if mode == 0 {
                        assert!(BUILDS.get() <= 200);
                        assert_eq!(KEYS.get(), 0);
                    }
                }
            }
            for series in &mut samples {
                series.sort_by(f64::total_cmp);
            }
            let slow = samples[1].iter().filter(|&&ms| ms > 33.3).count();
            eprintln!(
                "{n} rows width={width} scale={scale} sha256={digest} mounted={mounted} builders={built} first={first_ms:.2}ms warm_p95={:.2}ms scroll_p95={:.2}ms scroll>33.3ms={slow} n=300 each",
                samples[0][284], samples[1][284]
            );
            let tail = format!("line-{}", n - 1);
            rt.update(|s, tx| {
                s.highlight = Some(n - 1);
                tx.scroll_center_in_instant(
                    "transcript-scroll",
                    format!("{tail}/transcript-words"),
                );
            });
            rt.frame(0.0);
            assert!(rt.find(&tail).is_some(), "{tail} did not mount");
        }
    }
    isolated_process::acknowledge_pass();
}
