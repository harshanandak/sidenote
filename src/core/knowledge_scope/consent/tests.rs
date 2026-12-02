use std::cell::RefCell;

use serde_json::{Value, json};

use super::super::{KnowledgeScopeRequest, resolve_knowledge_scope};
use super::*;

type Records = RefCell<BTreeMap<&'static str, ConsentRecord>>;
type Projects = BTreeMap<String, ProjectMembership>;

impl ConsentSource for &Records {
    type Caller = &'static str;

    fn consent(&self, caller: &Self::Caller) -> Result<ConsentRecord, KnowledgeDenied> {
        self.borrow().get(caller).cloned().ok_or(KnowledgeDenied)
    }
}

impl<F> MembershipSource<&'static str> for F
where
    F: Fn(&str, &str) -> Option<Projects>,
{
    fn memberships(
        &self,
        caller: &&'static str,
        workspace: &str,
    ) -> Result<Option<Projects>, KnowledgeDenied> {
        Ok(self(caller, workspace))
    }
}

fn fresh(fill: char) -> String {
    fill.to_string().repeat(64)
}

fn record(workspace: &str, spec: &str, fill: char) -> ConsentRecord {
    ConsentRecord::apply(None, workspace, parse_spec(spec).unwrap(), fresh(fill))
        .unwrap()
        .unwrap()
}

fn projects(project: &str) -> Projects {
    BTreeMap::from([(
        project.to_owned(),
        ProjectMembership {
            confidential: false,
            aliases: vec![],
        },
    )])
}

fn alpha_membership(_: &str, workspace: &str) -> Option<Projects> {
    (workspace == "alpha").then(|| projects("p1"))
}

fn alpha_request() -> KnowledgeScopeRequest<'static> {
    KnowledgeScopeRequest {
        workspace: Some("alpha"),
        ..Default::default()
    }
}

#[test]
fn record_validation_rejects_each_malformed_field() {
    let base = json!({"revision": fresh('a'), "workspaces": {"alpha": "workspace_wide"}});
    let valid = serde_json::from_value(base.clone()).unwrap();
    let records = Records::new(BTreeMap::from([("a", valid)]));
    let adapter = LocalConsent::new(&records, alpha_membership);
    assert!(resolve_knowledge_scope(&adapter, &"a", alpha_request()).is_ok());

    let reject = |case: &str, malformed: Value| {
        let parsed = serde_json::from_value::<ConsentRecord>(malformed).ok();
        *records.borrow_mut() = parsed.into_iter().map(|record| ("a", record)).collect();
        assert!(adapter.current_grant(&"a").is_err(), "{case}");
        let scope = resolve_knowledge_scope(&adapter, &"a", alpha_request());
        assert!(scope.is_err(), "{case}");
    };
    let mut nine = base.clone();
    for n in 0..8 {
        nine["workspaces"][format!("ws{n}")] = json!("workspace_wide");
    }
    reject("nine workspaces", nine);
    for (field, value) in [
        ("revision", json!(fresh('A'))),
        ("revision", json!("a")),
        ("workspaces", json!({})),
        ("unknown", json!(true)),
    ] {
        let mut malformed = base.clone();
        malformed[field] = value;
        reject(field, malformed);
    }
    let many_projects: Vec<_> = (0..65).map(|n| format!("p{n}")).collect();
    for (case, projects) in [
        ("no projects", json!([])),
        ("65 projects", json!(many_projects)),
        ("65 repeated projects", json!(vec!["p1"; 65])),
        ("space in project", json!(["bad id"])),
        ("non-ASCII project", json!(["caf\u{e9}"])),
        ("comma in project", json!(["a,b"])),
        ("65-byte project", json!(["p".repeat(65)])),
    ] {
        let mut malformed = base.clone();
        malformed["workspaces"]["beta"] = json!({"projects": projects});
        reject(case, malformed);
    }
    let mut malformed = base.clone();
    malformed["workspaces"]["bad,ws"] = json!("workspace_wide");
    reject("invalid workspace", malformed);
    let mut malformed = base;
    malformed["workspaces"]["alpha"] = json!("workspace-wide");
    reject("unknown entry variant", malformed);
}

