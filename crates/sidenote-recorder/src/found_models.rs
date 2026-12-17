//! Ported from Hex `src/transcription/found_models.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root), with the header-profile check from Hex `src/transcription/custom_models.rs`.
//! Adapted to Sidenote types; Hex-default behaviour is preserved. Adopting a found catalog file, forgetting it, and GPU-memory sizing are not ported in this slice: Sidenote downloads catalog models through its app model store, and GPU enumeration lives in the `sidenote-asr` worker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use crate::gguf_header::{GgufHeader, TensorTypes};
use crate::models::{MODELS, ModelRuntime, TranscriptionModelId};

/// The model families Hex's runtime handles, with the names people know.
const ARCHITECTURES: [(&str, &str); 8] = [
    ("parakeet", "Parakeet"),
    ("whisper", "Whisper"),
    ("qwen3_asr", "Qwen3-ASR"),
    ("cohere_asr", "Cohere Transcribe"),
    ("cohere_v2", "Cohere Transcribe 2"),
    ("sensevoice", "SenseVoice"),
    ("gigaam", "GigaAM"),
    ("granite_speech5_ctc", "Granite Speech 5"),
];

const MAX_NAME_CHARS: usize = 64;

/// The family display name for `architecture`, or `architecture` itself when Hex does not name it.
fn family(architecture: &str) -> &str {
    ARCHITECTURES
        .iter()
        .find(|(name, _)| *name == architecture)
        .map_or(architecture, |(_, family)| family)
}

/// What a found file's header declares, once it passes every check Hex runs before a model loads.
#[derive(Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub architecture: String,
    pub variant: String,
    pub languages: Vec<String>,
    pub detects_language: bool,
    pub license: Option<String>,
    pub repository: Option<String>,
}

/// What else makes a refused K-quant import run: on Linux and Windows, the
/// speech engine on the CPU (Smaller model files, hex 61e701856). Nothing
/// when the refusal isn't about K quants or they already run here.
fn k_quant_hint(not_k_quants: bool, macos: bool, needs_cpu: bool) -> &'static str {
    if not_k_quants {
        ""
    } else if macos {
        ", or turn on Labs › Smaller model files"
    } else if needs_cpu {
        ", or set the speech engine to CPU"
    } else {
        ", or turn on Labs › Smaller model files and set the speech engine to CPU"
    }
}

/// Checks a header against what Hex can run, with the reason when it cannot:
/// the standard tensor types only.
pub fn profile_of(
    header: &GgufHeader,
    file_name: &str,
) -> Result<Profile, Box<dyn std::error::Error + Send + Sync>> {
    profile_of_with(header, file_name, TensorTypes::STANDARD)
}

