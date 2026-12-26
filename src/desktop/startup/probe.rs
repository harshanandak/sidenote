use serde::Serialize;
use sha2::Digest;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
mod fixture;
use fixture::PrivateRoot;
#[cfg(test)]
mod useful_tests;

const ROOT: &str = "SIDENOTE_STARTUP_PROBE_ROOT";
const EXPECT: &str = "SIDENOTE_STARTUP_PROBE_EXPECT";
const CLOCK: &str = "rust_entry_monotonic_us";
const ROOTS: &[(&str, &str)] = &[
    ("APPDATA", "appdata"),
    ("LOCALAPPDATA", "localappdata"),
    ("USERPROFILE", "home"),
    ("HOME", "home"),
    ("TEMP", "tmp"),
    ("TMP", "tmp"),
    ("SIDENOTE_DATA_DIR", "data"),
    ("SIDENOTE_HEX_DIR", "hex/meetings"),
    ("SIDENOTE_PEERS_DIR", "peers"),
    ("PATH", "bin"),
];
static PROBE: OnceLock<Probe> = OnceLock::new();
type Marks = Vec<(Stage, u128)>;
type EnvLookup = fn(&str) -> Option<OsString>;
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    RustEntry,
    LocksAcquired,
    ConstructorComplete,
    SetupComplete,
    NativeCreated,
    ViewBuilt,
    Encoded,
    Presented,
    TextComplete,
    Drawn,
    Copied,
    Shown,
    FixtureCopied,
    Useful,
}
#[derive(Serialize)]
struct Receipt {
    schema: u8,
    clock: &'static str,
    rust_entry_unix_us: u128,
    content_token: u64,
    marks_us: Marks,
    expected_elements: usize,
    matched_elements: usize,
}
struct Probe {
    _fixture: PrivateRoot,
    entry: Instant,
    rust_entry_unix_us: u128,
    content_token: u64,
    output: PathBuf,
    expected: Vec<(String, String)>,
    marks: Mutex<Option<Marks>>,
}

pub fn active() -> bool {
    PROBE.get().is_some()
}

pub fn start(args: &[OsString], entry: Instant, get: EnvLookup) -> Result<bool, &'static str> {
    let Some(root) = get(ROOT) else {
        return Ok(false);
    };
    let rust_entry_unix_us = SystemTime::now()
        .checked_sub(entry.elapsed())
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(u128::MAX, |d| d.as_micros());
    static START: Mutex<()> = Mutex::new(());
    let _start = START.lock().unwrap();
    if active() {
        return Err("STARTUP_PROBE_ALREADY_STARTED");
    }
    if !cfg!(windows) || !args.is_empty() {
        return Err("STARTUP_PROBE_REQUIRES_WINDOWS_DESKTOP");
    }
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().to_ascii_uppercase();
        if !ROOTS.iter().any(|(allowed, _)| *allowed == name)
            && !matches!(
                name.as_str(),
                ROOT | EXPECT | "SYSTEMROOT" | "WINDIR" | "SYSTEMDRIVE" | "NUMBER_OF_PROCESSORS"
            )
        {
            return Err("STARTUP_PROBE_UNEXPECTED_ENVIRONMENT");
        }
    }
    let invalid = "STARTUP_PROBE_EXPECTED_CONTENT";
    let value = get(EXPECT).ok_or(invalid)?;
    let raw = value.to_str().ok_or(invalid)?;
    let expected: Vec<(String, String)> = serde_json::from_str(raw).map_err(|_| invalid)?;
    if !(1..=32).contains(&expected.len())
        || expected
            .iter()
            .any(|(key, text)| key.is_empty() || text.is_empty())
    {
        return Err(invalid);
    }
    let source = Path::new(&root);
    let fixture = prepare_fixture(source)?;
    let fixture_copied = Instant::now();
    std::env::set_current_dir(fixture.path())
        .map_err(|_| "STARTUP_PROBE_INVALID_WORKING_DIRECTORY")?;
    // Entry runs before dispatch, worker creation, or any application path lookup.
    for (name, relative) in ROOTS {
        unsafe { std::env::set_var(name, fixture.path().join(relative)) };
    }
    PROBE
        .set(Probe {
            _fixture: fixture,
            entry,
            rust_entry_unix_us,
            content_token: content_token(raw),
            output: source.join("receipts").join("launch.json"),
            expected,
            marks: Mutex::new(Some(vec![
                (Stage::RustEntry, 0),
                (Stage::FixtureCopied, elapsed(entry, fixture_copied)),
            ])),
        })
        .map_err(|_| "STARTUP_PROBE_ALREADY_STARTED")?;
    Ok(true)
}

