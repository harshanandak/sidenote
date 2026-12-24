//! Runs the `sidenote-asr` worker once in its speaker mode, over a finished
//! recording, and brings back which remote voice spoke each transcript entry.
//!
//! New code; see ADR 0011.

use crate::Source;
use crate::asr_client::{hidden_worker, wait_for};
use crate::folder::{TrackManifest, TranscriptEntry};
use crate::protocol::{
    MAX_SPEAKER_PASS, SPEAKERS_ARG, SpeakerAnswer, SpeakerRequest, SpeakerTurn, SpeakersNotRun,
    read_speaker_answer, write_speaker_request,
};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Child;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How often an answered worker is checked for having exited.
const EXIT_POLL: Duration = Duration::from_millis(5);

/// Why there are no voice numbers. Never says anything about the meeting.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NoVoices {
    /// The worker is missing or could not be started.
    #[error("the speaker worker could not be started")]
    NotStarted,
    /// The time limit passed first.
    #[error("the speaker pass took too long")]
    TimedOut,
    /// The caller no longer wants the result.
    #[error("the speaker pass was cancelled")]
    Cancelled,
    /// The worker crashed, failed or gave an answer that is not valid.
    #[error("the speaker worker failed")]
    WorkerFailed,
    /// The request was refused before a worker started, or the worker said why it
    /// has no result.
    #[error("the speaker pass did not run")]
    NotRun(SpeakersNotRun),
}

/// How much later than `system.wav` the microphone track starts, in milliseconds,
/// or `None` when either track never got audio.
///
/// Each track counts from its own first packet, and both stamp packets on one clock.
/// This is the whole difference the recorder knows: lost audio too short to be
/// padded can put either track up to a further second behind, and is not recorded.
pub fn microphone_delay_ms(system: &TrackManifest, microphone: &TrackManifest) -> Option<i64> {
    let ms = |track: &TrackManifest| i64::try_from(track.first_arrival_us? / 1_000).ok();
    Some(ms(microphone)? - ms(system)?)
}

/// Runs one speaker pass and returns the number of the voice that spoke each of
/// `entries`, in their order, or `None` where there is none or it is unsure.
///
/// `microphone_delay_ms` moves microphone entries onto the timeline of `system_wav`;
/// see [`microphone_delay_ms`]. Once `cancelled` returns true it must keep doing so.
/// Blocks for at most [`MAX_SPEAKER_PASS`], and the worker has exited by the time
/// this returns, whatever the result.
///
/// # Errors
///
/// When there is no complete answer. There is never a partial one.
pub fn label_entries(
    worker: &Path,
    model: &Path,
    system_wav: &Path,
    entries: &[TranscriptEntry],
    microphone_delay_ms: i64,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Option<usize>>, NoVoices> {
    let (order, turns) = spoken_turns(entries, microphone_delay_ms);
    let mut voices = vec![None; entries.len()];
    if !turns.iter().any(|turn| turn.source == Source::System) {
        return Ok(voices);
    }
    let request = SpeakerRequest {
        model_path: model.to_path_buf(),
        system_wav: system_wav.to_path_buf(),
        limit_ms: MAX_SPEAKER_PASS.as_millis() as u64,
        turns,
    };
    let answer = run_worker(worker, &request, MAX_SPEAKER_PASS, cancelled)?;
    for (index, voice) in order.into_iter().zip(answer) {
        voices[index] = voice;
    }
    Ok(voices)
}

/// The entries with words as turns in order of start time, and the index in
/// `entries` each came from.
fn spoken_turns(
    entries: &[TranscriptEntry],
    microphone_delay_ms: i64,
) -> (Vec<usize>, Vec<SpeakerTurn>) {
    let mut spoken: Vec<(usize, SpeakerTurn)> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.text.trim().is_empty())
        .map(|(index, entry)| {
            let delay = match entry.source {
                Source::Microphone => microphone_delay_ms,
                Source::System => 0,
            };
            let start_ms = entry.start_ms.saturating_add_signed(delay);
            let turn = SpeakerTurn {
                source: entry.source,
                start_ms,
                end_ms: entry.end_ms.saturating_add_signed(delay).max(start_ms),
            };
            (index, turn)
        })
        .collect();
    spoken.sort_by_key(|(_, turn)| turn.start_ms);
    spoken.into_iter().unzip()
}

/// A started worker, killed and reaped when dropped.
struct RunningWorker(Child);

