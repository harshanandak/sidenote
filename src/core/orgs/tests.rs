use super::*;
use crate::core::{
    TaskStore,
    companies::{Companies, Company},
};
use serde_json::json;
use std::{fs, io, path::Path};

fn device(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn write_device(root: &Path, id: &str) -> io::Result<()> {
    fs::create_dir_all(root)?;
    fs::write(
        root.join("device.json"),
        serde_json::to_vec(&json!({"id": id, "name": format!("device-{id}")}))?,
    )?;
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn journal_count(root: &Path, device_id: &str) -> usize {
    let dir = root
        .join("state")
        .join(device_id)
        .join(blake3::hash(ORGS_STORE.as_bytes()).to_hex().as_str());
    fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        })
        .count()
}

#[test]
fn multi_domain_orgs_normalize_deduplicate_and_preserve_unknown_fields() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("org-1", |org| {
        org.name = "  Northwind   Labs ".into();
        org.domains = vec![
            "@Northwind.IO".into(),
            "northwind.io".into(),
            "labs.northwind.io".into(),
        ];
        org.aliases = vec!["Northwind Labs".into(), " NW ".into(), "nw".into()];
        org.kind = OrgKind::Customer;
        org.instructions = "Prioritize Q4 rollout.".into();
    })?;

    super::super::sync_state::update::<Store>(root.path(), ORGS_STORE, |state| {
        state
            .get_mut("org:org-1")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("future_field".into(), json!({"nested": [1, 2]}));
        state.insert(
            "future_prefix:abc".into(),
            json!({"schema_version": 1, "workspace_id": PERSONAL_WORKSPACE_ID, "keep": true}),
        );
    })?;

    let before = journal_count(root.path(), &device(1));
    store.update_org("org-1", |_| {})?;
    assert_eq!(journal_count(root.path(), &device(1)), before);

    store.update_org("org-1", |org| {
        org.notes = "Enterprise account".into();
    })?;
    let raw: Store = super::super::sync_state::load(root.path(), ORGS_STORE)?;
    assert_eq!(raw["org:org-1"]["future_field"], json!({"nested": [1, 2]}));
    assert_eq!(raw["future_prefix:abc"]["keep"], json!(true));

    let snapshot = store.orgs_snapshot()?;
    assert!(snapshot.problems.is_empty());
    let org = &snapshot.orgs["org-1"].data;
    assert_eq!(org.name, "Northwind Labs");
    assert_eq!(org.domains, vec!["northwind.io", "labs.northwind.io"]);
    assert_eq!(org.aliases, vec!["NW"]);
    assert_eq!(org.kind, OrgKind::Customer);
    assert_eq!(snapshot.find_by_domain("@LABS.NORTHWIND.IO"), vec!["org-1"]);
    Ok(())
}

#[test]
fn internationalized_domains_canonicalize_match_and_deduplicate() -> io::Result<()> {
    assert_eq!(normalize_domain("société.fr")?, "xn--socit-esab.fr");
    assert_eq!(normalize_domain("@XN--SOCIT-ESAB.FR")?, "xn--socit-esab.fr");
    for invalid in [
        "not a domain",
        "example",
        "-bad.example",
        "bad-.example",
        "xn--.example",
    ] {
        assert!(normalize_domain(invalid).is_err(), "{invalid}");
    }

    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("org-idn", |org| {
        org.name = "Société".into();
        org.domains = vec![
            "société.fr".into(),
            "XN--SOCIT-ESAB.FR".into(),
            "Example.COM".into(),
        ];
    })?;

    let snapshot = store.orgs_snapshot()?;
    assert_eq!(
        snapshot.orgs["org-idn"].data.domains,
        vec!["xn--socit-esab.fr", "example.com"]
    );
    for raw in ["société.fr", "SOCIÉTÉ.FR", "XN--SOCIT-ESAB.FR"] {
        assert_eq!(snapshot.find_by_domain(raw), vec!["org-idn"], "{raw}");
    }
    Ok(())
}

#[test]
fn legacy_companies_edits_cannot_touch_or_tombstone_organizations() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("org-1", |org| {
        org.name = "Befach".into();
        org.domains = vec!["befach.com".into(), "befach.io".into()];
        org.instructions = "Use INR for quotes.".into();
    })?;

    Companies::create_company(
        root.path(),
        Company {
            id: "legacy-1".into(),
            name: "Befach".into(),
            domain: Some("befach.com".into()),
            notes: Some("legacy note".into()),
            aliases: vec![],
        },
    )?;
    Companies::save_company(
        root.path(),
        Company {
            id: "legacy-1".into(),
            name: "Befach Old".into(),
            domain: None,
            notes: None,
            aliases: vec![],
        },
    )?;

    let snapshot = store.orgs_snapshot()?;
    let org = &snapshot.orgs["org-1"].data;
    assert_eq!(org.name, "Befach");
    assert_eq!(org.domains, vec!["befach.com", "befach.io"]);
    assert_eq!(org.instructions, "Use INR for quotes.");
    Ok(())
}

