//! Meeting-only model files. This module never invokes Hex or loads model code.
pub use super::model_catalog_data::{CLEANUP_TAGGER_MODEL, VOICE_MODEL};
use super::{model_catalog_data::MODELS, state_dir, store_io};
pub mod speech_packs;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const CPU_LANGUAGE_PACKS: [&str; 4] = [
    "silero-vad",
    "anuvani-lid-int8",
    "indicconformer-hi-ctc",
    "indicconformer-te-ctc",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtime {
    Hex,
    SherpaOnnx,
    /// GGUF models run by the built-in recorder's `sidenote-asr` worker (transcribe.cpp, ADR 0011 D3).
    TranscribeCpp,
    /// ONNX models run in pure Rust (tract), never by a speech engine.
    Tract,
}
impl Runtime {
    pub fn name(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::SherpaOnnx => "sherpa-onnx",
            Self::TranscribeCpp => "transcribe-cpp",
            Self::Tract => "tract",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Asr,
    LanguageId,
    Diarization,
    VoiceActivity,
    Cleanup,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeTier {
    Default,
    OptIn,
}

pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub languages: &'static [&'static str],
    pub runtime: Runtime,
    pub role: Role,
    pub files: &'static [ModelFile],
    pub licence: &'static str,
    pub minimum_ram_mb: Option<u32>,
    pub source: &'static str,
    pub runtime_note: &'static str,
}

/// Slowest sustained download accepted after the first minute (16 KB/s, about 128 kbit/s).
const MIN_BYTES_PER_SEC: u64 = 16 * 1024;
/// Bytes asked for by the first ranged piece of a file, and by the next
/// after a failure (Hex #3746, adapted from hex 97e0a979f).
const FIRST_PIECE: u64 = 8 << 20;
/// The most asked for in one ranged piece.
const MAX_PIECE: u64 = 64 << 20;
/// A piece that arrives this quickly doubles the next one.
const GROW_UNDER: Duration = Duration::from_secs(60);
/// Consecutive piece failures tolerated before the install gives up; the
/// `.part` file resumes on the next attempt.
const PIECE_ATTEMPTS: u32 = 3;

/// The next piece size after one that took `elapsed`: doubled (to at most
/// [`MAX_PIECE`]) while pieces arrive within [`GROW_UNDER`], unchanged
/// after a slow one. Pieces share one kept-alive connection per install, so
/// growing them avoids restarting TCP slow start every 8 MiB (Hex #3746).
fn next_piece_size(size: u64, elapsed: Duration) -> u64 {
    if elapsed < GROW_UNDER {
        (size * 2).min(MAX_PIECE)
    } else {
        size
    }
}

/// The inclusive end of the ranged piece starting at `offset`: `size`
/// bytes capped at the file's last byte. Callers guarantee `offset < total`.
fn piece_end_inclusive(offset: u64, size: u64, total: u64) -> u64 {
    (offset + size).min(total) - 1
}

// Small defaults. Hindi IndicConformer and Anuvani are measured (ADR 0009 (b), 2026-11-09:
// 12.8 WER on Hindi; 1% of Hindi and 5% of mixed clips missed). The other IndicConformer
// languages are the only small option found and are unmeasured. Anuvani is recommended only
// when more than one language is declared; the Settings screen applies that rule.
pub const PROVISIONAL_DEFAULT_IDS: &[&str] = &[
    "anuvani-lid-int8",
    "indicconformer-hi-ctc",
    "indicconformer-bn-ctc",
    "indicconformer-ta-ctc",
    "indicconformer-te-ctc",
    "indicconformer-mr-ctc",
];
impl Model {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }
    pub fn size_tier(&self) -> SizeTier {
        if PROVISIONAL_DEFAULT_IDS.contains(&self.id) {
            SizeTier::Default
        } else {
            SizeTier::OptIn
        }
    }
}
/// The models people choose between for speech. The voice model is not one of them.
pub fn catalog() -> &'static [Model] {
    MODELS
}
/// The optional on-device cleanup model, kept out of [`catalog`] and off by default.
pub fn cleanup_model() -> &'static Model {
    &CLEANUP_TAGGER_MODEL
}
/// Any model Sidenote can hold, including the voice and cleanup models that [`catalog`] leaves out.
pub fn model(id: &str) -> io::Result<&'static Model> {
    catalog()
        .iter()
        .chain([&VOICE_MODEL, &CLEANUP_TAGGER_MODEL])
        .find(|m| m.id == id)
        .ok_or_else(|| store_io::invalid("Unknown model id"))
}

