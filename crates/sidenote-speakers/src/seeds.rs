//! Purity-filtered seed extraction on `<meeting>/system.wav` for audio-only
//! speaker diarization.
//!
//! Seeds come strictly from clean solo remote stretches (`1.5 s ..= 4.0 s`)
//! free of local-microphone overlap and passing half-window self-similarity
//! (`cos(left_half, right_half) >= 0.60`). Short backchannels (`< 1.5 s`),
//! crosstalk, and mid-window speaker switches never mint clusters.
//!
//! Biometric privacy invariant: [`Seed`] holds its [`Embedding`] strictly in
//! RAM, implements neither `Serialize` nor `Debug`, and zeroizes on drop.
//!
//! Adapted from Hex `src/meeting/speakers/diarize/seeds.rs` at `26e54a836`.

use std::time::Instant;

use zeroize::Zeroize;

use crate::cache::SpanCache;
use crate::campplus::{CampPlus, Embedding};
use crate::evidence::Interval;
use crate::wav::WavSpanReader;

/// Minimum duration of a solo remote stretch eligible to seed clustering.
const MIN_SEED_MS: u64 = 1_500;
/// Maximum duration of a single seed window; longer stretches tile evenly.
const MAX_SEED_MS: u64 = 4_000;
/// Target tile duration when subdividing long monologues (`> 4.0 s`).
const TARGET_TILE_MS: u64 = 2_400;
/// Maximum pause bridged when joining short consecutive ASR fragments.
const MERGE_PAUSE_MS: u64 = 300;

/// Guard margin around local microphone turns excluded from remote seeding.
const MIC_BLEED_GUARD_MS: u64 = 150;
/// Minimum cosine similarity between left and right halves of a seed window.
const HALF_COSINE_MIN: f32 = 0.60;
/// Upper bound on candidate seed windows evaluated per pass.
const MAX_CANDIDATE_WINDOWS: usize = 280;

/// Which track a turn was heard on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpeechSource {
    /// The local microphone.
    Microphone,
    /// Everyone else on the call.
    System,
}

/// When one transcript entry was spoken, in milliseconds from the start of the
/// recording. A turn that does not end after it starts is ignored.
///
/// It carries no words. Leave out entries whose text is empty or only spaces:
/// nothing here can tell them from speech.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpeechTurn {
    pub source: SpeechSource,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One purity-verified acoustic seed window held strictly in RAM.
pub struct Seed {
    /// Where in the recording the window is.
    pub span: Interval,
    /// The voice in it.
    pub embedding: Embedding,
    /// How alike its two halves sound.
    pub half_cosine: f32,
    /// Who a call app showed speaking. Always `None`: Sidenote reads no call
    /// app, and the key stays only so Hex's clustering is ported unchanged.
    pub(crate) floor_holder: Option<u32>,
}

impl Drop for Seed {
    fn drop(&mut self) {
        self.half_cosine.zeroize();
    }
}