fn prepare_fixture(source: &Path) -> Result<PrivateRoot, &'static str> {
    let fixture = PrivateRoot::copy(source).map_err(|_| "STARTUP_PROBE_INVALID_FIXTURE")?;
    let required = ROOTS
        .iter()
        .map(|&(_, path)| path)
        .chain(["receipts", "localappdata/Sidenote/updates"]);
    for relative in required {
        if !fixture.path().join(relative).is_dir() {
            return Err("STARTUP_PROBE_INVALID_ROOTS");
        }
    }
    validate_device(&fixture.path().join("data"))?;
    Ok(fixture)
}

fn validate_device(data: &Path) -> Result<(), &'static str> {
    use crate::{core::relay_preview::Settings, service::DeviceRole};
    if !matches!(crate::service::load_role(data), Ok(DeviceRole::Full)) {
        return Err("STARTUP_PROBE_REQUIRES_FULL_ROLE");
    }
    let relay: Settings = crate::core::store_io::read(&data.join("local/relay/settings.json"))
        .map_err(|_| "STARTUP_PROBE_INVALID_RELAY_SETTINGS")?;
    if relay.enabled {
        return Err("STARTUP_PROBE_RELAY_DISABLED");
    }
    Ok(())
}

fn content_token(raw: &str) -> u64 {
    let digest = sha2::Sha256::digest(raw.as_bytes());
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

fn elapsed(entry: Instant, at: Instant) -> u128 {
    at.checked_duration_since(entry)
        .map(|d| d.as_micros())
        .unwrap_or(u128::MAX)
}

pub fn mark(stage: Stage, at: impl FnOnce() -> Instant) {
    if let Some(probe) = PROBE.get()
        && let Some(marks) = probe.marks.lock().unwrap().as_mut()
        && (stage != Stage::ViewBuilt || !marks.iter().any(|&(seen, _)| seen == stage))
    {
        marks.push((stage, elapsed(probe.entry, at())));
    }
}

fn within(path: &str, parent: &str) -> bool {
    path == parent || path.starts_with(&format!("{parent}/"))
}
fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    let [ax, ay, aw, ah] = a;
    let [bx, by, bw, bh] = b;
    aw > 0.0
        && ah > 0.0
        && bw > 0.0
        && bh > 0.0
        && ax < bx + bw
        && bx < ax + aw
        && ay < by + bh
        && by < ay + ah
}
fn exiting_overlap(elements: &[rune::ElementInfo], el: &rune::ElementInfo) -> bool {
    elements.iter().any(|other| {
        other.exiting
            && other.opacity > 0.001
            && other.layer_opacity > 0.001
            && overlaps(other.visible, el.rect)
    })
}
fn exposed<S: 'static>(
    rt: &rune::Runtime<S>,
    elements: &[rune::ElementInfo],
    el: &rune::ElementInfo,
) -> bool {
    let [x, y, w, h] = el.rect;
    let [vx, vy, vw, vh] = el.visible;
    let (width, height) = rt.window_viewport();
    let inside = (w > 0.0 && h > 0.0 && x >= -0.5 && y >= -0.5)
        && (x + w <= width + 0.5 && y + h <= height + 0.5);
    let unclipped = vx <= x + 0.5 && vy <= y + 0.5 && vw + 0.5 >= w && vh + 0.5 >= h;
    let picked = rt
        .element_at(x + w * 0.5, y + h * 0.5)
        .is_some_and(|picked| picked.path() == el.path);
    inside && unclipped && picked && !exiting_overlap(elements, el)
}
fn useful_content<S: 'static>(rt: &rune::Runtime<S>, expected: &[(String, String)]) -> usize {
    let elements = rt.elements();
    expected
        .iter()
        .filter(|(key, text)| {
            elements.iter().any(|anchor| {
                anchor.key.as_ref() == Some(key)
                    && elements.iter().any(|el| {
                        el.text.as_ref() == Some(text)
                            && within(&el.path, &anchor.path)
                            && el.opacity >= 0.999
                            && !el.exiting
                            && !el.inert
                            && !el.revealing
                            && exposed(rt, &elements, el)
                    })
            })
        })
        .count()
}

