//! Ported from Hex `src/app_paths.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root), adapted to read-only reuse.
//! Hex's own models folder is only ever read here: no file is created, copied, linked, moved, written, or deleted, and a file is opened only for its header and receipt.
//! Sidenote's own verified store is always preferred by callers; this module answers only for a catalog GGUF already present in Hex's folder.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Deserialize;

use crate::found_models::profile_of;
use crate::models::{MODELS, ModelRuntime, TranscriptionModelId};

/// The platform whose Hex data folder is being reconstructed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HexPlatform {
    /// Windows, where Hex keeps models under `%LOCALAPPDATA%\hex`, falling back to the Roaming `%APPDATA%\hex` copy.
    Windows,
    /// macOS, where Hex keeps models under `~/Library/Application Support/hex`.
    Macos,
    /// Linux, where Hex keeps models under the XDG data home's `hex` folder, normally `~/.local/share/hex`.
    Linux,
}

/// The current platform as a [`HexPlatform`].
fn current_platform() -> Option<HexPlatform> {
    if cfg!(windows) {
        Some(HexPlatform::Windows)
    } else if cfg!(target_os = "macos") {
        Some(HexPlatform::Macos)
    } else if cfg!(target_os = "linux") {
        Some(HexPlatform::Linux)
    } else {
        None
    }
}

/// The environment values Hex's path logic reads, captured so tests can pass their own.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HexEnv {
    /// `HEX_APPLICATION_SUPPORT_DIR`, Hex's support-folder override.
    pub override_dir: Option<OsString>,
    /// `LOCALAPPDATA` on Windows.
    pub local_appdata: Option<OsString>,
    /// `APPDATA` on Windows.
    pub appdata: Option<OsString>,
    /// The user's home folder.
    pub home: Option<OsString>,
    /// `XDG_DATA_HOME` on Linux.
    pub xdg_data_home: Option<OsString>,
}

impl HexEnv {
    /// Reads the current process environment.
    pub fn from_env() -> Self {
        Self {
            override_dir: std::env::var_os("HEX_APPLICATION_SUPPORT_DIR")
                .filter(|value| !value.is_empty()),
            local_appdata: std::env::var_os("LOCALAPPDATA"),
            appdata: std::env::var_os("APPDATA"),
            home: std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|value| !value.is_empty()),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
        }
    }
}

/// `value` as a path, when it is set and non-empty.
fn non_empty(value: &Option<OsString>) -> Option<PathBuf> {
    value
        .as_ref()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Hex's models-folder candidates for `platform` under `env`, in preference order.
///
/// Ported from Hex `src/app_paths.rs`: `HEX_APPLICATION_SUPPORT_DIR` names the
/// support folder itself, so the models folder is `<override>/models` and it
/// suppresses the Windows machine-local branch. Without it, Windows prefers
/// `%LOCALAPPDATA%\hex\models` and falls back to `%APPDATA%\hex\models`,
/// macOS uses `~/Library/Application Support/hex/models`, and Linux uses
/// `$XDG_DATA_HOME/hex/models` or `~/.local/share/hex/models`. Hex moves an
/// older Roaming copy once; that move is deliberately not ported, because
/// this reuse is read-only, so both Windows folders are merely candidates.
pub fn hex_models_dirs_for(platform: HexPlatform, env: &HexEnv) -> Vec<PathBuf> {
    if let Some(override_dir) = non_empty(&env.override_dir) {
        return vec![override_dir.join("models")];
    }
    match platform {
        HexPlatform::Windows => {
            let mut dirs = Vec::new();
            if let Some(local) = non_empty(&env.local_appdata) {
                dirs.push(local.join("hex").join("models"));
            }
            if let Some(roaming) = non_empty(&env.appdata) {
                let fallback = roaming.join("hex").join("models");
                if !dirs.contains(&fallback) {
                    dirs.push(fallback);
                }
            }
            dirs
        }
        HexPlatform::Macos => non_empty(&env.home)
            .map(|home| {
                home.join("Library")
                    .join("Application Support")
                    .join("hex")
                    .join("models")
            })
            .into_iter()
            .collect(),
        HexPlatform::Linux => {
            if let Some(xdg) = non_empty(&env.xdg_data_home) {
                vec![xdg.join("hex").join("models")]
            } else {
                non_empty(&env.home)
                    .map(|home| home.join(".local").join("share").join("hex").join("models"))
                    .into_iter()
                    .collect()
            }
        }
    }
}

/// Hex's models-folder candidates in the current environment, in preference order; empty on a platform Hex does not name here.
pub fn hex_models_dirs() -> Vec<PathBuf> {
    match current_platform() {
        Some(platform) => hex_models_dirs_for(platform, &HexEnv::from_env()),
        None => Vec::new(),
    }
}

/// What a catalog GGUF in Hex's folder must match to be reused in place.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpectedGguf {
    /// The catalog file's name inside Hex's models folder.
    pub filename: String,
    /// The catalog artifact's pinned size in bytes.
    pub bytes: u64,
    /// The catalog artifact's pinned SHA-256, as Hex records it in its verification receipt.
    pub sha256: String,
    /// The GGUF architecture the header must declare, when known.
    pub architecture: Option<String>,
    /// The `stt.variant` the header must declare, when known.
    pub variant: Option<String>,
}

