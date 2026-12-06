use sidenote::core::notes::JobState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Job,
    Ready,
    Preparing,
    Short,
    Off,
    Draft,
    Idle,
    Requested,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Evidence<'a> {
    pub job: Option<&'a JobState>,
    pub submitting: bool,
    pub short: bool,
    pub off: bool,
    pub draft: bool,
    pub summary: bool,
    pub requested: bool,
}

impl Phase {
    pub fn from_evidence(e: Evidence<'_>) -> Self {
        match e.job {
            Some(job) if e.summary || !matches!(job, JobState::NoHelper | JobState::NeedsClick) => {
                Self::Job
            }
            _ if e.submitting => Self::Preparing,
            _ if e.summary => Self::Ready,
            _ if e.short => Self::Short,
            _ if e.off => Self::Off,
            _ if e.draft => Self::Draft,
            _ if e.requested => Self::Requested,
            Some(_) => Self::Job,
            None => Self::Idle,
        }
    }

    pub fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::Job | Self::Ready => return None,
            Self::Preparing => "Preparing notes…",
            Self::Short => "Too short for notes",
            Self::Off => "Meeting summary is off",
            Self::Draft => "Draft notes",
            Self::Idle | Self::Requested => "Ready to generate notes",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_state_uses_evidence_from_the_current_attempt() {
        let project = Phase::from_evidence;
        let mut evidence = Evidence::default();
        assert_eq!(project(evidence), Phase::Idle);
        evidence.requested = true;
        assert_eq!(project(evidence), Phase::Requested);
        evidence.short = true;
        assert_eq!(project(evidence), Phase::Short);
        evidence.short = false;
        evidence.draft = true;
        assert_eq!(project(evidence), Phase::Draft);
        evidence.off = true;
        assert_eq!(project(evidence), Phase::Off);
        evidence.submitting = true;
        assert_eq!(project(evidence), Phase::Preparing);
        evidence.job = Some(&JobState::Running);
        assert_eq!(project(evidence), Phase::Job);
    }

    #[test]
    fn idle_and_requested_phases_do_not_use_dead_state_copy() {
        for phase in [Phase::Idle, Phase::Requested] {
            let label = phase.label().unwrap();
            assert_eq!(label, "Ready to generate notes");
            assert_ne!(label, "Notes haven't started");
        }
    }
}
