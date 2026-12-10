//! Ported from Hex `src/transcription/gguf_header.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved.
//! Reads a GGUF file's header (metadata and tensor table) without loading
//! any weights, so an imported speech model is checked before transcribe.cpp
//! ever sees it. Every count and length is bounded: the file comes from the
//! person's disk and may be anything.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The error `read` returns. Hex used `color_eyre`; Sidenote's recorder crate avoids that dependency, so this is a boxed standard error with the same messages.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

macro_rules! bail {
    ($($arg:tt)*) => {
        return Err(format!($($arg)*).into())
    };
}

macro_rules! eyre {
    ($($arg:tt)*) => {
        Into::<Box<dyn std::error::Error + Send + Sync>>::into(format!($($arg)*))
    };
}

const MAGIC: &[u8; 4] = b"GGUF";
const MAX_KEYS: u64 = 1 << 20;
const MAX_TENSORS: u64 = 1 << 20;
const MAX_STRING: u64 = 1 << 24;
const MAX_ARRAY: u64 = 1 << 26;
const MAX_DIMS: u32 = 8;
const MAX_NESTING: u32 = 32;
const DEFAULT_ALIGNMENT: u64 = 32;

/// The ggml tensor types every Hex build runs on Metal and on Vulkan (the
/// Linux and Windows builds embed Vulkan shaders for these alone).
pub const SUPPORTED_TENSOR_TYPES: [(u32, &str); 3] = [(0, "F32"), (1, "F16"), (8, "Q8_0")];

/// The ggml K-quant types, which Metal's kernels and the CPU run and the
/// Vulkan builds have no shaders for (Smaller model files: macOS, or Linux
/// and Windows on the CPU). Their IDs are `GGML_TYPE_Q4_K`, `GGML_TYPE_Q5_K`,
/// and `GGML_TYPE_Q6_K`. Adapted from Hex `gguf_header.rs` (MIT, hex 61e701856).
pub const K_QUANT_TENSOR_TYPES: [(u32, &str); 3] = [(12, "Q4_K"), (13, "Q5_K"), (14, "Q6_K")];

/// Whether K-quant weights run with the speech engine on the CPU: Metal has
/// their kernels on macOS, while the Linux and Windows Vulkan builds embed
/// shaders only for the catalog's types, so there only the CPU runs them
/// (Hex #3590, adapted: Sidenote's recorder has no Labs toggle, so the CPU
/// engine choice is the whole gate).
pub fn k_quants_run_on_cpu_engine(cpu_engine: bool) -> bool {
    cfg!(target_os = "macos") || cpu_engine
}

/// The tensor types an import may use: the standard set, plus the K quants
/// while they run here. Adapted from Hex's `TensorTypes`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TensorTypes {
    pub k_quants: bool,
}

impl TensorTypes {
    /// F32, F16, and Q8_0 only: what every backend runs.
    pub const STANDARD: Self = Self { k_quants: false };
    /// The standard types plus the K quants (Smaller model files).
    pub const WITH_K_QUANTS: Self = Self { k_quants: true };

    /// The types for a speech engine on the CPU (`cpu_engine`), or on the
    /// GPU: K quants only where they run.
    pub fn for_cpu_engine(cpu_engine: bool) -> Self {
        if k_quants_run_on_cpu_engine(cpu_engine) {
            Self::WITH_K_QUANTS
        } else {
            Self::STANDARD
        }
    }

    /// Every type name these types allow, joined for a refusal message.
    pub fn names(self) -> String {
        let mut names: Vec<&str> = SUPPORTED_TENSOR_TYPES
            .iter()
            .map(|(_, name)| *name)
            .collect();
        if self.k_quants {
            names.extend(K_QUANT_TENSOR_TYPES.iter().map(|(_, name)| *name));
        }
        names.join(", ")
    }

