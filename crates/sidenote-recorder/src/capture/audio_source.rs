//! What a recording's system track captures: all computer audio, or one
//! application's output.
//!
//! Adapted from Hex `src/meeting/audio_source.rs` (MIT); see ADR 0011. Hex's
//! output-device choice, labs gate, and mid-recording choice changes are
//! dropped: the choice is part of the start request and fixed for a recording.

use serde::{Deserialize, Serialize};

/// One audio source the settings window offers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceEntry {
    /// The platform's stable identity, with versions in the path left out.
    /// Windows: the executable's lowercase path, such as
    /// `c:\\slack\\app-*\\slack.exe`. Linux: the executable's path,
    /// `flatpak:` with a Flatpak application, or `name:` with the program's
    /// name when its path is not known.
    pub id: String,
    /// What the window shows.
    pub name: String,
}

/// Which audio a recording's system track records.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceChoice {
    /// Every output, as meetings have always recorded (the default).
    #[default]
    All,
    /// One application's output only.
    App {
        /// The platform's stable identity for the app.
        id: String,
        /// The app's display name, kept so a saved choice stays readable
        /// while the app isn't playing.
        name: String,
    },
}

impl SourceChoice {
    /// Whether this choice records every output.
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    /// The app this choice records, while it names one.
    pub fn app_id(&self) -> Option<&str> {
        match self {
            Self::App { id, .. } => Some(id),
            Self::All => None,
        }
    }

    /// Whether both choices name the same source, whatever display name each
    /// carries.
    pub fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::All, Self::All) => true,
            (Self::App { id: left, .. }, Self::App { id: right, .. }) => left == right,
            _ => false,
        }
    }

    /// The English label the window shows.
    pub fn name(&self) -> &str {
        match self {
            Self::All => "All system audio",
            Self::App { name, .. } => name,
        }
    }
}

/// The applications playing audio right now, each once. The listing never
/// fails: a platform that cannot answer, or does not support listing, lists
/// nothing. Call off the UI thread: listing reads process metadata or runs a
/// sound-server query.
pub fn playing_apps() -> Vec<SourceEntry> {
    #[cfg(windows)]
    {
        super::app_sessions::playing_apps()
    }
    #[cfg(target_os = "linux")]
    {
        super::pipewire::playing_apps()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_round_trips_through_json() {
        for choice in [
            SourceChoice::All,
            SourceChoice::App {
                id: "ms-teams.exe".into(),
                name: "Microsoft Teams".into(),
            },
        ] {
            let json = serde_json::to_string(&choice).unwrap();
            let decoded: SourceChoice = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, choice, "{json}");
        }
        assert_eq!(
            serde_json::to_string(&SourceChoice::All).unwrap(),
            "\"all\"",
            "All is the plain default a settings file writes"
        );
        assert_eq!(
            serde_json::to_string(&SourceChoice::App {
                id: "chrome".into(),
                name: "Chrome".into(),
            })
            .unwrap(),
            r#"{"app":{"id":"chrome","name":"Chrome"}}"#
        );
    }

    #[test]
    fn a_malformed_saved_choice_decodes_to_all() {
        for saved in [
            "null",
            "\"future\"",
            "{}",
            r#"{"app":{"id":7,"name":"Music"}}"#,
            r#"{"output":{"id":"speakers","name":"Speakers"}}"#,
            "[\"all\"]",
        ] {
            let decoded: SourceChoice = serde_json::from_str(saved).unwrap_or_default();
            assert_eq!(decoded, SourceChoice::All, "{saved}");
        }
    }

    #[test]
    fn choices_match_by_source_id_not_display_name() {
        let listed = SourceChoice::App {
            id: "google-chrome".into(),
            name: "Google Chrome".into(),
        };
        let renamed = SourceChoice::App {
            id: "google-chrome".into(),
            name: "Chrome".into(),
        };
        assert!(renamed.same_source(&listed));
        assert!(!SourceChoice::All.same_source(&listed));
        assert!(SourceChoice::All.same_source(&SourceChoice::All));
        assert_eq!(listed.app_id(), Some("google-chrome"));
        assert_eq!(SourceChoice::All.app_id(), None);
        assert_eq!(SourceChoice::All.name(), "All system audio");
    }
}
