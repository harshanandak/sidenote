use super::*;
use std::fs;

#[test]
fn decisions_group_normalized_text_keep_first_source_and_each_distinct_meeting() {
    let f = Fixture::new();
    for (id, at, text) in [
        (
            "100-1",
            1000,
            "  use THE small   prototype for the next workshop  ",
        ),
        (
            "200-1",
            2000,
            "Use the small prototype for the next workshop",
        ),
        (
            "300-1",
            3000,
            "Use the small prototype for the next workshop.",
        ),
    ] {
        let dir = f.0.join("meetings").join(id);
        fs::create_dir_all(&dir).unwrap();
        store_io::write(&dir.join("english-summary.json"), &serde_json::json!({"title":id,"topics":[{"title":"Plan","points":[{"type":"decided","text":text},{"type":"decided","text":text},{"type":"decided","text":"Use the large prototype instead."},{"type":"decided","text":" . "}]}]})).unwrap();
        store_io::write(
            &dir.join("manifest.json"),
            &serde_json::json!({"created_at_ms":at}),
        )
        .unwrap();
    }
    let (meetings, errors) = super::super::scan_in(&f.0.join("meetings"));
    assert!(errors.is_empty());
    let decisions: Vec<_> = meetings
        .iter()
        .flat_map(|m| m.points().map(move |p| (m, p)))
        .collect();
    let groups = group_decisions(&decisions);
    assert_eq!(groups.len(), 2);
    assert_eq!(
        groups[0].text,
        "Use the small prototype for the next workshop."
    );
    assert_eq!(
        groups[0]
            .citations
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["300-1", "200-1", "100-1"]
    );
    assert_eq!(groups[1].text, "Use the large prototype instead.");
    assert_eq!(groups[1].citations.len(), 3);
    assert!(group_decisions(&[]).is_empty());
}

