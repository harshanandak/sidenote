//! Ported from Hex `src/transcription/models.rs` and `src/transcription/artifacts.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved. The catalog definitions, language helpers, choices, and picker order are Hex's; model download, verification, custom imports, and Hex's Labs gating are not ported here (Sidenote downloads through its app model store).

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::artifacts::{
    COHERE_2_ARTIFACT, COHERE_2_NANO_ARTIFACT, COHERE_ARTIFACT, COHERE_LANGUAGES,
    GIGAAM_V3_E2E_RNNT_ARTIFACT, GRANITE_SPEECH_5_ARTIFACT, GRANITE_SPEECH_5_LANGUAGES,
    HINGLISH_SWIFT_ARTIFACT, IVRIT_WHISPER_ARTIFACT, NB_WHISPER_MEDIUM_ARTIFACT,
    NEMOTRON_3_5_ASR_ARTIFACT, NEMOTRON_3_5_LANGUAGES, NEMOTRON_3_5_LOCALES, ORUKEET_ARTIFACT,
    PARAKEET_ULTRA_ARTIFACT, PARAKEET_UNIFIED_ENGLISH_ARTIFACT, PARAKEET_V2_ARTIFACT,
    PARAKEET_V3_ARTIFACT, PARAKEET_V3_LANGUAGES, QWEN_ARTIFACT, QWEN_LANGUAGES, QWENCLEO_ARTIFACT,
    UNDERDOG_BARK_3_CLEAN_ARTIFACT, UNDERDOG_BARK_3_PRO_ARTIFACT, WHISPER_ARTIFACT,
};
use crate::languages::{LANGUAGES, is_listed};

/// A catalog model. Saved as its wire name (`parakeet_v3`); a name this build does not know fails to decode.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TranscriptionModelId {
    #[default]
    ParakeetUnifiedEnglish,
    ParakeetV2,
    ParakeetV3,
    Orukeet,
    WhisperLargeV3Turbo,
    WhisperHindi2HinglishSwift,
    Qwen3Asr06B,
    QwenCleoAsr17B,
    IvritWhisperLargeV3Turbo,
    CohereTranscribe,
    CohereTranscribe2,
    CohereTranscribe2Nano,
    UnderdogBark3Pro,
    UnderdogBark3Clean,
    ParakeetUltra,
    Nemotron35Asr,
    GigaAmV3,
    NbWhisperMedium,
    GraniteSpeech5,
    AppleSpeech,
}

impl Serialize for TranscriptionModelId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TranscriptionModelId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        name.parse().map_err(serde::de::Error::custom)
    }
}

impl TranscriptionModelId {
    /// This model's wire name.
    pub fn as_str(&self) -> &str {
        match self {
            Self::ParakeetUnifiedEnglish => "parakeet_unified_en",
            Self::ParakeetV2 => "parakeet_v2",
            Self::ParakeetV3 => "parakeet_v3",
            Self::Orukeet => "orukeet",
            Self::WhisperLargeV3Turbo => "whisper_large_v3_turbo",
            Self::WhisperHindi2HinglishSwift => "whisper_hindi2hinglish_swift",
            Self::Qwen3Asr06B => "qwen3_asr06_b",
            Self::QwenCleoAsr17B => "qwencleo_asr_1_7b",
            Self::IvritWhisperLargeV3Turbo => "ivrit_whisper_large_v3_turbo",
            Self::CohereTranscribe => "cohere_transcribe",
            Self::CohereTranscribe2 => "cohere_transcribe_2",
            Self::CohereTranscribe2Nano => "cohere_transcribe_2_nano",
            Self::UnderdogBark3Pro => "underdog_bark_3_pro",
            Self::UnderdogBark3Clean => "underdog_bark_3_clean",
            Self::ParakeetUltra => "parakeet_ultra",
            Self::Nemotron35Asr => "nemotron_3_5_asr",
            Self::GigaAmV3 => "gigaam_v3",
            Self::NbWhisperMedium => "nb_whisper_medium",
            Self::GraniteSpeech5 => "granite_speech_5",
            Self::AppleSpeech => "apple_speech",
        }
    }
}

