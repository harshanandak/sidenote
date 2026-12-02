use std::cell::RefCell;

use super::super::{EffectiveKnowledgeScope, resolve_knowledge_scope};
use super::*;

const WIDE: &str = r#""alpha":"workspace_wide""#;
const EXPLICIT: &str = r#""alpha":{"projects":["p1"]}"#;

fn raw(entries: &str) -> String {
    let revision = "a".repeat(64);
    format!(r#"{{"revision":"{revision}","workspaces":{{{entries}}}}}"#)
}

fn decode(entries: &str) -> ConsentRecord {
    serde_json::from_str(&raw(entries)).expect("decode synthetic consent")
}

#[test]
fn requires_object_records_and_exact_entry_shapes() {
    let revision = "a".repeat(64);
    let rejected = [
        format!(r#"["{revision}",{{{WIDE}}}]"#),
        raw(r#""alpha":{"workspace_wide":null}"#),
        raw(r#""alpha":[["p1"]]"#),
        raw(r#""alpha":{"projects":["p1"],"extra":null}"#),
    ]
    .map(|json| serde_json::from_str::<ConsentRecord>(&json).is_err());
    assert_eq!(rejected, [true; 4]);
}

#[test]
fn rejects_repeated_or_excess_workspace_keys() {
    let extras: Vec<_> = (0..8)
        .map(|i| format!(r#""ws{i}":"workspace_wide""#))
        .collect();
    let rejected = [
        raw(&format!("{EXPLICIT},{WIDE}")),
        raw(&format!("{WIDE},{}", extras.join(","))),
    ]
    .map(|json| serde_json::from_str::<ConsentRecord>(&json).is_err());
    assert_eq!(rejected, [true; 2]);
}

struct Source {
    record: RefCell<ConsentRecord>,
    replacement: Option<ConsentRecord>,
}

impl ConsentSource for &Source {
    type Caller = ();

    fn consent(&self, _: &()) -> Result<ConsentRecord, KnowledgeDenied> {
        Ok(self.record.borrow().clone())
    }
}

impl MembershipSource<()> for &Source {
    fn memberships(
        &self,
        _: &(),
        _: &str,
    ) -> Result<Option<BTreeMap<String, ProjectMembership>>, KnowledgeDenied> {
        if let Some(record) = &self.replacement {
            self.record.replace(record.clone());
        }
        let membership = ProjectMembership {
            confidential: false,
            aliases: Vec::new(),
        };
        Ok(Some(BTreeMap::from([("p1".to_owned(), membership)])))
    }
}

fn resolve(
    entries: &str,
    replacement: Option<ConsentRecord>,
) -> Result<EffectiveKnowledgeScope, KnowledgeDenied> {
    let source = Source {
        record: RefCell::new(decode(entries)),
        replacement,
    };
    let adapter = LocalConsent::new(&source, &source);
    resolve_knowledge_scope(&adapter, &(), Default::default())
}

#[test]
fn resolves_both_canonical_entry_shapes() {
    let wide = resolve(WIDE, None).unwrap();
    let explicit = resolve(EXPLICIT, None).unwrap();
    assert!(wide.workspace_wide() && wide.allows("alpha", Some("p1")));
    assert!(!explicit.workspace_wide() && explicit.allows("alpha", Some("p1")));
}

#[test]
fn same_revision_narrowing_during_membership_read_denies() {
    let narrowed = decode(r#""alpha":{"projects":["p2"]}"#);
    assert!(resolve(WIDE, Some(narrowed)).is_err());
}

#[test]
fn apply_rejects_revision_reuse() {
    let current = decode(WIDE);
    let revision = current.revision.clone();
    let narrowed = parse_spec("only:p1").unwrap();
    assert!(ConsentRecord::apply(Some(current), "alpha", narrowed, revision).is_err());
}

#[test]
fn effective_scope_debug_omits_revision_and_ids() {
    let scope = resolve(EXPLICIT, None).unwrap();
    assert!(format!("{scope:?}") == "EffectiveKnowledgeScope { .. }");
}
