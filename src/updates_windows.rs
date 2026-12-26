//! Public and local Velopack feeds. Checks and downloads never apply an update.
use crate::core::Channel;
use crate::hex_engine::{self, EngineState, HexEngine, HexError};
pub use crate::update_state::{CheckRequest, InstallRefusal, ListenerStatus, Phase, Status};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use velopack::{
    UpdateCheck, UpdateInfo, UpdateManager, UpdateOptions, VelopackAsset,
    bundle::Manifest,
    locator::VelopackLocatorConfig,
    sources::{FileSource, UpdateSource},
};

#[path = "updates_windows/activity.rs"]
mod activity;
use super::ActivityKind;
pub use activity::ActivityGuard;
#[path = "updates_windows/auto_apply.rs"]
mod auto_apply;
#[path = "updates_windows/install_record.rs"]
mod install_record;
#[path = "updates_windows/install_state.rs"]
mod install_state;
#[path = "updates_windows/log_writer.rs"]
mod log_writer;
#[path = "updates_windows/logging.rs"]
mod logging;
#[path = "updates_windows/pipeline_diagnostic.rs"]
mod pipeline_diagnostic;
#[path = "updates_windows/task_preflight.rs"]
mod task_preflight;
use auto_apply::{ApplyIntent, ApplyOutcome, Target};
use install_state::{PipelineCompletion, install_pending_pipeline};
use pipeline_diagnostic::{Detail, Run};

// Velopack's HttpSource constructs an unbounded default agent internally.
#[derive(Clone)]
struct HttpSource {
    base: String,
    agent: ureq::Agent,
    feed_deadline: Duration,
    download_deadline: Duration,
}
impl HttpSource {
    fn new(base: &str) -> Self {
        Self {
            base: format!("{}/", base.trim_end_matches('/')),
            agent: ureq::Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_response(Some(Duration::from_secs(20)))
                .timeout_recv_body(Some(Duration::from_secs(300)))
                .build()
                .into(),
            feed_deadline: Duration::from_secs(30),
            download_deadline: Duration::from_secs(300),
        }
    }
    fn url(&self, name: &str) -> Result<url::Url, velopack::Error> {
        Ok(url::Url::parse(&self.base)?.join(name)?)
    }
    fn feed_url(&self, channel: &str) -> Result<url::Url, velopack::Error> {
        self.url(&format!("releases.{channel}.json"))
    }
    fn get(
        &self,
        url: &url::Url,
        deadline: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>, velopack::Error> {
        self.agent
            .get(url.as_str())
            .config()
            .timeout_global(Some(deadline))
            .build()
            .call()
            .map_err(|error| {
                velopack::Error::Generic(format!("Update request failed: {error}. Try again."))
            })
    }
}
impl UpdateSource for HttpSource {
    fn get_release_feed(
        &self,
        channel: &str,
        app: &velopack::bundle::Manifest,
        id: &str,
    ) -> Result<velopack::VelopackAssetFeed, velopack::Error> {
        let mut url = self.feed_url(channel)?;
        url.query_pairs_mut()
            .append_pair("localVersion", &app.version.to_string())
            .append_pair("id", &app.id)
            .append_pair("stagingId", id);
        let json = self
            .get(&url, self.feed_deadline)?
            .body_mut()
            .read_to_string()
            .map_err(|error| {
                velopack::Error::Generic(format!("Update feed failed: {error}. Try again."))
            })?;
        let feed: velopack::VelopackAssetFeed = serde_json::from_str(&json)?;
        if !feed.Assets.iter().all(valid_asset) {
            return Err(velopack::Error::Generic("Invalid public feed asset".into()));
        }
        Ok(feed)
    }
    fn download_release_entry(
        &self,
        asset: &VelopackAsset,
        destination: &str,
        progress: Option<mpsc::Sender<i16>>,
    ) -> Result<(), velopack::Error> {
        if !valid_asset(asset) {
            return Err(velopack::Error::Generic("Invalid public feed asset".into()));
        }
        let mut response = self.get(&self.url(&asset.FileName)?, self.download_deadline)?;
        let mut reader = response.body_mut().as_reader();
        let mut output = File::create(destination)?;
        let mut bytes = [0u8; 128 * 1024];
        let mut copied = 0u64;
        loop {
            let count = reader.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            output.write_all(&bytes[..count])?;
            copied += count as u64;
            if let Some(tx) = &progress {
                let _ = tx.send((copied.saturating_mul(100) / asset.Size.max(1)).min(100) as i16);
            }
        }
        output.sync_all()?;
        Ok(())
    }
    fn clone_boxed(&self) -> Box<dyn UpdateSource> {
        Box::new(self.clone())
    }
}

#[derive(Clone)]
struct LocalSource(PathBuf);
fn valid_asset(asset: &VelopackAsset) -> bool {
    asset.PackageId == "sidenote"
        && !asset.FileName.is_empty()
        && asset
            .FileName
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        && asset.FileName.ends_with(".nupkg")
        && asset.SHA256.len() == 64
        && asset.SHA256.bytes().all(|c| c.is_ascii_hexdigit())
}
impl UpdateSource for LocalSource {
    fn get_release_feed(
        &self,
        channel: &str,
        app: &velopack::bundle::Manifest,
        id: &str,
    ) -> Result<velopack::VelopackAssetFeed, velopack::Error> {
        let feed = FileSource::new(&self.0).get_release_feed(channel, app, id)?;
        if !feed.Assets.iter().all(valid_asset) {
            return Err(velopack::Error::Generic("Invalid local feed asset".into()));
        }
        Ok(feed)
    }
    fn download_release_entry(
        &self,
        asset: &VelopackAsset,
        destination: &str,
        progress: Option<mpsc::Sender<i16>>,
    ) -> Result<(), velopack::Error> {
        if !valid_asset(asset) {
            return Err(velopack::Error::Generic("Invalid local feed asset".into()));
        }
        let mut source = File::open(self.0.join(&asset.FileName))?;
        let mut output = File::create(destination)?;
        let mut bytes = [0u8; 128 * 1024];
        let mut copied = 0u64;
        loop {
            let count = source.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            output.write_all(&bytes[..count])?;
            copied += count as u64;
            if let Some(tx) = &progress {
                let _ = tx.send((copied.saturating_mul(100) / asset.Size.max(1)).min(100) as i16);
            }
        }
        output.sync_all()?;
        Ok(())
    }
    fn clone_boxed(&self) -> Box<dyn UpdateSource> {
        Box::new(self.clone())
    }
}
fn cache_path(asset: &VelopackAsset) -> Result<PathBuf, String> {
    if !valid_asset(asset) {
        return Err("The update package is invalid.".into());
    }
    let locator = velopack::locator::auto_locate_app_manifest(
        velopack::locator::LocationContext::FromCurrentExe,
    )
    .map_err(|_| "Could not locate installed update packages.")?;
    Ok(locator.get_packages_dir().join(&asset.FileName))
}
fn verify(asset: &VelopackAsset) -> Result<(), String> {
    if !valid_asset(asset) {
        return Err("The update package is invalid.".into());
    }
    let mut file = File::open(cache_path(asset)?).map_err(|_| "Download the update again.")?;
    if file
        .metadata()
        .map_err(|_| "Could not read the update.")?
        .len()
        != asset.Size
    {
        return Err("The update size does not match. Try again.".into());
    }
    if !verify_sha256(&mut file, &asset.SHA256).map_err(|_| "Could not read the update.")? {
        return Err("The update checksum does not match. Try again.".into());
    }
    Ok(())
}

pub(crate) fn verify_sha256(reader: &mut impl Read, expected: &str) -> io::Result<bool> {
    if expected.len() != 64 || !expected.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 128 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .eq_ignore_ascii_case(expected))
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
pub const PUBLIC_FEED: &str = "https://github.com/harshanandak/sidenote/releases/latest/download/";

fn public_feed(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => PUBLIC_FEED,
        Channel::Dev => "https://github.com/harshanandak/sidenote/releases/download/dev/",
        Channel::Latest => {
            "https://github.com/harshanandak/sidenote/releases/download/latest-main/"
        }
    }
}

fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "stable",
        Channel::Dev => "dev",
        Channel::Latest => "latest",
    }
}

fn selected_channel(root: &Path, fallback: Channel) -> Channel {
    match fs::read(root.join("channel")).as_deref() {
        Ok(b"stable") => Channel::Stable,
        Ok(b"dev") => Channel::Dev,
        Ok(b"latest") => Channel::Latest,
        _ => fallback,
    }
}

pub fn channel() -> Channel {
    selected_channel(&directory(), Channel::DEFAULT_UPDATE)
}

fn save_channel(root: &Path, choice: Channel) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    temp.write_all(channel_name(choice).as_bytes())?;
    match fs::remove_file(root.join("update-ready.json")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    temp.persist(root.join("channel"))?;
    Ok(())
}

pub fn set_channel(choice: Channel) -> Result<(), String> {
    let _check =
        exclusive("update-check.lock").map_err(|_| "Wait for the update check to finish.")?;
    save_channel(&directory(), choice).map_err(|_| "Could not save the update channel.".into())
}

pub const FOCUS_CHECK_AFTER: Duration = Duration::from_secs(30 * 60);

fn focus_check_due(last_attempt: Instant, now: Instant) -> bool {
    now.duration_since(last_attempt) > FOCUS_CHECK_AFTER
}
/// Dropping the sender stops the six-hour worker after its current check/download.
pub fn start(publish: impl Fn(Status) + Send + 'static) -> Option<mpsc::Sender<CheckRequest>> {
    if !installed() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = write_report(&load());
        let mut last_attempt = Instant::now();
        let _ = check(&publish);
        loop {
            match rx.recv_timeout(CHECK_EVERY) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(CheckRequest::Focus) if !focus_check_due(last_attempt, Instant::now()) => {
                    continue;
                }
                _ => {}
            }
            last_attempt = Instant::now();
            let _ = check(&publish);
        }
    });
    Some(tx)
}

pub fn installed() -> bool {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| {
        std::env::var_os("LOCALAPPDATA").is_some()
            && velopack::locator::auto_locate_app_manifest(
                velopack::locator::LocationContext::FromCurrentExe,
            )
            .is_ok()
    })
}
pub fn directory() -> PathBuf {
    #[cfg(feature = "recorder-ready-proof")]
    if let Some(root) = recorder_ready_root() {
        return root.join("updates");
    }
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Sidenote/updates")
}
#[cfg(feature = "recorder-ready-proof")]
fn recorder_ready_root() -> Option<PathBuf> {
    let root = PathBuf::from(crate::env_var("SIDENOTE_RECORDER_READY_TEST")?);
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("artifacts")
        .canonicalize()
        .unwrap();
    let root = root.canonicalize().unwrap();
    assert!(root.starts_with(fixture));
    assert!(
        std::env::current_exe()
            .unwrap()
            .canonicalize()
            .unwrap()
            .starts_with(&root)
    );
    assert!(
        crate::core::state_dir()
            .canonicalize()
            .unwrap()
            .starts_with(&root)
    );
    Some(root)
}
pub fn init_logging() {
    #[cfg(feature = "recorder-ready-proof")]
    if crate::env_var("SIDENOTE_RECORDER_READY_TEST").is_some() {
        // The fixture validates its state paths after the Velopack startup block.
        return;
    }
    let root = directory();
    if root.is_absolute() {
        log_writer::init(root);
        logging::init();
    }
}

fn local(name: &str) -> PathBuf {
    directory().join(name)
}
pub fn load() -> Status {
    if !installed() {
        return Status {
            phase: Phase::Manual,
            ..Default::default()
        };
    }
    read_status(&directory())
}
fn read_status(directory: &Path) -> Status {
    let status = read_saved_status(directory);
    match install_state::status_record(directory) {
        Ok((record, canonical))
            if record.needs_listener_recovery() && (canonical || !record.pipeline_pending()) =>
        {
            Status {
                phase: Phase::Error,
                error: Some(INSTALL_LISTENER_ERROR.into()),
                ..status
            }
        }
        Ok((record, true)) if record.pipeline_pending() => with_pipeline_debt(status),
        Ok((_, false)) => pipeline_status(status, directory),
        Err(error) => Status {
            phase: Phase::Error,
            error: Some(error),
            ..status
        },
        Ok(_) => status,
    }
}
fn read_saved_status(directory: &Path) -> Status {
    fs::read(directory.join("updates.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Status>(&b).ok())
        .filter(|status| match status.channel.as_deref() {
            Some(name) => {
                name == channel_name(selected_channel(directory, Channel::DEFAULT_UPDATE))
            }
            None => status.phase != Phase::Ready,
        })
        .unwrap_or_default()
}
fn pipeline_status(status: Status, directory: &Path) -> Status {
    if install_state::pipeline_pending(directory) && !install_state::pipeline_deferred(directory) {
        with_pipeline_debt(status)
    } else {
        status
    }
}
fn with_pipeline_debt(mut status: Status) -> Status {
    if matches!(status.phase, Phase::Idle | Phase::Manual) {
        status.phase = Phase::Error;
    }
    status.error = Some(PIPELINE_INSTALL_ERROR.into());
    status
}
fn save(status: &Status) -> io::Result<()> {
    if !installed() {
        return Ok(());
    }
    let status = pipeline_status(status.clone(), &directory());
    save_status(&status)
}
fn save_status(status: &Status) -> io::Result<()> {
    if !installed() {
        return Ok(());
    }
    save_status_at(&directory(), status, false, report)
}
fn save_status_at(
    directory: &Path,
    status: &Status,
    reconcile_error: bool,
    make_report: impl FnOnce(&Status) -> serde_json::Value,
) -> io::Result<()> {
    let path = directory.join("updates.json");
    if reconcile_error {
        let mut saved = serde_json::to_value(status)?;
        saved["reconcile_error"] = true.into();
        write_json(&path, &saved)?;
    } else {
        write_json(&path, status)?;
    }
    write_json(&directory.join("update-report.json"), &make_report(status))
}
fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let directory = path.parent().unwrap();
    fs::create_dir_all(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut temp, value)?;
    crate::platform::replace_file(&temp.into_temp_path(), path)
}
pub fn feed() -> Option<PathBuf> {
    crate::env_var("SIDENOTE_UPDATE_FEED").map(PathBuf::from)
}
pub fn source_label() -> String {
    feed().map_or_else(
        || public_feed(channel()).into(),
        |p| p.display().to_string(),
    )
}
// Messages are saved to updates.json and the report, so they never copy feed content.
fn feed_error(folder: Option<&Path>, channel: Channel, error: &velopack::Error) -> String {
    let Some(folder) = folder else {
        return "Could not read the update feed. Check your connection and try again.".into();
    };
    let index = format!("releases.{}.json", channel_name(channel));
    let folder = folder.display();
    match error {
        velopack::Error::Io(e) if e.kind() == io::ErrorKind::NotFound => {
            format!("Could not read {index} in {folder}. The file is missing.")
        }
        velopack::Error::Io(e) => format!("Could not read {index} in {folder}: {}.", e.kind()),
        velopack::Error::Json(e) => format!(
            "{index} in {folder} is not a valid update feed (line {}, column {}).",
            e.line(),
            e.column()
        ),
        velopack::Error::Generic(m) if m == "Invalid local feed asset" => {
            format!("{index} in {folder} lists a package that is not allowed.")
        }
        _ => format!("Could not read the update feed in {folder}."),
    }
}
fn manager(channel: Channel) -> Result<UpdateManager, String> {
    let source: Box<dyn UpdateSource> = if let Some(feed) = feed() {
        if !feed.is_absolute() || feed.to_string_lossy().contains("://") {
            return Err("The update feed must be an absolute folder or file-share path.".into());
        }
        Box::new(LocalSource(feed))
    } else {
        Box::new(HttpSource::new(public_feed(channel)))
    };
    channel_manager(source, channel, None)
        .map_err(|_| "Updates need a Sidenote Setup install. Manual builds cannot update.".into())
}

fn channel_manager(
    source: Box<dyn UpdateSource>,
    channel: Channel,
    locator: Option<VelopackLocatorConfig>,
) -> Result<UpdateManager, velopack::Error> {
    let options = UpdateOptions {
        ExplicitChannel: Some(channel_name(channel).into()),
        AllowVersionDowngrade: false,
        ..Default::default()
    };
    UpdateManager::new_boxed(source, Some(options), locator)
}

fn pending_asset(directory: &Path, mgr: &UpdateManager, channel: Channel) -> Option<VelopackAsset> {
    pending_asset_at(directory, channel, mgr.get_current_version(), |asset| {
        read_bundle_manifest(&cache_path(asset).ok()?)
    })
}

fn read_bundle_manifest(path: &Path) -> Option<Manifest> {
    velopack::bundle::load_bundle_from_file(path)
        .ok()?
        .read_manifest()
        .ok()
}

fn pending_asset_at(
    directory: &Path,
    channel: Channel,
    installed: semver::Version,
    manifest: impl FnOnce(&VelopackAsset) -> Option<Manifest>,
) -> Option<VelopackAsset> {
    let (name, asset): (String, VelopackAsset) =
        serde_json::from_slice(&fs::read(directory.join("update-ready.json")).ok()?).ok()?;
    if name != channel_name(channel) {
        return None;
    }
    let manifest = manifest(&asset)?;
    (manifest.version > installed
        && manifest.version.to_string() == asset.Version
        && manifest.id == asset.PackageId
        && manifest.channel == name)
        .then_some(asset)
}
pub fn check(publish: impl FnMut(Status)) -> Result<Status, String> {
    if !installed() {
        return Ok(load());
    }
    let channel = channel();
    let find_update = || {
        let mgr = manager(channel)?;
        match mgr
            .check_for_updates()
            .map_err(|error| feed_error(feed().as_deref(), channel, &error))?
        {
            UpdateCheck::UpdateAvailable(update) => Ok(Some((mgr, update))),
            UpdateCheck::NoUpdateAvailable => Ok(None),
            _ => Err("This update feed does not match the installed app.".into()),
        }
    };
    check_installed(&directory(), channel, find_update, publish, report)
}

fn check_installed(
    directory: &Path,
    channel: Channel,
    find_update: impl FnOnce() -> Result<Option<(UpdateManager, UpdateInfo)>, String>,
    mut publish: impl FnMut(Status),
    make_report: impl FnOnce(&Status) -> serde_json::Value,
) -> Result<Status, String> {
    let mut publish = |status| publish(pipeline_status(status, directory));
    let _check = exclusive_at(&directory.join("update-check.lock"))
        .map_err(|_| "Another update check is running.")?;
    let mut status = Status {
        channel: Some(channel_name(channel).into()),
        phase: Phase::Checking,
        checked: Some(chrono::Local::now().to_rfc3339()),
        ..Default::default()
    };
    publish(status.clone());
    let result = (|| {
        match find_update()? {
            Some((mgr, mut update)) => {
                // Reconstructed delta ZIPs are not byte-identical to the feed's full SHA256.
                update.BaseRelease = None;
                update.DeltasToTarget.clear();
                let cached = cache_path(&update.TargetFullRelease)?;
                if cached.exists() && verify(&update.TargetFullRelease).is_err() {
                    fs::rename(&cached, cached.with_extension("rejected"))
                        .map_err(|_| "Could not set aside an invalid cached update.")?;
                }
                status.version = update.TargetFullRelease.Version.clone();
                status.notes = update
                    .TargetFullRelease
                    .NotesMarkdown
                    .chars()
                    .take(16000)
                    .collect();
                status.phase = Phase::Available;
                publish(status.clone());
                status.phase = Phase::Downloading;
                publish(status.clone());
                let (tx, rx) = mpsc::channel();
                std::thread::scope(|scope| {
                    let worker = scope.spawn(|| mgr.download_updates(&update, Some(tx)));
                    for progress in rx {
                        status.progress = progress.clamp(0, 100) as u8;
                        publish(status.clone());
                    }
                    worker
                        .join()
                        .map_err(|_| "The update download stopped.")?
                        .map_err(|_| "Could not download or verify the update. Try again.")
                })?;
                verify(&update.TargetFullRelease)?;
                fs::write(
                    directory.join("update-ready.json"),
                    serde_json::to_vec(&(channel_name(channel), &update.TargetFullRelease))
                        .map_err(|_| "Could not save the update.")?,
                )
                .map_err(|_| "Could not save the update.")?;
                status.phase = Phase::Ready;
                status.progress = 100;
            }
            None => status.phase = Phase::Idle,
        }
        Ok(())
    })();
    if let Err(error) = result {
        status.phase = Phase::Error;
        status.error = Some(error);
    }
    status = pipeline_status(status, directory);
    publish(status.clone());
    save_status_at(directory, &status, false, make_report)
        .map_err(|_| "Could not save update status.")?;
    Ok(status)
}
pub fn exclusive(name: &str) -> io::Result<File> {
    exclusive_at(&local(name))
}
fn exclusive_at(path: &Path) -> io::Result<File> {
    fs::create_dir_all(path.parent().unwrap())?;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
}
pub fn init_activity() {
    if installed() {
        activity::WRITER.get_or_init(|| activity::Writer::start(&directory()));
    }
}

fn update_in_progress() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "An update is being installed")
}

