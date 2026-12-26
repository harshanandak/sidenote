use super::{
    ActionBand, CACHE_REL, DecisionKind, MergeSuggestion, ParticipantSignal,
    ParticipantSignalSource, RecognitionCache, ScoredSuggestion, SignalContext, SignalKind,
    analyze, analyze_with, collect_signals, denylists,
    scorer::{damerau_levenshtein, fuzzy_merge_suggestions, jaro_winkler, score_meeting},
    sources::{
        CalendarAndImportSource, HexManifestSignalSource, MarkdownRosterSource,
        SummaryAndTaskSource, TrackHintSource, TranscriptCueScanner,
    },
};
use crate::core::{
    Meeting,
    graph::{
        GraphSnapshot, MeetingPersonLink, ParticipantState, PersonAlias, PersonEmail, PersonMerge,
        PersonName,
    },
    orgs::{Organization, OrgsSnapshot},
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
    assert_eq!(
        denylists::canonical_email("Ana@société.fr").as_deref(),
        Some("ana@xn--socit-esab.fr")
    );
    for raw in ["Ana@société.fr", "ANA@SOCIÉTÉ.FR", "ana@xn--socit-esab.fr"] {
        assert_eq!(
            denylists::org_domain(raw).as_deref(),
            Some("xn--socit-esab.fr"),
            "{raw}"
        );
    }
    assert_eq!(
        denylists::canonical_email("Ana@foo_bar.example").as_deref(),
        Some("ana@foo_bar.example")
    );
    assert_eq!(denylists::email_match_key("NOT-AN-EMAIL"), "not-an-email");
}

#[test]
fn unicode_stored_email_resolves_a_punycode_email_only_signal() {
    let root = tempfile::tempdir().unwrap();
    let m = make_meeting(root.path(), "200-1");
    let mut graph = GraphSnapshot::default();
    graph.person_emails.insert(
        "p-idn:e1".into(),
        reg(PersonEmail {
            address_norm: "ana@société.fr".into(),
            source: "calendar".into(),
            primary: true,
            active: true,
            locked: false,
            updated_at: String::new(),
        }),
    );
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };

    let rows = score_meeting(
        &m,
        &[sig(
            "hex_manifest",
            DecisionKind::SpeakerTurn,
            SignalKind::TrustedSpeakerEmail,
            Some("s1"),
            None,
            Some("ana@xn--socit-esab.fr"),
        )],
        &ctx,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].candidate_person_id.as_deref(), Some("p-idn"));
    assert_eq!(rows[0].score, 95);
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
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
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
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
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

fn make_full_meeting(
    root: &std::path::Path,
    id: &str,
    manifest: &str,
    transcript: &str,
    summary: &str,
) -> Meeting {
    let folder = root.join("meetings").join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("manifest.json"), manifest).unwrap();
    fs::write(folder.join("english-transcript.md"), transcript).unwrap();
    fs::write(folder.join("english-summary.json"), summary).unwrap();
    let mut m = Meeting::load(&folder).unwrap();
    m.source_device_id = Some("dev-local".into());
    m
}

#[test]
fn number_labels_are_never_candidates() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "310-1",
        r#"{"status":"complete","attendees":["Speaker 3","Asha Rao"],"speakers":[
            {"id":"s1","name":"Speaker 1","from":"call_app"},
            {"id":"s2","name":"Mira Fennick","from":"user"}]}"#,
        "[00:00:01.000] s1 (English): Hi, I'm Speaker 1.\n\
         [00:00:02.000] s1 (English): Ask Speaker_1 about it.\n\
         [00:00:03.000] s1 (English): Hello, I'm Asha Rao.\n",
        r#"{"people":["Speaker 1","Speaker_1","speaker 12","Mira Fennick"],
            "todo":[{"owner":"Speaker_1"},{"owner":"Mira Fennick"}],
            "to_settle":[{"question":"When?","waits_on":"speaker 12"}]}"#,
    );
    let graph = GraphSnapshot::default();
    let roster = "| Person | Role |\n|---|---|\n| Mira Fennick | Engineer |\n| Speaker_1 | Guest |";
    let aff = Affiliations::with_roster(&Default::default(), roster);
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let names = |source: &dyn ParticipantSignalSource| -> std::collections::BTreeSet<String> {
        let signals = source.extract(&m, &ctx);
        signals
            .into_iter()
            .filter_map(|s| s.candidate_name)
            .collect()
    };
    let only = |name: &str| std::collections::BTreeSet::from([name.to_owned()]);
    assert_eq!(names(&HexManifestSignalSource), only("Mira Fennick"));
    assert_eq!(names(&CalendarAndImportSource), only("Asha Rao"));
    assert_eq!(names(&TranscriptCueScanner), only("Asha Rao"));
    assert_eq!(names(&SummaryAndTaskSource), only("Mira Fennick"));
    assert_eq!(names(&MarkdownRosterSource), only("Mira Fennick"));
}

