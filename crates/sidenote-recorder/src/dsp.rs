//! Signal helpers: input level metering, downmix to mono, and streaming resampling
//! to [`crate::ASR_SAMPLE_RATE`].
//!
//! Wave 1 slice W2. Adapted from Hex `src/audio/input_level.rs` and
//! `src/audio/mix_format.rs` (MIT); see ADR 0011.