pub fn first_drawn<S: 'static>(rt: &rune::Runtime<S>) {
    let Some(probe) = PROBE.get() else { return };
    let matched_elements = useful_content(rt, &probe.expected);
    let mut guard = probe.marks.lock().unwrap();
    let Some(marks_us) = guard.as_mut() else {
        return;
    };
    let now = elapsed(probe.entry, Instant::now());
    for (name, at) in rune::marks::marks() {
        let stage = match name {
            "window.created" => Stage::NativeCreated,
            "frame.first.copied" => Stage::Copied,
            "frame.first.presented" => Stage::Presented,
            "window.shown" => Stage::Shown,
            "text.complete" => Stage::TextComplete,
            _ => continue,
        };
        if !marks_us.iter().any(|&(seen, _)| seen == stage) {
            marks_us.push((stage, elapsed(probe.entry, at)));
        }
    }
    if matched_elements != probe.expected.len() {
        return;
    }
    marks_us.extend([(Stage::Drawn, now), (Stage::Useful, now)]);
    let marks_us = guard.take().unwrap();
    let receipt = Receipt {
        schema: 2,
        clock: CLOCK,
        rust_entry_unix_us: probe.rust_entry_unix_us,
        content_token: probe.content_token,
        marks_us,
        expected_elements: probe.expected.len(),
        matched_elements,
    };
    std::thread::Builder::new()
        .spawn(move || {
            #[cfg(windows)]
            let _receipt_parent = crate::core::store_io::checked_parent(&probe.output)
                .unwrap_or_else(|_| fail("STARTUP_PROBE_RECEIPT_WRITER"));
            let written = std::fs::File::create_new(&probe.output)
                .is_ok_and(|file| serde_json::to_writer(file, &receipt).is_ok());
            std::process::exit(i32::from(!written || !receipt.valid()));
        })
        .unwrap_or_else(|_| fail("STARTUP_PROBE_RECEIPT_WRITER"));
}

impl Receipt {
    fn valid(&self) -> bool {
        use Stage::*;
        let mut times = [None; Useful as usize + 1];
        for &(stage, at) in &self.marks_us {
            if at == u128::MAX || times[stage as usize].replace(at).is_some() {
                return false;
            }
        }
        let ordered = |pair: &[Option<u128>]| pair[0].zip(pair[1]).is_some_and(|(a, b)| a <= b);
        let stamp = |stage: Stage| times[stage as usize];
        let submitted = stamp(Copied).or_else(|| stamp(Presented));
        let revealed = [stamp(ViewBuilt), submitted, stamp(Shown), stamp(Drawn)];
        self.schema == 2
            && self.clock == CLOCK
            && self.rust_entry_unix_us != u128::MAX
            && times[RustEntry as usize] == Some(0)
            && stamp(FixtureCopied).is_some()
            && stamp(FixtureCopied) <= stamp(LocksAcquired)
            && stamp(Useful) >= stamp(Drawn)
            && self.expected_elements > 0
            && self.matched_elements == self.expected_elements
            && times[..=Drawn as usize].windows(2).all(ordered)
            && revealed.windows(2).all(ordered)
    }
}

#[cfg(windows)]
pub fn instance_lock() -> Option<std::os::windows::io::OwnedHandle> {
    use std::{os::windows::io::FromRawHandle, ptr::null};
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };
    if !active() {
        return None;
    }
    // Same mutex as the desktop launch, without the duplicate-launch activation path.
    let name: Vec<_> = "Local\\HexMeetingsWindow\0".encode_utf16().collect();
    let raw = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if raw.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        fail("STARTUP_PROBE_INSTANCE_LOCK");
    }
    Some(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) })
}

