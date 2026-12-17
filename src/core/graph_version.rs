//! Graph stores require all recently seen installations to understand flat registers.
use super::{DeviceSettings, device, store_io};
use meetings_domain::entity::REGISTER_SCHEMA;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, io, path::Path};

const GRAPH_FORMAT: u32 = 1;
const CHAT_FORMAT: u32 = 0;

/// `device.json*` is excluded by existing Syncthing shares; format markers must use another name.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Marker {
    device: String,
    name: String,
    app_version: String,
    graph_format: u32,
    chat_format: u32,
    seen_at: i64,
}

/// The marker, if it parses, and when its file last changed.
fn read_marker(path: &Path) -> io::Result<Option<(Option<Marker>, i64)>> {
    let modified = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        metadata => unix_seconds(metadata?.modified()?),
    };
    let bytes = store_io::read_bounded(path, 4096)?;
    Ok(Some((serde_json::from_slice(&bytes).ok(), modified)))
}

fn unix_seconds(time: std::time::SystemTime) -> i64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub(super) fn record(root: &Path, own: &DeviceSettings) -> io::Result<()> {
    let path = root.join("state").join(&own.id).join("graph-format.json");
    store_io::reject_reparse(&path)?;
    let now = chrono::Utc::now().timestamp();
    let name: String = own.name.chars().take(80).collect();
    if let Ok(Some((Some(marker), _))) = read_marker(&path)
        && marker.device == own.id
        && marker.app_version == env!("CARGO_PKG_VERSION")
        && marker.graph_format == GRAPH_FORMAT
        && marker.chat_format == CHAT_FORMAT
        && marker.name == name
        && marker.seen_at > now - 3600
    {
        return Ok(());
    }
    store_io::write(
        &path,
        &Marker {
            device: own.id.clone(),
            name,
            app_version: env!("CARGO_PKG_VERSION").into(),
            graph_format: GRAPH_FORMAT,
            chat_format: CHAT_FORMAT,
            seen_at: now,
        },
    )
}

/// Old installations have no marker. Recent journal arrival still makes them visible.
fn outdated_reason(root: &Path, own: &str) -> io::Result<Option<String>> {
    let now = chrono::Utc::now().timestamp();
    let entries = match fs::read_dir(root.join("state")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !device::valid_id(&id) || id == own || !entry.file_type()?.is_dir() {
            continue;
        }
        store_io::reject_reparse(&entry.path())?;
        let (marker, marker_seen) =
            read_marker(&entry.path().join("graph-format.json"))?.unwrap_or_default();
        let marker = marker.filter(|m| m.device == id);
        let folder_seen = unix_seconds(entry.metadata()?.modified()?).max(marker_seen);
        let mut seen = marker
            .as_ref()
            .map_or(folder_seen, |m| m.seen_at.max(folder_seen));
        for folder in fs::read_dir(entry.path())? {
            let folder = folder?;
            if !folder.file_type()?.is_dir() {
                continue;
            }
            store_io::reject_reparse(&folder.path())?;
            for file in fs::read_dir(folder.path())? {
                let file = file?;
                if file.path().extension().is_some_and(|e| e == "json")
                    && file.file_type()?.is_file()
                {
                    store_io::reject_reparse(&file.path())?;
                    seen = seen.max(unix_seconds(file.metadata()?.modified()?));
                }
            }
        }
        if seen < now - 30 * 86400 {
            continue;
        }
        if marker
            .as_ref()
            .is_none_or(|m| m.graph_format < GRAPH_FORMAT)
        {
            let name = marker
                .as_ref()
                .map(|m| m.name.as_str())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(&id);
            return Ok(Some(format!("Update Sidenote on {name} first")));
        }
    }
    Ok(None)
}

pub(super) fn marker_names(root: &Path) -> io::Result<Vec<(String, String)>> {
    let entries = match fs::read_dir(root.join("state")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !device::valid_id(&id) || !entry.file_type()?.is_dir() {
            continue;
        }
        store_io::reject_reparse(&entry.path())?;
        if let Some((Some(marker), _)) = read_marker(&entry.path().join("graph-format.json"))?
            && marker.device == id
            && !marker.name.is_empty()
        {
            out.push((id, marker.name));
        }
    }
    Ok(out)
}

pub fn ensure(root: &Path) -> io::Result<()> {
    let own = DeviceSettings::load_in(root)?;
    outdated_reason(root, &own.id)?.map_or(Ok(()), |reason| Err(store_io::invalid(&reason)))
}

pub fn read_only_reason(root: &Path) -> io::Result<Option<String>> {
    let own = DeviceSettings::read_in(root)?;
    outdated_reason(root, &own.id)
}

