//! Operational provenance, separate from recognizer text and helper instructions.
use super::revision::Revision;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

pub(crate) const PARTIAL_COVERAGE_STATUS: &str =
    "captured transcript retained: routed text covers only part of this entry";
const LEGACY_PARTIAL_COVERAGE_STATUS: &str =
    "captured Hex retained: routed text covers only part of this entry";
const RETAINED_PREFIX: &str = "captured transcript retained: ";
const LEGACY_RETAINED_PREFIX: &str = "captured Hex retained: ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    GuardRejected,
    Uncalibrated,
    InvalidScores,
    PinnedRevisionUnavailable,
    SelectedRevisionUnavailable,
    PendingRecordInvalid,
    RoutingFailed,
    PausedForRecording,
    RecordingStatusUnknown,
    CpuLanguageAssetsUnavailable,
    SpeechPackRefused,
    #[serde(alias = "cpu_language_models_downloading")]
    CpuLanguageModelsMissing {
        ready: u8,
    },
    DeadlineExpired,
    EnglishFirst,
}
impl Reason {
    pub fn message(self) -> Cow<'static, str> {
        match self {
            Self::GuardRejected => {
                "Language confidence was too low. Notes use the recorded transcript for that speech."
            }
            Self::Uncalibrated => {
                "Language routing was not calibrated for this language set. Notes use the recorded transcript."
            }
            Self::InvalidScores => {
                "Language detection returned invalid scores. Notes use the recorded transcript."
            }
            Self::PinnedRevisionUnavailable | Self::SelectedRevisionUnavailable => {
                "The routed transcript was missing or damaged. Notes use the recorded transcript."
            }
            Self::PendingRecordInvalid => {
                "The language-routing request record was damaged. Notes use the recorded transcript."
            }
            Self::RoutingFailed => "A language pass failed. Notes use the recorded transcript.",
            Self::PausedForRecording => {
                "A new meeting started, so the Hindi and Telugu passes paused. Notes use the recorded English transcript."
            }
            Self::RecordingStatusUnknown => {
                "Recording status could not be checked, so the Hindi and Telugu passes paused. Notes use the recorded English transcript."
            }
            Self::CpuLanguageAssetsUnavailable => {
                "CPU language passes are unavailable because the ONNX runtime or a verified model pack is missing. Notes use the recorded transcript."
            }
            Self::SpeechPackRefused => {
                "A language pack failed its checks, so no language pass ran. Notes use the recorded transcript."
            }
            Self::CpuLanguageModelsMissing { ready: ready @ 0..=3 } => {
                return format!(
                    "Hindi and Telugu models are not installed yet; download them once in Settings, Models (about 567 MB). {ready} of 4 ready. Notes use the recorded transcript."
                ).into();
            }
            Self::CpuLanguageModelsMissing { .. } => {
                return Self::CpuLanguageAssetsUnavailable.message();
            }
            Self::DeadlineExpired => {
                "Language routing missed the Stop deadline. Notes use the recorded transcript."
            }
            Self::EnglishFirst => {
                "Notes use the recorded English transcript, not Hindi and Telugu passes."
            }
        }
        .into()
    }

    fn legacy_message(self) -> Cow<'static, str> {
        match self {
            Self::GuardRejected => {
                "Language confidence was too low. Notes use the captured Hex transcript for that speech."
            }
            Self::Uncalibrated => {
                "Language routing was not calibrated for this language set. Notes use captured Hex text."
            }
            Self::InvalidScores => {
                "Language detection returned invalid scores. Notes use captured Hex text."
            }
            Self::PinnedRevisionUnavailable | Self::SelectedRevisionUnavailable => {
                "The routed transcript was missing or damaged. Notes use the captured Hex transcript."
            }
            Self::PendingRecordInvalid => {
                "The language-routing request record was damaged. Notes use the captured Hex transcript."
            }
            Self::RoutingFailed => "A language pass failed. Notes use the captured Hex transcript.",
            Self::PausedForRecording => {
                "A new meeting started, so the Hindi and Telugu passes paused. Notes use the English Hex captured."
            }
            Self::RecordingStatusUnknown => {
                "Hex recording status could not be checked, so the Hindi and Telugu passes paused. Notes use the English Hex captured."
            }
            Self::CpuLanguageAssetsUnavailable => {
                "CPU language passes are unavailable because the ONNX runtime or a verified model pack is missing. Notes use the captured Hex transcript."
            }
            Self::SpeechPackRefused => {
                "A language pack failed its checks, so no language pass ran. Notes use the captured Hex transcript."
            }
            Self::CpuLanguageModelsMissing { ready: ready @ 0..=3 } => {
                return format!(
                    "Hindi and Telugu models are not installed yet; download them once in Settings, Models (about 567 MB). {ready} of 4 ready. Notes use the captured Hex transcript."
                )
                .into();
            }
            Self::CpuLanguageModelsMissing { .. } => {
                return Self::CpuLanguageAssetsUnavailable.legacy_message();
            }
            Self::DeadlineExpired => {
                "Language routing missed the Stop deadline. Notes use the captured Hex transcript."
            }
            Self::EnglishFirst => {
                "Notes use the English Hex captured, not Hindi and Telugu passes."
            }
        }
        .into()
    }
}

