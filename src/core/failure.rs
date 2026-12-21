//! Content-free diagnostics: never retain error messages or paths.
use std::{fmt, io};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Stage {
    MeetingJob,
    KbConfigEmpty,
    KbConfigInvalid,
    KbGit,
    KbSnapshot,
    CheckLock,
    CheckInput,
    CheckStorage,
    CheckRunner,
    CheckOutput,
    CheckPreparation,
    NotesSettingsRead,
    NotesExePath,
    NotesWorkerSpawn,
    CatchUpActivity,
    CatchUpSettings,
    CatchUpMeetings,
    CatchUpEnqueue,
    CatchUpScriptLock,
    CatchUpScriptCommand,
    CatchUpRouting,
}
impl Stage {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::MeetingJob => "MEETING_JOB",
            Self::KbConfigEmpty => "KB_CONFIG_EMPTY",
            Self::KbConfigInvalid => "KB_CONFIG_INVALID",
            Self::KbGit => "KB_GIT",
            Self::KbSnapshot => "KB_SNAPSHOT",
            Self::CheckLock => "CHECK_LOCK",
            Self::CheckInput => "CHECK_INPUT",
            Self::CheckStorage => "CHECK_STORAGE",
            Self::CheckRunner => "CHECK_RUNNER",
            Self::CheckOutput => "CHECK_OUTPUT",
            Self::CheckPreparation => "CHECK_PREPARATION",
            Self::NotesSettingsRead => "NOTES_SETTINGS_READ",
            Self::NotesExePath => "NOTES_EXE_PATH",
            Self::NotesWorkerSpawn => "NOTES_WORKER_SPAWN",
            Self::CatchUpActivity => "CATCH_UP_ACTIVITY",
            Self::CatchUpSettings => "CATCH_UP_SETTINGS",
            Self::CatchUpMeetings => "CATCH_UP_MEETINGS",
            Self::CatchUpEnqueue => "CATCH_UP_ENQUEUE",
            Self::CatchUpScriptLock => "CATCH_UP_SCRIPT_LOCK",
            Self::CatchUpScriptCommand => "CATCH_UP_SCRIPT_COMMAND",
            Self::CatchUpRouting => "CATCH_UP_ROUTING",
        }
    }
    pub(crate) fn error(self, error: io::Error) -> io::Error {
        if error.get_ref().is_some_and(|e| e.is::<Failure>()) {
            return error;
        }
        io::Error::new(
            error.kind(),
            Failure {
                stage: self,
                kind: error.kind(),
                os: super::store_io::os_code(&error),
                reason: super::store_io::relay_reason(&error),
            },
        )
    }
}
#[derive(Debug)]
struct Failure {
    stage: Stage,
    kind: io::ErrorKind,
    /// The OS error number, kept so an `Uncategorized` kind (for example a
    /// Windows sharing or lock violation) can still be told apart in the log.
    os: Option<i32>,
    reason: Option<&'static str>,
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.os {
            Some(code) => write!(f, "{} ({:?}, os {code})", self.stage.code(), self.kind),
            None => write!(f, "{} ({:?})", self.stage.code(), self.kind),
        }?;
        if let Some(reason) = self.reason {
            write!(f, " reason={reason}")?;
        }
        Ok(())
    }
}
impl std::error::Error for Failure {}

pub struct StagedIo<S> {
    pub stage: S,
    pub source: io::Error,
}

impl<S: fmt::Debug> fmt::Debug for StagedIo<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedIo")
            .field("stage", &self.stage)
            .field("kind", &self.source.kind())
            .field("os", &crate::core::store_io::os_code(&self.source))
            .finish()
    }
}

pub(crate) trait AtStage<T> {
    fn at(self, stage: Stage) -> io::Result<T>;
    fn staged<S>(self, stage: S) -> Result<T, StagedIo<S>>;
}
impl<T> AtStage<T> for io::Result<T> {
    fn at(self, stage: Stage) -> io::Result<T> {
        self.map_err(|error| stage.error(error))
    }

    fn staged<S>(self, stage: S) -> Result<T, StagedIo<S>> {
        self.map_err(|source| StagedIo { stage, source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage_drops_raw_content_and_preserves_the_original_boundary() {
        let error = Stage::KbGit.error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "synthetic private text",
        ));
        let error = Stage::CheckStorage.error(error);
        assert_eq!(error.to_string(), "KB_GIT (PermissionDenied)");
    }
    #[test]
    fn stage_keeps_the_os_error_number() {
        let error = Stage::NotesSettingsRead.error(io::Error::from_raw_os_error(32));
        let text = error.to_string();
        assert!(text.starts_with("NOTES_SETTINGS_READ ("), "{text}");
        assert!(text.ends_with(", os 32)"), "{text}");
    }
}