#[test]
fn apply_mints_a_new_revision_and_last_removal_clears_consent() {
    let apply = |current, workspace, spec, fill| {
        ConsentRecord::apply(
            Some(current),
            workspace,
            parse_spec(spec).unwrap(),
            fresh(fill),
        )
        .unwrap()
    };
    let first = record("alpha", "all", 'a');
    let both = apply(first, "beta", "all", 'b').unwrap();
    assert!(both.revision == fresh('b'));
    assert!(matches!(
        both.workspaces.get("beta"),
        Some(ConsentEntry::WorkspaceWide)
    ));
    let narrowed = apply(both, "alpha", "only:a,b", 'c').unwrap();
    assert!(narrowed.revision == fresh('c'));
    let Some(ConsentEntry::Projects(ids)) = narrowed.workspaces.get("alpha") else {
        panic!("alpha should have explicit projects");
    };
    assert!(ids.iter().map(String::as_str).eq(["a", "b"]));
    let one = apply(narrowed, "beta", "none", 'd').unwrap();
    assert!(one.revision == fresh('d'));
    assert!(!one.workspaces.contains_key("beta"));
    assert!(apply(one, "alpha", "none", 'e').is_none());
    for spec in ["only:", "only:a,,b"] {
        assert!(parse_spec(spec).is_err());
    }
}

#[test]
fn consent_change_during_membership_read_denies() {
    for replacement in [None, Some(record("alpha", "only:p2", 'b'))] {
        let records = Records::new(BTreeMap::from([("a", record("alpha", "all", 'a'))]));
        let replacement = Cell::new(replacement);
        let membership_added = Cell::new(false);
        let adapter = LocalConsent::new(&records, |caller: &str, workspace: &str| {
            assert_eq!((caller, workspace), ("a", "alpha"));
            let current = replacement.take();
            *records.borrow_mut() = current.into_iter().map(|record| ("a", record)).collect();
            membership_added.set(true);
            Some(projects("p1"))
        });
        assert!(resolve_knowledge_scope(&adapter, &"a", alpha_request()).is_err());
        assert!(membership_added.get());
    }
}

#[test]
fn memberships_without_a_prior_grant_read_deny() {
    let records = Records::new(BTreeMap::from([("a", record("alpha", "all", 'a'))]));
    let adapter = LocalConsent::new(&records, alpha_membership);
    assert!(adapter.project_memberships(&"a", "alpha").is_err());
    assert!(adapter.current_grant(&"a").is_ok());
    let memberships = adapter.project_memberships(&"a", "alpha").unwrap();
    assert!(memberships.is_some());
    assert!(adapter.project_memberships(&"a", "alpha").is_err());
}

#[test]
fn callers_resolve_only_their_own_consent_and_memberships() {
    let records = Records::new(BTreeMap::from([
        ("a", record("alpha", "all", 'a')),
        ("b", record("beta", "only:p4", 'b')),
    ]));
    let memberships = |caller: &str, workspace: &str| match (caller, workspace) {
        ("a", "alpha") => Some(projects("p1")),
        ("b", "alpha") => Some(projects("p2")),
        ("b", "beta") => Some(projects("p4")),
        _ => None,
    };
    for (caller, workspace, project, other_workspace) in
        [("a", "alpha", "p1", "beta"), ("b", "beta", "p4", "alpha")]
    {
        let adapter = LocalConsent::new(&records, memberships);
        let scope =
            resolve_knowledge_scope(&adapter, &caller, KnowledgeScopeRequest::default()).unwrap();
        assert_eq!(scope.workspace(), workspace);
        assert!(scope.projects().iter().map(String::as_str).eq([project]));
        let other = KnowledgeScopeRequest {
            workspace: Some(other_workspace),
            ..Default::default()
        };
        assert!(resolve_knowledge_scope(&adapter, &caller, other).is_err());
    }
}
