use super::*;

#[test]
fn selects_exactly_one_workspace() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    assert_eq!(f.resolve().unwrap().workspace(), "alpha");
    let workspaces = f.grant_mut().workspaces.as_mut().unwrap();
    workspaces.insert("beta".into(), ProjectConsent::WorkspaceWide);
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
    let scope = f.narrow(Some("beta"), None).unwrap();
    assert_eq!(scope.workspace(), "beta");
    assert!(scope.allows("beta", Some("p4")));
    assert!(!scope.allows("alpha", Some("p4")));
    assert!(!scope.allows("alpha", None));
}

#[test]
fn projectless_denied_in_explicit_scope() {
    let scope = fixture(only(&["p1"])).resolve().unwrap();
    assert!(!scope.allows("alpha", None));
}

#[test]
fn projectless_denied_in_narrowed_workspace_scope() {
    let f = fixture(ProjectConsent::WorkspaceWide);
    let scope = f.narrow(None, Some(&["p1"])).unwrap();
    assert!(!scope.allows("alpha", None));
}

#[test]
fn narrowing_cannot_widen() {
    let f = fixture(only(&["p1"]));
    assert_eq!(
        f.narrow(Some("alpha"), Some(&["shared-alias", "second"])),
        Err(KnowledgeDenied),
    );
    let scope = f.narrow(None, Some(&["shared-alias"])).unwrap();
    assert_eq!(scope.projects(), &BTreeSet::from(["p1".into()]));
    assert!(!scope.allows("alpha", None));
}

#[test]
fn narrowing_keeps_all_requested_projects() {
    let f = fixture(only(&["p1", "p2"]));
    let scope = f.narrow(None, Some(&["p1", "second"])).unwrap();
    assert_eq!(
        scope.projects(),
        &BTreeSet::from(["p1".into(), "p2".into()])
    );
}

#[test]
fn narrowing_rejects_unknown_names() {
    let f = fixture(only(&["p1", "p2"]));
    let requested_names = [["p1", "missing"], ["missing", "p1"]];
    let results = requested_names.map(|names| f.narrow(None, Some(&names)));
    assert_eq!(results, [Err(KnowledgeDenied), Err(KnowledgeDenied)]);
}

#[test]
fn membership_removed_between_resolves() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    assert!(f.resolve().unwrap().allows("alpha", Some("p1")));
    f.memberships.get_mut("alpha").unwrap().remove("p1");
    assert!(!f.resolve().unwrap().allows("alpha", Some("p1")));
    f.memberships.remove("alpha");
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
}

#[test]
fn membership_provider_error_denies_workspace_wide_scope() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    f.membership_error = true;
    assert_eq!(f.narrow(Some("alpha"), None), Err(KnowledgeDenied));
}

#[test]
fn stale_revision() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    let scope = f.resolve().unwrap();
    assert_eq!(scope.revision(), "rev-2");
    let resume = |f: &Fixture, revision: &str| {
        resolve_knowledge_scope(
            f,
            &Caller::Member,
            KnowledgeScopeRequest {
                grant_revision: Some(revision),
                ..Default::default()
            },
        )
    };
    assert_eq!(resume(&f, "rev-2").as_ref(), Ok(&scope));
    for revision in ["rev-3", "REV-2", ""] {
        assert_eq!(
            resume(&f, revision),
            Err(KnowledgeDenied),
            "continuation revision {revision:?}"
        );
    }
    f.grant_mut().revision = "rev-3".into();
    assert_eq!(f.resolve().unwrap().revision(), "rev-3");
    assert_eq!(resume(&f, "rev-2"), Err(KnowledgeDenied));
    assert!(resume(&f, "rev-3").is_ok());
    f.grant = None;
    assert_eq!(resume(&f, "rev-3"), Err(KnowledgeDenied));
}

#[test]
fn old_grant_without_knowledge_consent() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    f.grant_mut().workspaces = None;
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
}

const INVALID_IDS: [&str; 4] = ["", "bad id", "bad\u{7f}id", " "];

#[test]
fn malformed_grant_workspace_key_denied() {
    for id in INVALID_IDS {
        let mut f = fixture(only(&["p1"]));
        f.grant_mut()
            .workspaces
            .as_mut()
            .unwrap()
            .insert(id.into(), only(&["p1"]));
        assert_eq!(
            f.narrow(Some("alpha"), None),
            Err(KnowledgeDenied),
            "workspace key {id:?}"
        );
    }
}

#[test]
fn malformed_grant_project_id_denied() {
    for id in INVALID_IDS {
        let f = fixture(only(&["p1", id]));
        assert_eq!(
            f.narrow(Some("alpha"), None),
            Err(KnowledgeDenied),
            "project ID {id:?}"
        );
    }
}

#[test]
fn malformed_grant_revision_denied() {
    for id in INVALID_IDS {
        let mut f = fixture(only(&["p1"]));
        f.grant_mut().revision = id.into();
        assert_eq!(
            f.narrow(Some("alpha"), None),
            Err(KnowledgeDenied),
            "grant revision {id:?}"
        );
    }
}

#[test]
fn empty_allowed_set() {
    assert_eq!(fixture(only(&[])).resolve(), Err(KnowledgeDenied));
    let f = fixture(only(&["p4"]));
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
    let f = fixture(ProjectConsent::WorkspaceWide);
    assert_eq!(f.narrow(None, Some(&[])), Err(KnowledgeDenied));
}

#[test]
fn empty_workspace_membership_allows_projectless_reads() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    f.memberships.get_mut("alpha").unwrap().clear();
    let scope = f.narrow(Some("alpha"), None).unwrap();
    assert!(scope.projects().is_empty());
    assert!(scope.allows("alpha", None));
}

#[test]
fn empty_workspace_consent_denies_existing_membership() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    f.grant_mut().workspaces.as_mut().unwrap().clear();
    assert_eq!(f.narrow(Some("alpha"), None), Err(KnowledgeDenied));
}