#[test]
fn golden_quoted_negated_handoff_and_third_person_mentions() {
    let root = tempfile::tempdir().unwrap();
    let transcript = "\
[00:00:01.000] s1 (English): He said \"Hi, I'm Priya Nair\" during the demo.\n\
[00:00:03.000] s1 (English): For example, I'm Priya Nair from finance.\n\
[00:00:05.000] s1 (English): I'm not Priya Nair, please update the sheet.\n\
[00:00:07.000] s1 (English): Send it to priya@northwind.io and ask Rohan Verma.\n\
[00:00:09.000] s1 (English): Thanks, Maya.\n\
[00:00:10.000] s1 (English): The sample greeting is ‘My name is Priya Nair, it’s nice to meet you.’\n\
[00:00:11.000] s1 (English): If I am Priya Nair, what permissions would I have?\n\
[00:00:12.000] s1 (English): Imagine I'm Priya Nair for a moment.\n\
[00:00:13.000] s1 (Spanish): Si soy Priya Nair, ¿qué permisos tendría?\n\
[00:00:14.000] s1 (French): Si je suis Priya Nair, quelles autorisations aurais-je?\n\
[00:00:15.000] s1 (German): Angenommen, ich bin Priya Nair, welche Berechtigungen hätte ich?\n\
[00:00:16.000] s1 (Hindi): अगर मैं प्रिया नायर हूँ, तो मुझे क्या अनुमतियाँ मिलेंगी?\n\
[00:00:17.000] s2 (English): Sure, let us review the timeline.\n";
    let m = make_full_meeting(
        root.path(),
        "300-1",
        r#"{"status":"complete"}"#,
        transcript,
        "{}",
    );
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let signals = TranscriptCueScanner.extract(&m, &ctx);
    assert!(
        signals
            .iter()
            .all(|s| s.decision != DecisionKind::SpeakerTurn
                && s.decision != DecisionKind::Attendance),
        "unexpected speaker/attendance signals: {signals:?}"
    );
    assert!(signals.iter().any(|s| {
        s.decision == DecisionKind::Mention
            && s.candidate_email.as_deref() == Some("priya@northwind.io")
    }));
    assert!(signals.iter().any(|s| {
        s.decision == DecisionKind::Mention && s.candidate_name.as_deref() == Some("Rohan Verma")
    }));
}

#[test]
fn conditional_after_self_intro_does_not_suppress_it() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "300-1b",
        r#"{"status":"complete"}"#,
        "[00:00:01.000] s1 (English): Hi, I'm Priya Nair; let me know if I am too quiet.\n",
        "{}",
    );
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let signals = TranscriptCueScanner.extract(&m, &ctx);
    assert!(signals.iter().any(|s| {
        s.decision == DecisionKind::SpeakerTurn
            && s.kind == SignalKind::TranscriptSelfIntroFull
            && s.candidate_name.as_deref() == Some("Priya Nair")
    }));
}

#[test]
fn conditional_marker_inside_aussi_mappelle_does_not_suppress_intro() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "300-1c",
        r#"{"status":"complete"}"#,
        "[00:00:01.000] s1 (French): Moi aussi je m'appelle Jean Dupont.\n",
        "{}",
    );
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let signals = TranscriptCueScanner.extract(&m, &ctx);
    assert!(signals.iter().any(|s| {
        s.decision == DecisionKind::SpeakerTurn
            && s.kind == SignalKind::TranscriptSelfIntroFull
            && s.candidate_name.as_deref() == Some("Jean Dupont")
    }));
}

#[test]
fn conditional_marker_inside_aussi_je_suis_does_not_suppress_intro() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "300-1d",
        r#"{"status":"complete"}"#,
        "[00:00:01.000] s1 (French): Moi aussi je suis Jean Dupont.\n",
        "{}",
    );
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let signals = TranscriptCueScanner.extract(&m, &ctx);
    assert!(signals.iter().any(|s| {
        s.decision == DecisionKind::SpeakerTurn
            && s.kind == SignalKind::TranscriptSelfIntroFull
            && s.candidate_name.as_deref() == Some("Jean Dupont")
    }));
}