    /// Where those types run, as an import's refusal reads it. The K quants
    /// run on Metal, or on the CPU on Linux and Windows, so that refusal
    /// speaks about this computer rather than backends the person may not
    /// be using.
    pub const fn platform(self) -> &'static str {
        if !self.k_quants && cfg!(target_os = "macos") {
            "on Metal and Vulkan"
        } else if !self.k_quants {
            "on this computer"
        } else if cfg!(target_os = "macos") {
            "on this Mac"
        } else {
            "on the CPU"
        }
    }
}

/// The Parakeet keys its stream menus come from, and the only int32 arrays
/// kept: a buffered model's chunk menus and a cache-aware model's flat
/// `(left, right)` context pairs (hex a1301dd7c).
const STREAM_MENUS: [&str; 3] = [
    "stt.parakeet.encoder.att_chunk_chunk_choices",
    "stt.parakeet.encoder.att_chunk_right_choices",
    "stt.parakeet.encoder.att_context_size_choices",
];

/// The smallest right context, in encoder frames, the Faster live text
/// lab picks for a cache-aware model.
pub const FASTER_MIN_FRAMES: i32 = 2;
/// The largest right context, in encoder frames, that lab picks.
pub const FASTER_TARGET_FRAMES: i32 = 7;

/// What an import needs from the header.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GgufHeader {
    pub version: u32,
    pub strings: BTreeMap<String, String>,
    pub bools: BTreeMap<String, bool>,
    pub string_arrays: BTreeMap<String, Vec<String>>,
    /// The Parakeet stream menus (`STREAM_MENUS`), in encoder frames; empty
    /// for a model without them.
    pub int32_arrays: BTreeMap<String, Vec<i32>>,
    /// Tensor count per ggml type id.
    pub tensor_types: BTreeMap<u32, usize>,
    /// Where the tensor data ends: the file must be at least this long.
    pub data_end: u64,
    /// The tensor data's size: what loading the weights takes, roughly.
    pub tensor_bytes: u64,
}

impl GgufHeader {
    pub fn string(&self, key: &str) -> Option<&str> {
        self.strings
            .get(key)
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty())
    }

    pub fn bool(&self, key: &str) -> bool {
        self.bools.get(key).copied().unwrap_or(false)
    }

    /// A cache-aware model's `att_context_right` choices, in encoder frames
    /// and the order its GGUF lists them (the first is the model's default):
    /// the right halves of its `(left, right)` context pairs, de-duplicated.
    /// `None` when the header has no complete pairs menu. Adapted from Hex
    /// `StreamMenus::cache_aware` (MIT, hex a1301dd7c).
    pub fn cache_aware_right_frames(&self) -> Option<Vec<i32>> {
        let pairs = self
            .int32_arrays
            .get("stt.parakeet.encoder.att_context_size_choices")?;
        if pairs.is_empty() || !pairs.len().is_multiple_of(2) {
            return None;
        }
        let mut right_frames: Vec<i32> = Vec::new();
        for &right in pairs.iter().skip(1).step_by(2) {
            if right >= 0 && !right_frames.contains(&right) {
                right_frames.push(right);
            }
        }
        (!right_frames.is_empty()).then_some(right_frames)
    }

    /// The shorter `att_context_right` the Faster live text lab asks a
    /// cache-aware model for, or `None` to keep the model's default.
    pub fn faster_cache_aware_right(&self) -> Option<i32> {
        faster_cache_aware_right(&self.cache_aware_right_frames()?)
    }

    /// Whether any tensor uses a K-quant type (`Q4_K`, `Q5_K`, or `Q6_K`).
    pub fn uses_k_quants(&self) -> bool {
        K_QUANT_TENSOR_TYPES
            .iter()
            .any(|(id, _)| self.tensor_types.contains_key(id))
    }

    /// Tensor types outside `types`, by name, with counts.
    pub fn unsupported_tensor_types_with(&self, types: TensorTypes) -> Vec<String> {
        let supported = |kind: &u32| {
            SUPPORTED_TENSOR_TYPES.iter().any(|(id, _)| id == kind)
                || (types.k_quants && K_QUANT_TENSOR_TYPES.iter().any(|(id, _)| id == kind))
        };
        self.tensor_types
            .iter()
            .filter(|(kind, _)| !supported(kind))
            .map(|(kind, count)| format!("{} ({count})", type_name(*kind)))
            .collect()
    }

    /// Tensor types outside [`SUPPORTED_TENSOR_TYPES`], by name, with counts.
    pub fn unsupported_tensor_types(&self) -> Vec<String> {
        self.unsupported_tensor_types_with(TensorTypes::STANDARD)
    }
}

