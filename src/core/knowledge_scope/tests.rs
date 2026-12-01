use super::*;

enum Caller {
    Member,
    Other,
}

struct Fixture {
    grant: Option<KnowledgeGrant>,
    memberships: BTreeMap<String, BTreeMap<String, ProjectMembership>>,
}

impl KnowledgeScopeResolver for Fixture {
    type Caller = Caller;

    fn current_grant(&self, caller: &Caller) -> Result<KnowledgeGrant, KnowledgeDenied> {
        let grant = self.grant.as_ref().ok_or(KnowledgeDenied)?;
        if matches!(caller, Caller::Other) {
            return Err(KnowledgeDenied);
        }
        Ok(grant.clone())
    }

    fn project_memberships(
        &self,
        _: &Caller,
        workspace: &str,
    ) -> Result<Option<BTreeMap<String, ProjectMembership>>, KnowledgeDenied> {
        Ok(self.memberships.get(workspace).cloned())
    }
}

fn membership(alias: &str, confidential: bool) -> ProjectMembership {
    ProjectMembership {
        confidential,
        aliases: vec![alias.into()],
    }
}

fn fixture(consent: ProjectConsent) -> Fixture {
    Fixture {
        grant: Some(KnowledgeGrant {
            revision: "rev-2".into(),
            workspaces: Some(BTreeMap::from([("alpha".into(), consent)])),
        }),
        memberships: BTreeMap::from([
            (
                "alpha".into(),
                BTreeMap::from([
                    ("p1".into(), membership("shared-alias", false)),
                    ("p2".into(), membership("second", false)),
                    ("p3".into(), membership("restricted", true)),
                ]),
            ),
            (
                "beta".into(),
                BTreeMap::from([("p4".into(), membership("shared-alias", false))]),
            ),
        ]),
    }
}

fn only(ids: &[&str]) -> ProjectConsent {
    ProjectConsent::Only(ids.iter().map(|id| (*id).into()).collect())
}

impl Fixture {
    fn resolve(&self) -> Result<EffectiveKnowledgeScope, KnowledgeDenied> {
        resolve_knowledge_scope(self, &Caller::Member, KnowledgeScopeRequest::default())
    }

    fn narrow(
        &self,
        workspace: Option<&str>,
        projects: Option<&[&str]>,
    ) -> Result<EffectiveKnowledgeScope, KnowledgeDenied> {
        resolve_knowledge_scope(
            self,
            &Caller::Member,
            KnowledgeScopeRequest {
                workspace,
                projects,
                grant_revision: None,
            },
        )
    }

    fn grant_mut(&mut self) -> &mut KnowledgeGrant {
        self.grant.as_mut().unwrap()
    }
}

#[test]
fn denied_workspace() {
    let f = fixture(ProjectConsent::WorkspaceWide);
    assert_eq!(f.narrow(Some("beta"), None), Err(KnowledgeDenied));
}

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
}

#[test]
fn denied_project() {
    let f = fixture(only(&["p1"]));
    assert_eq!(f.narrow(None, Some(&["p2"])), Err(KnowledgeDenied));
    assert_eq!(f.narrow(None, Some(&["p4"])), Err(KnowledgeDenied));
    assert_eq!(f.narrow(None, Some(&["missing"])), Err(KnowledgeDenied));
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
fn unnamed_confidential_excluded() {
    let f = fixture(ProjectConsent::WorkspaceWide);
    let scope = f.resolve().unwrap();
    assert!(!scope.allows("alpha", Some("p3")));
    assert!(scope.workspace_wide());
    assert!(scope.allows("alpha", None));
    assert_eq!(f.narrow(None, Some(&["restricted"])), Err(KnowledgeDenied));

    let narrowed = f.narrow(None, Some(&["p1"])).unwrap();
    assert!(!narrowed.workspace_wide());
    assert!(!narrowed.allows("alpha", Some("p2")));
}

#[test]
fn named_confidential_without_membership_excluded() {
    let mut f = fixture(only(&["p1", "p3"]));
    assert!(f.resolve().unwrap().allows("alpha", Some("p3")));
    f.memberships.get_mut("alpha").unwrap().remove("p3");
    assert!(!f.resolve().unwrap().allows("alpha", Some("p3")));
    assert_eq!(f.narrow(None, Some(&["p3"])), Err(KnowledgeDenied));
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
fn stale_revision() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    let scope = f.resolve().unwrap();
    let resume = |f: &Fixture| {
        resolve_knowledge_scope(
            f,
            &Caller::Member,
            KnowledgeScopeRequest {
                grant_revision: Some(scope.revision()),
                ..Default::default()
            },
        )
    };
    assert_eq!(resume(&f).as_ref(), Ok(&scope));
    f.grant_mut().revision = "rev-3".into();
    assert_eq!(resume(&f), Err(KnowledgeDenied));
    f.grant = None;
    assert_eq!(resume(&f), Err(KnowledgeDenied));
}

#[test]
fn old_grant_without_knowledge_consent() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    f.grant_mut().workspaces = None;
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
}

#[test]
fn malformed_grant() {
    let mut f = fixture(only(&["p1", " "]));
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
    f.grant_mut().workspaces = Some(BTreeMap::from([("alpha".into(), only(&["p1"]))]));
    f.grant_mut().revision.clear();
    assert_eq!(f.resolve(), Err(KnowledgeDenied));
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
fn ambiguous_alias() {
    let mut f = fixture(only(&["p1"]));
    assert!(f.narrow(None, Some(&["shared-alias"])).is_ok());
    f.memberships
        .get_mut("alpha")
        .unwrap()
        .insert("p2".into(), membership("shared-alias", false));
    assert_eq!(
        f.narrow(None, Some(&["shared-alias"])),
        Err(KnowledgeDenied)
    );
    assert!(f.narrow(None, Some(&["p1"])).is_ok());
}

#[test]
fn missing_or_unauthorized_grant_is_generic() {
    let mut f = fixture(ProjectConsent::WorkspaceWide);
    let rejected = resolve_knowledge_scope(&f, &Caller::Other, KnowledgeScopeRequest::default());
    assert_eq!(rejected, Err(KnowledgeDenied));
    f.grant = None;
    assert_eq!(f.resolve(), rejected);
    assert_eq!(KnowledgeDenied.to_string(), "knowledge access denied");
}
