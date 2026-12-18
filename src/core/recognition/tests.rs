use super::{
    ActionBand, CACHE_REL, DecisionKind, MergeSuggestion, ParticipantSignal,
    ParticipantSignalSource, RecognitionCache, ScoredSuggestion, SignalContext, SignalKind,
    analyze_with, collect_signals, denylists,
    scorer::{damerau_levenshtein, fuzzy_merge_suggestions, jaro_winkler, score_meeting},
};
use crate::core::{
    Meeting,
    graph::{
        GraphSnapshot, MeetingPersonLink, ParticipantState, PersonAlias, PersonEmail, PersonMerge,
        PersonName,
    },
    people::Affiliations,
};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use std::{collections::BTreeMap, fs};

fn make_meeting(root: &std::path::Path, id: &str) -> Meeting {
    let folder = root.join("meetings").join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
    fs::write(
        folder.join("english-transcript.md"),
        "[00:00:01.000] s1: Hi\n",
    )
    .unwrap();
    fs::write(folder.join("english-summary.json"), "{}").unwrap();
    let mut m = Meeting::load(&folder).unwrap();
    m.source_device_id = Some("dev-local".into());
    m
}

fn reg<T>(data: T) -> Register<T> {
    Register::new(PERSONAL_WORKSPACE_ID, data)
}

fn sig(
    source_id: &str,
    decision: DecisionKind,
    kind: SignalKind,
    target_speaker: Option<&str>,
    candidate_name: Option<&str>,
    candidate_email: Option<&str>,
) -> ParticipantSignal {
    ParticipantSignal {
        source_id: source_id.into(),
        decision,
        kind,
        target_speaker: target_speaker.map(str::to_owned),
        target_second: None,
        candidate_name: candidate_name.map(str::to_owned),
        candidate_email: candidate_email.map(str::to_owned),
        candidate_person_id: None,
        candidate_org: None,
        evidence: source_id.into(),
    }
}