struct Fixture(std::path::PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "companies-{}-{}",
            std::process::id(),
            super::super::device::random_id().unwrap()
        ));
        fs::create_dir_all(root.join("local")).unwrap();
        Self(root)
    }
    fn company(&self, name: &str) -> Company {
        Companies::save_company(
            &self.0,
            Company {
                name: name.into(),
                ..Default::default()
            },
        )
        .unwrap()
        .find(name)
        .unwrap()
        .clone()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn migration_is_explicit_backed_up_deduplicated_and_restart_safe() {
    let f = Fixture::new();
    let original = br#"{"people_companies":{"Aster Vale":"  Northwind   Labs ","Briar West":"NORTHWIND labs","Old Only":"","Cedar Ray":"Lumen"}}"#;
    fs::write(f.0.join("local/ui.json"), original).unwrap();
    fs::write(
        f.0.join("people.json"),
        br#"{"people":[{"name":"Delta Moss","company":"northwind labs","email":"delta@example.test"}]}"#,
    )
    .unwrap();
    let first = Companies::migrate(&f.0).unwrap();
    assert_eq!(first.catalog.records.len(), 2);
    assert_eq!(first.catalog.people.len(), 4);
    assert_eq!(
        first.catalog.people["delta moss"].email.as_deref(),
        Some("delta@example.test")
    );
    assert_eq!(
        first.company_for("aster vale").unwrap().id,
        first.company_for("Briar West").unwrap().id
    );
    assert_eq!(
        fs::read(f.0.join("local/company-migration-backup/local/ui.json")).unwrap(),
        original
    );
    fs::write(
        f.0.join("local/ui.json"),
        br#"{"people_companies":{"Invented":"Never import later"}}"#,
    )
    .unwrap();
    assert_eq!(Companies::migrate(&f.0).unwrap(), first);
    assert_eq!(Companies::load(&f.0).unwrap(), first);
}
#[test]
fn corrupt_migration_source_keeps_inputs_and_does_not_publish() {
    let f = Fixture::new();
    fs::write(f.0.join("people.json"), b"broken").unwrap();
    assert!(Companies::migrate(&f.0).is_err());
    assert!(!Companies::load(&f.0).unwrap().catalog.migrated);
    assert_eq!(fs::read(f.0.join("people.json")).unwrap(), b"broken");
}
#[test]
fn rename_dedupe_merge_and_undo_retain_person_links_and_optional_fields() {
    let f = Fixture::new();
    let mut north = f.company("Northwind");
    let mut lumen = f.company("Lumen");
    north.domain = Some("northwind.example".into());
    north.notes = Some("Keep the prototype".into());
    Companies::save_company(&f.0, north.clone()).unwrap();
    lumen.domain = Some("lumen.example".into());
    Companies::save_company(&f.0, lumen.clone()).unwrap();
    assert!(
        Companies::save_company(
            &f.0,
            Company {
                name: " NORTHWIND ".into(),
                ..Default::default()
            }
        )
        .is_err()
    );
    Companies::link(
        &f.0,
        "Aster Vale",
        LinkIntent::Assign(north.id.clone()),
        Some("aster@example.test".into()),
    )
    .unwrap();
    north.name = "Northwind Labs".into();
    let renamed = Companies::save_company(&f.0, north.clone()).unwrap();
    assert_eq!(renamed.find("northwind").unwrap().name, "Northwind Labs");
    assert_eq!(
        Companies::undo(&f.0)
            .unwrap()
            .find("Northwind")
            .unwrap()
            .name,
        "Northwind"
    );
    let before = Companies::load(&f.0).unwrap().catalog;
    let merged = Companies::merge(&f.0, &north.id, &lumen.id).unwrap();
    assert_eq!(merged.catalog.records.len(), 1);
    assert_eq!(merged.company_for("aster vale").unwrap().id, lumen.id);
    assert!(
        merged
            .find("Northwind")
            .unwrap()
            .notes
            .as_ref()
            .unwrap()
            .contains("northwind.example")
    );
    assert_eq!(Companies::undo(&f.0).unwrap().catalog, before);
    assert_eq!(Companies::load(&f.0).unwrap().catalog, before);
    assert!(Companies::undo(&f.0).is_err());
    assert!(Companies::merge(&f.0, &north.id, &north.id).is_err());
    assert!(Companies::merge(&f.0, "missing", &north.id).is_err());
}
#[test]
fn undo_refuses_to_overwrite_an_intervening_change() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    sync_state::update_checked(&f.0, STORE, |file: &mut Companies| {
        file.catalog.records.get_mut(&north.id).unwrap().notes = Some("Newer peer edit".into());
        Ok(())
    })
    .unwrap();
    assert!(Companies::undo(&f.0).is_err());
    assert_eq!(
        Companies::load(&f.0)
            .unwrap()
            .find("Northwind")
            .unwrap()
            .notes
            .as_deref(),
        Some("Newer peer edit")
    );
}

