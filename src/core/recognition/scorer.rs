//! Non-additive max-primary scorer and fuzzy duplicate-person detector (suggestion-only in 2b).
use super::{
    ActionBand, DecisionKind, MergeSuggestion, ParticipantSignal, ScoredSuggestion, SignalContext,
    SignalKind, denylists,
};
use crate::core::{
    Meeting,
    graph::{self, GraphSnapshot, ParticipantState},
    people,
};
use std::collections::{BTreeMap, BTreeSet};

/// Base ceiling per signal class from plan §3.2 (scores never stack additively across weak cues).
pub fn base_ceiling(kind: SignalKind) -> u8 {
    match kind {
        SignalKind::ExplicitSpeakerBinding => 100,
        SignalKind::TrustedSpeakerEmail => 95,
        SignalKind::UniqueManifestFullName => 85,
        SignalKind::RosterAlias => 80,
        SignalKind::TranscriptSelfIntroFull | SignalKind::EmailDomainOrg => 78,
        SignalKind::SummaryParticipant => 65,
        SignalKind::TranscriptSelfIntroFirst => 60,
        SignalKind::TranscriptMention => 50,
        SignalKind::TrackMicHint => 40,
    }
}

/// Email and name index keyed by canonical person ids, so merged sources resolve to their target.
struct CatalogIndex {
    by_email: BTreeMap<String, BTreeSet<String>>,
    by_name: BTreeMap<String, BTreeSet<String>>,
}
impl CatalogIndex {
    fn from_graph(graph: &GraphSnapshot) -> Self {
        let mut by_email: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let canon = |pid: &str| graph.resolve_person_id(pid).0;
        for (tail, reg) in &graph.person_emails {
            if reg.data.active
                && let Some((pid, _)) = tail.split_once(':')
            {
                let norm = denylists::email_match_key(&reg.data.address_norm);
                by_email.entry(norm).or_default().insert(canon(pid));
            }
        }
        for (pid, reg) in &graph.person_names {
            let k = people::key(&reg.data.display_name);
            if !k.is_empty() {
                by_name.entry(k).or_default().insert(canon(pid));
            }
        }
        for (tail, reg) in &graph.person_aliases {
            if reg.data.active
                && let Some((pid, _)) = tail.split_once(':')
            {
                let k = people::key(&reg.data.normalized);
                if !k.is_empty() {
                    by_name.entry(k).or_default().insert(canon(pid));
                }
            }
        }
        Self { by_email, by_name }
    }
    fn resolve(&self, sig: &ParticipantSignal, graph: &GraphSnapshot) -> (Option<String>, bool) {
        if let Some(pid) = &sig.candidate_person_id {
            return (Some(graph.resolve_person_id(pid).0), false);
        }
        if let Some(email) = &sig.candidate_email
            && let Some(pids) = self.by_email.get(&denylists::email_match_key(email))
        {
            return (
                (pids.len() == 1).then(|| pids.first().cloned()).flatten(),
                pids.len() > 1,
            );
        }
        if let Some(name) = &sig.candidate_name
            && let Some(pids) = self.by_name.get(&people::key(name))
        {
            return (
                (pids.len() == 1).then(|| pids.first().cloned()).flatten(),
                pids.len() > 1,
            );
        }
        (None, false)
    }
}

fn candidate_key(sig: &ParticipantSignal, pid: Option<&str>) -> Option<String> {
    if sig.decision == DecisionKind::Affiliation {
        return sig
            .candidate_org
            .as_ref()
            .map(|o| format!("org:{}", people::key(o)));
    }
    if let Some(id) = pid {
        return Some(format!("person:{id}"));
    }
    if let Some(email) = &sig.candidate_email {
        return Some(format!("email:{}", email.to_ascii_lowercase()));
    }
    sig.candidate_name
        .as_ref()
        .map(|n| format!("name:{}", people::key(n)))
}

fn slot_key(sig: &ParticipantSignal, pid: Option<&str>) -> Option<String> {
    if sig.decision != DecisionKind::Affiliation {
        return sig.target_speaker.clone();
    }
    if let Some(id) = pid {
        return Some(format!("person:{id}"));
    }
    if let Some(email) = &sig.candidate_email {
        return Some(format!("email:{}", email.to_ascii_lowercase()));
    }
    if let Some(name) = &sig.candidate_name {
        return Some(format!("name:{}", people::key(name)));
    }
    sig.target_speaker.clone()
}

struct Acc {
    decision: DecisionKind,
    slot: Option<String>,
    target_speaker: Option<String>,
    candidate_key: String,
    person_id: Option<String>,
    name: Option<String>,
    email: Option<String>,
    org: Option<String>,
    primary: u8,
    explicit: bool,
    sources: BTreeSet<String>,
    evidence: BTreeSet<String>,
}

