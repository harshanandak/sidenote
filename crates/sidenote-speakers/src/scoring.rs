//! Scores each remote turn against the voices found in a recording, and
//! numbers the voices that spoke enough.
//!
//! A turn is left without a voice when it is too short, spoken over, or close
//! to a second voice. Turns are never split, merged, added or reordered.
//!
//! Adapted from Hex `src/meeting/speakers/diarize/resegment.rs` at `26e54a836`.

use crate::cache::SpanCache;
use crate::campplus::CampPlus;
use crate::cluster::{ClusterMatch, ClusteredVoices, MIN_CLUSTER_SEEDS, VoiceClusterProfile};
use crate::diarize::{NotRun, Stop};
use crate::evidence::Interval;
use crate::seeds::{SpeechSource, SpeechTurn};
use crate::wav::WavSpanReader;

/// Minimum attributed speech required per cluster to retain a split (`8.0 s`).
const MIN_CLUSTER_SPEECH_MS: u64 = 8_000;
/// Minimum remote turn duration eligible for voice scoring (`240 ms`).
const MIN_TURN_MS: u64 = 240;
/// Boundary below which short-turn padding and stricter margins apply.
const SHORT_TURN_MS: u64 = 600;
/// Boundary above which standard multi-crop margins apply.
const MEDIUM_TURN_MS: u64 = 1_200;
/// Maximum gap within which a `< 600 ms` turn receives continuity hysteresis.
const CONTINUITY_GAP_MS: u64 = 1_200;

/// The voice number of each turn, in the order of `turns`. All are `None` when
/// fewer than two voices spoke enough.
///
/// Checks `stop` before each turn.
pub(crate) fn label_turns(
    turns: &[SpeechTurn],
    voices: &ClusteredVoices,
    embedder: &CampPlus,
    wav: &mut WavSpanReader,
    cache: &mut SpanCache,
    stop: &Stop<'_>,
) -> Result<Vec<Option<usize>>, NotRun> {
    if voices.profiles.len() < 2 {
        return Ok(vec![None; turns.len()]);
    }
    let mic_spans = raw_microphone_spans(turns);
    let mut assignments = Vec::with_capacity(turns.len());
    let mut prev_remote: Option<(usize, u64)> = None;

    for turn in turns {
        stop.check()?;
        if turn.source != SpeechSource::System
            || turn.end_ms <= turn.start_ms
            || !wav.covers_ms(turn.end_ms)
        {
            assignments.push(None);
            continue;
        }
        let chosen = score_turn(turn, &mic_spans, prev_remote, voices, embedder, wav, cache);
        if let Some(c) = chosen {
            prev_remote = Some((c, turn.end_ms));
        }
        assignments.push(chosen);
    }
    Ok(number_voices(turns, &assignments, &voices.profiles))
}

/// Drops clusters with too little speech, then numbers the rest from 0 by when
/// each is first heard, tie-broken by first purity-seed timestamp.
fn number_voices(
    turns: &[SpeechTurn],
    assignments: &[Option<usize>],
    profiles: &[VoiceClusterProfile],
) -> Vec<Option<usize>> {
    let mut attributed_ms = vec![0_u64; profiles.len()];
    let mut first_heard_ms = vec![u64::MAX; profiles.len()];
    for (turn, assigned) in turns.iter().zip(assignments) {
        if let Some(c) = *assigned {
            let dur_ms = turn.end_ms.saturating_sub(turn.start_ms);
            attributed_ms[c] = attributed_ms[c].saturating_add(dur_ms);
            first_heard_ms[c] = first_heard_ms[c].min(turn.start_ms);
        }
    }

    let mut active: Vec<usize> = (0..profiles.len())
        .filter(|&c| {
            let speech_mass = attributed_ms[c].max(profiles[c].seed_speech_ms);
            profiles[c].seed_count >= MIN_CLUSTER_SEEDS
                && attributed_ms[c] > 0
                && speech_mass >= MIN_CLUSTER_SPEECH_MS
        })
        .collect();
    if active.len() < 2 {
        return vec![None; assignments.len()];
    }
    active.sort_by_key(|&c| (first_heard_ms[c], profiles[c].first_seed_ms));

    assignments
        .iter()
        .map(|assigned| assigned.and_then(|c| active.iter().position(|&a| a == c)))
        .collect()
}

