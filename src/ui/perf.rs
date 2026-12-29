//! UI frame diagnostics via rune-perf: `logs/perf/perf.json` snapshots and
//! `perf.log` anomaly lines under the state directory, written by the
//! recorder's own bounded background writer. Recording is a nonblocking
//! queue send on the UI thread; an idle app renders no frames and wakes
//! nothing.
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use super::{Event, RefreshedStage};
use std::{cell::Cell, time::Duration};

macro_rules! sources {
    ($($base:ident = $b:literal),+; $($event:ident = $e:literal),+; $($step:ident = $s:literal),+) => {
        /// Stable diagnostic codes. Never renumber or reuse a value.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u64)]
        pub(super) enum Source { $($base = $b,)+ $($event = $e,)+ $($step = $s,)+ }
        pub(super) fn event(event: &Event) -> Part {
            part(match event { $(Event::$event { .. } => Source::$event,)+ })
        }
        pub(super) fn stage(step: RefreshedStage, at: Instant) {
            checkpoint(match step { $(RefreshedStage::$step => Source::$step,)+ }, at);
        }
        #[cfg(test)]
        const CODES: &[Source] = &[$(Source::$base,)+ $(Source::$event,)+ $(Source::$step,)+];
    };
}
sources! {
    Other = 1, View = 2, Speakers = 3;
    DeferredInit = 4, StoresRecovered = 5, RecordingsRecovered = 6,
    CloudModels = 7, RelayPair = 8, Settled = 9,
    MemoryBulkDone = 10, MemoryBulkUndone = 11, Annotations = 12,
    AnnotationRecordingAvailable = 13, PersonalNotes = 14, TranscribeAgain = 15,
    AiNotes = 16, MemoryRefreshed = 17, MemoryRewritten = 18,
    Area = 19, ProjectMerge = 20, Edited = 21,
    MeetingRecycle = 22, Update = 23, UpdateFinished = 24,
    ListenerFinished = 25, SummaryWorkerProbed = 26, ListenerStartupStatus = 27,
    ListenerProbed = 28, MigrationPrepared = 29, Hex = 30,
    Models = 31, McpConnected = 32, Import = 33,
    ThemeFile = 34, Refreshed = 35, Progress = 36,
    ChatProgress = 37, InstallAsked = 50;
    Begin = 38, Catalog = 39, Replace = 40,
    List = 41, Profile = 42, Projects = 43,
    Memory = 44, Pipeline = 45, Relay = 46,
    Tasks = 47, PreviewCleared = 48, Snapshot = 49
}

#[derive(Clone, Copy, Default)]
struct Timing {
    cursor: Option<Instant>,
    covered: Duration,
    longest: Option<(Duration, Source)>,
}

thread_local! {
    static TIMING: Cell<Timing> = const { Cell::new(Timing { cursor: None, covered: Duration::ZERO, longest: None }) };
}

/// Save the parent cursor and covered time so dropping a nested part
/// advances its parent past exactly the work already charged.
pub(super) struct Part(Source, Option<Instant>, Duration);

pub(super) fn part(source: Source) -> Part {
    let previous = TIMING.get();
    TIMING.set(Timing {
        cursor: Some(Instant::now()),
        ..previous
    });
    Part(source, previous.cursor, previous.covered)
}

fn checkpoint(source: Source, at: Instant) {
    let mut t = TIMING.get();
    let Some(start) = t.cursor else { return };
    let elapsed = at.saturating_duration_since(start);
    t.covered += elapsed;
    if t.longest.is_none_or(|(best, _)| elapsed > best) {
        t.longest = Some((elapsed, source));
    }
    t.cursor = Some(at);
    TIMING.set(t);
}

impl Drop for Part {
    fn drop(&mut self) {
        self.end(Instant::now());
    }
}

impl Part {
    fn end(&self, at: Instant) {
        checkpoint(self.0, at);
        let mut t = TIMING.get();
        t.cursor = self.1.map(|start| start + (t.covered - self.2));
        TIMING.set(t);
    }
}

