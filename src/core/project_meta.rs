//! Split project metadata registers. Each facet is one independent projects.json key.
use super::{Projects, TaskStore, areas::Status, store_io, sync_state};
use meetings_domain::{PERSONAL_WORKSPACE_ID, entity::Register};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeMap, collections::BTreeSet, io, path::Path};

const CORE_PREFIX: &str = "project_core:";
const INSTRUCTIONS_PREFIX: &str = "project_instructions:";
const PIN_PREFIX: &str = "project_pin:";
const PROBLEM: &str = "Could not read project metadata";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectCore {
    pub project_id: String,
    pub description: String,
    #[serde(default)]
    pub org_id: Option<String>,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(default)]
    pub lead_person_id: Option<String>,
    #[serde(default)]
    pub member_person_ids: BTreeSet<String>,
    #[serde(default)]
    pub color_token: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectInstructions {
    pub project_id: String,
    pub instructions: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectPin {
    pub project_id: String,
    pub pinned: bool,
    #[serde(default)]
    pub pin_order: Option<i64>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectMeta {
    pub core: Option<Register<ProjectCore>>,
    pub instructions: Option<Register<ProjectInstructions>>,
    pub pin: Option<Register<ProjectPin>>,
}

fn invalid(message: &str) -> io::Error {
    store_io::invalid(message)
}

fn validate_project_id(project_id: &str) -> io::Result<()> {
    if project_id.is_empty() {
        return Err(invalid("Project metadata needs a nonempty project id"));
    }
    Ok(())
}

fn validate_core(core: &ProjectCore) -> io::Result<()> {
    validate_project_id(&core.project_id)?;
    if core.description.len() > 4 * 1024 {
        return Err(invalid("Project descriptions are limited to 4 KiB"));
    }
    if [&core.org_id, &core.team_id, &core.lead_person_id]
        .into_iter()
        .flatten()
        .chain(core.member_person_ids.iter())
        .any(|id| id.is_empty())
    {
        return Err(invalid("Project metadata ids must be nonempty"));
    }
    if core.color_token.as_ref().is_some_and(|token| {
        token.len() > 32
            || !token
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        return Err(invalid(
            "Project colors use at most 32 lowercase letters, digits or dashes",
        ));
    }
    Ok(())
}

fn validate_instructions(meta: &ProjectInstructions) -> io::Result<()> {
    validate_project_id(&meta.project_id)?;
    if meta.instructions.len() > 32 * 1024 {
        return Err(invalid("Project instructions are limited to 32 KiB"));
    }
    Ok(())
}

fn validate_pin(pin: &ProjectPin) -> io::Result<()> {
    validate_project_id(&pin.project_id)
}

fn decode<T: DeserializeOwned>(project_id: &str, value: &Value) -> io::Result<Register<T>> {
    let register: Register<T> = serde_json::from_value(value.clone()).map_err(|_| {
        invalid("Project metadata is unreadable. Update the app before changing it.")
    })?;
    if project_id.is_empty()
        || register.workspace_id != PERSONAL_WORKSPACE_ID
        || value.get("project_id").and_then(Value::as_str) != Some(project_id)
    {
        return Err(invalid("Project metadata does not match this project"));
    }
    Ok(register)
}

pub(super) fn read_project_meta(
    p: &Projects,
    problems: &mut Vec<String>,
) -> BTreeMap<String, ProjectMeta> {
    let mut out: BTreeMap<String, ProjectMeta> = BTreeMap::new();
    for (key, value) in &p.other {
        let (project_id, kind) = if let Some(id) = key.strip_prefix(CORE_PREFIX) {
            (id, 0)
        } else if let Some(id) = key.strip_prefix(INSTRUCTIONS_PREFIX) {
            (id, 1)
        } else if let Some(id) = key.strip_prefix(PIN_PREFIX) {
            (id, 2)
        } else {
            continue;
        };
        let meta = out.entry(project_id.to_string()).or_default();
        let malformed = match kind {
            0 => decode::<ProjectCore>(project_id, value)
                .map(|r| meta.core = Some(r))
                .is_err(),
            1 => decode::<ProjectInstructions>(project_id, value)
                .map(|r| meta.instructions = Some(r))
                .is_err(),
            _ => decode::<ProjectPin>(project_id, value)
                .map(|r| meta.pin = Some(r))
                .is_err(),
        };
        if malformed {
            problems.push(PROBLEM.into());
        }
    }
    out
}

/// A merged project without an `area-project:` record has no redirect, so it is found by name.
fn live_project_id(
    p: &Projects,
    catalog: &super::areas::Catalog,
    project_id: &str,
) -> Option<String> {
    let mut id = project_id;
    let mut seen = BTreeSet::new();
    while seen.insert(id.to_string()) {
        let Some(next) = catalog.redirects.get(id) else {
            break;
        };
        id = next;
    }
    let merged = || {
        let recorded = p.other.iter().find_map(|(key, value)| {
            key.strip_prefix("area-identity:")
                .filter(|_| value.as_str() == Some(id))
        });
        let name = recorded.or_else(|| {
            let mut merges = p.merges.iter().filter(|(_, merge)| merge.active);
            merges.find_map(|(from, _)| {
                (super::areas::project_id(from) == id).then_some(from.as_str())
            })
        })?;
        catalog.project(p, name)
    };
    let project = catalog.projects.get(id).or_else(merged)?;
    (project.converted_to.is_none() && project.status != Status::Retired)
        .then(|| project.id.clone())
}

fn update_register<T: Clone + PartialEq + Serialize + DeserializeOwned>(
    root: &Path,
    project_id: &str,
    prefix: &str,
    empty: impl FnOnce(&str) -> T,
    validate: impl Fn(&T) -> io::Result<()>,
    change: impl FnOnce(&mut T),
) -> io::Result<Projects> {
    sync_state::update_checked(root, "projects.json", |p: &mut Projects| {
        p.repair_unsorted_project();
        let catalog = p.area_catalog()?;
        let project_id = live_project_id(p, &catalog, project_id)
            .ok_or_else(|| invalid("Choose an existing live project"))?;
        let key = format!("{prefix}{project_id}");
        let mut register = match p.other.get(&key) {
            Some(value) => decode(&project_id, value)?,
            None => Register::new(PERSONAL_WORKSPACE_ID, empty(&project_id)),
        };
        let before = register.data.clone();
        change(&mut register.data);
        validate(&register.data)?;
        if register.data == before {
            return Ok(());
        }
        let mut value = serde_json::to_value(&register)?;
        if value.get("project_id").and_then(Value::as_str) != Some(project_id.as_str()) {
            return Err(invalid("Project metadata does not match this project"));
        }
        value
            .as_object_mut()
            .ok_or_else(|| invalid("Invalid project metadata"))?
            .insert(
                "updated_at".into(),
                json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            );
        p.other.insert(key, value);
        Ok(())
    })
}

impl TaskStore {
    pub fn update_project_core(
        &self,
        project_id: &str,
        change: impl FnOnce(&mut ProjectCore),
    ) -> io::Result<Projects> {
        update_register(
            &self.root,
            project_id,
            CORE_PREFIX,
            |project_id| ProjectCore {
                project_id: project_id.into(),
                ..Default::default()
            },
            validate_core,
            change,
        )
    }

    pub fn update_project_instructions(
        &self,
        project_id: &str,
        change: impl FnOnce(&mut ProjectInstructions),
    ) -> io::Result<Projects> {
        update_register(
            &self.root,
            project_id,
            INSTRUCTIONS_PREFIX,
            |project_id| ProjectInstructions {
                project_id: project_id.into(),
                ..Default::default()
            },
            validate_instructions,
            change,
        )
    }

    pub fn update_project_pin(
        &self,
        project_id: &str,
        change: impl FnOnce(&mut ProjectPin),
    ) -> io::Result<Projects> {
        update_register(
            &self.root,
            project_id,
            PIN_PREFIX,
            |project_id| ProjectPin {
                project_id: project_id.into(),
                ..Default::default()
            },
            validate_pin,
            change,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn write_device(root: &Path, id: &str) -> io::Result<()> {
        let settings = crate::core::DeviceSettings {
            id: id.into(),
            ..Default::default()
        };
        fs::write(root.join("device.json"), serde_json::to_vec(&settings)?)?;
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

    fn store_with_project(names: &[&str]) -> io::Result<(tempfile::TempDir, TaskStore, String)> {
        let dir = tempfile::tempdir()?;
        let store = TaskStore::new(dir.path().to_path_buf());
        store.update_projects(|p| {
            p.projects = names.iter().map(|name| name.to_string()).collect();
        })?;
        let id = super::super::areas::project_id(names[0]);
        Ok((dir, store, id))
    }

    fn wire_core(project_id: &str, description: &str) -> Value {
        json!({
            "schema_version": 1,
            "workspace_id": PERSONAL_WORKSPACE_ID,
            "project_id": project_id,
            "description": description,
            "member_person_ids": [],
            "updated_at": "2026-01-01T00:00:00Z",
        })
    }

    fn wire_instructions(project_id: &str, instructions: &str) -> Value {
        json!({
            "schema_version": 1,
            "workspace_id": PERSONAL_WORKSPACE_ID,
            "project_id": project_id,
            "instructions": instructions,
            "updated_at": "2026-01-01T00:00:00Z",
        })
    }

    fn wire_pin(project_id: &str, pinned: bool) -> Value {
        json!({
            "schema_version": 1,
            "workspace_id": PERSONAL_WORKSPACE_ID,
            "project_id": project_id,
            "pinned": pinned,
            "updated_at": "2026-01-01T00:00:00Z",
        })
    }

    #[test]
    fn old_projects_reader_loads_and_saves_all_registers_unchanged() -> io::Result<()> {
        let (_dir, store, project_id) = store_with_project(&["Alpha"])?;
        store.update_project_core(&project_id, |core| {
            core.description = "Core".into();
        })?;
        store.update_project_instructions(&project_id, |instructions| {
            instructions.instructions = "Instructions".into();
        })?;
        store.update_project_pin(&project_id, |pin| {
            pin.pinned = true;
            pin.pin_order = Some(4);
        })?;
        let before = store.load_projects()?;
        let after = sync_state::update::<Projects>(&store.root, "projects.json", |p| {
            p.meeting_projects.insert("meeting".into(), "Alpha".into());
        })?;
        for key in [
            format!("{CORE_PREFIX}{project_id}"),
            format!("{INSTRUCTIONS_PREFIX}{project_id}"),
            format!("{PIN_PREFIX}{project_id}"),
        ] {
            assert_eq!(after.other[&key], before.other[&key], "{key}");
        }
        let round_trip: Projects = serde_json::from_value(serde_json::to_value(&after)?)?;
        assert_eq!(round_trip.other, after.other);
        Ok(())
    }

    #[test]
    fn offline_pin_and_instructions_journals_merge_in_either_order() -> io::Result<()> {
        let base = tempfile::tempdir()?;
        let zero = "0".repeat(32);
        write_device(base.path(), &zero)?;
        let base_store = TaskStore::new(base.path().to_path_buf());
        base_store.update_projects(|p| p.projects.push("Alpha".into()))?;
        let project_id = super::super::areas::project_id("Alpha");
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let a_id = "a".repeat(32);
        let b_id = "b".repeat(32);
        write_device(a.path(), &a_id)?;
        write_device(b.path(), &b_id)?;
        for root in [a.path(), b.path()] {
            copy_tree(
                &base.path().join("state").join(&zero),
                &root.join("state").join(&zero),
            )?;
        }
        TaskStore::new(a.path().to_path_buf()).update_project_pin(&project_id, |pin| {
            pin.pinned = true;
        })?;
        TaskStore::new(b.path().to_path_buf()).update_project_instructions(
            &project_id,
            |meta| {
                meta.instructions = "Offline instructions".into();
            },
        )?;
        let merge = |reverse: bool| -> io::Result<Projects> {
            let merged = tempfile::tempdir()?;
            write_device(merged.path(), &"c".repeat(32))?;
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
            sync_state::load(merged.path(), "projects.json")
        };
        for reverse in [false, true] {
            let projects = merge(reverse)?;
            assert_eq!(
                projects.other[&format!("{PIN_PREFIX}{project_id}")]["pinned"],
                json!(true),
                "reverse {reverse}"
            );
            assert_eq!(
                projects.other[&format!("{INSTRUCTIONS_PREFIX}{project_id}")]["instructions"],
                json!("Offline instructions"),
                "reverse {reverse}"
            );
        }
        Ok(())
    }

    #[test]
    fn unknown_fields_survive_an_update() -> io::Result<()> {
        let (_dir, store, project_id) = store_with_project(&["Alpha"])?;
        let key = format!("{CORE_PREFIX}{project_id}");
        let mut wire = wire_core(&project_id, "Before");
        wire["future"] = json!({"nested": [1, 2]});
        store.update_projects(|p| {
            p.other.insert(key.clone(), wire.clone());
        })?;
        store.update_project_core(&project_id, |core| {
            core.description = "After".into();
        })?;
        let after = store.load_projects()?;
        assert_eq!(after.other[&key]["future"], json!({"nested": [1, 2]}));
        assert_eq!(after.other[&key]["description"], json!("After"));
        Ok(())
    }

    #[test]
    fn malformed_and_newer_registers_quarantine_alone_and_stay_intact() -> io::Result<()> {
        let (_dir, store, project_id) = store_with_project(&["Alpha"])?;
        let core_key = format!("{CORE_PREFIX}{project_id}");
        let instructions_key = format!("{INSTRUCTIONS_PREFIX}{project_id}");
        let pin_key = format!("{PIN_PREFIX}{project_id}");
        let mut newer = wire_core(&project_id, "Future");
        newer["schema_version"] = json!(2);
        let mut malformed = wire_pin(&project_id, true);
        malformed["project_id"] = json!("different-project");
        store.update_projects(|p| {
            p.other.insert(core_key.clone(), newer.clone());
            p.other.insert(
                instructions_key.clone(),
                wire_instructions(&project_id, "Keep"),
            );
            p.other.insert(pin_key.clone(), malformed.clone());
        })?;
        let before = store.load_projects()?;
        let catalog = before.area_catalog()?;
        let meta = catalog
            .project_meta
            .get(&project_id)
            .expect("valid instructions remain projected");
        assert!(meta.core.is_none());
        assert!(meta.pin.is_none());
        assert_eq!(
            meta.instructions.as_ref().unwrap().data.instructions,
            "Keep"
        );
        assert!(!catalog.read_only);
        assert!(catalog.problems.iter().any(|p| p == PROBLEM));
        assert!(
            store
                .update_project_core(&project_id, |core| core.description = "No".into())
                .is_err()
        );
        assert!(
            store
                .update_project_pin(&project_id, |pin| pin.pinned = false)
                .is_err()
        );
        store.update_project_instructions(&project_id, |meta| {
            meta.instructions = "Updated".into();
        })?;
        let after = store.load_projects()?;
        assert_eq!(after.other[&core_key], newer);
        assert_eq!(after.other[&pin_key], malformed);
        assert_eq!(
            after.other[&instructions_key]["instructions"],
            json!("Updated")
        );
        Ok(())
    }

    #[test]
    fn validation_limits_and_nonlive_projects_are_refused() -> io::Result<()> {
        let (_dir, store, project_id) = store_with_project(&["Alpha"])?;
        assert!(
            store
                .update_project_core(&project_id, |core| core.description =
                    "x".repeat(4 * 1024 + 1))
                .is_err()
        );
        store.update_project_core(&project_id, |core| core.description = "x".repeat(4 * 1024))?;
        assert!(
            store
                .update_project_instructions(&project_id, |meta| meta.instructions =
                    "x".repeat(32 * 1024 + 1))
                .is_err()
        );
        store.update_project_instructions(&project_id, |meta| {
            meta.instructions = "x".repeat(32 * 1024);
        })?;
        for token in ["UPPER", "bad_token", &"x".repeat(33)] {
            assert!(
                store
                    .update_project_core(&project_id, |core| core.color_token = Some(token.into()))
                    .is_err(),
                "{token}"
            );
        }
        store.update_project_core(&project_id, |core| {
            core.color_token = Some("a0-".repeat(10) + "aa");
        })?;
        for edit in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(
                store
                    .update_project_core(&project_id, |core| {
                        if edit.0 {
                            core.org_id = Some(String::new());
                        }
                        if edit.1 {
                            core.team_id = Some(String::new());
                        }
                        if edit.2 {
                            core.lead_person_id = Some(String::new());
                        }
                    })
                    .is_err()
            );
        }
        assert!(
            store
                .update_project_core(&project_id, |core| {
                    core.member_person_ids.insert(String::new());
                })
                .is_err()
        );
        assert!(
            store
                .update_project_core(&project_id, |core| core.project_id = String::new())
                .is_err()
        );
        assert!(
            store
                .update_project_pin("missing-project", |pin| pin.pinned = true)
                .is_err()
        );
        store.update_projects(|p| {
            p.other.insert(
                "area-project:converted-id".into(),
                json!({
                    "schema_version": 1,
                    "id": "converted-id",
                    "name": "Converted",
                    "status": "active",
                    "converted_to": "area-x"
                }),
            );
            p.other.insert(
                "area-project:retired-id".into(),
                json!({
                    "schema_version": 1,
                    "id": "retired-id",
                    "name": "Retired",
                    "status": "retired"
                }),
            );
        })?;
        assert!(
            store
                .update_project_pin("converted-id", |pin| pin.pinned = true)
                .is_err()
        );
        assert!(
            store
                .update_project_pin("retired-id", |pin| pin.pinned = true)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_merged_project_writes_the_surviving_register() -> io::Result<()> {
        for identity in ["area record", "identity only", "name only"] {
            merged_project_writes_the_survivor(identity, &["From", "Into"])?;
            merged_project_writes_the_survivor(identity, &["Z", "A", "B"])?;
        }
        Ok(())
    }

    fn merged_project_writes_the_survivor(identity: &str, chain: &[&str]) -> io::Result<()> {
        let (_dir, store, _) = store_with_project(chain)?;
        let ids: Vec<_> = chain
            .iter()
            .map(|name| super::super::areas::project_id(name))
            .collect();
        let (into, merged) = ids.split_last().unwrap();
        store.update_projects(|p| {
            for (id, name) in ids.iter().zip(chain) {
                if identity == "identity only" {
                    p.other
                        .insert(format!("area-identity:{name}"), json!(id.as_str()));
                }
                if identity != "area record" {
                    continue;
                }
                p.other.insert(
                    format!("area-project:{id}"),
                    json!({
                        "schema_version": 1,
                        "id": id,
                        "name": name,
                        "status": "active"
                    }),
                );
            }
            for pair in chain.windows(2) {
                p.aliases.insert(pair[0].into(), pair[1].into());
                p.merges.insert(
                    pair[0].into(),
                    crate::core::project_merge::ProjectMerge {
                        id: "merge".into(),
                        into: pair[1].into(),
                        active: true,
                        backup: "merge/backup.json".into(),
                        checksum: String::new(),
                        previous: None,
                        assignment_baseline: None,
                        baseline_version: None,
                        area_changes: Default::default(),
                    },
                );
            }
        })?;
        for (position, id) in ids.iter().enumerate() {
            let pinned = position % 2 == 0;
            store.update_project_pin(id, |pin| pin.pinned = pinned)?;
            let projects = store.load_projects()?;
            for old in merged {
                let key = format!("{PIN_PREFIX}{old}");
                assert!(!projects.other.contains_key(&key), "{identity} {chain:?}");
            }
            assert_eq!(
                projects.other[&format!("{PIN_PREFIX}{into}")]["pinned"],
                json!(pinned),
                "{identity} {chain:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn no_op_update_writes_no_journal() -> io::Result<()> {
        let (_dir, store, project_id) = store_with_project(&["Alpha"])?;
        store.update_project_pin(&project_id, |pin| pin.pinned = true)?;
        let device = crate::core::DeviceSettings::read_in(&store.root)?.id;
        let journal_dir = store
            .root
            .join("state")
            .join(device)
            .join(blake3::hash(b"projects.json").to_hex().to_string());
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
        store.update_project_pin(&project_id, |pin| pin.pinned = true)?;
        assert_eq!(count(), before);
        Ok(())
    }

    #[test]
    fn project_meta_keys_do_not_enter_area_scans() -> io::Result<()> {
        let project_id = "project-synthetic";
        let mut projects = Projects::default();
        projects.other.insert(
            format!("{CORE_PREFIX}{project_id}"),
            wire_core(project_id, "Core"),
        );
        projects.other.insert(
            format!("{INSTRUCTIONS_PREFIX}{project_id}"),
            wire_instructions(project_id, "Instructions"),
        );
        projects.other.insert(
            format!("{PIN_PREFIX}{project_id}"),
            wire_pin(project_id, true),
        );
        let catalog = projects.area_catalog()?;
        assert!(catalog.areas.is_empty());
        assert!(catalog.projects.is_empty());
        assert!(catalog.legacy_aliases.is_empty());
        assert!(catalog.links.is_empty());
        assert_eq!(catalog.unreadable_receipts, 0);
        assert!(!catalog.read_only);
        assert!(catalog.project_meta.contains_key(project_id));
        assert!(projects.area_receipts()?.is_empty());
        Ok(())
    }

    #[test]
    fn relay_preview_merges_pin_and_instructions_as_separate_registers() -> anyhow::Result<()> {
        let project_id = "project-synthetic";
        let original = json!({
            format!("{PIN_PREFIX}{project_id}"): wire_pin(project_id, false),
            format!("{INSTRUCTIONS_PREFIX}{project_id}"): wire_instructions(project_id, "Before"),
        });
        let mut a = automerge::Automerge::new();
        crate::core::relay_preview::shared::apply(
            &mut a,
            "projects.json",
            &Value::Null,
            &original,
            "Synthetic PC",
            "synthetic",
            true,
        )?;
        let mut b = a.fork();
        let mut pin_edit = original.clone();
        pin_edit[format!("{PIN_PREFIX}{project_id}")]["pinned"] = json!(true);
        let mut instructions_edit = original.clone();
        instructions_edit[format!("{INSTRUCTIONS_PREFIX}{project_id}")]["instructions"] =
            json!("After");
        crate::core::relay_preview::shared::apply(
            &mut a,
            "projects.json",
            &original,
            &pin_edit,
            "A",
            "a",
            false,
        )?;
        crate::core::relay_preview::shared::apply(
            &mut b,
            "projects.json",
            &original,
            &instructions_edit,
            "B",
            "b",
            false,
        )?;
        a.merge(&mut b)?;
        let merged = crate::core::relay_preview::shared::project(&a, "projects.json", Value::Null)?;
        assert_eq!(
            merged[format!("{PIN_PREFIX}{project_id}")]["pinned"],
            json!(true)
        );
        assert_eq!(
            merged[format!("{INSTRUCTIONS_PREFIX}{project_id}")]["instructions"],
            json!("After")
        );
        Ok(())
    }
}
