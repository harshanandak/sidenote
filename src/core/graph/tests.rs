use super::*;
use crate::core::{DeviceSettings, Meeting, TaskStore, scan_catalog};
use meetings_domain::PERSONAL_WORKSPACE_ID;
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

fn write_marker(root: &Path, id: &str, name: &str) -> io::Result<()> {
    let folder = root.join("state").join(id);
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("graph-format.json"),
        serde_json::to_vec(&json!({"device": id, "name": name}))?,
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

fn write_recording(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    fs::write(folder.join("notes.md"), "offline notes")?;
    Ok(())
}

fn scan_one(state: &Path, local: &Path, peers: &Path) -> Meeting {
    let (mut meetings, errors) = scan_catalog(state, local, peers);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(meetings.len(), 1);
    meetings.remove(0)
}

fn graph(root: &Path) -> io::Result<Store> {
    super::super::sync_state::load(root, GRAPH_STORE)
}

#[test]
fn offline_edits_to_separate_registers_merge_in_either_order() -> io::Result<()> {
    let zero = device(0);
    let a_id = device(10);
    let b_id = device(11);
    let base = tempfile::tempdir()?;
    write_device(base.path(), &zero)?;
    let base_store = TaskStore::new(base.path().to_path_buf());
    base_store.update_graph(key::<PersonCore>(&["p1"])?, |_| {})?;
    base_store.update_graph(key::<TeamCore>(&["t1"])?, |_| {})?;

    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    write_device(a.path(), &a_id)?;
    write_device(b.path(), &b_id)?;
    for root in [a.path(), b.path()] {
        copy_tree(
            &base.path().join("state").join(&zero),
            &root.join("state").join(&zero),
        )?;
    }

    let a_store = TaskStore::new(a.path().to_path_buf());
    let b_store = TaskStore::new(b.path().to_path_buf());
    let alias_key = hashed_key::<PersonAlias>("p1", "avery")?;
    a_store.update_graph(alias_key, |alias| {
        alias.value = "Avery".into();
        alias.normalized = "avery".into();
        alias.source = "user".into();
        alias.active = true;
    })?;
    b_store.update_graph(key::<PersonOrg>(&["p1"])?, |org| {
        org.org_id = None;
        org.cleared_manually = true;
        org.locked = true;
        org.authority = Authority::User;
        org.revision = "r1".into();
    })?;
    a_store.update_graph(key::<PersonRole>(&["p1"])?, |role| {
        role.role_title = "Designer".into();
    })?;
    b_store.update_graph(key::<PersonNotes>(&["p1"])?, |notes| {
        notes.notes = "Prefers written updates".into();
    })?;
    a_store.update_graph(key::<TeamInstructions>(&["t1"])?, |instructions| {
        instructions.instructions = "Write weekly notes".into();
    })?;
    b_store.update_graph(key::<TeamCore>(&["t1"])?, |team| {
        team.name = "Platform".into();
    })?;

    for reverse in [false, true] {
        let merged = tempfile::tempdir()?;
        write_device(merged.path(), &device(12))?;
        copy_tree(
            &base.path().join("state").join(&zero),
            &merged.path().join("state").join(&zero),
        )?;
        let devices = if reverse {
            [(b.path(), &b_id), (a.path(), &a_id)]
        } else {
            [(a.path(), &a_id), (b.path(), &b_id)]
        };
        for (root, id) in devices {
            copy_tree(
                &root.join("state").join(id),
                &merged.path().join("state").join(id),
            )?;
        }
        let store = graph(merged.path())?;
        let alias = hashed_key::<PersonAlias>("p1", "avery")?.name.to_string();
        assert_eq!(store[&alias]["value"], json!("Avery"), "reverse {reverse}");
        assert_eq!(
            store["person_org:p1"]["cleared_manually"],
            json!(true),
            "reverse {reverse}"
        );
        assert_eq!(store["person_org:p1"]["locked"], json!(true));
        assert_eq!(store["person_role:p1"]["role_title"], json!("Designer"));
        assert_eq!(
            store["person_notes:p1"]["notes"],
            json!("Prefers written updates")
        );
        assert_eq!(
            store["team_instructions:t1"]["instructions"],
            json!("Write weekly notes")
        );
        assert_eq!(store["team_core:t1"]["name"], json!("Platform"));
    }
    Ok(())
}

#[test]
fn unknown_fields_and_unknown_register_prefixes_survive_an_update() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let key_name = "person_name:p1";
    let unknown_name = "future_register:p1:part";
    let wire = json!({
        "schema_version": 1,
        "workspace_id": PERSONAL_WORKSPACE_ID,
        "display_name": "Before",
        "locked": false,
        "updated_at": "2026-01-01T00:00:00Z",
        "future": {"kept": [1, 2]}
    });
    let unknown = json!({"schema_version": 1, "unknown": "kept"});
    super::super::sync_state::update::<Store>(root.path(), GRAPH_STORE, |store| {
        store.insert(key_name.into(), wire.clone());
        store.insert(unknown_name.into(), unknown.clone());
    })?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_graph(key::<PersonName>(&["p1"])?, |name| {
        name.display_name = "After".into();
    })?;
    let after = graph(root.path())?;
    assert_eq!(after[key_name]["display_name"], json!("After"));
    assert_eq!(after[key_name]["future"], json!({"kept": [1, 2]}));
    assert_eq!(after[unknown_name], unknown);
    Ok(())
}

