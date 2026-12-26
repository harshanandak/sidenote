use super::*;

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
struct Manifest {
    version: u32,
    files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline: Option<Value>,
}

#[derive(Clone, Copy)]
enum BackupKind {
    Manual,
    Shared,
}

impl BackupKind {
    fn cap(self) -> u64 {
        match self {
            Self::Manual => super::super::file_reads::JOURNAL_MAX,
            Self::Shared => super::super::file_reads::STORE_MAX,
        }
    }
    fn backup_error(self) -> &'static str {
        match self {
            Self::Manual => "Task backup verification failed. Folder data was not changed.",
            Self::Shared => "Shared backup verification failed",
        }
    }
    fn manifest_error(self) -> &'static str {
        match self {
            Self::Manual => "Task backup manifest verification failed",
            Self::Shared => "Shared backup manifest changed",
        }
    }
    fn visit(
        self,
        root: &Path,
        on_file: impl FnMut(&str, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        match self {
            Self::Manual => super::super::sync_state::stream_manual_journal_files(root, on_file),
            Self::Shared => visit_shared_sources(root, on_file),
        }
    }
}

struct SourcePin {
    digest: String,
    len: u64,
}
type SourcePins = BTreeMap<String, SourcePin>;

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn visit_shared_sources(
    root: &Path,
    mut on_file: impl FnMut(&str, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    super::super::sync_state::stream_shared_files(root, &mut on_file)?;
    let profile = serde_json::to_vec(&shared::local_profile(root)?)?;
    on_file("allowlist/profile.json", &profile)?;
    let people = serde_json::to_vec(&shared::local_people(root)?)?;
    on_file("allowlist/people.json", &people)
}

fn collect_pins(root: &Path, kind: BackupKind) -> io::Result<SourcePins> {
    let mut pins = SourcePins::new();
    kind.visit(root, |relative, bytes| {
        if pins
            .insert(
                relative.to_owned(),
                SourcePin {
                    digest: hash(bytes),
                    len: bytes.len() as u64,
                },
            )
            .is_some()
        {
            return Err(store_io::invalid("Duplicate backup source"));
        }
        Ok(())
    })?;
    Ok(pins)
}

fn manifest(files: &SourcePins) -> Manifest {
    Manifest {
        version: 1,
        baseline: None,
        files: files
            .iter()
            .map(|(name, pin)| (name.clone(), pin.digest.clone()))
            .collect(),
    }
}

fn previous_baseline(
    root: &Path,
    directory: &str,
    receipt: &str,
    current: &Manifest,
) -> io::Result<Option<Value>> {
    if receipt.is_empty() {
        return Ok(None);
    }
    if receipt.len() != 64 || !receipt.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(store_io::invalid("Invalid backup receipt"));
    }
    let backup = root.join("local/relay").join(directory).join(receipt);
    let saved: Manifest = store_io::read(&backup.join("manifest.json"))?;
    if saved.version != 1 || blake3::hash(&serde_json::to_vec(&saved)?).to_hex().as_str() != receipt
    {
        return Err(store_io::invalid(
            "Backup manifest changed; folder data was not changed",
        ));
    }
    for (name, hash) in &saved.files {
        let bytes =
            store_io::read_bounded(&backup.join(name), super::super::file_reads::STORE_MAX)?;
        if blake3::hash(&bytes).to_hex().as_str() != hash {
            return Err(store_io::invalid(
                "Backup integrity check failed; folder data was not changed",
            ));
        }
    }
    if let Some(base) = saved.baseline {
        return Ok(Some(base));
    }
    if saved.files != current.files {
        return Err(store_io::invalid(
            "Folder edits were found after an earlier preview. Keep preview off and keep the newer folder data. An explicit migration is needed; do not restore an older backup.",
        ));
    }
    Ok(current.baseline.clone())
}

fn verify_existing_copies(
    backup: &Path,
    kind: BackupKind,
    pins: &SourcePins,
    backup_error: &'static str,
) -> io::Result<()> {
    for (relative, pin) in pins {
        let destination = backup.join(relative);
        if destination.try_exists()? {
            let saved = store_io::read_bounded(&destination, kind.cap())?;
            if saved.len() as u64 != pin.len || hash(&saved) != pin.digest {
                return Err(store_io::invalid(backup_error));
            }
        }
    }
    Ok(())
}

