use super::Scene;

pub(in crate::ui) const SCENES: &[Scene] = &[
    #[cfg(windows)]
    (
        "speech-host-missing-model",
        crate::ui::hex::settings::scene_speech_host_missing_model,
    ),
];
