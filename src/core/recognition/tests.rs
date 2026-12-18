use super::{
    ActionBand, CACHE_REL, DecisionKind, MergeSuggestion, ParticipantSignal,
    ParticipantSignalSource, RecognitionCache, ScoredSuggestion, SignalContext, SignalKind,
    collect_signals, denylists,
};
use crate::core::{Meeting, graph::GraphSnapshot, people::Affiliations};
use std::{collections::BTreeMap, fs};

struct StubSource;
impl ParticipantSignalSource for StubSource {
    fn source_id(&self) -> &'static str {
        "stub"
    }
    fn extract(&self, _meeting: &Meeting, _ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        vec![ParticipantSignal {
            source_id: self.source_id().into(),
            decision: DecisionKind::Attendance,
            kind: SignalKind::UniqueManifestFullName,
            target_speaker: None,
            target_second: None,
            candidate_name: Some("Priya Nair".into()),
            candidate_email: None,
            candidate_person_id: None,
            candidate_org: None,
            evidence: "stub".into(),
        }]
    }
}

#[test]
fn denylists_reject_shared_mailboxes_and_80_plus_freemail_domains() {
    assert!(denylists::FREEMAIL_DOMAINS.split_ascii_whitespace().count() >= 80);
    for shared in [
        "info@northwind.io",
        "ops@northwind.io",
        "team@northwind.io",
        "support@northwind.io",
        "sales@northwind.io",
        "admin@northwind.io",
        "operations-west@northwind.io",
        "billing-team@northwind.io",
        "info+tag@northwind.io",
        "not-an-email",
    ] {
        assert!(denylists::is_shared_or_role_mailbox(shared), "{shared}");
    }
    assert!(!denylists::is_shared_or_role_mailbox(
        "priya.nair@northwind.io"
    ));
    for free in [
        "gmail.com",
        "outlook.com",
        "proton.me",
        "yahoo.co.in",
        "rediffmail.com",
        "icloud.com",
    ] {
        assert!(denylists::is_freemail_domain(free), "{free}");
        assert_eq!(denylists::org_domain(&format!("user@{free}")), None);
    }
    assert_eq!(
        denylists::org_domain("<Priya.Nair@Northwind.IO>").as_deref(),
        Some("northwind.io")
    );
}

#[test]
fn signal_source_seam_and_local_cache_noop_write_skip() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("meetings/200-1");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
    fs::write(
        folder.join("english-transcript.md"),
        "[00:00:01.000] s1: Hi\n",
    )
    .unwrap();
    fs::write(folder.join("english-summary.json"), "{}").unwrap();
    let m = Meeting::load(&folder).unwrap();
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
    };
    let sources: Vec<Box<dyn ParticipantSignalSource>> = vec![Box::new(StubSource)];
    let collected = collect_signals(&m, &ctx, &sources);
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].decision, DecisionKind::Attendance);

    let mut cache = RecognitionCache::default();
    cache.meetings.insert(
        "200-1".into(),
        vec![ScoredSuggestion {
            decision: DecisionKind::Attendance,
            target_speaker: None,
            candidate_key: "name:priya nair".into(),
            candidate_person_id: None,
            candidate_name: Some("Priya Nair".into()),
            candidate_email: None,
            candidate_org: None,
            score: 85,
            band: ActionBand::Suggest,
            sources: vec!["stub".into()],
            evidence: vec!["stub".into()],
        }],
    );
    cache.merge_suggestions.push(MergeSuggestion {
        left_person_id: "p1".into(),
        right_person_id: "p2".into(),
        score: 76,
        band: ActionBand::Suggest,
        reason: "fuzzy_name".into(),
    });
    let state = root.path().join("state");
    assert!(cache.save_if_changed(&state).unwrap());
    assert!(state.join(CACHE_REL).is_file());
    assert!(!cache.save_if_changed(&state).unwrap());
    assert_eq!(RecognitionCache::load(&state).unwrap(), cache);
}