/// Scores signals for one meeting using non-additive max-primary scoring (suggestion-only in 2b).
pub fn score_meeting(
    meeting: &Meeting,
    signals: &[ParticipantSignal],
    ctx: &SignalContext<'_>,
) -> Vec<ScoredSuggestion> {
    let index = CatalogIndex::from_graph(ctx.graph);
    let mid = graph::meeting_identity(meeting)
        .ok()
        .map(|id| id.to_string());
    let mut groups: BTreeMap<(DecisionKind, Option<String>, String), Acc> = BTreeMap::new();
    for sig in signals {
        let (pid, ambig) = index.resolve(sig, ctx.graph);
        let Some(ckey) = candidate_key(sig, pid.as_deref()) else {
            continue;
        };
        let mut base = base_ceiling(sig.kind);
        if ambig {
            base = base.min(55);
        }
        let slot = slot_key(sig, pid.as_deref());
        let gkey = (sig.decision, slot.clone(), ckey.clone());
        let acc = groups.entry(gkey).or_insert_with(|| Acc {
            decision: sig.decision,
            slot,
            target_speaker: sig.target_speaker.clone(),
            candidate_key: ckey,
            person_id: pid.clone(),
            name: sig.candidate_name.clone(),
            email: sig.candidate_email.clone(),
            org: sig.candidate_org.clone(),
            primary: 0,
            explicit: false,
            sources: BTreeSet::new(),
            evidence: BTreeSet::new(),
        });
        acc.primary = acc.primary.max(base);
        acc.explicit |= sig.kind == SignalKind::ExplicitSpeakerBinding;
        acc.person_id = acc.person_id.take().or(pid);
        acc.name = acc.name.take().or_else(|| sig.candidate_name.clone());
        acc.email = acc.email.take().or_else(|| sig.candidate_email.clone());
        acc.org = acc.org.take().or_else(|| sig.candidate_org.clone());
        acc.sources.insert(sig.source_id.clone());
        acc.evidence.insert(sig.evidence.clone());
    }
    let scored: Vec<(Acc, u8)> = groups
        .into_values()
        .map(|a| {
            let bonus = u8::from(a.sources.len() > 1 && a.primary > 40 && a.primary < 100) * 5;
            let cap = if a.primary >= 95 { a.primary } else { 91 };
            let score = a.primary.saturating_add(bonus).min(cap);
            (a, score)
        })
        .collect();
    let mut strong: BTreeMap<(DecisionKind, Option<String>), BTreeSet<String>> = BTreeMap::new();
    for (a, s) in &scored {
        if *s >= 75
            && matches!(
                a.decision,
                DecisionKind::SpeakerTurn | DecisionKind::Affiliation
            )
        {
            strong
                .entry((a.decision, a.slot.clone()))
                .or_default()
                .insert(a.candidate_key.clone());
        }
    }
    scored
        .into_iter()
        .map(|(a, mut score)| {
            if !a.explicit
                && strong
                    .get(&(a.decision, a.slot.clone()))
                    .is_some_and(|set| set.len() > 1)
            {
                score = score.saturating_sub(30);
            }
            let dismissed = mid
                .as_deref()
                .zip(a.person_id.as_deref())
                .is_some_and(|(m, p)| {
                    ctx.graph.merged_sources(p).iter().any(|source| {
                        ctx.graph
                            .links
                            .people
                            .get(&format!("{m}:{source}"))
                            .is_some_and(|r| r.data.state == ParticipantState::Dismissed)
                    })
                });
            let band = if a.explicit && a.person_id.is_some() {
                ActionBand::Authoritative
            } else if dismissed || score < 55 {
                ActionBand::Suppressed
            } else if score >= 75 {
                ActionBand::Suggest
            } else {
                ActionBand::Picker
            };
            ScoredSuggestion {
                decision: a.decision,
                target_speaker: a.target_speaker,
                candidate_key: a.candidate_key,
                candidate_person_id: a.person_id,
                candidate_name: a.name,
                candidate_email: a.email,
                candidate_org: a.org,
                score,
                band,
                sources: a.sources.into_iter().collect(),
                evidence: a.evidence.into_iter().collect(),
            }
        })
        .collect()
}

/// Emits fuzzy duplicate-person merge suggestions (`JW >= 0.92` or `DL <= 1`, len `>= 5`).
pub fn fuzzy_merge_suggestions(graph: &GraphSnapshot) -> Vec<MergeSuggestion> {
    let rows: Vec<(String, String)> = graph
        .person_names
        .iter()
        .filter(|(id, _)| graph.resolve_person_id(id).0 == **id)
        .map(|(id, r)| (id.clone(), people::key(&r.data.display_name)))
        .filter(|(_, n)| n.chars().count() >= 5)
        .collect();
    let mut out = Vec::new();
    for (i, (id_a, na)) in rows.iter().enumerate() {
        for (id_b, nb) in rows.iter().skip(i + 1) {
            let (jw, dl) = (jaro_winkler(na, nb), damerau_levenshtein(na, nb));
            if jw >= 0.92 || dl <= 1 {
                out.push(MergeSuggestion {
                    left_person_id: id_a.clone(),
                    right_person_id: id_b.clone(),
                    score: 76,
                    band: ActionBand::Suggest,
                    reason: format!("fuzzy_name(jw={jw:.2},dl={dl})"),
                });
            }
        }
    }
    out
}