impl FromStr for TranscriptionModelId {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "parakeet_unified_en" => Ok(Self::ParakeetUnifiedEnglish),
            "parakeet_v2" => Ok(Self::ParakeetV2),
            "parakeet_v3" => Ok(Self::ParakeetV3),
            "orukeet" => Ok(Self::Orukeet),
            "whisper_large_v3_turbo" => Ok(Self::WhisperLargeV3Turbo),
            "whisper_hindi2hinglish_swift" => Ok(Self::WhisperHindi2HinglishSwift),
            "qwen3_asr06_b" => Ok(Self::Qwen3Asr06B),
            "qwencleo_asr_1_7b" => Ok(Self::QwenCleoAsr17B),
            "ivrit_whisper_large_v3_turbo" => Ok(Self::IvritWhisperLargeV3Turbo),
            "cohere_transcribe" => Ok(Self::CohereTranscribe),
            "cohere_transcribe_2" => Ok(Self::CohereTranscribe2),
            "cohere_transcribe_2_nano" => Ok(Self::CohereTranscribe2Nano),
            "underdog_bark_3_pro" => Ok(Self::UnderdogBark3Pro),
            "underdog_bark_3_clean" => Ok(Self::UnderdogBark3Clean),
            "parakeet_ultra" => Ok(Self::ParakeetUltra),
            "nemotron_3_5_asr" => Ok(Self::Nemotron35Asr),
            "gigaam_v3" => Ok(Self::GigaAmV3),
            "nb_whisper_medium" => Ok(Self::NbWhisperMedium),
            "granite_speech_5" => Ok(Self::GraniteSpeech5),
            "apple_speech" => Ok(Self::AppleSpeech),
            _ => Err(format!("unknown transcription model: {value}")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recommendation {
    Recommended,
    Fastest,
    MostAccurate,
    Vocabulary,
}

#[derive(Clone, Copy)]
pub struct ModelChoice {
    pub model: &'static ModelDefinition,
    pub recommendation: Recommendation,
}

pub struct ModelDefinition {
    pub id: TranscriptionModelId,
    pub name: &'static str,
    pub realtime: &'static str,
    /// Word error rate on the model's own benchmark, in percent; `None` when the system manages the model and publishes none.
    pub word_error_rate: Option<f64>,
    /// The pinned artifact advertises streaming, so dictation can transcribe while the shortcut is held. It still streams only on a GPU device and after its load probe succeeds; otherwise it transcribes the whole clip.
    pub streams: bool,
    pub runtime: ModelRuntime,
    pub languages: &'static [&'static str],
    pub accepts_language_hint: bool,
    pub supports_language_detection: bool,
}

/// How a model's transcription takes the vocabulary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VocabularyUse {
    /// Parakeet's transducer heads bias their decode toward the terms (Labs > Vocabulary biasing).
    Bias,
    /// Whisper and Qwen3-ASR read the terms as their context prompt.
    Prompt,
    None,
}

#[derive(Clone, Copy)]
pub enum ModelRuntime {
    Gguf(&'static GgufArtifact),
    AppleSpeech,
}

pub struct GgufArtifact {
    pub filename: &'static str,
    pub revision: &'static str,
    pub repository: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub architecture: &'static str,
    pub variant: &'static str,
}

impl GgufArtifact {
    /// The pinned Hugging Face download URL for this artifact.
    pub fn download_url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repository, self.revision, self.filename
        )
    }
}

impl ModelDefinition {
    /// Whether this catalog model can run in Sidenote: GGUF models can, the platform-managed Apple Speech runtime cannot.
    pub fn available(&self) -> bool {
        match self.runtime {
            ModelRuntime::AppleSpeech => false,
            ModelRuntime::Gguf(_) => true,
        }
    }

    /// Whether this model supports `language` (or detection, for [`AUTO_LANGUAGE`]).
    pub fn supports_language(&self, language: &str) -> bool {
        if language == AUTO_LANGUAGE {
            self.supports_language_detection
        } else {
            self.languages.contains(&"*") || self.languages.contains(&language)
        }
    }

