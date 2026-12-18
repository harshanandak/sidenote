use super::*;
use crate::core::{DeviceSettings, TaskStore};
use serde_json::json;
use std::{fs, io, path::Path};

fn write_device(root: &Path, id: &str) -> io::Result<()> {
    fs::create_dir_all(root)?;
    fs::write(
        root.join("device.json"),
        serde_json::to_vec(&json!({"id": id, "name": format!("dev-{id}")}))?,
    )
}

fn seed_person(ts: &TaskStore, id: &str, name: &str) -> io::Result<()> {
    ts.update_graph(key::<PersonCore>(&[id])?, |_| {})?;
    ts.update_graph(key::<PersonName>(&[id])?, |n| n.display_name = name.into())?;
    Ok(())
}

#[test]
fn transitive_merge_refuses_out_of_order_undo_and_allows_reverse_order() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &"1".repeat(32))?;
    let ts = TaskStore::new(root.path().to_path_buf());
    for (id, name) in [("a", "Alice"), ("b", "Bob"), ("c", "Carol")] {
        seed_person(&ts, id, name)?;
    }
    ts.update_graph(hashed_key::<PersonAlias>("a", "ali")?, |al| {
        al.value = "Ali".into();
        al.normalized = "ali".into();
        al.active = true;
    })?;
    ts.update_graph(hashed_key::<PersonEmail>("b", "b@x.io")?, |em| {
        em.address_norm = "b@x.io".into();
        em.active = true;
    })?;
    ts.update_graph(key::<Membership>(&["t1", "a"])?, |m| m.active = true)?;

    let op_ab = ts.merge_people("a", "b")?;
    let op_bc = ts.merge_people("b", "c")?;
    let snap = ts.graph_snapshot()?;
    assert_eq!(snap.resolve_person_id("a"), ("c".into(), false));
    assert_eq!(snap.effective_aliases("c").len(), 1);
    assert_eq!(snap.effective_emails("c").len(), 1);
    assert_eq!(snap.effective_memberships("c").len(), 1);

    let err = ts.undo_graph_op(&op_ab).unwrap_err();
    assert!(err.to_string().contains("later person merge"));

    ts.undo_graph_op(&op_bc)?;
    ts.undo_graph_op(&op_ab)?;
    let restored = ts.graph_snapshot()?;
    assert_eq!(restored.resolve_person_id("a"), ("a".into(), false));
    assert_eq!(restored.resolve_person_id("b"), ("b".into(), false));
    Ok(())
}

#[test]
fn concurrent_offline_cycle_resolves_deterministically_and_undo_breaks_cycle() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (dev_a, dev_b) = ("a".repeat(32), "b".repeat(32));
    write_device(root.path(), &dev_a)?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "p-a", "Alpha")?;
    seed_person(&ts, "p-b", "Beta")?;

    let op_ab = ts.merge_people("p-a", "p-b")?;
    write_device(root.path(), &dev_b)?;
    ts.update_graph(key::<PersonMerge>(&["p-b"])?, |m| {
        m.into_person_id = "p-a".into();
        m.op_id = "peer-op".into();
        m.active = true;
    })?;

    let cyclic = ts.graph_snapshot()?;
    assert_eq!(cyclic.resolve_person_id("p-a"), ("p-a".into(), true));
    assert_eq!(cyclic.resolve_person_id("p-b"), ("p-a".into(), true));
    assert_eq!(
        cyclic.merge_conflicts,
        vec![vec!["p-a".to_string(), "p-b".to_string()]]
    );

    write_device(root.path(), &dev_a)?;
    ts.undo_graph_op(&op_ab)?;
    let broken = ts.graph_snapshot()?;
    assert!(broken.merge_conflicts.is_empty());
    assert_eq!(broken.resolve_person_id("p-b"), ("p-a".into(), false));
    Ok(())
}

#[test]
fn stale_undo_and_expired_backup_refuse_while_post_compaction_undo_succeeds() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dev = "3".repeat(32);
    write_device(root.path(), &dev)?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "stale-a", "Stale A")?;
    seed_person(&ts, "stale-b", "Stale B")?;
    let stale_op = ts.merge_people("stale-a", "stale-b")?;
    ts.update_graph(key::<PersonMerge>(&["stale-a"])?, |m| {
        m.op_id = "other".into()
    })?;
    assert!(ts.undo_graph_op(&stale_op).is_err());

    seed_person(&ts, "keep", "Keep")?;
    let mut ops = Vec::new();
    for i in 0..11 {
        let pid = format!("exp-{i}");
        seed_person(&ts, &pid, &format!("Exp {i}"))?;
        ops.push(ts.merge_people(&pid, "keep")?);
    }
    let snap = ts.graph_snapshot()?;
    assert!(!snap.can_undo_op(root.path(), &ops[0]));
    assert!(ts.undo_graph_op(&ops[0]).is_err());
    assert!(snap.can_undo_op(root.path(), &ops[10]));

    seed_person(&ts, "cmp-a", "Compact A")?;
    seed_person(&ts, "cmp-b", "Compact B")?;
    let cmp_op = ts.merge_people("cmp-a", "cmp-b")?;
    for i in 0..515 {
        ts.update_graph(key::<PersonNotes>(&["noise"])?, |n| {
            n.notes = format!("tick-{i}");
        })?;
    }
    let store_hash = blake3::hash(GRAPH_STORE.as_bytes()).to_hex().to_string();
    let jdir = root.path().join("state").join(&dev).join(store_hash);
    let jcount = fs::read_dir(&jdir)?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .count();
    assert!(
        jcount < 512,
        "expected compaction to reduce journals, got {jcount}"
    );

    let _ = DeviceSettings::read_in(root.path())?;
    ts.undo_graph_op(&cmp_op)?;
    assert_eq!(
        ts.graph_snapshot()?.resolve_person_id("cmp-a"),
        ("cmp-a".into(), false)
    );
    Ok(())
}

#[test]
fn unreadable_peer_journal_blocks_merge_and_undo() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (dev_a, dev_b) = ("4".repeat(32), "5".repeat(32));
    write_device(root.path(), &dev_b)?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "peer-c", "Peer C")?;

    write_device(root.path(), &dev_a)?;
    seed_person(&ts, "peer-a", "Peer A")?;
    seed_person(&ts, "peer-b", "Peer B")?;
    let op_ab = ts.merge_people("peer-a", "peer-b")?;

    let store_hash = blake3::hash(GRAPH_STORE.as_bytes()).to_hex().to_string();
    let corrupt = root
        .path()
        .join("state")
        .join(&dev_b)
        .join(store_hash)
        .join("corrupt.json");
    fs::write(&corrupt, b"{")?;

    let merge_err = ts.merge_people("peer-b", "peer-c").unwrap_err();
    assert!(merge_err.to_string().contains("unreadable"));
    let undo_err = ts.undo_graph_op(&op_ab).unwrap_err();
    assert!(undo_err.to_string().contains("Unreadable"));

    fs::remove_file(&corrupt)?;
    ts.undo_graph_op(&op_ab)?;
    assert_eq!(
        ts.graph_snapshot()?.resolve_person_id("peer-a"),
        ("peer-a".into(), false)
    );
    Ok(())
}