/// Shared readers represent work. Apply needs an exclusive writer of the same file.
pub fn activity(kind: ActivityKind) -> io::Result<Option<ActivityGuard>> {
    if matches!(kind, ActivityKind::ListenerPipeline) && RESTART_REPAIR.load(Ordering::Acquire) {
        return Err(update_in_progress());
    }
    #[cfg(test)]
    if let Some(rooted) = activity::stage_tests::acquire(kind) {
        return rooted.map(Some);
    }
    if !installed() {
        return Ok(None);
    }
    if listener_stopping() {
        return Err(update_in_progress());
    }
    activity_at(
        &directory(),
        kind,
        activity::WRITER.get().and_then(Option::as_ref),
    )
    .map(Some)
}

fn activity_at(
    root: &Path,
    kind: ActivityKind,
    writer: Option<&activity::Writer>,
) -> io::Result<ActivityGuard> {
    if activity_draining(root) {
        return Err(update_in_progress());
    }
    fs::create_dir_all(root)?;
    let path = root.join("update-activity.lock");
    if !path.exists() {
        let _ = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path);
    }
    OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .map(|file| ActivityGuard::new(file, writer, kind))
}
fn recording_idle() -> Result<(), String> {
    recording_idle_with(
        crate::recorder::native_recording_capturing(),
        HexEngine::new().status(),
        crate::platform::hex_running,
    )
}

fn recording_idle_with(
    native_capturing: bool,
    status: hex_engine::Result<EngineState>,
    hex_running: impl FnOnce() -> io::Result<bool>,
) -> Result<(), String> {
    recording_admission(native_capturing, status, hex_running)
        .map_err(|reason| reason.message().into())
}

fn recording_admission(
    native_capturing: bool,
    status: hex_engine::Result<EngineState>,
    hex_running: impl FnOnce() -> io::Result<bool>,
) -> Result<(), InstallRefusal> {
    if native_capturing {
        return Err(InstallRefusal::Recording);
    }
    match status {
        Ok(s)
            if s.recording.is_none() && s.dictating == Some(false) && s.meeting_state == "idle" =>
        {
            Ok(())
        }
        Ok(_) => Err(InstallRefusal::Recording),
        Err(error) => match hex_running() {
            Ok(false) => Ok(()),
            Ok(true) if matches!(error, HexError::Unsupported(_)) => {
                Err(InstallRefusal::UnsupportedHex)
            }
            _ => Err(InstallRefusal::RecordingUnknown),
        },
    }
}

fn committed_recording_guard(
    gate: &crate::recorder::HandoffGate,
    native_capturing: impl FnOnce() -> bool,
    hex_idle: impl FnOnce() -> Result<(), String>,
) -> Result<crate::recorder::HandoffGuard, String> {
    let guard = gate
        .handoff_guard(native_capturing)
        .ok_or_else(|| RECORDING_STARTED.to_owned())?;
    hex_idle().map_err(|_| RECORDING_STARTED.to_owned())?;
    Ok(guard)
}
fn task() -> Result<String, String> {
    let name = crate::env_var("SIDENOTE_LISTENER_TASK")
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Sidenote meeting listener".into());
    if !name.starts_with("Sidenote ") || name.contains(['\'', '"', '\r', '\n', '\\', '/']) {
        return Err("The listener task must use a Sidenote task name.".into());
    }
    Ok(name)
}
fn task_command(run: bool) -> Result<(), String> {
    match checked_listener_task(run, false) {
        Ok(()) => Ok(()),
        Err(ListenerTaskError::TimedOut) if run => {
            task_validation_result(listener_probe(listener_lock))
        }
        Err(error) => Err(error.message()),
    }
}
#[derive(Debug)]
enum ListenerTaskError {
    TimedOut,
    Failed(String),
    OtherUser,
    Elevated,
    Disabled,
    UnmanagedAction,
    PermissionDenied,
}
impl ListenerTaskError {
    fn message(self) -> String {
        self.description().into()
    }

    fn description(&self) -> &str {
        match self {
            Self::TimedOut => "The meeting listener setup did not finish. Try again.",
            Self::Failed(message) => message,
            Self::OtherUser => "The meeting listener task belongs to another Windows account.",
            Self::Elevated => {
                "The meeting listener task is configured to run with elevated privileges."
            }
            Self::Disabled => "The meeting listener task is disabled.",
            Self::UnmanagedAction => {
                "The meeting listener task does not target this Sidenote installation with the expected arguments."
            }
            Self::PermissionDenied => {
                "Sidenote could not verify the meeting listener task's Windows identity."
            }
        }
    }
}
#[derive(Default)]
struct TaskValidation {
    retry_after: Option<Instant>,
    failure: Option<String>,
}
impl TaskValidation {
    fn complete(&mut self, result: &Result<(), ListenerTaskError>, now: Instant) {
        match result {
            Ok(()) => {
                self.retry_after = None;
                self.failure = None;
            }
            Err(error) => {
                self.retry_after = Some(now + Duration::from_secs(30));
                // A timeout cannot disprove a definite failure from an earlier check.
                if !matches!(error, ListenerTaskError::TimedOut) {
                    self.failure = Some(error.description().into());
                }
            }
        }
    }
    fn resolve(&self, running: Result<(), String>) -> Result<(), String> {
        running?;
        self.failure.clone().map_or(Ok(()), Err)
    }
}
static TASK_VALIDATION: std::sync::Mutex<TaskValidation> = std::sync::Mutex::new(TaskValidation {
    retry_after: None,
    failure: None,
});
fn checked_listener_task(run: bool, register: bool) -> Result<(), ListenerTaskError> {
    checked_listener_task_until(
        ListenerTaskMode::Recover { run, register },
        Instant::now() + TASK_COMMAND_TIMEOUT,
    )
}
fn checked_listener_task_until(
    mode: ListenerTaskMode,
    deadline: Instant,
) -> Result<(), ListenerTaskError> {
    let result = listener_task(mode, deadline);
    TASK_VALIDATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .complete(&result, Instant::now());
    result
}
fn task_validation_result(running: Result<(), String>) -> Result<(), String> {
    TASK_VALIDATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resolve(running)
}
const LISTENER_TASK_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
$adminsSid = 'S-1-5-32-544'
function Open-ListenerTask([switch]$AllowMissing) {
    $service = New-Object -ComObject 'Schedule.Service'
    $service.Connect()
    $folder = $service.GetFolder('\')
    try { $folder.GetTask($env:SIDENOTE_TASK_NAME) }
    catch {
        # An exact lookup distinguishes a missing task from an inaccessible task.
        if ($AllowMissing -and $_.Exception.GetBaseException().HResult -eq -2147024894) { return }
        throw
    }
}
function Read-ListenerTask([switch]$AllowMissing) {
    $registered = Open-ListenerTask -AllowMissing:$AllowMissing
    if ($null -eq $registered) { return }
    $t = Get-ScheduledTask -TaskPath '\' -TaskName $env:SIDENOTE_TASK_NAME
    $a = @($t.Actions)
    $principal = $t.Principal.UserId
    if ($principal -match '^S-\d-') { $principal = ([Security.Principal.SecurityIdentifier]$principal).Value }
    else { $principal = ([Security.Principal.NTAccount]$principal).Translate([Security.Principal.SecurityIdentifier]).Value }
    if ($principal -ne $sid -or $t.Principal.LogonType -ne 'Interactive') { throw 'other_user' }
    if ($t.Principal.RunLevel -ne 'Limited') { throw 'elevated' }
    if (!$t.Settings.Enabled) { throw 'disabled' }
    if ($a.Count -ne 1 -or $a[0].Execute -ne $env:SIDENOTE_TASK_EXE -or $a[0].Arguments -cne $env:SIDENOTE_TASK_ARGS) { throw 'unmanaged_action' }
    $owner = [Security.AccessControl.RawSecurityDescriptor]::new($registered.GetSecurityDescriptor(1)).Owner
    if (!$owner) { throw 'permission_denied' }
    # UAC can mark group membership deny-only for a filtered administrator.
    $legacyOwner = $owner.Value -eq $adminsSid -and ($identity.UserClaims | Where-Object {
        $_.Value -eq $adminsSid -and $_.Type -in @([Security.Claims.ClaimTypes]::GroupSid, [Security.Claims.ClaimTypes]::DenyOnlySid) -and
            $_.Properties.ContainsKey([Security.Claims.ClaimTypes]::WindowsSubAuthority)
    })
    if ($owner.Value -ne $sid -and !$legacyOwner) { throw 'other_user' }
    return $t
}
if ($env:SIDENOTE_TASK_REGISTER -eq 'inspect') {
    try {
        $null = Read-ListenerTask -AllowMissing
        exit 0
    } catch {
        switch ($_.Exception.Message) {
            'other_user' { exit 31 }
            'elevated' { exit 32 }
            'disabled' { exit 33 }
            'unmanaged_action' { exit 34 }
            default { exit 35 }
        }
    }
}
function Test-RestartSchedule($t) {
    # Windows saves logon users as account names and indefinite repetition with StopAtDurationEnd true.
    $logon = @($t.Triggers | Where-Object {
        if ($_.CimClass.CimClassName -ne 'MSFT_TaskLogonTrigger' -or !$_.Enabled) { return $false }
        $user = $_.UserId
        if ($user -ne $sid) {
            try { $user = ([Security.Principal.NTAccount]$user).Translate([Security.Principal.SecurityIdentifier]).Value }
            catch { return $false }
        }
        return $user -eq $sid
    })
    $retry = @($t.Triggers | Where-Object { $_.CimClass.CimClassName -eq 'MSFT_TaskTimeTrigger' -and $_.Enabled -and $_.Repetition.Interval -eq 'PT5M' -and !$_.Repetition.Duration })
    return ($logon.Count -eq 1 -and $retry.Count -eq 1 -and @($t.Triggers).Count -eq 2 -and [string]$t.Settings.MultipleInstances -in @('IgnoreNew', '2') -and $t.Settings.ExecutionTimeLimit -eq 'PT0S')
}
$register = $env:SIDENOTE_TASK_REGISTER -eq 'yes'
$t = Read-ListenerTask -AllowMissing:$register
if (!$t -and $register) {
    $action = New-ScheduledTaskAction -Execute $env:SIDENOTE_TASK_EXE -Argument $env:SIDENOTE_TASK_ARGS
    $logon = New-ScheduledTaskTrigger -AtLogOn -User $sid
    $retry = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 5)
    $principal = New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskPath '\' -TaskName $env:SIDENOTE_TASK_NAME -Action $action -Trigger @($logon, $retry) -Principal $principal -Settings $settings | Out-Null
    $registered = Open-ListenerTask
    $owner = [Security.AccessControl.RawSecurityDescriptor]::new($registered.GetSecurityDescriptor(1)).Owner
    # Elevated registration can assign the caller's default group owner.
    if ($owner -and $owner.Value -eq $adminsSid) {
        $null = Read-ListenerTask
        $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($registered.GetSecurityDescriptor(7))
        if ($descriptor.Owner.Value -ne $owner.Value) { throw 'other_user' }
        $descriptor.Owner = $identity.User
        $sddl = $descriptor.GetSddlForm([Security.AccessControl.AccessControlSections]'Owner,Group,Access')
        $registered.SetSecurityDescriptor($sddl, 16) # TASK_DONT_ADD_PRINCIPAL_ACE
    }
    $t = Read-ListenerTask
}
if (!(Test-RestartSchedule $t)) {
    if ($env:SIDENOTE_TASK_REGISTER -ne 'yes') { throw 'Listener task needs its restart schedule repaired' }
    # Identity and action were checked above; never replace an unrelated task or stop a running one.
    $logon = New-ScheduledTaskTrigger -AtLogOn -User $sid
    $retry = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 5)
    $settings = $t.Settings
    $settings.MultipleInstances = 2 # TASK_INSTANCES_IGNORE_NEW; CIM may expose the raw UInt32.
    $settings.ExecutionTimeLimit = 'PT0S'
    Set-ScheduledTask -TaskPath '\' -TaskName $env:SIDENOTE_TASK_NAME -Trigger @($logon, $retry) -Settings $settings | Out-Null
    $t = Read-ListenerTask
    if (!(Test-RestartSchedule $t)) { throw 'Listener task restart schedule was not saved' }
}
if ($env:SIDENOTE_TASK_RUN -eq 'yes') {
    Start-ScheduledTask -InputObject $t
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $previous = $null
    while ($true) {
        $running = @(Get-CimInstance Win32_Process -Filter "Name = 'sidenote.exe'" | Where-Object {
            $_.ExecutablePath -ieq $env:SIDENOTE_TASK_EXE -and $_.CreationDate -and
            $_.CommandLine -match '(?i)(?:^|\s)"?--listen"?(?=\s|$)'
        })
        $current = if ($running.Count -eq 1) { "$($running[0].ProcessId):$($running[0].CreationDate.Ticks)" } else { $null }
        if ($current -and $current -eq $previous) { break }
        if ($watch.Elapsed.TotalSeconds -ge 7) { throw 'Listener process did not become ready' }
        $previous = $current
        # IgnoreNew can have ignored the first start while the old process was exiting.
        if (-not $running.Count) { Start-ScheduledTask -InputObject $t }
        Start-Sleep -Milliseconds 250
    }
}
"#;
const TASK_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
#[derive(Clone, Copy)]
enum ListenerTaskMode {
    Preflight,
    Recover { run: bool, register: bool },
}

impl ListenerTaskMode {
    fn command_deadline(self, now: Instant, deadline: Instant) -> Instant {
        match self {
            Self::Preflight => deadline,
            _ => deadline.min(now + TASK_COMMAND_TIMEOUT),
        }
    }
}