#[test]
fn merge_unions_domains_and_guarded_undo_enforces_order_device_and_backup() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let d1 = device(1);
    write_device(root.path(), &d1)?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("a", |o| {
        o.name = "Acme East".into();
        o.domains = vec!["east.acme.com".into()];
        o.aliases = vec!["AE".into()];
    })?;
    store.update_org("b", |o| {
        o.name = "Acme Corp".into();
        o.domains = vec!["acme.com".into()];
    })?;
    store.update_org("c", |o| {
        o.name = "Acme Holdings".into();
        o.domains = vec!["acme.org".into()];
    })?;

    let before_merge = journal_count(root.path(), &d1);
    let op_ab = store.merge_orgs("a", "b")?;
    assert_eq!(journal_count(root.path(), &d1), before_merge + 1);
    let snap = store.orgs_snapshot()?;
    assert_eq!(snap.resolve_org_id("a"), ("b".into(), false));
    assert_eq!(
        snap.effective_domains("b"),
        BTreeSet::from(["acme.com".into(), "east.acme.com".into()])
    );
    assert_eq!(snap.find_by_domain("east.acme.com"), vec!["b"]);
    assert!(snap.effective_aliases("b").contains("Acme East"));
    assert!(snap.effective_aliases("b").contains("AE"));

    let op_bc = store.merge_orgs("b", "c")?;
    let snap = store.orgs_snapshot()?;
    assert_eq!(snap.resolve_org_id("a"), ("c".into(), false));
    assert_eq!(snap.find_by_domain("east.acme.com"), vec!["c"]);

    assert!(store.undo_org_merge(&op_ab).is_err());

    write_device(root.path(), &device(2))?;
    assert!(store.undo_org_merge(&op_bc).is_err());
    write_device(root.path(), &d1)?;

    let backup_file = root
        .path()
        .join("local/org-ops")
        .join(&op_bc)
        .join("backup.json");
    let original_backup = fs::read(&backup_file)?;
    fs::write(&backup_file, b"tampered")?;
    assert!(store.undo_org_merge(&op_bc).is_err());
    fs::write(&backup_file, original_backup)?;

    store.undo_org_merge(&op_bc)?;
    assert!(store.undo_org_merge(&op_bc).is_err());
    store.undo_org_merge(&op_ab)?;

    let snap = store.orgs_snapshot()?;
    assert_eq!(snap.resolve_org_id("a"), ("a".into(), false));
    assert_eq!(snap.find_by_domain("east.acme.com"), vec!["a"]);
    Ok(())
}

#[test]
fn undo_survives_compaction_and_refuses_stale_redirect_versions() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let d1 = device(1);
    write_device(root.path(), &d1)?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("a", |o| o.name = "Alpha".into())?;
    store.update_org("b", |o| o.name = "Beta".into())?;
    let op_id = store.merge_orgs("a", "b")?;

    let versions_before = super::super::sync_state::settle_versions(root.path(), ORGS_STORE)?;
    let merge_key = vec!["org_merge:a".to_string()];
    let saved = versions_before[&merge_key].clone();
    let (at, dev, _hash): (u64, String, String) = serde_json::from_str(&saved)?;
    let legacy_form = serde_json::to_string(&(at, dev, device(9)))?;
    assert!(super::super::sync_state::same_settle_version(
        &legacy_form,
        &saved
    ));

    super::super::sync_state::update_checked(root.path(), ORGS_STORE, |state: &mut Store| {
        let mut merge = decode::<OrgMerge>(&state["org_merge:a"])?;
        merge.data.into_org_id = "b".into();
        state.insert(
            "org_merge:a".into(),
            stamped(&merge, "2099-01-01T00:00:00Z")?,
        );
        Ok(())
    })?;
    assert!(store.undo_org_merge(&op_id).is_err());
    Ok(())
}