fn remove_published(published: &[PathBuf]) {
    for path in published {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
type PassHook = Box<dyn FnOnce() + 'static>;

#[cfg(test)]
thread_local! {
    static BETWEEN_PASSES: std::cell::RefCell<Option<PassHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_between_passes() {
    let hook = BETWEEN_PASSES.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

fn check_sources(
    root: &Path,
    backup: &Path,
    kind: BackupKind,
    pins: &SourcePins,
    mut published: Option<&mut Vec<PathBuf>>,
    source_changed: &'static str,
    backup_error: &'static str,
) -> io::Result<()> {
    if published.is_some() {
        verify_existing_copies(backup, kind, pins, backup_error)?;
    }
    let mut seen = BTreeSet::new();
    kind.visit(root, |relative, bytes| {
        let pin = pins
            .get(relative)
            .ok_or_else(|| store_io::invalid(source_changed))?;
        if pin.len != bytes.len() as u64 || pin.digest != hash(bytes) {
            return Err(store_io::invalid(source_changed));
        }
        let destination = backup.join(relative);
        if let Some(published) = published.as_deref_mut()
            && !destination.try_exists()?
        {
            store_io::publish(&destination, bytes)?;
            published.push(destination);
        }
        seen.insert(relative.to_owned());
        Ok(())
    })?;
    if seen.len() != pins.len() || pins.keys().any(|name| !seen.contains(name)) {
        return Err(store_io::invalid(source_changed));
    }
    for (relative, pin) in pins {
        let saved = store_io::read_bounded(&backup.join(relative), kind.cap())?;
        if saved.len() as u64 != pin.len || hash(&saved) != pin.digest {
            return Err(store_io::invalid(backup_error));
        }
    }
    Ok(())
}

fn commit_backup(
    root: &Path,
    backup: &Path,
    kind: BackupKind,
    pins: &SourcePins,
    manifest: &Manifest,
    source_changed: &'static str,
) -> io::Result<()> {
    #[cfg(test)]
    run_between_passes();
    let mut published = Vec::new();
    let result = (|| {
        check_sources(
            root,
            backup,
            kind,
            pins,
            Some(&mut published),
            source_changed,
            kind.backup_error(),
        )?;
        store_io::write(&backup.join("manifest.json"), manifest)?;
        let verified: Manifest = store_io::read(&backup.join("manifest.json"))?;
        if verified != *manifest {
            return Err(store_io::invalid(kind.manifest_error()));
        }
        Ok(())
    })();
    if result.is_err() {
        remove_published(&published);
    }
    result
}

pub(super) fn enable(root: &Path, settings: &mut Settings) -> io::Result<()> {
    let _uncached = super::super::file_reads::Uncached::begin();
    let (tasks, deleted) = super::super::sync_state::folder_manual(root)?;
    let pins = collect_pins(root, BackupKind::Manual)?;
    let mut manifest = manifest(&pins);
    manifest.baseline = Some(serde_json::json!({"tasks":tasks,"deleted":deleted}));
    let previous = previous_baseline(root, "backups", &settings.backup, &manifest)?;
    let bytes = serde_json::to_vec(&manifest)?;
    let receipt = blake3::hash(&bytes).to_hex().to_string();
    let backup = root.join("local/relay/backups").join(&receipt);
    commit_backup(
        root,
        &backup,
        BackupKind::Manual,
        &pins,
        &manifest,
        BackupKind::Manual.backup_error(),
    )?;
    qualification_point(root, "migration-backup")?;
    let device = open_device(root, settings)?;
    let name = super::super::DeviceSettings::read_in(root)?.name;
    device
        .store(|s| {
            s.edit("tasks", |doc| {
                let marker = serde_json::to_string(&["$migration", &receipt])?;
                if doc.get(ROOT, &marker)?.is_some() {
                    return Ok(());
                }
                if let Some(base) = &previous {
                    let before: Vec<ManualTask> = serde_json::from_value(base["tasks"].clone())?;
                    versions::apply(doc, &before, &tasks, &name, "folder mode changes")?;
                } else {
                    let new_tasks: Vec<_> = tasks
                        .iter()
                        .filter(|task| {
                            let key = serde_json::to_string(&[task.id.as_str(), "$present"])
                                .expect("string keys");
                            doc.get(ROOT, key).ok().flatten().is_none()
                        })
                        .cloned()
                        .collect();
                    versions::apply(doc, &[], &new_tasks, &name, "folder import")?;
                    for id in &deleted {
                        let key = serde_json::to_string(&[id.as_str(), "$present"])?;
                        if doc.get(ROOT, key)?.is_none() {
                            versions::apply(
                                doc,
                                &[ManualTask {
                                    id: id.clone(),
                                    ..Default::default()
                                }],
                                &[],
                                &name,
                                "folder import",
                            )?;
                        }
                    }
                }
                let mut tx = doc.transaction();
                tx.put(ROOT, marker, "true")?;
                tx.commit();
                Ok(())
            })
        })
        .map_err(failed)?;
    qualification_point(root, "migration-import")?;
    settings.backup = receipt;
    Ok(())
}

pub(super) fn verify(root: &Path, receipt: &str) -> io::Result<()> {
    let _uncached = super::super::file_reads::Uncached::begin();
    if receipt.is_empty() {
        return Ok(());
    }
    if receipt.len() != 64 || !receipt.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(store_io::invalid("Invalid task backup receipt"));
    }
    let backup = root.join("local/relay/backups").join(receipt);
    let saved: Manifest = store_io::read(&backup.join("manifest.json"))?;
    if saved.version != 1 || blake3::hash(&serde_json::to_vec(&saved)?).to_hex().as_str() != receipt
    {
        return Err(store_io::invalid(
            "Task backup manifest changed; preview remains on",
        ));
    }
    let current = collect_pins(root, BackupKind::Manual)?;
    if manifest(&current).files != saved.files {
        return Err(store_io::invalid(
            "Newer folder task edits were found. Preview stays on to protect them. Keep the newer folder data; do not restore an older backup.",
        ));
    }
    check_sources(
        root,
        &backup,
        BackupKind::Manual,
        &current,
        None,
        "Newer folder task edits were found. Preview stays on to protect them. Keep the newer folder data; do not restore an older backup.",
        "Task backup bytes changed; preview remains on",
    )
}

const SHARED_STORES: [&str; 6] = [
    "projects.json",
    "memory/records.json",
    "task-overrides.json",
    "people/graph.json",
    "people/meeting-links.json",
    "organizations.json",
];

pub(super) fn needs_shared_import(root: &Path, receipt: &str) -> bool {
    if receipt.is_empty() {
        return true;
    }
    if receipt.len() != 64 || !receipt.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let path = root
        .join("local/relay/shared-backups")
        .join(receipt)
        .join("manifest.json");
    let Ok(saved) = store_io::read::<Manifest>(&path) else {
        return false;
    };
    let Some(base) = saved.baseline.as_ref().and_then(Value::as_object) else {
        return true;
    };
    SHARED_STORES.iter().any(|store| !base.contains_key(*store))
}

pub(super) fn enable_shared(root: &Path, settings: &mut Settings) -> io::Result<()> {
    let _uncached = super::super::file_reads::Uncached::begin();
    let pins = collect_pins(root, BackupKind::Shared)?;
    let own = super::super::DeviceSettings::read_in(root)?;
    let mut stores = super::super::sync_state::stores(root)?;
    stores.extend(SHARED_STORES.into_iter().map(String::from));
    stores.sort();
    stores.dedup();
    let mut values = Vec::new();
    for store in stores {
        if shared::domain(&store).is_some() {
            values.push((
                store.clone(),
                super::super::sync_state::folder_shared(root, &store)?,
            ));
        }
    }
    let mut teams = super::super::TaskStore { root: root.into() }.folder_teams()?;
    shared::team_ids(&mut teams);
    values.push(("teams.json".into(), serde_json::to_value(teams)?));
    values.push(("people.json".into(), shared::local_people(root)?));
    values.push(("profile.json".into(), shared::local_profile(root)?));
    let mut manifest = manifest(&pins);
    manifest.baseline = Some(serde_json::to_value(
        values.iter().cloned().collect::<BTreeMap<_, _>>(),
    )?);
    let previous = previous_baseline(root, "shared-backups", &settings.shared_backup, &manifest)?;
    let receipt = blake3::hash(&serde_json::to_vec(&manifest)?)
        .to_hex()
        .to_string();
    let backup = root.join("local/relay/shared-backups").join(&receipt);
    commit_backup(
        root,
        &backup,
        BackupKind::Shared,
        &pins,
        &manifest,
        BackupKind::Shared.backup_error(),
    )?;
    let device = open_device(root, settings)?;
    for (store, value) in values {
        let domain = shared::domain(&store).ok_or_else(|| failed("migration domain"))?;
        device
            .store(|s| {
                s.edit(&domain, |doc| {
                    let marker = serde_json::to_string(&[
                        "$shared-import".to_string(),
                        format!("{store}:{receipt}"),
                    ])?;
                    if doc.get(ROOT, &marker)?.is_some() {
                        return Ok(());
                    }
                    let prev_store = previous.as_ref().and_then(|v| v.get(&store));
                    let before = prev_store.unwrap_or(&Value::Null);
                    shared::apply(
                        doc,
                        &store,
                        before,
                        &value,
                        &own.name,
                        &own.id,
                        prev_store.is_none(),
                    )?;
                    let mut tx = doc.transaction();
                    tx.put(ROOT, marker, true)?;
                    tx.commit();
                    Ok(())
                })
            })
            .map_err(failed)?;
        qualification_point(root, "shared-import")?;
    }
    settings.shared_backup = receipt;
    Ok(())
}
pub(super) fn verify_shared(root: &Path, receipt: &str) -> io::Result<()> {
    let _uncached = super::super::file_reads::Uncached::begin();
    if receipt.is_empty() {
        return Ok(());
    }
    if receipt.len() != 64 || !receipt.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(store_io::invalid("Invalid shared backup receipt"));
    }
    let backup = root.join("local/relay/shared-backups").join(receipt);
    let saved: Manifest = store_io::read(&backup.join("manifest.json"))?;
    if saved.version != 1 || blake3::hash(&serde_json::to_vec(&saved)?).to_hex().as_str() != receipt
    {
        return Err(store_io::invalid(
            "Shared backup manifest changed; preview remains on",
        ));
    }
    let pins = collect_pins(root, BackupKind::Shared)?;
    if manifest(&pins).files != saved.files {
        return Err(store_io::invalid(
            "Newer shared folder edits were found. Preview stays on to protect them. Keep the newer folder data; do not restore an older backup.",
        ));
    }
    check_sources(
        root,
        &backup,
        BackupKind::Shared,
        &pins,
        None,
        "Newer shared folder edits were found. Preview stays on to protect them. Keep the newer folder data; do not restore an older backup.",
        "Shared backup bytes changed; preview remains on",
    )
}

#[cfg(test)]
mod streaming_tests {
    use super::*;

    fn add_manual(root: &Path, text: String) -> io::Result<()> {
        super::super::super::TaskStore { root: root.into() }.add_manual(ManualTask {
            task: text,
            ..Default::default()
        })?;
        Ok(())
    }

    fn state_file_digests(root: &Path) -> io::Result<BTreeMap<String, (String, u64)>> {
        let mut files = BTreeMap::new();
        for owner in std::fs::read_dir(root.join("state"))? {
            let owner = owner?;
            if !owner.file_type()?.is_dir() {
                continue;
            }
            for store in std::fs::read_dir(owner.path())? {
                let store = store?;
                if !store.file_type()?.is_dir() {
                    continue;
                }
                for entry in std::fs::read_dir(store.path())? {
                    let path = entry?.path();
                    if path.extension().is_none_or(|extension| extension != "json") {
                        continue;
                    }
                    let bytes = std::fs::read(&path)?;
                    let relative = path
                        .strip_prefix(root)
                        .map_err(|_| store_io::invalid("Invalid test journal path"))?
                        .to_string_lossy()
                        .replace('\\', "/");
                    files.insert(relative, (hash(&bytes), bytes.len() as u64));
                }
            }
        }
        Ok(files)
    }

    fn backup_path(root: &Path, manifest: &Manifest) -> io::Result<PathBuf> {
        let receipt = blake3::hash(&serde_json::to_vec(manifest)?)
            .to_hex()
            .to_string();
        Ok(root.join("local/relay/backups").join(receipt))
    }

    fn commit_manual(root: &Path, pins: &SourcePins, manifest: &Manifest) -> io::Result<()> {
        let backup = backup_path(root, manifest)?;
        commit_backup(
            root,
            &backup,
            BackupKind::Manual,
            pins,
            manifest,
            BackupKind::Manual.backup_error(),
        )
    }

    #[test]
    fn manifest_covers_every_verified_source() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        add_manual(root, "Synthetic first".into())?;
        add_manual(root, "Synthetic second".into())?;
        add_manual(root, "Synthetic third".into())?;
        let pins = collect_pins(root, BackupKind::Manual)?;
        let expected = state_file_digests(root)?;
        assert_eq!(pins.len(), expected.len());
        let manifest = manifest(&pins);
        assert_eq!(manifest.files.len(), expected.len());
        for (relative, (digest, len)) in expected {
            let pin = pins
                .get(&relative)
                .ok_or_else(|| store_io::invalid("Missing backup source"))?;
            assert_eq!(pin.digest, digest);
            assert_eq!(pin.len, len);
            assert_eq!(manifest.files.get(&relative), Some(&digest));
        }
        Ok(())
    }

    #[test]
    fn backup_source_changed_between_passes() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        add_manual(root, "Synthetic mutable source".into())?;
        let pins = collect_pins(root, BackupKind::Manual)?;
        assert_eq!(pins.len(), 1);
        let manifest = manifest(&pins);
        let backup = backup_path(root, &manifest)?;
        let relative = pins
            .keys()
            .next()
            .ok_or_else(|| store_io::invalid("Missing backup source"))?;
        let source = root.join(relative);
        let mut bytes = std::fs::read(&source)?;
        bytes.push(b'\n');
        std::fs::write(&source, bytes)?;
        let error = commit_manual(root, &pins, &manifest).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Task backup verification failed")
        );
        assert!(!backup.join("manifest.json").try_exists()?);
        Ok(())
    }

    #[test]
    fn backup_peak_one_journal() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        add_manual(root, "s".repeat(12 * 1024))?;
        add_manual(root, "t".repeat(20 * 1024))?;
        add_manual(root, "u".repeat(8 * 1024))?;
        super::super::super::sync_state::reset_peak_journal_bytes();
        let pins = collect_pins(root, BackupKind::Manual)?;
        let manifest = manifest(&pins);
        commit_manual(root, &pins, &manifest)?;
        let largest = pins.values().map(|pin| pin.len).max().unwrap_or_default() as usize;
        assert_eq!(
            super::super::super::sync_state::peak_journal_bytes(),
            largest
        );
        Ok(())
    }

    fn visit_order(root: &Path) -> io::Result<Vec<String>> {
        let mut order = Vec::new();
        BackupKind::Manual.visit(root, |relative, _| {
            order.push(relative.to_owned());
            Ok(())
        })?;
        Ok(order)
    }

    fn has_manifest(dir: &Path) -> io::Result<bool> {
        if !dir.try_exists()? {
            return Ok(false);
        }
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if has_manifest(&path)? {
                    return Ok(true);
                }
            } else if entry.file_name() == "manifest.json" {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[test]
    fn scoped_migration_rejects_source_changed_between_passes() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        add_manual(root, "Synthetic scoped source".into())?;
        let pins = collect_pins(root, BackupKind::Manual)?;
        let relative = pins
            .keys()
            .next()
            .ok_or_else(|| store_io::invalid("Missing backup source"))?
            .clone();
        let source = root.join(&relative);
        let mut settings = Settings::load(root)?;
        let _scope = super::super::super::file_reads::Scope::begin();
        super::super::super::file_reads::read(
            &source,
            super::super::super::file_reads::JOURNAL_MAX,
        )?;
        let mutate_path = source.clone();
        BETWEEN_PASSES.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                let mut bytes = std::fs::read(&mutate_path).expect("read source");
                bytes.push(b'\n');
                std::fs::write(&mutate_path, bytes).expect("mutate source");
            }));
        });
        let error = enable(root, &mut settings).unwrap_err();
        let _ = BETWEEN_PASSES.with(|slot| slot.borrow_mut().take());
        assert!(
            error
                .to_string()
                .contains("Task backup verification failed")
        );
        assert!(settings.backup.is_empty());
        assert!(!has_manifest(&root.join("local/relay/backups"))?);
        Ok(())
    }

    #[test]
    fn refused_backup_leaves_no_new_copies() -> io::Result<()> {
        let changed = tempfile::tempdir()?;
        let root = changed.path();
        add_manual(root, "First".into())?;
        add_manual(root, "Second".into())?;
        add_manual(root, "Third".into())?;
        let order = visit_order(root)?;
        assert_eq!(order.len(), 3);
        let pins = collect_pins(root, BackupKind::Manual)?;
        let expected = manifest(&pins);
        let backup = backup_path(root, &expected)?;
        let last = root.join(&order[2]);
        let mut bytes = std::fs::read(&last)?;
        bytes.push(b'\n');
        std::fs::write(&last, bytes)?;
        let error = commit_manual(root, &pins, &expected).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Task backup verification failed")
        );
        for relative in &order {
            assert!(!backup.join(relative).try_exists()?);
        }
        assert!(!backup.join("manifest.json").try_exists()?);

        let bad_existing = tempfile::tempdir()?;
        let root = bad_existing.path();
        add_manual(root, "First".into())?;
        add_manual(root, "Second".into())?;
        add_manual(root, "Third".into())?;
        let order = visit_order(root)?;
        assert_eq!(order.len(), 3);
        let pins = collect_pins(root, BackupKind::Manual)?;
        let expected = manifest(&pins);
        let backup = backup_path(root, &expected)?;
        let bad_copy = backup.join(&order[2]);
        store_io::publish(&bad_copy, b"corrupted")?;
        let error = commit_manual(root, &pins, &expected).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Task backup verification failed")
        );
        assert!(!backup.join(&order[0]).try_exists()?);
        assert!(!backup.join(&order[1]).try_exists()?);
        assert_eq!(std::fs::read(&bad_copy)?, b"corrupted");
        assert!(!backup.join("manifest.json").try_exists()?);

        let missing = tempfile::tempdir()?;
        let root = missing.path();
        add_manual(root, "First".into())?;
        add_manual(root, "Second".into())?;
        let order = visit_order(root)?;
        assert_eq!(order.len(), 2);
        let pins = collect_pins(root, BackupKind::Manual)?;
        let expected = manifest(&pins);
        let backup = backup_path(root, &expected)?;
        std::fs::remove_file(root.join(&order[1]))?;
        let error = commit_manual(root, &pins, &expected).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Task backup verification failed")
        );
        assert!(!backup.join(&order[0]).try_exists()?);
        assert!(!backup.join(&order[1]).try_exists()?);
        assert!(!backup.join("manifest.json").try_exists()?);
        Ok(())
    }
}

