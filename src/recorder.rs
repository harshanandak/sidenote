//! The app's side of the recorder seam (ADR 0011): which backend records, and the
//! adapters that put Hex and the ONNX Indic models behind the `sidenote_recorder` traits.
//!
//! Wave 2 adds the switch: [`RecorderChoice`] is persisted in `UiPrefs`
//! (`recorder_choice`, default Hex), and [`RecorderChoice::backend`] builds the chosen
//! [`RecorderBackend`]. Hex keeps its existing behaviour untouched; the built-in
//! recorder is [`sidenote_recorder::session::NativeRecorder`] over the real
//! Windows capture sources and a `sidenote-asr` worker transcriber.

pub use sidenote_recorder::{BackendKind, RecorderBackend, Transcriber};

pub mod hex_backend;
#[cfg(feature = "asr-runtime")]
pub mod onnx_transcriber;

use crate::core::RecorderChoice;
use crate::hex_engine::HexEngine;
use hex_backend::HexBackend;
use sidenote_recorder::asr_client::WorkerTranscriber;
use sidenote_recorder::backend::RecorderError;
use sidenote_recorder::protocol::ModelKind;
use sidenote_recorder::session::{NativeRecorder, SourcePair};
use sidenote_recorder::{Availability, StartRequest};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// The worker executable's file name beside the app executable.
pub const ASR_WORKER_NAME: &str = if cfg!(windows) {
    "sidenote-asr.exe"
} else {
    "sidenote-asr"
};

impl RecorderChoice {
    /// The backend this choice selects.
    pub const fn kind(self) -> BackendKind {
        match self {
            Self::Hex => BackendKind::Hex,
            Self::Native => BackendKind::Native,
        }
    }

    /// Builds the backend for this choice. Construction never starts a
    /// recording; see [`native_backend`] for the built-in recorder.
    pub fn backend(self, engine: HexEngine, meetings_dir: PathBuf) -> Arc<dyn RecorderBackend> {
        match self {
            Self::Hex => Arc::new(HexBackend::new(engine)),
            Self::Native => native_backend_with_dir(meetings_dir),
        }
    }
}

/// The built-in recorder over `meetings_dir`, with the worker factory and the
/// real capture sources. Construction never spawns the worker; that happens
/// when a recording starts, through the transcriber factory.
pub fn native_backend_with_dir(meetings_dir: PathBuf) -> Arc<dyn RecorderBackend> {
    Arc::new(NativeRecorder::with_factories_and_availability_probe(
        meetings_dir,
        Box::new(worker_transcriber),
        Box::new(open_sources),
        native_availability,
    ))
}

/// The built-in recorder writing into the app's meetings directory.
pub fn native_backend() -> Arc<dyn RecorderBackend> {
    native_backend_with_dir(crate::core::meetings_dir())
}

