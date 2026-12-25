use super::Scene;
use crate::ui::hex::settings;

pub(in crate::ui) const SCENES: &[Scene] = &[(
    "speech-host-missing-model",
    settings::scene_speech_host_missing_model,
)];