impl ExpectedGguf {
    /// An expected artifact known only by name, size, and pinned SHA-256.
    pub fn new(filename: &str, bytes: u64, sha256: &str) -> Self {
        Self {
            filename: filename.to_owned(),
            bytes,
            sha256: sha256.to_owned(),
            architecture: None,
            variant: None,
        }
    }

    /// An expected artifact with the architecture and variant its header must declare.
    pub fn with_profile(
        filename: &str,
        bytes: u64,
        sha256: &str,
        architecture: &str,
        variant: &str,
    ) -> Self {
        Self {
            filename: filename.to_owned(),
            bytes,
            sha256: sha256.to_owned(),
            architecture: Some(architecture.to_owned()),
            variant: Some(variant.to_owned()),
        }
    }
}

/// Sidenote's own resolution result, when present, ahead of a Hex-shared one.
pub fn prefer_own<T>(own: Option<T>, hex: Option<T>) -> Option<T> {
    own.or(hex)
}

/// The expected catalog artifact for `id`, from the recorder catalog's pins.
pub fn catalog_expected(id: TranscriptionModelId) -> Option<ExpectedGguf> {
    let definition = MODELS.iter().find(|model| model.id == id)?;
    let ModelRuntime::Gguf(artifact) = definition.runtime else {
        return None;
    };
    Some(ExpectedGguf::with_profile(
        artifact.filename,
        artifact.bytes,
        artifact.sha256,
        artifact.architecture,
        artifact.variant,
    ))
}

/// Whether `path` names an unfinished download rather than a finished model.
pub fn is_partial_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.ends_with(".partial") || name.ends_with(".part")
}

/// Hex's verification receipt for a model file, beside the file.
/// Ported from Hex `src/transcription/models.rs`: `path.with_extension("gguf.verified.json")`.
fn receipt_path(model: &Path) -> PathBuf {
    model.with_extension("gguf.verified.json")
}

/// Hex's verification receipt contents.
/// Ported from Hex `src/transcription/models.rs` `VerificationReceipt`.
#[derive(Deserialize)]
struct VerificationReceipt {
    bytes: u64,
    sha256: String,
    modified_ns: u64,
}

/// What Hex's receipt beside a file proves about it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReceiptStatus {
    /// No receipt is readable beside the file.
    Absent,
    /// The receipt names this catalog artifact and the file is unchanged since Hex verified it.
    Matches,
    /// The receipt names this catalog artifact but the file changed since, so only the header can still vouch for it.
    Stale,
    /// A receipt is present but names another artifact, or cannot be read as one.
    Contradicts,
}

