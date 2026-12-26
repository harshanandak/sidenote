//! Promotion and revision-bound dismissal of device-local speaker matches.
use super::{
    ActionBand, DecisionKind, GraphSnapshot, ParticipantSignal, RecognitionCache, ScoredSuggestion,
    SignalKind, denylists,
};
use crate::core::speakers;
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dismissed {
    meeting: String,
    speaker: String,
    person: String,
    revision: String,
}

pub(super) fn eligible(kind: SignalKind, score: u8, runner: u8, conflict: bool) -> bool {
    matches!(
        kind,
        SignalKind::TrustedSpeakerEmail | SignalKind::ExplicitSpeakerBinding
    ) && score >= 92
        && score.saturating_sub(runner) >= 15
        && !conflict
}

pub(super) fn unique_owner(graph: &GraphSnapshot, email: &str, person: &str) -> bool {
    if denylists::is_shared_or_role_mailbox(email) {
        return false;
    }
    let email = denylists::email_match_key(email);
    let mut found = false;
    for (key, reg) in &graph.person_emails {
        if reg.data.active && denylists::email_match_key(&reg.data.address_norm) == email {
            let Some((owner, _)) = key.split_once(':') else {
                return false;
            };
            let (canonical, cycle) = graph.resolve_person_id(owner);
            if cycle || canonical != person {
                return false;
            }
            found = true;
        }
    }
    found
}

pub(super) fn calibrate(
    cache: &mut RecognitionCache,
    meeting: &str,
    signals: &[ParticipantSignal],
    rows: &mut [ScoredSuggestion],
    graph: &GraphSnapshot,
) {
    for i in 0..rows.len() {
        let row = &rows[i];
        if row.decision != DecisionKind::SpeakerTurn || row.band != ActionBand::Suggest {
            continue;
        }
        let (Some(speaker), Some(email)) = (
            row.target_speaker.as_deref(),
            row.candidate_email.as_deref(),
        ) else {
            continue;
        };
        let evidence: Vec<_> = signals
            .iter()
            .filter(|s| {
                s.decision == DecisionKind::SpeakerTurn && s.target_speaker == row.target_speaker
            })
            .collect();
        let Some(primary) = evidence.iter().find(|s| {
            s.kind == SignalKind::TrustedSpeakerEmail
                && s.source_id == "hex_manifest"
                && s.evidence == format!("manifest_email:{speaker}")
                && s.candidate_email.as_deref() == Some(email)
        }) else {
            continue;
        };
        let Ok(bytes) = serde_json::to_vec(&evidence) else {
            continue;
        };
        cache
            .revisions
            .entry(meeting.into())
            .or_default()
            .insert(speaker.into(), blake3::hash(&bytes).to_hex().to_string());
        let Some(person) = row.candidate_person_id.as_deref() else {
            continue;
        };
        if !speakers::hex_id(speaker) || !unique_owner(graph, email, person) {
            continue;
        }
        let runner = rows
            .iter()
            .filter(|other| {
                other.decision == row.decision
                    && other.target_speaker == row.target_speaker
                    && other.candidate_key != row.candidate_key
            })
            .map(|other| other.score)
            .max();
        let conflict = runner.is_some()
            || evidence
                .iter()
                .any(|s| s.candidate_email.as_deref().is_some_and(|e| e != email));
        if eligible(
            primary.kind,
            row.score,
            runner.unwrap_or_default(),
            conflict,
        ) {
            rows[i].band = ActionBand::AutoLinked;
        }
    }
}

impl RecognitionCache {
    pub(super) fn restore_dismissals(&mut self, dismissed: Vec<Dismissed>, graph: &GraphSnapshot) {
        for d in &dismissed {
            if self
                .revisions
                .get(&d.meeting)
                .and_then(|r| r.get(&d.speaker))
                != Some(&d.revision)
            {
                continue;
            }
            for row in self.meetings.get_mut(&d.meeting).into_iter().flatten() {
                if matches!(row.band, ActionBand::Suggest | ActionBand::AutoLinked)
                    && row.target_speaker.as_ref() == Some(&d.speaker)
                    && row
                        .candidate_person_id
                        .as_deref()
                        .is_some_and(|id| graph.merged_sources(id).contains(&d.person))
                {
                    row.band = ActionBand::Suppressed;
                }
            }
        }
        self.dismissals = dismissed;
    }

    /// Reject a stale selection and persist only the local dismissal.
    pub fn unlink(
        state: &Path,
        meeting: &str,
        speaker: &str,
        person: &str,
        revision: &str,
    ) -> io::Result<bool> {
        let mut cache = Self::load(state)?;
        if cache
            .revisions
            .get(meeting)
            .and_then(|r| r.get(speaker))
            .map(String::as_str)
            != Some(revision)
        {
            return Ok(false);
        }
        let Some(row) = cache
            .meetings
            .get_mut(meeting)
            .into_iter()
            .flatten()
            .find(|r| {
                r.band == ActionBand::AutoLinked
                    && r.target_speaker.as_deref() == Some(speaker)
                    && r.candidate_person_id.as_deref() == Some(person)
            })
        else {
            return Ok(false);
        };
        row.band = ActionBand::Suppressed;
        cache.dismissals.push(Dismissed {
            meeting: meeting.into(),
            speaker: speaker.into(),
            person: person.into(),
            revision: revision.into(),
        });
        cache.save_if_changed(state)
    }
}
