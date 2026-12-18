use super::*;
use crate::core::{
    DeviceSettings,
    chat_store::{AppendOptions, ChatCitation, ChatScope, MessageProvenance},
};
use meetings_domain::chat::{ChatRole, MessageStatus};

fn store() -> (tempfile::TempDir, ChatStore) {
    let dir = tempfile::tempdir().unwrap();
    let device = DeviceSettings {
        id: "a".repeat(32),
        ..Default::default()
    };
    fs::write(
        dir.path().join("device.json"),
        serde_json::to_vec(&device).unwrap(),
    )
    .unwrap();
    let store = ChatStore::new(dir.path().to_owned());
    (dir, store)
}

fn seed(store: &ChatStore) -> String {
    let meta = store
        .create_thread(ChatScope::AllMeetings, Some("Q: 1"), false)
        .unwrap();
    store
        .append_message(
            &meta.id,
            ChatRole::Assistant,
            "Answer".into(),
            MessageStatus::Complete,
            MessageProvenance {
                runner: Some("local".into()),
                ..Default::default()
            },
            vec![ChatCitation {
                meeting_id: "1-2".into(),
                at_ms: Some(42),
            }],
            AppendOptions::default(),
        )
        .unwrap();
    meta.id
}

#[test]
fn round_trip_and_reimport() {
    let (_src, src) = store();
    let (_dst, dst) = store();
    seed(&src);
    seed(&src);
    let bytes = export_all_json(&src).unwrap();
    let report = import_json(&dst, &bytes).unwrap();
    assert_eq!((report.threads_added, report.messages_added), (2, 2));
    assert_eq!(import_json(&dst, &bytes).unwrap(), ImportReport::default());
    assert_eq!(export_all_json(&dst).unwrap(), bytes);
}

#[test]
fn restore_across_journals_and_reimport() {
    let (_src, src) = store();
    let (_dst, dst) = store();
    let meta = src
        .create_thread(ChatScope::AllMeetings, Some("Large"), false)
        .unwrap();
    for _ in 0..5 {
        src.append_message(
            &meta.id,
            ChatRole::Assistant,
            "x".repeat(900 * 1024),
            MessageStatus::Complete,
            MessageProvenance::default(),
            vec![],
            AppendOptions::default(),
        )
        .unwrap();
    }
    let bytes = export_thread_json(&src, &meta.id).unwrap();
    let report = import_json(&dst, &bytes).unwrap();
    assert_eq!((report.threads_added, report.messages_added), (1, 5));
    assert_eq!(export_thread_json(&dst, &meta.id).unwrap(), bytes);
    assert_eq!(import_json(&dst, &bytes).unwrap(), ImportReport::default());
}

#[test]
fn restores_legacy_messages_over_inline_limit() {
    let (_src, src) = store();
    let id = seed(&src);
    let mut snapshot: serde_json::Value =
        serde_json::from_slice(&export_thread_json(&src, &id).unwrap()).unwrap();
    let text = &mut snapshot["threads"][0]["messages"][0]["text"];
    *text = serde_json::json!("y".repeat(2 * 1024 * 1024));
    let bytes = serde_json::to_vec(&snapshot).unwrap();
    let (_dst, dst) = store();
    let report = import_json(&dst, &bytes).unwrap();
    assert_eq!((report.threads_added, report.messages_added), (1, 1));
    let restored = dst.load_thread(&id).unwrap().unwrap();
    assert_eq!(restored.messages[0].text.len(), 2 * 1024 * 1024);

    snapshot["threads"][0]["messages"][0]["text"] = serde_json::json!("z".repeat(5 * 1024 * 1024));
    let (_big, big) = store();
    assert!(import_json(&big, &serde_json::to_vec(&snapshot).unwrap()).is_err());
}

#[test]
fn rejects_bad_snapshots_before_writing() {
    let (_src, src) = store();
    let id = seed(&src);
    let good: serde_json::Value =
        serde_json::from_slice(&export_thread_json(&src, &id).unwrap()).unwrap();

    let mut bad_key = good.clone();
    bad_key["threads"][0]["meta"]["promoted_from"] = serde_json::json!("../bad");
    let mut escaped = good;
    escaped["threads"][0]["messages"][0]["text"] = serde_json::json!("\"".repeat(2_200_000));

    for snapshot in [bad_key, escaped] {
        let (_dst, dst) = store();
        assert!(import_json(&dst, &serde_json::to_vec(&snapshot).unwrap()).is_err());
        assert!(dst.list_threads().unwrap().is_empty());
    }
}

#[test]
fn restore_never_lowers_local_lock() {
    let (_src, src) = store();
    let id = seed(&src);
    let unlocked = export_thread_json(&src, &id).unwrap();
    src.lock_local(&id).unwrap();
    let locked = export_thread_json(&src, &id).unwrap();

    let (_dst, dst) = store();
    import_json(&dst, &unlocked).unwrap();
    assert!(!dst.load_thread(&id).unwrap().unwrap().meta.local_locked);
    import_json(&dst, &locked).unwrap();
    assert!(dst.load_thread(&id).unwrap().unwrap().meta.local_locked);
    import_json(&dst, &unlocked).unwrap();
    assert!(dst.load_thread(&id).unwrap().unwrap().meta.local_locked);
}

#[test]
fn deletion_wins() {
    let (_dir, store) = store();
    let id = seed(&store);
    let bytes = export_thread_json(&store, &id).unwrap();
    store.delete_thread(&id).unwrap();
    assert_eq!(import_json(&store, &bytes).unwrap().skipped, 1);
    assert!(store.load_thread(&id).unwrap().is_none());
}

#[test]
fn schema_required() {
    let (_dir, store) = store();
    assert!(import_json(&store, br#"{"threads":[]}"#).is_err());
    assert!(import_json(&store, br#"{"schema":"v2","threads":[]}"#).is_err());
}

#[test]
fn markdown_golden() {
    let (_dir, store) = store();
    let id = seed(&store);
    let t = load(&store, &id).unwrap();
    let md = export_thread_markdown(&store, &id).unwrap();
    let mut lines = md.lines();
    assert_eq!(
        lines.by_ref().take(7).collect::<Vec<_>>().join("\n"),
        format!(
            r#"---
id: "{id}"
title: "Q: 1"
scope: {{"kind":"all_meetings"}}
created_at: "{}"
updated_at: "{}"
forked_from_thread_id: null"#,
            t.meta.created_at, t.meta.updated_at
        )
    );
    let messages = lines.next().unwrap().strip_prefix("messages: ").unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(messages).unwrap(),
        json!([{"msg_id": t.messages[0].msg_id, "provenance": {"runner":"local"},
            "citations":[{"meeting_id":"1-2","at_ms":42}]}])
    );
    assert_eq!(
        lines.collect::<Vec<_>>(),
        ["---", "", "## Assistant", "", "Answer"]
    );
}

#[test]
fn folder_contents() {
    let (_dir, store) = store();
    let id = seed(&store);
    for format in ["json", "md"] {
        let out = tempfile::tempdir().unwrap();
        assert_eq!(folder_export(&store, out.path(), format).unwrap(), 1);
        let name = format!("{id}.{format}");
        assert!(out.path().join(&name).is_file());
        let manifest = fs::read(out.path().join("manifest.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&manifest).unwrap()["files"],
            json!([name])
        );
    }
}
