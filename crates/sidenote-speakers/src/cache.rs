//! Per-meeting in-RAM memo of span embeddings, and of spans that had none.
//!
//! Biometric privacy invariant: every embedding lives strictly in process RAM
//! for a single recording and zeroizes when the cache drops it.
//!
//! Adapted from Hex `src/meeting/speakers/voiceprints/cache.rs` at `26e54a836`.

use std::collections::{HashMap, HashSet};

use crate::campplus::{CampPlus, Embedding};
use crate::fbank::{FbankExtractor, SignalStats};
use crate::wav::WavSpanReader;

/// Maximum cached span embeddings, and maximum remembered empty spans, per
/// meeting. Past it the older half of the embeddings, or every empty span, goes.
const MAX_CACHED_SPANS: usize = 2_048;

/// Remembers the embedding of each audio span of one meeting.
///
/// Spans are known by time alone, so one cache serves one recording and is
/// dropped with it. Only spans the file fully covers are remembered, so one
/// that ran past the end of the audio is read again. Never serialized, logged
/// or persisted.
#[derive(Default)]
pub struct SpanCache {
    spans: HashMap<(u64, u64, bool), (Embedding, SignalStats)>,
    empty_spans: HashSet<(u64, u64, bool)>,
}

impl SpanCache {
    fn insert_bounded(&mut self, key: (u64, u64, bool), value: (Embedding, SignalStats)) {
        if self.spans.len() >= MAX_CACHED_SPANS {
            let mut starts: Vec<u64> = self.spans.keys().map(|&(s, _, _)| s).collect();
            starts.sort_unstable();
            let cutoff = starts[starts.len() / 2];
            self.spans.retain(|&(s, _, _), _| s > cutoff);
            if self.spans.len() >= MAX_CACHED_SPANS {
                self.spans.clear();
            }
        }
        self.spans.insert(key, value);
    }

    fn insert_empty(&mut self, key: (u64, u64, bool)) {
        if self.empty_spans.len() >= MAX_CACHED_SPANS {
            self.empty_spans.clear();
        }
        self.empty_spans.insert(key);
    }