impl Drop for RunningWorker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Sends `request` to a fresh worker and waits up to `limit` for its whole answer
/// and a clean exit.
///
/// The scope joins its threads only once its closure has dropped the worker, so the
/// dead worker's closed pipes end them. The worker's input stays open until then.
fn run_worker(
    exe: &Path,
    request: &SpeakerRequest,
    limit: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Option<usize>>, NoVoices> {
    let deadline = Instant::now() + limit;
    let stopped = || {
        if cancelled() {
            Some(NoVoices::Cancelled)
        } else {
            (Instant::now() >= deadline).then_some(NoVoices::TimedOut)
        }
    };
    let mut frame = Vec::new();
    write_speaker_request(&mut frame, request)
        .map_err(|_| NoVoices::NotRun(SpeakersNotRun::BadRequest))?;
    if let Some(reason) = stopped() {
        return Err(reason);
    }
    if !exe.is_file() {
        return Err(NoVoices::NotStarted);
    }
    let child = hidden_worker(exe).arg(SPEAKERS_ARG).spawn();
    let mut worker = RunningWorker(child.map_err(|_| NoVoices::NotStarted)?);
    let pipes = &mut worker.0;
    let (Some(stdin), Some(mut stdout), Some(mut stderr)) =
        (pipes.stdin.take(), pipes.stdout.take(), pipes.stderr.take())
    else {
        return Err(NoVoices::NotStarted);
    };
    let answer = thread::scope(|scope| {
        let mut worker = worker;
        let (sender, receiver) = mpsc::channel();
        let named = |name: &str| thread::Builder::new().name(name.into());
        let not_started = |_: io::Error| NoVoices::NotStarted;
        named("sidenote-speakers-stderr")
            .spawn_scoped(scope, move || io::copy(&mut stderr, &mut io::sink()))
            .map_err(not_started)?;
        named("sidenote-speakers-reader")
            .spawn_scoped(scope, move || {
                let answer = read_speaker_answer(&mut stdout, &request.turns).ok();
                let ended = answer.is_some() && stdout.read_exact(&mut [0]).is_err();
                let _ = sender.send(answer.filter(|_| ended));
            })
            .map_err(not_started)?;
        named("sidenote-speakers-writer")
            .spawn_scoped(scope, || (&stdin).write_all(&frame))
            .map_err(not_started)?;

        let Some(answer) = wait_for(&receiver, deadline, &cancelled).flatten() else {
            return Err(stopped().unwrap_or(NoVoices::WorkerFailed));
        };
        loop {
            if let Some(reason) = stopped() {
                return Err(reason);
            }
            match worker.0.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(answer),
                Ok(None) => thread::sleep(EXIT_POLL),
                Ok(Some(_)) | Err(_) => return Err(NoVoices::WorkerFailed),
            }
        }
    })?;
    match answer {
        SpeakerAnswer::Voices(voices) => Ok(voices),
        SpeakerAnswer::NotRun(reason) => Err(NoVoices::NotRun(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(source: Source, start_ms: u64, end_ms: u64, text: &str) -> TranscriptEntry {
        TranscriptEntry {
            source,
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    fn times(entries: &[TranscriptEntry], delay_ms: i64) -> Vec<(usize, u64, u64)> {
        let (order, turns) = spoken_turns(entries, delay_ms);
        order
            .into_iter()
            .zip(turns)
            .map(|(index, turn)| (index, turn.start_ms, turn.end_ms))
            .collect()
    }

    #[test]
    fn microphone_turns_move_onto_the_system_timeline_and_stay_in_order() {
        let entries = [
            entry(Source::Microphone, 100, 900, "First."),
            entry(Source::System, 500, 1_500, "Second."),
            entry(Source::System, 500, 800, " "),
            entry(Source::System, 500, 700, "Third."),
        ];
        assert_eq!(
            times(&entries, 0),
            [(0, 100, 900), (1, 500, 1_500), (3, 500, 700)]
        );
        assert_eq!(
            times(&entries, 600),
            [(1, 500, 1_500), (3, 500, 700), (0, 700, 1_500)]
        );
        assert_eq!(
            times(&entries, -300),
            [(0, 0, 600), (1, 500, 1_500), (3, 500, 700)]
        );
    }

    #[test]
    fn the_microphone_delay_is_known_only_when_both_tracks_began() {
        let track = |first_arrival_us| TrackManifest {
            first_arrival_us,
            ..TrackManifest::default()
        };
        let delay = |system, microphone| microphone_delay_ms(&track(system), &track(microphone));
        assert_eq!(delay(Some(200_000), Some(950_000)), Some(750));
        assert_eq!(delay(Some(950_000), Some(200_000)), Some(-750));
        assert_eq!(delay(None, Some(200_000)), None);
        assert_eq!(delay(Some(200_000), None), None);
    }

    fn label(
        worker: &Path,
        entries: &[TranscriptEntry],
        cancelled: bool,
    ) -> Result<Vec<Option<usize>>, NoVoices> {
        let (model, wav) = (Path::new("speaker.onnx"), Path::new("system.wav"));
        label_entries(worker, model, wav, entries, 0, || cancelled)
    }

    #[test]
    fn nothing_starts_when_there_is_nothing_to_tell_apart() {
        let missing = Path::new("no-such-worker");
        let entries = [
            entry(Source::Microphone, 0, 900, "Mine."),
            entry(Source::System, 900, 950, ""),
        ];
        assert_eq!(label(missing, &entries, false), Ok(vec![None, None]));
        assert_eq!(label(missing, &[], false), Ok(Vec::new()));
    }

    #[test]
    fn a_missing_worker_a_cancel_and_too_many_turns_each_have_a_reason() {
        let missing = Path::new("no-such-worker");
        let theirs = entry(Source::System, 0, 900, "Theirs.");
        let one = [theirs.clone()];
        assert_eq!(label(missing, &one, false), Err(NoVoices::NotStarted));
        assert_eq!(label(missing, &one, true), Err(NoVoices::Cancelled));
        let too_many = vec![theirs; crate::protocol::MAX_SPEAKER_TURNS + 1];
        assert_eq!(
            label(missing, &too_many, false),
            Err(NoVoices::NotRun(SpeakersNotRun::BadRequest))
        );
    }

    /// The test program refuses the worker's argument and exits with a failure, on
    /// every platform.
    #[test]
    fn a_program_that_is_no_worker_is_a_failed_worker() {
        let program = std::env::current_exe().unwrap();
        let entries = [entry(Source::System, 0, 900, "Theirs.")];
        assert_eq!(
            label(&program, &entries, false),
            Err(NoVoices::WorkerFailed)
        );
    }

    #[cfg(unix)]
    mod fake_worker {
        use super::*;
        use std::path::PathBuf;
        use std::process::Command;

        const PLENTY: Duration = Duration::from_secs(30);
        const SHORT: Duration = Duration::from_millis(300);
        const GOOD: &str = r#"{"voices":[0,null,1]}"#;

        /// A shell script standing in for the worker. In it `$0.request` is where the
        /// request goes, `$0.answer` holds the answer and `$0.pid` is for its process ID.
        struct Fake {
            root: tempfile::TempDir,
            request: SpeakerRequest,
        }

        impl Fake {
            /// `body` runs after the script has read the whole request.
            fn new(answer: &str, body: &str) -> Self {
                let fake = Self::reading_nothing(answer, "");
                let mut frame = Vec::new();
                write_speaker_request(&mut frame, &fake.request).unwrap();
                fake.write_script(&format!(
                    "head -c {} >\"$0.request\" 2>/dev/null\n{body}",
                    frame.len()
                ));
                fake
            }

            fn reading_nothing(answer: &str, body: &str) -> Self {
                let turn = |source, start_ms| SpeakerTurn {
                    source,
                    start_ms,
                    end_ms: start_ms + 500,
                };
                let fake = Self {
                    root: tempfile::tempdir().unwrap(),
                    request: SpeakerRequest {
                        model_path: "speaker.onnx".into(),
                        system_wav: "system.wav".into(),
                        limit_ms: MAX_SPEAKER_PASS.as_millis() as u64,
                        turns: vec![
                            turn(Source::System, 0),
                            turn(Source::Microphone, 600),
                            turn(Source::System, 1_200),
                        ],
                    },
                };
                let mut framed = (answer.len() as u32).to_le_bytes().to_vec();
                framed.extend_from_slice(answer.as_bytes());
                std::fs::write(fake.beside("answer"), framed).unwrap();
                fake.write_script(body);
                fake
            }

            /// Another process writes the script. Were it open for writing here, a
            /// worker that another test starts at that moment would inherit it, and a
            /// file someone may write to cannot be run.
            fn write_script(&self, body: &str) {
                let written = Command::new("sh")
                    .args(["-c", r#"printf '%s\n' "$1" >"$2" && chmod 700 "$2""#, "sh"])
                    .arg(format!("#!/bin/sh\n{body}"))
                    .arg(self.exe())
                    .status()
                    .unwrap();
                assert!(written.success());
            }

            fn exe(&self) -> PathBuf {
                self.root.path().join("worker")
            }

            fn beside(&self, extension: &str) -> PathBuf {
                self.exe().with_extension(extension)
            }

            fn run(&self, limit: Duration) -> Result<Vec<Option<usize>>, NoVoices> {
                run_worker(&self.exe(), &self.request, limit, || false)
            }

            /// The worker's process ID, once it has written the whole line.
            fn pid(&self) -> Option<String> {
                let line = std::fs::read_to_string(self.beside("pid")).ok()?;
                line.strip_suffix('\n').map(str::to_owned)
            }

            /// Whether the worker was reaped too: a dead process nobody waited for
            /// still takes signals.
            fn is_gone(&self) -> bool {
                self.pid().is_none_or(|pid| {
                    let probe = Command::new("sh")
                        .args(["-c", r#"kill -0 "$1" 2>/dev/null"#, "sh", &pid])
                        .status();
                    !probe.unwrap().success()
                })
            }
        }

        #[test]
        fn numbers_come_back_in_the_callers_order() {
            let fake = Fake::new(GOOD, r#"cat "$0.answer""#);
            let entries = [
                entry(Source::System, 1_200, 1_700, "Last."),
                entry(Source::System, 700, 800, "  "),
                entry(Source::System, 0, 500, "First."),
                entry(Source::Microphone, 600, 1_100, "Mine."),
            ];
            let (model, wav) = (&fake.request.model_path, &fake.request.system_wav);
            let voices = label_entries(&fake.exe(), model, wav, &entries, 0, || false);
            assert_eq!(voices, Ok(vec![Some(1), None, Some(0), None]));
            let mut sent = Vec::new();
            write_speaker_request(&mut sent, &fake.request).unwrap();
            assert_eq!(std::fs::read(fake.beside("request")).unwrap(), sent);
        }

        #[test]
        fn a_reason_from_the_worker_is_passed_on() {
            let fake = Fake::new(r#"{"not_run":"audio"}"#, r#"cat "$0.answer""#);
            assert_eq!(
                fake.run(PLENTY),
                Err(NoVoices::NotRun(SpeakersNotRun::Audio))
            );
        }

        #[test]
        fn a_worker_that_does_not_answer_and_exit_cleanly_has_failed() {
            for (answer, body) in [
                (GOOD, "exit 0"),
                (GOOD, "cat \"$0.answer\"\nexit 3"),
                (GOOD, "cat \"$0.answer\"\nkill -9 $$"),
                (GOOD, "cat \"$0.answer\" \"$0.answer\""),
                (GOOD, "cat \"$0.answer\"\nexec cat /dev/zero"),
                (GOOD, "exec cat /dev/zero"),
                (GOOD, "head -c 10 \"$0.answer\""),
                (r#"{"voices":[0,null]}"#, "cat \"$0.answer\""),
                (r#"{"voices":[0,1,1]}"#, "cat \"$0.answer\""),
            ] {
                let fake = Fake::new(answer, body);
                assert_eq!(fake.run(PLENTY), Err(NoVoices::WorkerFailed), "{body}");
            }
            let early = Fake::reading_nothing(GOOD, "exit 0");
            assert_eq!(early.run(PLENTY), Err(NoVoices::WorkerFailed));
        }

        #[test]
        fn a_flood_of_errors_does_not_hold_up_the_answer() {
            let body = "head -c 4000000 /dev/zero >&2\ncat \"$0.answer\"";
            let fake = Fake::new(GOOD, body);
            assert_eq!(fake.run(PLENTY), Ok(vec![Some(0), None, Some(1)]));
        }

        /// The fake exits, and so fails instead, if its input is closed. It hangs
        /// before the answer, after it, and after it with its output closed.
        #[test]
        fn a_hung_worker_is_ended_at_the_limit_with_its_input_open_and_silent() {
            let pid = "echo $$ >\"$0.pid\"";
            for body in [
                format!("{pid}\nexec tee \"$0.extra\""),
                format!("{pid}\ncat \"$0.answer\"\nexec tee \"$0.extra\""),
                format!("{pid}\ncat \"$0.answer\"\nexec cat >\"$0.extra\""),
            ] {
                let fake = Fake::new(GOOD, &body);
                assert_eq!(fake.run(SHORT), Err(NoVoices::TimedOut), "{body}");
                assert!(fake.is_gone(), "{body}");
                let extra = std::fs::read(fake.beside("extra")).unwrap_or_default();
                assert!(extra.is_empty(), "{body}");
            }
        }

        #[test]
        fn a_request_nobody_reads_does_not_outlast_the_limit() {
            let mut fake = Fake::reading_nothing(GOOD, "echo $$ >\"$0.pid\"\nexec sleep 60");
            fake.request.turns = vec![fake.request.turns[0]; 10_000];
            assert_eq!(fake.run(SHORT), Err(NoVoices::TimedOut));
            assert!(fake.is_gone());
        }

        #[test]
        fn a_cancel_or_a_panic_while_waiting_ends_the_worker() {
            let body = "echo $$ >\"$0.pid\"\nexec cat";
            let fake = Fake::new(GOOD, body);
            let started = || fake.pid().is_some();
            let result = run_worker(&fake.exe(), &fake.request, PLENTY, started);
            assert_eq!(result, Err(NoVoices::Cancelled));
            assert!(fake.is_gone());

            let fake = Fake::new(GOOD, body);
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_worker(&fake.exe(), &fake.request, PLENTY, || {
                    assert!(fake.pid().is_none(), "synthetic");
                    false
                })
            }));
            assert!(caught.is_err());
            assert!(fake.is_gone());
        }
    }
}