#[test]
fn meeting_identity_is_canonical_and_unknown_or_ambiguous_peers_refuse_links() -> io::Result<()> {
    let folder = "1000-1";
    let a_id = device(1);
    let b_id = device(2);
    let c_id = device(3);
    let recording = tempfile::tempdir()?;
    let state = recording.path().join("state");
    let local = recording.path().join("local");
    let peers = recording.path().join("peers");
    write_device(&state, &a_id)?;
    write_recording(&local.join(folder))?;
    let local_scan = scan_one(&state, &local, &peers);
    assert_eq!(local_scan.source_device_id.as_deref(), Some(a_id.as_str()));
    let local_identity = meeting_identity(&local_scan)?;
    let team_link = link_key::<MeetingTeamLink>(&local_scan, "t1")?;
    let team_link_name = team_link.name.clone();
    TaskStore::new(state.clone()).update_meeting_link(team_link, |link| {
        link.active = true;
    })?;
    let links: Store = super::super::sync_state::load(&state, LINK_STORE)?;
    assert!(links.contains_key(&team_link_name));
    assert!(graph(&state)?.is_empty());
    let snapshot = TaskStore::new(state.clone()).graph_snapshot()?;
    assert!(
        snapshot
            .links
            .teams
            .contains_key(&format!("{local_identity}:t1"))
    );

    let peer = tempfile::tempdir()?;
    let peer_state = peer.path().join("state");
    let peer_local = peer.path().join("local");
    let peer_peers = peer.path().join("peers");
    write_device(&peer_state, &b_id)?;
    write_marker(&peer_state, &a_id, "Studio PC")?;
    write_recording(&peer_peers.join("Studio PC").join(folder))?;
    let peer_scan = scan_one(&peer_state, &peer_local, &peer_peers);
    assert_eq!(peer_scan.source_device_id.as_deref(), Some(a_id.as_str()));
    assert_eq!(meeting_identity(&peer_scan)?, local_identity);

    let other = tempfile::tempdir()?;
    let other_state = other.path().join("state");
    let other_local = other.path().join("local");
    write_device(&other_state, &c_id)?;
    write_recording(&other_local.join(folder))?;
    let other_scan = scan_one(&other_state, &other_local, &other.path().join("peers"));
    assert_ne!(meeting_identity(&other_scan)?, local_identity);

    let unknown = tempfile::tempdir()?;
    let unknown_state = unknown.path().join("state");
    let unknown_peers = unknown.path().join("peers");
    write_device(&unknown_state, &b_id)?;
    write_marker(&unknown_state, &b_id, "Studio PC")?;
    write_recording(&unknown_peers.join("Studio PC").join(folder))?;
    let unknown_scan = scan_one(
        &unknown_state,
        &unknown.path().join("local"),
        &unknown_peers,
    );
    assert_eq!(unknown_scan.source_device_id, None);
    assert!(link_key::<MeetingTeamLink>(&unknown_scan, "t1").is_err());

    write_marker(&unknown_state, &c_id, "studio pc")?;
    write_marker(&unknown_state, &device(4), "STUDIO PC")?;
    let ambiguous_scan = scan_one(
        &unknown_state,
        &unknown.path().join("local"),
        &unknown_peers,
    );
    assert_eq!(ambiguous_scan.source_device_id, None);
    assert!(link_key::<MeetingTeamLink>(&ambiguous_scan, "t1").is_err());
    Ok(())
}