fn score_turn(
    turn: &SpeechTurn,
    mic_spans: &[Interval],
    prev_remote: Option<(usize, u64)>,
    voices: &ClusteredVoices,
    embedder: &CampPlus,
    wav: &mut WavSpanReader,
    cache: &mut SpanCache,
) -> Option<usize> {
    let (mut start_ms, mut end_ms) = (turn.start_ms, turn.end_ms);
    let dur_ms = end_ms.saturating_sub(start_ms);
    if dur_ms < MIN_TURN_MS {
        return None;
    }

    let mic_ov = overlap_ms(Interval::new(start_ms, end_ms), mic_spans);
    if mic_ov > 0 {
        if dur_ms < MEDIUM_TURN_MS && mic_ov * 2 >= dur_ms {
            return None;
        }
        if let Some(clean) = longest_clean_subspan(Interval::new(start_ms, end_ms), mic_spans)
            && clean.end_ms().saturating_sub(clean.start_ms()) >= 750
        {
            start_ms = clean.start_ms();
            end_ms = clean.end_ms();
        } else if mic_ov * 4 >= dur_ms * 3 {
            return None;
        }
    }

    let span_dur = end_ms.saturating_sub(start_ms);
    let (emb, is_short) = if span_dur < SHORT_TURN_MS {
        let (e, stats) = cache.embed_short_padded(embedder, wav, start_ms, end_ms)?;
        if stats.rms < 2e-4 || stats.voiced_ratio < 0.28 || stats.peak >= 0.998 {
            return None;
        }
        (e, true)
    } else if let Some((e, stats)) = cache.embed_span(embedder, wav, start_ms, end_ms) {
        if stats.rms < 2e-4 || stats.peak >= 0.998 {
            return None;
        }
        if stats.voiced_ratio < 0.24 {
            let (pe, pstats) = cache.embed_short_padded(embedder, wav, start_ms, end_ms)?;
            if pstats.rms < 2e-4 || pstats.voiced_ratio < 0.22 {
                return None;
            }
            (pe, span_dur < MEDIUM_TURN_MS)
        } else {
            (e, false)
        }
    } else {
        let (pe, pstats) = cache.embed_short_padded(embedder, wav, start_ms, end_ms)?;
        if pstats.rms < 2e-4 || pstats.voiced_ratio < 0.25 {
            return None;
        }
        (pe, true)
    };

    let ranked = voices.rank(&emb);
    if ranked.len() < 2 {
        return None;
    }

    if is_short {
        decide_short_turn(&ranked, turn.start_ms, prev_remote, voices)
    } else if span_dur < MEDIUM_TURN_MS {
        let (top, second) = (ranked[0], ranked[1]);
        if is_cocktail_overlap(top, second, voices) {
            return None;
        }
        let disc_margin = top.disc_cos - second.disc_cos;
        let raw_margin = top.raw_cos - second.raw_cos;
        (top.raw_cos >= 0.45 && disc_margin >= 0.06 && raw_margin >= 0.05 && top.as_norm >= 0.9)
            .then_some(top.cluster_index)
    } else {
        let (top, second) = (ranked[0], ranked[1]);
        if is_cocktail_overlap(top, second, voices) {
            return None;
        }
        let disc_margin = top.disc_cos - second.disc_cos;
        let raw_margin = top.raw_cos - second.raw_cos;
        (top.raw_cos >= 0.42 && disc_margin >= 0.04 && raw_margin >= 0.04 && top.as_norm >= 0.8)
            .then_some(top.cluster_index)
    }
}

fn decide_short_turn(
    ranked: &[ClusterMatch],
    turn_start_ms: u64,
    prev_remote: Option<(usize, u64)>,
    voices: &ClusteredVoices,
) -> Option<usize> {
    let cont_cluster = prev_remote
        .filter(|&(_, prev_end)| turn_start_ms.saturating_sub(prev_end) <= CONTINUITY_GAP_MS)
        .map(|(c, _)| c);

    let mut adjusted: Vec<(f32, ClusterMatch)> = ranked
        .iter()
        .copied()
        .map(|m| {
            let bonus = if cont_cluster == Some(m.cluster_index) && m.raw_cos >= 0.48 {
                0.03
            } else {
                0.0
            };
            (m.disc_cos + bonus, m)
        })
        .collect();
    adjusted.sort_by(|a, b| b.0.total_cmp(&a.0));

    let (top_adj, top) = adjusted[0];
    let (sec_adj, second) = adjusted[1];
    if is_cocktail_overlap(top, second, voices) {
        return None;
    }
    let min_raw = if cont_cluster == Some(top.cluster_index) {
        0.48
    } else {
        0.54
    };
    let min_margin = if cont_cluster == Some(top.cluster_index) {
        0.09
    } else {
        0.12
    };
    (top.raw_cos >= min_raw && (top_adj - sec_adj) >= min_margin && top.as_norm >= 1.1)
        .then_some(top.cluster_index)
}