fn finish(update_ms: Option<f64>) -> Source {
    let t = TIMING.take();
    let Some((best, source)) = t.longest else {
        return Source::Other;
    };
    if update_ms.unwrap_or_default() > (t.covered + best).as_secs_f64() * 1000.0 {
        Source::Other
    } else {
        source
    }
}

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
        let source = finish(frame.update_ms());
        let Some(recorder) = &self.recorder else {
            return;
        };
        let drawn = frame.outcome() == rune::FrameOutcome::Drawn;
        let input = take_input_ms(&mut self.input, rune::last_input(), frame.at(), drawn);
        recorder.record(
            sample(
                window_id(frame.window()),
                frame.seq(),
                outcome(frame.outcome()),
                frame.update_ms(),
                frame.encode_ms(),
                input,
                rune_perf::take_allocated_bytes(),
            )
            .source(source as u64),
        );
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

    #[test]
    fn stable_unique_codes() {
        let pinned = [
            ("Other", 1),
            ("View", 2),
            ("Speakers", 3),
            ("DeferredInit", 4),
            ("StoresRecovered", 5),
            ("RecordingsRecovered", 6),
            ("CloudModels", 7),
            ("RelayPair", 8),
            ("Settled", 9),
            ("MemoryBulkDone", 10),
            ("MemoryBulkUndone", 11),
            ("Annotations", 12),
            ("AnnotationRecordingAvailable", 13),
            ("PersonalNotes", 14),
            ("TranscribeAgain", 15),
            ("AiNotes", 16),
            ("MemoryRefreshed", 17),
            ("MemoryRewritten", 18),
            ("Area", 19),
            ("ProjectMerge", 20),
            ("Edited", 21),
            ("MeetingRecycle", 22),
            ("Update", 23),
            ("UpdateFinished", 24),
            ("ListenerFinished", 25),
            ("SummaryWorkerProbed", 26),
            ("ListenerStartupStatus", 27),
            ("ListenerProbed", 28),
            ("MigrationPrepared", 29),
            ("Hex", 30),
            ("Models", 31),
            ("McpConnected", 32),
            ("Import", 33),
            ("ThemeFile", 34),
            ("Refreshed", 35),
            ("Progress", 36),
            ("ChatProgress", 37),
            ("InstallAsked", 50),
            ("Begin", 38),
            ("Catalog", 39),
            ("Replace", 40),
            ("List", 41),
            ("Profile", 42),
            ("Projects", 43),
            ("Memory", 44),
            ("Pipeline", 45),
            ("Relay", 46),
            ("Tasks", 47),
            ("PreviewCleared", 48),
            ("Snapshot", 49),
        ];
        assert_eq!(CODES.len(), pinned.len());
        for (index, (&source, (name, number))) in CODES.iter().zip(pinned).enumerate() {
            assert_eq!(format!("{source:?}"), name);
            assert_eq!(source as u64, number);
            assert!(!CODES[..index].contains(&source));
        }
    }

    #[test]
    fn longest_exclusive_part_wins_and_first_wins_ties() {
        let start = Instant::now();
        for (snapshot, speakers, expected) in [
            (6, 4, Source::Snapshot),
            (4, 6, Source::Speakers),
            (5, 5, Source::Snapshot),
        ] {
            TIMING.set(Timing {
                cursor: Some(start),
                ..Timing::default()
            });
            checkpoint(Source::Snapshot, start + Duration::from_millis(snapshot));
            checkpoint(
                Source::Speakers,
                start + Duration::from_millis(snapshot + speakers),
            );
            assert_eq!(finish(Some(12.0)), expected);
            assert_eq!(finish(None), Source::Other);
        }
        TIMING.set(Timing {
            cursor: Some(start),
            ..Timing::default()
        });
        checkpoint(Source::View, start + Duration::from_millis(2));
        assert_eq!(finish(Some(10.0)), Source::Other);
    }

    #[test]
    fn nested_work_is_counted_once_and_skips_reset() {
        let start = Instant::now();
        let outer = std::mem::ManuallyDrop::new(Part(Source::Refreshed, None, Duration::ZERO));
        let inner =
            std::mem::ManuallyDrop::new(Part(Source::Speakers, Some(start), Duration::ZERO));
        TIMING.set(Timing {
            cursor: Some(start + Duration::from_millis(2)),
            ..Timing::default()
        });
        inner.end(start + Duration::from_millis(8));
        outer.end(start + Duration::from_millis(10));
        assert_eq!(TIMING.get().covered, Duration::from_millis(10));
        assert_eq!(finish(None), Source::Speakers);
        assert_eq!(finish(Some(0.0)), Source::Other);
    }

    #[test]
    fn marker_cost() {
        use std::io::Write;
        let start = Instant::now();
        for _ in 0..100_000 {
            drop(std::hint::black_box(part(Source::View)));
        }
        let ns = start.elapsed().as_nanos() / 100_000;
        writeln!(std::io::stderr(), "slow frame marker: {ns} ns/marker").unwrap();
        assert_eq!(finish(None), Source::View);
    }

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
        perf.record_sample(
            sample(
                1,
                99,
                rune_perf::Outcome::Drawn,
                Some(1.0),
                Some(1.0),
                None,
                None,
            )
            .source(Source::View as u64),
        );
        for seq in 0..3 {
            perf.record_sample(
                sample(
                    1,
                    seq,
                    rune_perf::Outcome::Drawn,
                    Some(10.0),
                    Some(7.0),
                    Some(3.0),
                    None,
                )
                .source(Source::Speakers as u64),
            );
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
        let frames: Vec<_> = serde_json::Deserializer::from_slice(&log_bytes)
            .into_iter::<serde_json::Value>()
            .map(Result::unwrap)
            .filter(|line| line["kind"] == "frame")
            .collect();
        assert_eq!(frames.len(), 3);
        assert!(
            frames
                .iter()
                .all(|line| line["frame"]["source"] == 3 && line["frame"]["seq"] != 99)
        );
        assert!(!log_bytes.is_empty() && log_bytes.len() <= 4 * 1024 * 1024);
    }
}