/// The file's modification time in nanoseconds since the Unix epoch, as Hex records it.
fn modified_ns(metadata: &std::fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}

/// What the receipt beside `path` proves, without hashing the file.
fn receipt_status(
    path: &Path,
    metadata: &std::fs::Metadata,
    expected: &ExpectedGguf,
) -> ReceiptStatus {
    let Ok(data) = std::fs::read(receipt_path(path)) else {
        return ReceiptStatus::Absent;
    };
    let Ok(receipt) = serde_json::from_slice::<VerificationReceipt>(&data) else {
        return ReceiptStatus::Contradicts;
    };
    if receipt.bytes != expected.bytes || receipt.sha256 != expected.sha256 {
        return ReceiptStatus::Contradicts;
    }
    if metadata.len() == expected.bytes && modified_ns(metadata) == Some(receipt.modified_ns) {
        ReceiptStatus::Matches
    } else {
        ReceiptStatus::Stale
    }
}

/// Whether the GGUF header at `path` profiles as the expected catalog artifact.
/// The header is only read; the file is never hashed or written.
fn header_matches(path: &Path, expected: &ExpectedGguf) -> bool {
    let Ok(header) = crate::gguf_header::read(path) else {
        return false;
    };
    let Ok(profile) = profile_of(&header, &expected.filename) else {
        return false;
    };
    if expected
        .architecture
        .as_ref()
        .is_some_and(|architecture| profile.architecture != *architecture)
    {
        return false;
    }
    if expected
        .variant
        .as_ref()
        .is_some_and(|variant| profile.variant != *variant)
    {
        return false;
    }
    true
}

/// Whether the file at `path` may be reused read-only as `expected`.
/// Size must match the catalog pin; then a matching Hex receipt proves the
/// file unchanged, and any other present receipt that names a different
/// artifact is honoured by refusing the file. Without a proving receipt, the
/// GGUF header must profile as the expected architecture and variant. A
/// legacy `.bin` catalog file whose header no GGUF reader accepts can still
/// pass on a proving receipt alone. No file is hashed, written, or moved.
pub fn validate_hex_gguf(path: &Path, expected: &ExpectedGguf) -> bool {
    if is_partial_name(path) {
        return false;
    }
    if path
        .file_name()
        .is_none_or(|name| name.to_string_lossy() != expected.filename)
    {
        return false;
    }
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() != expected.bytes {
        return false;
    }
    match receipt_status(path, &metadata, expected) {
        ReceiptStatus::Matches => true,
        ReceiptStatus::Contradicts => false,
        ReceiptStatus::Absent | ReceiptStatus::Stale => header_matches(path, expected),
    }
}

/// The first validated Hex copy of `expected` under `dirs`, in order; missing folders are skipped.
pub fn find_in_hex_dirs(dirs: &[PathBuf], expected: &ExpectedGguf) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(&expected.filename))
        .find(|path| validate_hex_gguf(path, expected))
}

/// The first validated copy of any of `expecteds` under `dirs`, in catalog order.
pub fn find_first_in_hex_dirs(dirs: &[PathBuf], expecteds: &[ExpectedGguf]) -> Option<PathBuf> {
    expecteds
        .iter()
        .find_map(|expected| find_in_hex_dirs(dirs, expected))
}

/// The validated Hex copy of catalog model `id` under `dirs`, read in place.
pub fn find_catalog_model_in_hex_dirs(
    dirs: &[PathBuf],
    id: TranscriptionModelId,
) -> Option<PathBuf> {
    let expected = catalog_expected(id)?;
    find_in_hex_dirs(dirs, &expected)
}

