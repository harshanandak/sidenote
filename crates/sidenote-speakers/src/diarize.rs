//! The whole pass: find the voices in a recording, then give each remote turn
//! the number of its voice.
//!
//! Biometric privacy invariant: every embedding, seed, cluster and score lives
//! in RAM inside [`label_voices`] and is dropped before it returns.
//!
//! Adapted from Hex `src/meeting/speakers/diarize/mod.rs` at `26e54a836`.

use std::cell::Cell;
use std::path::Path;
use std::time::Instant;

use crate::cache::SpanCache;
use crate::campplus::CampPlus;
use crate::cluster::cluster_seeds;
use crate::scoring::label_turns;
use crate::seeds::{SpeechTurn, extract_seeds};
use crate::wav::WavSpanReader;

/// Why [`label_voices`] has no result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotRun {
    /// The model is missing, damaged or not one this crate can run.
    Model,
    /// The recording is missing, damaged or not 16 kHz audio in a format this
    /// crate reads.
    Audio,
    /// The deadline passed first.
    Deadline,
    /// The caller cancelled.
    Cancelled,
}

/// The caller's deadline and cancellation. Once either stops the pass, every
/// later check stops it too, even if `cancelled` would now say otherwise.
pub(crate) struct Stop<'a> {
    deadline: Instant,
    cancelled: &'a dyn Fn() -> bool,
    reason: Cell<Option<NotRun>>,
}

impl Stop<'_> {
    pub(crate) fn check(&self) -> Result<(), NotRun> {
        if self.reason.get().is_none() {
            if Instant::now() >= self.deadline {
                self.reason.set(Some(NotRun::Deadline));
            } else if (self.cancelled)() {
                self.reason.set(Some(NotRun::Cancelled));
            }
        }
        self.reason.get().map_or(Ok(()), Err)
    }
}

/// Tells the remote voices in one recording apart.
///
/// `model` is the 3D-Speaker CAM++ ONNX file, and `system_wav` the 16 kHz
/// recording of everyone else on the call. `turns` are in time order, on the
/// recording's timeline.
///
/// The result has one place for each turn, in the same order: the number of the
/// voice that spoke it, counted from 0 in the order the voices are first heard,
/// with no number left out and at most 12 voices. A microphone turn, and any
/// turn whose voice is unsure, is `None`. When fewer than two voices are found,
/// every turn is `None`.
///
/// # Errors
///
/// [`NotRun`] when the pass did not run to its end. It stops as soon as it sees
/// that `deadline` has passed or `cancelled` returned true, and then keeps
/// nothing of what it had found.
pub fn label_voices(
    model: &Path,
    system_wav: &Path,
    turns: &[SpeechTurn],
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Option<usize>>, NotRun> {
    let stop = Stop {
        deadline,
        cancelled,
        reason: Cell::new(None),
    };
    let stopped = || stop.check().is_err();

    stop.check()?;
    let mut wav = WavSpanReader::open(system_wav).ok_or(NotRun::Audio)?;
    let embedder = CampPlus::from_path(model).map_err(|_| NotRun::Model)?;
    stop.check()?;

    let mut cache = SpanCache::default();
    let seeds = extract_seeds(turns, &embedder, &mut wav, &mut cache, deadline, &stopped);
    stop.check()?;
    let voices = cluster_seeds(&seeds, &stopped);
    stop.check()?;
    let labels = label_turns(turns, &voices, &embedder, &mut wav, &mut cache, &stop)?;
    stop.check()?;
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;
    use crate::testing::{TempDir, Voice, pcm16_wav, synthetic_embedder, system, voice, write_wav};

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(600)
    }

    #[test]
    fn a_stop_is_remembered() {
        let calls = Cell::new(0);
        let cancel_second = || calls.replace(calls.get() + 1) == 1;
        let stop = Stop {
            deadline: later(),
            cancelled: &cancel_second,
            reason: Cell::new(None),
        };
        assert_eq!(stop.check(), Ok(()));
        assert_eq!(stop.check(), Err(NotRun::Cancelled));
        assert_eq!(stop.check(), Err(NotRun::Cancelled));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn an_unusable_model_or_recording_is_not_a_result() {
        let dir = TempDir::new("pass-unusable");
        let (model, wav) = (dir.path("model.onnx"), dir.path("system.wav"));
        let turns = [system(0, 2_000)];
        let run = || label_voices(&model, &wav, &turns, later(), &|| false);

        drop(synthetic_embedder(&dir));
        assert_eq!(run(), Err(NotRun::Audio));
        fs::write(&wav, pcm16_wav(1, 48_000, &[0; 48_000])).unwrap();
        assert_eq!(run(), Err(NotRun::Audio));

        drop(write_wav(&dir, &voice(Voice::Low, 2_000)));
        assert_eq!(run(), Ok(vec![None]));
        fs::write(&model, b"not a model").unwrap();
        assert_eq!(run(), Err(NotRun::Model));
        fs::remove_file(&model).unwrap();
        assert_eq!(run(), Err(NotRun::Model));
    }
}