/// The cache-aware selection rule: the largest `att_context_right` from
/// [`FASTER_MIN_FRAMES`] to [`FASTER_TARGET_FRAMES`] frames in the model's
/// own menu, so the lab's chunk stays near the buffered target (Nemotron's
/// `[13, 6, 3, 0]` and `[13, 6, 1, 0]` both give 6: a 560 ms chunk against
/// the default's 1.12 s). `None` keeps the default, as does a pick that is
/// already the model's default. Adapted from Hex `stream_tuning.rs`
/// (MIT, hex a1301dd7c).
pub fn faster_cache_aware_right(right_choices: &[i32]) -> Option<i32> {
    let right = right_choices
        .iter()
        .copied()
        .filter(|frames| (FASTER_MIN_FRAMES..=FASTER_TARGET_FRAMES).contains(frames))
        .max()?;
    (right_choices.first() != Some(&right)).then_some(right)
}

/// Reads the header of the GGUF at `path`.
pub fn read(path: &Path) -> Result<GgufHeader> {
    let file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut reader = Reader {
        inner: BufReader::new(file),
        length,
    };
    let header = reader.header()?;
    if header.data_end > length {
        bail!(
            "the file is cut short: its tensors need {} bytes, it has {length}",
            header.data_end
        );
    }
    Ok(header)
}

struct Reader<R> {
    inner: R,
    /// The file's length; a skip past it means the header is cut short.
    length: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn header(&mut self) -> Result<GgufHeader> {
        let mut magic = [0_u8; 4];
        self.inner
            .read_exact(&mut magic)
            .map_err(|_| eyre!("it is not a GGUF file"))?;
        if &magic != MAGIC {
            bail!("it is not a GGUF file");
        }
        let version = self.u32()?;
        if version != 3 {
            bail!("it is GGUF version {version}; Hex reads version 3 only");
        }
        let tensors = self.u64()?;
        let keys = self.u64()?;
        if tensors > MAX_TENSORS || keys > MAX_KEYS {
            bail!("its header is too large to be a speech model");
        }
        let mut header = GgufHeader {
            version,
            ..Default::default()
        };
        let mut alignment = DEFAULT_ALIGNMENT;
        for _ in 0..keys {
            let key = self.string()?;
            let kind = self.u32()?;
            match kind {
                8 => {
                    let value = self.string()?;
                    header.strings.insert(key, value);
                }
                7 => {
                    let value = self.u8()? != 0;
                    header.bools.insert(key, value);
                }
                4 if key == "general.alignment" => {
                    alignment = u64::from(self.u32()?);
                }
                9 => {
                    let item = self.u32()?;
                    let count = self.u64()?;
                    if count > MAX_ARRAY {
                        bail!("its metadata {key} is too long");
                    }
                    if item == 8 {
                        let mut values = Vec::new();
                        for _ in 0..count {
                            values.push(self.string()?);
                        }
                        header.string_arrays.insert(key, values);
                    } else if item == 5 && STREAM_MENUS.contains(&key.as_str()) {
                        // GGUF INT32 array element type; kept only for the
                        // Parakeet stream menus above.
                        let mut values = Vec::new();
                        for _ in 0..count {
                            values.push(self.u32()? as i32);
                        }
                        header.int32_arrays.insert(key, values);
                    } else {
                        self.skip_array(item, count, 0)?;
                    }
                }
                kind => self.skip_value(kind, 0)?,
            }
        }
        if alignment == 0 || !alignment.is_power_of_two() {
            bail!("its general.alignment ({alignment}) is invalid");
        }
        let mut extent = 0_u64;
        for _ in 0..tensors {
            let name = self.string()?;
            let dimensions = self.u32()?;
            if dimensions == 0 || dimensions > MAX_DIMS {
                bail!("tensor {name} has {dimensions} dimensions");
            }
            let mut elements = 1_u64;
            for _ in 0..dimensions {
                elements = elements
                    .checked_mul(self.u64()?)
                    .ok_or_else(|| eyre!("tensor {name} is too large"))?;
            }
            let kind = self.u32()?;
            let offset = self.u64()?;
            *header.tensor_types.entry(kind).or_default() += 1;
            if let Some(bytes) = tensor_bytes(kind, elements) {
                extent = extent.max(
                    offset
                        .checked_add(bytes)
                        .ok_or_else(|| eyre!("tensor {name} is out of range"))?,
                );
            }
        }
        let position = self.inner.stream_position()?;
        let data_start = position
            .div_ceil(alignment)
            .checked_mul(alignment)
            .ok_or_else(|| eyre!("its header is out of range"))?;
        header.data_end = data_start
            .checked_add(extent)
            .ok_or_else(|| eyre!("its header is out of range"))?;
        header.tensor_bytes = extent;
        Ok(header)
    }

