use super::*;
use sidenote_recorder::hex_models::{HexEnv, HexPlatform, hex_models_dirs_for};
use std::{collections::BTreeMap, time::SystemTime};

const FIRST: &str = "1765000000000-12";
const SECOND: &str = "1765100000000-34";

struct Fixture {
    _temp: tempfile::TempDir,
    hex: PathBuf,
    meetings: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let fixture = Self {
            hex: temp.path().join("hex/meetings"),
            meetings: temp.path().join("sidenote/meetings"),
            state: temp.path().join("state"),
            _temp: temp,
        };
        fs::create_dir(&fixture.state).unwrap();
        fixture.meeting(SECOND, "complete");
        fixture.meeting(FIRST, "complete");
        fixture
    }

    fn meeting(&self, id: &str, status: &str) {
        let folder = self.hex.join(id);
        fs::create_dir_all(&folder).unwrap();
        let manifest = format!(r#"{{"id":"{id}","title":"Planning","status":"{status}"}}"#);
        let line = r#"{"source":"system","start_ms":1000,"end_ms":2000,"text":"Synthetic words"}"#;
        for (name, body) in [
            (MANIFEST, manifest.as_str()),
            ("transcript.ndjson", line),
            ("transcript.md", "Synthetic words"),
            (live::NOTES_FILE, "Synthetic notes"),
            ("system.wav", "audio"),
        ] {
            fs::write(folder.join(name), body).unwrap();
        }
    }

    fn import(&self) -> Report {
        import(&self.hex, &self.meetings, &self.state).unwrap()
    }
}

fn tree(root: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = fs::metadata(&path).unwrap();
        let mut bytes = Vec::new();
        if meta.is_dir() {
            pending.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else {
            bytes = fs::read(&path).unwrap();
        }
        found.insert(path, (meta.modified().unwrap(), bytes));
    }
    found
}

#[test]
fn preview_then_import_copies_meetings_once_and_leaves_hex_unchanged() {
    let f = Fixture::new();
    f.meeting("1765200000000-56", "recording");
    fs::create_dir(f.hex.join("1765300000000-78")).unwrap();
    fs::create_dir(f.hex.join(".stfolder")).unwrap();
    let before = tree(&f.hex);

    let found = preview(&f.hex, &f.meetings, &f.state).unwrap();
    assert_eq!(found.count(Action::New), 2);
    assert_eq!((found.unfinished, found.unreadable), (1, 1));
    let range = (1_765_000_000_000, 1_765_100_000_000);
    assert_eq!(found.date_range(), Some(range));
    assert!(!f.meetings.exists());
    assert_eq!(fs::read_dir(&f.state).unwrap().count(), 0);

    let report = f.import();
    assert_eq!(report.imported, [FIRST, SECOND]);
    assert!(report.failed.is_empty());
    for name in FILES {
        let source = fs::read(f.hex.join(FIRST).join(name)).ok();
        assert_eq!(fs::read(f.meetings.join(FIRST).join(name)).ok(), source);
    }
    assert!(!f.meetings.join(FIRST).join("system.wav").exists());
    let meeting = crate::core::Meeting::load(&f.meetings.join(FIRST)).unwrap();
    assert_eq!(meeting.title, "Planning");
    CompletedMeeting::capture(&f.meetings, FIRST).unwrap();
    let count = |path: &Path| fs::read_dir(path).unwrap().count();
    assert_eq!(count(f.meetings.parent().unwrap()), 1);
    assert_eq!(count(&f.meetings), 2, "no staged copy is left in the store");

    let notes = f.meetings.join(FIRST).join(live::NOTES_FILE);
    fs::write(notes, "Edited in Sidenote").unwrap();
    let imported = tree(&f.meetings);
    let again = f.import();
    assert!(again.imported.is_empty());
    assert_eq!(again.preview.count(Action::AlreadyImported), 2);
    assert_eq!(tree(&f.meetings), imported);
    assert_eq!(tree(&f.hex), before);
}

