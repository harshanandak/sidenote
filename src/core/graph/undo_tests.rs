use super::*;
use crate::core::{DeviceSettings, TaskStore, sync_state};
use meetings_domain::ids::meeting_id;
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

#[test]
fn guided_split_moves_selected_items_preserves_post_merge_edits_and_leaves_meetings_untouched()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dev = "2".repeat(32);
    write_device(root.path(), &dev)?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "p1", "Priya One")?;
    seed_person(&ts, "p2", "Priya Two")?;
    ts.update_graph(hashed_key::<PersonAlias>("p1", "p-one")?, |a| {
        a.value = "P-One".into();
        a.normalized = "p-one".into();
        a.active = true;
    })?;
    ts.update_graph(hashed_key::<PersonAlias>("p2", "p-two")?, |a| {
        a.value = "P-Two".into();
        a.normalized = "p-two".into();
        a.active = true;
    })?;
    ts.update_graph(hashed_key::<PersonEmail>("p2", "two@x.io")?, |e| {
        e.address_norm = "two@x.io".into();
        e.active = true;
    })?;
    ts.update_graph(key::<Membership>(&["t-eng", "p2"])?, |m| m.active = true)?;
    let mid = meeting_id(&dev, "1700000000000-1").unwrap().to_string();
    sync_state::update_checked(root.path(), LINK_STORE, |s: &mut Store| {
        let k = format!("{}{mid}:p2", MeetingPersonLink::PREFIX);
        let l = MeetingPersonLink {
            state: ParticipantState::Confirmed,
            ..Default::default()
        };
        let reg = meetings_domain::entity::Register::new(meetings_domain::PERSONAL_WORKSPACE_ID, l);
        s.insert(k, serde_json::to_value(reg)?);
        Ok(())
    })?;

    ts.merge_people("p2", "p1")?;
    ts.update_graph(key::<PersonNotes>(&["p1"])?, |n| {
        n.notes = "Post-merge manual note".into();
    })?;

    let snap = ts.graph_snapshot()?;
    let alias_key = snap
        .person_aliases
        .keys()
        .find(|k| k.starts_with("p2:"))
        .unwrap()
        .clone();
    let email_key = snap
        .person_emails
        .keys()
        .find(|k| k.starts_with("p2:"))
        .unwrap()
        .clone();

    ts.split_person(&SplitSpec {
        source_person_id: "p1".into(),
        new_person_id: "p3".into(),
        new_display_name: "Priya Split".into(),
        alias_keys: vec![alias_key],
        email_keys: vec![email_key],
        team_ids: vec!["t-eng".into()],
        meeting_uuids: vec![mid.clone()],
    })?;

    let after = ts.graph_snapshot()?;
    assert_eq!(
        after.person_notes["p1"].data.notes,
        "Post-merge manual note"
    );
    assert_eq!(after.person_names["p3"].data.display_name, "Priya Split");
    assert_eq!(after.effective_aliases("p1").len(), 1);
    assert_eq!(after.effective_aliases("p1")[0].normalized, "p-one");
    assert_eq!(after.effective_aliases("p3").len(), 1);
    assert_eq!(after.effective_aliases("p3")[0].normalized, "p-two");
    assert_eq!(after.effective_emails("p3").len(), 1);
    assert!(after.effective_emails("p1").is_empty());
    assert_eq!(after.effective_memberships("p3").len(), 1);
    assert!(after.effective_memberships("p1").is_empty());
    assert_eq!(
        after.links.people[&format!("{mid}:p3")].data.state,
        ParticipantState::Confirmed
    );
    assert_eq!(
        after.links.people[&format!("{mid}:p2")].data.state,
        ParticipantState::Dismissed
    );
    Ok(())
}

#[test]
fn graph_only_guided_split_undoes_atomically_and_refuses_if_edited() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &"4".repeat(32))?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "s1", "Sam One")?;
    ts.update_graph(hashed_key::<PersonAlias>("s1", "sammy")?, |a| {
        a.value = "Sammy".into();
        a.normalized = "sammy".into();
        a.active = true;
    })?;
    let alias_key = ts
        .graph_snapshot()?
        .person_aliases
        .keys()
        .next()
        .unwrap()
        .clone();
    let op = ts.split_person(&SplitSpec {
        source_person_id: "s1".into(),
        new_person_id: "s2".into(),
        new_display_name: "Sam Two".into(),
        alias_keys: vec![alias_key.clone()],
        ..Default::default()
    })?;
    assert_eq!(ts.graph_snapshot()?.effective_aliases("s2").len(), 1);
    ts.undo_graph_op(&op)?;
    let restored = ts.graph_snapshot()?;
    assert!(!restored.people.contains_key("s2"));
    assert_eq!(restored.effective_aliases("s1").len(), 1);

    let op2 = ts.split_person(&SplitSpec {
        source_person_id: "s1".into(),
        new_person_id: "s3".into(),
        new_display_name: "Sam Three".into(),
        alias_keys: vec![alias_key],
        ..Default::default()
    })?;
    ts.update_graph(key::<PersonName>(&["s3"])?, |n| {
        n.display_name = "Edited".into()
    })?;
    assert!(ts.undo_graph_op(&op2).is_err());
    Ok(())
}