#[test]
fn conditional_mappelle_intro_stays_excluded() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "300-1e",
        r#"{"status":"complete"}"#,
        "[00:00:01.000] s1 (French): Si je m'appelle Jean Dupont, quelles autorisations aurais-je?\n",
        "{}",
    );
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let signals = TranscriptCueScanner.extract(&m, &ctx);
    assert!(
        signals
            .iter()
            .all(|s| s.decision != DecisionKind::SpeakerTurn),
        "unexpected self-intro signals: {signals:?}"
    );
}

#[test]
fn golden_multilingual_self_intros_and_in_room_mic_guest() {
    let root = tempfile::tempdir().unwrap();
    let transcript = "\
[00:00:01.000] s1 (English): Hi, I'm Priya Nair joining from design.\n\
[00:00:03.000] s2 (Spanish): Hola, soy Carlos Mendez.\n\
[00:00:05.000] s3 (French): Bonjour, je suis Claire Moreau.\n\
[00:00:07.000] s4 (German): Hallo, ich bin Lukas.\n\
[00:00:09.000] s5 (Hindi): मैं अनुराग शर्मा हूँ।\n\
[00:00:11.000] You (English): Hi, I'm Rohan Verma speaking on the room mic.\n";
    let m = make_full_meeting(
        root.path(),
        "300-2",
        r#"{"status":"complete"}"#,
        transcript,
        "{}",
    );
    let graph = GraphSnapshot::default();
    let mut aff = Affiliations::default();
    aff.your_name = "Harsha Owner".into();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let scored = score_meeting(&m, &TranscriptCueScanner.extract(&m, &ctx), &ctx);
    let find = |sp: &str| {
        scored
            .iter()
            .find(|s| {
                s.decision == DecisionKind::SpeakerTurn && s.target_speaker.as_deref() == Some(sp)
            })
            .unwrap()
    };
    assert_eq!(find("s1").candidate_name.as_deref(), Some("Priya Nair"));
    assert_eq!(find("s1").score, 78);
    assert_eq!(find("s1").band, ActionBand::Suggest);
    assert_eq!(find("s2").candidate_name.as_deref(), Some("Carlos Mendez"));
    assert_eq!(find("s3").candidate_name.as_deref(), Some("Claire Moreau"));
    assert_eq!(find("s4").candidate_name.as_deref(), Some("Lukas"));
    assert_eq!(find("s4").score, 60);
    assert_eq!(find("s4").band, ActionBand::Picker);
    assert_eq!(find("s5").candidate_name.as_deref(), Some("अनुराग शर्मा"));
    assert_eq!(find("s5").score, 78);

    let mic_hint = score_meeting(&m, &TrackHintSource.extract(&m, &ctx), &ctx);
    assert_eq!(mic_hint.len(), 1);
    assert_eq!(mic_hint[0].score, 40);
    assert_eq!(mic_hint[0].band, ActionBand::Suppressed);
    assert_eq!(find("You").candidate_name.as_deref(), Some("Rohan Verma"));
}