/// The first catalog GGUF model already verified in Hex's folder under `dirs`, in catalog order.
pub fn find_any_catalog_model_in_hex_dirs(
    dirs: &[PathBuf],
) -> Option<(TranscriptionModelId, PathBuf)> {
    MODELS.iter().find_map(|model| {
        let path = find_catalog_model_in_hex_dirs(dirs, model.id)?;
        Some((model.id, path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf_header::tests::gguf;
    use std::fs;
    use std::time::SystemTime;

    /// A minimal Parakeet v2 GGUF whose header profiles as the catalog pin.
    fn parakeet_v2_gguf() -> Vec<u8> {
        gguf(
            &[
                ("general.architecture", "parakeet"),
                ("general.name", "Parakeet v2"),
                ("stt.variant", "tdt-0.6b-v2"),
            ],
            &[("general.languages", &["en"])],
            &[("stt.capability.lang_detect", false)],
            &[("encoder.weight", 8, 64), ("norm", 0, 16)],
        )
    }

    /// The expected artifact for `contents` written under `filename`.
    fn expected_for(filename: &str, contents: &[u8]) -> ExpectedGguf {
        ExpectedGguf::with_profile(
            filename,
            contents.len() as u64,
            "f0d0e99cebb6d3b83f1f7069b82b5d3c2e39a54545b0da039cb4bafd9c4e5caa",
            "parakeet",
            "tdt-0.6b-v2",
        )
    }

    /// A Hex models folder holding one Parakeet v2 file written from `contents`.
    fn hex_dir(contents: &[u8]) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("hex").join("models");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("parakeet-tdt-0.6b-v2-Q8_0.gguf");
        fs::write(&path, contents).unwrap();
        let models = dir.clone();
        (root, models, path)
    }

    /// A snapshot of one models folder's names, sizes, times, and contents.
    fn snapshot(dir: &Path) -> Vec<(String, u64, Option<SystemTime>, Vec<u8>)> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| {
                let metadata = entry.metadata().unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    metadata.len(),
                    metadata.modified().ok(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        entries.sort();
        entries
    }

    fn env_with(override_dir: Option<&str>, home: &str) -> HexEnv {
        HexEnv {
            override_dir: override_dir.map(OsString::from),
            home: Some(OsString::from(home)),
            ..HexEnv::default()
        }
    }

    #[test]
    fn override_names_the_support_folder_on_every_platform() {
        let env = HexEnv {
            override_dir: Some(OsString::from("/scratch/hex-support")),
            local_appdata: Some(OsString::from(r"C:\Users\person\AppData\Local")),
            appdata: Some(OsString::from(r"C:\Users\person\AppData\Roaming")),
            home: Some(OsString::from("/Users/person")),
            xdg_data_home: Some(OsString::from("/xdg")),
        };
        for platform in [HexPlatform::Windows, HexPlatform::Macos, HexPlatform::Linux] {
            assert_eq!(
                hex_models_dirs_for(platform, &env),
                vec![PathBuf::from("/scratch/hex-support").join("models")],
                "{platform:?}"
            );
        }
    }

    #[test]
    fn platform_paths_match_hex_app_paths() {
        let windows = HexEnv {
            local_appdata: Some(OsString::from(r"C:\Users\person\AppData\Local")),
            appdata: Some(OsString::from(r"C:\Users\person\AppData\Roaming")),
            ..HexEnv::default()
        };
        assert_eq!(
            hex_models_dirs_for(HexPlatform::Windows, &windows),
            vec![
                PathBuf::from(r"C:\Users\person\AppData\Local")
                    .join("hex")
                    .join("models"),
                PathBuf::from(r"C:\Users\person\AppData\Roaming")
                    .join("hex")
                    .join("models"),
            ]
        );
        let macos = env_with(None, "/Users/person");
        assert_eq!(
            hex_models_dirs_for(HexPlatform::Macos, &macos),
            vec![
                PathBuf::from("/Users/person")
                    .join("Library")
                    .join("Application Support")
                    .join("hex")
                    .join("models")
            ]
        );
        let linux = env_with(None, "/home/person");
        assert_eq!(
            hex_models_dirs_for(HexPlatform::Linux, &linux),
            vec![
                PathBuf::from("/home/person")
                    .join(".local")
                    .join("share")
                    .join("hex")
                    .join("models")
            ]
        );
        let xdg = HexEnv {
            xdg_data_home: Some(OsString::from("/xdg-data")),
            home: Some(OsString::from("/home/person")),
            ..HexEnv::default()
        };
        assert_eq!(
            hex_models_dirs_for(HexPlatform::Linux, &xdg),
            vec![PathBuf::from("/xdg-data").join("hex").join("models")]
        );
    }

    #[test]
    fn own_store_result_wins_over_a_hex_shared_one() {
        let own = PathBuf::from("own/model.gguf");
        let hex = PathBuf::from("hex/model.gguf");
        assert_eq!(prefer_own(Some(own.clone()), Some(hex.clone())), Some(own));
        assert_eq!(prefer_own(None, Some(hex.clone())), Some(hex));
        assert_eq!(prefer_own::<PathBuf>(None, None), None);
    }

    #[test]
    fn a_verified_hex_model_is_reused_read_only_in_place() {
        let contents = parakeet_v2_gguf();
        let (_root, dir, path) = hex_dir(&contents);
        let expected = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &contents);
        let before = snapshot(&dir);
        assert_eq!(
            find_in_hex_dirs(std::slice::from_ref(&dir), &expected),
            Some(path)
        );
        assert_eq!(snapshot(&dir), before);
    }

    #[test]
    fn a_missing_hex_folder_falls_back_to_nothing() {
        let contents = parakeet_v2_gguf();
        let expected = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &contents);
        let missing = PathBuf::from("no-such-hex-models-folder");
        assert_eq!(
            find_in_hex_dirs(std::slice::from_ref(&missing), &expected),
            None
        );
        let (_root, dir, path) = hex_dir(&contents);
        assert_eq!(find_in_hex_dirs(&[missing, dir], &expected), Some(path));
    }

    #[test]
    fn partial_corrupt_and_truncated_files_are_ignored() {
        let contents = parakeet_v2_gguf();
        let (_root, dir, _path) = hex_dir(&contents);
        let expected = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &contents);
        let partial = dir.join("parakeet-tdt-0.6b-v2-Q8_0.gguf.partial");
        fs::write(&partial, &contents).unwrap();
        let part = dir.join("parakeet-tdt-0.6b-v2-Q8_0.gguf.part");
        fs::write(&part, &contents).unwrap();
        let mut partial_expected = expected.clone();
        partial_expected.filename = "parakeet-tdt-0.6b-v2-Q8_0.gguf.partial".to_owned();
        assert!(!validate_hex_gguf(&partial, &partial_expected));
        assert!(is_partial_name(&partial));
        assert!(is_partial_name(&part));
        let corrupt = dir.join("parakeet-tdt-0.6b-v2-Q8_0.gguf");
        fs::write(&corrupt, b"not a gguf model at all").unwrap();
        let corrupt_expected =
            expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", b"not a gguf model at all");
        assert!(!validate_hex_gguf(&corrupt, &corrupt_expected));
        let mut truncated = contents.clone();
        truncated.truncate(truncated.len() - 100);
        fs::write(&corrupt, &truncated).unwrap();
        let truncated_expected = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &truncated);
        assert!(!validate_hex_gguf(&corrupt, &truncated_expected));
        let wrong_size = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &contents);
        let mut wrong_size = wrong_size;
        wrong_size.bytes += 1;
        fs::write(&corrupt, &contents).unwrap();
        assert!(!validate_hex_gguf(&corrupt, &wrong_size));
    }

    #[test]
    fn a_header_for_another_variant_is_refused() {
        let contents = gguf(
            &[
                ("general.architecture", "parakeet"),
                ("general.name", "Parakeet v3"),
                ("stt.variant", "tdt-0.6b-v3"),
            ],
            &[("general.languages", &["en"])],
            &[],
            &[("encoder.weight", 8, 64)],
        );
        let (_root, dir, path) = hex_dir(&contents);
        let expected = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &contents);
        assert!(!validate_hex_gguf(&path, &expected));
        assert_eq!(find_in_hex_dirs(&[dir], &expected), None);
    }

    #[test]
    fn a_proving_receipt_reuses_a_legacy_bin_and_a_contradicting_one_refuses() {
        let contents = b"legacy weights without a gguf header".to_vec();
        let (_root, dir, _path) = hex_dir(&contents);
        let bin = dir.join("ggml-hinglish-swift-q5_1.bin");
        fs::write(&bin, &contents).unwrap();
        let expected = ExpectedGguf::with_profile(
            "ggml-hinglish-swift-q5_1.bin",
            contents.len() as u64,
            "30ba7b988bb0f7b3e3abc4b8aca1a5028cf56060d2142233d240c10f3d5b070a",
            "whisper",
            "whisper-base",
        );
        let receipt = bin.with_extension("gguf.verified.json");
        let metadata = fs::metadata(&bin).unwrap();
        let proving = serde_json::json!({
            "bytes": contents.len(),
            "sha256": "30ba7b988bb0f7b3e3abc4b8aca1a5028cf56060d2142233d240c10f3d5b070a",
            "modified_ns": modified_ns(&metadata).unwrap(),
        });
        fs::write(&receipt, proving.to_string()).unwrap();
        assert!(validate_hex_gguf(&bin, &expected));
        let contradicting = serde_json::json!({
            "bytes": contents.len(),
            "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
            "modified_ns": modified_ns(&metadata).unwrap(),
        });
        fs::write(&receipt, contradicting.to_string()).unwrap();
        assert!(!validate_hex_gguf(&bin, &expected));
    }

    #[test]
    fn a_contradicting_receipt_refuses_even_a_well_headered_file() {
        let contents = parakeet_v2_gguf();
        let (_root, dir, path) = hex_dir(&contents);
        let expected = expected_for("parakeet-tdt-0.6b-v2-Q8_0.gguf", &contents);
        let receipt = path.with_extension("gguf.verified.json");
        fs::write(
            &receipt,
            serde_json::json!({
                "bytes": contents.len(),
                "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
                "modified_ns": 1,
            })
            .to_string(),
        )
        .unwrap();
        assert!(!validate_hex_gguf(&path, &expected));
        assert_eq!(find_in_hex_dirs(&[dir], &expected), None);
    }

    #[test]
    fn a_removed_catalog_model_in_the_hex_folder_is_left_alone() {
        // SenseVoice Small left the catalog; a file already in Hex's shared
        // folder is not an error, never matches, and is never touched.
        let contents = b"orphaned sensevoice weights".to_vec();
        let (_root, dir, _path) = hex_dir(&contents);
        let orphan = dir.join("SenseVoiceSmall-Q8_0.gguf");
        fs::write(&orphan, &contents).unwrap();
        let before = snapshot(&dir);
        assert_eq!(
            find_any_catalog_model_in_hex_dirs(std::slice::from_ref(&dir)),
            None
        );
        assert_eq!(snapshot(&dir), before, "the shared folder is read-only");
    }

    #[test]
    fn catalog_pins_map_to_expected_artifacts() {
        let expected = catalog_expected(TranscriptionModelId::ParakeetV2).unwrap();
        assert_eq!(expected.filename, "parakeet-tdt-0.6b-v2-Q8_0.gguf");
        assert_eq!(expected.bytes, 729_574_912);
        assert_eq!(expected.architecture.as_deref(), Some("parakeet"));
        assert_eq!(expected.variant.as_deref(), Some("tdt-0.6b-v2"));
        assert_eq!(catalog_expected(TranscriptionModelId::AppleSpeech), None);
    }
}