pub(crate) fn accepts_stored_status(
    expected: &str,
    stored: &str,
    reasons: &[RoutingFallback],
) -> bool {
    if stored == expected {
        return true;
    }
    if expected == PARTIAL_COVERAGE_STATUS && stored == LEGACY_PARTIAL_COVERAGE_STATUS {
        return true;
    }
    let Some(expected_body) = expected.strip_prefix(RETAINED_PREFIX) else {
        return false;
    };
    let Some(stored_body) = stored.strip_prefix(LEGACY_RETAINED_PREFIX) else {
        return false;
    };
    reasons
        .iter()
        .any(|r| expected_body == r.reason.message() && stored_body == r.reason.legacy_message())
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub track: String,
    pub start: f64,
    pub end: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoutingFallback {
    pub reason: Reason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<Interval>,
}
impl RoutingFallback {
    pub fn new(reason: Reason) -> Self {
        Self {
            reason,
            interval: None,
        }
    }
}
pub fn read(data: &Revision) -> serde_json::Result<Vec<RoutingFallback>> {
    data.provenance
        .get("routing_fallbacks")
        .cloned()
        .map(serde_json::from_value)
        .unwrap_or_else(|| Ok(Vec::new()))
}
pub fn message(reasons: &[RoutingFallback]) -> String {
    let mut messages = Vec::new();
    for r in reasons {
        let text = r.reason.message();
        if !messages.contains(&text) {
            messages.push(text);
        }
    }
    messages.join(" ")
}
pub(crate) fn attach(data: &mut Revision, reasons: &[RoutingFallback]) -> serde_json::Result<()> {
    if reasons.is_empty() {
        return Ok(());
    }
    if data.provenance.is_null() {
        data.provenance = serde_json::json!({});
    }
    data.provenance["routing_fallbacks"] = serde_json::to_value(reasons)?;
    for r in reasons {
        let text = r.reason.message().into_owned();
        if !data.transcript.warnings.contains(&text) {
            data.transcript.warnings.push(text.clone());
        }
        for s in &mut data.transcript.segments {
            if s.sources.iter().any(|o| !o.chunk.english.is_empty())
                && r.interval
                    .as_ref()
                    .is_none_or(|i| i.track == s.track && i.start < s.end && s.start < i.end)
            {
                s.status = format!("{RETAINED_PREFIX}{text}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        LEGACY_PARTIAL_COVERAGE_STATUS, LEGACY_RETAINED_PREFIX, PARTIAL_COVERAGE_STATUS,
        RETAINED_PREFIX, Reason, RoutingFallback, accepts_stored_status,
    };

    #[test]
    fn fallback_messages_never_name_hex() {
        let reasons = [
            Reason::GuardRejected,
            Reason::Uncalibrated,
            Reason::InvalidScores,
            Reason::PinnedRevisionUnavailable,
            Reason::SelectedRevisionUnavailable,
            Reason::PendingRecordInvalid,
            Reason::RoutingFailed,
            Reason::PausedForRecording,
            Reason::RecordingStatusUnknown,
            Reason::CpuLanguageAssetsUnavailable,
            Reason::SpeechPackRefused,
            Reason::CpuLanguageModelsMissing { ready: 0 },
            Reason::CpuLanguageModelsMissing { ready: 2 },
            Reason::CpuLanguageModelsMissing { ready: 4 },
            Reason::DeadlineExpired,
            Reason::EnglishFirst,
        ];
        for reason in reasons {
            let text = reason.message();
            assert!(!text.is_empty(), "{reason:?}");
            assert!(!text.to_lowercase().contains("hex"), "{reason:?}: {text}");
            let expected = format!("{RETAINED_PREFIX}{text}");
            let legacy = format!("{LEGACY_RETAINED_PREFIX}{}", reason.legacy_message());
            let list = [RoutingFallback::new(reason)];
            assert!(accepts_stored_status(&expected, &expected, &list));
            assert!(accepts_stored_status(&expected, &legacy, &list));
            assert!(!accepts_stored_status(
                &expected,
                "captured Hex retained: forged",
                &list
            ));
        }
        assert!(accepts_stored_status(
            PARTIAL_COVERAGE_STATUS,
            LEGACY_PARTIAL_COVERAGE_STATUS,
            &[]
        ));
        assert!(!accepts_stored_status(
            PARTIAL_COVERAGE_STATUS,
            "captured Hex retained: forged",
            &[]
        ));
    }
}
