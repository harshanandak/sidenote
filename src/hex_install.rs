//! Explicit, per-user Hex setup. Constructing state and detecting files never use the network.
use crate::core::hex_pin::{self, Failed, Phase, Session};
use crate::hex_dependency::{self, Artifact, Asset, HexDependency};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub const DOWNLOAD_PAGE: &str = "https://github.com/anomalyco/hex/releases";
type Result<T> = std::result::Result<T, &'static str>;

pub use crate::hex_install_state::{Installation, State};

fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 128
        && version.bytes().any(|c| c.is_ascii_digit())
        && version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        && version != "."
        && version != ".."
}

pub(crate) fn detect_raw(root: &Path) -> Installation {
    let pointer = root.join("current-version");
    if let Ok(version) = fs::read_to_string(&pointer) {
        let version = version.trim();
        if valid_version(version) {
            let exe = root.join("versions").join(version).join("hex.exe");
            if exe.is_file() {
                return Installation::Installed {
                    version: version.into(),
                    exe,
                };
            }
        }
        return Installation::Incomplete;
    }
    // An unreadable pointer or legacy files must not be mistaken for permission to overwrite Hex.
    if !matches!(pointer.try_exists(), Ok(false))
        || !matches!(root.join("versions").try_exists(), Ok(false))
        || !matches!(root.join("bin").try_exists(), Ok(false))
        || !matches!(root.join("hex.exe").try_exists(), Ok(false))
    {
        Installation::Incomplete
    } else {
        Installation::Missing
    }
}

pub(crate) fn install_root() -> Option<PathBuf> {
    let home = crate::platform::data_home();
    home.is_absolute().then(|| home.join("hex"))
}

static DETECTOR: LazyLock<Mutex<Detector>> = LazyLock::new(Mutex::default);

pub(crate) fn verify_for_reconcile(root: &Path, install: &Installation) -> InstallCheck {
    let Ok(mut detector) = DETECTOR.lock() else {
        return InstallCheck::Rejected;
    };
    let pin = hex_dependency::select_asset(hex_dependency::PACKAGED, std::env::consts::ARCH);
    detector.verify_for_reconcile(install, pin.as_ref().ok(), || detect_raw(root))
}

pub fn detect() -> Installation {
    let (Some(root), Some(journal), Ok(mut detector)) =
        (install_root(), hex_pin::root(), DETECTOR.try_lock())
    else {
        return Installation::Incomplete;
    };
    let pin = hex_dependency::select_asset(hex_dependency::PACKAGED, std::env::consts::ARCH);
    detector.detect_in(&journal, pin.as_ref().ok(), || detect_raw(&root))
}

#[derive(Default)]
struct Detector {
    verified: Option<(Installation, [FileStamp; 2])>,
    rejected: bool,
}

/// How an installed Hex compares with the build this Sidenote pins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InstallCheck {
    /// The installed files are the pinned build, byte for byte.
    #[default]
    Verified,
    /// A different build is installed, so the pin cannot check its files at all.
    Unpinned,
    /// The pinned build is installed, but its files fail verification.
    Rejected,
}

impl Detector {
    fn verify_for_reconcile(
        &mut self,
        install: &Installation,
        pin: Option<&HexDependency>,
        raw: impl FnOnce() -> Installation,
    ) -> InstallCheck {
        self.verified = None;
        let check = match install {
            Installation::Installed { version, .. } => match pin {
                Some(pin) if pin.version == *version => {
                    if verify_installed(install, pin, &mut self.verified, raw, || Ok(())).is_ok() {
                        InstallCheck::Verified
                    } else {
                        InstallCheck::Rejected
                    }
                }
                _ => InstallCheck::Unpinned,
            },
            _ => InstallCheck::Rejected,
        };
        self.rejected = check == InstallCheck::Rejected;
        check
    }

    fn detect_in(
        &mut self,
        root: &Path,
        pin: Option<&HexDependency>,
        raw: impl Fn() -> Installation,
    ) -> Installation {
        let Ok(journal) = Session::open(root) else {
            return Installation::Incomplete;
        };
        if self.rejected || journal.refuses_detection() {
            return Installation::Incomplete;
        }
        let installation = raw();
        if installation == Installation::Missing {
            self.verified = None;
            if journal.invalidate_ready().is_ok() {
                return installation;
            }
            return Installation::Incomplete;
        }
        if pin.is_some_and(|pin| {
            verify_installed(&installation, pin, &mut self.verified, raw, || {
                journal.invalidate_ready()
            })
            .is_ok()
        }) {
            return installation;
        }
        if let Some(accepted) = journal.accepted()
            && pin.is_none_or(|pin| !matches!(&installation, Installation::Installed { version, .. } if *version == pin.version))
            && accepted == install_key(&installation)
        {
            self.verified = None;
            return installation;
        }
        self.verified = None;
        self.rejected = journal
            .set_phase(Phase::Failed(Failed::RejectedInstall))
            .is_err();
        Installation::Incomplete
    }
}