#[test]
fn deleted_and_damaged_meetings_are_left_out() {
    use meeting_delete::{Eligibility, Storage};
    let f = Fixture::new();
    f.import();
    let ready = |_: &std::collections::BTreeSet<String>| Ok(Eligibility::Ready);
    Storage::new(&f.meetings, &f.state)
        .unwrap()
        .delete(FIRST, String::new(), 1, ready, |_| Ok(()))
        .unwrap();
    fs::remove_dir_all(&f.meetings).unwrap();
    let transcript = f.hex.join(SECOND).join("transcript.md");
    fs::remove_file(&transcript).unwrap();
    fs::create_dir(&transcript).unwrap();
    f.meeting("1765200000000-56", "complete");

    let report = f.import();
    assert_eq!(report.preview.count(Action::Deleted), 1);
    assert_eq!(report.failed[0].0, SECOND);
    assert_eq!(report.imported, ["1765200000000-56"]);
    assert_eq!(fs::read_dir(&f.meetings).unwrap().count(), 1);
}

#[test]
fn a_meeting_without_a_readable_transcript_is_retried_by_a_later_import() {
    let f = Fixture::new();
    let transcript = f.hex.join(FIRST).join("transcript.ndjson");
    let line = fs::read(&transcript).unwrap();
    fs::remove_file(&transcript).unwrap();
    let report = f.import();
    assert_eq!(report.imported, [SECOND]);
    assert_eq!(report.failed[0].0, FIRST);
    fs::write(&transcript, &line[..line.len() / 2]).unwrap();
    assert_eq!(f.import().failed[0].0, FIRST);
    fs::write(&transcript, &line).unwrap();
    assert_eq!(f.import().imported, [FIRST]);
}

#[test]
fn a_copy_left_by_a_stopped_import_is_not_listed_as_a_meeting() {
    let f = Fixture::new();
    f.import();
    let left = f.meetings.join(".hex-import-stopped");
    fs::create_dir(&left).unwrap();
    fs::rename(f.meetings.join(FIRST), left.join(FIRST)).unwrap();
    let peers = f.state.join("peers");
    let (listed, errors) = crate::core::scan_catalog(&f.state, &f.meetings, &peers);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, SECOND);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(f.import().imported, [FIRST]);
}

#[test]
fn nothing_is_written_into_the_hex_folder() {
    let f = Fixture::new();
    let before = tree(&f.hex);
    let report = import(f.hex.parent().unwrap(), &f.hex, &f.state).unwrap();
    assert_eq!(report.preview.count(Action::AlreadyImported), 2);
    assert!(import(&f.hex, &f.hex.join("copy"), &f.state).is_err());
    assert!(import(&f.hex, &f.meetings, &f.hex.join("state")).is_err());
    assert!(import(&f.hex, &f.meetings, &f.hex).is_err());
    assert_eq!(tree(&f.hex), before);
}

#[test]
fn hex_is_found_in_each_platforms_data_folder() {
    let root = tempfile::tempdir().unwrap();
    let dir = |name: &str| root.path().join(name);
    let set = |name: &str| Some(dir(name).into_os_string());
    let windows = HexEnv {
        local_appdata: set("local"),
        appdata: set("roaming"),
        ..HexEnv::default()
    };
    let home = HexEnv {
        home: set("home"),
        ..HexEnv::default()
    };
    let mut xdg = home.clone();
    xdg.xdg_data_home = set("xdg");
    for (platform, env, folder) in [
        (HexPlatform::Windows, &windows, "roaming/hex/meetings"),
        (HexPlatform::Windows, &windows, "local/hex/meetings"),
        (HexPlatform::Linux, &home, "home/.local/share/hex/meetings"),
        (HexPlatform::Linux, &xdg, "xdg/hex/meetings"),
    ] {
        let found = || first_meetings(hex_models_dirs_for(platform, env));
        assert_ne!(found(), Some(dir(folder)));
        fs::create_dir_all(dir(folder)).unwrap();
        assert_eq!(found(), Some(dir(folder)));
    }
}
