use super::*;
use crate::core::recognition::{
    apply::{eligible, unique_owner},
    refresh_cache,
};
use SignalKind::*;

fn catalog() -> GraphSnapshot {
    let mut graph = duplicate_names();
    graph.person_emails.insert(
        "p2:work".into(),
        reg(PersonEmail {
            address_norm: "priya@northwind.io".into(),
            source: "calendar".into(),
            primary: true,
            active: true,
            locked: true,
            updated_at: String::new(),
        }),
    );
    graph
}

fn fixture(root: &std::path::Path, from: &str) -> Meeting {
    let manifest = serde_json::json!({"status":"complete","speakers":[{"id":"s1","email":"priya@northwind.io","from":from}]});
    make_full_meeting(
        root,
        "300-8",
        &manifest.to_string(),
        "[00:00:01.000] s1: Hello\n",
        "{}",
    )
}

fn refresh(root: &std::path::Path, m: &Meeting, graph: &GraphSnapshot) -> RecognitionCache {
    refresh_cache(
        root,
        std::slice::from_ref(m),
        graph,
        &OrgsSnapshot::default(),
        &Affiliations::default(),
    )
    .unwrap();
    RecognitionCache::load(root).unwrap()
}

fn count(cache: &RecognitionCache) -> usize {
    cache
        .meetings
        .values()
        .flatten()
        .filter(|r| r.band == ActionBand::AutoLinked)
        .count()
}

#[test]
fn score_floor() {
    assert!(!eligible(TrustedSpeakerEmail, 91, 0, false));
    assert!(eligible(TrustedSpeakerEmail, 92, 0, false));
}

#[test]
fn ownership_matches_unicode_punycode_and_legacy_fallback_addresses() {
    let mut graph = catalog();
    graph
        .person_emails
        .get_mut("p2:work")
        .unwrap()
        .data
        .address_norm = "ana@société.fr".into();
    assert!(unique_owner(&graph, "ana@xn--socit-esab.fr", "p2"));
    assert!(unique_owner(&graph, "ANA@SOCIÉTÉ.FR", "p2"));
    assert!(!unique_owner(&graph, "ana@xn--socit-esab.fr", "p1"));

    graph
        .person_emails
        .get_mut("p2:work")
        .unwrap()
        .data
        .address_norm = "ana@foo_bar.example".into();
    assert!(unique_owner(&graph, "ANA@foo_bar.example", "p2"));
}

#[test]
fn runner_up_margin() {
    assert!(!eligible(TrustedSpeakerEmail, 95, 81, false));
    assert!(eligible(TrustedSpeakerEmail, 95, 80, false));
}

#[test]
fn conflict_vetoes_even_with_margin() {
    assert!(!eligible(TrustedSpeakerEmail, 95, 40, true));
}

#[test]
fn non_eligible_classes_never_promote() {
    for kind in [
        UniqueManifestFullName,
        RosterAlias,
        TranscriptSelfIntroFull,
        TranscriptSelfIntroFirst,
        EmailDomainOrg,
        SummaryParticipant,
        TranscriptMention,
        TrackMicHint,
    ] {
        assert!(!eligible(kind, 100, 0, false));
    }
}

#[test]
fn shared_mailboxes_are_ineligible() {
    for local in [
        "info",
        "ops",
        "team",
        "support",
        "sales",
        "admin",
        "operations-west",
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut graph = catalog();
        let email = format!("{local}@northwind.io");
        graph
            .person_emails
            .get_mut("p2:work")
            .unwrap()
            .data
            .address_norm = email.clone();
        let m = fixture(root.path(), "calendar");
        fs::write(m.folder.join("manifest.json"),serde_json::json!({"status":"complete","speakers":[{"id":"s1","email":email,"from":"calendar"}]}).to_string()).unwrap();
        assert_eq!(count(&refresh(root.path(), &m, &graph)), 0);
    }
}