fn listener_task(mode: ListenerTaskMode, deadline: Instant) -> Result<(), ListenerTaskError> {
    let name = task().map_err(ListenerTaskError::Failed)?;
    let exe = std::env::current_exe()
        .map_err(|_| ListenerTaskError::Failed("Could not locate Sidenote.".into()))?;
    let expected_args = if name.starts_with("Sidenote updates proof ") {
        let data = crate::env_var("SIDENOTE_DATA_DIR").ok_or_else(|| {
            ListenerTaskError::Failed("Proof task needs an isolated data folder.".into())
        })?;
        format!(
            "--listen --listener-isolated --data-dir \"{}\" --listener-localappdata \"{}\"",
            data.to_string_lossy(),
            std::env::var_os("LOCALAPPDATA")
                .ok_or_else(|| ListenerTaskError::Failed(
                    "Proof task needs isolated LocalAppData.".into()
                ))?
                .to_string_lossy()
        )
    } else {
        "--listen".into()
    };

    #[cfg(feature = "recorder-ready-proof")]
    let fixture = recorder_ready_root().is_some();
    #[cfg(not(feature = "recorder-ready-proof"))]
    let fixture = false;
    if matches!(mode, ListenerTaskMode::Preflight) && !fixture {
        return task_preflight::inspect_listener_task(
            &name,
            &exe,
            &expected_args,
            mode.command_deadline(Instant::now(), deadline),
        );
    }

    #[cfg(feature = "recorder-ready-proof")]
    let script = recorder_ready_root().map_or_else(
        || LISTENER_TASK_SCRIPT.to_owned(),
        |root| {
            format!(
                "{}\n{LISTENER_TASK_SCRIPT}",
                fs::read_to_string(root.join("task-fixture.ps1")).unwrap()
            )
        },
    );
    #[cfg(not(feature = "recorder-ready-proof"))]
    let script = LISTENER_TASK_SCRIPT.to_owned();
    run_listener_task(
        &mut crate::platform::windows_powershell(),
        &script,
        mode,
        &name,
        &exe,
        &expected_args,
        mode.command_deadline(Instant::now(), deadline),
    )
}

fn run_listener_task(
    command: &mut Command,
    script: &str,
    mode: ListenerTaskMode,
    name: &str,
    exe: &Path,
    expected_args: &str,
    deadline: Instant,
) -> Result<(), ListenerTaskError> {
    if Instant::now() >= deadline {
        return Err(ListenerTaskError::TimedOut);
    }
    let (run, register) = match mode {
        ListenerTaskMode::Preflight => ("no", "inspect"),
        ListenerTaskMode::Recover { run, register } => (
            if run { "yes" } else { "no" },
            if register { "yes" } else { "no" },
        ),
    };
    let mut child = command
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("SIDENOTE_TASK_NAME", name)
        .env("SIDENOTE_TASK_EXE", exe)
        .env("SIDENOTE_TASK_ARGS", expected_args)
        .env("SIDENOTE_TASK_RUN", run)
        .env("SIDENOTE_TASK_REGISTER", register)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| ListenerTaskError::Failed("Could not check the listener task.".into()))?;
    let status = wait_for_child(&mut child, deadline).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            ListenerTaskError::TimedOut
        } else {
            ListenerTaskError::Failed("Could not check the listener task.".into())
        }
    })?;
    if status.success() {
        return Ok(());
    }
    Err(if matches!(mode, ListenerTaskMode::Preflight) {
        match status.code() {
            Some(31) => ListenerTaskError::OtherUser,
            Some(32) => ListenerTaskError::Elevated,
            Some(33) => ListenerTaskError::Disabled,
            Some(34) => ListenerTaskError::UnmanagedAction,
            _ => ListenerTaskError::PermissionDenied,
        }
    } else {
        ListenerTaskError::Failed("Sidenote could not prepare its meeting listener. Try again. If this continues, reinstall Sidenote for your Windows account.".into())
    })
}

fn wait_for_child(
    child: &mut std::process::Child,
    deadline: Instant,
) -> io::Result<std::process::ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(
                    Duration::from_millis(100)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result
                    .err()
                    .unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
            }
        }
    }
}

impl ListenerStatus {
    fn complete(&mut self, result: &Result<(), String>) {
        self.preparing = false;
        self.ready = result.is_ok();
        self.error = result.as_ref().err().cloned();
    }
}
static LISTENER: std::sync::Mutex<ListenerStatus> = std::sync::Mutex::new(ListenerStatus {
    ready: false,
    preparing: true,
    error: None,
});
fn finish_listener(result: &Result<(), String>) -> ListenerStatus {
    let (changed, status) = {
        let mut status = LISTENER.lock().unwrap_or_else(|e| e.into_inner());
        let changed = status.preparing
            || status.ready != result.is_ok()
            || status.error != result.as_ref().err().cloned();
        status.complete(result);
        (changed, status.clone())
    };
    if changed {
        let reason = match result.as_ref().map_err(String::as_str) {
            Ok(()) => "ready",
            Err(
                "The meeting listener is not running. Try again."
                | "The meeting listener did not start. Try again, or reinstall it if this continues.",
            ) => "lock_missing",
            Err("Could not check whether the listener is running.") => "lock_check_failed",
            Err(_) => "task_validation_failed",
        };
        #[cfg(feature = "desktop")]
        if status.ready {
            use crate::desktop::startup::{LISTENER_READY, observe};
            observe(LISTENER_READY, Instant::now());
        }
        crate::listener::log_process(&format!("listener readiness reason={reason}"));
    }
    status
}
// Preparation, recovery probes and apply must not compete for the listener lock.
static LISTENER_CHECK: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub fn listener_status() -> ListenerStatus {
    if !installed() {
        return ListenerStatus {
            ready: true,
            preparing: false,
            error: None,
        };
    }
    LISTENER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
pub fn listener_ready() -> bool {
    listener_status().ready
}
#[derive(Serialize, Deserialize)]
struct StopMarker {
    pid: u32,
    created: i64,
}
fn write_stop(pid: u32) -> io::Result<()> {
    let temp = local("update-listener.stop.tmp");
    fs::write(
        &temp,
        serde_json::to_vec(&StopMarker {
            pid,
            created: chrono::Utc::now().timestamp(),
        })?,
    )?;
    crate::platform::replace_file(&temp, &local("update-listener.stop"))
}

const ACTIVITY_DRAIN: &str = "update-activity.drain";
struct ActivityDrain {
    path: PathBuf,
    bytes: Vec<u8>,
}
impl ActivityDrain {
    fn start(root: &Path) -> io::Result<Self> {
        let bytes = serde_json::to_vec(&StopMarker {
            pid: std::process::id(),
            created: chrono::Utc::now().timestamp(),
        })?;
        let temp = root.join("update-activity.drain.tmp");
        fs::write(&temp, &bytes)?;
        let path = root.join(ACTIVITY_DRAIN);
        crate::platform::replace_file(&temp, &path)?;
        Ok(Self { path, bytes })
    }
}
impl Drop for ActivityDrain {
    fn drop(&mut self) {
        if fs::read(&self.path).ok().as_deref() == Some(self.bytes.as_slice()) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn marker_current(bytes: &[u8]) -> bool {
    serde_json::from_slice::<StopMarker>(bytes)
        .ok()
        .is_some_and(|marker| {
            let age = chrono::Utc::now().timestamp() - marker.created;
            age < 600 && crate::platform::process_running(marker.pid)
        })
}

fn stop_marker_current(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let current = marker_current(&bytes);
    if !current {
        // Do not remove a fresh request that replaced the stale marker while it was read.
        if fs::read(path).ok().as_deref() == Some(bytes.as_slice()) {
            let _ = fs::remove_file(path);
        }
    }
    current
}

fn activity_draining(root: &Path) -> bool {
    // Readers never remove a stale drain marker: the installer may publish a fresh one in between.
    fs::read(root.join(ACTIVITY_DRAIN)).is_ok_and(|bytes| marker_current(&bytes))
}

pub fn listener_stopping() -> bool {
    listener_stop_source().is_some()
}
pub(crate) fn listener_stop_source() -> Option<&'static str> {
    if crate::service::stopping() {
        return Some("service-stop");
    }
    if !installed() {
        return None;
    }
    stop_marker_current(&local("update-listener.stop"))
        .then_some(crate::listener::heartbeat::UPDATE_STOP)
}
#[derive(Debug)]
pub enum WindowLockError {
    AlreadyOpen,
    Io(io::Error),
}
impl From<io::Error> for WindowLockError {
    fn from(error: io::Error) -> Self {
        if error.raw_os_error() == Some(32) {
            Self::AlreadyOpen
        } else {
            Self::Io(error)
        }
    }
}
pub(crate) fn window_lock() -> Result<Option<crate::core::store_io::LockGuard>, WindowLockError> {
    if !installed() {
        return Ok(None);
    }
    exclusive("update-window.lock")
        .map(|file| Some(crate::core::store_io::LockGuard::from_locked(file)))
        .map_err(Into::into)
}

pub struct ListenerLock {
    _file: File,
}

pub fn listener_lock() -> io::Result<Option<ListenerLock>> {
    if !installed() {
        return Ok(None);
    }
    exclusive("update-listener.lock").map(|_file| Some(ListenerLock { _file }))
}
pub fn ensure_listener() -> Result<(), String> {
    if !installed() {
        return Ok(());
    }
    let directory = directory();
    let guard =
        InstallGuard::for_startup(&directory, Instant::now()).map_err(InstallAdmission::message)?;
    let _check = LISTENER_CHECK.lock().unwrap_or_else(|e| e.into_inner());
    prepare_startup_listener(&guard)
}
fn prepare_startup_listener(_guard: &InstallGuard<'_>) -> Result<(), String> {
    let result = prepare_listener();
    finish_listener(&result);
    result
}
/// The window's worker probes the lock and retries incomplete task validation.
pub fn probe_listener() -> Option<ListenerStatus> {
    if !installed() {
        return None;
    }
    let _check = LISTENER_CHECK.try_lock().ok()?;
    if listener_stopping() {
        return None;
    }
    let running = listener_probe(listener_lock);
    let recovering = LISTENER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .error
        .is_some();
    let retry_due = TASK_VALIDATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retry_after
        .map_or(recovering && running.is_ok(), |at| Instant::now() >= at);
    if retry_due {
        // A deadline may have interrupted registration; revalidate and finish that migration.
        let _ = checked_listener_task(false, true);
    }
    let result = task_validation_result(if retry_due {
        listener_probe(listener_lock)
    } else {
        running
    });
    if listener_stopping() {
        return None;
    }
    Some(finish_listener(&result))
}
fn listener_probe<T>(mut probe: impl FnMut() -> io::Result<Option<T>>) -> Result<(), String> {
    match probe() {
        Ok(lock) => {
            drop(lock);
            Err("The meeting listener is not running. Try again.".into())
        }
        Err(error) if error.raw_os_error() == Some(32) => Ok(()),
        Err(_) => Err("Could not check whether the listener is running.".into()),
    }
}
fn wait_for_listener<T>(
    deadline: Instant,
    mut probe: impl FnMut() -> io::Result<Option<T>>,
    mut wait: impl FnMut(Duration),
) -> Result<(), String> {
    loop {
        match probe() {
            Err(error) if error.raw_os_error() == Some(32) => return Ok(()),
            Err(_) => return Err("Could not check whether the listener is running.".into()),
            Ok(lock) => drop(lock),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(
                "The meeting listener did not start. Try again, or reinstall it if this continues."
                    .into(),
            );
        }
        wait(Duration::from_millis(100).min(remaining));
    }
}
fn prepare_listener() -> Result<(), String> {
    if !installed() {
        return Ok(());
    }
    if listener_stopping() {
        return Err("Sidenote is updating its meeting listener. Wait for the update to finish, then reopen Sidenote.".into());
    }
    {
        let mut status = LISTENER.lock().unwrap_or_else(|e| e.into_inner());
        status.ready = false;
        status.preparing = true;
        status.error = None;
    }
    crate::listener::log_process("listener readiness reason=preparing");
    match checked_listener_task(false, true) {
        Ok(()) => {}
        Err(ListenerTaskError::TimedOut) => {
            return task_validation_result(listener_probe(listener_lock));
        }
        Err(error) => return Err(error.message()),
    }
    match listener_lock() {
        Ok(lock) => {
            drop(lock);
            task_command(true)?;
            wait_for_listener(
                Instant::now() + Duration::from_secs(8),
                listener_lock,
                std::thread::sleep,
            )?;
        }
        Err(error) if error.raw_os_error() == Some(32) => {}
        Err(_) => return Err("Could not check whether the listener is running.".into()),
    }
    Ok(())
}
/// Runs on the window's worker, including recovery after a failed asynchronous apply.
/// `admit` runs just before the handoff; a refusal leaves the update for the next start.
pub fn window_start(
    publish: impl Fn(Phase),
    publish_listener: impl Fn(ListenerStatus),
    admit: impl FnOnce() -> bool,
) -> Result<(), String> {
    let resume_apply = with_restart_repair(|| prepare_window(publish_listener))?;
    apply_at_startup(
        resume_apply,
        publish,
        |intent, from_window, args, publish| {
            apply_with_intent(intent, from_window, args, publish, admit)
        },
    )
}

fn prepare_window(publish_listener: impl Fn(ListenerStatus)) -> Result<bool, String> {
    if !installed() {
        return Ok(false);
    }
    let prepared = |result| {
        publish_listener(listener_status());
        result
    };
    let directory = directory();
    let started = Instant::now();
    start_installed(
        &directory,
        started,
        |guard, started| prepared(reconcile_startup(guard, started)),
        |guard| prepared(prepare_startup_listener(guard)),
        |run| {
            if listener_stopping() {
                Ok(PipelineCompletion::Deferred)
            } else {
                install_pipeline_scripts(run)
            }
        },
        || {
            let channel = channel();
            !listener_stopping()
                && manager(channel)
                    .ok()
                    .and_then(|mgr| pending_asset(&directory, &mgr, channel))
                    .is_some()
        },
        report,
    )
}

/// Startup always applies as the window, automatically and with no extra restart arguments.
fn apply_at_startup<P>(
    pending: bool,
    publish: P,
    apply: impl FnOnce(ApplyIntent, bool, Vec<String>, P) -> Result<(), String>,
) -> Result<(), String> {
    apply_pending(pending, |intent| apply(intent, true, Vec::new(), publish))
}

fn apply_pending(
    pending: bool,
    apply: impl FnOnce(ApplyIntent) -> Result<(), String>,
) -> Result<(), String> {
    if pending {
        apply(ApplyIntent::Automatic)
    } else {
        Ok(())
    }
}

fn start_installed(
    directory: &Path,
    started: Instant,
    reconcile: impl FnOnce(&InstallGuard<'_>, Instant) -> Result<(), String>,
    prepare: impl FnOnce(&InstallGuard<'_>) -> Result<(), String>,
    install: impl FnOnce(&Run) -> Result<PipelineCompletion, String>,
    pending_update: impl FnOnce() -> bool,
    make_report: impl Fn(&Status) -> serde_json::Value,
) -> Result<bool, String> {
    let mut guard =
        InstallGuard::for_startup(directory, started).map_err(InstallAdmission::message)?;
    guard.pipeline.started = started;
    let _check = LISTENER_CHECK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(target) = auto_apply::observe_startup(directory, VERSION) {
        log_writer::event("handoff_unconfirmed", Some(&target), None, false);
    }
    if guard.listener_pending() {
        guard.pipeline.mode = "startup_recovery";
        guard.pipeline.deadline =
            Some(started + INSTALL_HOOK_WORK_LIMIT - INSTALL_HOOK_RECOVERY_RESERVE);
        reconcile(&guard, started)?;
        return Ok(pending_update());
    }
    let activation = guard.activate_pipeline_retry(true);
    let prepared = prepare(&guard);
    finish_window_start(
        activation.and_then(|()| {
            complete_pipeline_install(&guard, || install(&guard.pipeline), &make_report).map(|_| ())
        }),
        |error| {
            let _ = guard.save(
                &Status {
                    phase: Phase::Error,
                    error: Some(error),
                    ..read_status(directory)
                },
                make_report,
            );
        },
        || prepared.map(|()| pending_update()),
    )
}
fn finish_window_start<T>(
    pipeline: Result<(), String>,
    report: impl FnOnce(String),
    resume: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    // Keep the pending marker for retry without gating app updates or listener readiness.
    if let Err(error) = pipeline {
        report(error);
    }
    resume()
}
const PIPELINE_INSTALL_ERROR: &str = "The update could not install the meeting scripts. Check private pipeline settings, close processing jobs and reopen Sidenote to retry; the previous generation and original script backups are retained.";
const PIPELINE_NOT_CONFIGURED_CODE: i32 = 3;

fn pipeline_script_result(code: Option<i32>) -> Result<PipelineCompletion, String> {
    match code {
        Some(0) => Ok(PipelineCompletion::Complete),
        Some(PIPELINE_NOT_CONFIGURED_CODE) => Ok(PipelineCompletion::NotConfigured),
        _ => Err(PIPELINE_INSTALL_ERROR.into()),
    }
}

fn complete_pipeline_install(
    guard: &InstallGuard<'_>,
    install: impl FnOnce() -> Result<PipelineCompletion, String>,
    make_report: impl FnOnce(&Status) -> serde_json::Value,
) -> Result<bool, String> {
    let directory = guard.directory;
    let completed = install_pending_pipeline(guard, install, || {
        let mut status = read_saved_status(directory);
        if status.error.as_deref() == Some(PIPELINE_INSTALL_ERROR) {
            if status.phase == Phase::Error {
                status.phase = Phase::Idle;
            }
            status.error = None;
            // Persist success before retiring the marker that makes cleanup retryable.
            guard
                .save(&status, make_report)
                .map_err(|error| guard.pipeline.io_error("status_save", &error))?;
        }
        Ok(())
    })?;
    if completed && !guard.listener_pending() {
        guard.publish_completion_receipt()?;
    }
    Ok(completed)
}

fn pipeline_members() -> [(&'static str, &'static str); 15] {
    [
        (
            "hex-meeting-compare-delayed.ps1",
            include_str!("../scripts/meeting-pipeline/hex-meeting-compare-delayed.ps1"),
        ),
        (
            "hex-meeting-compare-granola.py",
            include_str!("../scripts/meeting-pipeline/hex-meeting-compare-granola.py"),
        ),
        (
            "hex-meeting-english.ps1",
            include_str!("../scripts/meeting-pipeline/hex-meeting-english.ps1"),
        ),
        (
            "hex-meeting-notes.ps1",
            include_str!("../scripts/meeting-pipeline/hex-meeting-notes.ps1"),
        ),
        (
            "hex-meeting-publish.py",
            include_str!("../scripts/meeting-pipeline/hex-meeting-publish.py"),
        ),
        (
            "hex-meeting-quick-title.ps1",
            include_str!("../scripts/meeting-pipeline/hex-meeting-quick-title.ps1"),
        ),
        (
            "hex-meeting-render.py",
            include_str!("../scripts/meeting-pipeline/hex-meeting-render.py"),
        ),
        (
            "hex-meeting-tasks.py",
            include_str!("../scripts/meeting-pipeline/hex-meeting-tasks.py"),
        ),
        (
            "hex-meeting-watch.ps1",
            include_str!("../scripts/meeting-pipeline/hex-meeting-watch.ps1"),
        ),
        (
            "hex-pipeline-cli.ps1",
            include_str!("../scripts/meeting-pipeline/hex-pipeline-cli.ps1"),
        ),
        (
            "job-contract.json",
            include_str!("../scripts/meeting-pipeline/job-contract.json"),
        ),
        (
            "hex-pipeline-run.py",
            include_str!("../scripts/meeting-pipeline/hex-pipeline-run.py"),
        ),
        (
            "meeting-audio.py",
            include_str!("../scripts/meeting-pipeline/meeting-audio.py"),
        ),
        (
            "meeting-notes-prompt.md",
            include_str!("../scripts/meeting-pipeline/meeting-notes-prompt.md"),
        ),
        (
            "meeting-translate-prompt.md",
            include_str!("../scripts/meeting-pipeline/meeting-translate-prompt.md"),
        ),
    ]
}

fn install_pipeline_scripts(run: &Run) -> Result<PipelineCompletion, String> {
    let installer = spawn_pipeline_installer(run, |_, _| {})?;
    wait_for_pipeline_installer(run, installer, run.deadline)
}

struct PipelineInstaller {
    child: std::process::Child,
    diagnostic: Option<tempfile::TempDir>,
}

fn spawn_pipeline_installer(
    run: &Run,
    configure: impl FnOnce(&mut Command, &mut String),
) -> Result<PipelineInstaller, String> {
    run.record(Detail("runner", "start", "-", None), None, false);
    let files = std::collections::BTreeMap::from(pipeline_members());
    let sha256 = |content: &str| {
        Sha256::digest(content.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let hashes: std::collections::BTreeMap<_, _> = files
        .iter()
        .map(|(name, content)| (*name, sha256(content)))
        .collect();
    let entry = include_str!("pipeline_entry.ps1");
    let payload = serde_json::json!({
        "version": VERSION, "files": files, "hashes": hashes,
        "entry": entry, "entry_hash": sha256(entry),
    });
    // A child that stalls before reading stdin must not block the hook's deadline.
    let mut input = tempfile::tempfile().map_err(|error| run.io_error("input_create", &error))?;
    serde_json::to_writer(&mut input, &payload)
        .map_err(|error| run.io_error("input_write", &error.into()))?;
    std::io::Seek::rewind(&mut input).map_err(|error| run.io_error("input_rewind", &error))?;
    if run.deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(run.fail(Detail("child_spawn", "timeout", "-", None), None));
    }
    let diagnostic = tempfile::tempdir().ok();
    let mut command = crate::platform::windows_powershell();
    command.env_remove(pipeline_diagnostic::ENV);
    if let Some(dir) = &diagnostic {
        command.env(pipeline_diagnostic::ENV, dir.path().join("diagnostic"));
    }
    let mut script = include_str!("pipeline_install.ps1").to_owned();
    configure(&mut command, &mut script);
    let child = command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(input)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| run.io_error("child_spawn", &error))?;
    Ok(PipelineInstaller { child, diagnostic })
}

fn wait_for_pipeline_installer(
    run: &Run,
    PipelineInstaller {
        mut child,
        diagnostic,
    }: PipelineInstaller,
    deadline: Option<Instant>,
) -> Result<PipelineCompletion, String> {
    let status = match deadline {
        Some(limit) => wait_for_child(&mut child, limit),
        None => child.wait(),
    };
    match status {
        Ok(status) => {
            let exit = status.code();
            let result = pipeline_script_result(exit);
            let detail = match result {
                Ok(PipelineCompletion::Complete) => Detail("child_exit", "complete", "-", None),
                Ok(PipelineCompletion::NotConfigured) => {
                    Detail("child_exit", "not_configured", "-", None)
                }
                Ok(PipelineCompletion::Deferred) => Detail("child_exit", "deferred", "-", None),
                Err(_) => diagnostic
                    .as_ref()
                    .and_then(|dir| {
                        pipeline_diagnostic::read(
                            &dir.path().join("diagnostic"),
                            pipeline_members().into_iter().map(|(name, _)| name),
                        )
                    })
                    .unwrap_or(Detail("child_exit", "diagnostic_unavailable", "-", None)),
            };
            run.record(detail, exit, result.is_err());
            result
        }
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(run.fail(
            Detail("child_wait", "timeout", "-", error.raw_os_error()),
            None,
        )),
        Err(error) => Err(run.io_error("child_wait", &error)),
    }
}

const INSTALL_LISTENER_ERROR: &str = "Sidenote could not restart its meeting listener after installation. Reopen Sidenote to retry, or reinstall it if this continues.";
// Velopack 0.0.1298 allows 30 s for Setup (commands/install.rs:190)
// and 15 s for the update hook (commands/apply_windows_impl.rs:155).
const INSTALL_HOOK_WORK_LIMIT: Duration = Duration::from_secs(25);
const UPDATE_HOOK_WORK_LIMIT: Duration = Duration::from_secs(11);
const INSTALL_HOOK_RECOVERY_RESERVE: Duration = Duration::from_secs(4);

#[derive(Debug)]
enum InstallAdmission {
    Busy,
    Io(io::Error),
}

impl From<io::Error> for InstallAdmission {
    fn from(error: io::Error) -> Self {
        if error.raw_os_error() == Some(32) {
            Self::Busy
        } else {
            Self::Io(error)
        }
    }
}

impl InstallAdmission {
    fn message(self) -> String {
        match self {
            Self::Busy => install_state::CONTENTION.into(),
            Self::Io(error) => format!("Could not open the Sidenote install lock: {error}"),
        }
    }
}

struct InstallGuard<'a> {
    _lock: File,
    directory: &'a Path,
    pipeline: Run,
}

impl<'a> InstallGuard<'a> {
    fn acquire(directory: &'a Path) -> Result<Self, InstallAdmission> {
        Ok(Self {
            _lock: exclusive_at(&directory.join("install-hook.lock"))?,
            directory,
            pipeline: Run::new("startup", Instant::now()),
        })
    }

    fn for_startup(directory: &'a Path, started: Instant) -> Result<Self, InstallAdmission> {
        let deadline = started + Duration::from_secs(2);
        loop {
            match Self::acquire(directory) {
                Err(InstallAdmission::Busy) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(InstallAdmission::Busy);
                    }
                    std::thread::sleep(Duration::from_millis(100).min(remaining));
                }
                result => return result,
            }
        }
    }

    fn save(
        &self,
        status: &Status,
        make_report: impl FnOnce(&Status) -> serde_json::Value,
    ) -> io::Result<()> {
        save_status_at(self.directory, status, false, make_report)
    }
}

enum ReconciliationBudget {
    InstallOrRecovery,
    /// Velopack kills every Sidenote process right after this hook, then restarts the app,
    /// which recovers the listener. A listener started here would die mid-recording.
    FastUpdate,
}

impl ReconciliationBudget {
    fn deadline(&self, started: Instant) -> Instant {
        started
            + match self {
                Self::InstallOrRecovery => INSTALL_HOOK_WORK_LIMIT,
                Self::FastUpdate => UPDATE_HOOK_WORK_LIMIT,
            }
    }
}

pub fn after_install() -> Result<(), String> {
    run_install_hook(
        ReconciliationBudget::InstallOrRecovery,
        "after_install",
        Some("after_install_failed"),
    )
}

pub fn after_update() -> Result<(), String> {
    run_install_hook(
        ReconciliationBudget::InstallOrRecovery,
        "after_update",
        None,
    )
}

pub fn after_update_fast() -> Result<(), String> {
    run_install_hook(
        ReconciliationBudget::FastUpdate,
        "after_update_fast",
        Some("after_update_fast_failed"),
    )
}

fn hook_failure_reason(error: &str) -> &'static str {
    use ListenerTaskError::*;
    for (kind, reason) in [
        (TimedOut, "timed_out"),
        (OtherUser, "other_user"),
        (Elevated, "elevated"),
        (Disabled, "disabled"),
        (UnmanagedAction, "unmanaged_action"),
        (PermissionDenied, "permission_denied"),
    ] {
        if error == kind.description() {
            return reason;
        }
    }
    if error == install_state::CONTENTION {
        "busy"
    } else if error.starts_with(PIPELINE_INSTALL_ERROR) {
        "pipeline"
    } else if error.contains("listener") {
        "listener"
    } else {
        "failed"
    }
}

