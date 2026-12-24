use super::*;
use serde::Serialize;
use std::{fs, io};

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

fn copy_company_state(from: &Path, to: &Path) {
    let store_hash = blake3::hash(b"companies.json").to_hex().to_string();
    let state = from.join("state");
    if !state.try_exists().unwrap() {
        return;
    }
    for device in fs::read_dir(state).unwrap().filter_map(Result::ok) {
        let target_device = to.join("state").join(device.file_name());
        if device
            .path()
            .join("graph-format.json")
            .try_exists()
            .unwrap()
        {
            fs::create_dir_all(&target_device).unwrap();
            fs::copy(
                device.path().join("graph-format.json"),
                target_device.join("graph-format.json"),
            )
            .unwrap();
        }
        let source = device.path().join(&store_hash);
        if !source.try_exists().unwrap() {
            continue;
        }
        let target = target_device.join(&store_hash);
        fs::create_dir_all(&target).unwrap();
        for entry in fs::read_dir(source).unwrap().filter_map(Result::ok) {
            if entry.path().extension().is_some_and(|e| e == "json") {
                fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
            }
        }
    }
}

fn shared_company_roots() -> (Fixture, Fixture, Company) {
    let base = Fixture::new();
    let company = base.company("Northwind");
    let a = Fixture::new();
    let b = Fixture::new();
    copy_company_state(&base.0, &a.0);
    copy_company_state(&base.0, &b.0);
    (a, b, company)
}

fn merged_company_root(first: &Fixture, second: &Fixture) -> Fixture {
    let merged = Fixture::new();
    copy_company_state(&first.0, &merged.0);
    copy_company_state(&second.0, &merged.0);
    merged
}

#[derive(Serialize)]
struct TestChange {
    key: Vec<String>,
    at: u64,
    value: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct TestJournal {
    version: u32,
    device: String,
    id: String,
    store: String,
    changes: Vec<TestChange>,
    sources: BTreeSet<String>,
    checksum: String,
}

fn write_company_journal(root: &Path, changes: Vec<TestChange>) -> std::path::PathBuf {
    let device = "d".repeat(32);
    let id = "e".repeat(32);
    let sources = BTreeSet::new();
    let checksum_input = (
        2u32,
        device.as_str(),
        id.as_str(),
        STORE,
        &changes,
        &sources,
    );
    let checksum = blake3::hash(&serde_json::to_vec(&checksum_input).unwrap())
        .to_hex()
        .to_string();
    let journal = TestJournal {
        version: 2,
        device: device.clone(),
        id: id.clone(),
        store: STORE.into(),
        changes,
        sources,
        checksum,
    };
    let path = root
        .join("state")
        .join(device)
        .join(blake3::hash(STORE.as_bytes()).to_hex().to_string())
        .join(format!("{id}.json"));
    store_io::publish(&path, &serde_json::to_vec(&journal).unwrap()).unwrap();
    path
}

fn file_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    out
}

fn company_journal_file_count(root: &Path) -> usize {
    let store_hash = blake3::hash(STORE.as_bytes()).to_hex().to_string();
    let state = root.join("state");
    if !state.try_exists().unwrap() {
        return 0;
    }
    fs::read_dir(state)
        .unwrap()
        .filter_map(Result::ok)
        .map(|device| {
            let folder = device.path().join(&store_hash);
            fs::read_dir(folder)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter(|entry| entry.path().extension().is_some_and(|e| e == "json"))
                        .count()
                })
                .unwrap_or(0)
        })
        .sum()
}

#[test]
fn concurrent_person_links_and_emails_survive_in_either_merge_order() {
    let (a, b, company) = shared_company_roots();
    Companies::link(
        &a.0,
        "Aster Vale",
        LinkIntent::Assign(company.id.clone()),
        Some("aster@example.test".into()),
    )
    .unwrap();
    Companies::link(
        &b.0,
        "Briar West",
        LinkIntent::Assign(company.id.clone()),
        Some("briar@example.test".into()),
    )
    .unwrap();
    for (first, second) in [(&a, &b), (&b, &a)] {
        let merged = merged_company_root(first, second);
        let loaded = Companies::load(&merged.0).unwrap();
        for (person, email) in [
            ("aster vale", "aster@example.test"),
            ("briar west", "briar@example.test"),
        ] {
            let link = loaded.catalog.people.get(person).unwrap();
            assert_eq!(link.company_id.as_deref(), Some(company.id.as_str()));
            assert_eq!(link.email.as_deref(), Some(email));
        }
    }
}