    fn skip_value(&mut self, kind: u32, depth: u32) -> Result<()> {
        if depth > MAX_NESTING {
            bail!("its metadata is nested too deeply to read");
        }
        if let Some(width) = fixed_width(kind) {
            return self.skip(width);
        }
        match kind {
            8 => {
                let length = self.u64()?;
                if length > MAX_STRING {
                    bail!("its metadata holds a string too long to read");
                }
                self.skip(length)
            }
            9 => {
                let item = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY {
                    bail!("its metadata holds an array too long to read");
                }
                self.skip_array(item, count, depth + 1)
            }
            kind => bail!("its metadata has an unknown value type {kind}"),
        }
    }

    /// Skips `count` values of `item`; fixed-width items go in one seek, so a
    /// tiny file claiming a huge array is refused at once instead of being
    /// walked element by element.
    fn skip_array(&mut self, item: u32, count: u64, depth: u32) -> Result<()> {
        if let Some(width) = fixed_width(item) {
            let bytes = width
                .checked_mul(count)
                .ok_or_else(|| eyre!("its header is corrupt"))?;
            return self.skip(bytes);
        }
        for _ in 0..count {
            self.skip_value(item, depth)?;
        }
        Ok(())
    }

    /// Seeks `bytes` ahead; seeking past the end succeeds, so the end is
    /// checked against the file length.
    fn skip(&mut self, bytes: u64) -> Result<()> {
        let skip = i64::try_from(bytes).map_err(|_| eyre!("its header is corrupt"))?;
        if self.inner.seek(SeekFrom::Current(skip))? > self.length {
            bail!("its header is cut short");
        }
        Ok(())
    }

    fn string(&mut self) -> Result<String> {
        let length = self.u64()?;
        if length > MAX_STRING {
            bail!("its header holds a string too long to read");
        }
        let mut bytes = vec![0_u8; usize::try_from(length)?];
        self.inner
            .read_exact(&mut bytes)
            .map_err(|_| eyre!("its header is cut short"))?;
        String::from_utf8(bytes).map_err(|_| eyre!("its header holds text that isn't UTF-8"))
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0_u8; N];
        self.inner
            .read_exact(&mut bytes)
            .map_err(|_| eyre!("its header is cut short"))?;
        Ok(bytes)
    }
}