type FileStamp = (u32, u32, u32, u64, u64, u64);

fn file_stamp(file: &File) -> std::io::Result<FileStamp> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the open file and writable output outlive the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let time = |t: windows_sys::Win32::Foundation::FILETIME| {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    };
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
        time(info.ftCreationTime),
        time(info.ftLastWriteTime),
        (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
    ))
}

/// Identifies the exact files behind an install: the version plus the size and modification time
/// of both binaries, so a same-version swap of either file is a different install.
pub(crate) fn install_key(install: &Installation) -> String {
    let Installation::Installed { version, exe } = install else {
        return String::new();
    };
    let stamp = |path: &Path| match fs::metadata(path) {
        Ok(meta) => format!(
            "{}:{}",
            meta.len(),
            meta.modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |age| age.as_nanos())
        ),
        Err(_) => String::from("absent"),
    };
    format!(
        "{version}:{}/{}",
        stamp(exe),
        stamp(&exe.with_file_name("hex.com"))
    )
}

fn verify_installed(
    installation: &Installation,
    pin: &HexDependency,
    cached: &mut Option<(Installation, [FileStamp; 2])>,
    redetect: impl FnOnce() -> Installation,
    invalidate_ready: impl FnOnce() -> std::io::Result<()>,
) -> Result<()> {
    let Installation::Installed { version, exe } = installation else {
        return Err("Hex setup finished, but Sidenote could not find Hex. Use the download page.");
    };
    if version != &pin.version {
        return Err("Hex setup installed a different build than expected.");
    }
    let invalid = "An installed Hex file did not match the pinned dependency.";
    let open = |path: &Path| OpenOptions::new().read(true).share_mode(1).open(path);
    let mut console = open(&exe.with_file_name("hex.com")).map_err(|_| invalid)?;
    let mut exe = open(exe).map_err(|_| invalid)?;
    let stamps = [
        file_stamp(&console).map_err(|_| invalid)?,
        file_stamp(&exe).map_err(|_| invalid)?,
    ];
    if cached
        .as_ref()
        .is_some_and(|(path, files)| path == installation && *files == stamps)
    {
        return Ok(());
    }
    invalidate_ready().map_err(|_| "Could not invalidate Hex install health.")?;
    for (file, artifact) in [
        (&mut console, &pin.asset.console),
        (&mut exe, &pin.asset.exe),
    ] {
        if !matches_file(file, artifact).unwrap_or(false) {
            return Err(invalid);
        }
    }
    if redetect() != *installation {
        return Err("Hex changed while Sidenote was verifying it. Check again.");
    }
    *cached = Some((installation.clone(), stamps));
    Ok(())
}

fn matches_file(file: &mut File, artifact: &Artifact) -> std::io::Result<bool> {
    Ok(file.metadata()?.len() == artifact.bytes
        && crate::updates::verify_sha256(file, &artifact.sha256)?)
}

trait Backend {
    fn detect(&self) -> Installation;
    fn detect_raw(&self) -> Installation {
        self.detect()
    }
    fn check_allowed(&self) -> Result<()>;
    fn pinned(&mut self) -> Result<HexDependency>;
    fn download(
        &mut self,
        asset: &Asset,
        out: &mut File,
        report: &mut dyn FnMut(State),
    ) -> Result<()>;
    fn verify_signer(&mut self, path: &Path, signer: &str) -> Result<()>;
    fn install(&mut self, path: &Path) -> Result<()>;
}

