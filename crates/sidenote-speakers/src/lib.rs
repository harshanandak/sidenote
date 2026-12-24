//! Speaker voice features and embeddings for Sidenote's native meeting recorder.
//!
//! [`CampPlus`] loads a 3D-Speaker CAM++ ONNX model from a path and turns 16 kHz
//! mono speech into an [`Embedding`]. [`FbankExtractor`] computes the log-Mel
//! features the model reads and measures how much of a clip is speech.
//!
//! Parts of this crate are adapted from Hex (<https://github.com/anomalyco/hex>, MIT);
//! see `THIRD_PARTY_NOTICES.md` at the repository root.

mod campplus;
mod fbank;

pub use campplus::{CampPlus, Embedding};
pub use fbank::{FbankExtractor, SignalStats};