#[derive(Clone, Copy, Debug)]
pub enum Phase {
    Downloading,
    Verifying,
}
#[derive(Clone, Debug)]
pub struct Progress {
    pub downloaded: u64,
    pub total: u64,
    pub phase: Phase,
}
#[derive(Clone)]
pub struct ModelStore {
    root: PathBuf,
}
impl Default for ModelStore {
    fn default() -> Self {
        Self::new(state_dir())
    }
}
impl ModelStore {
    pub fn new(state: PathBuf) -> Self {
        Self {
            root: state.join("models"),
        }
    }
    fn dir(&self, m: &Model) -> PathBuf {
        self.root.join(m.id)
    }
    fn lock(&self, m: &Model) -> io::Result<store_io::LockGuard> {
        store_io::lock(&self.root.join(format!("{}.lock", m.id)))
    }
    /// Only complete, verified installations have a receipt. Never returns Hex's paths.
    pub fn installed_paths(&self, id: &str) -> io::Result<Option<Vec<PathBuf>>> {
        let m = model(id)?;
        if m.runtime == Runtime::Hex {
            return Ok(None);
        }
        reject_link(&self.root)?;
        let dir = self.dir(m);
        reject_link(&dir)?;
        let receipt = dir.join("installed.json");
        reject_link(&receipt)?;
        let expected: Vec<_> = m
            .files
            .iter()
            .map(|f| (f.name, f.sha256, f.bytes))
            .collect();
        let Ok(bytes) = fs::read(&receipt) else {
            return Ok(None);
        };
        if bytes != serde_json::to_vec(&expected)? {
            return Ok(None);
        }
        // The receipt is written after every file is verified and renamed, so a file changed
        // later (same size or not) is newer than the receipt and no longer counts. This does not
        // catch silent bit rot; a full re-hash is too slow for every lookup.
        let Ok(receipt_time) = fs::metadata(&receipt).and_then(|m| m.modified()) else {
            return Ok(None);
        };
        let paths: Vec<_> = m.files.iter().map(|f| dir.join(f.name)).collect();
        if paths.iter().zip(m.files).all(|(p, f)| {
            fs::symlink_metadata(p).is_ok_and(|meta| {
                meta.is_file()
                    && !meta.file_type().is_symlink()
                    && meta.len() == f.bytes
                    && meta.modified().is_ok_and(|t| t <= receipt_time)
            })
        }) {
            Ok(Some(paths))
        } else {
            Ok(None)
        }
    }
    /// Explicit administration re-hashes every file; readiness lookups remain inexpensive.
    pub fn verify_installed(&self, id: &str) -> io::Result<bool> {
        let m = model(id)?;
        if m.runtime == Runtime::Hex {
            return Err(store_io::invalid("Hex manages this model"));
        }
        let _lock = self.lock(m)?;
        let Some(paths) = self.installed_paths(id)? else {
            return Ok(false);
        };
        for (path, file) in paths.iter().zip(m.files) {
            if !verify(path, file, &|| Ok(()))? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Includes partial files so Settings can offer resume or cleanup after a restart.
    pub fn stored_bytes(&self, id: &str) -> io::Result<u64> {
        let m = model(id)?;
        if m.runtime == Runtime::Hex {
            return Ok(0);
        }
        reject_link(&self.root)?;
        let dir = self.dir(m);
        reject_link(&dir)?;
        let mut bytes = 0;
        for f in m.files {
            for name in [f.name.to_owned(), format!("{}.part", f.name)] {
                let path = dir.join(name);
                reject_link(&path)?;
                match fs::metadata(path) {
                    Ok(meta) if meta.is_file() => bytes += meta.len(),
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(bytes)
    }
    /// Removes only this catalogue id, serialized against installs in every app process.
    /// Downloaded Sidenote-owned catalog models are deleted; Hex-managed
    /// models are refused, and a store rooted (by mistake or config) inside
    /// Hex's shared models folder is refused too, so a remove can never
    /// delete files from the shared Hex GGUF dir (hex 6f7f9f7e2, adapted).
    pub fn remove(&self, id: &str) -> io::Result<()> {
        self.remove_with_hex_dirs(id, &sidenote_recorder::hex_models::hex_models_dirs())
    }

    fn remove_with_hex_dirs(&self, id: &str, hex_dirs: &[PathBuf]) -> io::Result<()> {
        let m = model(id)?;
        if m.runtime == Runtime::Hex {
            return Err(store_io::invalid("Hex manages this model"));
        }
        reject_link(&self.root)?;
        let dir = self.dir(m);
        if path_is_in_hex_models(&dir, hex_dirs) {
            return Err(store_io::invalid(
                "Refusing to remove a model inside Hex's shared models folder",
            ));
        }
        let _lock = self.lock(m)?;
        reject_link(&dir)?;
        match fs::remove_dir_all(dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
    #[cfg(all(windows, feature = "asr-runtime"))]
    pub(crate) fn incomplete_cpu_language_pack_count(&self) -> Option<u8> {
        let ready = CPU_LANGUAGE_PACKS
            .iter()
            .filter(|id| self.installed_paths(id).is_ok_and(|paths| paths.is_some()))
            .count();
        (ready < CPU_LANGUAGE_PACKS.len()).then_some(ready as u8)
    }

    pub fn install(
        &self,
        id: &str,
        cancel: &AtomicBool,
        progress: impl FnMut(Progress),
    ) -> io::Result<()> {
        let check = &|| check_cancel(cancel);
        let m = model(id)?;
        if m.runtime == Runtime::Hex {
            return Err(store_io::invalid("Hex manages this model"));
        }
        // No proxy from the environment: an HTTPS_PROXY with a user and password would be sent
        // as Proxy-Authorization, possibly over plain HTTP. Nothing secret leaves this request.
        let mut source = HttpPieceSource {
            agent: new_download_agent(),
            model: m,
            url: "",
            check,
        };
        self.install_from(m, &mut source, cancel, progress)
    }

    fn install_from(
        &self,
        m: &Model,
        source: &mut dyn PieceSource,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Progress),
    ) -> io::Result<()> {
        let check = &|| check_cancel(cancel);
        reject_link(&self.root)?;
        let _lock = self.lock(m)?;
        let dir = self.dir(m);
        reject_link(&dir)?;
        check()?;
        fs::create_dir_all(&dir)?;
        let receipt = dir.join("installed.json");
        if receipt.exists() {
            fs::remove_file(&receipt)?;
        }
        let mut completed = 0;
        for f in m.files {
            check()?;
            let dest = dir.join(f.name);
            reject_link(&dest)?;
            if dest.exists() {
                if verify(&dest, f, check)? {
                    completed += f.bytes;
                    continue;
                }
                fs::remove_file(&dest)?;
            }
            let part = dir.join(format!("{}.part", f.name));
            reject_link(&part)?;
            let mut offset = fs::metadata(&part).map(|v| v.len()).unwrap_or(0);
            if offset > f.bytes {
                fs::remove_file(&part)?;
                offset = 0;
            }
            source.select(f.url);
            offset = download_pieces(
                source,
                &part,
                f.bytes,
                offset,
                check,
                &mut |downloaded| {
                    progress(Progress {
                        downloaded: completed + downloaded,
                        total: m.bytes(),
                        phase: Phase::Downloading,
                    })
                },
                &mut |wait| std::thread::sleep(wait),
            )?;
            progress(Progress {
                downloaded: completed + offset,
                total: m.bytes(),
                phase: Phase::Verifying,
            });
            if !verify(&part, f, check)? {
                fs::remove_file(&part)?;
                return Err(store_io::invalid(
                    "Checksum verification failed. The downloaded file was deleted. Try again.",
                ));
            }
            check()?;
            fs::rename(&part, &dest)?;
            completed += f.bytes;
        }
        check()?;
        let expected: Vec<_> = m
            .files
            .iter()
            .map(|f| (f.name, f.sha256, f.bytes))
            .collect();
        store_io::atomic_write(&receipt, &serde_json::to_vec(&expected)?)?;
        progress(Progress {
            downloaded: m.bytes(),
            total: m.bytes(),
            phase: Phase::Verifying,
        });
        Ok(())
    }
}
/// Integration seam for the pipeline lane, using the existing legacy-aware state_dir().
pub fn installed_model_paths(id: &str) -> io::Result<Option<Vec<PathBuf>>> {
    ModelStore::default().installed_paths(id)
}

/// One ranged piece response: HTTP status, the `Content-Range` /
/// `Content-Length` headers, and the body reader.
struct PieceResponse {
    status: u16,
    content_range: String,
    content_length: Option<u64>,
    reader: Box<dyn Read>,
}

/// Source of ranged download pieces. Production uses [`HttpPieceSource`];
/// tests substitute a scripted fake so the retry cap and range handling
/// can be exercised without a server.
trait PieceSource {
    /// Names the file the next pieces belong to.
    fn select(&mut self, _url: &'static str) {}
    fn fetch(&mut self, offset: u64, range_end: u64) -> io::Result<PieceResponse>;
    /// Drops pooled connections after a failure (a fresh agent).
    fn reset(&mut self);
}

struct HttpPieceSource<'a> {
    agent: ureq::Agent,
    model: &'a Model,
    url: &'a str,
    check: &'a (dyn Fn() -> io::Result<()> + 'a),
}

impl PieceSource for HttpPieceSource<'_> {
    fn select(&mut self, url: &'static str) {
        self.url = url;
    }

    fn fetch(&mut self, offset: u64, range_end: u64) -> io::Result<PieceResponse> {
        let response = request(
            &self.agent,
            self.model,
            self.url,
            offset,
            Some(range_end),
            self.check,
        )?;
        let status = response.status().as_u16();
        let content_range = response
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        Ok(PieceResponse {
            status,
            content_range,
            content_length,
            reader: Box::new(response.into_body().into_reader()),
        })
    }

    fn reset(&mut self) {
        self.agent = new_download_agent();
    }
}

fn new_download_agent() -> ureq::Agent {
    download_agent(
        ureq::Agent::config_builder()
            .proxy(None)
            .https_only(true)
            .max_redirects(0)
            .timeout_resolve(Some(Duration::from_secs(3)))
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_per_read(Some(Duration::from_secs(3)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .build(),
    )
}

/// Downloads `total` bytes into `part` in ranged pieces starting at
/// `initial_offset`, returning the final offset. Pieces start at
/// FIRST_PIECE and double (to MAX_PIECE) while each arrives within
/// GROW_UNDER; a failure starts over at FIRST_PIECE on a fresh source.
/// The consecutive-failure counter resets only when a piece completes
/// having actually advanced the offset, so a server that accepts every
/// request and then resets mid-body still trips the cap.
fn download_pieces(
    source: &mut dyn PieceSource,
    part: &Path,
    total: u64,
    initial_offset: u64,
    check: &impl Fn() -> io::Result<()>,
    progress: &mut dyn FnMut(u64),
    sleep: &mut dyn FnMut(Duration),
) -> io::Result<u64> {
    let mut offset = initial_offset;
    let mut size = FIRST_PIECE;
    let mut failures = 0;
    while offset < total {
        check()?;
        let range_end = piece_end_inclusive(offset, size, total);
        let piece_started = Instant::now();
        let response = match source.fetch(offset, range_end) {
            Ok(response) => response,
            Err(error) => {
                if error.kind() == io::ErrorKind::Interrupted {
                    return Err(error);
                }
                failures += 1;
                if failures >= PIECE_ATTEMPTS {
                    return Err(error);
                }
                source.reset();
                size = FIRST_PIECE;
                sleep(Duration::from_secs(2));
                continue;
            }
        };
        check()?;
        let mut range_ignored = false;
        if response.status == 200 {
            offset = 0;
            range_ignored = true;
        } else if response.status == 206 {
            let expected = format!("bytes {offset}-");
            if !response.content_range.starts_with(&expected)
                || !response.content_range.ends_with(&format!("/{total}"))
            {
                return Err(store_io::invalid("Server returned an invalid resume range"));
            }
        } else {
            return Err(io::Error::other(format!(
                "Download failed (HTTP {})",
                response.status
            )));
        }
        if response
            .content_length
            .is_some_and(|len| len > total - offset)
        {
            return Err(store_io::invalid("Download exceeds catalogue size"));
        }
        check()?;
        let mut output = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(offset == 0)
            .append(offset > 0)
            .open(part)?;
        let mut reader = response.reader;
        let mut buffer = [0; 64 * 1024];
        let mut last = Instant::now();
        // The per-read timeout restarts on every byte, so a server trickling one byte at a
        let piece_end = if range_ignored {
            total
        } else {
            piece_end_inclusive(offset, size, total) + 1
        };
        let start_offset = offset;
        progress(offset);
        let read_result = (|| -> io::Result<()> {
            while offset < piece_end {
                let n = read_download_chunk(&mut reader, &mut buffer, check)?;
                if n == 0 {
                    break;
                }
                let take = (n as u64).min(piece_end - offset) as usize;
                output.write_all(&buffer[..take])?;
                offset += take as u64;
                let secs = piece_started.elapsed().as_secs();
                if secs >= 60 && offset - start_offset < secs * MIN_BYTES_PER_SEC {
                    check()?;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "The download is too slow. Try again later; it will resume.",
                    ));
                }
                if last.elapsed() >= Duration::from_millis(150) {
                    progress(offset);
                    last = Instant::now();
                }
            }
            Ok(())
        })();
        if let Err(error) = read_result {
            output.sync_all()?;
            if error.kind() == io::ErrorKind::Interrupted || error.kind() == io::ErrorKind::TimedOut
            {
                return Err(error);
            }
            failures += 1;
            if failures >= PIECE_ATTEMPTS {
                return Err(error);
            }
            source.reset();
            size = FIRST_PIECE;
            sleep(Duration::from_secs(2));
            continue;
        }
        check()?;
        output.sync_all()?;
        drop(output);
        if range_ignored && offset < total {
            return Err(store_io::invalid(
                "Server ignored the download range and sent a short body. \
                 Try again later; it will resume.",
            ));
        }
        if offset == start_offset {
            failures += 1;
            if failures >= PIECE_ATTEMPTS {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The download made no progress. Try again later; it will resume.",
                ));
            }
            source.reset();
            size = FIRST_PIECE;
            sleep(Duration::from_secs(2));
            continue;
        }
        failures = 0;
        size = next_piece_size(size, piece_started.elapsed());
    }
    Ok(offset)
}
/// The agent model downloads use. On Windows its HTTPS stops at TLS 1.2:
/// through some managed proxies, TLS 1.3 connections failed mid-download
/// while TLS 1.2 succeeded (Hex #3593, ported in `core::tls12`). Elsewhere
/// ureq's own connections and TLS are used unchanged.
fn download_agent(config: ureq::config::Config) -> ureq::Agent {
    #[cfg(windows)]
    {
        crate::core::tls12::agent(config)
    }
    #[cfg(not(windows))]
    {
        config.new_agent()
    }
}
/// Whether `path` is inside one of Hex's shared models folders, comparing
/// canonicalized paths where they exist (so a symlinked spelling of the
/// shared dir still matches) and lexical ones otherwise.
fn path_is_in_hex_models(path: &Path, hex_dirs: &[PathBuf]) -> bool {
    fn normalized(path: &Path) -> PathBuf {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }
    let path = normalized(path);
    hex_dirs.iter().any(|dir| path.starts_with(normalized(dir)))
}

fn reject_link(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| crate::platform::linked(&m)) {
        return Err(store_io::invalid(
            "Model paths cannot be links or junctions",
        ));
    }
    Ok(())
}
fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Download cancelled. Choose Download to resume.",
        ))
    } else {
        Ok(())
    }
}
fn read_download_chunk(
    reader: &mut impl Read,
    buffer: &mut [u8],
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<usize> {
    check()?;
    let read = reader.read(buffer);
    check()?;
    read
}

fn verify(path: &Path, f: &ModelFile, check: &impl Fn() -> io::Result<()>) -> io::Result<bool> {
    let mut input = File::open(path)?;
    if input.metadata()?.len() != f.bytes {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        check()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let mut actual = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut actual, "{byte:02x}").map_err(io::Error::other)?;
    }
    Ok(actual == f.sha256)
}
fn allowed(url: &url::Url) -> bool {
    if model("silero-vad").is_ok_and(|m| m.files[0].url == url.as_str()) {
        return true;
    }
    plain_https(url)
        && matches!(
            url.host_str(),
            Some(
                "huggingface.co"
                    | "cdn-lfs.huggingface.co"
                    | "cdn-lfs-us-1.huggingface.co"
                    | "cdn-lfs-eu-1.huggingface.co"
                    | "cas-bridge.xethub.hf.co"
                    | "us.aws.cdn.hf.co"
                    | "us.gcp.cdn.hf.co"
            )
        )
}
/// HTTPS on its own port, with no user or password in the address.
fn plain_https(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
}
/// Whether a download of `m` may ask `url`, `hop` redirects after its catalogue address.
/// GitHub serves only the pinned voice and cleanup models: each model's own pinned address,
/// then one release-asset redirect.
fn allowed_for(m: &Model, hop: usize, url: &url::Url) -> bool {
    if m.id != VOICE_MODEL.id && m.id != CLEANUP_TAGGER_MODEL.id {
        return allowed(url);
    }
    plain_https(url)
        && match hop {
            0 => m.files.iter().any(|f| f.url == url.as_str()),
            1 => {
                url.host_str() == Some("release-assets.githubusercontent.com")
                    && url.path().starts_with("/github-production-release-asset/")
            }
            _ => false,
        }
}
enum Reply<T> {
    Redirect(Option<String>),
    Done(T),
}
/// Asks `source` through `send` and follows its redirects while [`allowed_for`] accepts each
/// address. Errors never name an address: a redirect's query is signed.
fn follow<T>(
    m: &Model,
    source: &str,
    check: &dyn Fn() -> io::Result<()>,
    mut send: impl FnMut(&url::Url) -> io::Result<Reply<T>>,
) -> io::Result<T> {
    let mut url = url::Url::parse(source).map_err(|_| store_io::invalid("Invalid model URL"))?;
    for hop in 0..8 {
        check()?;
        if !allowed_for(m, hop, &url) {
            return Err(store_io::invalid("Model download host is not allowed"));
        }
        match send(&url)? {
            Reply::Done(response) => return Ok(response),
            Reply::Redirect(location) => {
                let location =
                    location.ok_or_else(|| store_io::invalid("Missing download redirect"))?;
                url = url
                    .join(&location)
                    .map_err(|_| store_io::invalid("Invalid download redirect"))?;
            }
        }
    }
    Err(store_io::invalid("Too many download redirects"))
}
fn request(
    agent: &ureq::Agent,
    m: &Model,
    source: &str,
    offset: u64,
    end: Option<u64>,
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<ureq::http::Response<ureq::Body>> {
    follow(m, source, check, |url| {
        let mut req = agent
            .get(url.as_str())
            .header("Accept-Encoding", "identity");
        if offset > 0 || end.is_some() {
            req = match end {
                Some(end) => req.header("Range", &format!("bytes={offset}-{end}")),
                None => req.header("Range", &format!("bytes={offset}-")),
            };
        }
        // Do not surface HTTP errors containing signed CDN URLs in the UI or logs.
        let response = req.call();
        check()?;
        let response = response.map_err(|_| {
            io::Error::other("Could not download model. Check your connection and retry.")
        })?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response.headers().get("location");
            Ok(Reply::Redirect(
                location.and_then(|v| v.to_str().ok()).map(str::to_owned),
            ))
        } else {
            Ok(Reply::Done(response))
        }
    })
}