fn is_cocktail_overlap(top: ClusterMatch, second: ClusterMatch, voices: &ClusteredVoices) -> bool {
    let raw_margin = top.raw_cos - second.raw_cos;
    if second.raw_cos >= 0.48 && raw_margin < 0.11 {
        return true;
    }
    let p = voices
        .raw_centroid_cosine(top.cluster_index, second.cluster_index)
        .clamp(0.0, 0.95);
    let ortho_denom = (1.0 - p * p).max(0.04).sqrt();
    let ortho_proj = (second.raw_cos - top.raw_cos * p) / ortho_denom;
    if ortho_proj < 0.22 {
        return false;
    }
    let residual_norm = (1.0 - (top.raw_cos * top.raw_cos).min(0.99)).sqrt();
    let partial_corr = ortho_proj / residual_norm;
    partial_corr >= 0.50
}

fn raw_microphone_spans(turns: &[SpeechTurn]) -> Vec<Interval> {
    let mut mic: Vec<Interval> = turns
        .iter()
        .filter(|t| t.source == SpeechSource::Microphone && t.end_ms > t.start_ms)
        .map(|t| Interval::new(t.start_ms, t.end_ms))
        .collect();
    mic.sort_by_key(|iv| (iv.start_ms(), iv.end_ms()));
    let mut merged: Vec<Interval> = Vec::with_capacity(mic.len());
    for iv in mic {
        match merged.last_mut() {
            Some(last) if iv.start_ms() <= last.end_ms() => {
                *last = Interval::new(last.start_ms(), last.end_ms().max(iv.end_ms()));
            }
            _ => merged.push(iv),
        }
    }
    merged
}

fn overlap_ms(span: Interval, others: &[Interval]) -> u64 {
    let mut total = 0_u64;
    for iv in others {
        if iv.end_ms() <= span.start_ms() {
            continue;
        }
        if iv.start_ms() >= span.end_ms() {
            break;
        }
        let s = span.start_ms().max(iv.start_ms());
        let e = span.end_ms().min(iv.end_ms());
        total += e.saturating_sub(s);
    }
    total
}

fn longest_clean_subspan(span: Interval, exclusions: &[Interval]) -> Option<Interval> {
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
    }
    pieces
        .into_iter()
        .max_by_key(|p| p.end_ms().saturating_sub(p.start_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{mic, system};

    fn matched(cluster_index: usize, cos: f32, as_norm: f32) -> ClusterMatch {
        ClusterMatch {
            cluster_index,
            raw_cos: cos,
            disc_cos: cos,
            as_norm,
        }
    }

    #[test]
    fn microphone_overlap_is_measured_and_cut_out() {
        let turns = [
            mic(2_900, 9_000),
            system(0, 9_000),
            mic(0, 1_100),
            mic(1_100, 1_200),
            mic(1_500, 1_700),
            mic(8_000, 7_000),
        ];
        let spans = raw_microphone_spans(&turns);
        assert_eq!(
            spans,
            [
                Interval::new(0, 1_200),
                Interval::new(1_500, 1_700),
                Interval::new(2_900, 9_000)
            ]
        );
        let turn = Interval::new(1_000, 3_000);
        assert_eq!(overlap_ms(turn, &spans), 500);
        assert_eq!(
            longest_clean_subspan(turn, &spans),
            Some(Interval::new(1_700, 2_900))
        );
        assert_eq!(longest_clean_subspan(Interval::new(100, 900), &spans), None);
    }

    #[test]
    fn a_short_turn_needs_less_when_the_same_voice_was_just_heard() {
        let voices = ClusteredVoices::default();
        let decide = |top_cos, other_cos, start_ms, prev| {
            let ranked = [matched(0, top_cos, 1.5), matched(1, other_cos, 0.0)];
            decide_short_turn(&ranked, start_ms, prev, &voices)
        };
        assert_eq!(decide(0.60, 0.1, 5_000, None), Some(0));
        assert_eq!(decide(0.50, 0.1, 5_000, None), None);
        assert_eq!(decide(0.50, 0.1, 5_000, Some((0, 3_800))), Some(0));
        assert_eq!(decide(0.50, 0.1, 5_000, Some((0, 3_799))), None);
        assert_eq!(decide(0.50, 0.1, 5_000, Some((1, 4_900))), None);
        assert_eq!(decide(0.60, 0.5, 5_000, Some((0, 4_900))), None);
    }
}