fn run_install_hook(
    budget: ReconciliationBudget,
    mode: &'static str,
    failure_phase: Option<&'static str>,
) -> Result<(), String> {
    let started = Instant::now();
    if !installed() {
        return Ok(());
    }
    let deadline = budget.deadline(started);
    let run = Run::new(mode, started);
    run.hook_started();
    reconcile_installed(
        &directory(),
        run,
        budget,
        listener_task,
        install_pipeline_scripts,
        recover_listener_until,
        report,
    )
    .map(|_| ())
    .inspect_err(|error| {
        if let Some(phase) = failure_phase {
            log_writer::event_until(phase, hook_failure_reason(error), deadline);
        }
    })
}

fn reconcile_installed(
    directory: &Path,
    run: impl Into<Run>,
    budget: ReconciliationBudget,
    task: impl Fn(ListenerTaskMode, Instant) -> Result<(), ListenerTaskError>,
    pipeline: impl FnOnce(&Run) -> Result<PipelineCompletion, String>,
    listener: impl FnOnce(Instant) -> Result<(), String>,
    make_report: impl Fn(&Status) -> serde_json::Value,
) -> Result<bool, String> {
    let mut run = run.into();
    let deadline = budget.deadline(run.started);
    let pipeline_deadline = deadline - INSTALL_HOOK_RECOVERY_RESERVE;
    let preflight =
        || task(ListenerTaskMode::Preflight, pipeline_deadline).map_err(ListenerTaskError::message);
    // Fresh installs can reject a foreign task before touching install state.
    if matches!(budget, ReconciliationBudget::InstallOrRecovery)
        && !install_state::pipeline_deferred(directory)
    {
        preflight()?;
    }
    let mut guard = InstallGuard::acquire(directory).map_err(InstallAdmission::message)?;
    run.deadline = Some(pipeline_deadline);
    guard.pipeline = run;
    let result = reconcile_and_save(
        &guard,
        || {
            let checked = preflight();
            guard.pipeline.step("task_check", checked.is_ok());
            checked
        },
        match budget {
            ReconciliationBudget::FastUpdate => None,
            ReconciliationBudget::InstallOrRecovery => Some(|| pipeline(&guard.pipeline)),
        },
        || match budget {
            ReconciliationBudget::FastUpdate => {
                clear_listener_stop(directory).map(|()| ListenerCompletion::Deferred)
            }
            ReconciliationBudget::InstallOrRecovery => {
                listener(deadline).map(|()| ListenerCompletion::Ready)
            }
        },
        make_report,
    )
    .and_then(Reconciliation::hook_result)
    .map_err(|error| guard.pipeline.explain(error));
    guard.pipeline.step("hook", result.is_ok());
    result
}

fn reconcile_startup(guard: &InstallGuard<'_>, started: Instant) -> Result<(), String> {
    let deadline = started + INSTALL_HOOK_WORK_LIMIT;
    let pipeline_deadline = deadline - INSTALL_HOOK_RECOVERY_RESERVE;
    let result = reconcile_and_save(
        guard,
        || {
            checked_listener_task_until(ListenerTaskMode::Preflight, pipeline_deadline)
                .map_err(ListenerTaskError::message)
        },
        Some(|| install_pipeline_scripts(&guard.pipeline)),
        || recover_listener_until(deadline).map(|()| ListenerCompletion::Ready),
        report,
    )
    .and_then(|work| work.listener);
    finish_listener(&result);
    result
}

fn recover_listener() -> Result<(), String> {
    recover_listener_until(Instant::now() + TASK_COMMAND_TIMEOUT + Duration::from_secs(8))
}
fn recover_listener_until(deadline: Instant) -> Result<(), String> {
    clear_listener_stop(&directory())?;
    checked_listener_task_until(
        ListenerTaskMode::Recover {
            run: true,
            register: true,
        },
        deadline,
    )
    .map_err(ListenerTaskError::message)?;
    wait_for_listener(
        deadline.min(Instant::now() + Duration::from_secs(8)),
        listener_lock,
        std::thread::sleep,
    )
}

fn clear_listener_stop(directory: &Path) -> Result<(), String> {
    fs::remove_file(directory.join("update-listener.stop"))
        .or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            }
        })
        .map_err(|_| "Could not clear the listener stop marker.".into())
}

enum ListenerCompletion {
    Ready,
    Deferred,
}
struct Reconciliation {
    changed: bool,
    pipeline: Result<(), String>,
    listener: Result<(), String>,
}

impl Reconciliation {
    fn error(&self) -> Option<&String> {
        self.pipeline
            .as_ref()
            .err()
            .or(self.listener.as_ref().err())
    }

    fn hook_result(self) -> Result<bool, String> {
        self.pipeline?;
        self.listener?;
        Ok(self.changed)
    }
}

fn reconcile_and_save(
    guard: &InstallGuard<'_>,
    preflight: impl FnOnce() -> Result<(), String>,
    pipeline: Option<impl FnOnce() -> Result<PipelineCompletion, String>>,
    listener: impl FnOnce() -> Result<ListenerCompletion, String>,
    make_report: impl Fn(&Status) -> serde_json::Value,
) -> Result<Reconciliation, String> {
    let activated = pipeline
        .as_ref()
        .map_or(Ok(()), |_| guard.activate_pipeline_retry(false));
    let result = preflight().and_then(|()| {
        reconcile_install(guard, activated.map(|()| pipeline), listener, &make_report)
    });
    let directory = guard.directory;
    let status = read_saved_status(directory);
    let error = match &result {
        Err(error) => Some(error),
        Ok(work) => work.error(),
    };
    let status = match error {
        Some(error) => Status {
            phase: Phase::Error,
            version: VERSION.into(),
            error: Some(error.clone()),
            ..status
        },
        None => after_update_status(status, directory),
    };
    let saved = save_status_at(directory, &status, error.is_some(), make_report)
        .map_err(|error| guard.pipeline.final_status_save_error(&error));
    result.and_then(|work| {
        if work.error().is_none() {
            saved?;
        }
        Ok(work)
    })
}

fn reconcile_install(
    guard: &InstallGuard<'_>,
    pipeline: Result<Option<impl FnOnce() -> Result<PipelineCompletion, String>>, String>,
    listener: impl FnOnce() -> Result<ListenerCompletion, String>,
    make_report: impl FnOnce(&Status) -> serde_json::Value,
) -> Result<Reconciliation, String> {
    let current = match &pipeline {
        Ok(work) => guard.begin_reconciliation(work.is_none())?,
        Err(_) => false,
    };
    // The generation installer verifies hashes and deduplicates publication, even on reinstall.
    let pipeline = pipeline.and_then(|work| {
        work.map(|install| complete_pipeline_install(guard, install, make_report))
            .transpose()
    });
    let listener = listener();
    if guard.listener_pending() {
        guard.finish_reconciliation(
            matches!(listener, Ok(ListenerCompletion::Ready)),
            matches!(pipeline, Ok(Some(true))),
        )?;
    }
    Ok(Reconciliation {
        changed: !current,
        pipeline: pipeline.map(|_| ()),
        listener: listener.map(|_| ()),
    })
}
fn after_update_status(status: Status, directory: &Path) -> Status {
    let completed = status.version == VERSION && !install_state::pipeline_pending(directory);
    let status = if (completed || install_state::pipeline_deferred(directory))
        && status
            .error
            .as_deref()
            .is_none_or(|error| install_state::owns_error(directory, error))
    {
        Status {
            checked: status.checked,
            ..Default::default()
        }
    } else {
        status
    };
    pipeline_status(status, directory)
}
static RESTART_REPAIR: AtomicBool = AtomicBool::new(false);

struct RestartRepair;

impl Drop for RestartRepair {
    fn drop(&mut self) {
        RESTART_REPAIR.store(false, Ordering::Release);
    }
}

fn with_restart_repair(run: impl FnOnce() -> Result<bool, String>) -> Result<bool, String> {
    let _repair = RestartRepair;
    run()
}

fn defer_restart(directory: &Path, args: &[std::ffi::OsString]) -> bool {
    cfg!(feature = "desktop")
        && args.chunks(2).all(|pair| {
            matches!(pair, [flag, path]
                if matches!(flag.to_str(), Some("--data-dir" | "--meetings-dir" | "--peers-dir"))
                    && !path.is_empty() && !path.to_string_lossy().starts_with("--"))
        })
        && install_state::listener_pending(directory)
        && install_state::pipeline_deferred(directory)
}

pub fn restarted() {
    if !installed() {
        return;
    }
    restart_with(
        &directory(),
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
        after_update,
    );
}

