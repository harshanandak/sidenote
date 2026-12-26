//! Whole generated calls through [`label_voices`], with a generated model.
//!
//! Adapted from Hex `src/meeting/speakers/diarize/tests.rs` at `26e54a836`.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::time::{Duration, Instant};

use crate::testing::{TempDir, Voice, mic, synthetic_model, system, voice, write_wav};
use crate::{NotRun, SpeechSource, SpeechTurn, label_voices};

/// A call being written: its turns so far, and the voices on the system track.
#[derive(Default)]
struct Call {
    turns: Vec<SpeechTurn>,
    spoken: Vec<(u64, u64, Voice)>,
    end_ms: u64,
}

impl Call {
    fn wait(mut self, ms: u64) -> Self {
        self.end_ms += ms;
        self
    }

    /// A remote turn of `ms`, then a pause.
    fn say(mut self, voice: Voice, ms: u64) -> Self {
        let (start_ms, end_ms) = (self.end_ms, self.end_ms + ms);
        self.turns.push(system(start_ms, end_ms));
        self.spoken.push((start_ms, end_ms, voice));
        self.wait(ms + 700)
    }

    /// A microphone turn of `ms`, then a pause.
    fn me(mut self, ms: u64) -> Self {
        self.turns.push(mic(self.end_ms, self.end_ms + ms));
        self.wait(ms + 700)
    }

    /// `count` rounds in which each of `voices` speaks for 2.6 s.
    fn rounds(self, count: usize, voices: &[Voice]) -> Self {
        voices
            .repeat(count)
            .into_iter()
            .fold(self, |call, voice| call.say(voice, 2_600))
    }

    fn turn(mut self, turn: SpeechTurn) -> Self {
        self.turns.push(turn);
        self
    }

    fn samples(&self) -> Vec<f32> {
        let mut samples = vec![0.0; self.end_ms as usize * 16];
        for &(start_ms, end_ms, speaker) in &self.spoken {
            let spoken = voice(speaker, (end_ms - start_ms) as usize);
            samples[start_ms as usize * 16..end_ms as usize * 16].copy_from_slice(&spoken);
        }
        samples
    }

    /// One character for each turn: its voice number, or `-`.
    fn labels(&self) -> String {
        Recorded::new(self, &self.samples()).labels()
    }
}

/// A call on disk, with the model beside it.
struct Recorded {
    dir: TempDir,
    turns: Vec<SpeechTurn>,
}

impl Recorded {
    fn new(call: &Call, samples: &[f32]) -> Self {
        let dir = TempDir::new("call");
        synthetic_model(&dir);
        drop(write_wav(&dir, samples));
        Self {
            dir,
            turns: call.turns.clone(),
        }
    }