    /// `language` as the runtime expects it for this model.
    pub fn runtime_language<'a>(&self, language: &'a str) -> &'a str {
        match self.id {
            TranscriptionModelId::WhisperLargeV3Turbo if language == "fil" => "tl",
            TranscriptionModelId::Nemotron35Asr => NEMOTRON_3_5_LOCALES
                .iter()
                .find_map(|(code, locale)| (*code == language).then_some(*locale))
                .unwrap_or(language),
            _ => language,
        }
    }

    /// The language hint to pass this model, when it takes one and `language` is not [`AUTO_LANGUAGE`].
    pub fn runtime_language_hint<'a>(&self, language: &'a str) -> Option<&'a str> {
        (language != AUTO_LANGUAGE && self.accepts_language_hint)
            .then(|| self.runtime_language(language))
    }

    /// The languages Settings offers for this model, in [`LANGUAGES`] order, Auto first when the model detects the language, then the other languages the model declares.
    pub fn language_choices(&self) -> Vec<&'static str> {
        LANGUAGES
            .iter()
            .map(|(code, _)| *code)
            .filter(|code| self.supports_language(code))
            .chain(
                self.languages
                    .iter()
                    .copied()
                    .filter(|code| *code != "*" && !is_listed(code)),
            )
            .collect()
    }

    /// The language a switch to this model falls back to when it does not support the selected one: English when it can, else its first.
    pub fn default_language(&self) -> &'static str {
        if self.supports_language("en") {
            "en"
        } else {
            self.languages.first().copied().unwrap_or("en")
        }
    }

    /// `language` when this model supports it, else its default language, so a model switch always yields a valid selection.
    pub fn language_for<'a>(&self, language: &'a str) -> &'a str {
        if self.supports_language(language) {
            language
        } else {
            self.default_language()
        }
    }

    /// This model's languages, plus [`AUTO_LANGUAGE`] when it detects the language.
    pub fn presentation_languages(&self) -> Vec<&'static str> {
        self.languages
            .iter()
            .copied()
            .chain(self.supports_language_detection.then_some(AUTO_LANGUAGE))
            .collect()
    }

    /// This artifact's download size, as Hex labels it.
    pub fn size_label(&self) -> String {
        match self.runtime {
            ModelRuntime::AppleSpeech => "Managed".into(),
            ModelRuntime::Gguf(artifact) if artifact.bytes >= 1_000_000_000 => {
                format!("{:.1} GB", artifact.bytes as f64 / 1_000_000_000.0)
            }
            ModelRuntime::Gguf(artifact) => format!("{} MB", artifact.bytes / 1_000_000),
        }
    }

    /// How transcription feeds this model the vocabulary.
    pub fn vocabulary_use(&self) -> VocabularyUse {
        match self.runtime {
            ModelRuntime::Gguf(artifact) if artifact.architecture == "parakeet" => {
                VocabularyUse::Bias
            }
            ModelRuntime::Gguf(artifact)
                if matches!(artifact.architecture, "whisper" | "qwen3_asr") =>
            {
                VocabularyUse::Prompt
            }
            _ => VocabularyUse::None,
        }
    }

    /// Whether this model reads the vocabulary.
    pub fn uses_vocabulary(&self) -> bool {
        self.vocabulary_use() != VocabularyUse::None
    }

    /// This artifact's download size in bytes, when it has one.
    pub const fn download_bytes(&self) -> Option<u64> {
        match self.runtime {
            ModelRuntime::Gguf(artifact) => Some(artifact.bytes),
            ModelRuntime::AppleSpeech => None,
        }
    }
}

/// Silero VAD v6.2. Dictation and meetings skip audio it finds no speech in, because models hallucinate closing phrases such as "thank you" on silence and room noise. It downloads with every transcription model.
pub const SPEECH_DETECTOR_ARTIFACT: GgufArtifact = GgufArtifact {
    filename: "silero-vad-v6.2-F32.gguf",
    revision: "a9b2d61c20ae4ddf3644edb34969e8185a485448",
    repository: "handy-computer/silero-vad-v6.2-gguf",
    bytes: 1_241_056,
    sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
    architecture: "silero_vad",
    variant: "v6.2",
};