#[test]
fn concurrent_offline_merge_cycle_resolves_deterministically_and_reports_conflict() -> io::Result<()>
{
    let zero = device(0);
    let d1 = device(1);
    let d2 = device(2);
    let base = tempfile::tempdir()?;
    write_device(base.path(), &zero)?;
    let base_store = TaskStore::new(base.path().to_path_buf());
    base_store.update_org("org-a", |o| {
        o.name = "Alpha".into();
        o.domains = vec!["alpha.io".into()];
    })?;
    base_store.update_org("org-b", |o| {
        o.name = "Beta".into();
        o.domains = vec!["beta.io".into()];
    })?;

    let left = tempfile::tempdir()?;
    let right = tempfile::tempdir()?;
    write_device(left.path(), &d1)?;
    write_device(right.path(), &d2)?;
    for target in [left.path(), right.path()] {
        copy_tree(
            &base.path().join("state").join(&zero),
            &target.join("state").join(&zero),
        )?;
    }
    let op_left = TaskStore::new(left.path().to_path_buf()).merge_orgs("org-a", "org-b")?;
    TaskStore::new(right.path().to_path_buf()).merge_orgs("org-b", "org-a")?;

    let merged = tempfile::tempdir()?;
    write_device(merged.path(), &d1)?;
    for (src, id) in [
        (base.path(), &zero),
        (left.path(), &d1),
        (right.path(), &d2),
    ] {
        copy_tree(
            &src.join("state").join(id),
            &merged.path().join("state").join(id),
        )?;
    }
    copy_tree(&left.path().join("local"), &merged.path().join("local"))?;
    let merged_store = TaskStore::new(merged.path().to_path_buf());
    let snap = merged_store.orgs_snapshot()?;
    assert_eq!(snap.resolve_org_id("org-a"), ("org-a".into(), true));
    assert_eq!(snap.resolve_org_id("org-b"), ("org-a".into(), true));
    assert_eq!(
        snap.merge_conflicts,
        vec![vec!["org-a".to_string(), "org-b".to_string()]]
    );
    assert_eq!(
        snap.effective_domains("org-b"),
        BTreeSet::from(["alpha.io".into(), "beta.io".into()])
    );

    merged_store.undo_org_merge(&op_left)?;
    let resolved = merged_store.orgs_snapshot()?;
    assert!(resolved.merge_conflicts.is_empty());
    assert_eq!(resolved.resolve_org_id("org-b"), ("org-a".into(), false));
    assert_eq!(resolved.resolve_org_id("org-a"), ("org-a".into(), false));
    Ok(())
}

#[test]
fn edit_org_after_removal_writes_nothing_and_leaves_the_company_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("gone", |o| o.name = "Gone Co".into())?;
    super::super::sync_state::update::<Store>(root.path(), ORGS_STORE, |state| {
        state.remove("org:gone");
    })?;
    let before = super::super::sync_state::load::<Store>(root.path(), ORGS_STORE)?;
    let journals = journal_count(root.path(), &device(1));

    let err = store
        .edit_org("gone", |o| o.name = "Stale Co".into())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        super::super::validation_message(&err),
        Some("This company was removed. Your typed text is still here.")
    );
    assert_eq!(
        super::super::sync_state::load::<Store>(root.path(), ORGS_STORE)?,
        before
    );
    assert!(!store.orgs_snapshot()?.orgs.contains_key("gone"));
    assert_eq!(journal_count(root.path(), &device(1)), journals);
    Ok(())
}

#[test]
fn edit_org_follows_a_merge_redirect_to_the_survivor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("gone", |o| o.name = "Gone Co".into())?;
    store.update_org("keep", |o| o.name = "Keep Co".into())?;
    store.merge_orgs("gone", "keep")?;

    store.edit_org("gone", |o| o.notes = "Edited after merge".into())?;
    let snap = store.orgs_snapshot()?;
    assert_eq!(snap.resolve_org_id("gone").0, "keep");
    assert_eq!(snap.orgs["keep"].data.notes, "Edited after merge");
    Ok(())
}

#[test]
fn damaged_org_reads_do_not_look_like_a_removed_company() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("good", |o| o.name = "Good Co".into())?;
    let peer_dir = root
        .path()
        .join("state")
        .join(device(2))
        .join(blake3::hash(ORGS_STORE.as_bytes()).to_hex().as_str());
    fs::create_dir_all(&peer_dir)?;
    fs::write(peer_dir.join("corrupt.json"), b"{")?;

    let err = store
        .edit_org("good", |o| o.notes = "Must not save".into())
        .unwrap_err();
    assert!(err.to_string().contains("Unreadable synced state"));
    assert_ne!(
        super::super::validation_message(&err),
        Some("This company was removed. Your typed text is still here.")
    );
    assert_eq!(store.orgs_snapshot()?.orgs["good"].data.notes, "");
    Ok(())
}

