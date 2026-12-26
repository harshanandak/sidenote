//! Idempotent legacy + relay migration into `people/graph.json` in `<=500`-item chunks.
use super::records::*;
use crate::core::orgs::migrate::{MigrationReport, commit_migration, legacy_org_id, read_marker};
use crate::core::{
    TaskStore,
    companies::Companies,
    orgs::{OrgsSnapshot, now, stamped},
    people, relay_preview, store_io, sync_state,
};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde_json::{Value, json};
use std::{collections::BTreeMap, collections::BTreeSet, io};

fn ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn person_id(raw: &str) -> Option<(String, String)> {
    let norm = people::key(raw);
    let hex = (!norm.is_empty()).then(|| blake3::hash(norm.as_bytes()).to_hex())?;
    Some((format!("person-{}", &hex.as_str()[..16]), ws(raw)))
}
fn ui_map(ui: &Value, field: &str) -> BTreeMap<String, String> {
    let Some(obj) = ui.get(field).and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.into())))
        .collect()
}
#[derive(Default)]
struct Plan<'a> {
    out: BTreeMap<String, Value>,
    names: BTreeMap<String, String>,
    primary: BTreeSet<String>,
    stamp: &'a str,
}
impl<'a> Plan<'a> {
    fn person(&mut self, raw: &str) -> Option<String> {
        let (pid, disp) = person_id(raw)?;
        self.names.entry(pid.clone()).or_insert(disp);
        Some(pid)
    }
    fn put<T: GraphPayload>(&mut self, k: Key<T>, p: T) -> io::Result<()> {
        if !self.out.contains_key(&k.name) {
            let reg = Register::new(PERSONAL_WORKSPACE_ID, p);
            self.out.insert(k.name, stamped(&reg, self.stamp)?);
        }
        Ok(())
    }
    fn org(&mut self, pid: &str, oid: String) -> io::Result<()> {
        let mut p = PersonOrg::default();
        (p.org_id, p.authority, p.revision) = (Some(oid), Authority::Migration, "legacy_v1".into());
        self.put(key(&[pid])?, p)
    }
    fn email(&mut self, pid: &str, raw: &str) -> io::Result<()> {
        let norm = raw.trim().to_ascii_lowercase();
        if !norm.is_empty() {
            let mut p = PersonEmail::default();
            (p.address_norm, p.source) = (norm.clone(), "migration".into());
            (p.primary, p.active) = (self.primary.insert(pid.into()), true);
            self.put(hashed_key(pid, &norm)?, p)?;
        }
        Ok(())
    }
    fn add_team(&mut self, t: &crate::core::Team) -> io::Result<()> {
        let name = ws(&t.name);
        if name.is_empty() || t.id.is_empty() || t.id.contains(':') {
            return Ok(());
        }
        let mut tc = TeamCore::default();
        (tc.slug, tc.name) = (people::key(&name).replace(' ', "-"), name);
        self.put(key(&[&t.id])?, tc)?;
        for member in &t.members {
            if let Some(pid) = self.person(member) {
                let mut m = Membership::default();
                (m.role, m.source, m.active) = (MembershipRole::Member, "migration".into(), true);
                self.put(key(&[&t.id, &pid])?, m)?;
            }
        }
        for (alias, target) in &t.aliases {
            let norm = people::key(alias);
            if let Some(pid) = self.person(target)
                && !norm.is_empty()
                && norm != people::key(target)
            {
                let mut a = PersonAlias::default();
                (a.value, a.normalized) = (ws(alias), norm.clone());
                (a.source, a.active) = ("migration".into(), true);
                self.put(hashed_key(&pid, &norm)?, a)?;
            }
        }
        Ok(())
    }
}
fn team_suggestions(teams: &[crate::core::Team]) -> Vec<(String, String)> {
    let mut by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for t in teams {
        let norm = people::key(&t.name);
        if !norm.is_empty() && !t.id.is_empty() && !t.id.contains(':') {
            by_name.entry(norm).or_default().insert(t.id.clone());
        }
    }
    let mut out = Vec::new();
    for ids in by_name.values() {
        let mut it = ids.iter();
        if let Some(first) = it.next() {
            out.extend(it.map(|o| (first.clone(), o.clone())));
        }
    }
    out
}
impl TaskStore {
    pub fn migrate_legacy_graph(&self) -> io::Result<MigrationReport> {
        let mut teams = self.load_teams()?;
        relay_preview::shared::team_ids(&mut teams);
        let suggestions = team_suggestions(&teams.teams);
        let profile = relay_preview::profile(&self.root)?;
        let ui: Value = store_io::read(&self.root.join("local/ui.json"))?;
        let ui_cos = ui_map(&ui, "people_companies");
        let ui_emails = ui_map(&ui, "people_emails");
        let companies = Companies::load(&self.root)?;
        let cur: Store = sync_state::load(&self.root, GRAPH_STORE)?;
        if let Some(m) = read_marker(&cur) {
            let mut r = MigrationReport::from_marker(m);
            r.team_merge_suggestions = suggestions;
            return Ok(r);
        }
        if companies.degraded {
            return Err(store_io::invalid(
                "Companies could not be read completely. Try again after the synced file is repaired.",
            ));
        }
        let capture = serde_json::to_vec(&json!({
            "teams": &teams, "people_sides": &profile.people_sides,
            "people_companies": &ui_cos, "people_emails": &ui_emails,
            "companies_people": &companies.catalog.people,
        }))?;
        let orgs = OrgsSnapshot::load(&self.root)?;
        let mut org_names = BTreeMap::new();
        for (id, r) in &orgs.orgs {
            let canon = orgs.resolve_org_id(id).0;
            for n in std::iter::once(&r.data.name).chain(&r.data.aliases) {
                let k = people::key(n);
                if !k.is_empty() {
                    org_names.entry(k).or_insert_with(|| canon.clone());
                }
            }
        }
        let stamp = now();
        let mut plan = Plan {
            stamp: &stamp,
            ..Default::default()
        };
        for t in &teams.teams {
            plan.add_team(t)?;
        }
        for (raw, side) in &profile.people_sides {
            if let Some(pid) = plan.person(raw) {
                let mut s = PersonSide::default();
                (s.side, s.authority, s.revision) =
                    (Some(*side), Authority::Migration, "legacy_v1".into());
                plan.put(key(&[&pid])?, s)?;
            }
        }
        let mut catalog_people = BTreeSet::new();
        for (raw, link) in &companies.catalog.people {
            if let Some((pid, _)) = person_id(raw) {
                catalog_people.insert(pid.clone());
                if link.company_id.is_some() || link.email.is_some() {
                    plan.person(raw);
                }
                if let Some(cid) = &link.company_id {
                    let mapped = companies.catalog.records.get(cid).map(legacy_org_id);
                    let oid = orgs.resolve_org_id(mapped.as_deref().unwrap_or(cid)).0;
                    if orgs.orgs.contains_key(&oid) {
                        plan.org(&pid, oid)?;
                    }
                }
                if let Some(email) = &link.email {
                    plan.email(&pid, email)?;
                }
            }
        }
        for (raw, co) in &ui_cos {
            if let Some(oid) = org_names.get(&people::key(co))
                && let Some((pid, _)) = person_id(raw)
                && !catalog_people.contains(&pid)
                && let Some(pid) = plan.person(raw)
            {
                plan.org(&pid, oid.clone())?;
            }
        }
        for (raw, email) in &ui_emails {
            if let Some((pid, _)) = person_id(raw)
                && !catalog_people.contains(&pid)
                && let Some(pid) = plan.person(raw)
            {
                plan.email(&pid, email)?;
            }
        }
        for (pid, display_name) in std::mem::take(&mut plan.names) {
            plan.put(key(&[&pid])?, PersonCore::default())?;
            let n = PersonName {
                display_name,
                ..Default::default()
            };
            plan.put(key(&[&pid])?, n)?;
        }
        let target = (GRAPH_STORE, "graph");
        let mut r = commit_migration(&self.root, target, &capture, plan.out, &stamp)?;
        r.team_merge_suggestions = suggestions;
        Ok(r)
    }
    pub fn migrate_legacy_all(&self) -> io::Result<MigrationReport> {
        let orgs = self.migrate_legacy_orgs()?;
        let mut graph = self.migrate_legacy_graph()?;
        (graph.migrated_orgs, graph.returning_legacy_companies) =
            (orgs.migrated_orgs, orgs.returning_legacy_companies);
        Ok(graph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        Team, Teams,
        companies::{Companies, Company},
        graph::records::LINK_STORE,
        orgs::ORGS_STORE,
        orgs::migrate::META_KEY,
        people::Side,
    };
    use serde_json::json;
    use std::{fs, path::Path};

    fn write_device(root: &Path, id: &str) -> io::Result<()> {
        fs::create_dir_all(root)?;
        fs::write(
            root.join("device.json"),
            serde_json::to_vec(&json!({"id": id, "name": format!("dev-{id}")}))?,
        )
    }

    #[test]
    fn interrupted_migration_double_restart_is_idempotent_and_suggests_same_name_teams()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        write_device(root.path(), &"1".repeat(32))?;
        let store = TaskStore::new(root.path().to_path_buf());
        store_io::write(
            &root.path().join("teams.json"),
            &Teams {
                teams: vec![
                    Team {
                        id: "team-alpha".into(),
                        name: "Platform".into(),
                        members: vec!["Avery Reed".into()],
                        aliases: BTreeMap::from([("Av".into(), "Avery Reed".into())]),
                    },
                    Team {
                        id: "team-beta".into(),
                        name: "platform".into(),
                        members: vec!["Sam Patel".into()],
                        aliases: BTreeMap::new(),
                    },
                    Team {
                        id: String::new(),
                        name: "Design".into(),
                        members: vec!["Dana".into()],
                        aliases: BTreeMap::new(),
                    },
                ],
            },
        )?;
        fs::create_dir_all(root.path().join("local"))?;
        fs::write(
            root.path().join("local/ui.json"),
            serde_json::to_vec(&json!({
                "people_sides": {"avery reed": "our_team", "sam patel": "external"},
                "people_companies": {"sam patel": "Northwind", "avery reed": "Northwind"},
                "people_emails": {"avery reed": "old-avery@company.io"},
            }))?,
        )?;
        Companies::save_company(
            root.path(),
            Company {
                id: "nw-1".into(),
                name: "Northwind".into(),
                domain: Some("northwind.io".into()),
                notes: None,
                aliases: vec![],
            },
        )?;
        Companies::migrate(root.path())?;
        Companies::link(
            root.path(),
            "Avery Reed",
            crate::core::companies::LinkIntent::Unlink,
            Some("new-avery@company.io".into()),
        )?;

        let (avery_id, _) = person_id("Avery Reed").unwrap();
        store.update_graph(key::<PersonName>(&[&avery_id])?, |n| {
            n.display_name = "Avery Custom".into();
            n.locked = true;
        })?;

        let first = store.migrate_legacy_all()?;
        assert_eq!(first.migrated_orgs, 1);
        assert!(first.migrated_registers > 0);
        assert_eq!(first.skipped_existing, 1);
        assert_eq!(
            first.team_merge_suggestions,
            vec![("team-alpha".into(), "team-beta".into())]
        );

        let snap = store.graph_snapshot()?;
        assert!(snap.problems.is_empty());
        assert_eq!(snap.teams.len(), 3);
        assert!(snap.teams.contains_key("team-alpha"));
        assert!(snap.teams.contains_key("team-beta"));
        assert_eq!(
            snap.person_names[&avery_id].data.display_name,
            "Avery Custom"
        );
        assert!(snap.person_names[&avery_id].data.locked);
        assert_eq!(snap.person_sides[&avery_id].data.side, Some(Side::OurTeam));
        assert!(!snap.person_orgs.contains_key(&avery_id));
        let avery_prefix = format!("{avery_id}:");
        let avery_emails: Vec<_> = snap
            .person_emails
            .iter()
            .filter(|(k, _)| k.starts_with(&avery_prefix))
            .map(|(_, e)| e.data.address_norm.as_str())
            .collect();
        assert_eq!(avery_emails, vec!["new-avery@company.io"]);
        let (sam_id, _) = person_id("Sam Patel").unwrap();
        assert_eq!(
            snap.person_orgs[&sam_id].data.org_id.as_deref(),
            Some("nw-1")
        );

        sync_state::update::<Store>(root.path(), GRAPH_STORE, |s| {
            s.remove(META_KEY);
        })?;
        let restart = store.migrate_legacy_graph()?;
        assert_eq!(restart.migrated_registers, 0);
        assert!(restart.skipped_existing >= snap.people.len());

        let done_again = store.migrate_legacy_graph()?;
        assert_eq!(done_again.migrated_registers, 0);
        assert_eq!(done_again.skipped_existing, 0);
        Ok(())
    }