/// Device-local language choices, separate from the pipeline configuration lane.
pub fn load_language_routes(root: &Path) -> io::Result<super::meeting_router::LanguageRoutes> {
    super::meeting_router::LanguageRoutes::from_legacy(load_meeting_languages(root)?)
        .map_err(|error| store_io::invalid(&error.to_string()))
}

pub fn load_meeting_languages(root: &Path) -> io::Result<Vec<String>> {
    let _lock = store_io::lock(&root.join("local/meeting-languages.lock"))?;
    let path = root.join("meeting-languages.json");
    match fs::read(path) {
        Ok(bytes) => {
            let languages: Vec<String> = serde_json::from_slice(&bytes)?;
            validate_languages(&languages)?;
            Ok(languages)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec!["en".into()]),
        Err(e) => Err(e),
    }
}
pub fn save_meeting_languages(root: &Path, languages: &[String]) -> io::Result<()> {
    validate_languages(languages)?;
    let _lock = store_io::lock(&root.join("local/meeting-languages.lock"))?;
    store_io::write(&root.join("meeting-languages.json"), &languages)
}
fn validate_languages(languages: &[String]) -> io::Result<()> {
    if languages.is_empty()
        || languages.len() > 23
        || languages
            .iter()
            .any(|l| l != "en" && !catalog().iter().any(|m| m.languages.contains(&l.as_str())))
    {
        return Err(store_io::invalid("Choose known meeting languages"));
    }
    Ok(())
}