#[cfg(all(test, windows, feature = "dev"))]
mod security_tests {
    use super::*;
    fn folder(root: &Path) -> super::super::super::TaskStore {
        super::super::super::TaskStore { root: root.into() }
    }
    fn mode(root: &Path, enabled: bool) -> io::Result<()> {
        let mut settings = Settings::load(root)?;
        settings.enabled = enabled;
        settings.save(root)
    }
    #[test]
    fn preview_excludes_local_replica_before_existing_ignore_rules() -> anyhow::Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let original = b"!/local/**\n# synthetic existing rules\ncache\n";
        std::fs::write(root.join(".stignore"), original)?;
        mode(root, true)?;
        let bytes = std::fs::read(root.join(".stignore"))?;
        assert!(bytes.starts_with(b"/local\n"));
        assert_eq!(&bytes[7..], original);
        mode(root, false)?;
        mode(root, true)?;
        assert_eq!(std::fs::read(root.join(".stignore"))?, bytes);
        disconnect(root)?;
        Ok(())
    }
    fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                copy_tree(&entry.path(), &to.join(entry.file_name()))?;
            } else {
                std::fs::copy(entry.path(), to.join(entry.file_name()))?;
            }
        }
        Ok(())
    }
    #[test]
    fn peer_folder_edits_refuse_disable_without_overwriting_or_restore_advice() -> anyhow::Result<()>
    {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let (a, b) = (a.path(), b.path());
        folder(a).add_manual(ManualTask {
            task: "Synthetic A".into(),
            ..Default::default()
        })?;
        mode(a, true)?;
        folder(b).add_manual(ManualTask {
            task: "Synthetic newer B".into(),
            ..Default::default()
        })?;
        copy_tree(&b.join("state"), &a.join("state"))?;
        let newer = super::super::super::sync_state::manual_journal_files(a)?;
        let error = mode(a, false).unwrap_err().to_string();
        assert!(error.contains("Keep the newer folder data"));
        assert!(!error.contains("Restore the verified backup"));
        assert!(Settings::load(a)?.enabled);
        assert_eq!(
            super::super::super::sync_state::manual_journal_files(a)?,
            newer
        );
        disconnect(a)?;
        Ok(())
    }
    #[test]
    fn reenable_imports_existing_task_field_deltas_and_preserves_relay_fields() -> anyhow::Result<()>
    {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let (_, id) = folder(root).add_manual(ManualTask {
            task: "Synthetic task".into(),
            ..Default::default()
        })?;
        mode(root, true)?;
        folder(root).update_manual(&id, |task| task.owner = Some("Relay owner".into()))?;
        mode(root, false)?;
        folder(root).update_manual(&id, |task| task.due = Some("2030-01-02".into()))?;
        let bytes = super::super::super::sync_state::manual_journal_files(root)?;
        mode(root, true)?;
        let tasks = get(root)?.unwrap().tasks()?;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].owner.as_deref(), Some("Relay owner"));
        assert_eq!(tasks[0].due.as_deref(), Some("2030-01-02"));
        assert_eq!(
            super::super::super::sync_state::manual_journal_files(root)?,
            bytes
        );
        mode(root, false)?;
        mode(root, true)?;
        assert_eq!(get(root)?.unwrap().tasks()?.len(), 1);
        disconnect(root)?;
        Ok(())
    }
    #[test]
    fn unchanged_folder_deletion_does_not_delete_a_relay_restore() -> anyhow::Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let (tasks, id) = folder(root).add_manual(ManualTask {
            task: "Synthetic restored task".into(),
            ..Default::default()
        })?;
        let task = tasks.manual.into_iter().find(|t| t.id == id).unwrap();
        folder(root).delete_manual(&id)?;
        mode(root, true)?;
        get(root)?.unwrap().edit(&[], &[task])?;
        mode(root, false)?;
        mode(root, true)?;
        assert_eq!(get(root)?.unwrap().tasks()?.len(), 1);
        disconnect(root)?;
        Ok(())
    }
    #[test]
    fn a_new_folder_deletion_is_imported_once_on_reenable() -> anyhow::Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let (_, id) = folder(root).add_manual(ManualTask {
            task: "Synthetic deleted task".into(),
            ..Default::default()
        })?;
        mode(root, true)?;
        mode(root, false)?;
        folder(root).delete_manual(&id)?;
        mode(root, true)?;
        assert!(get(root)?.unwrap().tasks()?.is_empty());
        mode(root, false)?;
        mode(root, true)?;
        assert!(get(root)?.unwrap().tasks()?.is_empty());
        disconnect(root)?;
        Ok(())
    }
}
