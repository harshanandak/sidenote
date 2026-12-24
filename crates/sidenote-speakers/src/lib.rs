//! Tells the remote speakers in a recorded meeting apart, for Sidenote's native
//! meeting recorder.
//!
//! [`label_voices`] is the whole of it: given a 3D-Speaker CAM++ ONNX model, the
//! recording of everyone else on the call and when each [`SpeechTurn`] was
//! spoken, it returns a voice number for each turn it is sure of, or [`NotRun`].
//! Nothing it learns about a voice outlives the call or is written anywhere.
//!
//! Parts of this crate are adapted from Hex (<https://github.com/anomalyco/hex>, MIT);
//! see `THIRD_PARTY_NOTICES.md` at the repository root.

mod cache;
#[cfg(test)]
mod call_tests;
mod campplus;
mod cluster;
mod diarize;
mod evidence;
mod fbank;
mod scoring;
mod seeds;
#[cfg(test)]
mod testing;
mod wav;

pub use diarize::{NotRun, label_voices};
pub use seeds::{SpeechSource, SpeechTurn};