    #[test]
    fn unmigrated_ui_and_people_json_companies_initialize_before_org_and_graph_migration()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        write_device(root.path(), &"4".repeat(32))?;
        fs::create_dir_all(root.path().join("local"))?;
        fs::write(
            root.path().join("local/ui.json"),
            serde_json::to_vec(&json!({
                "people_companies": {"sam patel": "Contoso"},
                "people_emails": {"sam patel": "sam@contoso.io"},
            }))?,
        )?;
        let store = TaskStore::new(root.path().to_path_buf());
        let report = store.migrate_legacy_all()?;
        assert_eq!(report.migrated_orgs, 1);
        let orgs = store.orgs_snapshot()?;
        assert_eq!(orgs.orgs.len(), 1);
        let contoso_id = orgs.orgs.keys().next().unwrap().clone();
        assert_eq!(orgs.orgs[&contoso_id].data.name, "Contoso");
        let snap = store.graph_snapshot()?;
        let (sam_id, _) = person_id("Sam Patel").unwrap();
        assert_eq!(
            snap.person_orgs[&sam_id].data.org_id.as_deref(),
            Some(contoso_id.as_str())
        );
        Ok(())
    }

    #[test]
    fn relay_domains_and_folder_shared_support_new_flat_stores() -> io::Result<()> {
        assert_eq!(
            relay_preview::shared::domain(GRAPH_STORE).as_deref(),
            Some("people_graph")
        );
        assert_eq!(
            relay_preview::shared::domain(LINK_STORE).as_deref(),
            Some("meeting_links")
        );
        assert_eq!(
            relay_preview::shared::domain(ORGS_STORE).as_deref(),
            Some("organizations")
        );
        for store in [GRAPH_STORE, LINK_STORE, ORGS_STORE] {
            assert_eq!(relay_preview::shared::defaults(store)?, json!({}));
        }
        let root = tempfile::tempdir()?;
        write_device(root.path(), &"2".repeat(32))?;
        let ts = TaskStore::new(root.path().to_path_buf());
        ts.update_org("o1", |o| o.name = "Acme".into())?;
        let shared = sync_state::folder_shared(root.path(), ORGS_STORE)?;
        assert_eq!(shared["org:o1"]["name"], json!("Acme"));
        Ok(())
    }

    #[cfg(all(windows, feature = "dev"))]
    #[test]
    fn relay_active_migration_reads_relay_merged_teams_and_sides() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        write_device(root.path(), &"3".repeat(32))?;
        let ts = TaskStore::new(root.path().to_path_buf());
        ts.save_teams(&Teams {
            teams: vec![Team {
                id: "relay-t1".into(),
                name: "Relay Core".into(),
                members: vec!["Kai".into()],
                aliases: BTreeMap::new(),
            }],
        })?;
        fs::create_dir_all(root.path().join("local"))?;
        fs::write(
            root.path().join("local/ui.json"),
            serde_json::to_vec(&json!({"people_sides": {"kai": "our_team"}}))?,
        )?;
        let (mina_id, _) = person_id("Mina").unwrap();
        ts.update_graph(key::<PersonSide>(&[&mina_id])?, |s| {
            s.side = Some(Side::External);
        })?;
        ts.update_graph(key::<PersonNotes>(&[&mina_id])?, |n| {
            n.notes = String::new();
        })?;
        let mut settings = relay_preview::Settings::load(root.path())?;
        settings.enabled = true;
        settings.save(root.path())?;

        let report = ts.migrate_legacy_all()?;
        assert!(report.migrated_registers > 0);
        let snap = ts.graph_snapshot()?;
        assert!(snap.problems.is_empty());
        assert!(snap.teams.contains_key("relay-t1"));
        let (kai_id, _) = person_id("Kai").unwrap();
        assert_eq!(snap.person_sides[&kai_id].data.side, Some(Side::OurTeam));
        assert_eq!(snap.person_sides[&mina_id].data.side, Some(Side::External));
        assert_eq!(snap.person_sides[&mina_id].data.revision, "");
        assert_eq!(snap.person_notes[&mina_id].data.notes, "");
        ts.update_org("org-a", |o| o.name = "Alpha".into())?;
        ts.update_org("org-b", |o| o.name = "Beta".into())?;
        let op_id = ts.merge_orgs("org-a", "org-b")?;
        ts.undo_org_merge(&op_id)?;
        assert_eq!(
            ts.orgs_snapshot()?.resolve_org_id("org-a"),
            ("org-a".into(), false)
        );
        sync_state::update_checked(root.path(), GRAPH_STORE, |s: &mut Store| {
            s.remove(&format!("{}{mina_id}", PersonNotes::PREFIX));
            Ok(())
        })?;
        assert!(!ts.graph_snapshot()?.person_notes.contains_key(&mina_id));
        relay_preview::disconnect(root.path())?;
        Ok(())
    }

    #[cfg(all(windows, feature = "dev"))]
    #[test]
    fn already_enabled_relay_imports_newly_registered_graph_and_org_stores() -> io::Result<()> {
        #[derive(Default, serde::Serialize, serde::Deserialize)]
        struct LegacyManifest {
            version: u32,
            files: BTreeMap<String, String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            baseline: Option<Value>,
        }
        let root = tempfile::tempdir()?;
        write_device(root.path(), &"5".repeat(32))?;
        let mut settings = relay_preview::Settings::load(root.path())?;
        settings.enabled = true;
        settings.save(root.path())?;
        let saved = relay_preview::Settings::load(root.path())?;
        let old_dir = root
            .path()
            .join("local/relay/shared-backups")
            .join(&saved.shared_backup);
        let mut manifest: LegacyManifest = store_io::read(&old_dir.join("manifest.json"))?;
        if let Some(base) = manifest.baseline.as_mut().and_then(Value::as_object_mut) {
            for store in [GRAPH_STORE, LINK_STORE, ORGS_STORE] {
                base.remove(store);
            }
        }
        let manifest_bytes = serde_json::to_vec(&manifest)?;
        let legacy_receipt = blake3::hash(&manifest_bytes).to_hex().to_string();
        let legacy_dir = root
            .path()
            .join("local/relay/shared-backups")
            .join(&legacy_receipt);
        fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
            fs::create_dir_all(to)?;
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                let dst = to.join(entry.file_name());
                if entry.file_type()?.is_dir() {
                    copy_dir(&entry.path(), &dst)?;
                } else {
                    fs::copy(entry.path(), dst)?;
                }
            }
            Ok(())
        }
        copy_dir(&old_dir, &legacy_dir)?;
        fs::write(legacy_dir.join("manifest.json"), &manifest_bytes)?;
        relay_preview::disconnect(root.path())?;
        let mut off = saved.clone();
        off.enabled = false;
        store_io::write(&root.path().join("local/relay/settings.json"), &off)?;

        let ts = TaskStore::new(root.path().to_path_buf());
        ts.update_org("pre-org", |o| o.name = "PreUpgrade Co".into())?;
        ts.update_graph(key::<PersonName>(&["pre-p1"])?, |n| {
            n.display_name = "PreUpgrade Person".into();
        })?;

        let mut upgraded = saved;
        upgraded.shared_backup = legacy_receipt.clone();
        store_io::write(&root.path().join("local/relay/settings.json"), &upgraded)?;

        assert_eq!(
            ts.orgs_snapshot()?.orgs["pre-org"].data.name,
            "PreUpgrade Co"
        );
        assert_eq!(
            ts.graph_snapshot()?.person_names["pre-p1"]
                .data
                .display_name,
            "PreUpgrade Person"
        );
        let refreshed = relay_preview::Settings::load(root.path())?;
        assert_ne!(refreshed.shared_backup, legacy_receipt);
        relay_preview::disconnect(root.path())?;
        Ok(())
    }
}