/// Extracts purity-verified [`Seed`]s from `<meeting>/system.wav`.
///
/// Before each window it stops if `deadline` has passed or `cancelled` returns
/// true, and returns the seeds found so far.
pub fn extract_seeds(
    turns: &[SpeechTurn],
    embedder: &CampPlus,
    wav: &mut WavSpanReader,
    cache: &mut SpanCache,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Vec<Seed> {
    let windows = sampled(&candidate_windows(turns, wav.duration_ms()));
    let mut seeds = Vec::with_capacity(windows.len());

    for span in windows {
        if Instant::now() >= deadline || cancelled() {
            break;
        }
        let (start_ms, end_ms) = (span.start_ms(), span.end_ms());
        let Some((embedding, stats)) = cache.embed_span(embedder, wav, start_ms, end_ms) else {
            continue;
        };
        if stats.rms < 2e-4 || stats.voiced_ratio < 0.35 || stats.peak >= 0.995 {
            continue;
        }
        let mid_ms = start_ms + (end_ms - start_ms) / 2;
        let Some(left_emb) = embed_half(embedder, wav, cache, start_ms, mid_ms) else {
            continue;
        };
        let Some(right_emb) = embed_half(embedder, wav, cache, mid_ms, end_ms) else {
            continue;
        };
        let half_cosine = left_emb.cosine(&right_emb);
        if half_cosine < HALF_COSINE_MIN {
            continue;
        }
        seeds.push(Seed {
            span,
            embedding,
            half_cosine,
            floor_holder: None,
        });
    }
    seeds
}

/// At most [`MAX_CANDIDATE_WINDOWS`] of `windows`, spread evenly from the first
/// to the last.
fn sampled(windows: &[Interval]) -> Vec<Interval> {
    let take = windows.len().min(MAX_CANDIDATE_WINDOWS);
    (0..take)
        .map(|step| {
            let idx = if take == 1 {
                0
            } else {
                step * (windows.len() - 1) / (take - 1)
            };
            windows[idx]
        })
        .collect()
}

fn embed_half(
    embedder: &CampPlus,
    wav: &mut WavSpanReader,
    cache: &mut SpanCache,
    start_ms: u64,
    end_ms: u64,
) -> Option<Embedding> {
    if let Some((emb, stats)) = cache.embed_span(embedder, wav, start_ms, end_ms)
        && stats.rms >= 1.5e-4
        && stats.voiced_ratio >= 0.28
    {
        return Some(emb);
    }
    let (emb, stats) = cache.embed_short_padded(embedder, wav, start_ms, end_ms)?;
    (stats.rms >= 1.5e-4 && stats.voiced_ratio >= 0.22).then_some(emb)
}

fn local_mic_exclusions(turns: &[SpeechTurn]) -> Vec<Interval> {
    let mut mic: Vec<Interval> = turns
        .iter()
        .filter(|t| t.source == SpeechSource::Microphone && t.end_ms > t.start_ms)
        .map(|t| {
            Interval::new(
                t.start_ms.saturating_sub(MIC_BLEED_GUARD_MS),
                t.end_ms.saturating_add(MIC_BLEED_GUARD_MS),
            )
        })
        .collect();
    mic.sort_by_key(|iv| (iv.start_ms(), iv.end_ms()));
    let mut merged: Vec<Interval> = Vec::with_capacity(mic.len());
    for iv in mic {
        match merged.last_mut() {
            Some(last) if iv.start_ms() <= last.end_ms().saturating_add(MERGE_PAUSE_MS) => {
                *last = Interval::new(last.start_ms(), last.end_ms().max(iv.end_ms()));
            }
            _ => merged.push(iv),
        }
    }
    merged
}

/// Solo remote windows in time order, up to `audio_end_ms`.
///
/// Pauses under 300 ms are merged while building a seed-sized stretch. Longer
/// pauses always split, and so does any pause once the current stretch has
/// reached [`MIN_SEED_MS`], so back-to-back turns by different speakers keep
/// their ASR boundary.
fn candidate_windows(turns: &[SpeechTurn], audio_end_ms: u64) -> Vec<Interval> {
    let mic_exclusions = local_mic_exclusions(turns);
    let mut remote: Vec<Interval> = turns
        .iter()
        .filter(|t| t.source == SpeechSource::System && t.end_ms > t.start_ms)
        .map(|t| Interval::new(t.start_ms, t.end_ms))
        .collect();
    remote.sort_by_key(|iv| (iv.start_ms(), iv.end_ms()));

    let mut stretches: Vec<Interval> = Vec::with_capacity(remote.len());
    for iv in remote {
        match stretches.last_mut() {
            Some(last) => {
                let gap = iv.start_ms().saturating_sub(last.end_ms());
                let cur_dur = last.end_ms().saturating_sub(last.start_ms());
                if gap < MERGE_PAUSE_MS && cur_dur < MIN_SEED_MS {
                    *last = Interval::new(last.start_ms(), last.end_ms().max(iv.end_ms()));
                } else {
                    stretches.push(iv);
                }
            }
            None => stretches.push(iv),
        }
    }

    let mut windows = Vec::new();
    for stretch in stretches {
        for solo in subtract_exclusions(stretch, &mic_exclusions) {
            let dur = solo.end_ms().saturating_sub(solo.start_ms());
            if dur < MIN_SEED_MS {
                continue;
            }
            tile_solo_stretch(solo, audio_end_ms, &mut windows);
        }
    }
    windows
}

fn subtract_exclusions(span: Interval, exclusions: &[Interval]) -> Vec<Interval> {
    let mut pieces = vec![span];
    for ex in exclusions {
        if ex.end_ms() <= span.start_ms() {
            continue;
        }
        if ex.start_ms() >= span.end_ms() {
            break;
        }
        let mut next = Vec::with_capacity(pieces.len() + 1);
        for p in pieces {
            if ex.end_ms() <= p.start_ms() || ex.start_ms() >= p.end_ms() {
                next.push(p);
                continue;
            }
            if ex.start_ms() > p.start_ms() {
                next.push(Interval::new(p.start_ms(), ex.start_ms()));
            }
            if ex.end_ms() < p.end_ms() {
                next.push(Interval::new(ex.end_ms(), p.end_ms()));
            }
        }
        pieces = next;
        if pieces.is_empty() {
            break;
        }
    }
    pieces
}

/// Adds the windows of `solo` that end by `audio_end_ms`. A turn can claim to
/// last far longer than the recording, so tiling stops where the audio does.
fn tile_solo_stretch(solo: Interval, audio_end_ms: u64, out: &mut Vec<Interval>) {
    let start = solo.start_ms();
    let dur = solo.end_ms().saturating_sub(start);
    if dur <= MAX_SEED_MS {
        if solo.end_ms() <= audio_end_ms {
            out.push(solo);
        }
        return;
    }
    let mut tiles = (dur / TARGET_TILE_MS).max(1);
    while dur / tiles > MAX_SEED_MS {
        tiles += 1;
    }
    while tiles > 1 && dur / tiles < MIN_SEED_MS {
        tiles -= 1;
    }
    let edge = |t: u64| start + (u128::from(dur) * u128::from(t) / u128::from(tiles)) as u64;
    for t in 0..tiles {
        let (s, e) = (edge(t), edge(t + 1));
        if e > audio_end_ms {
            break;
        }
        if e.saturating_sub(s) >= MIN_SEED_MS {
            out.push(Interval::new(s, e));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use super::*;
    use crate::campplus::INFERRED_WINDOWS;
    use crate::testing::{
        NoDebug, TempDir, Voice, mic, synthetic_embedder, system, voice, write_wav,
    };

    fn windows(turns: &[SpeechTurn]) -> Vec<(u64, u64)> {
        candidate_windows(turns, 60_000)
            .iter()
            .map(|iv| (iv.start_ms(), iv.end_ms()))
            .collect()
    }

    #[test]
    fn microphone_overlap_is_cut_out_with_a_guard_margin() {
        let turns = [system(0, 6_000), mic(2_000, 3_000)];
        assert_eq!(windows(&turns), [(0, 1_850), (3_150, 6_000)]);
        let close_turns = [system(0, 6_000), mic(2_000, 2_300), mic(2_800, 3_000)];
        assert_eq!(windows(&close_turns), [(0, 1_850), (3_150, 6_000)]);
        assert!(windows(&[system(0, 3_000), mic(1_000, 2_000)]).is_empty());
        assert!(windows(&[mic(0, 6_000)]).is_empty());
    }

    #[test]
    fn short_fragments_join_until_they_can_seed() {
        let turns = [
            system(2_100, 4_000),
            system(0, 1_000),
            system(1_200, 2_000),
            system(5_000, 6_000),
            system(9_000, 7_000),
        ];
        assert_eq!(windows(&turns), [(0, 2_000), (2_100, 4_000)]);
    }

    #[test]
    fn long_speech_is_tiled_without_gaps() {
        assert_eq!(windows(&[system(500, 4_500)]), [(500, 4_500)]);
        let tiles = windows(&[system(1_000, 31_000)]);
        let expected: Vec<(u64, u64)> = (0..12)
            .map(|t| (1_000 + t * 2_500, 3_500 + t * 2_500))
            .collect();
        assert_eq!(tiles, expected);
    }

    #[test]
    fn windows_stop_where_the_audio_does() {
        assert_eq!(windows(&[system(56_000, 60_000)]), [(56_000, 60_000)]);
        assert!(windows(&[system(57_000, 60_001)]).is_empty());
        let huge = windows(&[system(50_000, u64::MAX), mic(u64::MAX - 1, u64::MAX)]);
        assert_eq!(huge.len(), 4);
        assert!(huge.iter().all(|&(start, end)| end - start == 2_400));
        assert!(windows(&[system(u64::MAX - 9_000, u64::MAX)]).is_empty());
    }

    #[test]
    fn more_windows_than_the_limit_are_sampled_evenly() {
        let all: Vec<Interval> = (0..600).map(|i| Interval::new(i, i + 1)).collect();
        assert!(sampled(&[]).is_empty());
        for few in [1, 2, MAX_CANDIDATE_WINDOWS] {
            assert_eq!(sampled(&all[..few]), all[..few]);
        }
        let some = sampled(&all);
        assert_eq!(some.len(), MAX_CANDIDATE_WINDOWS);
        assert_eq!((some[0], some[279]), (all[0], all[599]));
        assert!(some.windows(2).all(|pair| {
            let step = pair[1].start_ms() - pair[0].start_ms();
            (2..=3).contains(&step)
        }));
    }

    #[test]
    fn only_pure_covered_windows_become_seeds() {
        let dir = TempDir::new("seeds-pure");
        let embedder = synthetic_embedder(&dir);
        let clipped = voice(Voice::Low, 2_000)
            .iter()
            .map(|s| (s * 8.0).clamp(-1.0, 1.0))
            .collect();
        let quiet = voice(Voice::Low, 2_000).iter().map(|s| s * 1e-4).collect();
        let samples = [
            voice(Voice::Low, 2_000),
            voice(Voice::High, 2_000),
            voice(Voice::Low, 1_000),
            voice(Voice::High, 1_000),
            clipped,
            quiet,
        ]
        .concat();
        let turns: Vec<SpeechTurn> = (0..6).map(|i| system(i * 2_000, (i + 1) * 2_000)).collect();
        let mut wav = write_wav(&dir, &samples);

        let seeds = extract_seeds(
            &turns,
            &embedder,
            &mut wav,
            &mut SpanCache::default(),
            Instant::now() + Duration::from_secs(600),
            &|| false,
        );

        let spans: Vec<Interval> = seeds.iter().map(|seed| seed.span).collect();
        assert_eq!(
            spans,
            [Interval::new(0, 2_000), Interval::new(2_000, 4_000)]
        );
        assert!(seeds.iter().all(|seed| seed.half_cosine >= HALF_COSINE_MIN));
        assert!(seeds[0].embedding.cosine(&seeds[1].embedding) < HALF_COSINE_MIN);
    }

    #[test]
    fn cancellation_and_the_deadline_stop_before_the_next_window() {
        let dir = TempDir::new("seeds-stop");
        let embedder = synthetic_embedder(&dir);
        let mut wav = write_wav(&dir, &voice(Voice::Low, 8_000));
        let turns: Vec<SpeechTurn> = (0..4).map(|i| system(i * 2_000, (i + 1) * 2_000)).collect();
        let mut cache = SpanCache::default();

        let checks = Cell::new(0);
        let cancel_third = || checks.replace(checks.get() + 1) == 2;
        let later = Instant::now() + Duration::from_secs(600);
        let seeds = extract_seeds(
            &turns,
            &embedder,
            &mut wav,
            &mut cache,
            later,
            &cancel_third,
        );
        assert_eq!((seeds.len(), checks.get()), (2, 3));

        let inferred = INFERRED_WINDOWS.get();
        let passed = Instant::now();
        let seeds = extract_seeds(&turns, &embedder, &mut wav, &mut cache, passed, &|| false);
        assert!(seeds.is_empty());
        assert_eq!(INFERRED_WINDOWS.get(), inferred);
    }

    #[test]
    fn seeds_have_no_debug_output() {
        <Seed as NoDebug<_>>::holds();
    }
}