#[test]
fn golden_shared_mailboxes_contractors_roster_and_end_to_end_suggestion_only() {
    let root = tempfile::tempdir().unwrap();
    let manifest = r#"{
        "status":"complete",
        "speakers":[
            {"id":"s1","name":"Shared Desk","email":"operations-west@northwind.io","from":"calendar"},
            {"id":"s2","name":"Priya Nair","email":"priya@northwind.io","from":"calendar"},
            {"id":"s3","name":"Personal Gmail","email":"maya.k@gmail.com","from":"calendar"}
        ],
        "attendees":[
            {"name":"Contractor Guest","email":"alex.contractor@clientcorp.io"}
        ]
    }"#;
    let summary = r#"{"people":["Avery Reed"],"todo":[{"title":"Send deck","owner":"Maya Lin"}],"to_settle":[{"question":"Signoff","waits_on":"Rohan Verma"}]}"#;
    let m = make_full_meeting(
        root.path(),
        "300-3",
        manifest,
        "[00:00:01.000] s2: Hello\n",
        summary,
    );
    let graph = GraphSnapshot::default();
    let mut cfg = crate::core::Config::default();
    cfg.knowledge_base.company_name = "Northwind".into();
    let aff = Affiliations::with_roster(
        &cfg,
        "| Person | Role |\n|---|---|\n| Avery Reed | Engineer |\n",
    );
    let mut domains = BTreeMap::new();
    domains.insert("northwind.io".into(), "org-northwind".into());
    domains.insert("clientcorp.io".into(), "org-client".into());
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };

    let manifest_sigs = HexManifestSignalSource.extract(&m, &ctx);
    assert!(
        !manifest_sigs
            .iter()
            .any(|s| s.candidate_email.as_deref() == Some("operations-west@northwind.io"))
    );
    let cal_sigs = CalendarAndImportSource.extract(&m, &ctx);
    assert!(
        cal_sigs
            .iter()
            .any(|s| s.decision == DecisionKind::Affiliation
                && s.candidate_org.as_deref() == Some("org-client"))
    );
    let sum_sigs = SummaryAndTaskSource.extract(&m, &ctx);
    assert!(
        sum_sigs
            .iter()
            .any(|s| s.decision == DecisionKind::Attendance
                && s.candidate_name.as_deref() == Some("Avery Reed"))
    );
    assert!(sum_sigs.iter().any(|s| s.decision == DecisionKind::Mention
        && s.candidate_name.as_deref() == Some("Rohan Verma")));
    let roster_sigs = MarkdownRosterSource.extract(&m, &ctx);
    assert!(
        roster_sigs
            .iter()
            .any(|s| s.decision == DecisionKind::Affiliation
                && s.candidate_org.as_deref() == Some("Northwind"))
    );

    let cache = analyze(&[m], &ctx);
    let scored = cache.meetings.get("300-3").unwrap();
    let priya = scored
        .iter()
        .find(|s| {
            s.decision == DecisionKind::SpeakerTurn && s.target_speaker.as_deref() == Some("s2")
        })
        .unwrap();
    assert_eq!(priya.score, 95);
    assert_eq!(priya.band, ActionBand::Suggest);
    let contractor = scored
        .iter()
        .find(|s| {
            s.decision == DecisionKind::Affiliation
                && s.candidate_org.as_deref() == Some("org-client")
        })
        .unwrap();
    assert_eq!(contractor.score, 78);
    assert_eq!(contractor.band, ActionBand::Suggest);
    assert!(!scored.iter().any(|s| {
        s.decision == DecisionKind::Affiliation
            && s.candidate_email.as_deref() == Some("maya.k@gmail.com")
    }));
}

#[test]
fn roster_company_corroborates_domain_org_for_same_person() {
    let root = tempfile::tempdir().unwrap();
    let manifest = r#"{
        "status":"complete",
        "attendees":[{"name":"Priya Nair","email":"priya@northwind.io"}]
    }"#;
    let summary = r#"{"people":["Priya Nair"]}"#;
    let m = make_full_meeting(
        root.path(),
        "300-4",
        manifest,
        "[00:00:01.000] s1: Hello\n",
        summary,
    );
    let mut graph = GraphSnapshot::default();
    graph.person_names.insert(
        "p1".into(),
        reg(PersonName {
            display_name: "Priya Nair".into(),
            locked: false,
            updated_at: String::new(),
        }),
    );
    graph.person_emails.insert(
        "p1:e1".into(),
        reg(PersonEmail {
            address_norm: "priya@northwind.io".into(),
            source: "calendar".into(),
            primary: true,
            active: true,
            locked: false,
            updated_at: String::new(),
        }),
    );
    let mut cfg = crate::core::Config::default();
    cfg.knowledge_base.company_name = "Northwind".into();
    let aff = Affiliations::with_roster(
        &cfg,
        "| Person | Role |\n|---|---|\n| Priya Nair | Engineer |\n",
    );
    let domains = BTreeMap::from([("northwind.io".to_owned(), "org-northwind".to_owned())]);
    let orgs = OrgsSnapshot {
        orgs: BTreeMap::from([(
            "org-northwind".to_owned(),
            reg(Organization {
                name: "Northwind".into(),
                domains: vec!["northwind.io".into()],
                aliases: vec!["NW".into()],
                ..Default::default()
            }),
        )]),
        ..Default::default()
    };
    assert_eq!(orgs.find_by_domain("northwind.io"), ["org-northwind"]);
    assert_eq!(orgs.find_by_name("NW"), ["org-northwind"]);
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };

    let mut signals = CalendarAndImportSource.extract(&m, &ctx);
    signals.extend(MarkdownRosterSource.extract(&m, &ctx));
    let scored = score_meeting(&m, &signals, &ctx);
    let affiliations: Vec<_> = scored
        .iter()
        .filter(|s| s.decision == DecisionKind::Affiliation)
        .collect();
    assert_eq!(affiliations.len(), 1, "{scored:?}");
    assert_eq!(
        affiliations[0].candidate_org.as_deref(),
        Some("org-northwind")
    );
    assert_eq!(affiliations[0].band, ActionBand::Suggest);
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
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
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