#[test]
fn company_ask_threads_survive_restart_without_sharing_global_or_other_company_history() {
    let f = Fixture::new();
    let store = super::super::StateStore::new(f.0.clone());
    let key = super::super::company_ask_key("Northwind/../../");
    store
        .append_message(
            &key,
            super::super::Message {
                role: "user".into(),
                text: "Where do things stand?".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(store.load(&key).unwrap().messages.len(), 1);
    assert!(
        store
            .load(super::super::ALL_KEY)
            .unwrap()
            .messages
            .is_empty()
    );
    assert!(
        store
            .load(&super::super::company_ask_key("Lumen"))
            .unwrap()
            .messages
            .is_empty()
    );
    assert!(store.load("company-../../outside").is_err());
}
#[test]
fn tab_queries_use_confirmed_links_and_aliases_without_exposing_old_only_people() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    Companies::link(
        &f.0,
        "Aster Vale",
        LinkIntent::Assign(north.id.clone()),
        None,
    )
    .unwrap();
    Companies::link(&f.0, "Old Only", LinkIntent::Assign(north.id.clone()), None).unwrap();
    for (id, names, at) in [
        ("100-1", vec!["Old Only"], 1000),
        (
            "101-1",
            vec!["A Vale", "Aster Vale", "Ours"],
            chrono::Local::now().timestamp_millis(),
        ),
    ] {
        let dir = f.0.join("meetings").join(id);
        fs::create_dir_all(&dir).unwrap();
        store_io::write(&dir.join("english-summary.json"), &serde_json::json!({"title":id,"people":names,"topics":[{"title":"Plan","points":[{"type":"decided","text":"Use the small prototype"},{"type":"discussed","text":"Not a decision"}]}],"todo":[{"id":"followup","task":"Confirm prototype","owner":"A Vale"},{"id":"ours","task":"Prepare prototype","owner":"Ours"}]})).unwrap();
        store_io::write(
            &dir.join("manifest.json"),
            &serde_json::json!({"created_at_ms":at}),
        )
        .unwrap();
    }
    let (mut meetings, errors) = super::super::scan_in(&f.0.join("meetings"));
    assert!(errors.is_empty());
    for meeting in &mut meetings {
        meeting.folder = meeting.folder.strip_prefix(&f.0).unwrap().to_owned();
    }
    let teams = Teams {
        teams: vec![super::super::Team {
            id: "delivery".into(),
            name: "Delivery".into(),
            members: vec!["Ours".into(), "Aster Vale".into()],
            aliases: BTreeMap::from([("A Vale".into(), "Aster Vale".into())]),
        }],
    };
    let mut prefs = UiPrefs {
        people_existing_meetings: Some(BTreeSet::from(["local/100-1".into()])),
        people_since_ms: Some(2000),
        ..Default::default()
    };
    prefs
        .people_sides
        .insert("aster vale".into(), people::Side::External);
    let tasks = super::super::build_tasks(
        &meetings,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        &Default::default(),
    );
    let companies = Companies::load(&f.0).unwrap();
    let data = query(
        &north.id,
        &companies,
        &meetings,
        &teams,
        &tasks,
        &prefs,
        &people::Affiliations::default(),
    );
    assert_eq!(data.people.len(), 1);
    assert_eq!(data.people[0].name, "Aster Vale");
    assert_eq!(data.meetings.len(), 1);
    assert_eq!(data.meetings[0].id, "101-1");
    assert_eq!(data.decisions.len(), 1);
    assert_eq!(data.decisions[0].1.text, "Use the small prototype");
    assert_eq!(data.open.len(), 2); // Same explicit owner on both source summaries.
    assert_eq!(data.ours.len(), 1);
    let context = data.ask_context(&tasks, &Default::default(), &Default::default());
    assert_eq!(context.included, 1);
    let transcript = std::path::Path::new("meetings")
        .join("101-1")
        .join("english-transcript.md");
    assert!(context.text.contains(transcript.to_str().unwrap()));
    assert_eq!(context.text.matches("Confirm prototype").count(), 1);
    assert!(!context.text.contains("Old Only"));
    assert!(!context.text.contains("100-1"));
    let empty = query(
        "missing",
        &companies,
        &meetings,
        &teams,
        &tasks,
        &prefs,
        &people::Affiliations::default(),
    );
    assert_eq!(
        empty
            .ask_context(&tasks, &Default::default(), &Default::default())
            .included,
        0
    );
    assert!(
        empty.people.is_empty()
            && empty.meetings.is_empty()
            && empty.decisions.is_empty()
            && empty.open.is_empty()
            && empty.ours.is_empty()
    );
}

#[test]
fn company_query_uses_knowledge_base_aliases_for_person_history_and_tasks() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    Companies::link(
        &f.0,
        "Avery Reed",
        LinkIntent::Assign(north.id.clone()),
        None,
    )
    .unwrap();
    for (id, person, at, with_task) in [
        ("100-1", "Avery Reed", 1000, false),
        ("200-1", "Avery R", 2000, true),
    ] {
        let todo = if with_task {
            serde_json::json!([{"id":"followup","task":"Confirm prototype","owner":person}])
        } else {
            serde_json::json!([])
        };
        let dir = f.0.join("meetings").join(id);
        fs::create_dir_all(&dir).unwrap();
        store_io::write(
            &dir.join("english-summary.json"),
            &serde_json::json!({"title":id,"people":[person],"todo":todo}),
        )
        .unwrap();
        store_io::write(
            &dir.join("manifest.json"),
            &serde_json::json!({"created_at_ms":at}),
        )
        .unwrap();
    }
    let (meetings, errors) = super::super::scan_in(&f.0.join("meetings"));
    assert!(errors.is_empty());
    let tasks = super::super::build_tasks(
        &meetings,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        &Default::default(),
    );
    let prefs = UiPrefs {
        people_existing_meetings: Some(BTreeSet::new()),
        people_since_ms: Some(0),
        ..Default::default()
    };
    let affiliations = people::Affiliations::with_roster(
        &Default::default(),
        "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
    );
    let companies = Companies::load(&f.0).unwrap();
    let data = query(
        &north.id,
        &companies,
        &meetings,
        &Teams::default(),
        &tasks,
        &prefs,
        &affiliations,
    );
    assert_eq!(data.people.len(), 1);
    assert_eq!(data.people[0].name, "Avery Reed");
    assert_eq!(
        data.meetings
            .iter()
            .map(|meeting| meeting.id.as_str())
            .collect::<Vec<_>>(),
        ["200-1", "100-1"]
    );
    assert_eq!(data.open.len(), 1);
    assert_eq!(data.open[0].title, "Confirm prototype");
    assert_eq!(data.ours.len(), 1);
}