#[test]
fn golden_precision_and_recall() {
    let root = tempfile::tempdir().unwrap();
    let graph = catalog();
    for from in ["calendar", "call_app"] {
        let m = fixture(root.path(), from);
        let cache = refresh(root.path(), &m, &graph);
        assert_eq!(count(&cache), 1);
        assert!(
            cache.meetings[&m.id]
                .iter()
                .any(|r| r.band == ActionBand::AutoLinked
                    && r.candidate_person_id.as_deref() == Some("p2")
                    && r.target_speaker.as_deref() == Some("s1"))
        );
    }
    let m = fixture(root.path(), "user");
    assert_eq!(count(&refresh(root.path(), &m, &graph)), 0);
    for (case, manifest, line) in [
        ("quoted", r#"{}"#, "She said 'My name is Priya Nair'"),
        (
            "contractor",
            r#"{"attendees":[{"email":"contractor@northwind.io"}]}"#,
            "Hello",
        ),
        ("mic guest", r#"{}"#, "My name is Guest"),
        (
            "duplicate",
            r#"{"speakers":[{"id":"s1","name":"Priya Nair","from":"calendar"}]}"#,
            "Hi",
        ),
        ("multilingual", r#"{}"#, "Bonjour, je suis Priya Nair"),
        (
            "conflict",
            r#"{"speakers":[{"id":"s1","email":"priya@northwind.io","from":"calendar"},{"id":"s1","email":"other@northwind.io","from":"call_app"}]}"#,
            "Hi",
        ),
        (
            "unverified",
            r#"{"speakers":[{"id":"s1","email":"unknown@northwind.io","name":"Priya Nair","from":"calendar"}]}"#,
            "Hi",
        ),
    ] {
        let m = make_full_meeting(
            root.path(),
            "300-8",
            manifest,
            &format!("[00:00:01.000] s1: {line}\n"),
            "{}",
        );
        assert_eq!(count(&refresh(root.path(), &m, &graph)), 0, "{case}");
    }
}

#[test]
fn unlink_survives_email_deactivation_until_speaker_evidence_changes() {
    let root = tempfile::tempdir().unwrap();
    let mut graph = catalog();
    graph.person_names.remove("p1");
    let m = fixture(root.path(), "calendar");
    let set_email = |email: &str| {
        let manifest = serde_json::json!({"status":"complete","speakers":[{
            "id":"s1","name":"Priya Nair","email":email,"from":"calendar"
        }]});
        fs::write(m.folder.join("manifest.json"), manifest.to_string()).unwrap();
    };
    let band = |cache: &RecognitionCache| {
        cache.meetings[&m.id]
            .iter()
            .find(|r| {
                r.target_speaker.as_deref() == Some("s1")
                    && r.candidate_person_id.as_deref() == Some("p2")
            })
            .unwrap()
            .band
    };
    set_email("priya@northwind.io");
    let cache = refresh(root.path(), &m, &graph);
    let revision = &cache.revisions[&m.id]["s1"];
    assert!(RecognitionCache::unlink(root.path(), &m.id, "s1", "p2", revision).unwrap());

    graph.person_emails.get_mut("p2:work").unwrap().data.active = false;
    assert_eq!(
        band(&refresh(root.path(), &m, &graph)),
        ActionBand::Suppressed
    );
    set_email("other@northwind.io");
    assert_eq!(band(&refresh(root.path(), &m, &graph)), ActionBand::Suggest);
}

#[test]
fn unlink_survives_merge_until_speaker_evidence_changes() {
    let root = tempfile::tempdir().unwrap();
    let mut graph = catalog();
    let m = fixture(root.path(), "calendar");
    let cache = refresh(root.path(), &m, &graph);
    let revision = &cache.revisions[&m.id]["s1"];
    assert!(!RecognitionCache::unlink(root.path(), &m.id, "s1", "p2", "stale").unwrap());
    assert!(RecognitionCache::unlink(root.path(), &m.id, "s1", "p2", revision).unwrap());
    assert_eq!(count(&refresh(root.path(), &m, &graph)), 0);
    graph.merges.insert(
        "p2".into(),
        reg(PersonMerge {
            into_person_id: "p1".into(),
            op_id: "merge".into(),
            active: true,
            updated_at: String::new(),
        }),
    );
    assert_eq!(count(&refresh(root.path(), &m, &graph)), 0);
    fs::write(m.folder.join("manifest.json"),r#"{"status":"complete","speakers":[{"id":"s1","name":"Priya Nair","email":"priya@northwind.io","from":"calendar"}]}"#).unwrap();
    assert_eq!(count(&refresh(root.path(), &m, &graph)), 1);
}

#[test]
fn explicit_binding_and_locked_email_are_immutable() {
    let root = tempfile::tempdir().unwrap();
    let graph = catalog();
    let m = fixture(root.path(), "calendar");
    let path = m.folder.join("speaker-labels.json");
    let labels = r#"{"schema":2,"names":{"s1":"Edited"},"people":{"s1":"p1"}}"#;
    fs::write(&path, labels).unwrap();
    let cache = refresh(root.path(), &m, &graph);
    assert_eq!(count(&cache), 0);
    assert!(
        cache.meetings[&m.id]
            .iter()
            .any(|r| r.band == ActionBand::Authoritative
                && r.candidate_person_id.as_deref() == Some("p1"))
    );
    assert_eq!(fs::read_to_string(path).unwrap(), labels);
    let email = &graph.person_emails["p2:work"].data;
    assert!(email.locked);
    assert_eq!(email.address_norm, "priya@northwind.io");
}
#[test]
fn mic_guest_cannot_be_linked_to_owner() {
    let root = tempfile::tempdir().unwrap();
    let m = make_full_meeting(
        root.path(),
        "300-7",
        r#"{"status":"complete"}"#,
        "[00:00:11.000] You (English): Hi, I'm Rohan Verma speaking on the room mic.\n",
        "{}",
    );
    let graph = catalog();
    let mut aff = Affiliations::default();
    aff.your_name = "Harsha Owner".into();
    let ctx = SignalContext {
        graph: &graph,
        affiliations: &aff,
        org_domains: &BTreeMap::new(),
        orgs: &OrgsSnapshot::default(),
    };
    assert!(!TrackHintSource.extract(&m, &ctx).is_empty());
    assert_eq!(count(&analyze(&[m], &ctx)), 0);
}