/// [`profile_of`] against `types`: Smaller model files pass K-quant weights
/// when `types` includes them (the CPU speech engine on Linux and Windows).
pub fn profile_of_with(
    header: &GgufHeader,
    file_name: &str,
    types: TensorTypes,
) -> Result<Profile, Box<dyn std::error::Error + Send + Sync>> {
    let bail = |message: String| -> Box<dyn std::error::Error + Send + Sync> { message.into() };
    let Some(architecture) = header.string("general.architecture") else {
        return Err(bail(
            "it has no general.architecture, so Hex can't tell which model family it is".into(),
        ));
    };
    if !ARCHITECTURES.iter().any(|(name, _)| *name == architecture) {
        return Err(bail(format!(
            "its architecture is {architecture}, so it was made for another program. Hex runs only GGUF files converted with transcribe.cpp (Parakeet, Whisper, Qwen3-ASR, Cohere Transcribe, Cohere Transcribe 2, SenseVoice, GigaAM, or Granite Speech 5); for a model in Hex's list, download it from the list instead"
        )));
    }
    let Some(variant) = header.string("stt.variant") else {
        return Err(bail(format!(
            "it has no stt.variant; convert it with transcribe.cpp's converter for {}",
            family(architecture)
        )));
    };
    if header.tensor_types.is_empty() {
        return Err(bail("it has no tensors".into()));
    }
    let unsupported = header.unsupported_tensor_types_with(types);
    if !unsupported.is_empty() {
        let k_quant_lab = k_quant_hint(
            types.k_quants || !header.uses_k_quants(),
            cfg!(target_os = "macos"),
            !types.k_quants && !cfg!(target_os = "macos"),
        );
        return Err(bail(format!(
            "it has {} tensors; Hex runs only {} weights {}. Quantize it to Q8_0 with transcribe-quantize{k_quant_lab}",
            unsupported.join(", "),
            types.names(),
            types.platform()
        )));
    }
    let mut languages: Vec<String> = Vec::new();
    for language in header
        .string_arrays
        .get("general.languages")
        .into_iter()
        .flatten()
    {
        let language = language.trim().to_lowercase();
        if crate::models::is_known_language(&language) && !languages.contains(&language) {
            languages.push(language);
        }
    }
    if languages.is_empty() {
        return Err(bail(
            "its general.languages names no language Hex knows".into(),
        ));
    }
    Ok(Profile {
        name: header
            .string("general.name")
            .map_or_else(|| file_name.to_owned(), clamp_name),
        architecture: architecture.to_owned(),
        variant: variant.to_owned(),
        languages,
        detects_language: header.bool("stt.capability.lang_detect"),
        license: header.string("general.license").map(str::to_owned),
        repository: header.string("general.repo_url").map(str::to_owned),
    })
}

fn clamp_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME_CHARS)
        .collect()
}

/// One compatible GGUF found in the cache.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The snapshot path, which Hex reads in place.
    pub path: PathBuf,
    /// `owner/name` from the cache folder (`models--owner--name`).
    pub repository: String,
    /// The snapshot folder: the commit the file was downloaded at.
    pub revision: String,
    pub file_name: String,
    pub bytes: u64,
    /// The blob's name, which the hub cache gives the file's SHA-256; `None`
    /// when the snapshot holds a plain copy (Windows without symlinks).
    pub blob_sha256: Option<String>,
    /// The catalog model this file is, by its pinned SHA-256 and size (or
    /// its repository, file name, and size for a plain copy, checked in full
    /// when chosen).
    pub catalog: Option<TranscriptionModelId>,
    /// `general.name`, else the file name.
    pub name: String,
    pub architecture: String,
    pub variant: String,
    pub languages: Vec<String>,
    /// The quantization most of its weights use: Q8_0, a K quant, F16, or F32.
    pub compression: &'static str,
    /// The tensor data it loads, which estimates the memory it needs.
    pub tensor_bytes: u64,
    /// Whether its weights likely won't fit this computer's GPU memory.
    pub too_big: bool,
}

/// The first seven characters of `revision`, never splitting a character.
fn short_revision_str(revision: &str) -> &str {
    match revision.char_indices().nth(7) {
        Some((index, _)) => &revision[..index],
        None => revision,
    }
}

impl Found {
    /// The commit, shortened as the hub shows it.
    pub fn short_revision(&self) -> &str {
        short_revision_str(&self.revision)
    }

    /// `owner/name@abcdef1`.
    pub fn source(&self) -> String {
        format!("{}@{}", self.repository, self.short_revision())
    }
}

/// The home folder from the platform variables: `HOME`, else Windows'
/// `USERPROFILE`, else `HOMEDRIVE` joined with `HOMEPATH`.
fn user_home(
    home: Option<PathBuf>,
    userprofile: Option<PathBuf>,
    homedrive: Option<PathBuf>,
    homepath: Option<PathBuf>,
) -> Option<PathBuf> {
    home.or(userprofile).or_else(|| {
        homedrive
            .zip(homepath)
            .map(|(drive, path)| drive.join(path))
    })
}