#[test]
fn concurrent_migrations_keep_every_linked_company() {
    let a = Fixture::new();
    let b = Fixture::new();
    for (root, person, email) in [
        (&a, "aster vale", "aster@example.test"),
        (&b, "briar west", "briar@example.test"),
    ] {
        fs::write(
            root.0.join("local/ui.json"),
            serde_json::to_vec(&serde_json::json!({
                "people_companies": BTreeMap::from([(person, "Northwind")]),
                "people_emails": BTreeMap::from([(person, email)]),
            }))
            .unwrap(),
        )
        .unwrap();
        Companies::migrate(&root.0).unwrap();
    }
    let merged = merged_company_root(&a, &b);
    let loaded = Companies::load(&merged.0).unwrap();
    assert_eq!(loaded.catalog.records.len(), 2);
    for person in ["aster vale", "briar west"] {
        let company = loaded
            .catalog
            .people
            .get(person)
            .and_then(|link| link.company_id.as_deref())
            .unwrap();
        assert!(loaded.catalog.records.contains_key(company));
    }
}

#[test]
fn older_app_save_does_not_tombstone_item_entries() {
    let f = Fixture::new();
    let company = f.company("Northwind");
    Companies::link(
        &f.0,
        "Aster Vale",
        LinkIntent::Assign(company.id.clone()),
        Some("aster@example.test".into()),
    )
    .unwrap();
    let before = Companies::load(&f.0).unwrap();
    let before_versions = sync_state::settle_versions(&f.0, STORE).unwrap();
    let aster_key = vec!["links".to_string(), "aster vale".to_string()];
    let company_key = vec!["companies".to_string(), company.id.clone()];
    let bare_links = vec!["links".to_string()];
    let bare_companies = vec!["companies".to_string()];
    assert!(before.links.contains_key("aster vale"));
    assert!(before.companies.contains_key(&company.id));
    assert!(before_versions.contains_key(&aster_key));
    assert!(before_versions.contains_key(&company_key));

    let next_at = before_versions
        .values()
        .filter_map(|v| serde_json::from_str::<serde_json::Value>(v).ok())
        .filter_map(|v| v.get(0).and_then(serde_json::Value::as_u64))
        .max()
        .unwrap_or(0)
        + 1;
    let mut old_catalog = before.catalog.clone();
    old_catalog.records.insert(
        "old-only".into(),
        Company {
            id: "old-only".into(),
            name: "Older App Company".into(),
            ..Default::default()
        },
    );
    write_company_journal(
        &f.0,
        vec![
            TestChange {
                key: vec!["catalog".into()],
                at: next_at,
                value: Some(serde_json::to_value(&old_catalog).unwrap()),
            },
            TestChange {
                key: bare_links.clone(),
                at: next_at,
                value: None,
            },
            TestChange {
                key: bare_companies.clone(),
                at: next_at,
                value: None,
            },
        ],
    );

    let after_versions = sync_state::settle_versions(&f.0, STORE).unwrap();
    let null_hash = blake3::hash(b"null").to_hex().to_string();
    assert_eq!(
        after_versions.get(&aster_key),
        before_versions.get(&aster_key)
    );
    assert_eq!(
        after_versions.get(&company_key),
        before_versions.get(&company_key)
    );
    for key in [&bare_links, &bare_companies] {
        let entry: serde_json::Value =
            serde_json::from_str(after_versions.get(key).unwrap()).unwrap();
        assert_eq!(
            entry.get(2).and_then(serde_json::Value::as_str),
            Some(null_hash.as_str())
        );
    }

    let after = Companies::load(&f.0).unwrap();
    assert!(!after.degraded);
    assert_eq!(after.links, before.links);
    assert_eq!(after.companies, before.companies);
    assert_eq!(
        after.catalog.people["aster vale"].email.as_deref(),
        Some("aster@example.test")
    );
    assert!(after.catalog.records.contains_key("old-only"));

    Companies::link(
        &f.0,
        "Briar West",
        LinkIntent::Assign("old-only".into()),
        Some("briar@example.test".into()),
    )
    .unwrap();
    let after_new_save = Companies::load(&f.0).unwrap();
    assert!(!after_new_save.degraded);
    assert_eq!(
        after_new_save.catalog.people["aster vale"].email.as_deref(),
        Some("aster@example.test")
    );
    assert_eq!(
        after_new_save.catalog.people["briar west"]
            .company_id
            .as_deref(),
        Some("old-only")
    );
    assert_eq!(
        after_new_save.catalog.people["briar west"].email.as_deref(),
        Some("briar@example.test")
    );

    let own = super::super::DeviceSettings::load_in(&f.0).unwrap().id;
    sync_state::compact_store_for_test(&f.0, STORE, &own, true).unwrap();
    let after_compact = Companies::load(&f.0).unwrap();
    assert!(!after_compact.degraded);
    assert_eq!(after_compact, after_new_save);
}