/// Bytes one metadata value of `kind` takes, for the fixed-width kinds.
fn fixed_width(kind: u32) -> Option<u64> {
    match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

/// Bytes a tensor of `kind` with `elements` takes, for the types Hex runs.
fn tensor_bytes(kind: u32, elements: u64) -> Option<u64> {
    match kind {
        0 => elements.checked_mul(4),
        1 => elements.checked_mul(2),
        8 => elements.div_ceil(32).checked_mul(34),
        _ => None,
    }
}

fn type_name(kind: u32) -> String {
    const NAMES: [&str; 31] = [
        "F32", "F16", "Q4_0", "Q4_1", "Q4_2", "Q4_3", "Q5_0", "Q5_1", "Q8_0", "Q8_1", "Q2_K",
        "Q3_K", "Q4_K", "Q5_K", "Q6_K", "Q8_K", "IQ2_XXS", "IQ2_XS", "IQ3_XXS", "IQ1_S", "IQ4_NL",
        "IQ3_S", "IQ2_S", "IQ4_XS", "I8", "I16", "I32", "I64", "F64", "IQ1_M", "BF16",
    ];
    NAMES
        .get(kind as usize)
        .map_or_else(|| format!("type {kind}"), |name| (*name).to_owned())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A minimal GGUF: string metadata, string-array metadata, bools, and
    /// one tensor per `(name, type, elements)`, with the data it needs.
    pub fn gguf(
        strings: &[(&str, &str)],
        arrays: &[(&str, &[&str])],
        bools: &[(&str, bool)],
        tensors: &[(&str, u32, u64)],
    ) -> Vec<u8> {
        fn string(out: &mut Vec<u8>, text: &str) {
            out.extend((text.len() as u64).to_le_bytes());
            out.extend(text.as_bytes());
        }
        let mut out = Vec::new();
        out.extend(MAGIC);
        out.extend(3_u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        out.extend(((strings.len() + arrays.len() + bools.len() + 1) as u64).to_le_bytes());
        string(&mut out, "general.file_type");
        out.extend(10_u32.to_le_bytes());
        out.extend(7_u64.to_le_bytes());
        for (key, value) in strings {
            string(&mut out, key);
            out.extend(8_u32.to_le_bytes());
            string(&mut out, value);
        }
        for (key, values) in arrays {
            string(&mut out, key);
            out.extend(9_u32.to_le_bytes());
            out.extend(8_u32.to_le_bytes());
            out.extend((values.len() as u64).to_le_bytes());
            for value in *values {
                string(&mut out, value);
            }
        }
        for (key, value) in bools {
            string(&mut out, key);
            out.extend(7_u32.to_le_bytes());
            out.push(u8::from(*value));
        }
        let mut offset = 0_u64;
        for (name, kind, elements) in tensors {
            string(&mut out, name);
            out.extend(1_u32.to_le_bytes());
            out.extend(elements.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(offset.to_le_bytes());
            offset += tensor_bytes(*kind, *elements).unwrap_or(4).div_ceil(32) * 32;
        }
        out.resize(out.len().div_ceil(32) * 32 + offset as usize, 0);
        out
    }

    /// A minimal GGUF with one INT32-array metadata entry and standard tensors.
    pub fn gguf_with_int_array(key: &str, values: &[i32], tensors: &[(&str, u32, u64)]) -> Vec<u8> {
        fn string(out: &mut Vec<u8>, text: &str) {
            out.extend((text.len() as u64).to_le_bytes());
            out.extend(text.as_bytes());
        }
        let mut out = Vec::new();
        out.extend(MAGIC);
        out.extend(3_u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        out.extend(1_u64.to_le_bytes());
        string(&mut out, key);
        out.extend(9_u32.to_le_bytes());
        out.extend(5_u32.to_le_bytes());
        out.extend((values.len() as u64).to_le_bytes());
        for value in values {
            out.extend(value.to_le_bytes());
        }
        let mut offset = 0_u64;
        for (name, kind, elements) in tensors {
            string(&mut out, name);
            out.extend(1_u32.to_le_bytes());
            out.extend(elements.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(offset.to_le_bytes());
            offset += tensor_bytes(*kind, *elements).unwrap_or(4).div_ceil(32) * 32;
        }
        out.resize(out.len().div_ceil(32) * 32 + offset as usize, 0);
        out
    }

    pub fn read_header(bytes: Vec<u8>) -> GgufHeader {
        read_bytes(bytes).unwrap()
    }

    fn read_bytes(bytes: Vec<u8>) -> Result<GgufHeader> {
        let length = bytes.len() as u64;
        let header = Reader {
            inner: std::io::Cursor::new(bytes),
            length,
        }
        .header()?;
        if header.data_end > length {
            return Err("cut short".into());
        }
        Ok(header)
    }

    #[test]
    fn metadata_and_tensor_types_are_read_without_the_weights() {
        let header = read_bytes(gguf(
            &[
                ("general.architecture", "whisper"),
                ("stt.variant", "whisper-small"),
            ],
            &[("general.languages", &["en", "de"])],
            &[("stt.capability.lang_detect", true)],
            &[("a", 0, 8), ("b", 1, 8), ("c", 8, 64)],
        ))
        .unwrap();
        assert_eq!(header.string("general.architecture"), Some("whisper"));
        assert_eq!(header.string_arrays["general.languages"], ["en", "de"]);
        assert!(header.bool("stt.capability.lang_detect"));
        assert!(!header.bool("stt.capability.streaming"));
        assert_eq!(header.tensor_types, [(0, 1), (1, 1), (8, 1)].into());
        assert!(header.unsupported_tensor_types().is_empty());
    }

    #[test]
    fn version_2_files_are_refused_because_they_use_u32_widths() {
        let mut bytes = gguf(
            &[("general.architecture", "whisper")],
            &[],
            &[],
            &[("a", 0, 8)],
        );
        bytes[4..8].copy_from_slice(&2_u32.to_le_bytes());
        let error = read_bytes(bytes).unwrap_err();
        assert_eq!(
            error.to_string(),
            "it is GGUF version 2; Hex reads version 3 only"
        );
    }

    #[test]
    fn other_tensor_types_are_named() {
        let header = read_bytes(gguf(&[], &[], &[], &[("a", 12, 256), ("b", 12, 256)])).unwrap();
        assert_eq!(header.unsupported_tensor_types(), ["Q4_K (2)"]);
    }

    /// Smaller model files (hex 61e701856, #3592): K quants are refused on
    /// the standard types and allowed on the CPU engine's types.
    #[test]
    fn k_quants_run_only_on_the_cpu_engine_types() {
        let header = read_bytes(gguf(
            &[],
            &[],
            &[],
            &[("a", 12, 256), ("b", 8, 64), ("c", 14, 256)],
        ))
        .unwrap();
        assert!(header.uses_k_quants());
        assert_eq!(
            header.unsupported_tensor_types_with(TensorTypes::STANDARD),
            ["Q4_K (1)", "Q6_K (1)"]
        );
        assert!(
            header
                .unsupported_tensor_types_with(TensorTypes::WITH_K_QUANTS)
                .is_empty()
        );
        // The gate itself: on this (non-macOS) build only the CPU engine runs them.
        if cfg!(target_os = "macos") {
            assert!(k_quants_run_on_cpu_engine(false));
        } else {
            assert!(!k_quants_run_on_cpu_engine(false));
            assert!(k_quants_run_on_cpu_engine(true));
            assert_eq!(TensorTypes::for_cpu_engine(false), TensorTypes::STANDARD);
            assert_eq!(
                TensorTypes::for_cpu_engine(true),
                TensorTypes::WITH_K_QUANTS
            );
            assert_eq!(TensorTypes::STANDARD.platform(), "on this computer");
            assert_eq!(TensorTypes::WITH_K_QUANTS.platform(), "on the CPU");
        }
        assert!(TensorTypes::WITH_K_QUANTS.names().contains("Q4_K"));
        assert!(!TensorTypes::STANDARD.names().contains("Q4_K"));
        let plain = read_bytes(gguf(&[], &[], &[], &[("a", 8, 64)])).unwrap();
        assert!(!plain.uses_k_quants());
    }

    /// Cache-aware menus (hex a1301dd7c, #3511): the context pairs are kept
    /// from the header and the faster pick halves Nemotron's chunk.
    #[test]
    fn a_cache_aware_models_context_pairs_come_from_the_gguf_header() {
        let header = read_bytes(gguf_with_int_array(
            "stt.parakeet.encoder.att_context_size_choices",
            &[56, 13, 56, 6, 56, 3, 56, 0],
            &[("a", 8, 64)],
        ))
        .unwrap();
        assert_eq!(header.cache_aware_right_frames(), Some(vec![13, 6, 3, 0]));
        assert_eq!(header.faster_cache_aware_right(), Some(6));
        // An odd-length array is not a list of pairs.
        let odd = read_bytes(gguf_with_int_array(
            "stt.parakeet.encoder.att_context_size_choices",
            &[56, 13, 56],
            &[("a", 8, 64)],
        ))
        .unwrap();
        assert_eq!(odd.cache_aware_right_frames(), None);
        // No menu at all: nothing to fit a request to.
        let plain = read_bytes(gguf(&[], &[], &[], &[("a", 8, 64)])).unwrap();
        assert_eq!(plain.faster_cache_aware_right(), None);
    }

    #[test]
    fn faster_live_text_halves_a_cache_aware_models_chunk() {
        // Nemotron 3.5's menu and English Nemotron's: 6 frames, a 560 ms chunk.
        for menu in [vec![13, 6, 3, 0], vec![13, 6, 1, 0]] {
            assert_eq!(faster_cache_aware_right(&menu), Some(6));
        }
        // Nothing between 2 and 7 frames, or only the default: keep it.
        for menu in [vec![13, 1, 0], vec![6, 0]] {
            assert_eq!(faster_cache_aware_right(&menu), None);
        }
        assert_eq!(faster_cache_aware_right(&[]), None);
    }

    #[test]
    fn deeply_nested_arrays_are_refused_instead_of_overflowing_the_stack() {
        fn string(out: &mut Vec<u8>, text: &str) {
            out.extend((text.len() as u64).to_le_bytes());
            out.extend(text.as_bytes());
        }
        let mut out = Vec::new();
        out.extend(MAGIC);
        out.extend(3_u32.to_le_bytes());
        out.extend(0_u64.to_le_bytes());
        out.extend(1_u64.to_le_bytes());
        string(&mut out, "nested");
        out.extend(9_u32.to_le_bytes());
        for _ in 0..40 {
            out.extend(9_u32.to_le_bytes());
            out.extend(1_u64.to_le_bytes());
        }
        out.extend(7_u32.to_le_bytes());
        out.extend(1_u64.to_le_bytes());
        out.push(1);
        let error = read_bytes(out).unwrap_err();
        assert!(error.to_string().contains("nested too deeply"), "{error}");
    }

    #[test]
    fn junk_and_truncated_files_are_refused() {
        let junk = read_bytes(b"PK\x03\x04 not a model".to_vec()).unwrap_err();
        assert_eq!(junk.to_string(), "it is not a GGUF file");
        let mut cut = gguf(
            &[("general.architecture", "parakeet")],
            &[],
            &[],
            &[("a", 0, 1024)],
        );
        cut.truncate(cut.len() - 100);
        assert!(read_bytes(cut).is_err());
        let mut header = gguf(&[("general.architecture", "parakeet")], &[], &[], &[]);
        header.truncate(30);
        assert_eq!(
            read_bytes(header).unwrap_err().to_string(),
            "its header is cut short"
        );
    }

    #[test]
    fn a_huge_array_in_a_tiny_file_is_refused_at_once() {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3_u32.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        bytes.extend(1_u64.to_le_bytes());
        let key = b"tokenizer.ggml.token_type";
        bytes.extend((key.len() as u64).to_le_bytes());
        bytes.extend(key);
        bytes.extend(9_u32.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend((1_u64 << 26).to_le_bytes());
        let started = std::time::Instant::now();
        assert_eq!(
            read_bytes(bytes).unwrap_err().to_string(),
            "its header is cut short"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}