/// The hub cache folder this computer uses, when it exists.
pub fn hub_dir() -> Option<PathBuf> {
    let from_env = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let directory = from_env("HF_HUB_CACHE")
        .or_else(|| from_env("HF_HOME").map(|home| home.join("hub")))
        .or_else(|| {
            user_home(
                from_env("HOME"),
                from_env("USERPROFILE"),
                from_env("HOMEDRIVE"),
                from_env("HOMEPATH"),
            )
            .map(|home| home.join(".cache").join("huggingface").join("hub"))
        })?;
    directory.is_dir().then_some(directory)
}

/// What one file's header said, keyed by what proves it unchanged.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Stamp {
    bytes: u64,
    modified: Option<SystemTime>,
    file_id: Option<u64>,
}

#[derive(Default)]
struct Cache {
    files: HashMap<PathBuf, (Stamp, Option<Found>)>,
    last: Vec<Found>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// The models the last scan found, without scanning.
pub fn last() -> Vec<Found> {
    CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last
        .clone()
}

/// Scans the hub cache now: headers only, and only files that changed since
/// they were last read. Exact catalog matches come first.
pub fn scan() -> Vec<Found> {
    let found = hub_dir().map(|hub| scan_in(&hub)).unwrap_or_default();
    CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last
        .clone_from(&found);
    found
}

fn scan_in(hub: &Path) -> Vec<Found> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let Ok(repositories) = std::fs::read_dir(hub) else {
        prune(hub, &seen);
        return found;
    };
    for repository in repositories.flatten() {
        let folder = repository.file_name().to_string_lossy().into_owned();
        let Some(name) = folder.strip_prefix("models--") else {
            continue;
        };
        let repository_name = name.replacen("--", "/", 1);
        let Ok(snapshots) = std::fs::read_dir(repository.path().join("snapshots")) else {
            continue;
        };
        for snapshot in snapshots.flatten() {
            let revision = snapshot.file_name().to_string_lossy().into_owned();
            let Ok(files) = std::fs::read_dir(snapshot.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_none_or(|extension| extension != "gguf") {
                    continue;
                }
                if path.is_file() {
                    seen.insert(path.clone());
                }
                if let Some(model) = read(&path, &repository_name, &revision) {
                    found.push(model);
                }
            }
        }
    }
    prune(hub, &seen);
    found.sort_by(|left, right| {
        left.catalog
            .is_none()
            .cmp(&right.catalog.is_none())
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.path.cmp(&right.path))
    });
    found
}

/// Keep only this scan's files for this hub, including unreadable headers.
/// A removed snapshot (or a dangling blob link) must release its metadata.
fn prune(hub: &Path, seen: &HashSet<PathBuf>) {
    CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .files
        .retain(|path, _| !path.starts_with(hub) || seen.contains(path));
}

fn stamp(path: &Path) -> Option<Stamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(Stamp {
        bytes: metadata.len(),
        modified: metadata.modified().ok(),
        file_id: file_id(&metadata),
    })
}

