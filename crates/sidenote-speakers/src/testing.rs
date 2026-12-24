//! Generated audio and a generated model for this crate's tests.
//!
//! Adapted from Hex `src/meeting/speakers/diarize/tests.rs` at `26e54a836`.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::campplus::CampPlus;
use crate::seeds::{SpeechSource, SpeechTurn};
use crate::wav::WavSpanReader;

/// Fails to compile where `holds` is called on a type that implements `Debug`,
/// because both implementations then apply.
pub(crate) trait NoDebug<Marker> {
    fn holds() {}
}

impl<T> NoDebug<()> for T {}
impl<T: std::fmt::Debug> NoDebug<u8> for T {}

/// A folder of its own for one test, removed when dropped.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sidenote-speakers-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A WAV file with a plain 44-byte header.
fn wav(tag: u16, bits: u16, channels: u16, sample_rate: u32, data: &[u8]) -> Vec<u8> {
    let block = channels * (bits / 8);
    let size = data.len() as u32;
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&sample_rate.wrapping_mul(u32::from(block)).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(data);
    out
}

pub(crate) fn pcm16_wav(channels: u16, sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    wav(1, 16, channels, sample_rate, &data)
}

pub(crate) fn float_wav(channels: u16, sample_rate: u32, samples: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    wav(3, 32, channels, sample_rate, &data)
}

/// Writes `samples` as the folder's 16 kHz mono `system.wav` and opens it.
pub(crate) fn write_wav(dir: &TempDir, samples: &[f32]) -> WavSpanReader {
    let path = dir.path("system.wav");
    fs::write(&path, float_wav(1, 16_000, samples)).unwrap();
    WavSpanReader::open(&path).unwrap()
}

/// A turn heard on the system track.
pub(crate) fn system(start_ms: u64, end_ms: u64) -> SpeechTurn {
    SpeechTurn {
        source: SpeechSource::System,
        start_ms,
        end_ms,
    }
}

/// A turn heard on the microphone.
pub(crate) fn mic(start_ms: u64, end_ms: u64) -> SpeechTurn {
    SpeechTurn {
        source: SpeechSource::Microphone,
        start_ms,
        end_ms,
    }
}

/// Synthetic voices, which the generated model tells apart.
#[derive(Clone, Copy)]
pub(crate) enum Voice {
    Low,
    /// The speaker of [`Voice::Low`] on another headset.
    LowOtherHeadset,
    Mid,
    High,
    Top,
    /// [`Voice::Low`] and [`Voice::Mid`] at once, equally loud to the model.
    LowAndMid,
}

impl Voice {
    /// For each person speaking: syllables a second, pitch, how far and how
    /// often it sweeps, its level, and its overtone's level and ratio.
    fn people(self) -> &'static [[f32; 7]] {
        match self {
            Voice::Low => &[[4.6, 185.0, 28.0, 5.3, 0.28, 0.14, 1.6]],
            Voice::LowOtherHeadset => &[[4.6, 188.0, 29.0, 5.3, 0.24, 0.17, 1.6]],
            Voice::Mid => &[[5.1, 740.0, 95.0, 6.1, 0.27, 0.13, 1.35]],
            Voice::High => &[[5.6, 2_050.0, 240.0, 6.9, 0.27, 0.12, 1.28]],
            Voice::Top => &[[6.1, 5_100.0, 520.0, 7.7, 0.27, 0.11, 1.18]],
            Voice::LowAndMid => &[
                [4.6, 185.0, 28.0, 5.3, 0.36, 0.18, 1.6],
                [5.1, 740.0, 95.0, 6.1, 0.14, 0.07, 1.35],
            ],
        }
    }
}