#[test]
fn company_query_keeps_alias_links_with_canonical_precedence_and_preserves_file() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    let south = f.company("Southwind");
    Companies::link(&f.0, "Avery R", LinkIntent::Assign(north.id.clone()), None).unwrap();
    for (id, person, at) in [("100-1", "Avery Reed", 1000), ("200-1", "Avery R", 2000)] {
        let dir = f.0.join("meetings").join(id);
        fs::create_dir_all(&dir).unwrap();
        store_io::write(
            &dir.join("english-summary.json"),
            &serde_json::json!({"title":id,"people":[person],"todo":[]}),
        )
        .unwrap();
        store_io::write(
            &dir.join("manifest.json"),
            &serde_json::json!({"created_at_ms":at}),
        )
        .unwrap();
    }
    let (meetings, errors) = super::super::scan_in(&f.0.join("meetings"));
    assert!(errors.is_empty());
    let prefs = UiPrefs {
        people_existing_meetings: Some(BTreeSet::new()),
        people_since_ms: Some(0),
        ..Default::default()
    };
    let affiliations = people::Affiliations::with_roster(
        &Default::default(),
        "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R / A. Reed |",
    );
    let companies = Companies::load(&f.0).unwrap();
    let before = companies.clone();
    let data = query(
        &north.id,
        &companies,
        &meetings,
        &Teams::default(),
        &[],
        &prefs,
        &affiliations,
    );
    assert_eq!(data.people.len(), 1);
    assert_eq!(data.people[0].name, "Avery Reed");
    assert_eq!(
        data.meetings
            .iter()
            .map(|meeting| meeting.id.as_str())
            .collect::<Vec<_>>(),
        ["200-1", "100-1"]
    );
    assert_eq!(Companies::load(&f.0).unwrap(), before);

    Companies::link(&f.0, "A. Reed", LinkIntent::Assign(south.id.clone()), None).unwrap();
    let companies = Companies::load(&f.0).unwrap();
    for company_id in [&north.id, &south.id] {
        let data = query(
            company_id,
            &companies,
            &meetings,
            &Teams::default(),
            &[],
            &prefs,
            &affiliations,
        );
        assert!(data.people.is_empty());
    }

    Companies::link(&f.0, "Avery Reed", LinkIntent::Unlink, None).unwrap();
    let companies = Companies::load(&f.0).unwrap();
    let unlinked = query(
        &north.id,
        &companies,
        &meetings,
        &Teams::default(),
        &[],
        &prefs,
        &affiliations,
    );
    assert!(unlinked.people.is_empty());
    assert!(unlinked.meetings.is_empty());

    Companies::link(
        &f.0,
        "Avery Reed",
        LinkIntent::Assign(south.id.clone()),
        None,
    )
    .unwrap();
    let companies = Companies::load(&f.0).unwrap();
    let assigned = query(
        &south.id,
        &companies,
        &meetings,
        &Teams::default(),
        &[],
        &prefs,
        &affiliations,
    );
    assert_eq!(assigned.people.len(), 1);
    assert_eq!(assigned.people[0].name, "Avery Reed");
}