pub fn fail(code: &str) -> ! {
    eprintln!("{code}");
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_content_without_root_leaves_probe_inactive() {
        let get = |name: &str| (name == EXPECT).then(|| OsString::from(r#"[["key","text"]]"#));
        assert_eq!(start(&[], Instant::now(), get), Ok(false));
        assert!(!active());
    }

    fn sample(stages: &[Stage]) -> Receipt {
        Receipt {
            schema: 2,
            clock: CLOCK,
            rust_entry_unix_us: 1,
            content_token: 1,
            marks_us: stages
                .iter()
                .enumerate()
                .map(|(index, &stage)| (stage, index as u128))
                .collect(),
            expected_elements: 1,
            matched_elements: 1,
        }
    }

    #[test]
    fn encoded_only_is_not_a_native_content_receipt() {
        let receipt = sample(&[Stage::RustEntry, Stage::Encoded]);
        assert!(!receipt.valid());
        let expected = serde_json::json!({
            "schema": 2, "clock": CLOCK, "rust_entry_unix_us": 1, "content_token": 1,
            "marks_us": [["rust_entry", 0], ["encoded", 1]],
            "expected_elements": 1, "matched_elements": 1
        });
        assert_eq!(serde_json::to_value(&receipt).unwrap(), expected);
    }

    #[test]
    fn receipt_requires_first_frame_content_and_ordered_unique_local_marks() {
        use Stage::*;
        let stages = [
            RustEntry,
            FixtureCopied,
            LocksAcquired,
            ConstructorComplete,
            SetupComplete,
            NativeCreated,
            ViewBuilt,
            Copied,
            Shown,
            Encoded,
            Presented,
            TextComplete,
            Drawn,
            Useful,
        ];
        let mut receipt = sample(&stages);
        assert!(receipt.valid());
        receipt.clock = "parent_monotonic_us";
        assert!(!receipt.valid());
        receipt.clock = CLOCK;
        receipt.matched_elements = 0;
        assert!(!receipt.valid());
        receipt.matched_elements = 1;
        receipt.marks_us[3].1 = 0;
        assert!(!receipt.valid());
        receipt.marks_us[3].1 = 3;
        receipt.marks_us.push((Shown, 7));
        assert!(!receipt.valid());
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sidenote-startup-proof");
        let extra = ["localappdata/Sidenote/updates", "receipts"];
        for relative in ROOTS.iter().map(|&(_, path)| path).chain(extra) {
            std::fs::create_dir_all(root.join(relative)).unwrap();
        }
        (temp, root)
    }

    #[test]
    fn requires_every_isolated_root() {
        let (_temp, root) = fixture();
        assert!(prepare_fixture(&root).is_ok());
        for &(_, relative) in ROOTS {
            let path = root.join(relative);
            let missing = path.with_extension("missing");
            std::fs::rename(&path, &missing).unwrap();
            assert!(matches!(
                prepare_fixture(&root),
                Err("STARTUP_PROBE_INVALID_ROOTS")
            ));
            std::fs::rename(&missing, &path).unwrap();
        }
    }

    #[test]
    fn bad_config_logging_does_not_modify_linked_source_log() {
        let (temp, root) = fixture();
        let outside = temp.path().join("outside.log");
        std::fs::write(&outside, b"outside").unwrap();
        std::fs::hard_link(&outside, root.join("data/sidenote.log")).unwrap();
        std::fs::write(root.join("data/config.json"), b"{bad json").unwrap();
        let copy = prepare_fixture(&root).unwrap();
        let data = copy.path().join("data");
        assert!(crate::core::Config::load_in(&data).is_err());
        crate::listener::log_at(&data.join("sidenote.log"), "config rejected");
        assert_eq!(std::fs::read(outside).unwrap(), b"outside");
    }

    #[cfg(unix)]
    #[test]
    fn config_swapped_after_admission_is_never_read() {
        let (temp, root) = fixture();
        let source = root.join("data/config.json");
        let outside = temp.path().join("outside.json");
        std::fs::write(&source, b"{bad fixture config").unwrap();
        std::fs::write(&outside, br#"{"version":1,"features":{}}"#).unwrap();
        let copy = prepare_fixture(&root).unwrap();
        let data = copy.path().join("data");
        std::fs::remove_file(&source).unwrap();
        std::os::unix::fs::symlink(outside, source).unwrap();
        assert!(crate::core::Config::read_config(&data).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_log_file() {
        let (temp, root) = fixture();
        let outside = temp.path().join("outside.log");
        std::fs::write(&outside, b"outside").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("data/sidenote.log")).unwrap();
        assert!(matches!(
            prepare_fixture(&root),
            Err("STARTUP_PROBE_INVALID_FIXTURE")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_directory() {
        let (temp, root) = fixture();
        std::os::unix::fs::symlink(temp.path(), root.join("appdata/linked")).unwrap();
        assert!(matches!(
            prepare_fixture(&root),
            Err("STARTUP_PROBE_INVALID_FIXTURE")
        ));
    }
}