struct StubSource;
impl ParticipantSignalSource for StubSource {
    fn source_id(&self) -> &'static str {
        "stub"
    }
    fn extract(&self, _meeting: &Meeting, _ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        vec![sig(
            self.source_id(),
            DecisionKind::Attendance,
            SignalKind::UniqueManifestFullName,
            None,
            Some("Priya Nair"),
            None,
        )]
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
fn non_additive_max_primary_ambiguity_conflict_and_suggestion_only_mode() {
    let root = tempfile::tempdir().unwrap();
    let m = make_meeting(root.path(), "200-1");
    let mut graph = GraphSnapshot::default();
    for id in ["p1", "p2"] {
        graph.person_names.insert(
            id.into(),
            reg(PersonName {
                display_name: "Sam Patel".into(),
                locked: false,
                updated_at: String::new(),
            }),
        );
    }
    graph.person_aliases.insert(
        "p1:a1".into(),
        reg(PersonAlias {
            value: "Sam".into(),
            normalized: "sam".into(),
            source: "user".into(),
            active: true,
            locked: false,
            updated_at: String::new(),
        }),
    );
    graph.person_emails.insert(
        "p3:e1".into(),
        reg(PersonEmail {
            address_norm: "priya@northwind.io".into(),
            source: "calendar".into(),
            primary: true,
            active: true,
            locked: false,
            updated_at: String::new(),
        }),
    );
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
    };

    let trusted = score_meeting(
        &m,
        &[sig(
            "hex_manifest",
            DecisionKind::SpeakerTurn,
            SignalKind::TrustedSpeakerEmail,
            Some("s2"),
            Some("Priya Nair"),
            Some("priya@northwind.io"),
        )],
        &ctx,
    );
    assert_eq!(trusted[0].score, 95);
    assert_eq!(trusted[0].band, ActionBand::Suggest);
    assert_eq!(trusted[0].candidate_person_id.as_deref(), Some("p3"));

    let stacked: Vec<_> = ["a", "b", "c", "d", "e"]
        .into_iter()
        .map(|s| {
            sig(
                s,
                DecisionKind::SpeakerTurn,
                SignalKind::TranscriptSelfIntroFirst,
                Some("s2"),
                Some("Maya"),
                None,
            )
        })
        .collect();
    let res = score_meeting(&m, &stacked, &ctx);
    assert_eq!(res[0].score, 65);
    assert_eq!(res[0].band, ActionBand::Picker);

    let ambig = score_meeting(
        &m,
        &[sig(
            "hex_manifest",
            DecisionKind::Attendance,
            SignalKind::UniqueManifestFullName,
            None,
            Some("Sam Patel"),
            None,
        )],
        &ctx,
    );
    assert_eq!(ambig[0].score, 55);
    assert_eq!(ambig[0].band, ActionBand::Picker);
    let name_sig = |src: &str, kind| {
        sig(
            src,
            DecisionKind::SpeakerTurn,
            kind,
            Some("s1"),
            Some("Sam Patel"),
            None,
        )
    };
    let ambig_intro = score_meeting(
        &m,
        &[
            name_sig("transcript", SignalKind::TranscriptSelfIntroFull),
            name_sig("hex_manifest", SignalKind::UniqueManifestFullName),
        ],
        &ctx,
    );
    assert_eq!(ambig_intro.len(), 1);
    assert_eq!(
        ambig_intro[0].score, 60,
        "ambiguous name evidence stays in the picker"
    );
    assert_eq!(ambig_intro[0].band, ActionBand::Picker);

    let conflict = score_meeting(
        &m,
        &[
            sig(
                "hex_manifest",
                DecisionKind::SpeakerTurn,
                SignalKind::UniqueManifestFullName,
                Some("s2"),
                Some("Priya Nair"),
                None,
            ),
            sig(
                "transcript_cue",
                DecisionKind::SpeakerTurn,
                SignalKind::TranscriptSelfIntroFull,
                Some("s2"),
                Some("Rohan Verma"),
                None,
            ),
        ],
        &ctx,
    );
    assert!(
        conflict
            .iter()
            .all(|s| s.score <= 55 && s.band != ActionBand::Suggest)
    );

    let mic = score_meeting(
        &m,
        &[sig(
            "track_hint",
            DecisionKind::SpeakerTurn,
            SignalKind::TrackMicHint,
            Some("You"),
            Some("Harsha Owner"),
            None,
        )],
        &ctx,
    );
    assert_eq!(mic[0].score, 40);
    assert_eq!(mic[0].band, ActionBand::Suppressed);

    let mut aff_a = sig(
        "calendar",
        DecisionKind::Affiliation,
        SignalKind::EmailDomainOrg,
        None,
        None,
        Some("alex@clientcorp.io"),
    );
    aff_a.candidate_org = Some("org-client".into());
    let mut aff_b = sig(
        "calendar",
        DecisionKind::Affiliation,
        SignalKind::EmailDomainOrg,
        None,
        None,
        Some("priya@northwind.io"),
    );
    aff_b.candidate_org = Some("org-northwind".into());
    let multi_org = score_meeting(&m, &[aff_a.clone(), aff_b], &ctx);
    assert!(
        multi_org
            .iter()
            .all(|s| s.score == 78 && s.band == ActionBand::Suggest)
    );

    let mut aff_conflict = aff_a.clone();
    aff_conflict.candidate_org = Some("org-other".into());
    let org_conflict = score_meeting(&m, &[aff_a, aff_conflict], &ctx);
    assert!(
        org_conflict
            .iter()
            .all(|s| s.score == 48 && s.band == ActionBand::Suppressed)
    );
}

