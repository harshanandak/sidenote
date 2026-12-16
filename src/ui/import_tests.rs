use super::*;
use crate::ui::{
    hex::settings::{Page, navigate, tests::settings_runtime},
    isolated_process,
};
use rune::{FileDialogKind, Runtime};
use std::time::{Duration, Instant};

const CSV: &str = "id,title,date,summary,transcript\n\
    g-1,Roadmap,2026-01-05,Agreed the plan,Synthetic words\n\
    g-2,Hiring,2026-01-06,Opened one role,Synthetic words\n\
    g-2,Hiring,2026-01-06,Opened one role,Synthetic words\n";

fn in_parent(name: &str) -> bool {
    isolated_process::run(
        "SIDENOTE_IMPORT_UI_TEST",
        &format!("ui::import::tests::{name}"),
        |_| {},
    )
}

fn runtime() -> Runtime<State> {
    let mut s = State::new();
    s.open_hex();
    navigate(&mut s, Page::General, 0);
    settings_runtime(s, (1000.0, 1400.0))
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.1);
}

fn pick(rt: &mut Runtime<State>, key: &str, kind: FileDialogKind, path: Option<PathBuf>) {
    tap(rt, key);
    assert_eq!(rt.file_dialog().map(|(kind, _)| kind), Some(kind));
    rt.resolve_file_dialog(path).unwrap();
    rt.frame(0.1);
}

/// Delivers the worker's answer the way the window's poll does.
fn wait(rt: &mut Runtime<State>) {
    let end = Instant::now() + Duration::from_secs(20);
    while rt.state.import.busy() {
        assert!(Instant::now() < end, "the import worker did not answer");
        std::thread::sleep(Duration::from_millis(5));
        rt.update(|s, tx| {
            crate::ui::apply_pending(s, false, tx);
            s.import_tick(tx);
        });
    }
    rt.frame(0.1);
}

fn shows(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref() == Some(text))
}

fn saved() -> usize {
    std::fs::read_dir(sidenote::core::meetings_dir()).map_or(0, |entries| entries.count())
}

#[test]
fn granola_file_previews_then_imports_once() {
    if in_parent("granola_file_previews_then_imports_once") {
        return;
    }
    let file = sidenote::core::state_dir().join("export.csv");
    std::fs::write(&file, CSV).unwrap();
    let mut rt = runtime();
    pick(
        &mut rt,
        "import-granola",
        FileDialogKind::Open,
        Some(file.clone()),
    );
    wait(&mut rt);
    assert!(shows(&rt, "2 meetings ready to import"));
    assert!(shows(&rt, "1 meeting repeated in this file"));
    assert_eq!(saved(), 0, "a preview writes nothing");

    tap(&mut rt, "import-confirm");
    wait(&mut rt);
    assert_eq!(saved(), 2);
    assert_eq!(rt.state.toast.as_ref().unwrap().0, "Imported 2 meetings");
    assert!(rt.find("import-preview").is_none());

    pick(&mut rt, "import-granola", FileDialogKind::Open, Some(file));
    wait(&mut rt);
    assert!(shows(&rt, "Nothing new to import"));
    assert!(rt.find("import-confirm").is_none());
    tap(&mut rt, "import-cancel");
    assert!(rt.find("import-preview").is_none());
    assert_eq!(saved(), 2);
    isolated_process::acknowledge_pass();
}

#[test]
fn hex_folder_previews_then_imports() {
    if in_parent("hex_folder_previews_then_imports") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    for (id, status) in [
        ("1765000000000-12", "complete"),
        ("1765100000000-34", "recording"),
    ] {
        let folder = root.path().join("meetings").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = format!(r#"{{"id":"{id}","title":"Planning","status":"{status}"}}"#);
        let line = r#"{"source":"system","start_ms":1000,"end_ms":2000,"text":"Synthetic words"}"#;
        std::fs::write(folder.join("manifest.json"), manifest).unwrap();
        std::fs::write(folder.join("transcript.ndjson"), line).unwrap();
        std::fs::write(folder.join("transcript.md"), "Synthetic words").unwrap();
    }
    let mut rt = runtime();
    pick(
        &mut rt,
        "import-hex",
        FileDialogKind::Folder,
        Some(root.path().to_owned()),
    );
    wait(&mut rt);
    assert!(shows(&rt, "1 meeting ready to import"));
    assert!(shows(&rt, "1 meeting not finished"));
    tap(&mut rt, "import-confirm");
    wait(&mut rt);
    assert_eq!(saved(), 1);
    assert_eq!(rt.state.toast.as_ref().unwrap().0, "Imported 1 meeting");
    isolated_process::acknowledge_pass();
}

#[test]
fn cancelled_picker_and_unusable_file_leave_the_card_usable() {
    if in_parent("cancelled_picker_and_unusable_file_leave_the_card_usable") {
        return;
    }
    let file = sidenote::core::state_dir().join("other.csv");
    std::fs::write(&file, "colour,size\nred,4\n").unwrap();
    let mut rt = runtime();
    pick(&mut rt, "import-granola", FileDialogKind::Open, None);
    assert!(matches!(rt.state.import.phase, Phase::Idle));
    pick(&mut rt, "import-granola", FileDialogKind::Open, Some(file));
    wait(&mut rt);
    assert!(rt.find("import-error").is_some());
    assert_eq!(saved(), 0);
    pick(&mut rt, "import-hex", FileDialogKind::Folder, None);
    assert!(rt.find("import-error").is_none());
    isolated_process::acknowledge_pass();
}