    fn run(
        &self,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<Option<usize>>, NotRun> {
        let (model, wav) = (self.dir.path("model.onnx"), self.dir.path("system.wav"));
        label_voices(&model, &wav, &self.turns, deadline, cancelled)
    }

    fn files(&self) -> BTreeMap<OsString, Vec<u8>> {
        fs::read_dir(self.dir.path(""))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    /// Runs the pass and checks what holds for every call.
    fn labels(&self) -> String {
        let before = self.files();
        let voices = self.run(later(), &|| false).unwrap();
        assert!(self.files() == before, "the pass changed a file");
        assert_eq!(voices.len(), self.turns.len());

        let mut heard = 0;
        for (turn, number) in self.turns.iter().zip(&voices) {
            if let Some(number) = *number {
                assert_eq!(turn.source, SpeechSource::System);
                assert!(number <= heard, "voice {number} came before {heard}");
                heard = heard.max(number + 1);
            }
        }
        assert_ne!(heard, 1, "one voice alone must not be numbered");
        voices
            .iter()
            .map(|number| number.map_or("-".to_owned(), |n| n.to_string()))
            .collect()
    }
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(600)
}

fn two_voices() -> Call {
    Call::default().rounds(4, &[Voice::Low, Voice::High])
}

#[test]
fn two_three_and_four_voices_are_told_apart() {
    let voices = [Voice::Low, Voice::Mid, Voice::High, Voice::Top];
    for (count, round) in [(2, "-01"), (3, "-012"), (4, "-0123")] {
        let call = (0..4).fold(Call::default(), |call, _| {
            call.me(1_400).rounds(1, &voices[..count])
        });
        assert_eq!(call.labels(), round.repeat(4), "{count} voices");
    }
}

#[test]
fn one_voice_is_not_numbered_even_when_their_headset_changes() {
    let one = Call::default().rounds(8, &[Voice::Low]).me(1_500);
    assert_eq!(one.labels(), "---------");
    let switched = Call::default()
        .rounds(4, &[Voice::Low])
        .rounds(4, &[Voice::LowOtherHeadset]);
    assert_eq!(switched.labels(), "--------");
}

#[test]
fn silence_has_no_voices() {
    let call = two_voices();
    let silence = vec![0.0; call.samples().len()];
    assert_eq!(Recorded::new(&call, &silence).labels(), "--------");
    assert_eq!(Call::default().wait(2_000).labels(), "");
}

#[test]
fn a_voice_that_speaks_most_of_the_time_does_not_absorb_the_other() {
    let call = (0..4).fold(Call::default(), |call, _| {
        call.rounds(5, &[Voice::Low]).rounds(1, &[Voice::High])
    });
    assert_eq!(call.labels(), "000001".repeat(4));
}

#[test]
fn a_voice_with_under_eight_seconds_leaves_no_gap_in_the_numbers() {
    let quiet = (0..3).fold(Call::default(), |call, _| call.say(Voice::Top, 2_000));
    let call = quiet.rounds(4, &[Voice::Low, Voice::Mid]);
    assert_eq!(call.labels(), "---01010101");

    let both_quiet = (0..3).fold(Call::default(), |call, _| {
        call.say(Voice::Low, 2_000).say(Voice::High, 2_000)
    });
    assert_eq!(both_quiet.labels(), "------");
}

#[test]
fn short_replies_are_numbered_unless_too_short_to_tell() {
    let call = two_voices()
        .say(Voice::Low, 500)
        .say(Voice::High, 500)
        .say(Voice::Low, 900)
        .say(Voice::High, 160)
        .say(Voice::High, 400);
    assert_eq!(call.labels(), "01010101010-1");
}

#[test]
fn two_voices_at_once_are_not_numbered() {
    let call = Call::default()
        .rounds(4, &[Voice::Low, Voice::Mid])
        .say(Voice::LowAndMid, 2_200);
    assert_eq!(call.labels(), "01010101-");
}

#[test]
fn microphone_speech_over_a_turn_leaves_only_its_clear_part() {
    let call = two_voices();
    let at = call.end_ms;
    let mostly_covered = call.say(Voice::Low, 1_000).turn(mic(at + 300, at + 1_000));
    let at = mostly_covered.end_ms;
    let half_covered = mostly_covered
        .say(Voice::High, 3_000)
        .turn(mic(at + 1_500, at + 3_000));
    let at = half_covered.end_ms;
    let all_covered = half_covered
        .turn(mic(at - 100, at + 3_100))
        .say(Voice::High, 3_000);
    assert_eq!(all_covered.labels(), "01010101--1---");
}

#[test]
fn turns_in_the_same_second_keep_their_own_voices() {
    let mut call = two_voices().wait(1_000);
    let at = call.end_ms;
    call.spoken.push((at, at + 450, Voice::Low));
    call.spoken.push((at + 500, at + 950, Voice::High));
    let call = call
        .turn(mic(at, at + 100))
        .turn(system(at, at + 450))
        .turn(system(at + 500, at + 950))
        .wait(2_000);
    assert_eq!(call.labels(), "01010101-01");
}

#[test]
fn a_long_gap_does_not_split_a_voice() {
    let round = [Voice::Low, Voice::High];
    let call = Call::default()
        .rounds(2, &round)
        .wait(120_000)
        .rounds(2, &round);
    assert_eq!(call.labels(), "01010101");
}

#[test]
fn numbers_follow_the_first_speech_even_when_it_is_short() {
    let call = Call::default()
        .say(Voice::High, 500)
        .rounds(4, &[Voice::Low, Voice::High]);
    assert_eq!(call.labels(), "010101010");
}

#[test]
fn turns_past_the_end_of_the_audio_are_not_numbered() {
    let call = two_voices().say(Voice::Low, 2_600);
    let at = call.end_ms;
    let call = call
        .turn(system(at - 700, u64::MAX))
        .turn(system(at + 5_000, at + 8_000))
        .turn(system(u64::MAX - 9_000, u64::MAX))
        .turn(mic(u64::MAX - 1, u64::MAX));
    let mut samples = call.samples();
    samples.truncate((at as usize - 2_000) * 16);
    assert_eq!(Recorded::new(&call, &samples).labels(), "01010101-----");
}

#[test]
fn two_runs_give_the_same_result() {
    let call = two_voices().say(Voice::Mid, 2_600).say(Voice::High, 500);
    let recorded = Recorded::new(&call, &call.samples());
    assert_eq!(recorded.labels(), recorded.labels());
}

#[test]
fn a_cancel_at_any_point_discards_everything() {
    let call = two_voices();
    let recorded = Recorded::new(&call, &call.samples());
    let cancel_at = |stop_at: usize| {
        let checks = Cell::new(0);
        let result = recorded.run(later(), &|| checks.replace(checks.get() + 1) == stop_at);
        (result, checks.get())
    };
    let (finished, checks) = cancel_at(usize::MAX);
    assert!(finished.unwrap().iter().all(Option::is_some));
    assert!(checks > 2 * call.turns.len());
    for stop_at in [0, checks / 4, checks / 2, checks * 3 / 4, checks - 1] {
        let stopped = cancel_at(stop_at);
        assert_eq!(stopped, (Err(NotRun::Cancelled), stop_at + 1));
    }
}

#[test]
fn a_deadline_passed_before_or_during_the_pass_discards_everything() {
    let missing = TempDir::new("call-missing");
    let path = missing.path("none");
    let passed = label_voices(&path, &path, &[], Instant::now(), &|| false);
    assert_eq!(passed, Err(NotRun::Deadline));

    let call = two_voices();
    let recorded = Recorded::new(&call, &call.samples());
    let deadline = Instant::now() + Duration::from_secs(1);
    let checks = Cell::new(0);
    let wait_at_fifth = || {
        if checks.replace(checks.get() + 1) == 4 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
        false
    };
    assert_eq!(
        recorded.run(deadline, &wait_at_fifth),
        Err(NotRun::Deadline)
    );
}