#[cfg(test)]
mod integrity_tests {
    use super::*;
    const FILE: ModelFile = ModelFile {
        name: "synthetic.bin",
        url: "https://huggingface.co/synthetic",
        bytes: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };
    #[test]
    fn documented_gcp_edge_preserves_https_exact_host_and_no_credentials_policy() {
        // https://huggingface.co/docs/hub/models-downloading lists this CDN edge.
        assert!(allowed(
            &url::Url::parse("https://us.gcp.cdn.hf.co/model").unwrap()
        ));
        for value in [
            "http://us.gcp.cdn.hf.co/model",
            "https://us.gcp.cdn.hf.co:444/model",
            "https://untrusted@us.gcp.cdn.hf.co/model",
            "https://us.gcp.cdn.hf.co.example.invalid/model",
            "https://unlisted.hf.co/model",
            "https://127.0.0.1/model",
        ] {
            assert!(!allowed(&url::Url::parse(value).unwrap()));
        }
    }
    const ASSET: &str = "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=signed";

    /// Follows `redirects` in order, then succeeds. Returns the addresses asked.
    fn walk(m: &Model, source: &str, redirects: &[&str]) -> (io::Result<()>, Vec<String>) {
        let mut asked = Vec::new();
        let mut redirects = redirects.iter();
        let result = follow(m, source, &|| Ok(()), |url| {
            asked.push(url.to_string());
            Ok(match redirects.next() {
                Some(next) => Reply::Redirect(Some((*next).to_owned())),
                None => Reply::Done(()),
            })
        });
        (result, asked)
    }