#[test]
fn unlink_and_email_clear_survive_an_unrelated_offline_save() {
    let base = Fixture::new();
    let company = base.company("Northwind");
    for person in ["Aster Vale", "Briar West"] {
        Companies::link(
            &base.0,
            person,
            LinkIntent::Assign(company.id.clone()),
            Some(format!(
                "{}@example.test",
                people::key(person).replace(' ', ".")
            )),
        )
        .unwrap();
    }
    let a = Fixture::new();
    let b = Fixture::new();
    copy_company_state(&base.0, &a.0);
    copy_company_state(&base.0, &b.0);

    let link_keys = [
        vec!["links".to_string(), "aster vale".to_string()],
        vec!["links".to_string(), "briar west".to_string()],
    ];
    let before_versions = sync_state::settle_versions(&b.0, STORE).unwrap();
    Companies::link(&a.0, "Aster Vale", LinkIntent::Unlink, None).unwrap();
    Companies::link(&a.0, "Briar West", LinkIntent::Keep, None).unwrap();
    Companies::save_company(
        &b.0,
        Company {
            name: "Lumen".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let after_versions = sync_state::settle_versions(&b.0, STORE).unwrap();
    for key in &link_keys {
        assert_eq!(before_versions.get(key), after_versions.get(key));
    }

    let merged = merged_company_root(&a, &b);
    let loaded = Companies::load(&merged.0).unwrap();
    let aster = &loaded.catalog.people["aster vale"];
    assert!(aster.explicitly_unlinked);
    assert_eq!(aster.company_id, None);
    assert_eq!(aster.email, None);
    let briar = &loaded.catalog.people["briar west"];
    assert_eq!(briar.company_id.as_deref(), Some(company.id.as_str()));
    assert_eq!(briar.email, None);
    assert!(loaded.find("Lumen").is_some());
}

#[test]
fn damaged_or_unknown_entries_degrade_load_and_block_save_without_rewriting() {
    let f = Fixture::new();
    sync_state::prepare(&f.0, STORE).unwrap();
    let path = write_company_journal(
        &f.0,
        vec![
            TestChange {
                key: vec!["links".into(), "good person".into()],
                at: 1,
                value: Some(serde_json::json!({
                    "company_id": null,
                    "email": "good@example.test"
                })),
            },
            TestChange {
                key: vec!["links".into(), "damaged person".into()],
                at: 2,
                value: Some(serde_json::json!("broken")),
            },
            TestChange {
                key: vec!["links".into(), "future person".into()],
                at: 3,
                value: Some(serde_json::json!({
                    "company_id": null,
                    "email": "future@example.test",
                    "future": true
                })),
            },
            TestChange {
                key: vec!["companies".into(), "future-company".into()],
                at: 4,
                value: Some(serde_json::json!({
                    "id": "future-company",
                    "name": "Future Company",
                    "future": true
                })),
            },
        ],
    );
    let loaded = Companies::load(&f.0).unwrap();
    assert!(loaded.degraded);
    assert_eq!(loaded.links.len(), 1);
    assert!(loaded.companies.is_empty());
    assert_eq!(
        loaded.catalog.people["good person"].email.as_deref(),
        Some("good@example.test")
    );
    assert!(!loaded.catalog.people.contains_key("damaged person"));
    assert!(!loaded.catalog.people.contains_key("future person"));

    let before_tree = file_tree(&f.0);
    let before_bytes = fs::read(&path).unwrap();
    let error = Companies::save_company(
        &f.0,
        Company {
            name: "Should Not Save".into(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("Unreadable synced state"));
    assert_eq!(file_tree(&f.0), before_tree);
    assert_eq!(fs::read(&path).unwrap(), before_bytes);
}

#[test]
fn removing_a_company_writes_a_removal_marker() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    let lumen = f.company("Lumen");
    Companies::merge(&f.0, &north.id, &lumen.id).unwrap();
    let loaded = Companies::load(&f.0).unwrap();
    assert_eq!(loaded.companies.get(&north.id), Some(&None));
    assert!(!loaded.catalog.records.contains_key(&north.id));
    assert!(loaded.catalog.records.contains_key(&lumen.id));
}

#[test]
fn stale_edit_after_removal_writes_nothing_and_leaves_the_company_gone() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    let mut normal = north.clone();
    normal.notes = Some("Current edit".into());
    Companies::save_company(&f.0, normal).unwrap();
    Companies::save(&f.0, |file| {
        file.catalog.records.remove(&north.id);
        Ok(())
    })
    .unwrap();
    let before_error = file_tree(&f.0);

    let mut stale = north.clone();
    stale.notes = Some("Stale edit".into());
    for result in [
        Companies::save_company(&f.0, stale.clone()),
        Companies::edit_company(&f.0, stale),
    ] {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            error.to_string(),
            "This company was removed. Your typed text is still here."
        );
    }
    assert_eq!(file_tree(&f.0), before_error);
    let fresh = Companies::load(&f.0).unwrap();
    assert!(!fresh.catalog.records.contains_key(&north.id));
    assert_eq!(fresh.companies.get(&north.id), Some(&None));
}

#[test]
fn edit_company_rejects_an_id_that_never_existed() {
    let f = Fixture::new();
    let error = Companies::edit_company(
        &f.0,
        Company {
            id: "missing".into(),
            name: "Northwind".into(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        error.to_string(),
        "This company was removed. Your typed text is still here."
    );
}

#[test]
fn edit_of_merged_company_follows_the_redirect_to_the_survivor() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    let lumen = f.company("Lumen");
    Companies::merge(&f.0, &north.id, &lumen.id).unwrap();
    let merged = Companies::load(&f.0).unwrap();
    let mut edit = merged.catalog.records[&lumen.id].clone();
    edit.id = north.id.clone();
    edit.notes = Some("Edited after merge".into());

    let saved = Companies::save_company(&f.0, edit).unwrap();
    assert!(!saved.catalog.records.contains_key(&north.id));
    assert_eq!(
        saved.catalog.records[&lumen.id].notes.as_deref(),
        Some("Edited after merge")
    );
}

#[test]
fn concurrent_merge_survives_a_later_unrelated_save_in_either_order() {
    let base = Fixture::new();
    let north = base.company("Northwind");
    let lumen = base.company("Lumen");
    let a = Fixture::new();
    let b = Fixture::new();
    copy_company_state(&base.0, &a.0);
    copy_company_state(&base.0, &b.0);

    Companies::merge(&a.0, &north.id, &lumen.id).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let other = Companies::save_company(
        &b.0,
        Company {
            name: "Solstice".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let other_id = other.find("Solstice").unwrap().id.clone();

    for (first, second) in [(&a, &b), (&b, &a)] {
        let merged = merged_company_root(first, second);
        let loaded = Companies::load(&merged.0).unwrap();
        assert!(!loaded.degraded);
        assert_eq!(loaded.companies.get(&north.id), Some(&None));
        assert!(!loaded.catalog.records.contains_key(&north.id));
        let merged_lumen = loaded.catalog.records.get(&lumen.id).unwrap();
        assert!(
            merged_lumen
                .aliases
                .iter()
                .any(|alias| alias == "Northwind")
        );
        assert!(loaded.catalog.records.contains_key(&other_id));
    }
}

#[test]
fn concurrent_merge_and_new_link_resolve_to_target_and_survive_another_save() {
    let base = Fixture::new();
    let north = base.company("Northwind");
    let lumen = base.company("Lumen");
    let a = Fixture::new();
    let b = Fixture::new();
    copy_company_state(&base.0, &a.0);
    copy_company_state(&base.0, &b.0);

    Companies::merge(&a.0, &north.id, &lumen.id).unwrap();
    Companies::link(
        &b.0,
        "Aster Vale",
        LinkIntent::Assign(north.id.clone()),
        Some("aster@example.test".into()),
    )
    .unwrap();

    for (first, second) in [(&a, &b), (&b, &a)] {
        let merged = merged_company_root(first, second);
        let loaded = Companies::load(&merged.0).unwrap();
        assert!(!loaded.degraded);
        assert_eq!(
            loaded.catalog.people["aster vale"].company_id.as_deref(),
            Some(lumen.id.as_str())
        );
        assert_eq!(
            loaded.catalog.people["aster vale"].email.as_deref(),
            Some("aster@example.test")
        );
        Companies::save_company(
            &merged.0,
            Company {
                name: "Solstice".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let reloaded = Companies::load(&merged.0).unwrap();
        assert_eq!(
            reloaded.catalog.people["aster vale"].company_id.as_deref(),
            Some(lumen.id.as_str())
        );
        assert_eq!(
            reloaded.catalog.people["aster vale"].email.as_deref(),
            Some("aster@example.test")
        );
    }
}

#[test]
fn merge_chain_follows_to_live_company() {
    let f = Fixture::new();
    let a = f.company("Alpha");
    let b = f.company("Beta");
    let c = f.company("Gamma");
    Companies::merge(&f.0, &a.id, &b.id).unwrap();
    Companies::merge(&f.0, &b.id, &c.id).unwrap();
    let next_at = sync_state::settle_versions(&f.0, STORE)
        .unwrap()
        .values()
        .filter_map(|v| serde_json::from_str::<serde_json::Value>(v).ok())
        .filter_map(|v| v.get(0).and_then(serde_json::Value::as_u64))
        .max()
        .unwrap_or(0)
        + 1;
    write_company_journal(
        &f.0,
        vec![TestChange {
            key: vec!["links".into(), "aster vale".into()],
            at: next_at,
            value: Some(serde_json::json!({
                "company_id": a.id,
                "email": "aster@example.test"
            })),
        }],
    );
    let loaded = Companies::load(&f.0).unwrap();
    assert!(!loaded.degraded);
    assert_eq!(
        loaded.catalog.people["aster vale"].company_id.as_deref(),
        Some(c.id.as_str())
    );
}

#[test]
fn merge_cycle_stops_without_hanging() {
    let f = Fixture::new();
    write_company_journal(
        &f.0,
        vec![
            TestChange {
                key: vec!["merges".into(), "alpha".into()],
                at: 1,
                value: Some(serde_json::json!("beta")),
            },
            TestChange {
                key: vec!["merges".into(), "beta".into()],
                at: 1,
                value: Some(serde_json::json!("alpha")),
            },
            TestChange {
                key: vec!["links".into(), "aster vale".into()],
                at: 1,
                value: Some(serde_json::json!({
                    "company_id": "alpha",
                    "email": "aster@example.test"
                })),
            },
        ],
    );
    let loaded = Companies::load(&f.0).unwrap();
    assert!(!loaded.degraded);
    assert_eq!(
        loaded.catalog.people["aster vale"].company_id.as_deref(),
        Some("alpha")
    );
}

#[test]
fn merge_then_undo_keeps_people_on_restored_company() {
    let f = Fixture::new();
    let north = f.company("Northwind");
    let lumen = f.company("Lumen");
    Companies::link(
        &f.0,
        "Aster Vale",
        LinkIntent::Assign(north.id.clone()),
        Some("aster@example.test".into()),
    )
    .unwrap();
    Companies::merge(&f.0, &north.id, &lumen.id).unwrap();
    let merged = Companies::load(&f.0).unwrap();
    assert_eq!(
        merged.catalog.people["aster vale"].company_id.as_deref(),
        Some(lumen.id.as_str())
    );
    Companies::undo(&f.0).unwrap();
    let undone = Companies::load(&f.0).unwrap();
    assert!(undone.catalog.records.contains_key(&north.id));
    assert_eq!(
        undone.catalog.people["aster vale"].company_id.as_deref(),
        Some(north.id.as_str())
    );
}

#[test]
fn removing_a_catalog_only_company_beats_an_older_per_item_edit() {
    let base = Fixture::new();
    let north = Company {
        id: "northwind".into(),
        name: "Northwind".into(),
        ..Default::default()
    };
    let lumen = Company {
        id: "lumen".into(),
        name: "Lumen".into(),
        ..Default::default()
    };
    let mut catalog = Catalog::default();
    catalog.records.insert(north.id.clone(), north.clone());
    catalog.records.insert(lumen.id.clone(), lumen.clone());
    write_company_journal(
        &base.0,
        vec![TestChange {
            key: vec!["catalog".into()],
            at: 1,
            value: Some(serde_json::to_value(&catalog).unwrap()),
        }],
    );

    let a = Fixture::new();
    let b = Fixture::new();
    copy_company_state(&base.0, &a.0);
    copy_company_state(&base.0, &b.0);
    assert!(
        !sync_state::settle_versions(&a.0, STORE)
            .unwrap()
            .contains_key(&vec!["companies".to_string(), north.id.clone()])
    );

    let mut edited = north.clone();
    edited.notes = Some("Edited offline".into());
    Companies::save_company(&b.0, edited).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    Companies::merge(&a.0, &north.id, &lumen.id).unwrap();

    for (first, second) in [(&a, &b), (&b, &a)] {
        let merged = merged_company_root(first, second);
        let loaded = Companies::load(&merged.0).unwrap();
        assert!(!loaded.degraded);
        assert_eq!(loaded.companies.get(&north.id), Some(&None));
        assert!(!loaded.catalog.records.contains_key(&north.id));
        assert!(loaded.catalog.records.contains_key(&lumen.id));
    }
}

#[test]
fn loading_then_saving_without_change_writes_nothing() {
    let f = Fixture::new();
    let company = f.company("Northwind");
    Companies::link(
        &f.0,
        "Aster Vale",
        LinkIntent::Assign(company.id.clone()),
        Some("aster@example.test".into()),
    )
    .unwrap();
    let before_count = company_journal_file_count(&f.0);
    let before_versions = sync_state::settle_versions(&f.0, STORE).unwrap();
    Companies::save(&f.0, |_| Ok(())).unwrap();
    assert_eq!(company_journal_file_count(&f.0), before_count);
    assert_eq!(
        sync_state::settle_versions(&f.0, STORE).unwrap(),
        before_versions
    );
}

#[test]
fn compaction_keeps_item_entries_and_the_same_loaded_result() {
    let f = Fixture::new();
    let company = f.company("Northwind");
    for person in ["Aster Vale", "Briar West"] {
        Companies::link(
            &f.0,
            person,
            LinkIntent::Assign(company.id.clone()),
            Some(format!(
                "{}@example.test",
                people::key(person).replace(' ', ".")
            )),
        )
        .unwrap();
    }
    let before = Companies::load(&f.0).unwrap();
    let before_count = company_journal_file_count(&f.0);
    let own = super::super::DeviceSettings::load_in(&f.0).unwrap().id;
    sync_state::compact_store_for_test(&f.0, STORE, &own, true).unwrap();
    let after = Companies::load(&f.0).unwrap();
    assert_eq!(after, before);
    assert!(company_journal_file_count(&f.0) < before_count);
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
    Companies::create_company(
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
    let error = Companies::create_company(&f.0, local()).unwrap_err();
    assert!(error.to_string().contains("Unreadable synced state"));
    let stale_peer = Company {
        id: "peer-1".into(),
        name: "Quarry Works".into(),
        ..Default::default()
    };
    let error = Companies::save_company(&f.0, stale_peer).unwrap_err();
    assert!(error.to_string().contains("Unreadable synced state"));
    assert_ne!(
        error.to_string(),
        "This company was removed. Your typed text is still here."
    );
    let error = store.migrate_legacy_all().unwrap_err();
    assert!(error.to_string().contains("could not be read completely"));
    assert!(store.orgs_snapshot().unwrap().orgs.is_empty());

    fs::copy(&backup, &path).unwrap();
    let saved = Companies::create_company(&f.0, local()).unwrap();
    assert!(saved.catalog.records.contains_key("peer-1"));
    assert!(saved.catalog.records.contains_key("local-1"));
    store.migrate_legacy_all().unwrap();
    assert_eq!(store.orgs_snapshot().unwrap().orgs.len(), 2);
}
