//! Device-local recognition. Automatic decisions never mutate synced stores.
pub mod apply;
pub mod denylists;
pub mod scorer;
pub mod sources;
#[cfg(test)]
mod tests;

use super::{
    Meeting, file_reads, graph::GraphSnapshot, orgs::OrgsSnapshot, people::Affiliations, store_io,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

pub const CACHE_REL: &str = "local/recognition.json";
const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Strictly separated signal decisions so mentions never conflate with speaker or attendance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Attendance,
    SpeakerTurn,
    Mention,
    Affiliation,
}

/// Origin class determining the non-additive max-primary base ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    ExplicitSpeakerBinding,
    TrustedSpeakerEmail,
    UniqueManifestFullName,
    RosterAlias,
    TranscriptSelfIntroFull,
    TranscriptSelfIntroFirst,
    EmailDomainOrg,
    SummaryParticipant,
    TranscriptMention,
    TrackMicHint,
}

/// Action band for a local recognition result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionBand {
    Authoritative,
    AutoLinked,
    Suggest,
    Picker,
    Suppressed,
}

/// One evidence signal extracted by a [`ParticipantSignalSource`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipantSignal {
    pub source_id: String,
    pub decision: DecisionKind,
    pub kind: SignalKind,
    pub target_speaker: Option<String>,
    pub target_second: Option<u64>,
    pub candidate_name: Option<String>,
    pub candidate_email: Option<String>,
    pub candidate_person_id: Option<String>,
    pub candidate_org: Option<String>,
    pub evidence: String,
}

/// Read-only context supplied to every [`ParticipantSignalSource`].
pub struct SignalContext<'a> {
    pub graph: &'a GraphSnapshot,
    pub affiliations: &'a Affiliations,
    pub org_domains: &'a BTreeMap<String, String>,
    pub orgs: &'a OrgsSnapshot,
}

/// Replaceable Zone-3 seam for read-only signal extraction.
pub trait ParticipantSignalSource: Send + Sync {
    fn source_id(&self) -> &'static str;
    fn extract(&self, meeting: &Meeting, ctx: &SignalContext<'_>) -> Vec<ParticipantSignal>;
}

/// Scored suggestion persisted in `local/recognition.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoredSuggestion {
    pub decision: DecisionKind,
    pub target_speaker: Option<String>,
    pub candidate_key: String,
    pub candidate_person_id: Option<String>,
    pub candidate_name: Option<String>,
    pub candidate_email: Option<String>,
    pub candidate_org: Option<String>,
    pub score: u8,
    pub band: ActionBand,
    pub sources: Vec<String>,
    pub evidence: Vec<String>,
}

/// Fuzzy duplicate-person merge candidate (`MergePeople` review card, never auto-merged).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeSuggestion {
    pub left_person_id: String,
    pub right_person_id: String,
    pub score: u8,
    pub band: ActionBand,
    pub reason: String,
}

/// Device-local rebuildable cache stored at `<state>/local/recognition.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecognitionCache {
    pub schema: u32,
    pub dismissals: Vec<apply::Dismissed>,
    pub revisions: BTreeMap<String, BTreeMap<String, String>>,
    pub content_hash: String,
    pub meetings: BTreeMap<String, Vec<ScoredSuggestion>>,
    pub merge_suggestions: Vec<MergeSuggestion>,
}

impl RecognitionCache {
    /// Loads `local/recognition.json`; missing file yields an empty cache.
    pub fn load(state: &Path) -> io::Result<Self> {
        match file_reads::read(&state.join(CACHE_REL), MAX_BYTES) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes `local/recognition.json` only when content changed; returns `Ok(false)` on no-op.
    pub fn save_if_changed(&mut self, state: &Path) -> io::Result<bool> {
        self.schema = SCHEMA;
        self.content_hash = self.compute_hash()?;
        if let Ok(prev) = Self::load(state)
            && prev.content_hash == self.content_hash
            && prev.schema == SCHEMA
        {
            return Ok(false);
        }
        store_io::write(&state.join(CACHE_REL), self)?;
        Ok(true)
    }

    fn compute_hash(&self) -> io::Result<String> {
        let bytes = serde_json::to_vec(&(
            &self.meetings,
            &self.merge_suggestions,
            &self.dismissals,
            &self.revisions,
        ))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

/// Runs explicit read-only signal extractors for a meeting without mutating any synced store.
pub fn collect_signals(
    meeting: &Meeting,
    ctx: &SignalContext<'_>,
    extractors: &[Box<dyn ParticipantSignalSource>],
) -> Vec<ParticipantSignal> {
    let mut signals = Vec::new();
    for src in extractors {
        signals.extend(src.extract(meeting, ctx));
    }
    signals
}

/// Refresh only the device-local suggestions, leaving ambiguous domains unresolved.
pub fn refresh_cache(
    state: &Path,
    meetings: &[Meeting],
    graph: &GraphSnapshot,
    orgs: &OrgsSnapshot,
    affiliations: &Affiliations,
) -> io::Result<bool> {
    let mut owners = BTreeMap::new();
    for (id, org) in &orgs.orgs {
        let (canonical, cycle) = orgs.resolve_org_id(id);
        if cycle || orgs.orgs.get(&canonical).is_none_or(|o| o.data.archived) {
            continue;
        }
        for domain in &org.data.domains {
            let owner = owners
                .entry(domain)
                .or_insert_with(|| Some(canonical.clone()));
            if owner.as_ref() != Some(&canonical) {
                *owner = None;
            }
        }
    }
    let org_domains = owners
        .into_iter()
        .filter_map(|(domain, id)| Some((domain.clone(), id?)))
        .collect();
    let ctx = SignalContext {
        graph,
        affiliations,
        org_domains: &org_domains,
        orgs,
    };
    let old = RecognitionCache::load(state).unwrap_or_default();
    let mut cache = analyze(meetings, &ctx);
    cache.restore_dismissals(old.dismissals, graph);
    cache.save_if_changed(state)
}

/// Runs the default read-only sources and non-additive scorer.
pub fn analyze(meetings: &[Meeting], ctx: &SignalContext<'_>) -> RecognitionCache {
    analyze_with(meetings, ctx, &sources::default_sources())
}

/// Runs explicit signal sources and scores every meeting.
pub fn analyze_with(
    meetings: &[Meeting],
    ctx: &SignalContext<'_>,
    extractors: &[Box<dyn ParticipantSignalSource>],
) -> RecognitionCache {
    let mut out = RecognitionCache {
        schema: SCHEMA,
        ..Default::default()
    };
    for m in meetings {
        let signals = collect_signals(m, ctx, extractors);
        let mut scored = scorer::score_meeting(m, &signals, ctx);
        apply::calibrate(&mut out, &m.id, &signals, &mut scored, ctx.graph);
        if !scored.is_empty() {
            out.meetings.insert(m.id.clone(), scored);
        }
    }
    out.merge_suggestions = scorer::fuzzy_merge_suggestions(ctx.graph);
    out.content_hash = out.compute_hash().unwrap_or_default();
    out
}