/// The file's identity on its volume: the inode on Unix; Windows reports
/// none through stable std, so size and modification time stand alone there.
pub fn file_id(metadata: &std::fs::Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(metadata.ino() ^ metadata.dev().rotate_left(32))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// One file's result, from the cache while its stamp holds.
fn read(path: &Path, repository: &str, revision: &str) -> Option<Found> {
    let stamp = stamp(path)?;
    let cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((cached, found)) = cache.files.get(path)
        && *cached == stamp
    {
        return found.clone();
    }
    drop(cache);
    let found = inspect(path, repository, revision, stamp.bytes);
    CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .files
        .insert(path.to_path_buf(), (stamp, found.clone()));
    found
}

fn inspect(path: &Path, repository: &str, revision: &str, bytes: u64) -> Option<Found> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let blob_sha256 = std::fs::read_link(path)
        .ok()
        .and_then(|target| {
            target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|name| name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(|name| name.to_lowercase());
    let catalog = catalog_match(blob_sha256.as_deref(), repository, &file_name, bytes);
    if let (Some(model), Some(_)) = (catalog, &blob_sha256) {
        return Some(catalog_found(
            path,
            repository,
            revision,
            file_name,
            bytes,
            blob_sha256,
            model,
        ));
    }
    let header = match crate::gguf_header::read(path) {
        Ok(header) => header,
        Err(_) => return None,
    };
    let profile = match crate::found_models::profile_of(&header, &file_name) {
        Ok(profile) => profile,
        Err(_) => return None,
    };
    Some(Found {
        path: path.to_path_buf(),
        repository: repository.to_owned(),
        revision: revision.to_owned(),
        file_name,
        bytes,
        blob_sha256,
        catalog,
        name: profile.name,
        architecture: profile.architecture,
        variant: profile.variant,
        languages: profile.languages,
        compression: compression(&header),
        tensor_bytes: header.tensor_bytes,
        too_big: false,
    })
}

/// The catalog model a cached file is: its blob name is the pinned SHA-256
/// and its size matches, or (a plain copy) its repository, file name, and
/// size match the pin.
fn catalog_match(
    blob_sha256: Option<&str>,
    repository: &str,
    file_name: &str,
    bytes: u64,
) -> Option<TranscriptionModelId> {
    MODELS
        .iter()
        .find(|model| {
            let ModelRuntime::Gguf(artifact) = model.runtime else {
                return false;
            };
            artifact.bytes == bytes
                && match blob_sha256 {
                    Some(sha256) => sha256 == artifact.sha256,
                    None => artifact.repository == repository && artifact.filename == file_name,
                }
        })
        .map(|model| model.id)
}

fn compression(header: &crate::gguf_header::GgufHeader) -> &'static str {
    let count = |kind| header.tensor_types.get(&kind).copied().unwrap_or(0);
    if count(14) > 0 {
        "Q6_K"
    } else if count(13) > 0 {
        "Q5_K"
    } else if count(12) > 0 {
        "Q4_K"
    } else if count(8) > 0 {
        "Q8_0"
    } else if count(1) > 0 {
        "F16"
    } else {
        "F32"
    }
}

/// A found file that is exactly a catalog model, described from the catalog.
fn catalog_found(
    path: &Path,
    repository: &str,
    revision: &str,
    file_name: String,
    bytes: u64,
    blob_sha256: Option<String>,
    model: TranscriptionModelId,
) -> Found {
    let definition = crate::models::definition(model);
    let (architecture, variant) = match definition.runtime {
        ModelRuntime::Gguf(artifact) => (artifact.architecture, artifact.variant),
        ModelRuntime::AppleSpeech => ("", ""),
    };
    Found {
        path: path.to_path_buf(),
        repository: repository.to_owned(),
        revision: revision.to_owned(),
        file_name,
        bytes,
        blob_sha256,
        catalog: Some(model),
        name: definition.name.to_owned(),
        architecture: architecture.to_owned(),
        variant: variant.to_owned(),
        languages: definition
            .languages
            .iter()
            .map(|code| (*code).to_owned())
            .collect(),
        compression: "Q8_0",
        tensor_bytes: bytes,
        too_big: false,
    }
}

/// `owner/name@abcdef1` for a file in the hub cache, from its path.
pub fn describe(path: &Path) -> Option<String> {
    let mut parts = path.iter().rev().skip(1);
    let revision = parts.next()?.to_string_lossy().into_owned();
    if parts.next()? != "snapshots" {
        return None;
    }
    let repository = parts.next()?.to_string_lossy();
    let repository = repository.strip_prefix("models--")?.replacen("--", "/", 1);
    Some(format!("{repository}@{}", short_revision_str(&revision)))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::gguf_header::tests::gguf;
    use std::fs;

    fn whisper() -> Vec<u8> {
        gguf(
            &[
                ("general.architecture", "whisper"),
                ("general.name", "Whisper Small"),
                ("stt.variant", "whisper-small"),
            ],
            &[("general.languages", &["en", "de"])],
            &[],
            &[("encoder.weight", 8, 64), ("norm", 0, 16)],
        )
    }

    fn temporary(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("sidenote-found-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn cache(
        hub: &Path,
        repository: &str,
        revision: &str,
        file: &str,
        sha256: &str,
        contents: Option<&[u8]>,
        length: u64,
    ) -> PathBuf {
        let folder = hub.join(format!("models--{}", repository.replacen('/', "--", 1)));
        let blobs = folder.join("blobs");
        let snapshot = folder.join("snapshots").join(revision);
        fs::create_dir_all(&blobs).unwrap();
        fs::create_dir_all(&snapshot).unwrap();
        let blob = blobs.join(sha256);
        match contents {
            Some(contents) => fs::write(&blob, contents).unwrap(),
            None => fs::File::create(&blob).unwrap().set_len(length).unwrap(),
        }
        let link = snapshot.join(file);
        std::os::unix::fs::symlink(format!("../../blobs/{sha256}"), &link).unwrap();
        link
    }

    #[test]
    fn windows_home_fallbacks_and_utf8_short_revision_hold() {
        assert_eq!(
            user_home(None, Some(PathBuf::from(r"C:\Users\person")), None, None),
            Some(PathBuf::from(r"C:\Users\person"))
        );
        assert_eq!(
            user_home(
                None,
                None,
                Some(PathBuf::from("C:")),
                Some(PathBuf::from("Users/person"))
            ),
            Some(PathBuf::from("C:").join("Users/person"))
        );
        assert_eq!(user_home(None, None, None, None), None);
        assert_eq!(short_revision_str("éééééééé"), "ééééééé");
        assert_eq!(short_revision_str("abc"), "abc");
    }

    #[test]
    fn cohere_v2_is_a_known_architecture_that_detects_language() {
        let bytes = gguf(
            &[
                ("general.architecture", "cohere_v2"),
                ("general.name", "Cohere Transcribe 2.0"),
                ("stt.variant", "cohere-transcribe-2.0"),
            ],
            &[("general.languages", &["en", "fr"])],
            &[("stt.capability.lang_detect", true)],
            &[("a", 0, 8), ("b", 8, 64)],
        );
        let header = crate::gguf_header::tests::read_header(bytes);
        let profile = profile_of(&header, "cohere-v2.gguf").unwrap();
        assert_eq!(profile.architecture, "cohere_v2");
        assert_eq!(family(&profile.architecture), "Cohere Transcribe 2");
        assert!(profile.detects_language);
    }

    /// Smaller model files (hex 61e701856, #3592): a K-quant file profiles
    /// on the CPU engine's types and is refused, naming the CPU engine, on
    /// the standard types.
    #[test]
    fn a_k_quant_file_profiles_only_with_k_quant_types() {
        let bytes = gguf(
            &[
                ("general.architecture", "whisper"),
                ("general.name", "Whisper Small Q4_K"),
                ("stt.variant", "whisper-small"),
            ],
            &[("general.languages", &["en"])],
            &[],
            &[("encoder.weight", 12, 256), ("norm", 8, 64)],
        );
        let header = crate::gguf_header::tests::read_header(bytes);
        assert_eq!(compression(&header), "Q4_K");
        let profile = profile_of_with(
            &header,
            "WhisperSmall-Q4_K.gguf",
            TensorTypes::WITH_K_QUANTS,
        )
        .unwrap();
        assert_eq!(profile.architecture, "whisper");
        let refused = profile_of(&header, "WhisperSmall-Q4_K.gguf").unwrap_err();
        let refused = refused.to_string();
        assert!(refused.contains("Q4_K (1) tensors"), "{refused}");
        if !cfg!(target_os = "macos") {
            assert!(
                refused.contains("set the speech engine to CPU"),
                "{refused}"
            );
            assert!(refused.contains("on this computer"), "{refused}");
        }
        assert_eq!(k_quant_hint(true, false, true), "");
        assert_eq!(
            k_quant_hint(false, true, false),
            ", or turn on Labs › Smaller model files"
        );
        assert_eq!(
            k_quant_hint(false, false, true),
            ", or set the speech engine to CPU"
        );
    }

    #[test]
    fn a_local_sensevoice_file_still_profiles_after_the_catalog_drop() {
        let bytes = gguf(
            &[
                ("general.architecture", "sensevoice"),
                ("general.name", "SenseVoice Small"),
                ("stt.variant", "sensevoice-small"),
            ],
            &[("general.languages", &["zh", "en"])],
            &[],
            &[("encoder.weight", 8, 64)],
        );
        let header = crate::gguf_header::tests::read_header(bytes);
        let profile = profile_of(&header, "SenseVoiceSmall-Q8_0.gguf").unwrap();
        assert_eq!(profile.architecture, "sensevoice");
        assert_eq!(family(&profile.architecture), "SenseVoice");
    }

    #[test]
    fn granite_speech5_ctc_is_a_known_architecture() {
        let bytes = gguf(
            &[
                ("general.architecture", "granite_speech5_ctc"),
                ("general.name", "Granite Speech 5"),
                ("stt.variant", "granite-speech-5.0-470m-turboctc"),
            ],
            &[("general.languages", &["en", "fr"])],
            &[],
            &[("encoder.weight", 8, 64)],
        );
        let header = crate::gguf_header::tests::read_header(bytes);
        let profile = profile_of(&header, "granite.gguf").unwrap();
        assert_eq!(profile.architecture, "granite_speech5_ctc");
    }

    #[test]
    fn scans_release_removed_snapshots_and_missing_hubs() {
        let hub = temporary("prune");
        for revision in 0..100 {
            let path = cache(
                &hub,
                "someone/model",
                &revision.to_string(),
                "model.gguf",
                &"ab".repeat(32),
                Some(b"not a gguf"),
                0,
            );
            assert!(scan_in(&hub).is_empty());
            let count = || {
                CACHE
                    .lock()
                    .unwrap()
                    .files
                    .keys()
                    .filter(|p| p.starts_with(&hub))
                    .count()
            };
            assert_eq!(count(), 1, "old snapshot metadata must not accumulate");
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir_all(&hub).unwrap();
        assert!(scan_in(&hub).is_empty());
        assert!(
            !CACHE
                .lock()
                .unwrap()
                .files
                .keys()
                .any(|p| p.starts_with(&hub))
        );
    }

    #[test]
    fn a_scan_finds_catalog_matches_and_compatible_files_without_writing() {
        let hub = temporary("scan");
        let v3 = crate::models::definition(TranscriptionModelId::ParakeetV3);
        let ModelRuntime::Gguf(artifact) = v3.runtime else {
            unreachable!("Parakeet v3 is a GGUF model")
        };
        cache(
            &hub,
            artifact.repository,
            artifact.revision,
            artifact.filename,
            artifact.sha256,
            None,
            artifact.bytes,
        );
        let contents = whisper();
        let sha256 = "ab".repeat(32);
        cache(
            &hub,
            "someone/whisper-small-gguf",
            "0123456789abcdef",
            "whisper-small-Q8_0.gguf",
            &sha256,
            Some(&contents),
            0,
        );
        cache(
            &hub,
            "someone/broken",
            "1111111",
            "broken.gguf",
            &"cd".repeat(32),
            Some(b"not a gguf"),
            0,
        );
        let found = scan_in(&hub);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert_eq!(found[0].catalog, Some(TranscriptionModelId::ParakeetV3));
        assert_eq!(found[0].blob_sha256.as_deref(), Some(artifact.sha256));
        let other = &found[1];
        assert_eq!(other.catalog, None);
        assert_eq!(other.name, "Whisper Small");
        assert_eq!(other.compression, "Q8_0");
        assert_eq!(other.source(), "someone/whisper-small-gguf@0123456");
        assert_eq!(other.languages, ["en", "de"]);
        assert_eq!(
            describe(&other.path).as_deref(),
            Some("someone/whisper-small-gguf@0123456")
        );
        assert_eq!(scan_in(&hub), found);
        fs::remove_dir_all(hub).unwrap();
    }
}