#[test]
fn split_undo_refuses_when_new_person_acquires_later_notes_or_links() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dev = "5".repeat(32);
    write_device(root.path(), &dev)?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "s1", "Sam One")?;

    let op_note = ts.split_person(&SplitSpec {
        source_person_id: "s1".into(),
        new_person_id: "s2".into(),
        new_display_name: "Sam Two".into(),
        ..Default::default()
    })?;
    ts.update_graph(key::<PersonNotes>(&["s2"])?, |n| {
        n.notes = "Later note on split person".into();
    })?;
    assert!(ts.undo_graph_op(&op_note).is_err());
    assert!(ts.graph_snapshot()?.people.contains_key("s2"));

    let op_link = ts.split_person(&SplitSpec {
        source_person_id: "s1".into(),
        new_person_id: "s3".into(),
        new_display_name: "Sam Three".into(),
        ..Default::default()
    })?;
    let mid = meeting_id(&dev, "1700000000000-2").unwrap().to_string();
    sync_state::update_checked(root.path(), LINK_STORE, |s: &mut Store| {
        let k = format!("{}{mid}:s3", MeetingPersonLink::PREFIX);
        let reg = meetings_domain::entity::Register::new(
            meetings_domain::PERSONAL_WORKSPACE_ID,
            MeetingPersonLink {
                state: ParticipantState::Confirmed,
                ..Default::default()
            },
        );
        s.insert(k, serde_json::to_value(reg)?);
        Ok(())
    })?;
    assert!(ts.undo_graph_op(&op_link).is_err());
    assert!(ts.graph_snapshot()?.people.contains_key("s3"));
    Ok(())
}

#[test]
fn interrupted_split_meeting_link_phase_resumes_idempotently() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dev = "6".repeat(32);
    write_device(root.path(), &dev)?;
    let ts = TaskStore::new(root.path().to_path_buf());
    seed_person(&ts, "p1", "Priya One")?;
    seed_person(&ts, "p2", "Priya Two")?;
    ts.merge_people("p2", "p1")?;
    let mid = meeting_id(&dev, "1700000000000-3").unwrap().to_string();
    sync_state::update_checked(root.path(), LINK_STORE, |s: &mut Store| {
        let k = format!("{}{mid}:p2", MeetingPersonLink::PREFIX);
        let reg = meetings_domain::entity::Register::new(
            meetings_domain::PERSONAL_WORKSPACE_ID,
            MeetingPersonLink {
                state: ParticipantState::Confirmed,
                ..Default::default()
            },
        );
        s.insert(k, serde_json::to_value(reg)?);
        Ok(())
    })?;

    let bad_link = root
        .path()
        .join("state")
        .join(&dev)
        .join(blake3::hash(LINK_STORE.as_bytes()).to_hex().as_str())
        .join("bad.json");
    fs::write(&bad_link, b"{")?;
    assert!(
        ts.split_person(&SplitSpec {
            source_person_id: "p1".into(),
            new_person_id: "p3".into(),
            new_display_name: "Priya Split".into(),
            meeting_uuids: vec![mid.clone()],
            ..Default::default()
        })
        .is_err()
    );
    assert!(ts.graph_snapshot()?.people.contains_key("p3"));

    fs::remove_file(&bad_link)?;
    assert_eq!(ts.resume_pending_split_links()?, 1);
    assert_eq!(ts.resume_pending_split_links()?, 0);
    let after = ts.graph_snapshot()?;
    assert_eq!(
        after.links.people[&format!("{mid}:p3")].data.state,
        ParticipantState::Confirmed
    );
    assert_eq!(
        after.links.people[&format!("{mid}:p2")].data.state,
        ParticipantState::Dismissed
    );
    Ok(())
}
