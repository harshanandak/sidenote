use serde::Serialize;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Instant,
};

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
}

#[derive(Serialize)]
struct Receipt {
    schema: u8,
    clock: &'static str,
    marks_us: Marks,
    expected_elements: usize,
    matched_elements: usize,
}

struct Probe {
    entry: Instant,
    output: PathBuf,
    expected: Vec<(String, String)>,
    marks: Mutex<Option<Marks>>,
}

pub fn active() -> bool {
    PROBE.get().is_some()
}

pub fn start(args: &[OsString], entry: Instant, get: EnvLookup) -> Result<(), &'static str> {
    let Some(root) = get(ROOT) else {
        return Ok(());
    };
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
    let root = validate_roots(Path::new(&root), &get)?;
    let cwd = std::env::current_dir().and_then(|p| p.canonicalize());
    if cwd.ok().as_ref() != Some(&root) {
        return Err("STARTUP_PROBE_INVALID_WORKING_DIRECTORY");
    }
    let relay = crate::core::relay_preview::Settings::load(&root.join("data"))
        .map_err(|_| "STARTUP_PROBE_RELAY_SETTINGS")?;
    if relay.enabled {
        return Err("STARTUP_PROBE_RELAY_SETTINGS");
    }
    let invalid = "STARTUP_PROBE_EXPECTED_CONTENT";
    let value = get(EXPECT).ok_or(invalid)?;
    let expected: Vec<(String, String)> =
        serde_json::from_str(value.to_str().ok_or(invalid)?).map_err(|_| invalid)?;
    if !(1..=32).contains(&expected.len())
        || expected
            .iter()
            .any(|(key, text)| key.is_empty() || text.is_empty())
    {
        return Err(invalid);
    }
    PROBE
        .set(Probe {
            entry,
            output: root.join("receipts").join("launch.json"),
            expected,
            marks: Mutex::new(Some(vec![(Stage::RustEntry, 0)])),
        })
        .map_err(|_| "STARTUP_PROBE_ALREADY_STARTED")
}

fn validate_roots(
    root: &Path,
    get: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, &'static str> {
    let invalid = "STARTUP_PROBE_INVALID_ROOTS";
    if !root.is_absolute()
        || root
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        || !root
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("sidenote-startup-"))
    {
        return Err(invalid);
    }
    let root = root.canonicalize().map_err(|_| invalid)?;
    for (name, relative) in ROOTS {
        let supplied = PathBuf::from(get(name).ok_or(invalid)?);
        let child = root.join(relative);
        if !supplied.is_absolute()
            || supplied.canonicalize().ok().as_ref() != Some(&child)
            || !child.is_dir()
        {
            return Err(invalid);
        }
    }
    for relative in ["localappdata/Sidenote/updates", "receipts"] {
        let child = root.join(relative);
        if child.canonicalize().ok().as_ref() != Some(&child) || !child.is_dir() {
            return Err(invalid);
        }
    }
    Ok(root)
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

pub fn first_drawn<S: 'static>(rt: &rune::Runtime<S>) {
    let Some(probe) = PROBE.get() else { return };
    let Some(mut marks_us) = probe.marks.lock().unwrap().take() else {
        return;
    };
    marks_us.push((Stage::Drawn, elapsed(probe.entry, Instant::now())));
    for (name, at) in rune::marks::marks() {
        let stage = match name {
            "window.created" => Stage::NativeCreated,
            "frame.first.copied" => Stage::Copied,
            "frame.first.presented" => Stage::Presented,
            "window.shown" => Stage::Shown,
            "text.complete" => Stage::TextComplete,
            _ => continue,
        };
        marks_us.push((stage, elapsed(probe.entry, at)));
    }
    let elements = rt.elements();
    let (width, height) = rt.window_viewport();
    let matched_elements = probe
        .expected
        .iter()
        .filter(|(key, text)| {
            elements.iter().any(|el| {
                let [x, y, w, h] = el.visible;
                let visible =
                    w > 0.0 && h > 0.0 && x < width && y < height && x + w > 0.0 && y + h > 0.0;
                visible
                    && el.opacity > 0.0
                    && !el.exiting
                    && !el.revealing
                    && el.key.as_ref() == Some(key)
                    && el.text.as_ref() == Some(text)
            })
        })
        .count();
    let receipt = Receipt {
        schema: 1,
        clock: CLOCK,
        marks_us,
        expected_elements: probe.expected.len(),
        matched_elements,
    };
    std::thread::Builder::new()
        .spawn(move || {
            let written = std::fs::File::create_new(&probe.output)
                .is_ok_and(|file| serde_json::to_writer(file, &receipt).is_ok());
            std::process::exit(i32::from(!written || !receipt.valid()));
        })
        .unwrap_or_else(|_| fail("STARTUP_PROBE_RECEIPT_WRITER"));
}

impl Receipt {
    fn valid(&self) -> bool {
        use Stage::*;
        let mut times = [None; Shown as usize + 1];
        for &(stage, at) in &self.marks_us {
            if at == u128::MAX || times[stage as usize].replace(at).is_some() {
                return false;
            }
        }
        let ordered = |pair: &[Option<u128>]| pair[0].zip(pair[1]).is_some_and(|(a, b)| a <= b);
        let stamp = |stage: Stage| times[stage as usize];
        let submitted = stamp(Copied).or_else(|| stamp(Presented));
        let revealed = [stamp(ViewBuilt), submitted, stamp(Shown), stamp(Drawn)];
        self.clock == CLOCK
            && times[RustEntry as usize] == Some(0)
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
        assert_eq!(start(&[], Instant::now(), get), Ok(()));
        assert!(!active());
    }

    fn sample(stages: &[Stage]) -> Receipt {
        Receipt {
            schema: 1,
            clock: CLOCK,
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
            "schema": 1, "clock": CLOCK, "marks_us": [["rust_entry", 0], ["encoded", 1]],
            "expected_elements": 1, "matched_elements": 1
        });
        assert_eq!(serde_json::to_value(&receipt).unwrap(), expected);
    }

    #[test]
    fn receipt_requires_first_frame_content_and_ordered_unique_local_marks() {
        use Stage::*;
        let stages = [
            RustEntry,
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

    #[test]
    fn requires_every_isolated_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sidenote-startup-proof");
        let extra = ["localappdata/Sidenote/updates", "receipts"];
        for relative in ROOTS.iter().map(|&(_, path)| path).chain(extra) {
            std::fs::create_dir_all(root.join(relative)).unwrap();
        }
        let get = |key: &str| {
            ROOTS
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, p)| root.join(p).into_os_string())
        };
        assert!(validate_roots(&root, get).is_ok());
        for &(missing, _) in ROOTS {
            assert!(validate_roots(&root, |key| get(key).filter(|_| key != missing)).is_err());
        }
    }
}
