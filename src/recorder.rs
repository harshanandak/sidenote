//! The app's side of the recorder seam (ADR 0011): which backend records, and the
//! adapters that put Hex and the ONNX Indic models behind the `sidenote_recorder` traits.

pub use sidenote_recorder::{BackendKind, RecorderBackend, Transcriber};

pub mod hex_backend;
#[cfg(feature = "asr-runtime")]
pub mod onnx_transcriber;