fn restart_with(
    directory: &Path,
    args: &[std::ffi::OsString],
    repair: impl FnOnce() -> Result<(), String>,
) {
    if defer_restart(directory, args) {
        RESTART_REPAIR.store(true, Ordering::Release);
    } else {
        let _ = repair();
    }
}
fn restart_listener(guard: &InstallGuard<'_>, recover: impl FnOnce() -> Result<(), String>) {
    if guard.listener_pending() {
        let _ = fs::remove_file(guard.directory.join("update-listener.stop"));
        if recover().is_ok() {
            let _ = guard.clear_listener_pending();
        } else {
            let _ = save(&Status {
                phase: Phase::Error,
                error: Some(install_state::ROLLBACK.into()),
                ..load()
            });
        }
    }
}
pub fn apply(
    from_window: bool,
    restart_args: Vec<String>,
    publish: impl FnMut(Phase),
) -> Result<(), String> {
    apply_with_intent(
        ApplyIntent::Manual,
        from_window,
        restart_args,
        publish,
        || true,
    )
}

struct Refusal(String, InstallRefusal);

impl Refusal {
    fn storage(message: impl Into<String>) -> Self {
        Self(message.into(), InstallRefusal::Storage)
    }
}

pub fn apply_from_window(publish: impl FnMut(Phase)) -> Result<(), InstallRefusal> {
    request_install(ApplyIntent::Manual, true, Vec::new(), publish, || true)
        .map_err(|error| error.1)
}

fn apply_with_intent(
    intent: ApplyIntent,
    from_window: bool,
    restart_args: Vec<String>,
    publish: impl FnMut(Phase),
    admit: impl FnOnce() -> bool,
) -> Result<(), String> {
    let result =
        request_install(intent, from_window, restart_args, publish, admit).map_err(|error| error.0);
    deferred_when_busy(intent, result)
}