#[test]
fn bracketed_emails_are_canonical_and_cues_keep_original_offsets() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "300-9",
        r#"{"status":"complete","attendees":["<Priya@Northwind.io>"]}"#,
        "[00:00:01.000] s1 (English): Thanks, İpek. My name is Priya Nair.\n",
        "{}",
    );
    let graph = GraphSnapshot::default();
    let aff = Affiliations::default();
    let domains = BTreeMap::from([("northwind.io".to_owned(), "org-northwind".to_owned())]);
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };
    let cal = CalendarAndImportSource.extract(&m, &ctx);
    assert!(!cal.is_empty());
    assert!(
        cal.iter()
            .all(|s| s.candidate_email.as_deref() == Some("priya@northwind.io")),
        "{cal:?}"
    );
    let intro = TranscriptCueScanner.extract(&m, &ctx);
    assert!(intro.iter().any(|s| s.decision == DecisionKind::SpeakerTurn
        && s.candidate_name.as_deref() == Some("Priya Nair")));
}

#[test]
fn refresh_writes_ranked_manifest_speakers_only_when_changed() {
    let root = tempfile::tempdir().unwrap();
    let meetings = [make_full_meeting(
        root.path(),
        "300-4",
        r#"{"status":"complete",
            "speakers":[{"id":"s2","name":"Priya Nair","email":"priya@northwind.io","from":"calendar"}],
            "attendees":[{"name":"Priya Nair","email":"priya@northwind.io"}]}"#,
        "[00:00:01.000] s2: Hello\n",
        "{}",
    )];
    let refresh = || {
        super::refresh_cache(
            root.path(),
            &meetings,
            &GraphSnapshot::default(),
            &OrgsSnapshot::default(),
            &Affiliations::default(),
        )
        .unwrap()
    };
    assert!(refresh());
    let cache = RecognitionCache::load(root.path()).unwrap();
    assert!(cache.meetings["300-4"].iter().any(|row| {
        row.decision == DecisionKind::SpeakerTurn
            && row.target_speaker.as_deref() == Some("s2")
            && row.score == 95
            && row.band == ActionBand::Suggest
    }));
    assert!(!refresh());
}

#[test]
fn refresh_rebuilds_an_unreadable_cache() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("local").join("recognition.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{not json").unwrap();
    assert!(RecognitionCache::load(root.path()).is_err());
    let wrote = super::refresh_cache(
        root.path(),
        &[],
        &GraphSnapshot::default(),
        &OrgsSnapshot::default(),
        &Affiliations::default(),
    )
    .unwrap();
    assert!(wrote);
    assert!(RecognitionCache::load(root.path()).is_ok());
}

fn duplicate_names() -> GraphSnapshot {
    let mut graph = GraphSnapshot::default();
    for (id, name) in [("p1", "Priya Nair"), ("p2", "PRIYA NAIR")] {
        graph.person_names.insert(
            id.into(),
            reg(PersonName {
                display_name: name.into(),
                locked: false,
                updated_at: String::new(),
            }),
        );
    }
    graph
}

#[test]
fn identical_normalized_names_suggest_a_merge() {
    let pairs = fuzzy_merge_suggestions(&duplicate_names());
    assert_eq!(pairs.len(), 1);
    assert_ne!(pairs[0].left_person_id, pairs[0].right_person_id);
}

#[test]
fn ambiguous_explicit_binding_is_not_authoritative() {
    let root = tempfile::tempdir().unwrap();
    let m = make_meeting(root.path(), "200-2");
    let graph = duplicate_names();
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };

    let signal = sig(
        "hex_manifest",
        DecisionKind::SpeakerTurn,
        SignalKind::ExplicitSpeakerBinding,
        Some("s1"),
        Some("Priya Nair"),
        None,
    );
    let rows = score_meeting(&m, &[signal], &ctx);
    assert!(rows[0].candidate_person_id.is_none());
    assert_ne!(rows[0].band, ActionBand::Authoritative);
}