    /// The voice in `[start_ms, end_ms)` of `wav` and how much of it is speech,
    /// or `None` when the span is too short or holds no usable signal.
    pub fn embed_span(
        &mut self,
        embedder: &CampPlus,
        wav: &mut WavSpanReader,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<(Embedding, SignalStats)> {
        let key = (start_ms, end_ms, false);
        if let Some(cached) = self.spans.get(&key) {
            return Some(cached.clone());
        }
        if self.empty_spans.contains(&key) {
            return None;
        }
        let (slice, complete) = wav.read_range_ms(start_ms, end_ms)?;
        if slice.len() <= 400 {
            if complete {
                self.insert_empty(key);
            }
            return None;
        }
        let stats = FbankExtractor::signal_stats(&slice);
        let Some(emb) = embedder.embed(&slice) else {
            if complete {
                self.insert_empty(key);
            }
            return None;
        };
        let value = (emb, stats);
        if complete {
            self.insert_bounded(key, value.clone());
        }
        Some(value)
    }

    /// [`Self::embed_span`] for short turns, through
    /// [`CampPlus::embed_short_padded`]. Remembered apart from it.
    pub fn embed_short_padded(
        &mut self,
        embedder: &CampPlus,
        wav: &mut WavSpanReader,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<(Embedding, SignalStats)> {
        let key = (start_ms, end_ms, true);
        if let Some(cached) = self.spans.get(&key) {
            return Some(cached.clone());
        }
        if self.empty_spans.contains(&key) {
            return None;
        }
        let (slice, complete) = wav.read_range_ms(start_ms, end_ms)?;
        if slice.len() <= 400 {
            if complete {
                self.insert_empty(key);
            }
            return None;
        }
        let stats = FbankExtractor::signal_stats(&slice);
        let Some(emb) = embedder.embed_short_padded(&slice) else {
            if complete {
                self.insert_empty(key);
            }
            return None;
        };
        let value = (emb, stats);
        if complete {
            self.insert_bounded(key, value.clone());
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::campplus::INFERRED_WINDOWS;
    use crate::testing::{NoDebug, TempDir, Voice, synthetic_embedder, voice, write_wav};

    fn value() -> (Embedding, SignalStats) {
        let embedding = Embedding::from_raw(vec![1.0, 0.0]).unwrap();
        (embedding, SignalStats::default())
    }

    #[test]
    fn a_span_is_embedded_once_for_each_kind() {
        let dir = TempDir::new("cache-hit");
        let embedder = synthetic_embedder(&dir);
        let mut samples = voice(Voice::Low, 2_000);
        samples.extend(voice(Voice::High, 2_000));
        let mut wav = write_wav(&dir, &samples);
        let mut cache = SpanCache::default();

        let (low, stats) = cache.embed_span(&embedder, &mut wav, 0, 2_000).unwrap();
        assert!(stats.voiced_ratio > 0.35);
        let (high, _) = cache.embed_span(&embedder, &mut wav, 2_000, 4_000).unwrap();
        assert!(low.cosine(&high) < 0.6);
        cache
            .embed_short_padded(&embedder, &mut wav, 0, 500)
            .unwrap();
        assert!(!cache.spans.contains_key(&(0, 500, false)));

        let inferred = INFERRED_WINDOWS.get();
        let (again, _) = cache.embed_span(&embedder, &mut wav, 0, 2_000).unwrap();
        cache
            .embed_short_padded(&embedder, &mut wav, 0, 500)
            .unwrap();
        assert_eq!(INFERRED_WINDOWS.get(), inferred);
        assert!(again.as_slice() == low.as_slice());
        assert_eq!(cache.spans.len(), 3);
    }

    #[test]
    fn only_spans_the_file_covers_are_remembered() {
        let dir = TempDir::new("cache-incomplete");
        let embedder = synthetic_embedder(&dir);
        let speech = voice(Voice::Low, 2_000);
        let mut cache = SpanCache::default();

        let mut short = write_wav(&dir, &speech[..320]);
        for (end_ms, remembered) in [(1_000, 0), (20, 2)] {
            let long = cache.embed_span(&embedder, &mut short, 0, end_ms);
            let padded = cache.embed_short_padded(&embedder, &mut short, 0, end_ms);
            assert!(long.is_none() && padded.is_none());
            assert_eq!(cache.empty_spans.len(), remembered, "0..{end_ms}");
        }

        let mut grown = write_wav(&dir, &speech);
        for (end_ms, remembered) in [(3_000, 0), (1_000, 1)] {
            let found = cache.embed_span(&embedder, &mut grown, 0, end_ms);
            assert!(found.is_some());
            assert_eq!(cache.spans.len(), remembered, "0..{end_ms}");
        }
    }

    #[test]
    fn a_full_cache_drops_its_older_half() {
        let mut cache = SpanCache::default();
        let limit = MAX_CACHED_SPANS as u64;
        for start in 0..limit {
            cache.insert_bounded((start, start + 1, false), value());
        }
        assert_eq!(cache.spans.len(), MAX_CACHED_SPANS);
        cache.insert_bounded((limit, limit + 1, false), value());
        assert_eq!(cache.spans.len(), MAX_CACHED_SPANS / 2);
        let oldest = cache.spans.keys().map(|&(start, _, _)| start).min();
        assert_eq!(oldest, Some(limit / 2 + 1));
        assert!(cache.spans.contains_key(&(limit, limit + 1, false)));
    }

    #[test]
    fn a_full_cache_of_spans_with_one_start_is_emptied() {
        let mut cache = SpanCache::default();
        for end in 0..=MAX_CACHED_SPANS as u64 {
            cache.insert_bounded((0, end, false), value());
        }
        assert_eq!(cache.spans.len(), 1);
    }

    #[test]
    fn remembered_empty_spans_are_bounded() {
        let mut cache = SpanCache::default();
        for start in 0..MAX_CACHED_SPANS as u64 {
            cache.insert_empty((start, start + 1, false));
        }
        assert_eq!(cache.empty_spans.len(), MAX_CACHED_SPANS);
        cache.insert_empty((0, 1, true));
        assert_eq!(cache.empty_spans.len(), 1);
    }

    #[test]
    fn voices_have_no_debug_output() {
        <Embedding as NoDebug<_>>::holds();
        <SpanCache as NoDebug<_>>::holds();
    }
}
