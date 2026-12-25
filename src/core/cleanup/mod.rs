//! Optional `CleanupTaggerV3.1` core (off by default).
//! Ported from Hex `src/dictation/cleanup/v2/` @b39767204, MIT; see `THIRD_PARTY_NOTICES.md`.

pub mod bpe;
pub mod config;

/// Prefix tokens required when a v3 runtime enables `prefix_tokens`.
pub const PREFIX_TOKENS: [&str; 5] = [
    "<asr:qwen3>",
    "<asr:parakeet>",
    "<asr:apple>",
    "<style:prose>",
    "<style:casual>",
];
