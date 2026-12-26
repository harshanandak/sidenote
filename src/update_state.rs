//! Update state shared by the screens and platform adapters.
use serde::{Deserialize, Serialize};

pub enum CheckRequest {
    Manual,
    Focus,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Manual,
    Preparing,
    StoppingListener,
    Restarting,
    Checking,
    Available,
    Downloading,
    Ready,
    Error,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub channel: Option<String>,
    pub phase: Phase,
    pub version: String,
    pub progress: u8,
    pub notes: String,
    pub checked: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ListenerStatus {
    pub ready: bool,
    pub preparing: bool,
    pub error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InstallRefusal {
    Activity(String),
    Download,
    Installing,
    Recording,
    RecordingUnknown,
    UnsupportedHex,
    Storage,
    ListenerRecovery,
    ApplyFailed,
    Unavailable,
}

impl InstallRefusal {
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Activity(_) | Self::Download | Self::Installing | Self::Recording
        )
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Activity(message) => message,
            Self::Download => "Wait for the update download to finish.",
            Self::Installing => "An update is already being installed.",
            Self::Recording => "Finish recording before installing the update.",
            Self::RecordingUnknown => {
                "Hex is running but its recording status cannot be read. Treat it as recording and try again later."
            }
            Self::UnsupportedHex => {
                "Quit Hex, then choose Install and restart. Reopen Hex after Sidenote restarts."
            }
            Self::Storage => "Could not access update files. Check permissions and try again.",
            Self::ListenerRecovery => {
                "Reopen Sidenote to finish restarting its meeting listener, then retry the update."
            }
            Self::ApplyFailed => {
                "Could not prepare or start the update. Check the update package and try again."
            }
            Self::Unavailable => "Updates are unavailable.",
        }
    }
}