/// Opens the real Windows captures for one recording, or refuses elsewhere.
/// Mirrors `NativeRecorder`'s own default sources so the app can reuse them
/// with its fallible transcriber factory.
fn open_sources(request: &StartRequest, clock: Instant) -> Result<SourcePair, RecorderError> {
    #[cfg(windows)]
    {
        use sidenote_recorder::capture::AudioSource;
        let microphone = sidenote_recorder::capture::wasapi::MicrophoneCapture::open(
            request.microphone.as_deref(),
            clock,
        )?;
        let system = if request.system_audio {
            Some(
                Box::new(sidenote_recorder::capture::loopback::SystemCapture::open(
                    clock,
                )?) as Box<dyn AudioSource>,
            )
        } else {
            None
        };
        Ok(SourcePair {
            microphone: Some(Box::new(microphone)),
            system,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (request, clock);
        Err(RecorderError::Unavailable(
            "native audio capture is only available on Windows".to_owned(),
        ))
    }
}

/// The pieces the built-in recorder still needs, in user-safe words.
fn missing_pieces(worker: Option<&PathBuf>, model: Option<&PathBuf>, windows: bool) -> Vec<String> {
    let mut missing = Vec::new();
    if worker.is_none() {
        missing.push(format!(
            "the {ASR_WORKER_NAME} speech worker beside the app"
        ));
    }
    if model.is_none() {
        missing.push(
            "a downloaded GGUF speech model (Parakeet or Whisper) for the worker; download one under Recording & Audio settings"
                .to_owned(),
        );
    }
    if !windows {
        missing.push("native audio capture, which is only available on Windows".to_owned());
    }
    missing
}

/// The `sidenote-asr` executable beside the current executable, when present.
pub(crate) fn worker_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe()
        .ok()?
        .with_file_name(ASR_WORKER_NAME);
    exe.is_file().then_some(exe)
}

/// The catalog id of the GGUF model the Recording & Audio settings download offers first.
pub const NATIVE_GGUF_MODEL_ID: &str = "parakeet_v2";

/// The worker kind for catalog `id`, by the family its name carries.
fn model_kind(id: &str) -> ModelKind {
    if id.contains("parakeet") {
        ModelKind::Parakeet
    } else if id.contains("whisper") {
        ModelKind::Whisper
    } else {
        ModelKind::Other
    }
}

/// An installed GGUF model from the app's model catalogue, with its kind.
/// The first usable GGUF entry, skipping entries that are not installed or
/// carry no GGUF file instead of giving up on the whole catalogue. A legacy
/// whisper.cpp `.bin` GGUF (Hindi2Hinglish) counts too.
fn select_gguf_model(
    entries: impl IntoIterator<Item = (String, bool, Option<Vec<PathBuf>>)>,
) -> Option<(PathBuf, ModelKind)> {
    for (id, has_gguf, paths) in entries {
        if !has_gguf {
            continue;
        }
        let Some(paths) = paths else {
            continue;
        };
        let Some(path) = paths.into_iter().find(|path| {
            path.extension()
                .is_some_and(|ext| ext == "gguf" || ext == "bin")
        }) else {
            continue;
        };
        return Some((path, model_kind(&id)));
    }
    None
}

/// The GGUF artifacts Sidenote may reuse from Hex's models folder, in catalog order, with the architecture and variant Hex's pins name when the recorder catalog pins the same file.
fn expected_hex_ggufs() -> Vec<(&'static str, sidenote_recorder::hex_models::ExpectedGguf)> {
    crate::core::model_catalog::catalog()
        .iter()
        .filter(|model| {
            model.runtime == crate::core::model_catalog::Runtime::TranscribeCpp
                && model.role == crate::core::model_catalog::Role::Asr
        })
        .flat_map(|model| {
            model.files.iter().filter_map(move |file| {
                if !file.name.ends_with(".gguf") && !file.name.ends_with(".bin") {
                    return None;
                }
                let profile = sidenote_recorder::models::MODELS
                    .iter()
                    .find_map(|definition| {
                        let sidenote_recorder::models::ModelRuntime::Gguf(artifact) =
                            definition.runtime
                        else {
                            return None;
                        };
                        (artifact.filename == file.name && artifact.sha256 == file.sha256)
                            .then_some((artifact.architecture, artifact.variant))
                    });
                let expected = match profile {
                    Some((architecture, variant)) => {
                        sidenote_recorder::hex_models::ExpectedGguf::with_profile(
                            file.name,
                            file.bytes,
                            file.sha256,
                            architecture,
                            variant,
                        )
                    }
                    None => sidenote_recorder::hex_models::ExpectedGguf::new(
                        file.name,
                        file.bytes,
                        file.sha256,
                    ),
                };
                Some((model.id, expected))
            })
        })
        .collect()
}

/// Every catalog GGUF model available read-only in Hex's models folder, as `(catalog id, path)`.
/// Hex's folder is only read: nothing is copied, linked, written, or deleted there.
pub fn hex_gguf_models() -> Vec<(&'static str, PathBuf)> {
    let dirs = sidenote_recorder::hex_models::hex_models_dirs();
    expected_hex_ggufs()
        .into_iter()
        .filter_map(|(id, expected)| {
            sidenote_recorder::hex_models::find_in_hex_dirs(&dirs, &expected).map(|path| (id, path))
        })
        .collect()
}

/// The first catalog GGUF model available only through Hex's models folder, with its kind.
pub fn hex_gguf_model() -> Option<(PathBuf, ModelKind)> {
    hex_gguf_models()
        .into_iter()
        .next()
        .map(|(id, path)| (path, model_kind(id)))
}

/// Sidenote's own installed model when present, otherwise the Hex-shared one.
fn resolve_gguf_model(
    own: Option<(PathBuf, ModelKind)>,
    hex: Option<(PathBuf, ModelKind)>,
) -> Option<(PathBuf, ModelKind)> {
    sidenote_recorder::hex_models::prefer_own(own, hex)
}

fn own_gguf_model(store: &crate::core::model_catalog::ModelStore) -> Option<(PathBuf, ModelKind)> {
    select_gguf_model(
        crate::core::model_catalog::catalog()
            .iter()
            .map(|model| {
                let has_gguf = model.role == crate::core::model_catalog::Role::Asr
                    && (model.runtime == crate::core::model_catalog::Runtime::TranscribeCpp
                        || model.files.iter().any(|file| file.name.ends_with(".gguf")));
                let paths = store.installed_paths(model.id).ok().flatten();
                (model.id.to_owned(), has_gguf, paths)
            })
            .collect::<Vec<_>>(),
    )
}

fn gguf_model() -> Option<(PathBuf, ModelKind)> {
    let own = own_gguf_model(&crate::core::model_catalog::ModelStore::default());
    resolve_gguf_model(own, hex_gguf_model())
}

thread_local! {
    /// Test-only readiness override, so start-gate tests need no worker beside
    /// the test binary and no downloaded model. Ungated: the library is built
    /// without `cfg(test)` when the binary's tests link it.
    static TEST_NATIVE_READY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test-only: force built-in readiness on or off for this thread. Production
/// code never calls it; `None` restores the real probe.
pub fn set_native_ready_for_tests(ready: Option<bool>) {
    TEST_NATIVE_READY.set(ready);
}

/// Whether the built-in recorder can start now, and what is missing if not.
pub fn native_availability() -> Availability {
    if TEST_NATIVE_READY.get() == Some(true) {
        return Availability::Ready;
    }
    let worker = worker_exe();
    let model = gguf_model().map(|(path, _)| path);
    let missing = missing_pieces(worker.as_ref(), model.as_ref(), cfg!(windows));
    if missing.is_empty() {
        Availability::Ready
    } else {
        Availability::Unavailable(format!(
            "Built-in recorder is unavailable: missing {}.",
            missing.join("; ")
        ))
    }
}

/// Builds one worker transcriber for a recording, or fails with
/// [`RecorderError::Unavailable`] naming precisely what is missing.
pub fn worker_transcriber() -> Result<Box<dyn Transcriber>, RecorderError> {
    let worker = worker_exe();
    let model = gguf_model();
    let missing = missing_pieces(
        worker.as_ref(),
        model.as_ref().map(|(path, _)| path),
        cfg!(windows),
    );
    if !missing.is_empty() {
        return Err(RecorderError::Unavailable(format!(
            "built-in recorder needs {}",
            missing.join("; ")
        )));
    }
    let (exe, (model_path, kind)) = match (worker, model) {
        (Some(exe), Some(model)) => (exe, model),
        _ => {
            return Err(RecorderError::Unavailable(
                "built-in recorder worker or GGUF model is missing".to_owned(),
            ));
        }
    };
    match WorkerTranscriber::spawn(&exe, &model_path, kind, Vec::new()) {
        Ok(worker) => Ok(Box::new(worker)),
        Err(error) => Err(RecorderError::Unavailable(error.to_string())),
    }
}

/// Lists microphone capture endpoints as `(id, name)`; empty elsewhere.
pub fn microphone_devices() -> Vec<(String, String)> {
    #[cfg(windows)]
    {
        sidenote_recorder::capture::wasapi::MicrophoneCapture::devices().unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_map_to_backend_kinds() {
        assert_eq!(RecorderChoice::Hex.kind(), BackendKind::Hex);
        assert_eq!(RecorderChoice::Native.kind(), BackendKind::Native);
    }

    #[test]
    fn hex_choice_builds_the_hex_backend() {
        let backend =
            RecorderChoice::Hex.backend(HexEngine::new(), PathBuf::from("unused-meetings"));
        assert_eq!(backend.kind(), BackendKind::Hex);
    }

    #[test]
    fn native_choice_builds_a_native_backend_without_starting_it() {
        let backend =
            RecorderChoice::Native.backend(HexEngine::new(), PathBuf::from("unused-meetings"));
        assert_eq!(backend.kind(), BackendKind::Native);
    }

    #[test]
    fn missing_pieces_name_each_gap() {
        let all = missing_pieces(None, None, false);
        assert_eq!(all.len(), 3);
        assert!(all[0].contains(ASR_WORKER_NAME), "{}", all[0]);
        assert!(all[1].contains("GGUF"), "{}", all[1]);
        assert!(all[2].contains("Windows"), "{}", all[2]);
        let none = missing_pieces(
            Some(&PathBuf::from("sidenote-asr.exe")),
            Some(&PathBuf::from("model.gguf")),
            true,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn gguf_selection_skips_unusable_entries() {
        let entries = vec![
            ("onnx-only".to_owned(), false, None),
            ("parakeet-missing".to_owned(), true, None),
            (
                "whisper-model".to_owned(),
                true,
                Some(vec![
                    PathBuf::from("notes.txt"),
                    PathBuf::from("model.gguf"),
                ]),
            ),
        ];
        let (path, kind) = select_gguf_model(entries).unwrap();
        assert_eq!(path, PathBuf::from("model.gguf"));
        assert_eq!(kind, ModelKind::Whisper);
        let entries = vec![
            (
                "parakeet-model".to_owned(),
                true,
                Some(vec![PathBuf::from("a.onnx")]),
            ),
            (
                "parakeet-model".to_owned(),
                true,
                Some(vec![PathBuf::from("b.gguf")]),
            ),
        ];
        let (path, kind) = select_gguf_model(entries).unwrap();
        assert_eq!(path, PathBuf::from("b.gguf"));
        assert_eq!(kind, ModelKind::Parakeet);
    }

    #[test]
    fn catalog_gguf_entries_match_the_ported_hex_artifacts() {
        use sidenote_recorder::models::{ModelRuntime, TranscriptionModelId};
        let pinned = [
            ("parakeet_v2", TranscriptionModelId::ParakeetV2),
            ("parakeet_v3", TranscriptionModelId::ParakeetV3),
            (
                "whisper_large_v3_turbo",
                TranscriptionModelId::WhisperLargeV3Turbo,
            ),
            (
                "whisper_hindi2hinglish_swift",
                TranscriptionModelId::WhisperHindi2HinglishSwift,
            ),
        ];
        for (id, model_id) in pinned {
            let model = crate::core::model_catalog::model(id).unwrap();
            assert_eq!(
                model.runtime,
                crate::core::model_catalog::Runtime::TranscribeCpp,
                "{id}"
            );
            let definition = sidenote_recorder::models::definition(model_id);
            let ModelRuntime::Gguf(artifact) = definition.runtime else {
                panic!("{id} is not a GGUF catalog model in Hex's list");
            };
            assert_eq!(model.files.len(), 1, "{id}");
            let file = &model.files[0];
            assert_eq!(file.name, artifact.filename, "{id}");
            assert_eq!(file.sha256, artifact.sha256, "{id}");
            assert_eq!(file.bytes, artifact.bytes, "{id}");
            assert_eq!(file.url, artifact.download_url(), "{id}");
        }
        let (path, kind) = select_gguf_model(vec![(
            "whisper_hindi2hinglish_swift".to_owned(),
            true,
            Some(vec![PathBuf::from("ggml-hinglish-swift-q5_1.bin")]),
        )])
        .unwrap();
        assert!(path.ends_with("ggml-hinglish-swift-q5_1.bin"));
        assert_eq!(kind, ModelKind::Whisper);
    }

    #[test]
    fn expected_hex_ggufs_exclude_the_vad_model() {
        assert!(
            !expected_hex_ggufs()
                .iter()
                .any(|(id, _)| *id == "silero-vad"),
            "the VAD model was expected as a Hex speech GGUF"
        );
    }

    #[test]
    fn vad_only_install_is_not_selected_as_the_speech_model() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::core::model_catalog::ModelStore::new(root.path().to_owned());
        let model = crate::core::model_catalog::model("silero-vad").unwrap();
        let file = &model.files[0];
        let dir = root.path().join("models").join("silero-vad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file.name), vec![0u8; file.bytes as usize]).unwrap();
        let expected: Vec<_> = model
            .files
            .iter()
            .map(|f| (f.name, f.sha256, f.bytes))
            .collect();
        std::fs::write(
            dir.join("installed.json"),
            serde_json::to_vec(&expected).unwrap(),
        )
        .unwrap();
        assert!(
            store.installed_paths("silero-vad").unwrap().is_some(),
            "the temp VAD install was not recognised as installed"
        );
        assert!(
            own_gguf_model(&store)
                .is_none_or(|(path, _)| path.file_name().is_some_and(|name| name != file.name)),
            "the VAD file was selected as the speech model"
        );
    }

    #[test]
    fn own_store_model_wins_over_a_hex_shared_model() {
        let own = Some((PathBuf::from("own/model.gguf"), ModelKind::Parakeet));
        let hex = Some((PathBuf::from("hex/model.gguf"), ModelKind::Whisper));
        assert_eq!(resolve_gguf_model(own.clone(), hex.clone()), own);
        assert_eq!(resolve_gguf_model(None, hex.clone()), hex);
        assert_eq!(resolve_gguf_model(None, None), None);
    }

    #[test]
    fn the_worker_factory_reports_what_is_missing() {
        match worker_transcriber() {
            Err(RecorderError::Unavailable(message)) => {
                assert!(message.contains("built-in recorder needs"), "{message}");
            }
            Err(other) => panic!("expected Unavailable, got {other:?}"),
            Ok(_) => panic!("worker spawned without a resolved GGUF model"),
        }
    }
}
