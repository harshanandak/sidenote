//! UI frame diagnostics via rune-perf: `logs/perf/perf.json` snapshots and
//! `perf.log` anomaly lines under the state directory, written by the
//! recorder's own bounded background writer. Recording is a nonblocking
//! queue send on the UI thread; an idle app renders no frames and wakes
//! nothing.
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

#[cfg(test)]
pub(crate) const SLOW_MS: f64 = 1000.0 / 60.0;

pub(crate) fn perf_dir() -> PathBuf {
    perf_dir_in(&sidenote::core::state_dir())
}
fn perf_dir_in(state: &Path) -> PathBuf {
    state.join("logs").join("perf")
}

fn window_id(name: Option<&str>) -> u64 {
    match name {
        None | Some("main") => 1,
        Some(name) => {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for byte in name.bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            if hash == 0 { 1 } else { hash }
        }
    }
}

fn outcome(outcome: rune::FrameOutcome) -> rune_perf::Outcome {
    match outcome {
        rune::FrameOutcome::Drawn => rune_perf::Outcome::Drawn,
        rune::FrameOutcome::Unchanged => rune_perf::Outcome::Unchanged,
        _ => rune_perf::Outcome::Skipped,
    }
}

fn sample(
    window: u64,
    seq: u64,
    outcome: rune_perf::Outcome,
    update_ms: Option<f64>,
    encode_ms: Option<f64>,
    input_to_frame_ms: Option<f64>,
    allocated_bytes: Option<u64>,
) -> rune_perf::Frame {
    rune_perf::Frame::new(window, seq, outcome)
        .update_ms(update_ms)
        .render_ms(encode_ms)
        .input_to_frame_ms(input_to_frame_ms)
        .allocated_bytes(allocated_bytes)
}

#[derive(Default)]
struct Input {
    pending: Option<Instant>,
    seen: Option<Instant>,
}

/// Oldest unmatched input wins; only a drawn frame consumes it, and input
/// already consumed is never attributed twice.
fn take_input_ms(
    input: &mut Input,
    last: Option<Instant>,
    at: Instant,
    drawn: bool,
) -> Option<f64> {
    if let Some(last) = last
        && Some(last) != input.seen
    {
        input.seen = Some(last);
        if input.pending.is_none_or(|pending| last < pending) {
            input.pending = Some(last);
        }
    }
    if !drawn {
        return None;
    }
    let pending = input.pending.take()?;
    if let Some(seen) = input.seen
        && seen > pending
    {
        input.pending = Some(seen);
    }
    Some(at.saturating_duration_since(pending).as_secs_f64() * 1000.0)
}

pub(crate) struct Perf {
    recorder: Option<rune_perf::Recorder>,
    input: Input,
}

impl Perf {
    pub(crate) fn start() -> Self {
        Self::for_dir(perf_dir())
    }
    fn for_dir(directory: PathBuf) -> Self {
        let recorder = rune_perf::Recorder::start(
            rune_perf::Config::new(directory, "Sidenote").build(sidenote::updates::VERSION),
        )
        .ok();
        Self {
            recorder,
            input: Input::default(),
        }
    }
    pub(crate) fn record(&mut self, frame: &rune::FrameEncoded) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        let drawn = frame.outcome() == rune::FrameOutcome::Drawn;
        let input = take_input_ms(&mut self.input, rune::last_input(), frame.at(), drawn);
        recorder.record(sample(
            window_id(frame.window()),
            frame.seq(),
            outcome(frame.outcome()),
            frame.update_ms(),
            frame.encode_ms(),
            input,
            rune_perf::take_allocated_bytes(),
        ));
    }
    #[cfg(test)]
    fn record_sample(&self, frame: rune_perf::Frame) {
        if let Some(recorder) = &self.recorder {
            recorder.record(frame);
        }
    }
    pub(crate) fn shutdown(&mut self) {
        if let Some(recorder) = self.recorder.take() {
            let _ = recorder.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slow() -> rune_perf::Frame {
        sample(
            1,
            0,
            rune_perf::Outcome::Drawn,
            Some(10.0),
            Some(7.0),
            None,
            None,
        )
    }

    #[test]
    fn perf_dir_is_logs_perf_under_state() {
        let state = Path::new("state");
        assert_eq!(perf_dir_in(state), state.join("logs/perf"));
    }

    #[test]
    fn windows_map_to_stable_small_ids() {
        assert_eq!(window_id(None), window_id(Some("main")));
        assert_ne!(window_id(Some("main")), window_id(Some("other")));
        assert_eq!(window_id(Some("other")), window_id(Some("other")));
        assert_ne!(window_id(Some("other")), 0);
    }

    #[test]
    fn slow_frame_threshold_is_one_sixtieth() {
        assert!((slow().work_ms().unwrap() - 17.0).abs() < f64::EPSILON);
        assert!(slow().work_ms().unwrap() >= SLOW_MS);
        let fast = sample(
            1,
            0,
            rune_perf::Outcome::Drawn,
            Some(2.0),
            Some(1.0),
            None,
            None,
        );
        assert!(fast.work_ms().unwrap() < SLOW_MS);
        let untimed = sample(1, 0, rune_perf::Outcome::Unchanged, None, None, None, None);
        assert_eq!(untimed.work_ms(), None);
    }

    #[test]
    fn input_is_consumed_once_by_the_next_drawn_frame() {
        let mut input = Input::default();
        let t0 = Instant::now();
        assert_eq!(take_input_ms(&mut input, Some(t0), t0, false), None);
        let drawn_ms = take_input_ms(
            &mut input,
            Some(t0),
            t0 + std::time::Duration::from_millis(5),
            true,
        )
        .unwrap();
        assert!((drawn_ms - 5.0).abs() < 0.001, "{drawn_ms}");
        assert_eq!(
            take_input_ms(
                &mut input,
                Some(t0),
                t0 + std::time::Duration::from_millis(9),
                true
            ),
            None
        );
        let t1 = t0 + std::time::Duration::from_millis(10);
        let next_ms = take_input_ms(
            &mut input,
            Some(t1),
            t1 + std::time::Duration::from_millis(2),
            true,
        )
        .unwrap();
        assert!((next_ms - 2.0).abs() < 0.001, "{next_ms}");
    }

    /// The writer creates and locks its directory on its own thread; a
    /// shutdown before it starts cancels the run, so the test waits for the
    /// lock before shutting down.
    #[test]
    fn recorder_writes_bounded_perf_files() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("logs/perf");
        let mut perf = Perf::for_dir(directory.clone());
        for seq in 0..3 {
            perf.record_sample(sample(
                1,
                seq,
                rune_perf::Outcome::Drawn,
                Some(10.0),
                Some(7.0),
                Some(3.0),
                None,
            ));
        }
        let lock_path = directory.join(".perf.lock");
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&lock_path)
                && file.try_lock().is_err()
            {
                break;
            }
            assert!(Instant::now() < deadline, "writer never acquired its lock");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        perf.shutdown();
        let snapshot = directory.join("perf.json");
        let bytes = std::fs::read(&snapshot).unwrap();
        assert!(!bytes.is_empty() && bytes.len() <= 256 * 1024);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["app"], "Sidenote");
        assert_eq!(value["frames"]["work_ms"]["p95"], 17.0);
        assert_eq!(value["frames"]["input_to_frame_ms"]["p95"], 3.0);
        let log = directory.join("perf.log");
        let log_bytes = std::fs::read(&log).unwrap();
        assert!(!log_bytes.is_empty() && log_bytes.len() <= 4 * 1024 * 1024);
    }
}