#[test]
fn fuzzy_merge_dismissal_and_local_cache_noop_write_skip() {
    let root = tempfile::tempdir().unwrap();
    let m = make_meeting(root.path(), "200-2");
    let mut graph = GraphSnapshot::default();
    for (id, name) in [
        ("p1", "Priya Nair"),
        ("p2", "Priya Niar"),
        ("p3", "Sam"),
        ("p4", "San"),
    ] {
        graph.person_names.insert(
            id.into(),
            reg(PersonName {
                display_name: name.into(),
                locked: false,
                updated_at: String::new(),
            }),
        );
    }
    let merges = fuzzy_merge_suggestions(&graph);
    assert_eq!(merges.len(), 1);
    assert_eq!(merges[0].score, 76);
    assert_eq!(merges[0].band, ActionBand::Suggest);
    assert!(jaro_winkler("priya nair", "priya niar") >= 0.92);
    assert_eq!(damerau_levenshtein("priya nair", "priya niar"), 1);

    let mid = crate::core::graph::meeting_identity(&m).unwrap();
    graph.links.people.insert(
        format!("{mid}:p1"),
        reg(MeetingPersonLink {
            state: ParticipantState::Dismissed,
            locked: true,
            updated_at: String::new(),
        }),
    );
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
    };
    let sources: Vec<Box<dyn ParticipantSignalSource>> = vec![Box::new(StubSource)];
    assert_eq!(collect_signals(&m, &ctx, &sources).len(), 1);
    let mut cache = analyze_with(&[m], &ctx, &sources);
    let items = cache.meetings.get("200-2").unwrap();
    assert_eq!(items[0].band, ActionBand::Suppressed);

    cache.meetings.insert(
        "synthetic".into(),
        vec![ScoredSuggestion {
            decision: DecisionKind::Attendance,
            target_speaker: None,
            candidate_key: "name:test".into(),
            candidate_person_id: None,
            candidate_name: Some("Test".into()),
            candidate_email: None,
            candidate_org: None,
            score: 80,
            band: ActionBand::Suggest,
            sources: vec!["stub".into()],
            evidence: vec!["stub".into()],
        }],
    );
    cache.merge_suggestions.push(MergeSuggestion {
        left_person_id: "a".into(),
        right_person_id: "b".into(),
        score: 76,
        band: ActionBand::Suggest,
        reason: "test".into(),
    });
    let state = root.path().join("state");
    assert!(cache.save_if_changed(&state).unwrap());
    assert!(state.join(CACHE_REL).is_file());
    assert!(!cache.save_if_changed(&state).unwrap());
    assert_eq!(RecognitionCache::load(&state).unwrap(), cache);
}

#[test]
fn merged_sources_resolve_to_canonical_person_and_leave_fuzzy_candidates() {
    let root = tempfile::tempdir().unwrap();
    let m = make_meeting(root.path(), "200-3");
    let mut graph = GraphSnapshot::default();
    for (id, name) in [
        ("p1", "Priya Nair"),
        ("p2", "Priya Niar"),
        ("p3", "Sam Patel"),
    ] {
        graph.person_names.insert(
            id.into(),
            reg(PersonName {
                display_name: name.into(),
                locked: false,
                updated_at: String::new(),
            }),
        );
    }
    graph.person_aliases.insert(
        "p2:a1".into(),
        reg(PersonAlias {
            value: "Sam Patel".into(),
            normalized: "sam patel".into(),
            source: "user".into(),
            active: true,
            locked: false,
            updated_at: String::new(),
        }),
    );
    for (from, into) in [("p2", "p1"), ("p3", "p1")] {
        graph.merges.insert(
            from.into(),
            reg(PersonMerge {
                into_person_id: into.into(),
                op_id: format!("op-{from}"),
                active: true,
                updated_at: String::new(),
            }),
        );
    }
    assert!(fuzzy_merge_suggestions(&graph).is_empty());

    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
    };
    let by_name = sig(
        "manifest",
        DecisionKind::SpeakerTurn,
        SignalKind::UniqueManifestFullName,
        Some("s1"),
        Some("Sam Patel"),
        None,
    );
    let mut explicit = sig(
        "binding",
        DecisionKind::SpeakerTurn,
        SignalKind::ExplicitSpeakerBinding,
        Some("s2"),
        None,
        None,
    );
    explicit.candidate_person_id = Some("p2".into());
    let out = score_meeting(&m, &[by_name, explicit], &ctx);
    assert_eq!(out.len(), 2);
    for s in &out {
        assert_eq!(s.candidate_person_id.as_deref(), Some("p1"));
    }
    let named = out
        .iter()
        .find(|s| s.target_speaker.as_deref() == Some("s1"))
        .unwrap();
    assert_eq!(
        named.score, 85,
        "same canonical person on both registers is not ambiguous"
    );
}