/// `ms` milliseconds of syllable-shaped speech in one voice, at 16 kHz.
pub(crate) fn voice(voice: Voice, ms: usize) -> Vec<f32> {
    let two_pi = 2.0 * std::f32::consts::PI;
    let mut samples: Vec<f32> = (0..ms * 16).map(room_floor).collect();
    for &[
        syllables,
        base,
        sweep,
        sweep_hz,
        level,
        overtone_level,
        overtone,
    ] in voice.people()
    {
        let mut phase = 0.0_f32;
        for (k, sample) in samples.iter_mut().enumerate() {
            let t = k as f32 / 16_000.0;
            let s = 0.5 + 0.5 * (two_pi * syllables * t).sin();
            let env = 0.04 + 0.96 * s * s;
            let hz = base + sweep * (two_pi * sweep_hz * t).sin();
            phase += two_pi * hz / 16_000.0;
            *sample += env * (level * phase.sin() + overtone_level * (overtone * phase).sin());
        }
    }
    samples
}

fn room_floor(k: usize) -> f32 {
    let h = (k as u32)
        .wrapping_mul(747_796_405)
        .wrapping_add(2_891_336_453);
    let u = ((h >> 9) as f32) / ((1_u32 << 23) as f32) - 0.5;
    0.0025 * u
}

fn encode_proto_bytes(tag: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(tag);
    let mut len = payload.len();
    while len >= 0x80 {
        out.push((len as u8) | 0x80);
        len >>= 7;
    }
    out.push(len as u8);
    out.extend_from_slice(payload);
}

/// Loads [`synthetic_model`].
pub(crate) fn synthetic_embedder(dir: &TempDir) -> CampPlus {
    CampPlus::from_path(&synthetic_model(dir)).unwrap()
}

/// Writes a minimal ONNX v6 (opset 11) model computing
/// `ReduceMean(Abs(x), axes=[1], keepdims=0)` over `[1, 200, 80] -> [1, 80]`, so
/// tests exercise `CampPlus` and its features end to end without the real model.
pub(crate) fn synthetic_model(dir: &TempDir) -> PathBuf {
    let tensor_float_type = {
        let mut tensor = Vec::new();
        tensor.extend_from_slice(&[0x08, 0x01]);
        let mut tp = Vec::new();
        encode_proto_bytes(0x0a, &tensor, &mut tp);
        tp
    };
    let value_info = |name: &[u8]| {
        let mut vi = Vec::new();
        encode_proto_bytes(0x0a, name, &mut vi);
        encode_proto_bytes(0x12, &tensor_float_type, &mut vi);
        vi
    };
    let abs_node = {
        let mut n = Vec::new();
        encode_proto_bytes(0x0a, b"x", &mut n);
        encode_proto_bytes(0x12, b"a", &mut n);
        encode_proto_bytes(0x22, b"Abs", &mut n);
        n
    };
    let reduce_node = {
        let mut axes_attr = Vec::new();
        encode_proto_bytes(0x0a, b"axes", &mut axes_attr);
        axes_attr.extend_from_slice(&[0x40, 0x01, 0xa0, 0x01, 0x07]);
        let mut keep_attr = Vec::new();
        encode_proto_bytes(0x0a, b"keepdims", &mut keep_attr);
        keep_attr.extend_from_slice(&[0x18, 0x00, 0xa0, 0x01, 0x02]);
        let mut n = Vec::new();
        encode_proto_bytes(0x0a, b"a", &mut n);
        encode_proto_bytes(0x12, b"y", &mut n);
        encode_proto_bytes(0x22, b"ReduceMean", &mut n);
        encode_proto_bytes(0x2a, &axes_attr, &mut n);
        encode_proto_bytes(0x2a, &keep_attr, &mut n);
        n
    };
    let mut graph = Vec::new();
    encode_proto_bytes(0x0a, &abs_node, &mut graph);
    encode_proto_bytes(0x0a, &reduce_node, &mut graph);
    encode_proto_bytes(0x12, b"synth_diarize_embedder", &mut graph);
    encode_proto_bytes(0x5a, &value_info(b"x"), &mut graph);
    encode_proto_bytes(0x62, &value_info(b"y"), &mut graph);

    let mut model = vec![0x08, 0x06];
    encode_proto_bytes(0x3a, &graph, &mut model);
    encode_proto_bytes(0x42, &[0x10, 11], &mut model);
    let path = dir.path("model.onnx");
    fs::write(&path, model).unwrap();
    path
}
