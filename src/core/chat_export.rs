//! Portable chat snapshots and headless folder export.
use super::{
    chat_store::{ChatStore, ChatThreadFull},
    state_dir,
    store_io::invalid,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{ffi::OsString, fs, io, io::Write, path::Path};

const SCHEMA: &str = "meetings.chat.v1";

#[derive(Serialize, Deserialize)]
struct Snapshot {
    schema: String,
    exported_at: Option<String>,
    threads: Vec<ChatThreadFull>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct ImportReport {
    pub threads_added: usize,
    pub messages_added: usize,
    pub skipped: usize,
}

fn snapshot(mut threads: Vec<ChatThreadFull>) -> io::Result<Vec<u8>> {
    threads.sort_by(|a, b| a.meta.id.cmp(&b.meta.id));
    // Use the snapshot watermark so restoring and exporting reproduces the same bytes.
    let exported_at = threads.iter().map(|t| &t.meta.updated_at).max().cloned();
    Ok(serde_json::to_vec_pretty(&Snapshot {
        schema: SCHEMA.into(),
        exported_at,
        threads,
    })?)
}

fn load(store: &ChatStore, id: &str) -> io::Result<ChatThreadFull> {
    store
        .load_thread(id)?
        .ok_or_else(|| invalid("Chat thread missing or deleted"))
}

pub fn export_thread_json(store: &ChatStore, id: &str) -> io::Result<Vec<u8>> {
    snapshot(vec![load(store, id)?])
}

pub fn export_all_json(store: &ChatStore) -> io::Result<Vec<u8>> {
    snapshot(
        store
            .list_threads()?
            .iter()
            .map(|entry| load(store, &entry.id))
            .collect::<io::Result<_>>()?,
    )
}

pub fn import_json(store: &ChatStore, bytes: &[u8]) -> io::Result<ImportReport> {
    let snapshot: Snapshot = serde_json::from_slice(bytes)?;
    if snapshot.schema != SCHEMA {
        return Err(invalid("Unsupported chat schema"));
    }
    let mut report = ImportReport::default();
    for thread in snapshot.threads {
        if let Some((threads, messages)) = store.restore_thread(thread)? {
            report.threads_added += threads;
            report.messages_added += messages;
        } else {
            report.skipped += 1;
        }
    }
    if report.threads_added + report.messages_added > 0 {
        store.rebuild_index()?;
    }
    Ok(report)
}

pub fn export_thread_markdown(store: &ChatStore, id: &str) -> io::Result<String> {
    let thread = load(store, id)?;
    let meta = &thread.meta;
    let mut out = String::from("---\n");
    // JSON flow values are YAML 1.2, including escaped multiline titles.
    for (key, value) in [
        ("id", json!(meta.id)),
        ("title", json!(meta.title)),
        ("scope", json!(meta.scope)),
        ("created_at", json!(meta.created_at)),
        ("updated_at", json!(meta.updated_at)),
        ("forked_from_thread_id", json!(meta.forked_from_thread_id)),
    ] {
        out.push_str(&format!("{key}: {value}\n"));
    }
    let provenance: Vec<_> = thread
        .messages
        .iter()
        .map(|m| json!({"msg_id": m.msg_id, "provenance": m.provenance, "citations": m.citations}))
        .collect();
    out.push_str(&format!("messages: {}\n---\n", json!(provenance)));
    for msg in thread.messages {
        out.push_str(&format!("\n## {:?}\n\n{}\n", msg.role, msg.text));
    }
    Ok(out)
}

fn folder_export(store: &ChatStore, folder: &Path, format: &str) -> io::Result<usize> {
    if !matches!(format, "json" | "md") {
        return Err(invalid("Expected --format json or md"));
    }
    fs::create_dir_all(folder)?;
    let mut files = Vec::new();
    for entry in store.list_threads()? {
        let id = entry.id;
        if id.eq_ignore_ascii_case("manifest")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err(invalid("Unsafe chat filename"));
        }
        let bytes = match format {
            "md" => export_thread_markdown(store, &id)?.into_bytes(),
            _ => export_thread_json(store, &id)?,
        };
        let name = format!("{id}.{format}");
        fs::File::create_new(folder.join(&name))?.write_all(&bytes)?;
        files.push(name);
    }
    let manifest = json!({"schema": SCHEMA, "format": format, "files": files});
    fs::File::create_new(folder.join("manifest.json"))?
        .write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    Ok(files.len())
}

fn execute(args: &[OsString]) -> io::Result<usize> {
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .filter(|v| !v.is_empty() && !v.to_string_lossy().starts_with("--"))
            .ok_or_else(|| invalid("Missing chat export argument"))
    };
    let folder = Path::new(value("--export-chats")?);
    let format = if args.iter().any(|a| a == "--format") {
        value("--format")?.to_str().unwrap_or_default()
    } else {
        "json"
    };
    folder_export(&ChatStore::new(state_dir()), folder, format)
}

pub fn run(args: &[OsString]) -> i32 {
    match execute(args) {
        Ok(count) => {
            println!("Exported {count} chat threads");
            0
        }
        Err(error) => {
            eprintln!("Chat export failed: {error}");
            1
        }
    }
}

#[cfg(test)]
#[path = "chat_export_tests.rs"]
mod tests;