pub const MODELS: &[ModelDefinition] = &[
    ModelDefinition {
        id: TranscriptionModelId::ParakeetUnifiedEnglish,
        name: "Parakeet Unified English",
        realtime: "~163x",
        word_error_rate: Some(1.60),
        streams: true,
        runtime: ModelRuntime::Gguf(&PARAKEET_UNIFIED_ENGLISH_ARTIFACT),
        languages: &["en"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::ParakeetV2,
        name: "Parakeet v2",
        realtime: "~55x",
        word_error_rate: Some(1.69),
        streams: false,
        runtime: ModelRuntime::Gguf(&PARAKEET_V2_ARTIFACT),
        languages: &["en"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::ParakeetV3,
        name: "Parakeet v3",
        realtime: "~33x",
        word_error_rate: Some(1.94),
        streams: false,
        runtime: ModelRuntime::Gguf(&PARAKEET_V3_ARTIFACT),
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::Orukeet,
        name: "Orukeet",
        realtime: "~33x",
        word_error_rate: Some(1.86),
        streams: false,
        runtime: ModelRuntime::Gguf(&ORUKEET_ARTIFACT),
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::WhisperHindi2HinglishSwift,
        name: "Whisper Hindi2Hinglish Swift",
        realtime: "Unmeasured",
        word_error_rate: None,
        streams: false,
        runtime: ModelRuntime::Gguf(&HINGLISH_SWIFT_ARTIFACT),
        languages: &["hi", "en"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::WhisperLargeV3Turbo,
        name: "Whisper large-v3-turbo",
        realtime: "~19x",
        word_error_rate: Some(2.01),
        streams: false,
        runtime: ModelRuntime::Gguf(&WHISPER_ARTIFACT),
        languages: &["*"],
        accepts_language_hint: true,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::Qwen3Asr06B,
        name: "Qwen3-ASR 0.6B",
        realtime: "~16x",
        word_error_rate: Some(7.64),
        streams: false,
        runtime: ModelRuntime::Gguf(&QWEN_ARTIFACT),
        languages: QWEN_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::QwenCleoAsr17B,
        name: "QwenCleo-ASR 1.7B",
        realtime: "~9x",
        word_error_rate: Some(19.85),
        streams: false,
        runtime: ModelRuntime::Gguf(&QWENCLEO_ARTIFACT),
        languages: &["ar"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::IvritWhisperLargeV3Turbo,
        name: "ivrit.ai Whisper large-v3-turbo",
        realtime: "~19x",
        word_error_rate: Some(18.45),
        streams: false,
        runtime: ModelRuntime::Gguf(&IVRIT_WHISPER_ARTIFACT),
        languages: &["he"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::CohereTranscribe,
        name: "Cohere Transcribe",
        realtime: "73x",
        word_error_rate: Some(1.27),
        streams: false,
        runtime: ModelRuntime::Gguf(&COHERE_ARTIFACT),
        languages: COHERE_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::CohereTranscribe2,
        name: "Cohere Transcribe 2",
        // Measured at 93x on Apple M5 Ultra Metal (Q8_0, word timestamps, 8.6 s
        // English clip). Upstream reports 9.41x on Ryzen 7 PRO 4750U Vulkan
        // (~1.17x Cohere v1's 7.58-8.46x on the same rig).
        realtime: "~93x",
        // LibriSpeech test-clean Q8_0, transcribe.cpp's published conversion
        // benchmark (FLEURS 14-language mean 4.31%, en 3.27%).
        word_error_rate: Some(1.37),
        streams: false,
        runtime: ModelRuntime::Gguf(&COHERE_2_ARTIFACT),
        languages: COHERE_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::CohereTranscribe2Nano,
        name: "Cohere Transcribe 2 Nano",
        // Measured at 110x on Apple M5 Ultra Metal (Q8_0, word timestamps, 8.6 s
        // English clip). Upstream reports 31.34x on Ryzen 7 PRO 4750U Vulkan
        // (~3.3x Cohere 2.0's 9.41x on the same rig).
        realtime: "~110x",
        // LibriSpeech test-clean Q8_0, transcribe.cpp's published conversion
        // benchmark (FLEURS 14-language mean 5.67%, en 4.05%).
        word_error_rate: Some(1.59),
        streams: false,
        runtime: ModelRuntime::Gguf(&COHERE_2_NANO_ARTIFACT),
        languages: COHERE_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::UnderdogBark3Pro,
        name: "Underdog Bark 3.0 Pro",
        realtime: "~33x",
        word_error_rate: Some(1.38),
        streams: false,
        runtime: ModelRuntime::Gguf(&UNDERDOG_BARK_3_PRO_ARTIFACT),
        languages: &["en"],
        accepts_language_hint: false,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::UnderdogBark3Clean,
        name: "Underdog Bark 3.0 Clean",
        realtime: "~33x",
        word_error_rate: Some(1.71),
        streams: false,
        runtime: ModelRuntime::Gguf(&UNDERDOG_BARK_3_CLEAN_ARTIFACT),
        languages: &["en"],
        accepts_language_hint: false,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::ParakeetUltra,
        name: "Parakeet Ultra",
        realtime: "~33x",
        word_error_rate: Some(1.80),
        streams: false,
        runtime: ModelRuntime::Gguf(&PARAKEET_ULTRA_ARTIFACT),
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::Nemotron35Asr,
        name: "Nemotron 3.5 ASR",
        realtime: "~25x",
        word_error_rate: Some(3.05),
        streams: true,
        runtime: ModelRuntime::Gguf(&NEMOTRON_3_5_ASR_ARTIFACT),
        languages: NEMOTRON_3_5_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::GigaAmV3,
        name: "GigaAM v3",
        realtime: "~40x",
        word_error_rate: Some(5.37),
        streams: false,
        runtime: ModelRuntime::Gguf(&GIGAAM_V3_E2E_RNNT_ARTIFACT),
        languages: &["ru"],
        accepts_language_hint: false,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::NbWhisperMedium,
        name: "NB-Whisper Medium",
        realtime: "~17x",
        word_error_rate: Some(6.68),
        streams: false,
        runtime: ModelRuntime::Gguf(&NB_WHISPER_MEDIUM_ARTIFACT),
        languages: &["no"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
    ModelDefinition {
        id: TranscriptionModelId::GraniteSpeech5,
        name: "Granite Speech 5.0",
        realtime: "~25x",
        word_error_rate: Some(4.77),
        streams: false,
        runtime: ModelRuntime::Gguf(&GRANITE_SPEECH_5_ARTIFACT),
        languages: GRANITE_SPEECH_5_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
    },
    ModelDefinition {
        id: TranscriptionModelId::AppleSpeech,
        name: "Apple Speech",
        realtime: "On device",
        word_error_rate: None,
        streams: false,
        runtime: ModelRuntime::AppleSpeech,
        languages: &["*"],
        accepts_language_hint: true,
        supports_language_detection: false,
    },
];

pub const AUTO_LANGUAGE: &str = "auto";

/// The catalog definition for `id`; an unknown id falls back to the first catalog entry rather than panicking.
pub fn definition(id: TranscriptionModelId) -> &'static ModelDefinition {
    MODELS
        .iter()
        .find(|model| model.id == id)
        .unwrap_or(&MODELS[0])
}

/// Every catalog model.
pub fn all_models() -> Vec<&'static ModelDefinition> {
    MODELS.iter().collect()
}

pub fn choices_for_runtime(language: &str) -> Vec<ModelChoice> {
    use Recommendation::{Fastest, MostAccurate, Recommended, Vocabulary};
    use TranscriptionModelId::{
        CohereTranscribe2, GigaAmV3, IvritWhisperLargeV3Turbo, NbWhisperMedium,
        ParakeetUnifiedEnglish, ParakeetV3, Qwen3Asr06B, WhisperLargeV3Turbo,
    };
    let choices: &[(TranscriptionModelId, Recommendation)] = match language {
        AUTO_LANGUAGE => &[(WhisperLargeV3Turbo, Recommended), (Qwen3Asr06B, Fastest)],
        "en" => &[
            (ParakeetUnifiedEnglish, Recommended),
            (CohereTranscribe2, MostAccurate),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        "zh" => &[
            (Qwen3Asr06B, Recommended),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        "yue" | "ko" => &[
            (Qwen3Asr06B, Recommended),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        "ja" => &[(WhisperLargeV3Turbo, Recommended)],
        "el" => &[
            (CohereTranscribe2, Recommended),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        "fi" | "sv" | "da" => &[(WhisperLargeV3Turbo, Recommended), (ParakeetV3, Fastest)],
        "mt" => &[(ParakeetV3, Recommended)],
        "ar" => &[
            (WhisperLargeV3Turbo, Recommended),
            (CohereTranscribe2, MostAccurate),
        ],
        "tr" | "ms" | "fil" | "fa" | "mk" => &[(WhisperLargeV3Turbo, Recommended)],
        "he" => &[
            (IvritWhisperLargeV3Turbo, Recommended),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        "ru" => &[(GigaAmV3, Recommended), (WhisperLargeV3Turbo, Vocabulary)],
        "no" => &[
            (NbWhisperMedium, Recommended),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        "vi" => &[
            (Qwen3Asr06B, Recommended),
            (CohereTranscribe2, MostAccurate),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        language if PARAKEET_V3_LANGUAGES.contains(&language) => {
            &[(ParakeetV3, Recommended), (WhisperLargeV3Turbo, Vocabulary)]
        }
        language if QWEN_LANGUAGES.contains(&language) => &[
            (Qwen3Asr06B, Recommended),
            (WhisperLargeV3Turbo, Vocabulary),
        ],
        _ => &[(WhisperLargeV3Turbo, Recommended)],
    };
    choices
        .iter()
        .map(|&(id, recommendation)| ModelChoice {
            model: definition(id),
            recommendation,
        })
        .collect()
}

/// Every available model in the picker's order for `language`: its recommendations first, each with its badge, then the other models that support it, then those that would change the language.
pub fn picker_models(language: &str) -> Vec<(&'static ModelDefinition, Option<Recommendation>)> {
    let recommended = choices_for_runtime(language);
    let others = MODELS
        .iter()
        .filter(|model| model.available())
        .filter(|model| recommended.iter().all(|choice| choice.model.id != model.id));
    let (supporting, switching): (Vec<_>, Vec<_>) =
        others.partition(|model| model.supports_language(language));
    recommended
        .iter()
        .map(|choice| (choice.model, Some(choice.recommendation)))
        .chain(
            supporting
                .into_iter()
                .chain(switching)
                .map(|model| (model, None)),
        )
        .collect()
}

/// Whisper large-v3's language codes, for its `"*"` catalog entry: the local API accepts these beyond the languages Settings lists.
const WHISPER_LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it",
    "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur",
    "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn",
    "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si",
    "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo",
    "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jw", "su", "yue",
];

/// Whether `language` is a code Hex knows: one Settings lists, or one of Whisper's, which only models that accept any language support.
pub fn is_known_language(language: &str) -> bool {
    known_language(language).is_some()
}

/// `language` as Hex's own `'static` code, when Hex knows it.
pub fn known_language(language: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .map(|(code, _)| *code)
        .chain(WHISPER_LANGUAGES.iter().copied())
        .find(|code| *code == language)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_id_round_trips_through_its_wire_name() {
        for model in MODELS {
            assert_eq!(
                model.id.as_str().parse::<TranscriptionModelId>(),
                Ok(model.id)
            );
            assert_eq!(definition(model.id).id, model.id);
        }
        assert_eq!(
            "nope".parse::<TranscriptionModelId>(),
            Err("unknown transcription model: nope".to_owned())
        );
    }

    /// Catalog diff against the 9e7ae52e base: Cohere Transcribe 2 and 2 Nano
    /// are added and SenseVoice Small is removed; every other entry is
    /// unchanged, in the same order.
    #[test]
    fn catalog_diff_against_base_is_cohere_added_sensevoice_removed() {
        let wire_names: Vec<&str> = MODELS.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            wire_names,
            [
                "parakeet_unified_en",
                "parakeet_v2",
                "parakeet_v3",
                "orukeet",
                "whisper_hindi2hinglish_swift",
                "whisper_large_v3_turbo",
                "qwen3_asr06_b",
                "qwencleo_asr_1_7b",
                "ivrit_whisper_large_v3_turbo",
                "cohere_transcribe",
                "cohere_transcribe_2",
                "cohere_transcribe_2_nano",
                "underdog_bark_3_pro",
                "underdog_bark_3_clean",
                "parakeet_ultra",
                "nemotron_3_5_asr",
                "gigaam_v3",
                "nb_whisper_medium",
                "granite_speech_5",
                "apple_speech",
            ]
        );
        // Orphan tolerance: a saved sense_voice_small selection is unknown to
        // this build, so a loader falls back to its default instead of
        // failing; it must not parse back into a catalog model.
        assert_eq!(
            "sense_voice_small".parse::<TranscriptionModelId>(),
            Err("unknown transcription model: sense_voice_small".to_owned())
        );
        // And neither zh nor ja routing recommends it any more.
        for language in ["zh", "ja"] {
            assert!(
                choices_for_runtime(language)
                    .iter()
                    .all(|choice| choice.model.id.as_str() != "sense_voice_small"),
                "{language}"
            );
        }
    }

    /// Every GGUF the catalog downloads must carry its notice with the exact
    /// repository and pinned revision.
    #[test]
    fn third_party_notices_name_every_downloadable_artifact() {
        let notices = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../THIRD_PARTY_NOTICES.md"),
        )
        .expect("THIRD_PARTY_NOTICES.md is in the repository root");
        let artifacts = MODELS
            .iter()
            .filter_map(|model| match model.runtime {
                ModelRuntime::Gguf(artifact) => Some(artifact),
                ModelRuntime::AppleSpeech => None,
            })
            .chain(std::iter::once(&SPEECH_DETECTOR_ARTIFACT));
        for artifact in artifacts {
            let url = format!(
                "https://huggingface.co/{}/tree/{}",
                artifact.repository, artifact.revision
            );
            assert!(
                notices.contains(&url),
                "{} ({}) is missing from THIRD_PARTY_NOTICES.md",
                artifact.filename,
                artifact.repository
            );
        }
    }

    #[test]
    fn cohere_transcribe_2_holds_the_recommendation_badges() {
        let badges = |language: &str| {
            choices_for_runtime(language)
                .iter()
                .map(|choice| (choice.model.id, choice.recommendation))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            badges("en"),
            [
                (
                    TranscriptionModelId::ParakeetUnifiedEnglish,
                    Recommendation::Recommended
                ),
                (
                    TranscriptionModelId::CohereTranscribe2,
                    Recommendation::MostAccurate
                ),
                (
                    TranscriptionModelId::WhisperLargeV3Turbo,
                    Recommendation::Vocabulary
                ),
            ]
        );
        assert_eq!(
            badges("el")[0],
            (
                TranscriptionModelId::CohereTranscribe2,
                Recommendation::Recommended
            )
        );
        for language in ["ar", "vi"] {
            assert!(
                badges(language).contains(&(
                    TranscriptionModelId::CohereTranscribe2,
                    Recommendation::MostAccurate
                )),
                "{language}"
            );
        }
        // Japanese stays on Whisper, and Cohere v1 stays in the catalog with
        // its wire name, so saved selections keep working.
        assert_eq!(
            badges("ja"),
            [(
                TranscriptionModelId::WhisperLargeV3Turbo,
                Recommendation::Recommended
            )]
        );
        assert_eq!(
            "cohere_transcribe".parse::<TranscriptionModelId>(),
            Ok(TranscriptionModelId::CohereTranscribe)
        );
    }

    #[test]
    fn cohere_transcribe_2_detects_language_and_takes_a_hint() {
        for id in [
            TranscriptionModelId::CohereTranscribe2,
            TranscriptionModelId::CohereTranscribe2Nano,
        ] {
            let model = definition(id);
            assert_eq!(model.language_for("auto"), "auto");
            assert_eq!(model.runtime_language_hint("auto"), None);
            assert_eq!(model.runtime_language_hint("en"), Some("en"));
            assert!(model.supports_language_detection);
            let ModelRuntime::Gguf(artifact) = model.runtime else {
                panic!("Cohere Transcribe 2 is a GGUF model");
            };
            assert_eq!(artifact.architecture, "cohere_v2");
        }
        // Cohere v1 keeps its earlier behaviour: no detection, English for auto.
        let v1 = definition(TranscriptionModelId::CohereTranscribe);
        assert!(!v1.supports_language_detection);
        assert_eq!(v1.language_for("auto"), "en");
    }

    #[test]
    fn artifact_urls_are_pinned_https() {
        for model in MODELS {
            if let ModelRuntime::Gguf(artifact) = model.runtime {
                let url = artifact.download_url();
                assert!(url.starts_with("https://huggingface.co/"), "{url}");
                assert_eq!(model.download_bytes(), Some(artifact.bytes));
            }
        }
    }
}