/// Jaro-Winkler similarity in `[0.0, 1.0]`.
pub fn jaro_winkler(a: &str, b: &str) -> f64 {
    let (sa, sb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if sa.is_empty() || sb.is_empty() {
        return f64::from(u8::from(sa.is_empty() && sb.is_empty()));
    }
    let win = (sa.len().max(sb.len()) / 2).saturating_sub(1);
    let (mut ma, mut mb, mut matches) = (vec![false; sa.len()], vec![false; sb.len()], 0usize);
    for (i, &ca) in sa.iter().enumerate() {
        for j in i.saturating_sub(win)..(i + win + 1).min(sb.len()) {
            if !mb[j] && sb[j] == ca {
                (ma[i], mb[j], matches) = (true, true, matches + 1);
                break;
            }
        }
    }
    if matches == 0 {
        return 0.0;
    }
    let (mut t, mut k) = (0usize, 0usize);
    for (_, &ca) in sa.iter().enumerate().filter(|(i, _)| ma[*i]) {
        while !mb[k] {
            k += 1;
        }
        t += usize::from(ca != sb[k]);
        k += 1;
    }
    let m = matches as f64;
    let jaro = (m / sa.len() as f64 + m / sb.len() as f64 + (m - t as f64 / 2.0) / m) / 3.0;
    let pfx = sa
        .iter()
        .zip(&sb)
        .take(4)
        .take_while(|(x, y)| x == y)
        .count() as f64;
    jaro + pfx * 0.1 * (1.0 - jaro)
}

/// Optimal string alignment Damerau-Levenshtein edit distance.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let query: Vec<_> = a.chars().collect();
    EditBuffer::default().distance(&query, b, a.len().max(b.len()))
}

/// Three reusable rows for optimal string alignment. Outside the diagonal
/// band the distance already exceeds the caller's budget.
#[derive(Default)]
pub(crate) struct EditBuffer {
    rows: [Vec<usize>; 3],
}

impl EditBuffer {
    pub(crate) fn distance(&mut self, query: &[char], word: &str, limit: usize) -> usize {
        let n = query.len();
        let [older, previous, current] = &mut self.rows;
        previous.clear();
        previous.extend(0..=n);
        older.resize(n + 1, 0);
        current.resize(n + 1, 0);
        let mut last = None;
        let mut len = 0;
        for (index, ch) in word.chars().enumerate() {
            let i = index + 1;
            if i > n.saturating_add(limit) {
                return limit.saturating_add(1);
            }
            len = i;
            let start = i.saturating_sub(limit).max(1);
            let end = n.min(i.saturating_add(limit));
            current[0] = i;
            if start > 1 {
                current[start - 1] = limit.saturating_add(1);
            }
            if end < n {
                current[end + 1] = limit.saturating_add(1);
            }
            for j in start..=end {
                let mut best = (previous[j] + 1)
                    .min(current[j - 1] + 1)
                    .min(previous[j - 1] + usize::from(query[j - 1] != ch));
                if j > 1 && last == Some(query[j - 1]) && ch == query[j - 2] {
                    best = best.min(older[j - 2] + 1);
                }
                current[j] = best;
            }
            last = Some(ch);
            std::mem::swap(older, previous);
            std::mem::swap(previous, current);
        }
        if n.saturating_sub(len) > limit {
            return limit.saturating_add(1);
        }
        previous[n]
    }
}

#[test]
fn edit_buffer_stays_in_bounds_and_rejects_out_of_band_lengths() {
    let mut buffer = EditBuffer::default();
    let short: Vec<char> = "ab".chars().collect();
    assert!(buffer.distance(&short, "abcdef", 1) > 1);
    assert!(buffer.distance(&[], "ab", 0) > 0);
    let long: Vec<char> = "abcde".chars().collect();
    assert_eq!(buffer.distance(&long, "abcde", 1), 0);
    assert!(buffer.distance(&long, "ab", 1) > 1);
    assert!(buffer.distance(&long, "", 1) > 1);
    assert_eq!(damerau_levenshtein("", "abc"), 3);
    assert_eq!(damerau_levenshtein("abc", ""), 3);
    assert_eq!(damerau_levenshtein("abcd", "acbd"), 1);
}