    #[test]
    fn the_voice_model_follows_only_its_pinned_github_release() {
        let pin = VOICE_MODEL.files[0].url;
        let (result, asked) = walk(&VOICE_MODEL, pin, &[ASSET]);
        result.unwrap();
        assert_eq!(asked, [pin, ASSET]);

        for refused in [
            "https://objects.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            "https://release-assets.githubusercontent.com.example.invalid/github-production-release-asset/1?sig=signed",
            "https://release-assets.githubusercontent.com/other/1/2?sig=signed",
            "https://release-assets.githubusercontent.com/github-production-release-asset/../other?sig=signed",
            "http://release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            "https://release-assets.githubusercontent.com:444/github-production-release-asset/1/2?sig=signed",
            "https://user@release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            "https://user:pass@release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            "https://huggingface.co/model?sig=signed",
            pin,
        ] {
            let (result, asked) = walk(&VOICE_MODEL, pin, &[refused]);
            let error = result.unwrap_err().to_string();
            assert_eq!(error, "Model download host is not allowed", "{refused}");
            assert_eq!(asked, [pin], "{refused}");
        }
        let (result, asked) = walk(&VOICE_MODEL, pin, &[ASSET, ASSET]);
        assert!(result.is_err());
        assert_eq!(asked, [pin, ASSET]);

        for start in [
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/other.onnx",
            "https://huggingface.co/model",
            ASSET,
        ] {
            let (result, asked) = walk(&VOICE_MODEL, start, &[]);
            assert!(result.is_err() && asked.is_empty(), "{start}");
        }
    }