fn write_peer_company_journal(
    root: &Path,
    id: &str,
    name: &str,
) -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
    let peer_root = Fixture::new();
    Companies::save_company(
        &peer_root.0,
        Company {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let store_hash = blake3::hash(b"companies.json").to_hex().to_string();
    let peer_dir = fs::read_dir(peer_root.0.join("state"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().join(&store_hash).is_dir())
        .unwrap();
    let src_folder = peer_dir.path().join(&store_hash);
    let src_file = fs::read_dir(&src_folder)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().extension().is_some_and(|e| e == "json"))
        .unwrap()
        .path();
    let dst_folder = root
        .join("state")
        .join(peer_dir.file_name())
        .join(&store_hash);
    fs::create_dir_all(&dst_folder).unwrap();
    let dst_file = dst_folder.join(src_file.file_name().unwrap());
    fs::copy(&src_file, &dst_file).unwrap();
    fs::copy(
        peer_dir.path().join("graph-format.json"),
        root.join("state")
            .join(peer_dir.file_name())
            .join("graph-format.json"),
    )
    .unwrap();
    (peer_root, dst_file, src_file)
}

#[test]
fn damaged_peer_journal_marks_load_and_migrate_degraded_until_restored() {
    let f = Fixture::new();
    let (_peer_root, path, backup) = write_peer_company_journal(&f.0, "peer-1", "Quarry Works");

    let clean = Companies::load(&f.0).unwrap();
    assert!(!clean.degraded);
    assert!(clean.catalog.records.contains_key("peer-1"));

    fs::write(&path, b"{damaged").unwrap();
    let degraded = Companies::load(&f.0).unwrap();
    assert!(degraded.degraded);
    assert!(!degraded.catalog.records.contains_key("peer-1"));
    let migrated = Companies::migrate(&f.0).unwrap();
    assert!(migrated.degraded);
    assert!(!migrated.catalog.migrated);

    fs::copy(&backup, &path).unwrap();
    let restored = Companies::load(&f.0).unwrap();
    assert!(!restored.degraded);
    assert!(restored.catalog.records.contains_key("peer-1"));
}

#[test]
fn damaged_peer_journal_blocks_saves_and_migrations_until_restored() {
    let f = Fixture::new();
    let (_peer_root, path, backup) = write_peer_company_journal(&f.0, "peer-1", "Quarry Works");
    let local = || Company {
        id: "local-1".into(),
        name: "Lantern Press".into(),
        ..Default::default()
    };
    let store = crate::core::TaskStore::new(f.0.clone());

    fs::write(&path, b"{damaged").unwrap();
    let error = Companies::save_company(&f.0, local()).unwrap_err();
    assert!(error.to_string().contains("Unreadable synced state"));
    let error = store.migrate_legacy_all().unwrap_err();
    assert!(error.to_string().contains("could not be read completely"));
    assert!(store.orgs_snapshot().unwrap().orgs.is_empty());

    fs::copy(&backup, &path).unwrap();
    let saved = Companies::save_company(&f.0, local()).unwrap();
    assert!(saved.catalog.records.contains_key("peer-1"));
    assert!(saved.catalog.records.contains_key("local-1"));
    store.migrate_legacy_all().unwrap();
    assert_eq!(store.orgs_snapshot().unwrap().orgs.len(), 2);
}
