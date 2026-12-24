//! Speaker voice features and embeddings for Sidenote's native meeting recorder.
//!
//! [`CampPlus`] loads a 3D-Speaker CAM++ ONNX model from a path and turns 16 kHz
//! mono speech into an [`Embedding`]. [`FbankExtractor`] computes the log-Mel
//! features the model reads and measures how much of a clip is speech.
//! [`WavSpanReader`] reads short spans of a recording, and [`SpanCache`]
//! remembers their embeddings for one meeting. [`extract_seeds`] picks the
//! windows where one remote voice is heard clearly, each a [`Seed`],
//! and [`cluster_seeds`] groups them into [`ClusteredVoices`].
//!
//! Parts of this crate are adapted from Hex (<https://github.com/anomalyco/hex>, MIT);
//! see `THIRD_PARTY_NOTICES.md` at the repository root.

mod cache;
mod campplus;
mod cluster;
mod evidence;
mod fbank;
mod seeds;
#[cfg(test)]
mod testing;
mod wav;

pub use cache::SpanCache;
pub use campplus::{CampPlus, Embedding};
pub use cluster::{ClusterMatch, ClusteredVoices, VoiceClusterProfile, cluster_seeds};
pub use evidence::Interval;
pub use fbank::{FbankExtractor, SignalStats};
pub use seeds::{Seed, SpeechSource, SpeechTurn, extract_seeds};
pub use wav::WavSpanReader;