pub(super) fn guard_changes<'a>(
    root: &Path,
    store: &str,
    records: impl IntoIterator<Item = &'a Value>,
) -> io::Result<()> {
    if !super::sync_state::flat_store(store) {
        return Ok(());
    }
    if records
        .into_iter()
        .any(|record| record["schema_version"] != REGISTER_SCHEMA)
    {
        return Err(store_io::invalid("Update Sidenote on this device"));
    }
    ensure(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn peer(n: u8) -> String {
        format!("{n:x}").repeat(32)
    }

    fn write_marker(root: &Path, id: &str, graph_format: u32, seen_at: i64) {
        let directory = root.join("state").join(id);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("graph-format.json"),
            serde_json::to_vec(&json!({
                "device": id,
                "name": format!("peer-{id}"),
                "app_version": env!("CARGO_PKG_VERSION"),
                "graph_format": graph_format,
                "chat_format": 0,
                "seen_at": seen_at,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn write_journal(root: &Path, id: &str) -> std::path::PathBuf {
        let directory = root.join("state").join(id).join("journal");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("1.json");
        fs::write(&path, b"{}").unwrap();
        path
    }

    #[test]
    fn mixed_version_peers_block_and_current_peers_pass() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let own = DeviceSettings::load_in(root.path())?;
        let now = chrono::Utc::now().timestamp();
        let missing = peer(1);
        write_journal(root.path(), &missing);
        let error = ensure(root.path()).unwrap_err();
        assert!(error.to_string().contains("Update Sidenote on"));
        assert_eq!(
            read_only_reason(root.path())?,
            Some(format!("Update Sidenote on {missing} first"))
        );

        fs::remove_dir_all(root.path().join("state").join(&missing))?;
        write_marker(root.path(), &peer(2), 0, now);
        assert!(ensure(root.path()).is_err());

        write_marker(root.path(), &peer(2), GRAPH_FORMAT, now);
        ensure(root.path())?;
        assert_eq!(read_only_reason(root.path())?, None);
        record(root.path(), &own)?;
        assert!(
            root.path()
                .join("state")
                .join(&own.id)
                .join("graph-format.json")
                .exists()
        );
        Ok(())
    }

    #[test]
    fn a_fresh_profile_is_writable_and_a_long_name_does_not_rewrite_the_marker() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        assert_eq!(read_only_reason(root.path())?, None);
        let mut own = DeviceSettings::load_in(root.path())?;
        own.name = "n".repeat(100);
        record(root.path(), &own)?;
        let path = root
            .path()
            .join("state")
            .join(&own.id)
            .join("graph-format.json");
        let mut marker = read_marker(&path)?.unwrap().0.unwrap();
        marker.seen_at -= 60;
        store_io::write(&path, &marker)?;
        record(root.path(), &own)?;
        assert_eq!(
            read_marker(&path)?.unwrap().0.unwrap().seen_at,
            marker.seen_at
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn peers_not_seen_for_thirty_days_do_not_block() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        DeviceSettings::load_in(root.path())?;
        let old_peer = peer(3);
        let journal = write_journal(root.path(), &old_peer);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 86400);
        fs::File::open(&journal)?.set_modified(old)?;
        fs::File::open(root.path().join("state").join(&old_peer))?.set_modified(old)?;
        ensure(root.path())?;
        assert_eq!(read_only_reason(root.path())?, None);

        let directory = root.path().join("state").join(&old_peer);
        let marker = directory.join("graph-format.json");
        fs::write(&marker, b"{")?;
        fs::File::open(&directory)?.set_modified(old)?;
        assert!(ensure(root.path()).is_err(), "recent damaged marker");

        fs::remove_file(&marker)?;
        fs::create_dir(&marker)?;
        fs::File::open(&marker)?.set_modified(old)?;
        fs::File::open(&directory)?.set_modified(old)?;
        assert!(ensure(root.path()).is_err(), "unreadable marker");
        Ok(())
    }

    #[test]
    fn guard_refuses_newer_live_records_and_other_stores_do_no_io() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        DeviceSettings::load_in(root.path())?;
        let newer = json!({"schema_version": REGISTER_SCHEMA + 1, "workspace_id": "w"});
        let error = guard_changes(root.path(), "people/graph.json", [&newer]).unwrap_err();
        assert_eq!(error.to_string(), "Update Sidenote on this device");
        for bad in [
            json!({"schema_version": "1"}),
            json!({"schema_version": 0}),
            json!({}),
        ] {
            assert!(
                guard_changes(root.path(), "people/graph.json", [&bad]).is_err(),
                "{bad}"
            );
        }
        let current = json!({"schema_version": REGISTER_SCHEMA, "workspace_id": "w"});
        guard_changes(root.path(), "people/graph.json", [&current])?;
        guard_changes(
            Path::new("definitely-missing"),
            "projects.json",
            std::iter::empty(),
        )?;
        Ok(())
    }
}