#[test]
fn malformed_registers_unreadable_peer_journals_and_invalid_inputs_are_handled() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    assert!(store.update_org("", |o| o.name = "X".into()).is_err());
    assert!(store.update_org("a:b", |o| o.name = "X".into()).is_err());
    assert!(store.update_org("ok", |o| o.name = "   ".into()).is_err());
    assert!(
        store
            .update_org("ok", |o| {
                o.name = "X".into();
                o.domains = vec!["not a domain".into()];
            })
            .is_err()
    );

    store.update_org("good", |o| o.name = "Good".into())?;
    super::super::sync_state::update::<Store>(root.path(), ORGS_STORE, |state| {
        state.insert(
            "org:bad".into(),
            json!({"schema_version": 1, "workspace_id": PERSONAL_WORKSPACE_ID}),
        );
    })?;
    let peer_dir = root
        .path()
        .join("state")
        .join(device(2))
        .join(blake3::hash(ORGS_STORE.as_bytes()).to_hex().as_str());
    fs::create_dir_all(&peer_dir)?;
    fs::write(peer_dir.join("corrupt.json"), b"{")?;

    let snap = store.orgs_snapshot()?;
    assert!(snap.orgs.contains_key("good"));
    assert!(!snap.orgs.contains_key("bad"));
    assert!(snap.problems.iter().any(|p| p.contains("org:bad")));
    assert!(snap.problems.iter().any(|p| p.contains(ORGS_STORE)));
    Ok(())
}

#[test]
fn own_journal_damaged_errors_on_orgs_load_while_peer_damage_stays_readable() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("good", |o| o.name = "Good".into())?;

    let store_hash = blake3::hash(ORGS_STORE.as_bytes()).to_hex().to_string();
    let peer_dir = root.path().join("state").join(device(2)).join(&store_hash);
    fs::create_dir_all(&peer_dir)?;
    fs::write(peer_dir.join("corrupt.json"), b"{")?;

    let peer_snap = store.orgs_snapshot()?;
    assert!(peer_snap.orgs.contains_key("good"));
    assert!(peer_snap.problems.iter().any(|p| p.contains(ORGS_STORE)));

    let own_dir = root.path().join("state").join(device(1)).join(&store_hash);
    fs::create_dir_all(&own_dir)?;
    fs::write(own_dir.join("corrupt-own.json"), b"{")?;

    let err = store.orgs_snapshot().unwrap_err();
    assert!(
        err.to_string().contains("Own journal is unreadable"),
        "unexpected error: {err}"
    );

    let lenient = OrgsSnapshot::load_lenient(root.path())?;
    assert!(lenient.orgs.contains_key("good"));
    assert!(lenient.problems.iter().any(|p| p.contains(ORGS_STORE)));
    Ok(())
}

#[test]
fn unreadable_peer_blocks_merge_and_undo_and_backup_guards_preserve_on_uncertain_publish()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_org("a", |o| o.name = "Alpha".into())?;
    store.update_org("b", |o| o.name = "Beta".into())?;
    store.update_org("c", |o| o.name = "Gamma".into())?;
    let op_ab = store.merge_orgs("a", "b")?;

    let peer_dir = root
        .path()
        .join("state")
        .join(device(2))
        .join(blake3::hash(ORGS_STORE.as_bytes()).to_hex().as_str());
    fs::create_dir_all(&peer_dir)?;
    let corrupt = peer_dir.join("corrupt.json");
    fs::write(&corrupt, b"{")?;

    assert!(store.merge_orgs("b", "c").is_err());
    assert!(store.undo_org_merge(&op_ab).is_err());

    fs::remove_file(&corrupt)?;
    fs::remove_dir_all(root.path().join("state").join(device(2)))?;
    super::super::store_io::publish_fault::arm();
    let err = store.merge_orgs("b", "c").unwrap_err();
    assert_eq!(err.to_string(), "simulated post-link publish failure");
    let backups: Vec<_> = fs::read_dir(root.path().join("local/org-ops"))?
        .flatten()
        .collect();
    assert_eq!(backups.len(), 2);

    store.update_org("d", |o| o.name = "Delta".into())?;
    super::super::store_io::publish_fault::arm_before_link();
    let pre_err = store.merge_orgs("c", "d").unwrap_err();
    assert_eq!(pre_err.to_string(), "simulated pre-link publish failure");
    let backups_after_pre: Vec<_> = fs::read_dir(root.path().join("local/org-ops"))?
        .flatten()
        .collect();
    assert_eq!(backups_after_pre.len(), 2);

    let oversized = vec![b'x'; BACKUP_MAX as usize + 1];
    assert!(write_verified_backup(root.path(), "oversized-op", &oversized).is_err());
    assert!(!root.path().join("local/org-ops/oversized-op").exists());
    Ok(())
}