fn try_install(backend: &mut impl Backend, report: &mut dyn FnMut(State)) -> Result<()> {
    if backend.detect() != Installation::Missing {
        return Err(
            "Hex is already installed or has an incomplete installation. Use the download page.",
        );
    }
    backend.check_allowed()?;
    let pin = backend.pinned()?;
    let dir = tempfile::Builder::new()
        .prefix("sidenote-hex-")
        .tempdir()
        .map_err(|_| "Could not create a temporary download folder.")?;
    let path = dir.path().join("hex-setup.exe");
    {
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)
            .map_err(|_| "Could not create the Hex download.")?;
        backend.download(&pin.asset, &mut out, report)?;
        out.sync_all()
            .map_err(|_| "Could not save the Hex download.")?;
    }
    // Hold a read-only handle denying writes/deletion through signature verification and execution.
    let mut pinned = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .map_err(|_| "Could not lock the Hex download for verification.")?;
    report(State::Verifying);
    if !matches_file(&mut pinned, &pin.asset.installer)
        .map_err(|_| "Could not read the Hex download.")?
    {
        return Err("The Hex download failed its SHA-256 check. It was not run. Try again.");
    }
    backend.verify_signer(&path, &pin.signer)?;
    // Re-check after the download in case another installer or Hex started meanwhile.
    if backend.detect() != Installation::Missing {
        return Err("Hex appeared during setup. It was not replaced. Check again.");
    }
    backend.check_allowed()?;
    report(State::Installing);
    backend.install(&path)?;
    drop(pinned);
    dir.close()
        .map_err(|_| "Hex setup finished, but its temporary download could not be removed.")?;
    verify_installed(
        &backend.detect_raw(),
        &pin,
        &mut None,
        || backend.detect_raw(),
        || Ok(()),
    )
}

/// Must only be called by the UI worker started by an explicit Install Hex click.
pub fn install_after_click(mut report: impl FnMut(State)) {
    let _ = run(&mut WindowsBackend::new(), &mut report);
}

fn run(backend: &mut impl Backend, report: &mut dyn FnMut(State)) -> Result<()> {
    let result = try_install(backend, report);
    report(match result {
        Ok(()) => State::Complete,
        Err(message) => State::Failed(message),
    });
    result
}

struct WindowsBackend {
    agent: ureq::Agent,
}
impl WindowsBackend {
    fn new() -> Self {
        Self {
            agent: ureq::Agent::config_builder()
                .https_only(true)
                .max_redirects(0)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_global(Some(Duration::from_secs(300)))
                .build()
                .into(),
        }
    }
}

fn unelevated() -> Result<()> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    // SAFETY: the token belongs to this process; the buffer matches TokenElevation and is sized.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err("Could not check Windows account permissions. Use the download page.");
        }
        let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
        let mut size = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut _,
            std::mem::size_of_val(&elevation) as u32,
            &mut size,
        );
        CloseHandle(token);
        if ok == 0 || elevation.TokenIsElevated != 0 {
            return Err(
                "Close Sidenote and open it without administrator permissions to install Hex.",
            );
        }
    }
    Ok(())
}

fn wait_hidden(command: &mut Command, timeout: Duration) -> Result<i32> {
    let mut child = command
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(
            |_| "Could not start Hex setup verification or installation. Use the download page.",
        )?;
    let job = crate::platform::ProcessJob::attach(&child).map_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
        "Could not monitor Hex setup. Try again."
    })?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                drop(job);
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    "Hex setup did not finish in time. Try again or use the download page.",
                );
            }
        }
    }
}