    #[test]
    fn no_other_model_may_download_from_github() {
        let pin = VOICE_MODEL.files[0].url;
        for m in catalog() {
            let (result, asked) = walk(m, pin, &[]);
            assert!(result.is_err() && asked.is_empty(), "{}", m.id);
            for file in m.files {
                let (result, asked) = walk(m, file.url, &[ASSET]);
                assert!(result.is_err(), "{}", m.id);
                assert_eq!(asked, [file.url], "{}", m.id);
            }
        }
    }

    #[test]
    fn the_voice_model_is_found_by_id_and_in_no_list() {
        let m = model(VOICE_MODEL.id).unwrap();
        assert_eq!((m.role, m.runtime), (Role::Diarization, Runtime::Tract));
        assert_eq!(m.bytes(), 28_281_165);
        assert_eq!(m.size_tier(), SizeTier::OptIn);
        assert!(m.languages.is_empty());
        assert!(!CPU_LANGUAGE_PACKS.contains(&m.id));
        assert!(
            catalog()
                .iter()
                .all(|other| other.id != m.id && other.runtime != Runtime::Tract)
        );
    }

    #[test]
    fn cleanup_tagger_model_is_isolated_pinned_and_off_by_default() {
        let m = model("hex-cleanup-tagger-v3").unwrap();
        assert!(std::ptr::eq(m, cleanup_model()));
        assert!(std::ptr::eq(m, &CLEANUP_TAGGER_MODEL));
        assert_eq!(m.name, "Hex Cleanup Tagger v3.1");
        assert_eq!((m.role, m.runtime), (Role::Cleanup, Runtime::Tract));
        assert_eq!(m.languages, ["en"]);
        assert_eq!(m.licence, "MIT");
        assert_eq!(m.minimum_ram_mb, Some(128));
        assert_eq!(m.bytes(), 26_975_342);
        assert_eq!(m.size_tier(), SizeTier::OptIn);
        assert!(!PROVISIONAL_DEFAULT_IDS.contains(&m.id));
        assert!(!CPU_LANGUAGE_PACKS.contains(&m.id));
        assert_eq!(m.files.len(), 1);
        let file = &m.files[0];
        assert_eq!(file.name, "HexCleanupTagger-3-onnx.zip");
        assert_eq!(
            file.sha256,
            "e8e468e3e36b45a0c62f6aab136a49ecb0de451e43690f02bffe5303140c42ce"
        );
        assert_eq!(file.sha256.len(), 64);
        assert!(
            file.sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        // server_models only admits SherpaOnnx and silero-vad (TranscribeCpp/VoiceActivity).
        assert_ne!(m.runtime, Runtime::SherpaOnnx);
        assert_ne!(m.id, "silero-vad");
        assert!(m.runtime_note.contains("off by default"));
        assert!(catalog().iter().all(|other| other.id != m.id
            && other.runtime != Runtime::Tract
            && other.role != Role::Cleanup));
    }

    #[test]
    fn the_cleanup_tagger_model_follows_only_its_pinned_github_release() {
        let pin = CLEANUP_TAGGER_MODEL.files[0].url;
        let (result, asked) = walk(&CLEANUP_TAGGER_MODEL, pin, &[ASSET]);
        result.unwrap();
        assert_eq!(asked, [pin, ASSET]);

        for refused in [
            "https://objects.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            "http://release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            "https://user@release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=signed",
            pin,
        ] {
            let (result, asked) = walk(&CLEANUP_TAGGER_MODEL, pin, &[refused]);
            assert!(result.is_err(), "{refused}");
            assert_eq!(asked, [pin], "{refused}");
        }
        let (result, asked) = walk(&CLEANUP_TAGGER_MODEL, pin, &[ASSET, ASSET]);
        assert!(result.is_err());
        assert_eq!(asked, [pin, ASSET]);

        for start in [
            VOICE_MODEL.files[0].url,
            "https://huggingface.co/model",
            ASSET,
        ] {
            let (result, asked) = walk(&CLEANUP_TAGGER_MODEL, start, &[]);
            assert!(result.is_err() && asked.is_empty(), "{start}");
        }
    }

    /// Serves `body` by range and can cancel the install while it answers.
    struct Served<'a> {
        body: &'static [u8],
        offsets: Vec<u64>,
        cancel: Option<&'a AtomicBool>,
    }
    impl PieceSource for Served<'_> {
        fn fetch(&mut self, offset: u64, range_end: u64) -> io::Result<PieceResponse> {
            self.offsets.push(offset);
            if let Some(cancel) = self.cancel {
                cancel.store(true, Ordering::Relaxed);
            }
            let piece = &self.body[offset as usize..=range_end as usize];
            Ok(PieceResponse {
                status: 206,
                content_range: format!("bytes {offset}-{range_end}/{}", self.body.len()),
                content_length: Some(piece.len() as u64),
                reader: Box::new(piece),
            })
        }
        fn reset(&mut self) {}
    }

    /// The voice model's entry with a three-byte file in place of the real one.
    fn small_voice_model() -> Model {
        const FILES: &[ModelFile] = &[FILE];
        Model {
            files: FILES,
            ..VOICE_MODEL
        }
    }

    #[test]
    fn a_cancelled_voice_model_download_resumes_where_it_stopped() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().into());
        let m = small_voice_model();
        let dir = store.dir(&m);
        let (part, file) = (dir.join("synthetic.bin.part"), dir.join(FILE.name));
        fs::create_dir_all(&dir).unwrap();
        fs::write(&part, b"a").unwrap();

        let cancel = AtomicBool::new(false);
        let mut source = Served {
            body: b"abc",
            offsets: Vec::new(),
            cancel: Some(&cancel),
        };
        let error = store
            .install_from(&m, &mut source, &cancel, |_| {})
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(fs::read(&part).unwrap(), b"a");
        assert!(!file.exists() && !dir.join("installed.json").exists());

        cancel.store(false, Ordering::Relaxed);
        source.cancel = None;
        store
            .install_from(&m, &mut source, &cancel, |_| {})
            .unwrap();
        assert_eq!(source.offsets, [1, 1]);
        assert_eq!(fs::read(&file).unwrap(), b"abc");
        assert!(!part.exists() && dir.join("installed.json").is_file());
    }

    #[test]
    fn a_voice_model_download_with_the_wrong_hash_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().into());
        let m = small_voice_model();
        let mut source = Served {
            body: b"abd",
            offsets: Vec::new(),
            cancel: None,
        };
        let error = store
            .install_from(&m, &mut source, &AtomicBool::new(false), |_| {})
            .unwrap_err();
        assert!(error.to_string().contains("Checksum"), "{error}");
        assert_eq!(fs::read_dir(store.dir(&m)).unwrap().count(), 0);
    }

    /// Growing pieces (hex 97e0a979f, #3746): fast pieces double up to the
    /// cap, slow ones hold, and ranges cap at the file's last byte.
    #[test]
    fn pieces_grow_while_fast_and_cap_at_the_file_end() {
        assert_eq!(
            next_piece_size(FIRST_PIECE, Duration::from_secs(59)),
            16 << 20
        );
        assert_eq!(
            next_piece_size(FIRST_PIECE, Duration::from_secs(60)),
            FIRST_PIECE
        );
        assert_eq!(
            next_piece_size(MAX_PIECE, Duration::from_secs(1)),
            MAX_PIECE
        );
        assert_eq!(next_piece_size(48 << 20, Duration::from_secs(1)), MAX_PIECE);
        assert_eq!(piece_end_inclusive(0, FIRST_PIECE, 100), 99);
        assert_eq!(piece_end_inclusive(90, FIRST_PIECE, 100), 99);
        assert_eq!(piece_end_inclusive(10, 5, 100), 14);
    }

    /// Model remove (hex 6f7f9f7e2): a downloaded Sidenote-owned catalog
    /// model deletes, but a store rooted inside the shared Hex models dir
    /// is refused and the shared file stays byte-identical.
    #[test]
    fn remove_refuses_the_shared_hex_models_dir_and_leaves_it_untouched() {
        let id = catalog()
            .iter()
            .find(|m| m.runtime == Runtime::TranscribeCpp)
            .expect("a transcribe-cpp catalog model")
            .id;
        let base = tempfile::tempdir().unwrap();
        let hex_models = base.path().join("models");
        let dir = hex_models.join(id);
        fs::create_dir_all(&dir).unwrap();
        let shared = dir.join("model.gguf");
        let bytes = b"SHARED HEX WEIGHTS DO NOT DELETE";
        fs::write(&shared, bytes).unwrap();
        let store = ModelStore::new(base.path().to_path_buf());
        let refused = store.remove_with_hex_dirs(id, std::slice::from_ref(&hex_models));
        assert!(
            refused.is_err(),
            "removing inside Hex's dir must be refused"
        );
        assert_eq!(fs::read(&shared).unwrap(), bytes, "shared file changed");
        assert_eq!(
            fs::read_dir(&hex_models)
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .collect::<Vec<_>>(),
            vec![std::ffi::OsString::from(id)]
        );

        store.remove_with_hex_dirs(id, &[]).unwrap();
        assert!(!dir.exists());
        let hex_id = catalog()
            .iter()
            .find(|m| m.runtime == Runtime::Hex)
            .expect("a hex catalog model")
            .id;
        assert!(store.remove_with_hex_dirs(hex_id, &[]).is_err());
    }

    /// A reader that yields a few bytes then resets, like a connection
    /// dropped mid-body.
    struct ResetReader {
        left: usize,
    }
    impl Read for ResetReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.left == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "connection reset mid-body",
                ));
            }
            let n = self.left.min(buffer.len());
            buffer[..n].fill(7);
            self.left -= n;
            Ok(n)
        }
    }

    /// A source that accepts every ranged request (206, valid range) and
    /// then resets mid-body on every piece.
    struct AlwaysResets {
        fetches: u32,
        total: u64,
    }
    impl PieceSource for AlwaysResets {
        fn fetch(&mut self, offset: u64, range_end: u64) -> io::Result<PieceResponse> {
            self.fetches += 1;
            Ok(PieceResponse {
                status: 206,
                content_range: format!("bytes {offset}-{range_end}/{}", self.total),
                content_length: Some(range_end - offset + 1),
                reader: Box::new(ResetReader { left: 10 }),
            })
        }
        fn reset(&mut self) {}
    }

    #[test]
    fn a_server_always_resetting_mid_body_trips_the_retry_cap() {
        let root = tempfile::tempdir().unwrap();
        let part = root.path().join("synthetic.bin.part");
        let mut source = AlwaysResets {
            fetches: 0,
            total: 1_000_000,
        };
        let check = || Ok(());
        let result = download_pieces(
            &mut source,
            &part,
            1_000_000,
            0,
            &check,
            &mut |_| {},
            &mut |_| {},
        );
        assert!(result.is_err(), "must fail after the cap, got {result:?}");
        assert_eq!(
            source.fetches, PIECE_ATTEMPTS,
            "the cap trips after PIECE_ATTEMPTS consecutive mid-body resets"
        );
    }

    /// A server/proxy that strips `Range`: every request, whatever the
    /// offset, gets a 200 with the whole body from byte 0.
    struct RangeIgnoring {
        fetches: u32,
        body: Vec<u8>,
    }
    impl PieceSource for RangeIgnoring {
        fn fetch(&mut self, _offset: u64, _range_end: u64) -> io::Result<PieceResponse> {
            self.fetches += 1;
            Ok(PieceResponse {
                status: 200,
                content_range: String::new(),
                content_length: Some(self.body.len() as u64),
                reader: Box::new(io::Cursor::new(self.body.clone())),
            })
        }
        fn reset(&mut self) {}
    }

    #[test]
    fn a_range_ignoring_server_is_streamed_whole_in_one_pass() {
        let total = FIRST_PIECE + 100_000;
        let root = tempfile::tempdir().unwrap();
        let part = root.path().join("synthetic.bin.part");
        let mut source = RangeIgnoring {
            fetches: 0,
            body: vec![7; total as usize],
        };
        let check = || Ok(());
        let result = download_pieces(
            &mut source,
            &part,
            total,
            FIRST_PIECE,
            &check,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(result.unwrap(), total);
        assert_eq!(source.fetches, 1, "one whole-body pass, no re-requests");
        assert_eq!(fs::metadata(&part).unwrap().len(), total);
    }

    #[test]
    fn a_range_ignoring_server_with_a_short_body_fails_instead_of_looping() {
        let total = FIRST_PIECE + 100_000;
        let root = tempfile::tempdir().unwrap();
        let part = root.path().join("synthetic.bin.part");
        let mut source = RangeIgnoring {
            fetches: 0,
            body: vec![7; 10],
        };
        let check = || Ok(());
        let result = download_pieces(
            &mut source,
            &part,
            total,
            FIRST_PIECE,
            &check,
            &mut |_| {},
            &mut |_| {},
        );
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("ignored the download range"),
            "{error}"
        );
        assert_eq!(source.fetches, 1, "must terminate, not re-request forever");
    }

    #[test]
    fn verification_rejects_same_size_corruption_truncation_and_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(FILE.name);
        let cancel = AtomicBool::new(false);
        let check = || check_cancel(&cancel);
        for (bytes, accepted) in [
            (b"abc".as_slice(), true),
            (b"abd", false),
            (b"ab", false),
            (b"abcd", false),
        ] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(verify(&path, &FILE, &check).unwrap(), accepted);
        }
        fs::write(&path, b"abc").unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            verify(&path, &FILE, &check).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(
            !ModelStore::new(root.path().into())
                .verify_installed("indicconformer-hi-ctc")
                .unwrap()
        );
    }
}
