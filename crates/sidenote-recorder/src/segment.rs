//! Pause segmentation: cuts a live track into transcription chunks at natural
//! pauses, with a hard upper bound on chunk length.
//!
//! Wave 1 slice W2. Adapted from Hex `src/transcription/pause_segmenter.rs` (MIT);
//! see ADR 0011.
