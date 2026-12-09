//! A [`crate::Transcriber`] backed by the `sidenote-asr` worker process: spawns it
//! hidden, speaks [`crate::protocol`], restarts it after a crash.
//!
//! Wave 1 slice W7. New code; see ADR 0011.