fn request_install(
    intent: ApplyIntent,
    from_window: bool,
    mut restart_args: Vec<String>,
    mut publish: impl FnMut(Phase),
    admit: impl FnOnce() -> bool,
) -> Result<(), Refusal> {
    if !installed() {
        return Ok(());
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    for pair in args.windows(2).filter(|pair| {
        matches!(
            pair[0].as_str(),
            "--data-dir" | "--meetings-dir" | "--peers-dir"
        )
    }) {
        restart_args.extend(pair.iter().cloned());
    }
    apply_install_attempt(intent, from_window, restart_args, &mut publish, admit)
}

fn apply_install_attempt(
    intent: ApplyIntent,
    from_window: bool,
    restart_args: Vec<String>,
    publish: &mut dyn FnMut(Phase),
    admit: impl FnOnce() -> bool,
) -> Result<(), Refusal> {
    // A recording refuses at once; the drain wait is only for routine work.
    recording_admission(
        crate::recorder::native_recording_capturing(),
        HexEngine::new().status(),
        crate::platform::hex_running,
    )
    .map_err(|reason| Refusal(reason.message().into(), reason))?;
    admit_install(
        &directory(),
        from_window,
        listener_stopping,
        report,
        production_timing(),
        move |guard| {
            if !admit() {
                return Ok(());
            }
            let outcome = apply_ready(
                from_window,
                publish,
                |publish| handoff_update(guard, intent, restart_args, publish),
                std::thread::sleep,
            )?;
            exit_after_handoff(outcome, || std::process::exit(0));
            Ok(())
        },
    )
}

/// The worker never sleeps between attempts: the UI blocks meetings while an install runs.
/// An automatic install retries at the next start; a manual one asks the user to try again.
fn deferred_when_busy(intent: ApplyIntent, result: Result<(), String>) -> Result<(), String> {
    match result {
        Err(error) if error == BACKGROUND_FINISHING => Err(match intent {
            ApplyIntent::Automatic => BACKGROUND_LATER.into(),
            ApplyIntent::Manual => BACKGROUND_TRY_AGAIN.into(),
        }),
        Err(error)
            if intent == ApplyIntent::Automatic
                && (error == RECORDING_BUSY || error == RECORDING_STARTED) =>
        {
            Ok(())
        }
        other => other,
    }
}

fn exit_after_handoff(outcome: ApplyOutcome, exit: impl FnOnce()) {
    if outcome == ApplyOutcome::HandedOff {
        #[cfg(feature = "desktop")]
        crate::desktop::startup::flush();
        exit();
    }
}

const ACTIVITY_DRAIN_WAIT: Duration = Duration::from_secs(8);
const ACTIVITY_DRAIN_POLL: Duration = Duration::from_millis(100);
const RECORDING_BUSY: &str = "Finish recording before installing the update.";
const RECORDING_STARTED: &str = "Recording started. Try again when it is finished.";
const BACKGROUND_FINISHING: &str = "Sidenote is finishing background work.";
const BACKGROUND_TRY_AGAIN: &str =
    "Sidenote is finishing background work. Choose Install again in a minute.";
const BACKGROUND_LATER: &str = "Sidenote is still busy. The update will install the next time Sidenote starts, or when you choose Install.";

struct DrainTiming<S> {
    wait: Duration,
    poll: Duration,
    sleep: S,
}

fn production_timing() -> DrainTiming<fn(Duration)> {
    DrainTiming {
        wait: ACTIVITY_DRAIN_WAIT,
        poll: ACTIVITY_DRAIN_POLL,
        sleep: std::thread::sleep,
    }
}

#[cfg(test)]
fn apply_installed(
    directory: &Path,
    from_window: bool,
    listener_stopping: impl FnOnce() -> bool,
    make_report: impl FnOnce(&Status) -> serde_json::Value,
    apply_ready: impl FnOnce(&InstallGuard<'_>) -> Result<(), String>,
) -> Result<(), String> {
    apply_installed_with_timing(
        directory,
        from_window,
        listener_stopping,
        make_report,
        apply_ready,
        production_timing(),
    )
}

#[cfg(test)]
fn apply_installed_with_timing(
    directory: &Path,
    from_window: bool,
    listener_stopping: impl FnOnce() -> bool,
    make_report: impl FnOnce(&Status) -> serde_json::Value,
    apply_ready: impl FnOnce(&InstallGuard<'_>) -> Result<(), String>,
    drain: DrainTiming<impl FnMut(Duration)>,
) -> Result<(), String> {
    admit_install(
        directory,
        from_window,
        listener_stopping,
        make_report,
        drain,
        apply_ready,
    )
    .map_err(|e| e.0)
}

fn admit_install(
    directory: &Path,
    from_window: bool,
    listener_stopping: impl FnOnce() -> bool,
    make_report: impl FnOnce(&Status) -> serde_json::Value,
    drain: DrainTiming<impl FnMut(Duration)>,
    apply_ready: impl FnOnce(&InstallGuard<'_>) -> Result<(), String>,
) -> Result<(), Refusal> {
    let _check = exclusive_at(&directory.join("update-check.lock")).map_err(|error| {
        Refusal(
            "Wait for the update download to finish.".into(),
            match InstallAdmission::from(error) {
                InstallAdmission::Busy => InstallRefusal::Download,
                InstallAdmission::Io(_) => InstallRefusal::Storage,
            },
        )
    })?;
    let _window = if from_window {
        None
    } else {
        Some(
            exclusive_at(&directory.join("update-window.lock")).map_err(|_| {
                Refusal::storage("Close the Sidenote window before using the update command.")
            })?,
        )
    };
    let _gate = {
        let _drain = ActivityDrain::start(directory)
            .map_err(|_| Refusal::storage("Could not prepare the update."))?;
        admit_activity(directory, drain)?
    };
    let guard = InstallGuard::acquire(directory).map_err(|error| {
        let reason = match &error {
            InstallAdmission::Busy => InstallRefusal::Installing,
            InstallAdmission::Io(_) => InstallRefusal::Storage,
        };
        Refusal(error.message(), reason)
    })?;
    let _listener = LISTENER_CHECK.lock().unwrap_or_else(|e| e.into_inner());
    if listener_stopping() {
        return Err(Refusal(
            "An update is already being installed.".into(),
            InstallRefusal::Installing,
        ));
    }
    let _ = install_record::read(directory).map_err(Refusal::storage)?;
    if guard.listener_pending() {
        let reason = InstallRefusal::ListenerRecovery;
        return Err(Refusal(reason.message().into(), reason));
    }
    apply_ready(&guard)
        .inspect_err(|error| {
            let mut status = read_status(directory);
            status.phase = Phase::Error;
            status.error = Some(error.clone());
            let _ = guard.save(&status, make_report);
        })
        .map_err(|error| Refusal(error, InstallRefusal::ApplyFailed))
}

#[cfg(test)]
fn admit_for_install(
    root: &Path,
    drain: DrainTiming<impl FnMut(Duration)>,
) -> Result<File, String> {
    admit_activity(root, drain).map_err(|e| e.0)
}

fn admit_activity(
    root: &Path,
    mut drain: DrainTiming<impl FnMut(Duration)>,
) -> Result<File, Refusal> {
    let deadline = Instant::now() + drain.wait;
    let mut storage_error = false;
    loop {
        let (refusal, message, busy) = match activity::admit_detailed(root) {
            Ok(file) => return Ok(file),
            Err(error) => error,
        };
        storage_error |= !busy;
        let legacy = match refusal {
            activity::AdmissionRefusal::User(message) => message,
            _ if Instant::now() < deadline => {
                (drain.sleep)(drain.poll);
                continue;
            }
            activity::AdmissionRefusal::Unknown => activity::WAITING.into(),
            activity::AdmissionRefusal::Background => BACKGROUND_FINISHING.into(),
        };
        return Err(Refusal(
            legacy,
            if storage_error {
                InstallRefusal::Storage
            } else {
                InstallRefusal::Activity(message)
            },
        ));
    }
}
fn wait_for_listener_stop() -> Result<Option<ListenerLock>, &'static str> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(lock) = listener_lock() {
            break Ok(lock);
        }
        if Instant::now() >= deadline {
            break Err("The listener is still busy. Try again later.");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn apply_ready(
    from_window: bool,
    mut publish: impl FnMut(Phase),
    handoff: impl FnOnce(&mut dyn FnMut(Phase)) -> Result<ApplyOutcome, String>,
    paint: impl FnOnce(Duration),
) -> Result<ApplyOutcome, String> {
    publish(Phase::Preparing);
    let outcome = handoff(&mut publish)?;
    if from_window && outcome == ApplyOutcome::HandedOff {
        publish(Phase::Restarting);
        // Give the window time to paint before Update.exe takes over.
        paint(Duration::from_millis(750));
    }
    Ok(outcome)
}

fn handoff_update(
    guard: &InstallGuard<'_>,
    intent: ApplyIntent,
    restart_args: Vec<String>,
    publish: &mut dyn FnMut(Phase),
) -> Result<ApplyOutcome, String> {
    let select = |channel| {
        let mgr = manager(channel)
            .inspect_err(|_| log_writer::event("handoff_manager_failed", None, None, false))?;
        Ok((pending_asset(guard.directory, &mgr, channel), mgr))
    };
    with_pending_target(guard.directory, intent, select, |asset, mgr, target| {
        launch_update(guard, intent, restart_args, publish, asset, mgr, target)
    })
}

fn with_pending_target<T>(
    directory: &Path,
    intent: ApplyIntent,
    select: impl FnOnce(Channel) -> Result<(Option<VelopackAsset>, T), String>,
    handoff: impl FnOnce(VelopackAsset, T, Target) -> Result<ApplyOutcome, String>,
) -> Result<ApplyOutcome, String> {
    let channel = selected_channel(directory, Channel::DEFAULT_UPDATE);
    let (asset, context) = select(channel)?;
    let Some(asset) = asset else {
        if intent == ApplyIntent::Automatic {
            return Ok(ApplyOutcome::Skipped);
        }
        log_writer::event("handoff_asset_missing", None, None, false);
        return Err("Check for updates before installing.".into());
    };
    let target = Target::new(&asset.PackageId, channel_name(channel), &asset.Version);
    handoff(asset, context, target)
}

fn launch_update(
    guard: &InstallGuard<'_>,
    intent: ApplyIntent,
    restart_args: Vec<String>,
    publish: &mut dyn FnMut(Phase),
    asset: VelopackAsset,
    mgr: UpdateManager,
    target: Target,
) -> Result<ApplyOutcome, String> {
    let version = asset.Version.parse().ok();
    let event = |phase, code| log_writer::event(phase, version.as_ref(), code, false);
    let handoff_gate = crate::recorder::update_handoff_gate();
    let prepare = || {
        verify(&asset).inspect_err(|_| event("handoff_verification_failed", None))?;
        recording_idle().inspect_err(|_| event("handoff_recording_busy", None))?;
        task_command(false).inspect_err(|_| event("handoff_listener_task_failed", None))?;
        guard.mark_listener_pending().map_err(|error| {
            event("handoff_listener_state_failed", error.raw_os_error());
            "Could not save listener restart state."
        })?;
        publish(Phase::StoppingListener);
        write_stop(std::process::id()).map_err(|error| {
            event("handoff_listener_stop_failed", error.raw_os_error());
            "Could not stop the listener."
        })?;
        let listener =
            wait_for_listener_stop().inspect_err(|_| event("handoff_listener_busy", None))?;
        let handoff = committed_recording_guard(
            &handoff_gate,
            crate::recorder::native_recording_capturing,
            || {
                recording_idle_with(
                    false,
                    HexEngine::new().status(),
                    crate::platform::hex_running,
                )
            },
        )
        .inspect_err(|_| event("handoff_recording_busy", None))?;
        crate::recorder::cancel_speaker_passes(Duration::from_secs(3));
        write_json(
            &guard.directory.join(crate::updates::CONFIRMATION_TARGET),
            &asset.Version,
        )
        .map_err(|error| {
            event("handoff_confirmation_failed", error.raw_os_error());
            "Could not save the update confirmation target."
        })?;
        Ok((listener, handoff))
    };
    let launch = |(_listener, handoff): (Option<ListenerLock>, crate::recorder::HandoffGuard)| {
        mgr.wait_exit_then_apply_updates(&asset, true, true, restart_args)
            .map_err(|error| {
                let code = match error {
                    velopack::Error::Io(error) => error.raw_os_error(),
                    _ => None,
                };
                event("handoff_spawn_failed", code);
                "Could not start the update. Try again."
            })?;
        // Update.exe now waits for this process to exit, and nothing here can cancel it.
        // Never roll back past this point: a restarted listener could be mid-job when the
        // updater replaces files. If the handoff below fails, the stop marker keeps this
        // process's PID, which is dead after exit, so the next start restarts the listener.
        let updater = crate::platform::updater_child().inspect_err(|error| {
            event("handoff_updater_lookup_failed", error.raw_os_error());
        });
        if let Ok(Some(pid)) = updater {
            let _ = write_stop(pid).inspect_err(|error| {
                event("handoff_listener_marker_failed", error.raw_os_error());
            });
        }
        handoff.keep();
        log_writer::event("handoff_started", version.as_ref(), None, true);
        Ok(())
    };
    let result = auto_apply::handoff(guard.directory, target, intent, prepare, launch);
    if !matches!(result, Ok(ApplyOutcome::HandedOff)) {
        restart_listener(guard, recover_listener);
    }
    result
}
fn report(status: &Status) -> serde_json::Value {
    serde_json::json!({"current_version":VERSION,"reported_at":chrono::Utc::now().to_rfc3339(),
        "data_dir":crate::core::state_dir(),"peers_dir":crate::core::peers_dir(),
        "feed":source_label(),"listener_task":task().ok(),"update_dir":directory(),
        "installed":installed(),"status":status})
}
fn write_report(status: &Status) -> io::Result<serde_json::Value> {
    let report = report(status);
    if installed() {
        write_json(&local("update-report.json"), &report)?;
    }
    Ok(report)
}
fn status_cli(directory: &Path, make_report: impl Fn(&Status) -> serde_json::Value) -> i32 {
    let guard = InstallGuard::acquire(directory);
    let status = read_status(directory);
    if let Ok(_guard) = guard {
        let _ = write_json(&directory.join("update-report.json"), &make_report(&status));
    }
    finish_cli(&status, make_report)
}

fn finish_cli(status: &Status, make_report: impl FnOnce(&Status) -> serde_json::Value) -> i32 {
    println!("{}", make_report(status));
    i32::from(status.phase == Phase::Error)
}

pub fn cli(args: &[std::ffi::OsString]) -> i32 {
    let result = if args.iter().any(|a| a == "--update-window-start") {
        window_start(|_| {}, |_| {}, || true).map(|_| load())
    } else if args.iter().any(|a| a == "--update-probe") {
        recording_idle().map(|_| load())
    } else if args.iter().any(|a| a == "--update-apply") {
        apply(false, vec!["--update-status".into()], |phase| {
            let _ = save(&Status {
                phase,
                error: None,
                ..load()
            });
        })
        .map(|_| load())
    } else if args.iter().any(|a| a == "--update-check") {
        check(|_| {})
    } else if installed() {
        return status_cli(&directory(), report);
    } else {
        Ok(load())
    };
    let status = match result {
        Ok(s) => s,
        Err(error) => Status {
            phase: Phase::Error,
            error: Some(error),
            ..load()
        },
    };
    finish_cli(&status, report)
}

#[cfg(test)]
#[path = "updates_windows/auto_apply_wiring_tests.rs"]
mod auto_apply_wiring_tests;

#[cfg(test)]
#[path = "updates_windows/drain_tests.rs"]
mod drain_tests;

#[cfg(test)]
#[path = "updates_windows/pipeline_install_tests.rs"]
mod pipeline_install_tests;
#[cfg(test)]
#[path = "updates_windows/reconcile_tests.rs"]
mod reconcile_tests;

#[cfg(test)]
mod window_lock_tests {
    use super::*;

    fn open_lock(path: &std::path::Path) -> io::Result<Option<File>> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .share_mode(0)
            .open(path)
            .map(Some)
    }
    #[cfg(feature = "desktop")]
    #[test]
    fn listener_completion_logs_the_ready_stage() {
        const CHILD: &str = "SIDENOTE_LISTENER_STAGE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("listener stage recorded"));
            return;
        }
        let state = crate::test_home().join("state");
        assert_eq!(crate::core::log_path(), state.join("sidenote.log"));
        assert!(crate::desktop::start_interactive(Instant::now(), false));
        assert!(finish_listener(&Ok(())).ready);
        crate::desktop::startup::flush();
        let log = std::fs::read_to_string(state.join("sidenote.log")).unwrap();
        assert!(log.contains("startup stage=listener_ready "), "{log}");
        println!("listener stage recorded");
    }

    #[test]
    fn window_probe_releases_its_handle_before_waiting() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("listener.lock");
        let held = std::cell::RefCell::new(None);
        let mut waits = 0;
        wait_for_listener(
            Instant::now() + Duration::from_secs(30),
            || open_lock(&path),
            |_| {
                *held.borrow_mut() = open_lock(&path).unwrap();
                waits += 1;
            },
        )
        .unwrap();
        assert_eq!(waits, 1);
    }
    #[test]
    fn readiness_recovers_when_the_listener_holds_the_lock_and_detects_death() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("listener.lock");
        let mut status = ListenerStatus::default();
        status.complete(&listener_probe(|| open_lock(&path)));
        assert!(!status.ready);
        assert!(status.error.is_some());
        // A free-lock probe must also leave no handle behind.
        let listener = open_lock(&path).unwrap();
        status.complete(&listener_probe(|| open_lock(&path)));
        assert!(status.ready);
        assert!(status.error.is_none());
        drop(listener);
        status.complete(&listener_probe(|| open_lock(&path)));
        assert!(!status.ready);
        assert!(status.error.is_some());
    }
    #[test]
    fn only_a_sharing_violation_means_an_existing_window() {
        assert!(matches!(
            WindowLockError::from(io::Error::from_raw_os_error(32)),
            WindowLockError::AlreadyOpen
        ));
        for code in [2, 3, 5, 19, 112] {
            assert!(
                matches!(WindowLockError::from(io::Error::from_raw_os_error(code)), WindowLockError::Io(error) if error.raw_os_error() == Some(code))
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PipelineCompletion::Complete;

    fn idle_hex_status() -> EngineState {
        EngineState {
            running: true,
            version: "synthetic".into(),
            protocol: hex_engine::PROTOCOL,
            recording: None,
            meeting_state: "idle".into(),
            dictating: Some(false),
            capture_state: "idle".into(),
            model: serde_json::from_value(serde_json::json!({})).unwrap(),
            labs: Box::default(),
        }
    }

    fn unsupported_hex_protocol() -> HexError {
        HexError::Unsupported(hex_engine::CompatibilityDetail::new(
            hex_engine::CompatibilityReason::ResponseVersion,
            Some(hex_engine::PROTOCOL + 1),
            None,
        ))
    }

    #[test]
    fn recording_gate_allows_idle_hex() {
        assert_eq!(
            recording_idle_with(false, Ok(idle_hex_status()), || panic!(
                "status is readable"
            )),
            Ok(())
        );
    }

    #[test]
    fn recording_gate_refuses_while_native_recorder_captures() {
        assert_eq!(
            recording_idle_with(true, Err(HexError::HexNotRunning), || Ok(false)),
            Err(RECORDING_BUSY.into())
        );
        assert_eq!(
            recording_idle_with(true, Ok(idle_hex_status()), || panic!(
                "native recorder already refused"
            )),
            Err(RECORDING_BUSY.into())
        );
        assert_eq!(
            recording_idle_with(false, Err(HexError::HexNotRunning), || Ok(false)),
            Ok(())
        );
    }

    #[test]
    fn recording_gate_refuses_while_hex_records() {
        let status = EngineState {
            meeting_state: "recording".into(),
            ..idle_hex_status()
        };
        assert_eq!(
            recording_idle_with(false, Ok(status), || panic!("status is readable")),
            Err(RECORDING_BUSY.into())
        );
    }

    #[test]
    fn recording_gate_tells_user_to_quit_running_hex_on_unsupported_protocol() {
        assert_eq!(
            recording_idle_with(false, Err(unsupported_hex_protocol()), || Ok(true)),
            Err(
                "Quit Hex, then choose Install and restart. Reopen Hex after Sidenote restarts."
                    .into()
            )
        );
    }

    #[test]
    fn recording_gate_keeps_generic_message_for_unreadable_hex_state() {
        let expected = Err("Hex is running but its recording status cannot be read. Treat it as recording and try again later.".into());
        assert_eq!(
            recording_idle_with(false, Err(HexError::Timeout), || Ok(true)),
            expected
        );
        assert_eq!(
            recording_idle_with(false, Err(unsupported_hex_protocol()), || Err(
                io::Error::other("process check failed")
            )),
            expected
        );
    }

    #[test]
    fn recording_gate_allows_install_if_hex_is_confirmed_closed() {
        for error in [unsupported_hex_protocol(), HexError::Timeout] {
            assert_eq!(recording_idle_with(false, Err(error), || Ok(false)), Ok(()));
        }
    }

    fn reconcile_install(
        directory: &Path,
        preflight: impl Fn() -> Result<(), String>,
        pipeline: impl FnOnce() -> Result<PipelineCompletion, String>,
        listener: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        preflight()?;
        let guard = InstallGuard::acquire(directory).map_err(InstallAdmission::message)?;
        preflight()?;
        super::reconcile_install(
            &guard,
            Ok(Some(pipeline)),
            || listener().map(|()| ListenerCompletion::Ready),
            |status| serde_json::json!(status),
        )
        .and_then(Reconciliation::hook_result)
    }

    #[test]
    fn channel_switch_selects_its_feed_and_only_offers_newer_versions() {
        use Channel::{Dev, Latest, Stable};

        let stable = "0.1.0";
        let dev = "0.1.1-dev.10";
        let latest = "0.1.1-dev.10.main.7";
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let newer_dev = "0.1.1-dev.11";
        let write_feed = |name: &str, versions: [&str; 2]| {
            let assets = versions.map(|version| VelopackAsset {
                PackageId: "sidenote".into(),
                FileName: format!("sidenote-{version}-full.nupkg"),
                Version: version.into(),
                Type: "Full".into(),
                SHA256: "a".repeat(64),
                ..Default::default()
            });
            fs::write(
                path.join(format!("releases.{name}.json")),
                serde_json::to_vec(&serde_json::json!({"Assets": assets})).unwrap(),
            )
            .unwrap();
        };
        write_feed("stable", [stable, "0.0.1-dev.47"]);
        write_feed("dev", ["0.1.1-dev.9", dev]);
        write_feed("latest", ["0.1.1-dev.10.main.6", latest]);
        let locator = VelopackLocatorConfig {
            ManifestPath: path.join("app.nuspec"),
            UpdateExePath: path.join("Update.exe"),
            PackagesDir: path.into(),
            ..Default::default()
        };
        fs::write(&locator.UpdateExePath, "").unwrap();
        for (installed, default, choice, expected) in [
            ("0.0.1-dev.47", Stable, None, Some(stable)),
            ("0.1.1-dev.9", Dev, None, Some(dev)),
            (dev, Latest, None, Some(latest)),
            (stable, Stable, Some(Dev), Some(dev)),
            (dev, Dev, Some(Stable), None),
            (stable, Dev, Some(Stable), None),
            ("0.0.1-dev.47", Dev, Some(Stable), Some(stable)),
            (dev, Dev, Some(Latest), Some(latest)),
            (latest, Latest, Some(Dev), None),
            (latest, Latest, Some(Dev), Some(newer_dev)),
        ] {
            if expected == Some(newer_dev) {
                write_feed("dev", [dev, newer_dev]);
            }
            fs::write(
                &locator.ManifestPath,
                format!("<package><metadata><id>sidenote</id><version>{installed}</version><mainExe>sidenote.exe</mainExe><channel>{}</channel></metadata></package>", channel_name(default)),
            )
            .unwrap();
            if let Some(choice) = choice {
                fs::write(path.join("update-ready.json"), "previous download").unwrap();
                save_channel(path, choice).unwrap();
                assert!(!path.join("update-ready.json").exists());
            }
            let selected = selected_channel(path, default);
            assert_eq!(selected, choice.unwrap_or(default));
            let manager = channel_manager(
                Box::new(LocalSource(path.into())),
                selected,
                Some(locator.clone()),
            )
            .unwrap();
            match (manager.check_for_updates().unwrap(), expected) {
                (UpdateCheck::UpdateAvailable(update), Some(version)) => {
                    assert_eq!(update.TargetFullRelease.Version, version);
                }
                (UpdateCheck::NoUpdateAvailable, None) => {}
                _ => panic!("unexpected update for {installed} on {selected:?}"),
            }
        }
    }

    #[test]
    fn public_update_feeds_use_sidenote_release_assets() {
        for (channel, expected) in [
            (Channel::Stable, "latest/download/releases.stable.json"),
            (Channel::Dev, "download/dev/releases.dev.json"),
            (Channel::Latest, "download/latest-main/releases.latest.json"),
        ] {
            let source = HttpSource::new(public_feed(channel));
            let url = source.feed_url(channel_name(channel)).unwrap();
            let expected = format!("https://github.com/harshanandak/sidenote/releases/{expected}");
            assert_eq!(url.as_str(), expected);
        }
    }

    #[test]
    fn latest_channel_persists_and_unknown_values_fall_back() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let channel_file = path.join("channel");

        fs::write(&channel_file, b"unknown").unwrap();
        assert_eq!(selected_channel(path, Channel::Latest), Channel::Latest);
        assert_eq!(selected_channel(path, Channel::Dev), Channel::Dev);

        save_channel(path, Channel::Latest).unwrap();
        assert_eq!(channel_name(Channel::Latest), "latest");
        assert_eq!(fs::read_to_string(channel_file).unwrap(), "latest");
        assert_eq!(selected_channel(path, Channel::Stable), Channel::Latest);
        save_channel(path, Channel::Stable).unwrap();
        assert_eq!(selected_channel(path, Channel::Latest), Channel::Stable);
    }

    #[test]
    fn same_version_hooks_revalidate_scripts_and_listener() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), "old version").unwrap();
        fs::write(root.path().join("update-listener.resume"), "resume").unwrap();
        let script = root.path().join("synthetic-script.ps1");
        fs::write(&script, "old script").unwrap();
        let calls = std::cell::RefCell::new(Vec::new());
        for expected in [true, false, false] {
            assert_eq!(
                reconcile_install(
                    root.path(),
                    || Ok(()),
                    || {
                        calls.borrow_mut().push("pipeline");
                        assert!(install_state::pipeline_pending(root.path()));
                        fs::write(&script, "new script").unwrap();
                        Ok(Complete)
                    },
                    || {
                        assert!(!install_state::pipeline_pending(root.path()));
                        assert_eq!(fs::read_to_string(&script).unwrap(), "new script");
                        calls.borrow_mut().push("listener");
                        Ok(())
                    }
                )
                .unwrap(),
                expected
            );
            assert!(!install_state::listener_pending(root.path()));
        }
        assert_eq!(
            *calls.borrow(),
            [
                "pipeline", "listener", "pipeline", "listener", "pipeline", "listener"
            ]
        );
    }

    #[test]
    fn failed_install_hook_remains_retryable() {
        for failed_step in ["pipeline", "listener"] {
            let root = tempfile::tempdir().unwrap();
            let started = std::cell::Cell::new(false);
            let pipeline = || Ok(Complete);
            assert!(
                reconcile_install(
                    root.path(),
                    || Ok(()),
                    || {
                        if failed_step == "pipeline" {
                            Err(PIPELINE_INSTALL_ERROR.into())
                        } else {
                            pipeline()
                        }
                    },
                    || {
                        started.set(true);
                        Err("listener failed".into())
                    }
                )
                .is_err()
            );
            assert!(
                started.get(),
                "pipeline failure must not leave the listener stopped"
            );
            assert!(install_state::completion_receipt_version(root.path()).is_none());
            assert!(install_state::listener_pending(root.path()));
            assert_eq!(
                install_state::pipeline_pending(root.path()),
                failed_step == "pipeline"
            );
            assert!(reconcile_install(root.path(), || Ok(()), pipeline, || Ok(())).unwrap());
            assert!(!install_state::pipeline_pending(root.path()));
        }
    }

    #[test]
    fn unconfigured_pipeline_install_retires_marker_without_error() {
        assert_eq!(
            pipeline_script_result(Some(PIPELINE_NOT_CONFIGURED_CODE)).unwrap(),
            PipelineCompletion::NotConfigured
        );
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), VERSION).unwrap();
        let marker = root.path().join("pipeline-install.pending");
        fs::write(&marker, VERSION).unwrap();
        let guard = InstallGuard::acquire(root.path()).unwrap();
        assert!(
            install_pending_pipeline(
                &guard,
                || pipeline_script_result(Some(PIPELINE_NOT_CONFIGURED_CODE)),
                || Ok(()),
            )
            .unwrap()
        );
        assert!(!install_state::pipeline_pending(root.path()));
        assert!(read_status(root.path()).error.is_none());
    }

    #[test]
    fn other_pipeline_exit_keeps_marker_retryable() {
        assert_eq!(
            pipeline_script_result(Some(1)).unwrap_err(),
            PIPELINE_INSTALL_ERROR
        );
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), VERSION).unwrap();
        let marker = root.path().join("pipeline-install.pending");
        fs::write(&marker, VERSION).unwrap();
        let guard = InstallGuard::acquire(root.path()).unwrap();
        assert_eq!(
            install_pending_pipeline(
                &guard,
                || pipeline_script_result(Some(1)),
                || panic!("failed install cleared status"),
            )
            .unwrap_err(),
            PIPELINE_INSTALL_ERROR
        );
        assert!(install_state::pipeline_pending(root.path()));
        assert_eq!(
            read_status(root.path()).error.as_deref(),
            Some(PIPELINE_INSTALL_ERROR)
        );
        assert!(install_pending_pipeline(&guard, || Ok(Complete), || Ok(())).unwrap());
        assert!(!install_state::pipeline_pending(root.path()));
    }

    #[test]
    fn pending_pipeline_overrides_a_completed_hook_receipt() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), VERSION).unwrap();
        fs::write(
            root.path().join("pipeline-install.pending"),
            "older version",
        )
        .unwrap();
        assert!(
            reconcile_install(
                root.path(),
                || Ok(()),
                || Ok(Complete),
                || Err("listener failed".into())
            )
            .is_err()
        );
        assert!(install_state::completion_receipt_version(root.path()).is_none());
        assert!(reconcile_install(root.path(), || Ok(()), || Ok(Complete), || Ok(())).unwrap());
    }

    #[test]
    fn same_version_listener_failure_is_visible_without_a_saved_status_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), VERSION).unwrap();
        // Simulate a failed status save: the existing resume marker must still expose failure.
        fs::create_dir(root.path().join("updates.json")).unwrap();
        let pipeline = || Ok(Complete);
        assert!(
            reconcile_install(
                root.path(),
                || Ok(()),
                pipeline,
                || Err(INSTALL_LISTENER_ERROR.into())
            )
            .is_err()
        );
        assert!(install_state::completion_receipt_version(root.path()).is_none());
        assert_eq!(
            read_status(root.path()).error.as_deref(),
            Some(INSTALL_LISTENER_ERROR)
        );
        assert!(reconcile_install(root.path(), || Ok(()), pipeline, || Ok(())).unwrap());
        assert!(!install_state::listener_pending(root.path()));
        assert!(read_status(root.path()).error.is_none());
    }

    #[test]
    fn overlapping_hook_does_no_work_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        let files = [
            "install-hook.complete",
            "pipeline-install.pending",
            "update-listener.resume",
            "update-listener.stop",
            "updates.json",
            "update-report.json",
        ];
        for name in files {
            fs::write(root.path().join(name), name).unwrap();
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(0)
            .open(root.path().join("install-hook.lock"))
            .unwrap();
        assert!(
            reconcile_installed(
                root.path(),
                Instant::now(),
                ReconciliationBudget::InstallOrRecovery,
                |_, _| Ok(()),
                |_| panic!("overlapping pipeline"),
                |_| panic!("overlapping listener"),
                |_| panic!("overlapping persist"),
            )
            .is_err()
        );
        for name in files {
            assert_eq!(fs::read(root.path().join(name)).unwrap(), name.as_bytes());
        }
        drop(lock);
        assert!(reconcile_install(root.path(), || Ok(()), || Ok(Complete), || Ok(())).unwrap());
    }

    #[test]
    fn pending_pipeline_survives_after_update_reset_and_restart() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), VERSION).unwrap();
        let marker = root.path().join("pipeline-install.pending");
        let status_path = root.path().join("updates.json");
        fs::write(&marker, VERSION).unwrap();
        let guard = InstallGuard::acquire(root.path()).unwrap();
        assert!(
            install_pending_pipeline(
                &guard,
                || Err(PIPELINE_INSTALL_ERROR.into()),
                || panic!("failed install cleared status")
            )
            .is_err()
        );
        assert_eq!(
            install_state::pipeline_version(root.path()).as_deref(),
            Some(VERSION)
        );
        for phase in [
            Phase::Checking,
            Phase::Downloading,
            Phase::Ready,
            Phase::Preparing,
        ] {
            let status = pipeline_status(
                Status {
                    phase: phase.clone(),
                    ..Default::default()
                },
                root.path(),
            );
            assert_eq!(status.phase, phase);
            assert_eq!(status.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
        }
        let status = Status {
            version: VERSION.into(),
            checked: Some("synthetic check".into()),
            ..Default::default()
        };
        fs::write(&status_path, serde_json::to_vec(&status).unwrap()).unwrap();
        for _ in 0..2 {
            let status = after_update_status(read_status(root.path()), root.path());
            assert_eq!(status.phase, Phase::Error);
            assert_eq!(status.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
            assert_eq!(status.version, VERSION);
            fs::write(&status_path, serde_json::to_vec(&status).unwrap()).unwrap();
            let restarted = read_status(root.path());
            assert_eq!(restarted.phase, Phase::Error);
            assert_eq!(restarted.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
            assert!(install_state::pipeline_pending(root.path()));
        }
        // A failed install, including a marker from an older version, remains pending.
        fs::write(&marker, "older version").unwrap();
        assert!(
            install_pending_pipeline(
                &guard,
                || panic!("wrong version installed"),
                || panic!("wrong version cleared status")
            )
            .is_err()
        );
        let reset = pipeline_status(Status::default(), root.path());
        assert_eq!(reset.phase, Phase::Error);
        assert_eq!(reset.error.as_deref(), Some(PIPELINE_INSTALL_ERROR));
        // Only successful completion removes the marker, enabling the normal reset.
        fs::write(&marker, VERSION).unwrap();
        assert!(install_pending_pipeline(&guard, || Ok(Complete), || Ok(())).unwrap());
        assert!(!install_state::pipeline_pending(root.path()));
        let cleared = after_update_status(read_status(root.path()), root.path());
        assert_eq!(cleared.phase, Phase::Idle);
        assert!(cleared.error.is_none());
        assert_eq!(cleared.checked.as_deref(), Some("synthetic check"));
    }

    #[test]
    fn pipeline_retry_survives_failure_between_status_save_and_marker_removal() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("install-hook.complete"), VERSION).unwrap();
        let marker = root.path().join("pipeline-install.pending");
        let path = root.path().join("updates.json");
        fs::write(&marker, VERSION).unwrap();
        fs::write(
            &path,
            serde_json::to_vec(&Status {
                phase: Phase::Error,
                error: Some(PIPELINE_INSTALL_ERROR.into()),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        let installs = std::cell::Cell::new(0);
        let guard = InstallGuard::acquire(root.path()).unwrap();
        let run = |interrupt| {
            install_pending_pipeline(
                &guard,
                || {
                    installs.set(installs.get() + 1);
                    Ok(Complete)
                },
                || {
                    fs::write(&path, serde_json::to_vec(&Status::default()).unwrap()).unwrap();
                    if interrupt {
                        Err("injected failure after status save".into())
                    } else {
                        Ok(())
                    }
                },
            )
        };
        assert_eq!(run(true).unwrap_err(), "injected failure after status save");
        assert!(
            install_state::pipeline_pending(root.path()),
            "retry marker was removed before cleanup finished"
        );
        let saved = read_saved_status(root.path());
        assert!(saved.error.is_none());
        assert_eq!(
            read_status(root.path()).error.as_deref(),
            Some(PIPELINE_INSTALL_ERROR)
        );
        assert!(run(false).unwrap());
        assert_eq!(installs.get(), 2);
        assert!(!install_state::pipeline_pending(root.path()));
        assert!(read_status(root.path()).error.is_none());

        fs::write(&marker, VERSION).unwrap();
        let mut options = OpenOptions::new();
        let _held = options.read(true).share_mode(1).open(&marker).unwrap();
        let error = install_pending_pipeline(&guard, || Ok(Complete), || Ok(())).unwrap_err();
        assert_eq!(error, PIPELINE_INSTALL_ERROR);
        let diagnostic = guard.pipeline.explain(error);
        assert!(diagnostic.contains("stage=pending_remove reason=diagnostic_unavailable"));
        assert!(diagnostic.contains("target=updates/pipeline-pending exit=- os_error=32"));
        assert_eq!(fs::read_to_string(&marker).unwrap(), VERSION);
    }

    #[test]
    fn pipeline_failure_reports_and_still_resumes_app_update() {
        let reported = std::cell::RefCell::new(None);
        let applied = std::cell::Cell::new(false);
        let result = finish_window_start(
            Err(PIPELINE_INSTALL_ERROR.into()),
            |error| *reported.borrow_mut() = Some(error),
            || {
                applied.set(true);
                Err::<(), _>("app update failure".into())
            },
        );
        assert!(applied.get());
        assert_eq!(reported.borrow().as_deref(), Some(PIPELINE_INSTALL_ERROR));
        assert_eq!(result.unwrap_err(), "app update failure");
    }

    #[test]
    fn successful_pipeline_retry_resumes_without_reporting_failure() {
        assert!(finish_window_start(Ok(()), |_| panic!("unexpected failure"), || Ok(())).is_ok());
    }

    #[test]
    fn window_apply_publishes_restarting_after_handoff_and_before_paint_delay() {
        for (from_window, accepted) in [(true, true), (true, false), (false, true)] {
            let phases = std::cell::RefCell::new(Vec::new());
            let painted = std::cell::Cell::new(false);
            let result = apply_ready(
                from_window,
                |phase| phases.borrow_mut().push(phase),
                |publish| {
                    publish(Phase::StoppingListener);
                    assert_eq!(
                        *phases.borrow(),
                        [Phase::Preparing, Phase::StoppingListener]
                    );
                    accepted
                        .then_some(ApplyOutcome::HandedOff)
                        .ok_or_else(|| "handoff failed".into())
                },
                |delay| {
                    assert_eq!(delay, Duration::from_millis(750));
                    assert_eq!(phases.borrow().last(), Some(&Phase::Restarting));
                    painted.set(true);
                },
            );
            assert_eq!(result.is_ok(), accepted);
            assert_eq!(painted.get(), from_window && accepted);
            assert_eq!(
                phases.borrow().contains(&Phase::Restarting),
                from_window && accepted
            );
        }
    }

    // The stalled peer exits when the operation returns; no detached request or worker remains.
    fn with_stalled_server(headers: bool, test: impl FnOnce(HttpSource)) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut source = HttpSource::new(&format!("http://{}", listener.local_addr().unwrap()));
        source.agent = ureq::Agent::config_builder().proxy(None).build().into();
        source.feed_deadline = Duration::from_secs(1);
        source.download_deadline = Duration::from_secs(1);
        let (tx, rx) = mpsc::channel();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if Instant::now() >= until
                            || rx.try_recv() != Err(mpsc::TryRecvError::Empty)
                        {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("Local accept failed: {error}"),
                }
            };
            if headers {
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10000\r\n\r\n{")
                    .unwrap();
            }
            let _ = rx.recv_timeout(Duration::from_secs(5));
        });
        let started = Instant::now();
        test(source);
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = tx.send(());
        server.join().unwrap();
    }

    #[test]
    fn public_feed_expires_while_waiting_for_headers_or_body() {
        for headers in [false, true] {
            with_stalled_server(headers, |source| {
                let error = source
                    .get_release_feed("win", &velopack::bundle::Manifest::default(), "test")
                    .unwrap_err();
                assert!(error.to_string().contains("Try again"), "{error}");
            });
        }
    }

    #[test]
    fn public_download_expires_and_releases_the_destination() {
        with_stalled_server(true, |source| {
            let root = std::env::temp_dir().join(format!("update-timeout-{}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            let destination = root.join("sidenote.nupkg");
            let asset = VelopackAsset {
                PackageId: "sidenote".into(),
                FileName: "sidenote.nupkg".into(),
                SHA256: "a".repeat(64),
                Size: 10000,
                ..Default::default()
            };
            let error = source
                .download_release_entry(&asset, destination.to_str().unwrap(), None)
                .unwrap_err();
            assert!(
                destination.exists(),
                "Request failed before download started: {error}"
            );
            assert!(
                error.to_string().to_lowercase().contains("timeout"),
                "{error}"
            );
            // Windows refuses this rename if a timed-out writer still owns the file.
            fs::rename(&destination, root.join("retry.nupkg")).unwrap();
            fs::remove_dir_all(root).unwrap();
        });
    }

    // Shadow the scheduler and process commands so tests cannot reach a real task or listener.
    const MOCK_LISTENER_TASK: &str = r#"
function Get-MockListenerIdentity {
    $groupOwner = $env:SIDENOTE_TEST_MISMATCH -eq 'default-owner'
    $user = if ($groupOwner) { 'S-1-5-18' } else { 'S-1-5-19' }
    $claimType = if ($env:SIDENOTE_TEST_MISMATCH -eq 'legacy-admin-owner') { [Security.Claims.ClaimTypes]::DenyOnlySid } else { [Security.Claims.ClaimTypes]::GroupSid }
    [PSCustomObject]@{
        User = [Security.Principal.SecurityIdentifier]$user
        UserClaims = @(if ($groupOwner -or $env:SIDENOTE_TEST_MISMATCH -in @('legacy-admin-owner', 'foreign-owner')) {
            $claim = [Security.Claims.Claim]::new($claimType, 'S-1-5-32-544')
            $claim.Properties.Add([Security.Claims.ClaimTypes]::WindowsSubAuthority, '5')
            $claim
        })
    }
}
function New-Object {
    param([string]$ComObject)
    if ($ComObject -ne 'Schedule.Service') { throw 'Unexpected COM request' }
    $task = [PSCustomObject]@{}
    $task | Add-Member ScriptMethod GetSecurityDescriptor {
        param($Flags)
        if ($Flags -notin @(1, 7) -or $env:SIDENOTE_TEST_MISMATCH -eq 'unreadable-owner') { throw 'Synthetic owner read error' }
        if ($env:SIDENOTE_TEST_MISMATCH -eq 'foreign-owner') { return 'O:S-1-5-21-101-102-103-1001' }
        if ($env:SIDENOTE_TEST_MISMATCH -in @('legacy-admin-owner', 'legacy-nonadmin-owner')) { return 'O:BA' }
        if ($env:SIDENOTE_TEST_MISMATCH -eq 'default-owner' -and !$script:userOwned) { return 'O:BA' }
        'O:' + (Get-MockListenerIdentity).User.Value
    }
    $task | Add-Member ScriptMethod SetSecurityDescriptor {
        param($Descriptor, $Flags)
        $owner = [Security.AccessControl.RawSecurityDescriptor]::new($Descriptor).Owner.Value
        if ($env:SIDENOTE_TEST_MISMATCH -ne 'default-owner' -or !$script:registered -or $Flags -ne 16 -or
            $owner -ne (Get-MockListenerIdentity).User.Value) { throw 'Unexpected owner change' }
        Write-TaskOperation 'set-owner'
        $script:userOwned = $true
    }
    $service = [PSCustomObject]@{ Task = $task }
    $service | Add-Member ScriptMethod Connect {}
    $service | Add-Member ScriptMethod GetFolder { $this }
    $service | Add-Member ScriptMethod GetTask {
        switch ($env:SIDENOTE_TEST_MISMATCH) {
            { $_ -in @('absent', 'default-owner') -and !$script:registered } { throw [Runtime.InteropServices.COMException]::new('Synthetic missing task', -2147024894) }
            'inaccessible' { throw [Runtime.InteropServices.COMException]::new('Synthetic read refusal', -2147024891) }
        }
        $this.Task
    }
    $service
}
function Get-ScheduledTask {
    if ($env:SIDENOTE_TEST_MISMATCH -in @('absent', 'default-owner') -and !$script:registered) { return }
    $action = [PSCustomObject]@{ Execute = $env:SIDENOTE_TASK_EXE; Arguments = $env:SIDENOTE_TASK_ARGS }
    $actions = @($action)
    $principal = [PSCustomObject]@{ UserId = (Get-MockListenerIdentity).User.Value; LogonType = 'Interactive'; RunLevel = 'Limited' }
    $settings = [PSCustomObject]@{ Enabled = $true; MultipleInstances = 'IgnoreNew'; ExecutionTimeLimit = 'PT0S' }
    $triggers = @(New-ScheduledTaskTrigger -AtLogOn -User $principal.UserId)
    if ($script:migrated -or $env:SIDENOTE_TEST_MISMATCH -notin @('legacy', 'unsaved', 'validate-only', 'foreign-owner')) { $triggers += New-ScheduledTaskTrigger }
    switch ($env:SIDENOTE_TEST_MISMATCH) {
        'exe' { $action.Execute = 'other.exe' }
        'args' { $action.Arguments = '--other' }
        'extra-args' { $action.Arguments = '--listen --synthetic' }
        'multiple-actions' { $actions += $action }
        'foreign-principal' { $principal.UserId = 'S-1-5-18' }
        'unreadable-principal' { $principal.UserId = 'S-1-invalid' }
        'cross-root' { $action.Execute = 'C:\prior\current\sidenote.exe' }
        'privilege' { $principal.RunLevel = 'Highest' }
        'disabled' { $settings.Enabled = $false }
    }
    [PSCustomObject]@{ TaskName = $env:SIDENOTE_TASK_NAME; Actions = $actions; Principal = $principal; Settings = $settings; Triggers = $triggers }
}
function New-ScheduledTaskTrigger {
    param([switch]$AtLogOn, [string]$User, [switch]$Once, $At, $RepetitionInterval)
    $kind = if ($AtLogOn) { 'MSFT_TaskLogonTrigger' } else { 'MSFT_TaskTimeTrigger' }
    if ($AtLogOn) { $User = ([Security.Principal.SecurityIdentifier]$User).Translate([Security.Principal.NTAccount]).Value }
    [PSCustomObject]@{ CimClass = [PSCustomObject]@{ CimClassName = $kind }; Enabled = $true; UserId = $User; Repetition = [PSCustomObject]@{ Interval = 'PT5M'; Duration = ''; StopAtDurationEnd = $true } }
}
function Write-TaskOperation($Operation) {
    if ($env:SIDENOTE_TEST_OPERATIONS) {
        [IO.File]::AppendAllText($env:SIDENOTE_TEST_OPERATIONS, "$Operation`n")
    }
}
function New-ScheduledTaskAction {}
function New-ScheduledTaskPrincipal {}
function New-ScheduledTaskSettingsSet {}
function Register-ScheduledTask {
    Write-TaskOperation 'register'
    if ($env:SIDENOTE_TEST_MISMATCH -notin @('absent', 'default-owner')) { throw 'Unexpected registration' }
    $script:registered = $true
}
function Set-ScheduledTask {
    param($TaskPath, $TaskName, $Trigger, $Settings)
    Write-TaskOperation 'repair'
    if ($env:SIDENOTE_TEST_MISMATCH -notin @('legacy', 'unsaved')) { throw 'Unexpected migration' }
    if (@($Trigger).Count -ne 2 -or $Settings.MultipleInstances -ne 2) { throw 'Invalid migration' }
    $script:migrated = $env:SIDENOTE_TEST_MISMATCH -ne 'unsaved'
}
function Start-ScheduledTask {
    Write-TaskOperation 'start'
    $script:started = $true
}
function New-ListenerTestStopwatch {
    $script:elapsedMs = 0
    $clock = [PSCustomObject]@{}
    Add-Member -InputObject $clock -MemberType ScriptProperty -Name Elapsed -Value {
        [TimeSpan]::FromMilliseconds($script:elapsedMs)
    }
    $clock
}
function Start-Sleep {
    param([int]$Milliseconds)
    $script:elapsedMs += $Milliseconds
}
function Get-CimInstance {
    $script:samples++
    if ($env:SIDENOTE_TEST_MISMATCH -eq 'no-process' -or
        ($env:SIDENOTE_TEST_MISMATCH -eq 'exits' -and $script:samples -gt 1) -or
        ($env:SIDENOTE_TEST_MISMATCH -eq 'restarting' -and $script:samples -lt 3)) { return }
    [PSCustomObject]@{ ExecutablePath = $env:SIDENOTE_TASK_EXE; CommandLine = '--listen'; ProcessId = 123; CreationDate = [datetime]'2026-01-01' }
}
$script:samples = 0
$script:started = $false
$script:migrated = $false
"#;

    fn mock_task_script() -> String {
        LISTENER_TASK_SCRIPT
            .replace(
                "[Diagnostics.Stopwatch]::StartNew()",
                "(New-ListenerTestStopwatch)",
            )
            .replace(
                "[Security.Principal.WindowsIdentity]::GetCurrent()",
                "(Get-MockListenerIdentity)",
            )
    }

    fn mock_install_task(
        root: &Path,
        scenario: &str,
        mode: ListenerTaskMode,
    ) -> Result<(), ListenerTaskError> {
        run_listener_task(
            crate::platform::windows_powershell()
                .env("SIDENOTE_TEST_MISMATCH", scenario)
                .env("SIDENOTE_TEST_OPERATIONS", root.join("task-operations")),
            &format!("{MOCK_LISTENER_TASK}\n{}", mock_task_script()),
            mode,
            "Sidenote mock listener",
            &root.join("current/sidenote.exe"),
            "--listen",
            // The deadline test uses a simulated clock to isolate it from PowerShell startup.
            Instant::now() + Duration::from_secs(60),
        )
    }

    #[test]
    fn fast_update_hands_slow_listener_to_startup() {
        for ready_at_startup in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path();
            let lock_path = path.join("update-listener.lock");
            let probe = || exclusive_at(&lock_path).map(Some);
            let started = Instant::now();
            let report = |status: &Status| serde_json::json!(status);
            let result = reconcile_installed(
                path,
                started,
                ReconciliationBudget::FastUpdate,
                |mode, deadline| {
                    assert!(deadline <= started + UPDATE_HOOK_WORK_LIMIT);
                    mock_install_task(path, "no-process", mode)
                },
                |_| panic!("the fast hook must defer the pipeline"),
                |_| {
                    wait_for_listener(Instant::now(), probe, |_| {
                        panic!("the hook's readiness budget expired")
                    })
                },
                report,
            );
            assert!(result.is_ok(), "slow listener failed the hook: {result:?}");
            assert!(!path.join("task-operations").exists());
            assert!(install_state::listener_pending(path));
            assert!(install_state::completion_receipt_version(path).is_none());
            assert!(read_saved_status(path).error.is_none());

            let _held = ready_at_startup.then(|| probe().unwrap());
            let startup = start_installed(
                path,
                Instant::now(),
                |guard, _| {
                    reconcile_and_save(
                        guard,
                        || Ok(()),
                        Some(|| Ok(Complete)),
                        || {
                            wait_for_listener(Instant::now(), probe, |_| unreachable!())
                                .map(|()| ListenerCompletion::Ready)
                        },
                        report,
                    )?
                    .listener
                },
                |_| panic!("startup skipped pending listener recovery"),
                |_| panic!("startup skipped pending listener recovery"),
                || false,
                report,
            );
            let error = if ready_at_startup {
                assert!(!startup.unwrap());
                assert_eq!(
                    install_state::completion_receipt_version(path).as_deref(),
                    Some(VERSION)
                );
                None
            } else {
                let error = startup.unwrap_err();
                assert!(error.contains("The meeting listener did not start"));
                assert!(install_state::completion_receipt_version(path).is_none());
                Some(error)
            };
            assert_eq!(install_state::listener_pending(path), !ready_at_startup);
            assert_eq!(read_saved_status(path).error, error);
        }
    }

    #[test]
    fn fast_update_fits_its_limit_when_task_commands_are_slow() {
        let root = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let clock = std::cell::Cell::new(started);
        let result = reconcile_installed(
            root.path(),
            started,
            ReconciliationBudget::FastUpdate,
            |_, deadline| {
                let finished = clock.get() + Duration::from_millis(3600);
                clock.set(finished.min(deadline));
                if finished > deadline {
                    Err(ListenerTaskError::TimedOut)
                } else {
                    Ok(())
                }
            },
            |_| panic!("the fast hook must defer the pipeline"),
            |_| panic!("the fast hook must not wait for readiness"),
            |status| serde_json::json!(status),
        );
        assert!(
            result.is_ok(),
            "slow task commands failed the hook: {result:?}"
        );
        assert!(clock.get() - started <= UPDATE_HOOK_WORK_LIMIT);
    }

    #[test]
    fn fast_update_checks_the_task_once_and_leaves_the_start_to_the_restarted_app() {
        let root = tempfile::tempdir().unwrap();
        let checks = std::cell::Cell::new(0);
        let result = reconcile_installed(
            root.path(),
            Instant::now(),
            ReconciliationBudget::FastUpdate,
            |mode, _| {
                assert!(matches!(mode, ListenerTaskMode::Preflight));
                checks.set(checks.get() + 1);
                Ok(())
            },
            |_| panic!("the fast hook must defer the pipeline"),
            |_| panic!("the fast hook must not wait for readiness"),
            |status| serde_json::json!(status),
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(checks.get(), 1);
        assert!(install_state::listener_pending(root.path()));
    }

    #[test]
    fn fast_update_still_fails_on_task_rejection_or_io() {
        for (scenario, expected) in [
            ("preflight", ListenerTaskError::OtherUser.message()),
            ("timeout", ListenerTaskError::TimedOut.message()),
            (
                "stop-marker",
                "Could not clear the listener stop marker.".into(),
            ),
            ("report", "Could not save installation status.".into()),
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path();
            match scenario {
                "stop-marker" => fs::create_dir(path.join("update-listener.stop")).unwrap(),
                "report" => fs::create_dir(path.join("update-report.json")).unwrap(),
                _ => {}
            }
            let result = reconcile_installed(
                path,
                Instant::now(),
                ReconciliationBudget::FastUpdate,
                |_, _| match scenario {
                    "preflight" => Err(ListenerTaskError::OtherUser),
                    "timeout" => Err(ListenerTaskError::TimedOut),
                    _ => Ok(()),
                },
                |_| panic!("the fast hook must defer the pipeline"),
                |_| panic!("the fast hook must not wait for readiness"),
                |status| serde_json::json!(status),
            );
            let error = result.unwrap_err();
            if scenario == "report" {
                let (message, detail) = error.split_once(" (").unwrap();
                assert_eq!(message, expected);
                let fields = "stage=status_save reason=diagnostic_unavailable target=updates/status exit=- os_error=";
                let (_, code) = detail.split_once(fields).unwrap();
                assert!(code.strip_suffix(')').unwrap().parse::<u32>().is_ok());
            } else {
                assert_eq!(error, expected, "{scenario}");
            }
            assert_eq!(
                install_state::listener_pending(path),
                !matches!(scenario, "preflight" | "timeout"),
                "{scenario}"
            );
            assert!(install_state::completion_receipt_version(path).is_none());
        }
    }

    #[test]
    fn install_preflight_refuses_unsafe_task_without_side_effects() {
        for (scenario, error) in [
            ("foreign-principal", ListenerTaskError::OtherUser),
            ("foreign-owner", ListenerTaskError::OtherUser),
            ("legacy-nonadmin-owner", ListenerTaskError::OtherUser),
            ("privilege", ListenerTaskError::Elevated),
            ("disabled", ListenerTaskError::Disabled),
            ("extra-args", ListenerTaskError::UnmanagedAction),
            ("multiple-actions", ListenerTaskError::UnmanagedAction),
            ("unreadable-principal", ListenerTaskError::PermissionDenied),
            ("unreadable-owner", ListenerTaskError::PermissionDenied),
            ("inaccessible", ListenerTaskError::PermissionDenied),
            ("exe", ListenerTaskError::UnmanagedAction),
            ("cross-root", ListenerTaskError::UnmanagedAction),
            ("changed-under-lock", ListenerTaskError::OtherUser),
        ] {
            let root = tempfile::tempdir().unwrap();
            let files = [
                "pipeline-install.pending",
                "update-listener.stop",
                "update-listener.resume",
                "install-hook.complete",
            ];
            for file in files {
                fs::write(root.path().join(file), file).unwrap();
            }
            let lock = root.path().join("install-hook.lock");
            let result = reconcile_installed(
                root.path(),
                Instant::now(),
                ReconciliationBudget::InstallOrRecovery,
                |mode, _| {
                    let task = if scenario == "changed-under-lock" {
                        match OpenOptions::new().write(true).open(&lock) {
                            Err(error) if error.raw_os_error() == Some(32) => "foreign-owner",
                            Err(error) if error.kind() == io::ErrorKind::NotFound => "none",
                            other => {
                                panic!("expected an absent or exclusively held lock: {other:?}")
                            }
                        }
                    } else {
                        scenario
                    };
                    mock_install_task(root.path(), task, mode)
                },
                |_| panic!("unexpected pipeline call for {scenario}"),
                |_| panic!("unexpected listener recovery for {scenario}"),
                |status| serde_json::json!({"status":status}),
            );
            let message = error.message();
            assert_eq!(result.unwrap_err(), message, "{scenario}");
            for file in files {
                assert_eq!(fs::read_to_string(root.path().join(file)).unwrap(), file);
            }
            assert_eq!(lock.exists(), scenario == "changed-under-lock");
            assert!(!root.path().join("task-operations").exists(), "{scenario}");
            if scenario == "changed-under-lock" {
                assert_eq!(read_saved_status(root.path()).error, Some(message));
            } else {
                assert!(!root.path().join("updates.json").exists(), "{scenario}");
                assert!(
                    !root.path().join("update-report.json").exists(),
                    "{scenario}"
                );
            }
        }
    }

    #[test]
    fn install_preflight_allows_absent_and_same_install_task() {
        for (scenario, operations) in [
            ("absent", "register\nstart\n"),
            ("default-owner", "register\nset-owner\nstart\n"),
            ("none", "start\n"),
            ("legacy-admin-owner", "start\n"),
            ("legacy", "repair\nstart\n"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let log = root.path().join("task-operations");
            let probes = std::cell::Cell::new(0);
            assert!(
                reconcile_installed(
                    root.path(),
                    Instant::now(),
                    ReconciliationBudget::InstallOrRecovery,
                    |mode, _| {
                        probes.set(probes.get() + 1);
                        mock_install_task(root.path(), scenario, mode)
                    },
                    |_| {
                        assert_eq!(probes.get(), 2);
                        assert!(!log.exists(), "preflight touched the task: {scenario}");
                        assert_eq!(
                            install_state::pipeline_version(root.path()).as_deref(),
                            Some(VERSION)
                        );
                        Ok(Complete)
                    },
                    |_| mock_install_task(
                        root.path(),
                        scenario,
                        ListenerTaskMode::Recover {
                            run: true,
                            register: true
                        },
                    )
                    .map_err(ListenerTaskError::message),
                    |status| serde_json::json!({"status":status}),
                )
                .unwrap_or_else(|error| panic!("{scenario}: {error}")),
                "{scenario}"
            );
            assert_eq!(fs::read_to_string(log).unwrap(), operations, "{scenario}");
            assert!(
                install_state::completion_receipt_version(root.path()).as_deref() == Some(VERSION),
                "{scenario}"
            );
        }
    }

    #[test]
    fn recovery_refuses_foreign_task_owner_before_repair_or_start() {
        let root = tempfile::tempdir().unwrap();
        for scenario in ["foreign-owner", "legacy-nonadmin-owner"] {
            let refused = mock_install_task(
                root.path(),
                scenario,
                ListenerTaskMode::Recover {
                    run: true,
                    register: true,
                },
            );
            assert!(refused.is_err(), "{scenario}");
            assert!(!root.path().join("task-operations").exists(), "{scenario}");
        }
    }

    #[test]
    fn reconciliation_shares_one_deadline_and_reserves_recovery_time() {
        assert_reconciliation_budget(ReconciliationBudget::InstallOrRecovery, 25);
    }

    #[test]
    fn update_reconciliation_fits_velopack_hook_deadline() {
        assert_reconciliation_budget(ReconciliationBudget::FastUpdate, 7);
    }

    fn assert_reconciliation_budget(budget: ReconciliationBudget, work_seconds: u64) {
        let root = tempfile::tempdir().unwrap();
        let fast = matches!(budget, ReconciliationBudget::FastUpdate);
        let started = Instant::now();
        let clock = std::cell::Cell::new(started);
        let spend = |maximum: Duration, deadline: Instant| {
            let now = clock.get();
            clock.set(now + maximum.min(deadline.saturating_duration_since(now)));
        };
        let recover = |deadline| {
            assert!(deadline - clock.get() >= Duration::from_secs(4));
            spend(TASK_COMMAND_TIMEOUT + Duration::from_secs(8), deadline);
        };
        let result = reconcile_installed(
            root.path(),
            started,
            budget,
            |mode, deadline| match mode {
                ListenerTaskMode::Preflight => {
                    assert_eq!(mode.command_deadline(clock.get(), deadline), deadline);
                    spend(TASK_COMMAND_TIMEOUT, deadline);
                    Ok(())
                }
                ListenerTaskMode::Recover { .. } => unreachable!(),
            },
            |run| {
                assert!(!fast, "the fast hook must defer the pipeline");
                spend(Duration::from_secs(7), run.deadline.unwrap());
                Err(PIPELINE_INSTALL_ERROR.into())
            },
            |deadline| {
                recover(deadline);
                Err(INSTALL_LISTENER_ERROR.into())
            },
            |status| serde_json::json!({"status":status}),
        );
        if fast {
            assert!(result.is_ok(), "{result:?}");
        } else {
            assert_eq!(result.unwrap_err(), PIPELINE_INSTALL_ERROR);
        }
        assert_eq!(clock.get() - started, Duration::from_secs(work_seconds));
        assert!(install_state::completion_receipt_version(root.path()).is_none());
    }

    #[test]
    fn mismatched_listener_task_is_never_started() {
        use std::os::windows::process::CommandExt;
        let suffix = r#"
} catch { if ($script:started) { exit 2 }; exit 1 }
if ($script:started) { exit 0 }; exit 3
"#;
        let real_clock = "[Diagnostics.Stopwatch]::StartNew()";
        assert_eq!(LISTENER_TASK_SCRIPT.matches(real_clock).count(), 1);
        let script = mock_task_script();
        for mismatch in [
            "none",
            "exe",
            "args",
            "privilege",
            "disabled",
            "legacy",
            "unsaved",
            "validate-only",
            "no-process",
            "exits",
            "restarting",
        ] {
            let status = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!("{MOCK_LISTENER_TASK}\ntry {{\n{script}\n{suffix}"),
                ])
                .env("SIDENOTE_TASK_NAME", "Sidenote mock listener")
                .env("SIDENOTE_TASK_EXE", "sidenote-test.exe")
                .env("SIDENOTE_TASK_ARGS", "--listen")
                .env("SIDENOTE_TASK_RUN", "yes")
                .env(
                    "SIDENOTE_TASK_REGISTER",
                    if matches!(mismatch, "legacy" | "unsaved") {
                        "yes"
                    } else {
                        "no"
                    },
                )
                .env("SIDENOTE_TEST_MISMATCH", mismatch)
                .creation_flags(0x08000000)
                .status()
                .unwrap();
            assert_eq!(
                status.code(),
                Some(if matches!(mismatch, "none" | "legacy" | "restarting") {
                    0
                } else if matches!(mismatch, "no-process" | "exits") {
                    2
                } else {
                    1
                }),
                "{mismatch}"
            );
        }
    }

    #[test]
    fn task_timeout_uses_the_lock_and_retries_without_hiding_definite_failure() {
        let now = Instant::now();
        let mut validation = TaskValidation::default();
        validation.complete(&Err(ListenerTaskError::TimedOut), now);
        assert_eq!(validation.retry_after, Some(now + Duration::from_secs(30)));
        assert!(validation.resolve(Ok(())).is_ok());
        assert!(validation.resolve(Err("listener absent".into())).is_err());
        validation.complete(
            &Err(ListenerTaskError::Failed("mismatched task".into())),
            now,
        );
        assert_eq!(validation.resolve(Ok(())).unwrap_err(), "mismatched task");
        validation.complete(&Err(ListenerTaskError::TimedOut), now);
        assert_eq!(validation.resolve(Ok(())).unwrap_err(), "mismatched task");
        validation.complete(&Ok(()), now);
        assert!(validation.resolve(Ok(())).is_ok());
        assert!(validation.retry_after.is_none());
        assert!(validation.resolve(Err("listener absent".into())).is_err());
    }

    #[test]
    fn listener_failure_is_independent_and_retry_clears_it_only_on_success() {
        let mut listener = ListenerStatus::default();
        listener.complete(&Err(
            "Listener task does not target this user and install".into()
        ));
        assert!(!listener.ready);
        assert!(listener.error.is_some());
        listener.complete(&Err("Still mismatched".into()));
        assert!(!listener.ready);
        assert_eq!(listener.error.as_deref(), Some("Still mismatched"));
        listener.complete(&Ok(()));
        assert!(listener.ready);
        assert!(listener.error.is_none());
    }

    #[test]
    fn focus_checks_wait_more_than_thirty_minutes_since_the_attempt() {
        let attempt = Instant::now();
        assert!(!focus_check_due(attempt, attempt));
        assert!(!focus_check_due(attempt, attempt + FOCUS_CHECK_AFTER));
        assert!(focus_check_due(
            attempt,
            attempt + FOCUS_CHECK_AFTER + Duration::from_nanos(1)
        ));
        // A failed check also becomes the latest attempt.
        let retry = attempt + FOCUS_CHECK_AFTER + Duration::from_secs(1);
        assert!(!focus_check_due(retry, retry + Duration::from_secs(60)));
    }

    #[test]
    fn rejects_untrusted_package_paths_before_cache_lookup() {
        for name in [
            "../sidenote.nupkg",
            "other/sidenote.nupkg",
            "https://example.com/a.nupkg",
        ] {
            let asset = VelopackAsset {
                PackageId: "sidenote".into(),
                FileName: name.into(),
                SHA256: "a".repeat(64),
                ..Default::default()
            };
            assert!(!valid_asset(&asset));
            assert_eq!(
                cache_path(&asset).unwrap_err(),
                "The update package is invalid."
            );
        }
    }

    #[test]
    fn feed_error_names_the_missing_channel_index() {
        let root = tempfile::tempdir().unwrap();
        // FileSource reads the index with read_to_string, so a missing index is Io(NotFound).
        let error = velopack::Error::Io(
            fs::read_to_string(root.path().join("releases.dev.json")).unwrap_err(),
        );
        let message = feed_error(Some(root.path()), Channel::Dev, &error);
        assert!(message.contains("releases.dev.json"), "{message}");
        assert!(message.contains("missing"), "{message}");
        assert!(
            message.contains(&root.path().display().to_string()),
            "{message}"
        );
    }

    #[test]
    fn feed_error_keeps_access_denied_for_an_existing_index() {
        let root = tempfile::tempdir().unwrap();
        let error = velopack::Error::Io(io::Error::from(io::ErrorKind::PermissionDenied));
        let message = feed_error(Some(root.path()), Channel::Dev, &error);
        assert!(message.contains("releases.dev.json"), "{message}");
        assert!(message.contains("permission denied"), "{message}");
        assert!(!message.contains("missing"), "{message}");
    }

    #[test]
    fn feed_error_never_copies_feed_content() {
        let root = tempfile::tempdir().unwrap();
        let bad = r#"{"Assets":[{"Size":"private-feed-marker"}]}"#;
        let error = velopack::Error::Json(
            serde_json::from_str::<velopack::VelopackAssetFeed>(bad).unwrap_err(),
        );
        let message = feed_error(Some(root.path()), Channel::Dev, &error);
        assert!(!message.contains("private-feed-marker"), "{message}");
        assert!(message.contains("releases.dev.json"), "{message}");
        assert!(message.contains("line 1"), "{message}");
    }

    #[test]
    fn feed_error_keeps_the_connection_message_for_the_public_feed() {
        let error = velopack::Error::Generic("synthetic".into());
        assert_eq!(
            feed_error(None, Channel::Dev, &error),
            "Could not read the update feed. Check your connection and try again."
        );
    }
}

#[cfg(test)]
#[path = "updates_windows/admission_tests.rs"]
mod admission_tests;