#[test]
fn merged_source_dismissal_suppresses_canonical_candidate() {
    let root = tempfile::tempdir().unwrap();
    let m = make_meeting(root.path(), "200-2");
    let mut graph = duplicate_names();
    graph.merges.insert(
        "p2".into(),
        reg(PersonMerge {
            into_person_id: "p1".into(),
            op_id: "merge".into(),
            active: true,
            updated_at: String::new(),
        }),
    );
    let mid = crate::core::graph::meeting_identity(&m).unwrap();
    graph.links.people.insert(
        format!("{mid}:p2"),
        reg(MeetingPersonLink {
            state: ParticipantState::Dismissed,
            locked: true,
            updated_at: String::new(),
        }),
    );
    let aff = Affiliations::default();
    let domains = BTreeMap::new();
    let orgs = OrgsSnapshot::default();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &domains,
        orgs: &orgs,
    };

    let rows = score_meeting(&m, &StubSource.extract(&m, &ctx), &ctx);
    assert_eq!(rows[0].candidate_person_id.as_deref(), Some("p1"));
    assert!(rows[0].score >= 55);
    assert_eq!(rows[0].band, ActionBand::Suppressed);
}

#[test]
fn load_meeting_reuses_stat_validated_cache_and_tracks_disk_changes() {
    let root = tempfile::tempdir().unwrap();
    let mut cache = RecognitionCache::default();
    for i in 0..177 {
        let id = format!("179395560{i:04}-1");
        cache.meetings.insert(
            id.clone(),
            vec![ScoredSuggestion {
                decision: DecisionKind::SpeakerTurn,
                target_speaker: Some("s2".into()),
                candidate_key: format!("person-{i}"),
                candidate_person_id: Some(format!("p-{i}")),
                candidate_name: Some(format!("Person {i}")),
                candidate_email: Some(format!("person{i}@example.com")),
                candidate_org: Some("Example".into()),
                score: 90,
                band: ActionBand::Suggest,
                sources: vec!["calendar".into()],
                evidence: vec!["Calendar attendee".into()],
            }],
        );
    }
    assert!(cache.save_if_changed(root.path()).unwrap());

    let target = "1793955600000-1";
    let scope_uncached = crate::core::file_reads::Scope::begin();
    for _ in 0..40 {
        let loaded = RecognitionCache::load(root.path()).unwrap();
        assert_eq!(loaded.meetings[target].len(), 1);
    }
    let stats_uncached = scope_uncached.stats();
    drop(scope_uncached);

    let (warm_rows, warm_hash) = RecognitionCache::load_meeting(root.path(), target).unwrap();
    assert_eq!(warm_rows.len(), 1);
    assert!(!warm_hash.is_empty());

    let scope_cached = crate::core::file_reads::Scope::begin();
    for _ in 0..40 {
        let (rows, hash) = RecognitionCache::load_meeting(root.path(), target).unwrap();
        assert_eq!(rows, warm_rows);
        assert_eq!(hash, warm_hash);
    }
    let stats_cached = scope_cached.stats();
    drop(scope_cached);
    assert_eq!(stats_cached.reads, 0);
    assert_eq!(stats_uncached.reads, 1);

    let stale_scope = crate::core::file_reads::Scope::begin();
    let _seed_stale = RecognitionCache::load(root.path()).unwrap();
    cache.meetings.remove(target);
    assert!(cache.save_if_changed(root.path()).unwrap());
    let (after_remove, new_hash) = RecognitionCache::load_meeting(root.path(), target).unwrap();
    drop(stale_scope);
    assert!(after_remove.is_empty());
    assert_ne!(new_hash, warm_hash);

    let path = root.path().join(CACHE_REL);
    fs::write(&path, b"{not json").unwrap();
    assert!(RecognitionCache::load_meeting(root.path(), target).is_err());

    fs::remove_file(&path).unwrap();
    let (after_delete, empty_hash) = RecognitionCache::load_meeting(root.path(), target).unwrap();
    assert!(after_delete.is_empty());
    assert!(empty_hash.is_empty());
}

#[path = "calibration_tests.rs"]
mod calibration_tests;