impl Backend for WindowsBackend {
    fn detect(&self) -> Installation {
        detect()
    }
    fn detect_raw(&self) -> Installation {
        install_root().map_or(Installation::Incomplete, |root| detect_raw(&root))
    }
    fn check_allowed(&self) -> Result<()> {
        unelevated()?;
        if crate::platform::hex_running()
            .map_err(|_| "Could not check whether Hex is running. Close Hex and try again.")?
        {
            return Err("Close Hex before installing it. Sidenote will not stop a recording.");
        }
        Ok(())
    }
    fn pinned(&mut self) -> Result<HexDependency> {
        hex_dependency::select_asset(hex_dependency::PACKAGED, std::env::consts::ARCH)
    }
    fn download(
        &mut self,
        asset: &Asset,
        out: &mut File,
        report: &mut dyn FnMut(State),
    ) -> Result<()> {
        let mut response = self
            .agent
            .get(&asset.installer_url)
            .call()
            .map_err(|_| "Could not download Hex. Check your connection and try again.")?;
        let mut reader = response.body_mut().as_reader();
        let mut bytes = 0;
        let mut last_percent = u64::MAX;
        let mut buffer = [0; 128 * 1024];
        report(State::Downloading {
            bytes,
            total: asset.installer.bytes,
        });
        loop {
            let count = reader
                .read(&mut buffer)
                .map_err(|_| "The Hex download stopped. Check your connection and try again.")?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            if bytes > asset.installer.bytes {
                return Err("The Hex download is larger than expected. It was not run.");
            }
            out.write_all(&buffer[..count])
                .map_err(|_| "Could not save Hex. Check free disk space and try again.")?;
            let percent = bytes * 100 / asset.installer.bytes;
            if percent != last_percent {
                report(State::Downloading {
                    bytes,
                    total: asset.installer.bytes,
                });
                last_percent = percent;
            }
        }
        Ok(())
    }
    fn verify_signer(&mut self, path: &Path, signer: &str) -> Result<()> {
        let system = std::env::var_os("SystemRoot")
            .ok_or("Could not find Windows signature verification.")?;
        let mut command = crate::platform::windows_powershell_at(
            PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        );
        command.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command",
            "$ErrorActionPreference='Stop'; $s=Get-AuthenticodeSignature -LiteralPath $env:SIDENOTE_HEX_INSTALLER; if ($s.Status -eq 'Valid' -and $null -ne $s.SignerCertificate -and $s.SignerCertificate.GetNameInfo([System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName,$false) -ceq $env:SIDENOTE_HEX_SIGNER) { exit 0 }; exit 1"])
            .env("SIDENOTE_HEX_INSTALLER", path)
            .env("SIDENOTE_HEX_SIGNER", signer);
        if wait_hidden(&mut command, Duration::from_secs(60))? != 0 {
            return Err(
                "Could not verify the Anomaly Innovations signature. The installer was not run. Use the download page.",
            );
        }
        Ok(())
    }
    fn install(&mut self, path: &Path) -> Result<()> {
        unelevated()?;
        let code = wait_hidden(
            Command::new(path).args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/SP-",
                "/CURRENTUSER",
            ]),
            Duration::from_secs(300),
        )?;
        if code != 0 {
            return Err("Hex setup did not complete. Try again or use the download page.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex_dependency::{fixture, select_asset};
    use std::cell::Cell;

    const ABC_HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn windows_backend_selects_the_pinned_installer_for_the_process_target() {
        let selected = WindowsBackend::new().pinned();
        let expected_url = match std::env::consts::ARCH {
            "x86_64" => {
                "https://anoma.ly/release/hex/files/\
                49333fbffe5fb2351c7a9836e6ca8db98d0f1deba4371a1b15229dc43c631c28/HexSetup.exe"
            }
            "aarch64" => {
                "https://anoma.ly/release/hex/files/\
                bac26c013d08857176f261721518cf4c39173605985f2d8e8eddabe5889dbfd1/HexSetup.exe"
            }
            _ => {
                assert!(selected.is_err());
                return;
            }
        };
        let selected = selected.unwrap();
        assert_eq!(selected.version, "0.0.0-dev-1770");
        assert_eq!(selected.asset.installer_url, expected_url);
    }

    fn installed() -> Installation {
        Installation::Installed {
            version: "3.4.0".into(),
            exe: "mock/hex.exe".into(),
        }
    }

    fn verified_fixture(root: &Path) -> (HexDependency, PathBuf) {
        let pin = select_asset(&fixture().to_string(), "x86_64").unwrap();
        let version = root.join("versions").join(&pin.version);
        fs::create_dir_all(&version).unwrap();
        fs::write(root.join("current-version"), &pin.version).unwrap();
        fs::write(version.join("hex.exe"), b"def").unwrap();
        fs::write(version.join("hex.com"), b"ghi").unwrap();
        (pin, version)
    }

    #[test]
    fn startup_detection_reuses_reconciliation_verification() {
        use crate::hex_reconcile::tests::reconcile_fixture_with_verifier;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("hex");
        let journal = temp.path().join("journal");
        let (pin, _) = verified_fixture(&root);
        let installed = detect_raw(&root);
        let mut detector = Detector::default();
        let hashes = Cell::new(0);
        let mut verify = |install: &Installation| {
            detector.verify_for_reconcile(install, Some(&pin), || {
                hashes.set(hashes.get() + 1);
                detect_raw(&root)
            })
        };
        assert_eq!(
            reconcile_fixture_with_verifier(&journal, installed.clone(), &mut verify),
            Ok(Phase::Pending(hex_pin::Pending::AwaitExit))
        );
        assert_eq!(hashes.get(), 1);
        let raw = Cell::new(Some(installed.clone()));
        // A second hash would need to sample the pointer again after reading the files.
        assert_eq!(
            detector.detect_in(&journal, Some(&pin), || raw.take().unwrap()),
            installed
        );
    }

    #[test]
    fn detection_accepts_only_the_build_a_reconcile_accepted() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("hex");
        let journal = temp.path().join("journal");
        let (mut pin, version) = verified_fixture(&root);
        fs::rename(&version, root.join("versions/1.2.3")).unwrap();
        fs::write(root.join("current-version"), "1.2.3").unwrap();
        let raw = || detect_raw(&root);
        assert_eq!(
            Detector::default().detect_in(&journal, Some(&pin), raw),
            Installation::Incomplete
        );
        let accepted = |key: &str| {
            let session = Session::open(&journal).unwrap();
            session
                .set_phase(Phase::Pending(hex_pin::Pending::AwaitExit))
                .unwrap();
            session.accept(Some(key)).unwrap();
        };
        accepted(&install_key(&raw()));
        assert_eq!(
            Detector::default().detect_in(&journal, Some(&pin), raw),
            raw()
        );
        fs::write(root.join("versions/1.2.3/hex.exe"), b"defg").unwrap();
        assert_eq!(
            Detector::default().detect_in(&journal, Some(&pin), raw),
            Installation::Incomplete
        );
        accepted(&install_key(&raw()));
        pin.version = "1.2.3".into();
        assert_eq!(
            Detector::default().detect_in(&journal, Some(&pin), raw),
            Installation::Incomplete,
            "a pinned version must pass SHA-256 whatever was accepted"
        );
    }

    #[test]
    fn detect_refuses_rejected_install() {
        for failure in ["exe", "console", "version", "pointer", "save"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("hex");
            let journal = temp.path().join("journal");
            let (pin, version) = verified_fixture(&root);
            let raw = || detect_raw(&root);
            let mut detector = Detector::default();
            assert_eq!(detector.detect_in(&journal, Some(&pin), raw), raw());

            let samples = Cell::new(0);
            match failure {
                "exe" | "save" => {
                    // Keep the former file ID occupied while writing a same-length replacement.
                    let exe = version.join("hex.exe");
                    fs::rename(&exe, version.join("old.exe")).unwrap();
                    fs::write(&exe, b"bad").unwrap();
                }
                "console" => fs::remove_file(version.join("hex.com")).unwrap(),
                "version" => {
                    fs::rename(&version, root.join("versions/1.2.3")).unwrap();
                    fs::write(root.join("current-version"), "1.2.3").unwrap();
                }
                _ => detector.verified = None,
            }
            let mut detect = || {
                detector.detect_in(&journal, Some(&pin), || {
                    let second = samples.replace(samples.get() + 1) != 0;
                    if failure == "pointer" && second {
                        fs::write(root.join("current-version"), "1.2.3").unwrap();
                    }
                    raw()
                })
            };
            assert_eq!(
                if failure == "save" {
                    hex_pin::fail_save(1, detect)
                } else {
                    detect()
                },
                Installation::Incomplete,
                "{failure}"
            );
            verified_fixture(&root);
            assert_eq!(
                detector.detect_in(&journal, Some(&pin), raw),
                Installation::Incomplete
            );
            assert_eq!(
                Detector::default().detect_in(&journal, Some(&pin), raw),
                if failure == "save" {
                    raw()
                } else {
                    Installation::Incomplete
                },
                "{failure}"
            );
        }
    }

    #[test]
    fn repair_revalidates_after_rejection_is_cleared() {
        use crate::hex_reconcile::tests::{reconcile_fixture, reconcile_fixture_with_verifier};
        use hex_pin::Pending::{AwaitExit, Missing};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("hex");
        let journal = temp.path().join("journal");
        let mut detector = Detector::default();
        let raw = || detect_raw(&root);
        let phase = reconcile_fixture(&journal, raw()).unwrap();
        assert_eq!(phase, Phase::Pending(Missing));
        let detected = detector.detect_in(&journal, None, raw);
        assert_eq!(detected, Installation::Missing);
        assert!(State::default().begin(&detected));
        let versions = root.join("versions");
        fs::create_dir_all(&versions).unwrap();
        assert_eq!(
            detector.detect_in(&journal, None, raw),
            Installation::Incomplete
        );
        fs::remove_dir(versions).unwrap();
        let phase = reconcile_fixture(&journal, raw()).unwrap();
        let refused = Detector::default().detect_in(&journal, None, raw);
        assert_eq!(refused, Installation::Incomplete);
        assert!(!State::default().begin(&refused));
        assert_eq!(phase, Phase::Failed(Failed::RejectedInstall));

        let (pin, _) = verified_fixture(&root);
        assert!(!State::default().begin(&detector.detect_in(&journal, Some(&pin), raw)));
        let phase = reconcile_fixture_with_verifier(&journal, raw(), &mut |install| {
            detector.verify_for_reconcile(install, Some(&pin), raw)
        })
        .unwrap();
        assert_eq!(phase, Phase::Pending(AwaitExit));
        assert_eq!(detector.detect_in(&journal, Some(&pin), raw), raw());
        let install = raw();
        let sample = Cell::new(Some(install.clone()));
        let cached = detector.detect_in(&journal, Some(&pin), || sample.take().unwrap());
        assert_eq!(cached, install);
    }

    #[test]
    fn repair_and_reconcile_reject_same_length_tampered_files() {
        use crate::hex_reconcile::tests::reconcile_fixture_with_verifier;
        use hex_pin::Pending::AwaitExit;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("hex");
        let journal = temp.path().join("journal");
        let (pin, version) = verified_fixture(&root);
        let raw = || detect_raw(&root);
        let mut detector = Detector::default();

        fs::write(version.join("hex.exe"), b"bad").unwrap();
        assert_eq!(
            detector.detect_in(&journal, Some(&pin), raw),
            Installation::Incomplete
        );
        assert_eq!(
            reconcile_fixture_with_verifier(&journal, raw(), &mut |install| {
                detector.verify_for_reconcile(install, Some(&pin), raw)
            }),
            Ok(Phase::Failed(Failed::RejectedInstall))
        );
        assert!(detector.rejected);

        fs::write(version.join("hex.exe"), b"def").unwrap();
        fs::write(version.join("hex.com"), b"bad").unwrap();
        assert_eq!(
            reconcile_fixture_with_verifier(&journal, raw(), &mut |install| {
                detector.verify_for_reconcile(install, Some(&pin), raw)
            }),
            Ok(Phase::Failed(Failed::RejectedInstall))
        );
        assert!(detector.rejected);
        assert_eq!(
            detector.detect_in(&journal, Some(&pin), raw),
            Installation::Incomplete
        );

        fs::write(version.join("hex.com"), b"ghi").unwrap();
        assert_eq!(
            reconcile_fixture_with_verifier(&journal, raw(), &mut |install| {
                detector.verify_for_reconcile(install, Some(&pin), raw)
            }),
            Ok(Phase::Pending(AwaitExit))
        );
        assert!(!detector.rejected);
        assert_eq!(detector.detect_in(&journal, Some(&pin), raw), raw());
    }

    #[test]
    fn repair_clears_in_memory_rejection_after_failed_save() {
        use crate::hex_reconcile::tests::reconcile_fixture_with_verifier;
        use hex_pin::Pending::AwaitExit;

        for reconcile_while_bad in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("hex");
            let journal = temp.path().join("journal");
            let (pin, version) = verified_fixture(&root);
            let raw = || detect_raw(&root);
            let mut detector = Detector::default();

            fs::write(version.join("hex.exe"), b"bad").unwrap();
            assert_eq!(
                hex_pin::fail_save(1, || detector.detect_in(&journal, Some(&pin), raw)),
                Installation::Incomplete
            );
            assert!(detector.rejected);
            assert_eq!(Session::open(&journal).unwrap().phase(), Phase::Unmanaged);

            if reconcile_while_bad {
                assert_eq!(
                    reconcile_fixture_with_verifier(&journal, raw(), &mut |install| {
                        detector.verify_for_reconcile(install, Some(&pin), raw)
                    }),
                    Ok(Phase::Failed(Failed::RejectedInstall))
                );
                assert!(detector.rejected);
                assert_eq!(
                    detector.detect_in(&journal, Some(&pin), raw),
                    Installation::Incomplete
                );
            }

            fs::write(version.join("hex.exe"), b"def").unwrap();
            assert_eq!(
                detector.detect_in(&journal, Some(&pin), raw),
                Installation::Incomplete
            );
            assert_eq!(
                reconcile_fixture_with_verifier(&journal, raw(), &mut |install| {
                    detector.verify_for_reconcile(install, Some(&pin), raw)
                }),
                Ok(Phase::Pending(AwaitExit))
            );
            assert!(!detector.rejected);
            assert_eq!(
                Session::open(&journal).unwrap().phase(),
                Phase::Pending(AwaitExit)
            );
            let install = raw();
            assert_eq!(detector.detect_in(&journal, Some(&pin), raw), install);
            let sample = Cell::new(Some(install.clone()));
            assert_eq!(
                detector.detect_in(&journal, Some(&pin), || sample.take().unwrap()),
                install
            );
        }
    }

    #[test]
    fn detection_uses_current_pointer_and_never_directory_time() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(detect_raw(root), Installation::Missing);
        let current = root.join("versions/3.4.0");
        fs::create_dir_all(&current).unwrap();
        fs::write(current.join("hex.exe"), b"mock").unwrap();
        assert_eq!(detect_raw(root), Installation::Incomplete);
        fs::write(root.join("current-version"), "3.4.0\n").unwrap();
        assert_eq!(
            detect_raw(root),
            Installation::Installed {
                version: "3.4.0".into(),
                exe: current.join("hex.exe")
            }
        );
        fs::create_dir_all(root.join("versions/9.9.9")).unwrap();
        fs::write(root.join("versions/9.9.9/hex.exe"), b"mock").unwrap();
        assert_eq!(
            detect_raw(root),
            Installation::Installed {
                version: "3.4.0".into(),
                exe: current.join("hex.exe")
            }
        );
        for pointer in [
            "../outside",
            "..",
            "C:\\Hex",
            "3.0.0",
            "",
            "3.4.0/../../escape",
        ] {
            fs::write(root.join("current-version"), pointer).unwrap();
            assert_eq!(detect_raw(root), Installation::Incomplete, "{pointer}");
        }
    }

    #[test]
    fn legacy_and_unreadable_installations_are_not_missing() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("hex.exe"), b"mock").unwrap();
        assert_eq!(detect_raw(dir.path()), Installation::Incomplete);
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("current-version")).unwrap();
        assert_eq!(detect_raw(dir.path()), Installation::Incomplete);
    }

    #[test]
    fn sha256_accepts_only_matching_well_formed_digest() {
        for hash in [ABC_HASH.to_string(), ABC_HASH.to_uppercase()] {
            assert!(crate::updates::verify_sha256(&mut &b"abc"[..], &hash).unwrap());
        }
        for hash in ["", "abc", &"0".repeat(64), &"z".repeat(64)] {
            assert!(!crate::updates::verify_sha256(&mut &b"abc"[..], hash).unwrap());
        }
        assert!(!crate::updates::verify_sha256(&mut &b"abd"[..], ABC_HASH).unwrap());
    }

    struct Mock {
        fail: &'static str,
        calls: Vec<&'static str>,
        detects: Cell<u32>,
        installed: bool,
        post_hash_detection: Option<Installation>,
        path: Option<PathBuf>,
        root: tempfile::TempDir,
    }
    impl Mock {
        fn new(fail: &'static str) -> Self {
            Self {
                fail,
                calls: vec![],
                detects: Cell::new(0),
                installed: false,
                post_hash_detection: None,
                path: None,
                root: tempfile::tempdir().unwrap(),
            }
        }
    }
    impl Backend for Mock {
        fn detect(&self) -> Installation {
            let count = self.detects.get();
            self.detects.set(count + 1);
            // The first three samples are at entry, before launch, and before hashing.
            if count >= 3
                && let Some(installation) = &self.post_hash_detection
            {
                return installation.clone();
            }
            if self.installed && self.fail != "redetect" {
                return Installation::Installed {
                    version: if self.fail == "version" {
                        "0.0.0-dev-1771"
                    } else {
                        "0.0.0-dev-1770"
                    }
                    .into(),
                    exe: self.root.path().join("hex.exe"),
                };
            }
            if self.fail == "existing" || (self.fail == "race" && count > 0) {
                installed()
            } else {
                Installation::Missing
            }
        }
        fn check_allowed(&self) -> Result<()> {
            if self.fail == "busy" {
                Err("mock busy or elevated")
            } else {
                Ok(())
            }
        }
        fn pinned(&mut self) -> Result<HexDependency> {
            self.calls.push("metadata");
            select_asset(&fixture().to_string(), "x86_64")
        }
        fn download(
            &mut self,
            _: &Asset,
            out: &mut File,
            report: &mut dyn FnMut(State),
        ) -> Result<()> {
            self.calls.push("download");
            if self.fail == "network" {
                return Err("mock offline");
            }
            report(State::Downloading { bytes: 0, total: 3 });
            let data: &[u8] = match self.fail {
                "hash" => b"abd",
                "truncated" => b"a",
                _ => b"abc",
            };
            out.write_all(data).unwrap();
            if self.fail == "download" {
                return Err("mock interrupted");
            }
            Ok(())
        }
        fn verify_signer(&mut self, path: &Path, signer: &str) -> Result<()> {
            self.calls.push("signature");
            assert_eq!(signer, "Anomaly Innovations, Inc https://anoma.ly/");
            self.path = Some(path.into());
            assert!(
                OpenOptions::new().write(true).open(path).is_err(),
                "verified file must stay pinned"
            );
            if self.fail == "signer" {
                Err("mock wrong publisher or invalid chain")
            } else {
                Ok(())
            }
        }
        fn install(&mut self, path: &Path) -> Result<()> {
            self.calls.push("install");
            assert_eq!(self.path.as_deref(), Some(path));
            assert!(
                fs::remove_file(path).is_err(),
                "installer must remain pinned through execution"
            );
            if self.fail == "install" {
                return Err("mock installer cancellation");
            }
            for (name, failure, pinned_bytes) in
                [("hex.exe", "exe", b"def"), ("hex.com", "console", b"ghi")]
            {
                let bytes = if self.fail == failure {
                    b"abd"
                } else {
                    pinned_bytes
                };
                fs::write(self.root.path().join(name), bytes).unwrap();
            }
            self.installed = true;
            Ok(())
        }
    }

    #[test]
    fn refuses_completion_when_the_installation_changes_during_hashing() {
        let mut mock = Mock::new("");
        for changed in [
            Installation::Installed {
                version: "0.0.0-dev-1771".into(),
                exe: mock.root.path().join("hex.exe"),
            },
            Installation::Installed {
                version: "0.0.0-dev-1770".into(),
                exe: mock.root.path().join("other/hex.exe"),
            },
            Installation::Missing,
            Installation::Incomplete,
        ] {
            mock.installed = false;
            mock.detects.set(0);
            mock.post_hash_detection = Some(changed.clone());
            let mut states = vec![];
            let result = run(&mut mock, &mut |state| states.push(state));
            assert!(result.is_err(), "{changed:?}");
            assert_eq!(
                states.last(),
                Some(&State::Failed(
                    "Hex changed while Sidenote was verifying it. Check again."
                )),
                "{changed:?}"
            );
        }
    }

    #[test]
    fn state_waits_for_click_and_rejects_duplicate_or_installed_clicks() {
        let mut mock = Mock::new("");
        let mut state = State::default();
        assert!(!state.busy());
        assert!(mock.calls.is_empty());
        assert!(!state.begin(&installed()));
        assert!(!state.begin(&Installation::Incomplete));
        assert!(state.begin(&Installation::Missing));
        assert!(!state.begin(&Installation::Missing));
        let mut states = vec![state];
        run(&mut mock, &mut |state| states.push(state)).unwrap();
        assert_eq!(
            states,
            [
                State::Checking,
                State::Downloading { bytes: 0, total: 3 },
                State::Verifying,
                State::Installing,
                State::Complete
            ]
        );
        assert_eq!(mock.calls, ["metadata", "download", "signature", "install"]);
        assert!(!mock.path.unwrap().exists());
    }

    #[test]
    fn failures_stop_before_installer_and_cleanup_verified_downloads() {
        for failure in [
            "existing",
            "busy",
            "network",
            "download",
            "truncated",
            "hash",
            "signer",
            "race",
            "install",
            "redetect",
            "version",
            "exe",
            "console",
        ] {
            let mut mock = Mock::new(failure);
            let mut states = vec![];
            let result = run(&mut mock, &mut |state| states.push(state));
            assert!(result.is_err(), "{failure}");
            assert!(matches!(states.last(), Some(State::Failed(_))), "{failure}");
            let post_install = ["install", "redetect", "version", "exe", "console"];
            let called = mock.calls.contains(&"install");
            assert_eq!(called, post_install.contains(&failure), "{failure}");
            if matches!(failure, "hash" | "truncated") {
                assert!(!mock.calls.contains(&"signature"), "{failure}");
            }
            if let Some(path) = mock.path {
                assert!(!path.exists(), "{failure}");
            }
            let mut state = State::Failed(result.unwrap_err());
            assert!(state.begin(&Installation::Missing));
        }
    }
}
