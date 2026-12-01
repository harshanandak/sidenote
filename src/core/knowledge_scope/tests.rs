use super::*;

mod regression;

enum Caller {
    Member,
    Other,
}

struct Fixture {
    grant: Option<KnowledgeGrant>,
    memberships: BTreeMap<String, BTreeMap<String, ProjectMembership>>,
    membership_error: bool,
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
        if self.membership_error {
            return Err(KnowledgeDenied);
        }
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
        membership_error: false,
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
fn denied_project() {
    let f = fixture(only(&["p1"]));
    assert_eq!(f.narrow(None, Some(&["p2"])), Err(KnowledgeDenied));
    assert_eq!(f.narrow(None, Some(&["p4"])), Err(KnowledgeDenied));
    assert_eq!(f.narrow(None, Some(&["missing"])), Err(KnowledgeDenied));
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
    assert!(!f.resolve().unwrap().allows("alpha", Some("p3")));
    assert_eq!(fixture(only(&["p3"])).resolve(), Err(KnowledgeDenied));
    let targeted = ["p3", "restricted"].map(|name| {
        f.narrow(None, Some(&[name]))
            .map(|scope| scope.projects().clone())
    });
    let projects = BTreeSet::from(["p3".into()]);
    assert_eq!(targeted, [Ok(projects.clone()), Ok(projects)]);
    f.memberships.get_mut("alpha").unwrap().remove("p3");
    assert!(!f.resolve().unwrap().allows("alpha", Some("p3")));
    assert_eq!(f.narrow(None, Some(&["p3"])), Err(KnowledgeDenied));
}

#[test]
fn ambiguous_alias() {
    let mut f = fixture(only(&["p1"]));
    let original = f.narrow(None, Some(&["shared-alias"])).unwrap();
    f.memberships
        .get_mut("alpha")
        .unwrap()
        .insert("p2".into(), membership("shared-alias", true));
    assert_eq!(f.narrow(None, Some(&["shared-alias"])), Ok(original));

    f.grant_mut()
        .workspaces
        .as_mut()
        .unwrap()
        .insert("alpha".into(), only(&["p1", "p2"]));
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