#[test]
fn a_no_op_update_writes_no_journal() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_graph(key::<PersonName>(&["p1"])?, |name| {
        name.display_name = "Avery".into();
    })?;
    let device = DeviceSettings::read_in(root.path())?.id;
    let journal_dir = root
        .path()
        .join("state")
        .join(device)
        .join(blake3::hash(GRAPH_STORE.as_bytes()).to_hex().as_str());
    let count = || {
        fs::read_dir(&journal_dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .is_ok_and(|entry| entry.path().extension().is_some_and(|e| e == "json"))
            })
            .count()
    };
    let before = count();
    store.update_graph(key::<PersonName>(&["p1"])?, |_| {})?;
    assert_eq!(count(), before);
    Ok(())
}

#[test]
fn malformed_registers_are_reported_and_the_rest_of_the_snapshot_loads() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    write_device(root.path(), &device(1))?;
    let store = TaskStore::new(root.path().to_path_buf());
    store.update_graph(key::<PersonCore>(&["p1"])?, |_| {})?;
    super::super::sync_state::update::<Store>(root.path(), GRAPH_STORE, |state| {
        state.insert(
            "team_core:t1".into(),
            json!({
                "schema_version": 1,
                "workspace_id": PERSONAL_WORKSPACE_ID,
                "name": "Broken"
            }),
        );
    })?;
    let snapshot = store.graph_snapshot()?;
    assert!(snapshot.people.contains_key("p1"));
    assert!(!snapshot.teams.contains_key("t1"));
    assert_eq!(snapshot.problems.len(), 1);
    assert!(snapshot.problems[0].contains("team_core:t1"));

    let peer_graph = root
        .path()
        .join("state")
        .join(device(2))
        .join(blake3::hash(GRAPH_STORE.as_bytes()).to_hex().as_str());
    fs::create_dir_all(&peer_graph)?;
    fs::write(peer_graph.join("bad.json"), b"{")?;
    let snapshot = store.graph_snapshot()?;
    assert!(snapshot.people.contains_key("p1"));
    assert!(
        snapshot
            .problems
            .iter()
            .any(|problem| problem.contains(GRAPH_STORE)),
        "{:?}",
        snapshot.problems
    );
    Ok(())
}

#[test]
fn empty_or_colon_containing_ids_are_refused() {
    for ids in [
        vec![""],
        vec!["a:b"],
        vec!["person", ""],
        vec!["person", "a:b"],
    ] {
        assert!(key::<PersonCore>(&ids).is_err(), "{ids:?}");
        assert!(key::<Membership>(&ids).is_err(), "{ids:?}");
    }
    assert!(hashed_key::<PersonAlias>("", "value").is_err());
    assert!(hashed_key::<PersonAlias>("a:b", "value").is_err());
    assert!(hashed_key::<PersonAlias>("person", "").is_err());
    assert!(hashed_key::<Membership>("person", "value").is_err());
}
